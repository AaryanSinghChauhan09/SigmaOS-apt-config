//! SigmaOS-apt-config — apt.conf-style scoped configuration store.
//!
//! SigmaOS-native component's `apt-config`: parses the `apt.conf` configuration
//! language — scoped keys joined by `::`, `//` comments, quoted or bare
//! values, and `{ item; item; };` list blocks — into a flat map, and supports
//! `get`/`set`/`dump`. This is the mechanism half of apt configuration; policy
//! (which keys are valid) lives in callers, keeping mechanism and policy
//! separate.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

/// Errors raised by this component.
#[derive(Debug, thiserror::Error)]
pub enum ComponentError {
    /// A configuration line could not be parsed.
    #[error("malformed config line: {0}")]
    Malformed(String),
    /// A list block was opened but never closed.
    #[error("unterminated list block")]
    UnterminatedList,
}

/// Result alias for component operations.
pub type ComponentResult<T> = Result<T, ComponentError>;

/// A parsed configuration value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// A scalar (quoted string content or bare token).
    Scalar(String),
    /// A `{ a; b; c; };` list of scalars.
    List(Vec<String>),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Scalar(s) => write!(f, "\"{}\"", s),
            Value::List(items) => {
                write!(f, "{{")?;
                for it in items {
                    write!(f, " \"{}\";", it)?;
                }
                write!(f, " }}")
            }
        }
    }
}

/// Flat map of scoped config key → value. Keys use the `::` separator
/// (`Dir::Etc::SourceList`). Lookups are case-insensitive like real
/// apt (`dir::etc::sourceparts` finds `Dir::Etc::sourceparts`); the
/// first-seen spelling is preserved for `dump`. `BTreeMap` keeps
/// `dump` output deterministic.
#[derive(Debug, Default)]
pub struct Config {
    /// lowercase key → value
    map: BTreeMap<String, Value>,
    /// lowercase key → display spelling
    names: BTreeMap<String, String>,
}

fn canon(key: &str) -> String {
    key.to_ascii_lowercase()
}

impl Config {
    /// Empty configuration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse `apt.conf` text into a `Config`. Supports the full apt.conf
    /// grammar: `Key "value";`, `Key "v";` inside nested `{ ... };` scope
    /// blocks, and `{ "a"; "b"; };` list blocks. `//` comments are stripped
    /// outside quoted strings.
    pub fn parse(input: &str) -> ComponentResult<Self> {
        let toks = tokenize(input);
        let mut cfg = Config::new();
        let mut pos = 0usize;
        parse_scope(&toks, &mut pos, "", &mut cfg)?;
        Ok(cfg)
    }

    /// Merge `other` into `self` with apt's conf.d semantics: scalars are
    /// overwritten by the later file, while list values append (real apt
    /// concatenates `{ ... };` items across `Dir::Etc::Parts` files).
    pub fn merge(&mut self, other: Config) {
        for (k, v) in other.map {
            match (self.map.get_mut(&k), v) {
                (Some(Value::List(dst)), Value::List(src)) => dst.extend(src),
                (_, v) => {
                    self.map.insert(k.clone(), v);
                    if let Some(name) = other.names.get(&k) {
                        self.names.insert(k, name.clone());
                    }
                }
            }
        }
    }

    /// Load and merge a whole apt config tree the way apt does:
    /// `main` file first, then `*.conf` parts in lexical order.
    /// Missing files are skipped; unreadable files error.
    pub fn load_tree(main: impl AsRef<Path>, parts_dir: impl AsRef<Path>) -> ComponentResult<Self> {
        let mut cfg = Config::new();
        let main = main.as_ref();
        if main.is_file() {
            cfg.merge(Config::parse(&std::fs::read_to_string(main).map_err(
                |_| ComponentError::Malformed(format!("cannot read {}", main.display())),
            )?)?);
        }
        let dir = parts_dir.as_ref();
        if dir.is_dir() {
            let mut names: Vec<_> = std::fs::read_dir(dir)
                .map_err(|_| ComponentError::Malformed(format!("cannot read {}", dir.display())))?
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".conf"))
                .collect();
            names.sort();
            for n in names {
                let p = dir.join(&n);
                if p.is_file() {
                    cfg.merge(Config::parse(&std::fs::read_to_string(&p).map_err(
                        |_| ComponentError::Malformed(format!("cannot read {}", p.display())),
                    )?)?);
                }
            }
        }
        Ok(cfg)
    }

    fn put(&mut self, key: &str, value: Value) {
        let k = canon(key);
        self.names
            .entry(k.clone())
            .or_insert_with(|| key.to_string());
        self.map.insert(k, value);
    }

    /// Get a value by scoped key (case-insensitive).
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.map.get(&canon(key))
    }

    /// Get a scalar value as `&str` (empty for lists).
    pub fn get_str(&self, key: &str) -> Option<&str> {
        match self.map.get(&canon(key)) {
            Some(Value::Scalar(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Set a scalar value.
    pub fn set(&mut self, key: &str, value: &str) {
        self.put(key, Value::Scalar(value.to_string()));
    }

    /// Set a list value.
    pub fn set_list(&mut self, key: &str, items: Vec<String>) {
        self.put(key, Value::List(items));
    }

    /// Remove a key (case-insensitive).
    pub fn remove(&mut self, key: &str) -> Option<Value> {
        let k = canon(key);
        self.names.remove(&k);
        self.map.remove(&k)
    }

    /// Number of keys.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// All keys in sorted order (display spelling preserved).
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.names.values().map(String::as_str)
    }

    /// Render back to apt.conf text (sorted by key for determinism).
    pub fn dump(&self) -> String {
        let mut out = String::new();
        for (k, v) in &self.map {
            out.push_str(self.names.get(k).map(String::as_str).unwrap_or(k));
            out.push(' ');
            out.push_str(&v.to_string());
            out.push_str(";\n");
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Tokenizer + recursive-descent parser for the apt.conf grammar.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    /// Bare word / scoped key (`Dir::Etc::SourceList`, `true`, `8080`).
    Word(String),
    /// Double-quoted string content.
    Str(String),
    /// `{`, `}`, or `;`.
    Sym(char),
}

/// Tokenize apt.conf text: `//` comments outside quotes, `"..."` strings
/// (with `\"`/`\\` escapes), `{ } ;` punctuation, whitespace-separated
/// words.
fn tokenize(input: &str) -> Vec<Tok> {
    let mut toks = Vec::new();
    let b = input.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i] as char;
        match c {
            c if c.is_whitespace() => i += 1,
            '/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            '{' | '}' | ';' => {
                toks.push(Tok::Sym(c));
                i += 1;
            }
            '"' => {
                i += 1;
                let mut s = String::new();
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' && i + 1 < b.len() {
                        i += 1;
                    }
                    s.push(b[i] as char);
                    i += 1;
                }
                i += 1; // closing quote (or EOF)
                toks.push(Tok::Str(s));
            }
            _ => {
                let start = i;
                while i < b.len() {
                    let c = b[i] as char;
                    if c.is_whitespace()
                        || matches!(c, '{' | '}' | ';' | '"')
                        || (c == '/' && b.get(i + 1) == Some(&b'/'))
                    {
                        break;
                    }
                    i += 1;
                }
                toks.push(Tok::Word(input[start..i].to_string()));
            }
        }
    }
    toks
}

/// Parse a scope's contents until `}` or EOF, prefixing keys with
/// `prefix` (`Dir::Etc` style, `::`-joined, empty at top level).
fn parse_scope(
    toks: &[Tok],
    pos: &mut usize,
    prefix: &str,
    cfg: &mut Config,
) -> ComponentResult<()> {
    while *pos < toks.len() {
        match &toks[*pos] {
            Tok::Sym('}') => {
                *pos += 1;
                return Ok(());
            }
            Tok::Sym(_) => {
                *pos += 1;
            }
            Tok::Str(_) => {
                return Err(ComponentError::Malformed("bare string".into()));
            }
            Tok::Word(key) => {
                let key = key.clone();
                *pos += 1;
                match toks.get(*pos) {
                    Some(Tok::Sym('{')) => {
                        *pos += 1;
                        if is_list_block(toks, *pos) {
                            let items = parse_list(toks, pos)?;
                            let full = join_key(prefix, &key);
                            cfg.put(&full, Value::List(items));
                        } else {
                            let full = join_key(prefix, &key);
                            parse_scope(toks, pos, &full, cfg)?;
                        }
                    }
                    Some(Tok::Str(_)) | Some(Tok::Word(_)) => {
                        let v = match toks.get(*pos) {
                            Some(Tok::Str(s)) => {
                                *pos += 1;
                                Value::Scalar(s.clone())
                            }
                            Some(Tok::Word(w)) => {
                                *pos += 1;
                                Value::Scalar(w.clone())
                            }
                            _ => unreachable!(),
                        };
                        expect_semi(toks, pos)?;
                        let full = join_key(prefix, &key);
                        cfg.put(&full, v);
                    }
                    _ => return Err(ComponentError::Malformed(key)),
                }
            }
        }
    }
    Ok(())
}

/// Whether the tokens starting at `pos` (just after `{`) form a list
/// block: items are `value ;` pairs until the matching `}`.
fn is_list_block(toks: &[Tok], pos: usize) -> bool {
    match toks.get(pos) {
        // `{ "a"; ... }` or `{ foo; ... }` — a value token followed by `;`
        Some(Tok::Str(_)) => matches!(toks.get(pos + 1), Some(Tok::Sym(';'))),
        Some(Tok::Word(_)) => matches!(toks.get(pos + 1), Some(Tok::Sym(';'))),
        _ => false,
    }
}

/// Parse `{ item; item; ... }` — caller already consumed `{`.
fn parse_list(toks: &[Tok], pos: &mut usize) -> ComponentResult<Vec<String>> {
    let mut items = Vec::new();
    loop {
        match toks.get(*pos) {
            Some(Tok::Sym('}')) => {
                *pos += 1;
                return Ok(items);
            }
            Some(Tok::Sym(';')) => {
                *pos += 1;
            }
            Some(Tok::Str(s)) => {
                items.push(s.clone());
                *pos += 1;
                expect_semi(toks, pos)?;
            }
            Some(Tok::Word(w)) => {
                items.push(w.clone());
                *pos += 1;
                expect_semi(toks, pos)?;
            }
            _ => return Err(ComponentError::UnterminatedList),
        }
    }
}

fn expect_semi(toks: &[Tok], pos: &mut usize) -> ComponentResult<()> {
    match toks.get(*pos) {
        Some(Tok::Sym(';')) => {
            *pos += 1;
            Ok(())
        }
        _ => Err(ComponentError::Malformed("expected ';'".into())),
    }
}

fn join_key(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_string()
    } else {
        format!("{}::{}", prefix, key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "// comment\nDir::Etc::SourceList \"/etc/apt/sources.list\";\nDir::Etc::SourceParts \"/etc/apt/sources.list.d\";\nAPT::Keep-Downloaded-Packages \"true\";\nDebug::NoLocking 1;\n";

    #[test]
    fn parses_scoped_keys() {
        let c = Config::parse(SAMPLE).unwrap();
        assert_eq!(
            c.get_str("Dir::Etc::SourceList"),
            Some("/etc/apt/sources.list")
        );
        assert_eq!(c.get_str("APT::Keep-Downloaded-Packages"), Some("true"));
        assert_eq!(c.get_str("Debug::NoLocking"), Some("1"));
    }

    #[test]
    fn comments_and_blanks_ignored() {
        let c = Config::parse("// only a comment\n\n   \n").unwrap();
        assert!(c.is_empty());
    }

    #[test]
    fn set_and_get_roundtrip() {
        let mut c = Config::new();
        c.set("Foo::Bar", "baz");
        assert_eq!(c.get_str("Foo::Bar"), Some("baz"));
        c.remove("Foo::Bar");
        assert!(c.get("Foo::Bar").is_none());
    }

    #[test]
    fn list_value_parses() {
        let c = Config::parse("Dir::Bin::Methods { \"cdrom\"; \"http\"; \"https\"; };").unwrap();
        match c.get("Dir::Bin::Methods") {
            Some(Value::List(items)) => {
                let got: Vec<&str> = items.iter().map(String::as_str).collect();
                assert_eq!(got, vec!["cdrom", "http", "https"]);
            }
            other => panic!("expected list, got {:?}", other),
        }
    }

    #[test]
    fn dump_is_deterministic_sorted() {
        let c = Config::parse("B::Two 2;\nA::One 1;\n").unwrap();
        let d = c.dump();
        assert!(d.find("A::One").unwrap() < d.find("B::Two").unwrap());
    }

    #[test]
    fn quoted_url_survives_comment_strip() {
        // Arrange — '//' inside a quoted value must not start a comment
        let c =
            Config::parse("Acquire::http::Proxy \"http://proxy.local:8080\";\n// real comment\n")
                .unwrap();
        // Act & Assert
        assert_eq!(
            c.get_str("Acquire::http::Proxy"),
            Some("http://proxy.local:8080")
        );
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn keys_are_case_insensitive() {
        // real apt-config: dir::etc::sourceparts finds Dir::Etc::sourceparts
        let c = Config::parse("Dir::Etc::SourceParts \"/x\";\n").unwrap();
        assert_eq!(c.get_str("dir::etc::sourceparts"), Some("/x"));
        assert_eq!(c.get_str("DIR::ETC::SOURCEPARTS"), Some("/x"));
        // dump preserves the stored spelling
        assert!(c.dump().contains("Dir::Etc::SourceParts"));
        // remove is case-insensitive too
        let mut c2 = c;
        assert!(c2.remove("DIR::ETC::SOURCEPARTS").is_some());
        assert!(c2.is_empty());
    }

    #[test]
    fn malformed_line_errors() {
        assert!(Config::parse("justkey\n").is_err());
    }

    #[test]
    fn nested_scope_blocks() {
        let c = Config::parse(
            "Acquire {\n http { Proxy \"http://p:3128\"; Timeout \"30\"; };\n \
             https { Proxy \"DIRECT\"; };\n};\n",
        )
        .unwrap();
        assert_eq!(c.get_str("Acquire::http::Proxy"), Some("http://p:3128"));
        assert_eq!(c.get_str("Acquire::http::Timeout"), Some("30"));
        assert_eq!(c.get_str("Acquire::https::Proxy"), Some("DIRECT"));
    }

    #[test]
    fn merge_appends_lists_overrides_scalars() {
        let mut a = Config::parse("K::L { \"a\"; };\nK::S \"one\";\n").unwrap();
        let b = Config::parse("K::L { \"b\"; };\nK::S \"two\";\nK::N 1;\n").unwrap();
        a.merge(b);
        match a.get("K::L") {
            Some(Value::List(items)) => assert_eq!(items, &vec!["a", "b"]),
            other => panic!("expected list, got {:?}", other),
        }
        assert_eq!(a.get_str("K::S"), Some("two"));
        assert_eq!(a.get_str("K::N"), Some("1"));
    }

    #[test]
    fn load_tree_orders_parts() {
        let dir = std::env::temp_dir().join(format!("aptcfg-{}", std::process::id()));
        let parts = dir.join("apt.conf.d");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&parts).unwrap();
        std::fs::write(dir.join("apt.conf"), "K::V \"main\";\n").unwrap();
        std::fs::write(
            parts.join("00-base.conf"),
            "K::V \"base\";\nK::L { \"x\"; };\n",
        )
        .unwrap();
        std::fs::write(
            parts.join("10-extra.conf"),
            "K::V \"extra\";\nK::L { \"y\"; };\n",
        )
        .unwrap();
        std::fs::write(parts.join("ignore.txt"), "K::V \"no\";\n").unwrap();

        let c = Config::load_tree(dir.join("apt.conf"), &parts).unwrap();
        assert_eq!(c.get_str("K::V"), Some("extra"));
        match c.get("K::L") {
            Some(Value::List(items)) => assert_eq!(items, &vec!["x", "y"]),
            other => panic!("expected list, got {:?}", other),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scope_block_dump_roundtrip() {
        let c = Config::parse("A { B \"x\"; C { D 1; }; };\n").unwrap();
        assert_eq!(c.get_str("A::B"), Some("x"));
        assert_eq!(c.get_str("A::C::D"), Some("1"));
        assert!(c.dump().contains("A::C::D"));
    }
}
