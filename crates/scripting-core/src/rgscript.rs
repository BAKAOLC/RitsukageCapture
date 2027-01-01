//! Interpreter for the rgscript language used by `.rgpreset` and `.rgs` files.
//! The implementation deliberately stays independent from the desktop layer. Platform
//! actions are dispatched through [`RgScriptExecutor`], which keeps handles and UI state
//! outside the interpreter.

use super::ScriptError;
use ritsukage_locale::tr;
#[path = "modules.rs"]
mod modules;
use modules::{Import, Module, Modules};
#[path = "patterns.rs"]
mod patterns;
use patterns::{Arm, Pattern};
#[path = "collections.rs"]
mod collections;
use collections::Collection;
#[path = "types.rs"]
mod types;
use types::{Annotation, Array, Type};
#[path = "outcomes.rs"]
mod outcomes;
#[path = "schemas.rs"]
mod schemas;
use outcomes::{Family, Handler, Interrupt, Variant};
#[path = "bindings.rs"]
mod bindings;
use bindings::Binding;
#[path = "layout.rs"]
pub(crate) mod layout;
#[path = "preset.rs"]
mod preset;
use layout::{Area, Layout, Missing};
pub use preset::{preset_names, run_named, Preset};
pub(crate) use preset::{read_preset, run_at};
use serde_json::json;
use serde_json::{Map, Number, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

const MAX_SOURCE: usize = 262_144;
const MAX_STEPS: usize = 1_000_000;

#[derive(Debug, Clone)]
pub struct RgScriptDiagnostic {
    pub file: Option<PathBuf>,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl std::fmt::Display for RgScriptDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&tr!(
            script_diagnostic_location,
            self.line,
            self.column,
            self.message
        ))
    }
}

pub trait RgScriptExecutor {
    fn cancelled(&self) -> bool {
        false
    }
    fn module_checkpoint(&mut self) -> Result<(), ScriptError> {
        Ok(())
    }
    fn configure(&mut self, _preset: &Preset) -> Result<(), ScriptError> {
        Ok(())
    }
    fn checkpoint(
        &mut self,
        _line: usize,
        _locals: impl FnOnce() -> Value,
    ) -> Result<(), ScriptError> {
        Ok(())
    }
    fn debug_checkpoint(
        &mut self,
        _file: &Path,
        line: usize,
        _column: usize,
        _forced: bool,
        _frames: &[String],
        locals: impl FnOnce() -> Value,
    ) -> Result<(), ScriptError> {
        self.checkpoint(line, locals)
    }
    fn debug_error(
        &mut self,
        _file: &Path,
        _line: usize,
        _column: usize,
        _name: &str,
        _depth: usize,
    ) {
    }
    fn call(&mut self, action: &str, _arguments: &[Value]) -> Result<Value, ScriptError> {
        Err(ScriptError::Execution(tr!(
            script_unregistered_action,
            action
        )))
    }
    fn print(&mut self, values: &[Value]) {
        println!(
            "{}",
            values
                .iter()
                .map(display_value)
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
}

#[derive(Debug, Clone)]
pub enum RgScriptValue {
    Json(Value),
    Function,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Number(f64),
    String(String),
    Symbol(String),
    Eof,
}

#[derive(Debug, Clone)]
struct Spanned {
    token: Token,
    line: usize,
    column: usize,
}

fn lex(source: &str) -> Result<Vec<Spanned>, ScriptError> {
    if source.len() > MAX_SOURCE {
        return Err(ScriptError::Execution(tr!(
            script_source_size_limit,
            MAX_SOURCE
        )));
    }
    let source = source.trim_start_matches('\u{feff}');
    let bytes = source.as_bytes();
    let advance = |at: &mut usize, line: &mut usize, column: &mut usize| {
        let ch = source[*at..].chars().next().unwrap();
        *at += ch.len_utf8();
        if ch == '\n' {
            *line += 1;
            *column = 1;
        } else {
            *column += 1;
        }
        ch
    };
    let mut at = 0;
    let mut line = 1;
    let mut column = 1;
    let mut result = Vec::new();
    while at < bytes.len() {
        let c = source[at..].chars().next().unwrap();
        if c.is_ascii_whitespace() {
            advance(&mut at, &mut line, &mut column);
            continue;
        }
        if c == '#' || (c == '/' && bytes.get(at + 1) == Some(&b'/')) {
            while at < bytes.len() && bytes[at] != b'\n' {
                advance(&mut at, &mut line, &mut column);
            }
            continue;
        }
        if c == '/' && bytes.get(at + 1) == Some(&b'*') {
            at += 2;
            column += 2;
            while at + 1 < bytes.len() && !(bytes[at] == b'*' && bytes[at + 1] == b'/') {
                advance(&mut at, &mut line, &mut column);
            }
            if at + 1 >= bytes.len() {
                return Err(error(line, column, tr!(unterminated_comment)));
            }
            at += 2;
            column += 2;
            continue;
        }
        let start_line = line;
        let start_column = column;
        if c == '\'' || c == '"' {
            let quote = c as u8;
            at += 1;
            column += 1;
            let mut text = String::new();
            let mut closed = false;
            while at < bytes.len() {
                let ch = advance(&mut at, &mut line, &mut column);
                if ch == quote as char {
                    closed = true;
                    break;
                }
                if ch == '\\' {
                    if at >= bytes.len() {
                        break;
                    }
                    let escaped = advance(&mut at, &mut line, &mut column);
                    text.push(match escaped {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        '\\' => '\\',
                        '\'' => '\'',
                        '"' => '"',
                        other => other,
                    });
                } else {
                    text.push(ch);
                }
            }
            if !closed {
                return Err(error(start_line, start_column, tr!(unterminated_string)));
            }
            result.push(Spanned {
                token: Token::String(text),
                line: start_line,
                column: start_column,
            });
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && bytes.get(at + 1).is_some_and(u8::is_ascii_digit)) {
            let start = at;
            if c == '0' && matches!(bytes.get(at + 1), Some(b'x' | b'X' | b'b' | b'B')) {
                at += 2;
                column += 2;
                while at < bytes.len() && (bytes[at] as char).is_ascii_hexdigit() {
                    at += 1;
                    column += 1;
                }
                let text = &source[start..at];
                let radix = if text.as_bytes()[1].eq_ignore_ascii_case(&b'x') {
                    16
                } else {
                    2
                };
                let value = u64::from_str_radix(&text[2..], radix)
                    .map_err(|_| error(start_line, start_column, tr!(invalid_number)))?;
                result.push(Spanned {
                    token: Token::Number(value as f64),
                    line: start_line,
                    column: start_column,
                });
            } else {
                while at < bytes.len() && (bytes[at] as char).is_ascii_digit() {
                    at += 1;
                    column += 1;
                }
                if bytes.get(at) == Some(&b'.') {
                    at += 1;
                    column += 1;
                    while at < bytes.len() && (bytes[at] as char).is_ascii_digit() {
                        at += 1;
                        column += 1;
                    }
                }
                if matches!(bytes.get(at), Some(b'e' | b'E')) {
                    at += 1;
                    column += 1;
                    if matches!(bytes.get(at), Some(b'+' | b'-')) {
                        at += 1;
                        column += 1;
                    }
                    while at < bytes.len() && (bytes[at] as char).is_ascii_digit() {
                        at += 1;
                        column += 1;
                    }
                }
                let value = source[start..at]
                    .parse::<f64>()
                    .map_err(|_| error(start_line, start_column, tr!(invalid_number)))?;
                if !value.is_finite() {
                    return Err(error(
                        start_line,
                        start_column,
                        tr!(the_number_must_be_finite),
                    ));
                }
                result.push(Spanned {
                    token: Token::Number(value),
                    line: start_line,
                    column: start_column,
                });
            }
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = at;
            for ch in source[at..].chars() {
                if !ch.is_alphanumeric() && ch != '_' {
                    break;
                }
                at += ch.len_utf8();
                column += 1;
            }
            result.push(Spanned {
                token: Token::Ident(source[start..at].to_string()),
                line: start_line,
                column: start_column,
            });
            continue;
        }
        let mut symbol = c.to_string();
        for size in [3usize, 2] {
            if let Some(candidate) = source.get(at..at + size) {
                if matches!(
                    candidate,
                    "..."
                        | ".."
                        | "=>"
                        | "=="
                        | "!="
                        | "<="
                        | ">="
                        | "&&"
                        | "||"
                        | "??"
                        | "?."
                        | "+="
                        | "-="
                        | "*="
                        | "/="
                        | "%="
                        | "++"
                        | "--"
                ) {
                    symbol = candidate.to_string();
                    at += size;
                    column += size;
                    result.push(Spanned {
                        token: Token::Symbol(symbol.clone()),
                        line: start_line,
                        column: start_column,
                    });
                    break;
                }
            }
        }
        if result
            .last()
            .is_some_and(|s| s.line == start_line && s.column == start_column)
        {
            continue;
        }
        at += c.len_utf8();
        column += 1;
        result.push(Spanned {
            token: Token::Symbol(symbol),
            line: start_line,
            column: start_column,
        });
    }
    result.push(Spanned {
        token: Token::Eof,
        line,
        column,
    });
    Ok(result)
}

fn error(line: usize, column: usize, message: impl Into<String>) -> ScriptError {
    ScriptError::Diagnostic(Box::new(RgScriptDiagnostic {
        file: None,
        line,
        column,
        message: message.into(),
    }))
}

#[derive(Debug, Clone)]
enum Expr {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Name(String),
    Array(Vec<Expr>),
    Object(Vec<(String, Expr)>),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Conditional(Box<Expr>, Box<Expr>, Box<Expr>),
    Assign(String, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>, bool),
    Postfix(Box<Expr>, f64),
    Propagate(Box<Expr>),
    Is(Box<Expr>, Box<Pattern>),
    Switch(Box<Expr>, Vec<Arm>),
    Slice(Box<Expr>, [Option<Box<Expr>>; 3], bool),
    Member(Box<Expr>, String, bool),
    Index(Box<Expr>, Box<Expr>, bool),
    Function(Vec<Param>, Vec<Stmt>, Annotation),
    Spread(Box<Expr>),
}

#[derive(Debug, Clone)]
enum Stmt {
    Empty,
    Line(usize, usize, Box<Stmt>),
    Import(Import),
    Export(Vec<(String, String)>, Option<Box<Stmt>>),
    ForEach(Binding, Expr, Box<Stmt>),
    Expr(Expr),
    Let(Binding, Expr, bool, Annotation),
    Block(Vec<Stmt>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    While(Expr, Box<Stmt>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    Return(Option<Expr>),
    Function(String, Vec<Param>, Vec<Stmt>, Annotation),
    Break,
    Continue,
    Throw(Expr),
    Try(Box<Handler>),
}

#[derive(Debug, Clone)]
struct Param {
    binding: Binding,
    ty: Annotation,
    default: Option<Expr>,
    rest: bool,
}
impl Param {
    fn simple(name: String) -> Self {
        Self {
            binding: Binding::Name(name),
            ty: None,
            default: None,
            rest: false,
        }
    }
}

struct Parser {
    tokens: Vec<Spanned>,
    at: usize,
    constants: HashMap<String, f64>,
    statement_depth: usize,
}
impl Parser {
    fn new(tokens: Vec<Spanned>) -> Self {
        Self {
            tokens,
            at: 0,
            constants: HashMap::new(),
            statement_depth: 0,
        }
    }
    fn current(&self) -> &Spanned {
        &self.tokens[self.at]
    }
    fn is(&self, value: &str) -> bool {
        match &self.current().token {
            Token::Ident(v) | Token::Symbol(v) => v == value,
            _ => false,
        }
    }
    fn take(&mut self, value: &str) -> bool {
        if self.is(value) {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn need(&mut self, value: &str) -> Result<(), ScriptError> {
        if self.take(value) {
            Ok(())
        } else {
            Err(error(
                self.current().line,
                self.current().column,
                tr!(script_expected_value, value),
            ))
        }
    }
    fn ident(&mut self) -> Result<String, ScriptError> {
        match &self.current().token {
            Token::Ident(v) => {
                let v = v.clone();
                self.at += 1;
                Ok(v)
            }
            _ => Err(error(
                self.current().line,
                self.current().column,
                tr!(expected_an_identifier),
            )),
        }
    }
    fn program(&mut self) -> Result<Vec<Stmt>, ScriptError> {
        let mut out = Vec::new();
        while !matches!(self.current().token, Token::Eof) {
            out.push(self.statement()?);
        }
        Ok(out)
    }
    fn statement(&mut self) -> Result<Stmt, ScriptError> {
        let line = self.current().line;
        let column = self.current().column;
        self.statement_depth += 1;
        let stmt = self.parse_stmt()?;
        self.statement_depth -= 1;
        Ok(
            if matches!(stmt, Stmt::Block(_) | Stmt::Empty | Stmt::Function(..)) {
                stmt
            } else {
                Stmt::Line(line, column, Box::new(stmt))
            },
        )
    }
    fn parse_stmt(&mut self) -> Result<Stmt, ScriptError> {
        if self.take("import") {
            return self.import();
        }
        if self.take("export") {
            return self.export();
        }
        if self.take(";") {
            return Ok(Stmt::Empty);
        }
        if self.take("{") {
            let mut v = Vec::new();
            while !self.take("}") {
                if matches!(self.current().token, Token::Eof) {
                    return Err(error(
                        self.current().line,
                        self.current().column,
                        tr!(unclosed_code_block),
                    ));
                }
                v.push(self.statement()?);
            }
            return Ok(Stmt::Block(v));
        }
        if self.take("let") || self.take("const") {
            let constant = self.tokens[self.at - 1].token == Token::Ident("const".into());
            let name = self.binding()?;
            let ty = self.annotation()?;
            self.need("=")?;
            let value = self.expression(1)?;
            self.need(";")?;
            return Ok(Stmt::Let(name, value, constant, ty));
        }
        if self.take("fn") || self.take("function") {
            let name = self.ident()?;
            let (params, body, result) = self.function_parts()?;
            return Ok(Stmt::Function(name, params, body, result));
        }
        if self.take("if") {
            self.need("(")?;
            let c = self.expression(1)?;
            self.need(")")?;
            let yes = self.statement()?;
            let no = self
                .take("else")
                .then(|| self.statement())
                .transpose()?
                .map(Box::new);
            return Ok(Stmt::If(c, Box::new(yes), no));
        }
        if self.take("while") {
            self.need("(")?;
            let c = self.expression(1)?;
            self.need(")")?;
            return Ok(Stmt::While(c, Box::new(self.statement()?)));
        }
        if self.take("for") {
            self.need("(")?;
            if self.is("let") || self.is("const") {
                let at = self.at;
                self.at += 1;
                let name = self.binding()?;
                if self.take("in") || self.take("of") {
                    let values = self.expression(1)?;
                    self.need(")")?;
                    return Ok(Stmt::ForEach(name, values, Box::new(self.statement()?)));
                }
                self.at = at;
            }
            let init = if self.take(";") {
                None
            } else if self.is("let") || self.is("const") {
                let s = self.statement()?;
                Some(Box::new(s))
            } else {
                let e = self.expression(1)?;
                self.need(";")?;
                Some(Box::new(Stmt::Expr(e)))
            };
            let cond = if self.take(";") {
                None
            } else {
                let e = self.expression(1)?;
                self.need(";")?;
                Some(e)
            };
            let upd = if self.take(")") {
                None
            } else {
                let e = self.expression(1)?;
                self.need(")")?;
                Some(e)
            };
            return Ok(Stmt::For(init, cond, upd, Box::new(self.statement()?)));
        }
        if self.take("return") {
            let e = if self.is(";") {
                None
            } else {
                Some(self.expression(1)?)
            };
            self.need(";")?;
            return Ok(Stmt::Return(e));
        }
        if self.take("break") {
            self.need(";")?;
            return Ok(Stmt::Break);
        }
        if self.take("continue") {
            self.need(";")?;
            return Ok(Stmt::Continue);
        }
        if self.take("throw") {
            let e = self.expression(1)?;
            self.need(";")?;
            return Ok(Stmt::Throw(e));
        }
        if self.take("try") {
            return self.handler();
        }
        let e = self.expression(1)?;
        self.need(";")?;
        Ok(Stmt::Expr(e))
    }
    fn param(&mut self) -> Result<Param, ScriptError> {
        let rest = self.take("...");
        let mut param = Param {
            binding: self.binding()?,
            ty: self.annotation()?,
            rest,
            default: None,
        };
        if self.take("=") {
            param.default = Some(self.expression(1)?);
        }
        Ok(param)
    }
    fn parameters(&mut self) -> Result<Vec<Param>, ScriptError> {
        self.need("(")?;
        let mut p = Vec::new();
        if !self.take(")") {
            loop {
                p.push(self.param()?);
                if self.take(")") {
                    break;
                }
                if p.last().is_some_and(|p| p.rest) {
                    return Err(self.fail(tr!(script_rest_parameter_not_last)));
                }
                self.need(",")?;
            }
        }
        Ok(p)
    }
    fn function_parts(&mut self) -> Result<(Vec<Param>, Vec<Stmt>, Annotation), ScriptError> {
        let p = self.parameters()?;
        let result = self.annotation()?;
        self.need("{")?;
        let mut body = Vec::new();
        while !self.take("}") {
            body.push(self.statement()?);
        }
        Ok((p, body, result))
    }
    fn expression(&mut self, min: u8) -> Result<Expr, ScriptError> {
        let mut left = self.prefix()?;
        loop {
            if min <= 6 && self.take("is") {
                left = Expr::Is(Box::new(left), Box::new(self.pattern(0)?));
                continue;
            }
            if min <= 2 && self.take("switch") {
                left = Expr::Switch(Box::new(left), self.arms()?);
                continue;
            }
            if min <= 2 && self.take("?") {
                let yes = self.expression(1)?;
                self.need(":")?;
                let no = self.expression(2)?;
                left = Expr::Conditional(Box::new(left), Box::new(yes), Box::new(no));
                continue;
            }
            let op = match &self.current().token {
                Token::Symbol(v) | Token::Ident(v) => v.clone(),
                _ => String::new(),
            };
            let pri = precedence(&op);
            if op == "%"
                && matches!(self.tokens.get(self.at+1).map(|token|&token.token),
                Some(Token::Symbol(s)) if s == "," || s == ")")
            {
                break;
            }
            if pri < min || pri == 0 {
                break;
            }
            self.at += 1;
            let right = self.expression(if pri == 1 { pri } else { pri + 1 })?;
            left = if op == "="
                || op == "+="
                || op == "-="
                || op == "*="
                || op == "/="
                || op == "%="
            {
                Expr::Assign(op, Box::new(left), Box::new(right))
            } else {
                Expr::Binary(op, Box::new(left), Box::new(right))
            };
        }
        Ok(left)
    }
    fn arrow(&mut self, params: Vec<Param>, result: Annotation) -> Result<Expr, ScriptError> {
        let body = if self.is("{") {
            vec![self.statement()?]
        } else {
            vec![Stmt::Return(Some(self.expression(1)?))]
        };
        Ok(Expr::Function(params, body, result))
    }
    fn prefix(&mut self) -> Result<Expr, ScriptError> {
        let token = self.current().clone();
        let mut left = match token.token {
            Token::Number(n) => {
                self.at += 1;
                Expr::Number(n)
            }
            Token::String(s) => {
                self.at += 1;
                Expr::String(s)
            }
            Token::Ident(ref n) if n == "true" || n == "false" => {
                self.at += 1;
                Expr::Bool(n == "true")
            }
            Token::Ident(ref n) if n == "null" => {
                self.at += 1;
                Expr::Null
            }
            Token::Ident(ref n) if n == "fn" || n == "function" => {
                self.at += 1;
                let (p, b, result) = self.function_parts()?;
                Expr::Function(p, b, result)
            }
            Token::Ident(ref n) if n == "not" => {
                self.at += 1;
                Expr::Unary(n.clone(), Box::new(self.prefix()?))
            }
            Token::Ident(n) => {
                self.at += 1;
                if self.take("=>") {
                    self.arrow(vec![Param::simple(n)], None)?
                } else {
                    Expr::Name(n)
                }
            }
            Token::Symbol(ref s) if s == "..." => {
                self.at += 1;
                Expr::Spread(Box::new(self.expression(1)?))
            }
            Token::Symbol(ref s) if s == "(" => {
                if self.is_arrow() {
                    let params = self.parameters()?;
                    let result = self.annotation()?;
                    self.need("=>")?;
                    self.arrow(params, result)?
                } else {
                    self.at += 1;
                    let e = self.expression(1)?;
                    self.need(")")?;
                    e
                }
            }
            Token::Symbol(ref s) if s == "[" => {
                self.at += 1;
                let mut v = Vec::new();
                if !self.take("]") {
                    loop {
                        v.push(self.expression(1)?);
                        if self.take("]") {
                            break;
                        }
                        self.need(",")?;
                    }
                }
                Expr::Array(v)
            }
            Token::Symbol(ref s) if s == "{" => {
                self.at += 1;
                let mut v = Vec::new();
                if !self.take("}") {
                    loop {
                        if self.take("...") {
                            v.push((String::new(), Expr::Spread(Box::new(self.expression(1)?))));
                            if self.take("}") {
                                break;
                            }
                            self.need(",")?;
                            continue;
                        }
                        let k = match self.current().token.clone() {
                            Token::Ident(x) | Token::String(x) => {
                                self.at += 1;
                                x
                            }
                            _ => {
                                return Err(error(
                                    token.line,
                                    token.column,
                                    tr!(invalid_object_key),
                                ))
                            }
                        };
                        let value = if self.take(":") {
                            self.expression(1)?
                        } else {
                            Expr::Name(k.clone())
                        };
                        v.push((k, value));
                        if self.take("}") {
                            break;
                        }
                        self.need(",")?;
                    }
                }
                Expr::Object(v)
            }
            Token::Symbol(ref s) if s == "!" || s == "not" || s == "-" || s == "+" => {
                self.at += 1;
                Expr::Unary(s.clone(), Box::new(self.prefix()?))
            }
            _ => return Err(error(token.line, token.column, tr!(invalid_expression))),
        };
        loop {
            let optional = self.take("?.");
            if self.take(".") || (optional && !self.is("[") && !self.is("(")) {
                let n = self.ident()?;
                left = Expr::Member(Box::new(left), n, optional);
            } else if self.take("[") {
                let mut parts = [None, None, None];
                let mut i = 0;
                loop {
                    if !self.is(":") && !self.is("]") {
                        parts[i] = Some(Box::new(self.expression(1)?));
                    }
                    if i == 2 || !self.take(":") {
                        break;
                    }
                    i += 1;
                }
                self.need("]")?;
                left = if i == 0 {
                    Expr::Index(
                        Box::new(left),
                        parts[0].take().ok_or_else(|| {
                            error(token.line, token.column, tr!(an_index_cannot_be_empty))
                        })?,
                        optional,
                    )
                } else {
                    Expr::Slice(Box::new(left), parts, optional)
                };
            } else if self.take("(") {
                let mut a = Vec::new();
                if !self.take(")") {
                    loop {
                        a.push(self.expression(1)?);
                        if self.take(")") {
                            break;
                        }
                        self.need(",")?;
                    }
                }
                left = Expr::Call(Box::new(left), a, optional);
            } else if self.take("++") {
                left = Expr::Postfix(Box::new(left), 1.0);
            } else if self.take("--") {
                left = Expr::Postfix(Box::new(left), -1.0);
            } else if self.is("?")
                && matches!(
                    self.tokens.get(self.at + 1).map(|t| &t.token),
                    Some(Token::Symbol(s)) if matches!(s.as_str(), ";" | ")" | "," | "]" | "}" | ":" | "." | "==" | "!=" | "&&" | "||" | "*" | "/" | "%")
                )
            {
                self.at += 1;
                left = Expr::Propagate(Box::new(left));
            } else {
                break;
            }
        }
        Ok(left)
    }
}
fn precedence(op: &str) -> u8 {
    match op {
        "=" | "+=" | "-=" | "*=" | "/=" | "%=" => 1,
        "??" => 2,
        "||" | "or" => 3,
        "&&" | "and" => 4,
        "==" | "!=" => 5,
        "<" | ">" | "<=" | ">=" | "~" => 6,
        "+" | "-" => 7,
        "*" | "/" | "%" => 8,
        _ => 0,
    }
}

#[derive(Clone)]
struct Env(Rc<RefCell<Frame>>);
#[derive(Default)]
struct Frame {
    vars: HashMap<String, Runtime>,
    types: HashMap<String, Arc<Type>>,
    imports: HashMap<String, (Rc<Module>, String)>,
    constants: HashSet<String>,
    file: Option<Rc<PathBuf>>,
    exporting: bool,
    parent: Option<Env>,
}
#[derive(Clone)]
enum Runtime {
    Json(Value),
    Enum(String),
    Record(BTreeMap<String, Runtime>),
    Outcome(Variant, Rc<Runtime>),
    Collection(Collection),
    List(Array),
    Module(Rc<Module>),
    Function(Rc<Function>),
    Native(String, Box<Runtime>),
}
struct Function {
    name: String,
    params: Vec<Param>,
    body: Vec<Stmt>,
    result: Annotation,
    closure: Env,
}
impl Env {
    fn new(parent: Option<Env>) -> Self {
        Self(Rc::new(RefCell::new(Frame {
            file: parent.as_ref().and_then(|p| p.0.borrow().file.clone()),
            exporting: parent.as_ref().is_some_and(|p| p.0.borrow().exporting),
            parent,
            ..Default::default()
        })))
    }
    fn define(&self, n: String, v: Runtime) {
        self.0.borrow_mut().vars.insert(n, v);
    }
    fn get(&self, n: &str) -> Option<Runtime> {
        let frame = self.0.borrow();
        if let Some(v) = frame.vars.get(n) {
            Some(v.clone())
        } else if let Some((module, name)) = frame.imports.get(n) {
            module.get(name)
        } else if let Some(parent) = &frame.parent {
            parent.get(n)
        } else {
            (!schemas::variants(n).is_empty()).then(|| Runtime::Enum(n.to_owned()))
        }
    }
}
fn enum_literal(namespace: &str, member: &str) -> Result<&'static str, String> {
    let variants = schemas::variants(namespace);
    if let Some(&(_, value)) = variants.iter().find(|(key, _)| *key == member) {
        return Ok(value);
    }
    if let Some(&(correct, _)) = variants
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(member))
    {
        return Err(tr!(
            script_unknown_enum_member_suggestion,
            namespace,
            member,
            correct
        ));
    }
    Err(tr!(script_unknown_enum_member, namespace, member))
}
enum Flow {
    Normal,
    Return(Runtime),
    Break,
    Continue,
}
fn json_value(v: &Runtime) -> Value {
    match v {
        Runtime::Json(v) => v.clone(),
        Runtime::Enum(name) => Value::Object(
            schemas::variants(name)
                .iter()
                .map(|&(n, v)| (n.to_owned(), Value::String(v.to_owned())))
                .collect(),
        ),
        Runtime::Record(fields) => Value::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), json_value(v)))
                .collect(),
        ),
        Runtime::List(items) => items.json(),
        Runtime::Outcome(kind, value) => kind.json(value),
        Runtime::Collection(c) => c.snapshot(),
        Runtime::Module(module) => module.snapshot(),
        Runtime::Function(_) => Value::Null,
        Runtime::Native(_, _) => Value::Null,
    }
}
fn truth(v: &Runtime) -> bool {
    match v {
        Runtime::Json(Value::Bool(b)) => *b,
        Runtime::Json(Value::Null) => false,
        Runtime::Json(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Runtime::Json(Value::String(s)) => !s.is_empty(),
        Runtime::Json(Value::Array(a)) => !a.is_empty(),
        Runtime::List(a) => a.len() != 0,
        Runtime::Json(Value::Object(o)) => !o.is_empty(),
        Runtime::Record(fields) => !fields.is_empty(),
        _ => true,
    }
}
fn num(v: &Runtime) -> Result<f64, ScriptError> {
    match v {
        Runtime::Json(Value::Number(n)) => n
            .as_f64()
            .ok_or_else(|| ScriptError::Execution(tr!(invalid_number).into())),
        Runtime::Json(Value::String(s)) => s
            .parse()
            .map_err(|_| ScriptError::Execution(tr!(expected_a_number).into())),
        _ => Err(ScriptError::Execution(tr!(expected_a_number).into())),
    }
}
fn from_num(n: f64) -> Runtime {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        return Runtime::Json((n as i64).into());
    }
    Runtime::Json(
        Number::from_f64(n)
            .map(Value::Number)
            .unwrap_or(Value::Null),
    )
}
fn display_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        _ => v.to_string(),
    }
}

struct Evaluator<'a, E: RgScriptExecutor> {
    env: Env,
    frames: Vec<String>,
    modules: Modules,
    exec: &'a mut E,
    steps: usize,
    depth: usize,
    pending: Option<Interrupt>,
    propagating: Option<Family>,
}
impl<'a, E: RgScriptExecutor> Evaluator<'a, E> {
    fn eval(&mut self, e: &Expr, env: &Env) -> Result<Runtime, ScriptError> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err(ScriptError::Execution(
                tr!(script_execution_step_limit).into(),
            ));
        }
        match e {
            Expr::Null => Ok(Runtime::Json(Value::Null)),
            Expr::Bool(v) => Ok(Runtime::Json(Value::Bool(*v))),
            Expr::Number(v) => Ok(from_num(*v)),
            Expr::String(v) => Ok(Runtime::Json(Value::String(v.clone()))),
            Expr::Name(n) => env
                .get(n)
                .ok_or_else(|| ScriptError::Execution(tr!(script_undefined_identifier, n))),
            Expr::Array(a) => {
                let entries = self.runtime_values(a, env)?;
                Ok(Self::list(entries))
            }
            Expr::Spread(_) => Err(ScriptError::Execution(
                tr!(script_invalid_spread_context).into(),
            )),
            Expr::Object(a) => {
                let mut o = BTreeMap::new();
                for (k, x) in a {
                    if let Expr::Spread(base) = x {
                        o.extend(self.eval(base, env)?.into_fields()?);
                        continue;
                    }
                    o.insert(k.clone(), self.eval(x, env)?);
                }
                Ok(Runtime::Record(o))
            }
            Expr::Unary(op, x) => {
                let v = self.eval(x, env)?;
                match op.as_str() {
                    "!" | "not" => Ok(Runtime::Json(Value::Bool(!truth(&v)))),
                    "-" => Ok(from_num(-num(&v)?)),
                    "+" => Ok(from_num(num(&v)?)),
                    _ => Err(ScriptError::Execution(tr!(invalid_unary_operator).into())),
                }
            }
            Expr::Binary(op, a, b) => {
                if op == "&&" || op == "and" {
                    return Ok(Runtime::Json(json!(self.condition(e, env)?.is_some())));
                }
                let l = self.eval(a, env)?;
                if op == "||" || op == "or" {
                    if truth(&l) {
                        return Ok(Runtime::Json(Value::Bool(true)));
                    }
                }
                if op == "??" && matches!(l, Runtime::Json(Value::Null)) {
                    return self.eval(b, env);
                } else if op == "??" {
                    return Ok(l);
                }
                let r = self.eval(b, env)?;
                binary(op, &l, &r)
            }
            Expr::Conditional(c, a, b) => {
                if let Some(local) = self.condition(c, env)? {
                    self.eval(a, &local)
                } else {
                    self.eval(b, env)
                }
            }
            Expr::Is(expr, pattern) => {
                let value = self.eval(expr, env)?;
                Ok(Runtime::Json(json!(pattern.capture(&value).is_some())))
            }
            Expr::Switch(expr, arms) => {
                let value = self.eval(expr, env)?;
                self.choose(&value, arms, env)
            }
            Expr::Assign(op, target, value) => {
                let replacement = self.eval(value, env)?;
                let v = if op == "=" {
                    replacement
                } else {
                    let old = self.eval(target, env)?;
                    binary(&op[0..1], &old, &replacement)?
                };
                self.assign(target, v.clone(), env)?;
                Ok(v)
            }
            Expr::Member(base, name, opt) => {
                if let Expr::Name(ns) = &**base {
                    if ns == "option" && name == "none" && env.get(ns).is_none() {
                        return Ok(Variant::None.with(Runtime::Json(Value::Null)));
                    }
                    if ns == "math" && name == "pi" && env.get(ns).is_none() {
                        return Ok(from_num(std::f64::consts::PI));
                    }
                }
                let r = self.eval(base, env)?;
                if matches!(r, Runtime::Json(Value::Null)) && *opt {
                    return Ok(Runtime::Json(Value::Null));
                }
                if has_method(&r, name) {
                    Ok(Runtime::Native(name.clone(), Box::new(r)))
                } else {
                    get_member(&r, name)
                }
            }
            Expr::Index(base, index, opt) => {
                let r = self.eval(base, env)?;
                if matches!(r, Runtime::Json(Value::Null)) && *opt {
                    return Ok(Runtime::Json(Value::Null));
                }
                let k = json_value(&self.eval(index, env)?);
                get_index(&r, &k)
            }
            Expr::Function(p, b, result) => Ok(Runtime::Function(Rc::new(Function {
                name: "fn".into(),
                params: p.clone(),
                body: b.clone(),
                result: result.clone(),
                closure: env.clone(),
            }))),
            Expr::Postfix(target, delta) => {
                let old = self.eval(target, env)?;
                self.assign(target, from_num(num(&old)? + delta), env)?;
                Ok(old)
            }
            Expr::Propagate(value) => {
                if env.0.borrow().exporting {
                    return Err(ScriptError::Execution(
                        tr!(script_module_top_level_propagation).into(),
                    ));
                }
                let r = self.eval(value, env)?;
                self.propagate(r)
            }
            Expr::Slice(base, parts, optional) => {
                let value = json_value(&self.eval(base, env)?);
                if *optional && value.is_null() {
                    return Ok(Runtime::Json(Value::Null));
                }
                let mut bounds = [None; 3];
                for (i, p) in parts.iter().enumerate() {
                    if let Some(v) = p {
                        bounds[i] = Some(num(&self.eval(v, env)?)? as i64)
                    }
                }
                Ok(Runtime::from_json(slice(value, bounds)?))
            }
            Expr::Call(c, args, optional) => {
                let f = match &**c {
                    Expr::Name(name) if env.get(name).is_none() => Runtime::Json(json!(name)),
                    Expr::Member(base, member, _) if matches!(&**base,Expr::Name(ns) if env.get(ns).is_none()) =>
                    {
                        let Expr::Name(ns) = &**base else {
                            unreachable!()
                        };
                        Runtime::Json(json!(format!("{ns}.{member}")))
                    }
                    _ => self.eval(c, env)?,
                };
                if *optional && matches!(f, Runtime::Json(Value::Null)) {
                    return Ok(f);
                }
                if matches!(&f,Runtime::Json(Value::String(name)) if name=="result.attempt") {
                    let cb = self.callback(args, env)?;
                    return self.attempt(cb, env);
                }
                if let Runtime::Json(Value::String(action)) = &f {
                    if matches!(
                        action.as_str(),
                        "option.some" | "option.fromNullable" | "result.ok" | "result.err"
                    ) {
                        let v = self.callback(args, env)?;
                        let kind = match action.as_str() {
                            "result.ok" => Variant::Ok,
                            "result.err" => Variant::Err,
                            "option.fromNullable" if matches!(v, Runtime::Json(Value::Null)) => {
                                Variant::None
                            }
                            _ => Variant::Some,
                        };
                        return Ok(kind.with(v));
                    }
                }
                if matches!(&f,Runtime::Json(Value::String(name)) if name=="waitUntil") {
                    let cb = self.eval(
                        args.first().ok_or_else(|| {
                            ScriptError::Execution(
                                tr!(script_wait_condition_function_required).into(),
                            )
                        })?,
                        env,
                    )?;
                    let timeout = if let Some(s) = args.get(1) {
                        num(&self.eval(s, env)?)?
                    } else {
                        30.
                    };
                    let start = std::time::Instant::now();
                    while !truth(&self.call(cb.clone(), vec![], env)?) {
                        if start.elapsed().as_secs_f64() >= timeout {
                            return Err(ScriptError::Execution(
                                tr!(script_wait_condition_timeout).into(),
                            ));
                        }
                        self.exec.call("wait", &[json!(0.05)])?;
                    }
                    return Ok(Runtime::Json(Value::Null));
                }
                if let Runtime::Native(name, receiver) = &f {
                    if let Some((kind, payload)) = Variant::read(receiver) {
                        return self.outcome_method(kind, payload, name, args, env);
                    }
                    if let Runtime::List(array) = &**receiver {
                        match name.as_str() {
                            "map" | "filter" | "reduce" | "find" | "findIndex" | "some"
                            | "every" | "forEach" => {
                                return self.iterate(name, &array.values(), args, env)
                            }
                            "push" | "pop" | "shift" | "unshift" | "reverse" => {
                                let av = self.runtime_values(args, env)?;
                                return array.change(name, av);
                            }
                            "concat" => {
                                let mut items = array.values();
                                for item in self.runtime_values(args, env)? {
                                    if let Runtime::List(list) = item {
                                        items.extend(list.values())
                                    } else {
                                        items.push(item)
                                    }
                                }
                                return Ok(Self::list(items));
                            }
                            _ => (),
                        }
                    }
                }
                if let Runtime::Function(_) = &f {
                    let av = self.runtime_values(args, env)?;
                    return self.invoke(f, av);
                }
                let av = self.values(args, env)?;
                if let (Expr::Member(base, _, _), Runtime::Native(name, receiver)) = (&**c, &f) {
                    if let Runtime::Collection(c) = &**receiver {
                        return c.call(name, av).map(Runtime::normalized);
                    }
                    if matches!(
                        &**receiver,
                        Runtime::Record(_) | Runtime::Json(Value::Object(_))
                    ) {
                        return self.object_method(
                            base,
                            (**receiver).clone().into_fields()?,
                            name,
                            av,
                            env,
                        );
                    }
                }
                self.call(f, av, env)
            }
        }
    }
    fn values(&mut self, expressions: &[Expr], env: &Env) -> Result<Vec<Value>, ScriptError> {
        let mut values = Vec::new();
        for arg in expressions {
            if let Expr::Spread(e) = arg {
                let Runtime::List(items) = self.eval(e, env)? else {
                    return Err(ScriptError::Execution(
                        tr!(script_spread_requires_array).into(),
                    ));
                };
                values.extend(items.values().iter().map(json_value));
            } else {
                values.push(json_value(&self.eval(arg, env)?));
            }
        }
        Ok(values)
    }
    fn iterate(
        &mut self,
        name: &str,
        items: &[Runtime],
        args: &[Expr],
        env: &Env,
    ) -> Result<Runtime, ScriptError> {
        let callback = self.callback(args, env)?;
        let mut acc = args.get(1).map(|e| self.eval(e, env)).transpose()?;
        let mut output = vec![];
        for (index, value) in items.iter().enumerate() {
            let i = from_num(index as f64);
            if name == "reduce" {
                acc = Some(match acc {
                    Some(a) => self.invoke(callback.clone(), vec![a, value.clone(), i])?,
                    None => value.clone(),
                });
                continue;
            }
            let result = self.invoke(callback.clone(), vec![value.clone(), i])?;
            match name {
                "map" => output.push(result),
                "filter" if truth(&result) => output.push(value.clone()),
                "find" if truth(&result) => return Ok(value.clone()),
                "findIndex" if truth(&result) => return Ok(from_num(index as f64)),
                "some" if truth(&result) => return Ok(Runtime::Json(json!(true))),
                "every" if !truth(&result) => return Ok(Runtime::Json(json!(false))),
                _ => (),
            }
        }
        Ok(match name {
            "map" | "filter" => Self::list(output),
            "reduce" => acc.unwrap_or(Runtime::Json(Value::Null)),
            "every" => Runtime::Json(json!(true)),
            "some" => Runtime::Json(json!(false)),
            "findIndex" => from_num(-1.),
            _ => Runtime::Json(Value::Null),
        })
    }
    fn assign(&mut self, target: &Expr, v: Runtime, env: &Env) -> Result<(), ScriptError> {
        self.write(target, v, env, false)
    }
    fn write(
        &mut self,
        target: &Expr,
        v: Runtime,
        env: &Env,
        mutating: bool,
    ) -> Result<(), ScriptError> {
        match target {
            Expr::Name(n) => env.update(n, v, mutating),
            Expr::Member(base, name, _) => {
                let mut fields = self.eval(base, env)?.into_fields()?;
                fields.insert(name.clone(), v);
                self.write(base, Runtime::Record(fields), env, true)
            }
            Expr::Index(base, index, _) => {
                let container = self.eval(base, env)?;
                let k = json_value(&self.eval(index, env)?);
                if let Runtime::List(list) = &container {
                    return list.set(&k, v);
                }
                let Value::String(name) = k else {
                    return Err(ScriptError::Execution(tr!(script_read_only_index).into()));
                };
                let mut fields = container.into_fields()?;
                fields.insert(name, v);
                self.write(base, Runtime::Record(fields), env, true)
            }
            Expr::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    self.assign(item, get_index(&v, &json!(i))?, env)?;
                }
                Ok(())
            }
            Expr::Object(fields) => {
                for (key, item) in fields {
                    self.assign(item, get_member(&v, key)?, env)?;
                }
                Ok(())
            }
            _ => Err(ScriptError::Execution(
                tr!(invalid_assignment_target).into(),
            )),
        }
    }
    fn call(&mut self, f: Runtime, args: Vec<Value>, _env: &Env) -> Result<Runtime, ScriptError> {
        if matches!(f, Runtime::Function(_)) {
            self.invoke(f, args.into_iter().map(Runtime::from_json).collect())
        } else {
            self.external(f, args).map(Runtime::normalized)
        }
    }
    fn invoke(&mut self, f: Runtime, args: Vec<Runtime>) -> Result<Runtime, ScriptError> {
        if self.depth >= 48 {
            return Err(ScriptError::Execution(tr!(script_recursion_limit).into()));
        }
        self.depth += 1;
        let result = if let Runtime::Function(fun) = &f {
            let ty = fun.result.clone();
            self.frames.push(fun.name.clone());
            let returned = self.boundary(|this| this.call_inner(f, args));
            self.frames.pop();
            returned.and_then(|value| {
                if let Some(ty) = ty {
                    ty.enforce(&value, tr!(return_value))?;
                }
                Ok(value)
            })
        } else {
            self.call_inner(f, args)
        };
        self.depth -= 1;
        result
    }
    fn call_inner(&mut self, f: Runtime, args: Vec<Runtime>) -> Result<Runtime, ScriptError> {
        match f {
            Runtime::Function(fun) => {
                let local = Env::new(Some(fun.closure.clone()));
                local.0.borrow_mut().exporting = false;
                for (i, p) in fun.params.iter().enumerate() {
                    if p.rest {
                        self.bind_param(
                            &local,
                            p,
                            Some(Self::list(args.get(i..).unwrap_or_default().to_vec())),
                            false,
                        )?;
                    } else {
                        self.bind_param(&local, p, args.get(i).cloned(), false)?;
                    }
                }
                match self.block(&fun.body, &local)? {
                    Flow::Normal => {}
                    Flow::Return(v) => return Ok(v),
                    Flow::Break | Flow::Continue => {
                        return Err(ScriptError::Execution(
                            tr!(script_loop_control_outside_loop).into(),
                        ))
                    }
                }
                Ok(Runtime::Json(Value::Null))
            }
            other => self
                .external(other, args.iter().map(json_value).collect())
                .map(Runtime::normalized),
        }
    }
    fn external(&mut self, f: Runtime, args: Vec<Value>) -> Result<Runtime, ScriptError> {
        match f {
            Runtime::Native(name, receiver) => self.native(&name, *receiver, args),
            Runtime::Json(Value::String(name)) if name == "assert" => {
                if args
                    .first()
                    .is_some_and(|value| truth(&Runtime::Json(value.clone())))
                {
                    Ok(Runtime::Json(Value::Null))
                } else {
                    Err(ScriptError::Execution(tr!(assertion_failed).into()))
                }
            }
            Runtime::Json(Value::String(name)) => match name.as_str() {
                "Map" | "Set" => Collection::create(name == "Map", args),
                "print" | "log" => {
                    self.exec.print(&args);
                    Ok(Runtime::Json(Value::Null))
                }
                "str" => Ok(Runtime::Json(json!(display_value(
                    args.first().unwrap_or(&Value::Null)
                )))),
                "len" => get_member(
                    &Runtime::Json(args.first().cloned().unwrap_or_default()),
                    "length",
                ),
                "number" => Ok(from_num(num(&Runtime::Json(
                    args.first().cloned().unwrap_or_default(),
                ))?)),
                _ => Ok(Runtime::Json(self.exec.call(&name, &args)?)),
            },
            Runtime::Json(Value::Null) => Err(ScriptError::Execution(tr!(cannot_call_null).into())),
            _ => Err(ScriptError::Execution(
                tr!(this_value_is_not_callable).into(),
            )),
        }
    }
    fn native(&mut self, name: &str, r: Runtime, args: Vec<Value>) -> Result<Runtime, ScriptError> {
        let r = match r {
            Runtime::List(list) => Runtime::Json(list.json()),
            other => other,
        };
        let a = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
        match (name, r) {
            ("join", Runtime::Json(Value::Array(v))) => Ok(Runtime::Json(Value::String(
                v.iter()
                    .map(display_value)
                    .collect::<Vec<_>>()
                    .join(a(0).as_str().unwrap_or(",")),
            ))),
            ("includes", Runtime::Json(Value::Array(v))) => {
                Ok(Runtime::Json(Value::Bool(v.contains(&a(0)))))
            }
            ("includes", Runtime::Json(Value::String(v))) => Ok(Runtime::Json(Value::Bool(
                v.contains(a(0).as_str().unwrap_or("")),
            ))),
            ("trim", Runtime::Json(Value::String(v))) => {
                Ok(Runtime::Json(Value::String(v.trim().into())))
            }
            ("upper", Runtime::Json(Value::String(v))) => {
                Ok(Runtime::Json(Value::String(v.to_uppercase())))
            }
            ("lower", Runtime::Json(Value::String(v))) => {
                Ok(Runtime::Json(Value::String(v.to_lowercase())))
            }
            ("split", Runtime::Json(Value::String(v))) => Ok(Runtime::Json(Value::Array(
                v.split(a(0).as_str().unwrap_or(" "))
                    .map(|x| Value::String(x.into()))
                    .collect(),
            ))),
            ("replace" | "replaceAll", Runtime::Json(Value::String(s))) => {
                let count = if name == "replace" { 1 } else { usize::MAX };
                Ok(Runtime::Json(json!(s.replacen(
                    a(0).as_str().unwrap_or(""),
                    a(1).as_str().unwrap_or(""),
                    count
                ))))
            }
            ("repeat", Runtime::Json(Value::String(s))) => {
                let count = a(0).as_u64().unwrap_or(0) as usize;
                if s.len().saturating_mul(count) > 16 * 1024 * 1024 {
                    return Err(ScriptError::Execution(
                        tr!(repeated_text_is_too_long).into(),
                    ));
                }
                Ok(Runtime::Json(Value::String(s.repeat(count))))
            }
            ("concat", Runtime::Json(Value::Array(mut items))) => {
                for arg in args {
                    match arg {
                        Value::Array(vals) => items.extend(vals),
                        v => items.push(v),
                    }
                }
                Ok(Runtime::Json(Value::Array(items)))
            }
            ("indexOf", Runtime::Json(Value::Array(items))) => Ok(from_num(
                items
                    .iter()
                    .position(|v| *v == a(0))
                    .map_or(-1.0, |i| i as f64),
            )),
            ("length", x) => get_member(&x, "length"),
            (_, _) => Err(ScriptError::Execution(tr!(
                script_member_method_unavailable,
                name
            ))),
        }
    }
    fn exec_stmt(&mut self, s: &Stmt, env: &Env) -> Result<Flow, ScriptError> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err(ScriptError::Execution(
                tr!(script_execution_step_limit).into(),
            ));
        }
        match s {
            Stmt::Line(line, column, stmt) => {
                let file = env.0.borrow().file.clone().unwrap();
                let forced = matches!(&**stmt,Stmt::Expr(Expr::Call(callee,_,_)) if matches!(&**callee,Expr::Name(n) if n=="breakpoint" && env.get(n).is_none()));
                self.exec
                    .debug_checkpoint(&file, *line, *column, forced, &self.frames, || {
                        let mut vars = Map::new();
                        let mut frame = Some(env.clone());
                        while let Some(current) = frame {
                            let item = current.0.borrow();
                            if item.parent.is_none() {
                                break;
                            }
                            for (name, value) in &item.vars {
                                if matches!(
                                    value,
                                    Runtime::Json(_)
                                        | Runtime::Record(_)
                                        | Runtime::List(_)
                                        | Runtime::Collection(_)
                                        | Runtime::Outcome(..)
                                ) {
                                    vars.entry(name.clone())
                                        .or_insert_with(|| json_value(value));
                                }
                            }
                            frame = item.parent.clone();
                        }
                        Value::Object(vars)
                    })?;
                let result = self.exec_stmt(stmt, env);
                if result.is_err()
                    && !matches!(self.pending, Some(Interrupt::Return(_)))
                    && !self.exec.cancelled()
                {
                    self.exec.debug_error(
                        &file,
                        *line,
                        *column,
                        self.frames.last().unwrap(),
                        self.frames.len(),
                    );
                }
                result.map_err(|err| match err {
                    ScriptError::Execution(msg) => error(*line, *column, msg).in_file(&file),
                    e => e,
                })
            }
            Stmt::Import(import) => self.import_into(import, env),
            Stmt::Export(_, Some(statement)) => self.exec_stmt(statement, env),
            Stmt::Export(_, None) => Ok(Flow::Normal),
            Stmt::ForEach(name, values, body) => {
                let values = match self.eval(values, env)? {
                    Runtime::List(a) => a.values(),
                    Runtime::Record(fields) => fields
                        .into_keys()
                        .map(|key| Runtime::Json(Value::String(key)))
                        .collect(),
                    Runtime::Json(Value::Object(o)) => o
                        .keys()
                        .cloned()
                        .map(|key| Runtime::Json(Value::String(key)))
                        .collect(),
                    _ => {
                        return Err(ScriptError::Execution(
                            tr!(script_iteration_requires_collection).into(),
                        ))
                    }
                };
                for value in values {
                    let local = Env::new(Some(env.clone()));
                    self.bind_value(&local, name, value, false)?;
                    match self.exec_stmt(body, &local)? {
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        Flow::Break => break,
                        _ => {}
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::Empty => Ok(Flow::Normal),
            Stmt::Expr(e) => {
                self.eval(e, env)?;
                Ok(Flow::Normal)
            }
            Stmt::Let(n, e, constant, ty) => {
                let v = self.eval(e, env)?;
                self.bind_typed(env, n, v, *constant, ty)?;
                Ok(Flow::Normal)
            }
            Stmt::Block(v) => {
                let local = Env::new(Some(env.clone()));
                self.block(v, &local)
            }
            Stmt::Function(n, p, b, result) => {
                env.declare(
                    n,
                    Runtime::Function(Rc::new(Function {
                        name: n.clone(),
                        params: p.clone(),
                        body: b.clone(),
                        result: result.clone(),
                        closure: env.clone(),
                    })),
                    true,
                )?;
                Ok(Flow::Normal)
            }
            Stmt::If(c, a, b) => {
                if let Some(local) = self.condition(c, env)? {
                    self.exec_stmt(a, &local)
                } else if let Some(b) = b {
                    self.exec_stmt(b, env)
                } else {
                    Ok(Flow::Normal)
                }
            }
            Stmt::While(c, b) => {
                while let Some(local) = self.condition(c, env)? {
                    match self.exec_stmt(b, &local)? {
                        Flow::Break => break,
                        Flow::Continue => continue,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        Flow::Normal => {}
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::For(i, c, u, b) => {
                let mut local = Env::new(Some(env.clone()));
                if let Some(i) = i {
                    self.exec_stmt(i, &local)?;
                }
                loop {
                    let current = if let Some(c) = c {
                        let Some(current) = self.condition(c, &local)? else {
                            break;
                        };
                        current
                    } else {
                        local.clone()
                    };
                    match self.exec_stmt(b, &current)? {
                        Flow::Break => break,
                        Flow::Continue => {}
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        Flow::Normal => {}
                    }
                    drop(current);
                    if Rc::strong_count(&local.0) > 1 {
                        local = local.fork();
                    }
                    if let Some(u) = u {
                        self.eval(u, &local)?;
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::Return(_) if env.0.borrow().exporting => Err(ScriptError::Execution(
                tr!(script_module_top_level_return).into(),
            )),
            Stmt::Return(e) => Ok(Flow::Return(if let Some(e) = e {
                self.eval(e, env)?
            } else {
                Runtime::Json(Value::Null)
            })),
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
            Stmt::Throw(e) => {
                let v = self.eval(e, env)?;
                let msg = display_value(&json_value(&v));
                self.pending = Some(Interrupt::Throw(v));
                Err(ScriptError::Execution(msg))
            }
            Stmt::Try(handler) => self.handle(handler, env),
        }
    }
    fn block(&mut self, program: &[Stmt], env: &Env) -> Result<Flow, ScriptError> {
        for declaration in program.iter().filter_map(Stmt::function) {
            self.exec_stmt(declaration, env)?;
        }
        for s in program.iter().filter(|s| s.function().is_none()) {
            match self.exec_stmt(s, env)? {
                Flow::Normal => {}
                flow => return Ok(flow),
            }
        }
        Ok(Flow::Normal)
    }
}

fn binary(op: &str, l: &Runtime, r: &Runtime) -> Result<Runtime, ScriptError> {
    match op {
        "+" => {
            if let (Runtime::Json(Value::String(_)), _) | (_, Runtime::Json(Value::String(_))) =
                (l, r)
            {
                Ok(Runtime::Json(Value::String(format!(
                    "{}{}",
                    display_value(&json_value(l)),
                    display_value(&json_value(r))
                ))))
            } else {
                Ok(from_num(num(l)? + num(r)?))
            }
        }
        "-" => Ok(from_num(num(l)? - num(r)?)),
        "*" => Ok(from_num(num(l)? * num(r)?)),
        "/" => {
            let n = num(r)?;
            if n == 0.0 {
                return Err(ScriptError::Execution(tr!(cannot_divide_by_zero).into()));
            }
            Ok(from_num(num(l)? / n))
        }
        "%" => Ok(from_num(num(l)? % num(r)?)),
        "==" | "!=" => {
            let equal = match (l, r) {
                (Runtime::Json(Value::Number(a)), Runtime::Json(Value::Number(b))) => {
                    a.as_f64() == b.as_f64()
                }
                _ => json_value(l) == json_value(r),
            };
            Ok(Runtime::Json(Value::Bool(equal == (op == "=="))))
        }
        "<" | ">" | "<=" | ">=" => {
            let (a, b) = (num(l)?, num(r)?);
            Ok(Runtime::Json(Value::Bool(match op {
                "<" => a < b,
                ">" => a > b,
                "<=" => a <= b,
                _ => a >= b,
            })))
        }
        "~" => Ok(Runtime::Json(Value::Bool(wildcard(
            &display_value(&json_value(l)),
            &display_value(&json_value(r)),
        )))),
        "&&" | "and" => Ok(Runtime::Json(Value::Bool(truth(l) && truth(r)))),
        "||" | "or" => Ok(Runtime::Json(Value::Bool(truth(l) || truth(r)))),
        _ => Err(ScriptError::Execution(tr!(script_unknown_operator, op))),
    }
}
fn has_method(v: &Runtime, n: &str) -> bool {
    if let Some((kind, _)) = Variant::read(v) {
        return kind.method(n);
    }
    matches!(
        (v, n),
        (
            Runtime::Collection(_),
            "get" | "set" | "add" | "has" | "delete" | "keys" | "values" | "entries" | "clear"
        ) | (
            Runtime::Json(Value::Object(_)) | Runtime::Record(_),
            "keys" | "values" | "entries" | "has" | "delete"
        ) | (
            Runtime::List(_),
            "push"
                | "pop"
                | "shift"
                | "unshift"
                | "join"
                | "includes"
                | "reverse"
                | "map"
                | "filter"
                | "reduce"
                | "find"
                | "findIndex"
                | "some"
                | "every"
                | "forEach"
                | "concat"
                | "indexOf"
        ) | (
            Runtime::Json(Value::String(_)),
            "trim" | "upper" | "lower" | "split" | "includes" | "replace" | "replaceAll" | "repeat"
        )
    )
}
fn get_member(v: &Runtime, n: &str) -> Result<Runtime, ScriptError> {
    if let Some((kind, payload)) = Variant::read(v) {
        return kind.member(payload, n);
    }
    match v {
        Runtime::Enum(namespace) => enum_literal(namespace, n)
            .map(|value| Runtime::Json(Value::String(value.into())))
            .map_err(ScriptError::Execution),
        Runtime::List(items) if n == "length" => Ok(from_num(items.len() as f64)),
        Runtime::Collection(c) if n == "size" => Ok(from_num(c.size() as f64)),
        Runtime::Module(module) => module
            .get(n)
            .ok_or_else(|| ScriptError::Execution(tr!(script_module_missing_export, n))),
        Runtime::Record(fields) => Ok(fields.get(n).cloned().unwrap_or(Runtime::Json(Value::Null))),
        Runtime::Json(Value::Object(o)) => {
            Ok(Runtime::from_json(o.get(n).cloned().unwrap_or(Value::Null)))
        }
        Runtime::Json(Value::Array(a)) if n == "length" => {
            Ok(Runtime::Json(Value::Number((a.len() as u64).into())))
        }
        Runtime::Json(Value::String(s)) if n == "length" => Ok(Runtime::Json(Value::Number(
            (s.chars().count() as u64).into(),
        ))),
        _ => Err(ScriptError::Execution(tr!(script_unknown_member, n))),
    }
}
fn get_index(v: &Runtime, k: &Value) -> Result<Runtime, ScriptError> {
    match (v, k) {
        (Runtime::List(items), Value::Number(n)) => n
            .as_u64()
            .and_then(|i| items.get(i as usize))
            .ok_or_else(|| ScriptError::Execution(tr!(array_index_out_of_bounds).into())),
        (Runtime::Enum(_) | Runtime::Module(_) | Runtime::Record(_), Value::String(name)) => {
            get_member(v, name)
        }
        (Runtime::Json(Value::Array(a)), Value::Number(n)) => Ok(Runtime::Json(
            a.get(n.as_u64().unwrap_or(u64::MAX) as usize)
                .cloned()
                .unwrap_or(Value::Null),
        )),
        (Runtime::Json(Value::String(s)), Value::Number(n)) => Ok(Runtime::Json(
            s.chars()
                .nth(n.as_u64().unwrap_or(u64::MAX) as usize)
                .map(|x| Value::String(x.to_string()))
                .unwrap_or(Value::Null),
        )),
        (Runtime::Json(Value::Object(o)), Value::String(k)) => {
            Ok(Runtime::from_json(o.get(k).cloned().unwrap_or(Value::Null)))
        }
        _ => Err(ScriptError::Execution(tr!(invalid_index).into())),
    }
}
pub fn run_rgscript<E: RgScriptExecutor>(
    source: &str,
    executor: &mut E,
) -> Result<Value, ScriptError> {
    run_named(source, None, executor)
}
fn slice(value: Value, [start, end, step]: [Option<i64>; 3]) -> Result<Value, ScriptError> {
    let step = step.unwrap_or(1);
    if step == 0 {
        return Err(ScriptError::Execution(
            tr!(slice_step_cannot_be_zero).into(),
        ));
    }
    let string = value.is_string();
    let values = match value {
        Value::Array(v) => v,
        Value::String(v) => v.chars().map(|c| json!(c)).collect(),
        _ => {
            return Err(ScriptError::Execution(
                tr!(script_expected_array_or_string).into(),
            ))
        }
    };
    let n = values.len() as i64;
    let (lo, hi) = if step > 0 { (0, n) } else { (-1, n - 1) };
    let clamp = |v: i64| if v < 0 { n + v } else { v }.clamp(lo, hi);
    let mut i = start.map(clamp).unwrap_or(if step > 0 { lo } else { hi });
    let end = end.map(clamp).unwrap_or(if step > 0 { hi } else { lo });
    let mut out = Vec::new();
    while if step > 0 { i < end } else { i > end } {
        out.push(values[i as usize].clone());
        i = i.saturating_add(step);
    }
    Ok(if string {
        Value::String(out.iter().map(display_value).collect())
    } else {
        Value::Array(out)
    })
}

pub(crate) fn wildcard(value: &str, pattern: &str) -> bool {
    let mut text = value.chars().peekable();
    let mut pat = pattern.chars().peekable();
    let mut star = None;
    while let Some(&ch) = text.peek() {
        match pat.peek().copied() {
            Some('*') => {
                pat.next();
                star = Some((text.clone(), pat.clone()));
            }
            Some(c) if c == '?' || c == ch => {
                pat.next();
                text.next();
            }
            _ => {
                if let Some((t, p)) = &mut star {
                    if t.next().is_none() {
                        return false;
                    }
                    text = t.clone();
                    pat = p.clone();
                } else {
                    return false;
                }
            }
        }
    }
    pat.all(|c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    struct E;
    impl RgScriptExecutor for E {
        fn call(&mut self, a: &str, args: &[Value]) -> Result<Value, ScriptError> {
            match a {
                "print" => {
                    self.print(args);
                    Ok(Value::Null)
                }
                "add" => Ok(json!(args[0].as_f64().unwrap() + args[1].as_f64().unwrap())),
                _ => Err(ScriptError::Execution(a.into())),
            }
        }
    }
    #[test]
    fn thrown_text_cannot_override_the_actual_location() {
        let text = tr!(script_diagnostic_location, 98, 76, "payload");
        let source = format!("fn f() {{\n  throw {};\n}}\nf();", json!(text));
        let failure = run_rgscript(&source, &mut E).unwrap_err();
        let diagnostic = failure.diagnostic().unwrap();
        assert_eq!((diagnostic.line, diagnostic.column), (2, 3));
        assert_eq!(diagnostic.message, text);
    }
    #[test]
    fn enums_use_schema_values_and_respect_lexical_bindings() {
        let source = r#"
            const formats = MediaFormat;
            fn shadow(OutputFormat) { return [OutputFormat.Apng, OutputFormat.missing]; }
            return [OutputFormat.APng, EffectKind.Fill, formats["WebP"],
                    Easing.EaseInOut, shadow({Apng: "custom"})];
        "#;
        let values = run_rgscript(source, &mut E).unwrap();
        assert_eq!(
            values,
            json!(["APng", "Fill", "webp", "ease-in-out", ["custom", null]])
        );
    }
    #[test]
    fn invalid_enum_members_are_not_null_or_default_formats() {
        for source in [
            "start({format:OutputFormat.Apng});",
            "const format=OutputFormat; return format['Apng'];",
            r#"preset "p" {record {format Apng;} script {}}"#,
        ] {
            let message = run_rgscript(source, &mut E).unwrap_err().to_string();
            assert!(
                message.contains("OutputFormat.Apng") && message.contains("OutputFormat.APng"),
                "{message}"
            );
        }
        let message = run_rgscript("return GifQuality.Ultra;", &mut E)
            .unwrap_err()
            .to_string();
        assert!(message.contains("GifQuality.Ultra"));
    }
    #[test]
    fn annotations_reject_wrong_values_at_bind_call_and_return() {
        for source in [
            "let n:number='1';",
            "let n:number=1; n='wrong';",
            "fn f(n:number){return n;} f(false);",
            "fn f(n:number='bad'){return n;} f();",
            "fn f(...v:number[]){return v;} f(1,'2');",
            "fn f():number {return '1';} f();",
            "fn f():number {} f();",
            "const f=(v:number):string=>v; f(1);",
            "fn f():Result<number,string>{result.err(1)?;} f();",
            "let v:Option<string>=option.some(1);",
            "let v:number[]=[1]; let alias=v; alias[0]='x';",
            "let a=[]; fn f(v:number[]){v.push(1);} f(a); a.unshift('x');",
            "fn f():number[]{return [1];} let a=f(); a.push('x');",
            "let a:number[][]=[[1]]; let b=a[0]; b.push('x');",
            "let a:number[]=[1]; let obj={a}; let copy={...obj}; copy.a.push('x');",
            "let a=[]; let wrapped:Option<number[]>=option.some(a); wrapped.value.push('x');",
            "let rect:Rectangle={x:0,y:0,width:'1',height:1};",
        ] {
            assert!(run_rgscript(source, &mut E).is_err(), "{source}");
        }
    }
    #[test]
    fn array_aliases_share_writes_and_failed_checks_are_atomic() {
        run_rgscript(
            r#"
            let rows:number[][]=[];
            let alias=rows;
            let row=[];
            assert(result.attempt(()=>alias.push(row,['bad'])).isErr);
            assert(rows.length==0);
            row.push('free');
            alias.push([1]);
            assert(rows.length==1);
            alias[0][0]=4;
            assert(rows[0][0]==4);
            let f=(n:number=2):number=>n+1;
            assert(f()==3);
            const resultValue:Result<number,string>=result.ok(2);
            assert(resultValue.value==2);
            const values:(number|string)[]=[1];
            values.push('text');
            assert(values.length==2);
        "#,
            &mut E,
        )
        .unwrap();
    }
    #[test]
    fn executes_values_and_control() {
        let mut e = E;
        let v = run_rgscript(
            "let n=0; for(let i=0;i<5;i++){n+=i;} assert(n==10);",
            &mut e,
        )
        .unwrap();
        assert_eq!(v, Value::Null)
    }
    #[test]
    fn executes_functions() {
        let mut e = E;
        let v = run_rgscript(
            "fn add(a,b){return a+b;} let x=add(2,3); assert(x==5);",
            &mut e,
        )
        .unwrap();
        assert_eq!(v, Value::Null)
    }
}
