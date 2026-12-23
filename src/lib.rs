//! SigmaOS-apt-config — apt.conf configuration tree.
//!
//! Faithful port of the reference `apt-config` configuration model:
//! an ordered tree of scoped nodes (`Dir::Etc::parts`), scalar and
//! `{ ... };` list values, `//`, `/* */` and `#` comments, quoted
//! strings without escapes, adjacent-segment value concatenation,
//! `Key:: "item";` list-item syntax, recursive merge semantics
//! (scalars override, lists append, scopes merge), and the `dump`
//! rendering (`Key "value";` / `Key:: "item";` / `Key "";` scope
//! markers in definition order).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod defaults;

use std::fmt;

/// Errors raised while parsing apt.conf text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// 1-based line number where the error was detected.
    pub line: usize,
    /// Human-readable detail (matches reference phrasing where known).
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}
impl std::error::Error for ParseError {}

/// One node of the configuration tree.
#[derive(Debug, Clone, Default)]
pub struct Node {
    /// Scalar value, if this node holds one. `None` for pure scopes.
    /// An explicit empty string (`Key "";`) is `Some("")`.
    pub value: Option<String>,
    /// Ordered children. List items are children with an empty name;
    /// lookup is case-insensitive on the first match.
    pub children: Vec<(String, Node)>,
}

impl Node {
    fn find_child(&self, name: &str) -> Option<&Node> {
        self.children
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, c)| c)
    }

    fn find_child_mut(&mut self, name: &str) -> Option<&mut Node> {
        self.children
            .iter_mut()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, c)| c)
    }

    fn child_or_create(&mut self, name: &str) -> &mut Node {
        if self.find_child(name).is_none() {
            self.children.push((name.to_string(), Node::default()));
        }
        self.find_child_mut(name).expect("just inserted")
    }
}

/// Ordered configuration tree (root node holds top-level scopes).
#[derive(Debug, Default)]
pub struct Config {
    root: Node,
}

impl Config {
    /// Parse apt.conf text into a `Config`.
    pub fn parse(input: &str) -> Result<Self, ParseError> {
        let toks = lex(input);
        let mut p = Parser { toks, pos: 0 };
        let mut cfg = Config::default();
        p.parse_items(&mut cfg.root, true)?;
        match p.peek() {
            None | Some(Tok::Eof) => Ok(cfg),
            Some(t) => Err(ParseError {
                line: p.line_of(p.pos),
                message: format!("Extra junk at end of file ({})", tok_desc(t)),
            }),
        }
    }

    /// Builtin defaults (reference apt 2.8.x table).
    pub fn defaults() -> Result<Self, ParseError> {
        Self::parse(defaults::DEFAULTS_APT_CONF)
    }

    /// Merge `other` into `self`: scalars override, `""`-named list
    /// children append, named children merge recursively, new children
    /// append in order.
    pub fn merge(&mut self, other: Config) {
        merge_node(&mut self.root, &other.root);
    }

    /// Look up a node by `::`-separated path (case-insensitive).
    /// Returns the canonical (stored-spelling) path and the node.
    pub fn get_path(&self, path: &str) -> Option<(String, &Node)> {
        let mut node = &self.root;
        let mut canon = String::new();
        for seg in path.split("::") {
            if seg.is_empty() {
                return None;
            }
            let (name, child) = node
                .children
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(seg))?;
            if !canon.is_empty() {
                canon.push_str("::");
            }
            canon.push_str(name);
            node = child;
        }
        Some((canon, node))
    }

    /// Look up a node by `::`-separated path (case-insensitive).
    pub fn get(&self, path: &str) -> Option<&Node> {
        self.get_path(path).map(|(_, n)| n)
    }

    /// Scalar value at `path`, if present.
    pub fn get_str(&self, path: &str) -> Option<&str> {
        self.get(path).and_then(|n| n.value.as_deref())
    }

    /// Set a scalar at `path`, creating intermediate scopes. Existing
    /// children are preserved.
    pub fn set(&mut self, path: &str, value: &str) {
        let mut node = &mut self.root;
        let segs: Vec<&str> = path.split("::").filter(|s| !s.is_empty()).collect();
        for seg in &segs[..segs.len().saturating_sub(1)] {
            node = node.child_or_create(seg);
        }
        if let Some(last) = segs.last() {
            node.child_or_create(last).value = Some(value.to_string());
        }
    }

    /// Ensure `APT::Architecture` appears first in the
    /// `APT::Architectures` list when absent (reference behavior).
    pub fn fixup_architectures(&mut self) {
        let arch = match self.get_str("APT::Architecture") {
            Some(a) => a.to_string(),
            None => return,
        };
        let Some((_, list)) = self.get_path("APT::Architectures") else {
            return;
        };
        let has = list
            .children
            .iter()
            .filter(|(n, _)| n.is_empty())
            .any(|(_, c)| c.value.as_deref() == Some(arch.as_str()));
        if !has {
            // Mutable re-lookup, insert at front of the children list.
            let mut node = &mut self.root;
            for seg in ["APT", "Architectures"] {
                node = node.child_or_create(seg);
            }
            node.children.insert(
                0,
                (String::new(), Node {
                    value: Some(arch),
                    children: Vec::new(),
                }),
            );
        }
    }

    /// Render the whole tree in reference `dump` format.
    pub fn dump(&self) -> String {
        let mut out = String::new();
        dump_children(&self.root, "", &mut out);
        out
    }

    /// Render subtrees matching each `::`-separated pattern
    /// (case-insensitive exact path). Patterns are emitted in argument
    /// order using canonical spelling; non-matching patterns produce
    /// no output.
    pub fn dump_patterns(&self, patterns: &[String]) -> String {
        let mut out = String::new();
        for pat in patterns {
            if let Some((canon, node)) = self.get_path(pat) {
                dump_node(&canon, node, &mut out);
            }
        }
        out
    }
}

fn merge_node(dst: &mut Node, src: &Node) {
    if src.value.is_some() {
        dst.value = src.value.clone();
    }
    for (name, child) in &src.children {
        if name.is_empty() {
            // List items always append.
            dst.children.push((name.clone(), child.clone()));
            continue;
        }
        if let Some(existing) = dst.find_child_mut(name) {
            merge_node(existing, child);
        } else {
            dst.children.push((name.clone(), child.clone()));
        }
    }
}

fn dump_children(node: &Node, path: &str, out: &mut String) {
    for (name, child) in &node.children {
        let child_path = if path.is_empty() {
            name.clone()
        } else if name.is_empty() {
            format!("{path}::")
        } else {
            format!("{path}::{name}")
        };
        dump_node(&child_path, child, out);
    }
}

fn dump_node(path: &str, node: &Node, out: &mut String) {
    out.push_str(path);
    out.push_str(" \"");
    if let Some(v) = &node.value {
        out.push_str(v);
    }
    out.push_str("\";\n");
    dump_children(node, path, out);
}

// ---------------------------------------------------------------------------
// Lexer — comments, quoted strings, words, punctuation.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    /// Bare word (never contains whitespace, quotes, or `;{}()`).
    Word(String),
    /// Quoted string content (`"` delimiters removed, no escapes).
    Str(String),
    /// `{`, `}`, or `;`.
    Sym(char),
    /// End of input.
    Eof,
}

struct Lexed {
    line: usize,
    /// Whether whitespace or a comment preceded this token.
    ws_before: bool,
    tok: Tok,
}

fn lex(input: &str) -> Vec<Lexed> {
    let b = input.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0usize;
    let n = b.len();
    let mut line = 1usize;
    let mut pending_ws = true; // BOF counts as boundary
    while i < n {
        let c = b[i] as char;
        match c {
            '\n' => {
                line += 1;
                pending_ws = true;
                i += 1;
            }
            ' ' | '\t' | '\r' => {
                pending_ws = true;
                i += 1;
            }
            '/' if i + 1 < n && b[i + 1] == b'/' => {
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
            }
            '/' if i + 1 < n && b[i + 1] == b'*' => {
                pending_ws = true;
                i += 2;
                while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                    if b[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
                if i + 1 < n {
                    i += 2;
                } else {
                    i = n;
                }
            }
            '#' => {
                pending_ws = true;
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
            }
            '"' => {
                let tok_line = line;
                i += 1;
                let start = i;
                while i < n && b[i] != b'"' {
                    if b[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
                let s = String::from_utf8_lossy(&b[start..i]).into_owned();
                toks.push(Lexed {
                    line: tok_line,
                    ws_before: pending_ws,
                    tok: Tok::Str(s),
                });
                pending_ws = false;
                i = (i + 1).min(n); // skip closing quote (or EOF)
            }
            '{' | '}' | ';' => {
                toks.push(Lexed {
                    line,
                    ws_before: pending_ws,
                    tok: Tok::Sym(c),
                });
                pending_ws = false;
                i += 1;
            }
            _ => {
                let start = i;
                let tok_line = line;
                while i < n {
                    let ch = b[i] as char;
                    if ch.is_whitespace()
                        || ch == '"'
                        || ch == '{'
                        || ch == '}'
                        || ch == ';'
                        || ch == '#'
                        || (ch == '/' && i + 1 < n && (b[i + 1] == b'/' || b[i + 1] == b'*'))
                    {
                        break;
                    }
                    i += 1;
                }
                if i == start {
                    i += 1; // defensive: always advance
                } else {
                    toks.push(Lexed {
                        line: tok_line,
                        ws_before: pending_ws,
                        tok: Tok::Word(String::from_utf8_lossy(&b[start..i]).into_owned()),
                    });
                    pending_ws = false;
                }
            }
        }
    }
    toks.push(Lexed {
        line,
        ws_before: pending_ws,
        tok: Tok::Eof,
    });
    toks
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

struct Parser {
    toks: Vec<Lexed>,
    pos: usize,
}

/// One whitespace-separated word inside a value: a run of tokens with
/// no whitespace between them. `pure_quoted` is true when every
/// constituent token was a quoted string.
struct VWord {
    text: String,
    pure_quoted: bool,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|l| &l.tok)
    }

    fn line_of(&self, pos: usize) -> usize {
        self.toks.get(pos).map(|l| l.line).unwrap_or(1)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).map(|l| l.tok.clone());
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn err(&self, pos: usize, msg: &str) -> ParseError {
        ParseError {
            line: self.line_of(pos),
            message: msg.to_string(),
        }
    }

    /// Parse items until EOF or `}`. `in_block` allows bare `"item";`
    /// list entries (only legal inside `{ ... }`).
    fn parse_items(&mut self, node: &mut Node, in_block: bool) -> Result<(), ParseError> {
        loop {
            match self.peek() {
                None | Some(Tok::Eof) | Some(Tok::Sym('}')) => return Ok(()),
                Some(Tok::Str(_)) if in_block => self.parse_list_item(node)?,
                Some(Tok::Sym(';')) => {
                    self.next();
                }
                _ => self.parse_item(node)?,
            }
        }
    }

    /// `"item";` inside a block — appends an empty-name child.
    fn parse_list_item(&mut self, node: &mut Node) -> Result<(), ParseError> {
        let value = self.parse_value()?;
        match self.next() {
            Some(Tok::Sym(';')) => {}
            _ => return Err(self.err(self.pos, "syntax error")),
        }
        node.children.push((
            String::new(),
            Node {
                value: Some(value),
                children: Vec::new(),
            },
        ));
        Ok(())
    }

    fn parse_item(&mut self, node: &mut Node) -> Result<(), ParseError> {
        let key_pos = self.pos;
        let key = match self.next() {
            Some(Tok::Word(w)) => w,
            Some(t) => {
                return Err(self.err(
                    key_pos,
                    &format!("unexpected token {}", tok_desc(&t)),
                ))
            }
            None => return Ok(()),
        };

        let (segs, is_item) = split_key(&key);
        if segs.is_empty() || segs.iter().any(|s| s.is_empty()) {
            return Err(self.err(key_pos, "empty key"));
        }

        // Descend/create the parent chain inside `node`.
        let mut target = node;
        for seg in &segs[..segs.len() - 1] {
            target = target.child_or_create(seg);
        }
        let last = segs.last().unwrap().clone();

        match self.peek() {
            Some(Tok::Sym('{')) => {
                self.next();
                let child = target.child_or_create(&last);
                self.parse_items(child, true)?;
                match self.next() {
                    Some(Tok::Sym('}')) => {}
                    _ => return Err(self.err(self.pos, "missing '}'")),
                }
                if matches!(self.peek(), Some(Tok::Sym(';'))) {
                    self.next();
                }
            }
            _ => {
                let value = self.parse_value()?;
                match self.next() {
                    Some(Tok::Sym(';')) => {}
                    _ => return Err(self.err(self.pos, "missing ';'")),
                }
                let child = target.child_or_create(&last);
                if is_item {
                    child.children.push((
                        String::new(),
                        Node {
                            value: Some(value),
                            children: Vec::new(),
                        },
                    ));
                } else {
                    child.value = Some(value);
                }
            }
        }
        Ok(())
    }

    /// Parse a value: whitespace-separated words up to `;`/`}`/`{`/EOF.
    /// A word is a run of tokens with no whitespace between them
    /// (adjacent quoted/bare segments concatenate). Multiple words are
    /// only legal when every word is purely quoted strings; they join
    /// with a single space.
    fn parse_value(&mut self) -> Result<String, ParseError> {
        let mut words: Vec<VWord> = Vec::new();
        loop {
            let Some(l) = self.toks.get(self.pos) else { break };
            match &l.tok {
                Tok::Sym(';') | Tok::Sym('}') | Tok::Sym('{') | Tok::Eof => break,
                _ => {}
            }
            let ws = l.ws_before;
            let (text, is_str) = match &l.tok {
                Tok::Word(w) | Tok::Str(w) => (w.clone(), matches!(l.tok, Tok::Str(_))),
                _ => unreachable!(),
            };
            if ws || words.is_empty() {
                words.push(VWord {
                    text,
                    pure_quoted: is_str,
                });
            } else {
                let w = words.last_mut().expect("nonempty");
                w.text.push_str(&text);
                w.pure_quoted &= is_str;
            }
            self.pos += 1;
        }
        match words.len() {
            0 => Ok(String::new()),
            1 => Ok(words.pop().expect("one").text),
            _ => {
                if words.iter().all(|w| w.pure_quoted) {
                    Ok(words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "))
                } else {
                    Err(self.err(self.pos, "Extra junk after value"))
                }
            }
        }
    }
}

fn tok_desc(t: &Tok) -> String {
    match t {
        Tok::Word(w) => format!("'{w}'"),
        Tok::Str(s) => format!("\"{s}\""),
        Tok::Sym(c) => format!("'{c}'"),
        Tok::Eof => "end of file".to_string(),
    }
}

fn split_key(key: &str) -> (Vec<String>, bool) {
    if let Some(parent) = key.strip_suffix("::") {
        let segs: Vec<String> = parent.split("::").map(|s| s.to_string()).collect();
        return (segs, true);
    }
    (key.split("::").map(|s| s.to_string()).collect(), false)
}
