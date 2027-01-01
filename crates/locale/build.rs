use std::{collections::BTreeMap, env, fmt::Write, fs, path::PathBuf};

fn catalog(language: &str) -> BTreeMap<String, String> {
    let path = format!("resources/{language}.toml");
    println!("cargo:rerun-if-changed={path}");
    let source = fs::read_to_string(&path).unwrap();
    toml::from_str(&source).unwrap_or_else(|error| panic!("{path}: {error}"))
}

// Explicit positions keep the call signature stable when a translator reorders words.
fn fields<'a>(key: &str, text: &'a str) -> BTreeMap<usize, &'a str> {
    let mut args = BTreeMap::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '{' if !chars.as_str().starts_with('{') => {
                let (field, tail) = chars
                    .as_str()
                    .split_once('}')
                    .unwrap_or_else(|| panic!("{key}: missing }}"));
                let (index, spec) = field.split_once(':').unwrap_or((field, ""));
                let index = index.parse().unwrap_or_else(|_| {
                    panic!("{key}: expected a numbered placeholder, got {{{field}}}")
                });
                if let Some(previous) = args.insert(index, spec) {
                    assert_eq!(
                        previous, spec,
                        "{key}: inconsistent format for argument {index}"
                    );
                }
                chars = tail.chars();
            }
            '{' | '}' => assert_eq!(chars.next(), Some(c), "{key}: unmatched brace"),
            _ => {}
        }
    }
    args
}

fn main() {
    let en = catalog("en");
    let mut zh = catalog("zh-Hans");
    let mut source = String::new();
    for (key, english) in en {
        let chinese = zh
            .remove(&key)
            .unwrap_or_else(|| panic!("zh-Hans: missing {key}"));
        assert!(
            !english.is_empty() && !chinese.is_empty(),
            "{key}: empty translation"
        );
        assert!(
            key.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_'),
            "Invalid key {key}"
        );
        let fields_en = fields(&key, &english);
        assert_eq!(
            fields_en,
            fields(&key, &chinese),
            "{key}: inconsistent placeholders"
        );
        if fields_en.is_empty() {
            let literal = |s: &str| s.replace("{{", "{").replace("}}", "}");
            writeln!(source, "#[inline] pub fn {key}() -> &'static str {{ if crate::english() {{ {:?} }} else {{ {:?} }} }}", literal(&english), literal(&chinese)).unwrap();
            continue;
        }
        let mut params = String::new();
        let mut args = String::new();
        for (position, (index, spec)) in fields_en.into_iter().enumerate() {
            assert_eq!(position, index, "{key}: expected argument {position}");
            let bound = match spec.chars().last() {
                Some('?') => "Debug",
                Some('X') => "UpperHex",
                Some('x') => "LowerHex",
                _ => "Display",
            };
            write!(params, "a{index}: impl std::fmt::{bound},").unwrap();
            write!(args, ", a{index}").unwrap();
        }
        writeln!(source, "pub fn {key}({params}) -> String {{ if crate::english() {{ format!({english:?}{args}) }} else {{ format!({chinese:?}{args}) }} }}").unwrap();
    }
    if let Some(extra) = zh.keys().next() {
        panic!("en: missing {extra}");
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(output.join("translations.rs"), source).unwrap();
}
