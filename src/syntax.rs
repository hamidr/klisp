use crate::ast::Pos;
use crate::diag::Diagnostic;
use crate::edn_codec::{is_blank, write_float};
use clojure_reader::error::{Code, Error as ReadError};
use clojure_reader::parse::{parse, Node, NodeKind, SourceReader, Span};
use std::fmt::Write;
use std::sync::Arc;

/// Default maximum byte length of a declaration (or module with includes).
pub const DEFAULT_MAX_SOURCE_BYTES: usize = 65_536;
/// Default maximum delimiter nesting depth (`(`, `[`, `{`).
pub const DEFAULT_MAX_NESTING: usize = 100;

/// Bounds on source byte size and delimiter nesting depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceLimits {
    /// Maximum source length in bytes (across all included files combined).
    pub max_bytes: usize,
    /// Maximum delimiter nesting depth (`(`, `[`, `{`).
    pub max_nesting: usize,
}

impl Default for SourceLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_SOURCE_BYTES,
            max_nesting: DEFAULT_MAX_NESTING,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Syntax {
    pub(crate) kind: SyntaxKind,
    pub(crate) pos: Pos,
}

#[derive(Clone, Debug)]
pub(crate) enum SyntaxKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(Arc<str>),
    Symbol(Arc<str>),
    Key(Arc<str>),
    Nil,
    Quote(Box<Syntax>),
    List(Vec<Syntax>),
    Vector(Vec<Syntax>),
    Set(Vec<Syntax>),
    Map(Vec<(Syntax, Syntax)>),
    Unsupported,
}

impl Syntax {
    pub(crate) fn new(kind: SyntaxKind, pos: Pos) -> Self {
        Self { kind, pos }
    }

    #[cfg(any(feature = "macros", feature = "modules"))]
    pub(crate) fn is_defsyntax(&self) -> bool {
        matches!(
            &self.kind,
            SyntaxKind::List(items)
                if matches!(items.first().map(|n| &n.kind), Some(SyntaxKind::Symbol(s)) if s.as_ref() == "defsyntax")
        )
    }

    #[cfg(any(feature = "modules", all(feature = "include", feature = "macros")))]
    pub(crate) fn include_target(&self) -> Option<Result<Arc<str>, Diagnostic>> {
        let SyntaxKind::List(items) = &self.kind else {
            return None;
        };
        let Some(SyntaxKind::Symbol(head)) = items.first().map(|n| &n.kind) else {
            return None;
        };
        if head.as_ref() != "include" {
            return None;
        }
        match items.as_slice() {
            [_, arg] => match &arg.kind {
                SyntaxKind::Str(s) => Some(Ok(Arc::clone(s))),
                _ => Some(Err(Diagnostic::new(
                    "include takes a string name like (include \"name\")",
                    arg.pos,
                ))),
            },
            _ => Some(Err(Diagnostic::new(
                "include takes exactly one string name",
                self.pos,
            ))),
        }
    }
}

fn pos_of(span: Span) -> Pos {
    Pos {
        line: u32::try_from(span.0.line).unwrap_or(u32::MAX),
        col: u32::try_from(span.0.column).unwrap_or(u32::MAX),
    }
}

fn read_error(e: &ReadError) -> Diagnostic {
    let message = match &e.code {
        Code::UnexpectedEOF => "unexpected end of input: a form is not closed".to_string(),
        Code::UnmatchedDelimiter(c) => format!("unmatched `{c}`"),
        Code::InvalidChar => "invalid character literal".to_string(),
        Code::InvalidEscape => "invalid escape in text".to_string(),
        Code::InvalidKeyword => "invalid keyword".to_string(),
        Code::InvalidNumber => "invalid number".to_string(),
        Code::InvalidRadix(_) => "invalid radix number".to_string(),
        Code::InvalidTag => "invalid tag".to_string(),
        Code::HashMapDuplicateKey => "a map literal repeats a key".to_string(),
        Code::SetDuplicateKey => "a set literal repeats a member".to_string(),
        _ => "the reader refused the text".to_string(),
    };
    match (e.line, e.column) {
        (Some(line), Some(col)) => Diagnostic::new(
            message,
            Pos {
                line: u32::try_from(line).unwrap_or(u32::MAX),
                col: u32::try_from(col).unwrap_or(u32::MAX),
            },
        ),
        _ => Diagnostic::unplaced(message),
    }
}

fn check_limits_with(source: &str, limits: SourceLimits) -> Result<(), Diagnostic> {
    if source.len() > limits.max_bytes {
        return Err(Diagnostic::unplaced(format!(
            "declaration is larger than {} bytes",
            limits.max_bytes
        )));
    }
    let mut depth = 0usize;
    for b in source.bytes() {
        match b {
            b'(' | b'[' | b'{' => {
                depth += 1;
                if depth > limits.max_nesting {
                    return Err(Diagnostic::unplaced(format!(
                        "declaration nests forms more than {} levels deep",
                        limits.max_nesting
                    )));
                }
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}

fn is_eof_node(node: &Node<'_>, source: &str) -> bool {
    matches!(node.kind, NodeKind::Nil) && is_blank(&source[node.span.0.ptr..node.span.1.ptr])
}

fn from_nodes(nodes: &[Node<'_>]) -> Vec<Syntax> {
    let mut out = Vec::with_capacity(nodes.len());
    let mut idx = 0usize;
    while idx < nodes.len() {
        let node = &nodes[idx];
        if matches!(node.kind, NodeKind::Symbol("'")) && idx + 1 < nodes.len() {
            let pos = pos_of(node.span);
            let inner = from_node(&nodes[idx + 1]);
            out.push(Syntax::new(SyntaxKind::Quote(Box::new(inner)), pos));
            idx += 2;
            continue;
        }
        out.push(from_node(node));
        idx += 1;
    }
    out
}

fn from_node(node: &Node<'_>) -> Syntax {
    let pos = pos_of(node.span);
    let kind = match &node.kind {
        NodeKind::Int(n) => SyntaxKind::Int(*n),
        NodeKind::Double(x) => SyntaxKind::Float(x.0),
        NodeKind::Bool(b) => SyntaxKind::Bool(*b),
        NodeKind::Char(c) => SyntaxKind::Char(*c),
        NodeKind::Str(s) => SyntaxKind::Str(Arc::from(*s)),
        NodeKind::Symbol(s) => SyntaxKind::Symbol(Arc::from(*s)),
        NodeKind::Key(k) => SyntaxKind::Key(Arc::from(*k)),
        NodeKind::Nil => SyntaxKind::Nil,
        NodeKind::List(children, _) => SyntaxKind::List(from_nodes(children)),
        NodeKind::Vector(children, _) => SyntaxKind::Vector(from_nodes(children)),
        NodeKind::Set(children, _) => SyntaxKind::Set(from_nodes(children)),
        NodeKind::Map(entries, _) => SyntaxKind::Map(
            entries
                .iter()
                .map(|(k, v)| (from_node(k), from_node(v)))
                .collect(),
        ),
        _ => SyntaxKind::Unsupported,
    };
    Syntax::new(kind, pos)
}

#[cfg(not(feature = "macros"))]
pub(crate) fn parse_single_form_with(
    source: &str,
    limits: SourceLimits,
) -> Result<Syntax, Diagnostic> {
    check_limits_with(source, limits)?;
    let mut reader = SourceReader::new(source);
    let node = parse(&mut reader).map_err(|e| read_error(&e))?;
    if is_eof_node(&node, source) {
        return Err(Diagnostic::unplaced("the declaration is empty"));
    }
    let next = parse(&mut reader).map_err(|e| read_error(&e))?;
    if !is_eof_node(&next, source) {
        return Err(Diagnostic::new(
            "a declaration is exactly one form; this starts a second one",
            pos_of(next.span),
        ));
    }
    Ok(from_node(&node))
}

#[cfg(feature = "macros")]
pub(crate) fn parse_prelude_forms(source: &str) -> Result<Vec<Syntax>, Diagnostic> {
    parse_prelude_forms_with(source, SourceLimits::default())
}

#[cfg(any(feature = "macros", feature = "modules"))]
pub(crate) fn parse_prelude_forms_with(
    source: &str,
    limits: SourceLimits,
) -> Result<Vec<Syntax>, Diagnostic> {
    check_limits_with(source, limits)?;
    let mut reader = SourceReader::new(source);
    let mut forms = Vec::new();
    loop {
        let node = parse(&mut reader).map_err(|e| read_error(&e))?;
        if is_eof_node(&node, source) {
            break;
        }
        forms.push(from_node(&node));
    }
    Ok(forms)
}

#[cfg(all(feature = "macros", not(feature = "include")))]
pub(crate) fn parse_declaration_forms_with(
    source: &str,
    limits: SourceLimits,
) -> Result<(Vec<Syntax>, Syntax), Diagnostic> {
    check_limits_with(source, limits)?;
    let mut reader = SourceReader::new(source);
    let mut defs = Vec::new();
    let body = loop {
        let node = parse(&mut reader).map_err(|e| read_error(&e))?;
        if is_eof_node(&node, source) {
            if defs.is_empty() {
                return Err(Diagnostic::unplaced("the declaration is empty"));
            }
            return Err(Diagnostic::unplaced(
                "the declaration has no function form after defsyntax",
            ));
        }
        let form = from_node(&node);
        if form.is_defsyntax() {
            defs.push(form);
        } else {
            break form;
        }
    };
    let next = parse(&mut reader).map_err(|e| read_error(&e))?;
    if !is_eof_node(&next, source) {
        return Err(Diagnostic::new(
            "a declaration is exactly one form; this starts a second one",
            pos_of(next.span),
        ));
    }
    Ok((defs, body))
}

pub(crate) fn format_syntax(node: &Syntax) -> String {
    let mut out = String::new();
    write_syntax(&mut out, node);
    out
}

fn write_syntax(out: &mut String, node: &Syntax) {
    match &node.kind {
        SyntaxKind::Int(n) => {
            let _ = write!(out, "{n}");
        }
        SyntaxKind::Float(x) => write_float(out, *x),
        SyntaxKind::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        SyntaxKind::Char(c) => write_char(out, *c),
        SyntaxKind::Str(s) => write_str(out, s),
        SyntaxKind::Symbol(s) => out.push_str(s),
        SyntaxKind::Key(k) => write_key(out, k),
        SyntaxKind::Nil => out.push_str("nil"),
        SyntaxKind::Quote(inner) => {
            out.push('\'');
            write_syntax(out, inner);
        }
        SyntaxKind::List(items) => write_delimited(out, "(", ")", items),
        SyntaxKind::Vector(items) => write_delimited(out, "[", "]", items),
        SyntaxKind::Set(items) => write_delimited(out, "#{", "}", items),
        SyntaxKind::Map(entries) => write_map(out, entries),
        SyntaxKind::Unsupported => out.push_str("nil"),
    }
}

fn write_delimited(out: &mut String, open: &str, close: &str, items: &[Syntax]) {
    out.push_str(open);
    let mut attach_next = false;
    for (i, item) in items.iter().enumerate() {
        if i > 0 && !attach_next {
            out.push(' ');
        }
        write_syntax(out, item);
        attach_next =
            matches!(&item.kind, SyntaxKind::Symbol(s) if matches!(s.as_ref(), "^" | "'"));
    }
    out.push_str(close);
}

fn write_map(out: &mut String, entries: &[(Syntax, Syntax)]) {
    out.push('{');
    for (i, (k, v)) in entries.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_syntax(out, k);
        out.push(' ');
        write_syntax(out, v);
    }
    out.push('}');
}

fn write_key(out: &mut String, k: &str) {
    if !k.starts_with(':') {
        out.push(':');
    }
    out.push_str(k);
}

fn write_char(out: &mut String, c: char) {
    match c {
        ' ' => out.push_str("\\space"),
        '\n' => out.push_str("\\newline"),
        '\t' => out.push_str("\\tab"),
        '\r' => out.push_str("\\return"),
        '\x08' => out.push_str("\\backspace"),
        '\x0c' => out.push_str("\\formfeed"),
        c if c.is_control() => {
            let _ = write!(out, "\\u{:04x}", c as u32);
        }
        c => {
            out.push('\\');
            out.push(c);
        }
    }
}

fn write_str(out: &mut String, s: &str) {
    out.push('"');
    out.push_str(s);
    out.push('"');
}
