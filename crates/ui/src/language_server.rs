//! Stdio language service for .rgs and .rgpreset files. Only explicit
//! rgscript/command requests contact the desktop host.
use ritsukage_scripting_core::{check_source, ScriptError};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{self, BufRead, Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

fn send(out: &mut impl Write, packet: Value) -> io::Result<()> {
    let data = serde_json::to_vec(&packet)?;
    write!(out, "Content-Length: {}\r\n\r\n", data.len())?;
    out.write_all(&data)?;
    out.flush()
}

fn command(arguments: &Value) -> io::Result<Value> {
    let args: Vec<String> = serde_json::from_value(arguments.clone())?;
    let dir = ritsukage_settings_core::data_directory();
    let connect = || ritsukage_ipc_core::local::connect(&dir);
    if let Ok(client) = connect() {
        return client.call(&args);
    }
    let mut host = Command::new(std::env::current_exe()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        host.creation_flags(0x08000000);
    }
    let mut child = host
        .arg("--serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    for _ in 0..160 {
        if let Ok(client) = connect() {
            return client.call(&args);
        }
        if child.try_wait()?.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err(io::Error::other(tr!(cli_background_start_failed)))
}

pub fn run() -> io::Result<()> {
    use ritsukage_settings_core::{load_or_default, settings_path};
    if let Ok(settings) = load_or_default(&settings_path()) {
        ritsukage_locale::set_language(&settings.language);
    }
    let mut input = io::stdin().lock();
    let mut out = io::stdout().lock();
    let mut documents = HashMap::<String, String>::new();
    let api = catalog();
    let mut shutdown = false;
    loop {
        let mut header = String::new();
        while !header.ends_with("\r\n\r\n") {
            let remaining = 8192 - header.len();
            if input
                .by_ref()
                .take(remaining as u64)
                .read_line(&mut header)?
                == 0
            {
                return Ok(());
            }
        }
        let length = header
            .lines()
            .filter_map(|s| s.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case("Content-Length"))
            .and_then(|(_, v)| v.trim().parse::<usize>().ok())
            .filter(|n| *n <= 2 * 1024 * 1024);
        let Some(length) = length else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let mut bytes = vec![0; length];
        input.read_exact(&mut bytes)?;
        let Ok(msg) = serde_json::from_slice::<Value>(&bytes) else {
            send(
                &mut out,
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            )?;
            continue;
        };
        let method = msg["method"].as_str().unwrap_or("");
        if method == "exit" {
            return Ok(());
        }
        let p = &msg["params"];
        let doc = &p["textDocument"];
        let uri = doc["uri"].as_str().unwrap_or("");
        if !shutdown
            && matches!(
                method,
                "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didClose"
            )
        {
            let errors = if method == "textDocument/didClose" {
                documents.remove(uri);
                vec![]
            } else {
                let source = documents.entry(uri.into()).or_default();
                if let Some(text) = doc["text"].as_str() {
                    *source = text.to_owned();
                } else if let Some(changes) = p["contentChanges"].as_array() {
                    for change in changes {
                        let Some(text) = change["text"].as_str() else {
                            continue;
                        };
                        if let Some(range) = change.get("range") {
                            let start = offset(source, &range["start"]);
                            let end = offset(source, &range["end"]);
                            if start <= end {
                                source.replace_range(start..end, text);
                            }
                        } else {
                            *source = text.to_owned();
                        }
                    }
                }
                diagnostic(source, uri).into_iter().collect()
            };
            send(
                &mut out,
                json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":errors}}),
            )?;
            continue;
        }
        let Some(id) = msg.get("id") else { continue };
        let result = match method {
            _ if shutdown => Err(json!({"code":-32600,"message":"Server has shut down"})),
            "initialize" => Ok(json!({"capabilities":{
                "textDocumentSync":1,"completionProvider":{"triggerCharacters":["."]},
                "signatureHelpProvider":{"triggerCharacters":["(",","]},
                "hoverProvider":true,"definitionProvider":true,"documentSymbolProvider":true
            }})),
            "shutdown" => {
                shutdown = true;
                Ok(Value::Null)
            }
            "rgscript/command" => {
                command(&p["arguments"]).map_err(|e| json!({"code":-32603,"message":e.to_string()}))
            }
            "rgscript/executableLines" => executable_lines(p["text"].as_str().unwrap_or("")),
            "textDocument/completion"
            | "textDocument/hover"
            | "textDocument/signatureHelp"
            | "textDocument/documentSymbol"
            | "textDocument/definition" => {
                let source = documents.get(uri).map(String::as_str).unwrap_or_default();
                Ok(query(
                    &api,
                    source,
                    uri,
                    method,
                    offset(source, &p["position"]),
                ))
            }
            _ => Err(json!({"code":-32601,"message":"Method not found"})),
        };
        let packet = match result {
            Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
            Err(error) => json!({"jsonrpc":"2.0","id":id,"error":error}),
        };
        send(&mut out, packet)?;
    }
}

fn offset(source: &str, pos: &Value) -> usize {
    let row = pos["line"].as_u64().unwrap_or(0) as usize;
    let start = if row == 0 {
        0
    } else {
        source
            .match_indices('\n')
            .nth(row - 1)
            .map_or(source.len(), |(i, _)| i + 1)
    };
    let mut units = pos["character"].as_u64().unwrap_or(0) as usize;
    let mut at = start;
    for c in source[start..].chars() {
        if c == '\n' || c == '\r' || units < c.len_utf16() {
            break;
        }
        units -= c.len_utf16();
        at += c.len_utf8();
    }
    at
}
fn range(line: usize, col: usize, len: usize) -> Value {
    json!({"start":{"line":line,"character":col},"end":{"line":line,"character":col+len}})
}

fn diagnostic(source: &str, uri: &str) -> Option<Value> {
    let error = check_source(source, Path::new(uri)).err()?;
    // Parser positions are one-based Unicode scalars. LSP uses zero-based UTF-16.
    let (line, column, message) = match error {
        ScriptError::Diagnostic(problem) => (problem.line - 1, problem.column - 1, problem.message),
        ScriptError::Execution(message) => (0, 0, message),
        other => (0, 0, other.to_string()),
    };
    let row = source
        .split('\n')
        .nth(line)
        .unwrap_or_default()
        .trim_end_matches('\r');
    let mut chars = row.chars();
    let col = chars.by_ref().take(column).map(char::len_utf16).sum();
    let length = chars.next().map_or(0, char::len_utf16);
    Some(json!({"range":range(line,col,length),"message":message,"source":"rgscript","severity":1}))
}

#[test]
fn diagnostic_reports_utf16_columns_after_unicode_comments() {
    let value = diagnostic("/*🧰*/@", "script.rgs").unwrap();
    assert_eq!(value["range"], range(0, 6, 1));
}

type Catalog = BTreeMap<String, (u8, String)>;
fn catalog() -> Catalog {
    let mut items = Catalog::new();
    let keywords = "let const fn function if else for in of while break continue return import export from
        default as try catch finally throw and or not true false null switch is var when preset script
        window process title source screen area client follow missing transparent color image record
        file ffmpeg channel delay loop speed position live holdLast staleAfter size copy save to layout
        background region place shape rect ellipse rounded polygon fps scale format quality cursor sound";
    for name in keywords.split_whitespace() {
        items.insert(name.into(), (14, name.into()));
    }
    for ty in
        "any unknown never number string boolean void array object Result Option".split_whitespace()
    {
        items.insert(ty.into(), (7, ty.into()));
    }
    for ty in ["array", "string"] {
        items.insert(format!("{ty}.length"), (10, "length: number".into()));
    }
    let mut owner = "";
    for line in include_str!("../../../docs/script-types-reference.md").lines() {
        if let Some(name) = line.strip_prefix("### `") {
            owner = name.trim_end_matches('`');
            items.insert(owner.into(), (7, owner.into()));
        } else if !owner.is_empty() && line.starts_with("| `") {
            let mut fields = line.split('`').skip(1).step_by(2);
            if let (Some(name), Some(ty)) = (fields.next(), fields.next()) {
                if name.contains('.') {
                    items.insert(owner.into(), (13, owner.into()));
                    items.insert(name.into(), (20, format!("{name} = {ty}")));
                } else {
                    items.insert(format!("{owner}.{name}"), (10, format!("{name}: {ty}")));
                }
            }
        }
    }
    let mut signatures = false;
    for line in include_str!("../../../docs/api-reference.md").lines() {
        if let Some(title) = line
            .strip_prefix("## ")
            .and_then(|t| t.strip_suffix("实例方法"))
        {
            owner = match title {
                "动画文档" => "AnimationDocument",
                "标注画布" => "AnnotationCanvas",
                "长截图会话" => "LongCaptureSession",
                "数组" => "array",
                "对象" => "object",
                "字符串" => "string",
                other => other,
            };
        }
        if line.starts_with("```") {
            signatures = line == "```rgscript";
            continue;
        }
        if !signatures {
            continue;
        }
        let Some((name, _)) = line.split_once('(') else {
            continue;
        };
        let (key, kind) = if let Some((module, method)) = name.split_once('.') {
            if module == "value" {
                (format!("{owner}.{method}"), 2)
            } else {
                items.insert(module.into(), (9, module.into()));
                (name.into(), 2)
            }
        } else {
            (name.into(), 3)
        };
        items.insert(key, (kind, line.into()));
    }
    items
}

#[derive(Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    start: usize,
    line: usize,
    col: usize,
}
impl Token<'_> {
    fn range(self) -> Value {
        range(self.line, self.col, self.text.encode_utf16().count())
    }
    fn end(self) -> usize {
        self.start + self.text.len()
    }
}

fn ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

// Keep partial tokens for completion when the program does not yet parse.
fn scan(source: &str) -> Vec<Token<'_>> {
    let (mut start, mut line, mut col) = (0, 0, 0);
    let mut result = Vec::new();
    while start < source.len() {
        let tail = &source[start..];
        let c = tail.chars().next().unwrap();
        let n = if tail.starts_with("//") || c == '#' {
            tail.find('\n').unwrap_or(tail.len())
        } else if let Some(comment) = tail.strip_prefix("/*") {
            comment.find("*/").map_or(tail.len(), |n| n + 4)
        } else if matches!(c, '"' | '\'') {
            let mut it = tail.char_indices().skip(1);
            let mut end = tail.len();
            while let Some((i, ch)) = it.next() {
                if ch == c {
                    end = i + 1;
                    break;
                }
                if ch == '\\' {
                    it.next();
                }
            }
            end
        } else if ident(c) {
            tail.find(|ch| !ident(ch)).unwrap_or(tail.len())
        } else {
            c.len_utf8()
        };
        let text = &tail[..n];
        if !c.is_whitespace() && c != '\u{feff}' {
            result.push(Token {
                text,
                start,
                line,
                col,
            });
        }
        for ch in text.chars() {
            if ch == '\n' {
                line += 1;
                col = 0;
            } else {
                col += ch.len_utf16();
            }
        }
        start += n;
    }
    result
}
fn comment(text: &str) -> bool {
    text.starts_with('#') || text.starts_with("//") || text.starts_with("/*")
}

fn executable_lines(text: &str) -> Result<Value, Value> {
    if let Some(d) = diagnostic(text, "script.rgs") {
        let pos = &d["range"]["start"];
        return Err(
            json!({"code":-32603,"message":d["message"],"data":{"line":pos["line"].as_u64().unwrap()+1,"column":pos["character"].as_u64().unwrap()+1,"message":d["message"]}}),
        );
    }
    let mut lines = BTreeSet::new();
    let mut depth = 0;
    let mut previous = "";
    let mut script = None;
    let mut preset = false;
    for t in scan(text).into_iter().filter(|t| !comment(t.text)) {
        if previous.is_empty() {
            preset = t.text == "preset";
        }
        match t.text {
            "{" => {
                depth += 1;
                if previous == "script" {
                    script = Some(depth);
                }
            }
            "}" => {
                if script == Some(depth) {
                    script = None;
                }
                depth -= 1;
            }
            "script" | "preset" | ";" | "else" | "catch" | "finally" => {}
            _ if matches!(previous, "" | "{" | "}" | ";")
                && (!preset
                    || script.is_some()
                    || matches!(t.text, "const" | "let" | "fn" | "function")) =>
            {
                lines.insert(t.line + 1);
            }
            _ => {}
        }
        previous = t.text;
    }
    Ok(json!(lines))
}

// Walk past complete nested calls, arrays and objects when locating a call.
fn call(tokens: &[Token]) -> Option<(usize, usize)> {
    let (mut depth, mut argument) = (0, 0);
    for (i, t) in tokens.iter().enumerate().rev() {
        match t.text {
            ")" | "]" | "}" => depth += 1,
            "(" if depth == 0 => return Some((i, argument)),
            "(" | "[" | "{" if depth > 0 => depth -= 1,
            "," if depth == 0 => argument += 1,
            ";" if depth == 0 => break,
            _ => {}
        }
    }
    None
}

fn return_type(label: &str) -> &str {
    label
        .rsplit_once("): ")
        .or_else(|| label.split_once(": "))
        .map_or("", |(_, ty)| ty)
}

fn owner(tokens: &[Token], api: &Catalog, local: &Catalog) -> String {
    let [left @ .., dot] = tokens else {
        return String::new();
    };
    if dot.text != "." {
        return String::new();
    }
    let left = match left {
        [prefix @ .., t] if t.text == "?" => prefix,
        _ => left,
    };
    let Some(t) = left.last() else {
        return ".".into();
    };
    let name = match t.text {
        ")" => {
            let Some((i, _)) = call(&left[..left.len() - 1]) else {
                return ".".into();
            };
            let key = match &left[..i] {
                [.., m, d, n] if d.text == "." => format!("{}.{}", m.text, n.text),
                [.., n] => n.text.into(),
                _ => return ".".into(),
            };
            api.get(&key)
                .or_else(|| local.get(&key))
                .map_or("", |(_, s)| return_type(s))
        }
        "]" => "array",
        s if s.starts_with(['"', '\'']) => "string",
        s => local
            .get(s)
            .map(|(_, label)| return_type(label))
            .filter(|t| !t.is_empty())
            .unwrap_or(s),
    };
    if name.ends_with("[]") {
        return "array.".into();
    }
    format!("{}.", name.split(['<', '?']).next().unwrap_or_default())
}

// Preset declarations use bare enum names. Script option objects use the
// qualified names, e.g. OutputFormat.Gif.
fn options(tokens: &[Token], api: &Catalog) -> Option<(String, bool)> {
    let i = tokens.iter().rposition(|t| matches!(t.text, "{" | "}"))?;
    if tokens[i].text != "{" {
        return None;
    }
    let head = &tokens[..i];
    let declaration = head.last()?.text == "record";
    let ty = if declaration {
        "RecordingOptions"
    } else {
        let (open, argument) = call(head)?;
        let name = head.get(open.checked_sub(1)?)?.text;
        let key = owner(&head[..open - 1], api, &Catalog::new()) + name;
        let signature = &api.get(&key)?.1;
        let parameter = signature
            .split_once('(')?
            .1
            .split(')')
            .next()?
            .split(',')
            .nth(argument)?;
        parameter
            .split_once(':')?
            .1
            .trim()
            .split([' ', '?'])
            .next()?
    };
    if api.get(ty)?.0 != 7 {
        return None;
    }
    let arg = tokens[i + 1..]
        .rsplit(|t| matches!(t.text, "," | ";"))
        .next()?;
    if let Some(field) = arg.first() {
        let detail = &api
            .get(&format!("{ty}.{}", field.text.trim_matches(['"', '\''])))?
            .1;
        let target = return_type(detail);
        if api.get(target)?.0 == 13 {
            return Some((format!("{target}."), !declaration));
        }
        return None;
    }
    Some((format!("{ty}."), false))
}

fn query(api: &Catalog, source: &str, uri: &str, method: &str, at: usize) -> Value {
    let mut tokens = scan(source);
    if method == "textDocument/completion"
        && tokens.iter().any(|t| {
            t.start < at
                && ((comment(t.text) && at <= t.end())
                    || (t.text.starts_with(['"', '\'']) && at < t.end()))
        })
    {
        return json!([]);
    }
    tokens.retain(|t| !comment(t.text));
    let before = &tokens[..tokens.partition_point(|t| t.start < at)];
    // A declaration in a block already closed at the cursor cannot shadow
    // an outer binding. The outline still includes both declarations.
    let mut visible = vec![true; before.len()];
    let mut closed = 0;
    for (i, t) in before.iter().enumerate().rev() {
        match t.text {
            "}" => closed += 1,
            "{" if closed > 0 => closed -= 1,
            _ => {}
        }
        visible[i] = closed == 0;
    }
    let mut local = Catalog::new();
    let mut declarations = HashMap::new();
    let mut symbols = Vec::new();
    for (i, pair) in tokens.windows(2).enumerate() {
        let (keyword, t) = (pair[0].text, pair[1]);
        let kind = match keyword {
            "fn" | "function" => 12,
            "let" | "const" | "var" => 13,
            "preset" => 5,
            _ => continue,
        };
        let name = t.text.trim_matches(['"', '\'']);
        if !name.starts_with(ident) {
            continue;
        }
        if method == "textDocument/documentSymbol" {
            let span = range(
                t.line,
                t.col + (name != t.text) as usize,
                name.encode_utf16().count(),
            );
            symbols.push(json!({"name":name,"kind":kind,"range":span,"selectionRange":span}));
            continue;
        }
        if !visible.get(i).copied().unwrap_or(false) {
            continue;
        }
        declarations.insert(name, t);
        let tail = &tokens[i + 2..];
        let detail = match tail {
            [open, rest @ ..] if kind == 12 && open.text == "(" => {
                let end = rest
                    .iter()
                    .find(|n| matches!(n.text, ")" | "{" | ";"))
                    .map_or(open.end(), |n| n.end());
                format!("fn {}", &source[t.start..end])
            }
            [colon, ty, ..] if colon.text == ":" => format!("{name}: {}", ty.text),
            [eq, rhs, rest @ ..] if eq.text == "=" => {
                let key = match rest {
                    [dot, member, ..] if dot.text == "." => format!("{}.{}", rhs.text, member.text),
                    _ => rhs.text.to_string(),
                };
                let ty = match rhs.text {
                    s if s.starts_with(['"', '\'']) => "string",
                    "[" => "array",
                    "{" => "object",
                    "true" | "false" => "boolean",
                    s if s.starts_with(|ch: char| ch.is_ascii_digit()) => "number",
                    _ => api
                        .get(&key)
                        .or_else(|| local.get(&key))
                        .map_or("", |(_, s)| return_type(s)),
                };
                if ty.is_empty() {
                    format!("{keyword} {name}")
                } else {
                    format!("{name}: {ty}")
                }
            }
            _ => format!("{keyword} {name}"),
        };
        local.insert(name.to_string(), (if kind == 12 { 3 } else { 6 }, detail));
    }
    if method == "textDocument/documentSymbol" {
        return Value::Array(symbols);
    }
    if method == "textDocument/completion" {
        let (before, prefix) = match before {
            [rest @ .., t] if t.end() >= at && t.text.starts_with(ident) => {
                (rest, source[t.start..at].to_lowercase())
            }
            _ => (before, String::new()),
        };
        let mut scope = owner(before, api, &local);
        let mut qualify = false;
        if scope.is_empty() {
            if let Some(context) = options(before, api) {
                (scope, qualify) = context;
            }
        }
        let mut result = BTreeMap::new();
        for (key, (kind, detail)) in api.iter().chain(&local) {
            let Some(name) = key.strip_prefix(&scope) else {
                continue;
            };
            if name.contains('.') || !name.to_lowercase().starts_with(&prefix) {
                continue;
            }
            let insert = if qualify { key.as_str() } else { name };
            result.insert(
                name,
                json!({"label":name,"kind":kind,"insertText":insert,"detail":detail}),
            );
        }
        return Value::Array(result.into_values().collect());
    }
    let signature = method == "textDocument/signatureHelp";
    let (index, argument) = if signature {
        let Some((i, arg)) = call(before).filter(|(i, _)| *i > 0) else {
            return Value::Null;
        };
        (i - 1, arg)
    } else {
        let Some(i) = tokens
            .iter()
            .position(|t| t.start <= at && at <= t.end() && t.text.starts_with(ident))
        else {
            return Value::Null;
        };
        (i, 0)
    };
    let token = tokens[index];
    let key = owner(&tokens[..index], api, &local) + token.text;
    if method == "textDocument/definition" {
        return declarations
            .get(key.as_str())
            .map_or(Value::Null, |d| json!({"uri":uri,"range":d.range()}));
    }
    let label = local
        .get(&key)
        .or_else(|| api.get(&key))
        .map_or(token.text, |(_, s)| s.as_str());
    if signature {
        let Some((_, params)) = label.split_once('(') else {
            return Value::Null;
        };
        let params = params.split(')').next().unwrap_or_default();
        let parameters: Vec<_> = params
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| json!({"label":s}))
            .collect();
        let active = argument.min(parameters.len().saturating_sub(1));
        return json!({"activeSignature":0,"activeParameter":active,
            "signatures":[{"label":label,"parameters":parameters,"documentation":""}]});
    }
    json!({"contents":{"kind":"plaintext","value":label},"range":token.range()})
}
