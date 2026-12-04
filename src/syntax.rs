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

/// Bounds on source byte size, delimiter nesting depth, and decoded pipe operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceLimits {
    /// Maximum source length in bytes (across all included files combined).
    pub max_bytes: usize,
    /// Maximum delimiter nesting depth (`(`, `[`, `{`).
    pub max_nesting: usize,
    /// Maximum expanded operator count for pipes decoded from text snapshots.
    pub max_pipe_operators: usize,
}

impl Default for SourceLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_SOURCE_BYTES,
            max_nesting: DEFAULT_MAX_NESTING,
            max_pipe_operators: crate::budget::DEFAULT_MAX_PIPE_OPERATORS,
        }
    }
}

/// Pre-expansion summary of a single klisp declaration form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormInfo {
    /// Leading symbol if the declaration is a non-empty list `(head ...)`.
    pub head: Option<String>,
    /// 1-based position of the head symbol (or of the form itself when `head` is `None`).
    pub head_pos: Pos,
    /// 1-based position of the declaration form.
    pub form_pos: Pos,
    /// `true` if any top-level or nested list in `source` is headed by `defsyntax`.
    pub has_defsyntax: bool,
    /// Byte offset in `source` immediately after the declaration form.
    pub byte_len: usize,
}

struct CharCursor<'a> {
    iter: std::iter::Peekable<std::str::CharIndices<'a>>,
    line: u32,
    col: u32,
    max_bytes: usize,
}

impl<'a> CharCursor<'a> {
    fn new(input: &'a str, max_bytes: usize) -> Self {
        Self {
            iter: input.char_indices().peekable(),
            line: 1,
            col: 1,
            max_bytes,
        }
    }

    fn peek_char(&mut self) -> Option<(usize, char, Pos)> {
        self.iter.peek().copied().map(|(idx, ch)| {
            (
                idx,
                ch,
                Pos {
                    line: self.line,
                    col: self.col,
                },
            )
        })
    }

    fn next_char(&mut self) -> Result<Option<(usize, char, Pos, usize)>, Diagnostic> {
        let Some((idx, ch)) = self.iter.next() else {
            return Ok(None);
        };
        let pos = Pos {
            line: self.line,
            col: self.col,
        };
        let end_idx = idx + ch.len_utf8();
        if end_idx > self.max_bytes {
            return Err(Diagnostic::unplaced(format!(
                "declaration is larger than {} bytes",
                self.max_bytes
            )));
        }
        if ch == '\n' {
            self.line = self.line.saturating_add(1);
            self.col = 1;
        } else {
            self.col = self.col.saturating_add(1);
        }
        Ok(Some((idx, ch, pos, end_idx)))
    }
}

/// Scans one balanced klisp form from the start of `input` under `limits` and
/// returns the byte offset immediately after the form.
///
/// Leading whitespace, commas, and `;` line comments are skipped. String
/// escapes (`\"`, `\\`), character literals (`\(`, `\)`, `\.`, `\space`), quote
/// prefixes (`'`), and metadata prefixes (`^type`, `^(io _)`) are respected.
/// Unclosed openers, unmatched/mismatched closers, and unterminated string
/// literals return a [`Diagnostic`] with their 1-based [`Pos`].
pub fn scan_balanced_form(input: &str, limits: SourceLimits) -> Result<usize, Diagnostic> {
    let mut cursor = CharCursor::new(input, limits.max_bytes);
    let mut stack: Vec<(char, Pos)> = Vec::new();
    let mut pending_top_forms: usize = 1;
    let mut started = false;
    let mut last_prefix_pos = Pos { line: 1, col: 1 };

    while let Some((_, ch, pos, end_idx)) = cursor.next_char()? {
        if ch.is_whitespace() || ch == ',' {
            continue;
        }
        if ch == ';' {
            while let Some((_, c, _, _)) = cursor.next_char()? {
                if c == '\n' {
                    break;
                }
            }
            continue;
        }
        if ch == '\'' {
            started = true;
            last_prefix_pos = pos;
            continue;
        }
        if ch == '^' {
            started = true;
            last_prefix_pos = pos;
            if stack.is_empty() {
                pending_top_forms = pending_top_forms.saturating_add(1);
            }
            continue;
        }
        if ch == '"' {
            started = true;
            let mut closed_end = None;
            while let Some((_, c, _, s_end)) = cursor.next_char()? {
                if c == '\\' {
                    if cursor.next_char()?.is_none() {
                        return Err(Diagnostic::new(
                            "unexpected end of input: unterminated string literal",
                            pos,
                        ));
                    }
                } else if c == '"' {
                    closed_end = Some(s_end);
                    break;
                }
            }
            let Some(s_end) = closed_end else {
                return Err(Diagnostic::new(
                    "unexpected end of input: unterminated string literal",
                    pos,
                ));
            };
            if stack.is_empty() {
                pending_top_forms = pending_top_forms.saturating_sub(1);
                if pending_top_forms == 0 {
                    return Ok(s_end);
                }
            }
            continue;
        }
        if ch == '\\' {
            started = true;
            let Some((_, _, _, mut c_end)) = cursor.next_char()? else {
                return Err(Diagnostic::new("invalid character literal", pos));
            };
            while let Some((_, next_c, _)) = cursor.peek_char() {
                if next_c.is_ascii_alphanumeric() {
                    let Some((_, _, _, next_end)) = cursor.next_char()? else {
                        break;
                    };
                    c_end = next_end;
                } else {
                    break;
                }
            }
            if stack.is_empty() {
                pending_top_forms = pending_top_forms.saturating_sub(1);
                if pending_top_forms == 0 {
                    return Ok(c_end);
                }
            }
            continue;
        }
        if ch == '#' && matches!(cursor.peek_char(), Some((_, '{', _))) {
            let Some((_, _, brace_pos, _)) = cursor.next_char()? else {
                unreachable!();
            };
            started = true;
            stack.push(('{', brace_pos));
            if stack.len() > limits.max_nesting {
                return Err(Diagnostic::new(
                    format!(
                        "declaration nests forms more than {} levels deep",
                        limits.max_nesting
                    ),
                    pos,
                ));
            }
            continue;
        }
        if matches!(ch, '(' | '[' | '{') {
            started = true;
            stack.push((ch, pos));
            if stack.len() > limits.max_nesting {
                return Err(Diagnostic::new(
                    format!(
                        "declaration nests forms more than {} levels deep",
                        limits.max_nesting
                    ),
                    pos,
                ));
            }
            continue;
        }
        if matches!(ch, ')' | ']' | '}') {
            let Some((open, open_pos)) = stack.pop() else {
                return Err(Diagnostic::new(format!("unmatched `{ch}`"), pos));
            };
            let expected = match open {
                '(' => ')',
                '[' => ']',
                '{' => '}',
                _ => ')',
            };
            if ch != expected {
                return Err(Diagnostic::new(
                    format!(
                        "unmatched `{ch}`: expected `{expected}` to close `{open}` opened at line {}, col {}",
                        open_pos.line, open_pos.col
                    ),
                    pos,
                ));
            }
            if stack.is_empty() {
                pending_top_forms = pending_top_forms.saturating_sub(1);
                if pending_top_forms == 0 {
                    return Ok(end_idx);
                }
            }
            continue;
        }
        started = true;
        let mut atom_end = end_idx;
        while let Some((_, next_c, _)) = cursor.peek_char() {
            if next_c.is_whitespace()
                || matches!(next_c, ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '"')
            {
                break;
            }
            let Some((_, _, _, next_end)) = cursor.next_char()? else {
                break;
            };
            atom_end = next_end;
        }
        if stack.is_empty() {
            pending_top_forms = pending_top_forms.saturating_sub(1);
            if pending_top_forms == 0 {
                return Ok(atom_end);
            }
        }
    }

    if let Some((open, open_pos)) = stack.pop() {
        return Err(Diagnostic::new(
            format!(
                "unexpected end of input: unclosed `{open}` opened at line {}, col {}",
                open_pos.line, open_pos.col
            ),
            open_pos,
        ));
    }
    if started {
        return Err(Diagnostic::new(
            "unexpected end of input: a form is not closed",
            last_prefix_pos,
        ));
    }
    Err(Diagnostic::unplaced("the declaration is empty"))
}

/// Parses `source` under `limits` before macro expansion and reports the
/// declaration's leading head symbol, its position, and whether any top-level
/// or nested list is headed by `defsyntax`.
pub fn inspect_form(source: &str, limits: SourceLimits) -> Result<FormInfo, Diagnostic> {
    check_limits_with(source, limits)?;
    let mut reader = SourceReader::new(source);
    let mut defs = Vec::new();
    let mut body: Option<(Syntax, usize)> = None;
    loop {
        let node = parse(&mut reader).map_err(|e| read_error(&e))?;
        if is_eof_node(&node, source) {
            break;
        }
        let end_byte = node.span.1.ptr;
        let form = from_node(&node);
        if body.is_none() && form.is_defsyntax() {
            defs.push((form, end_byte));
        } else if body.is_none() {
            body = Some((form, end_byte));
        } else {
            return Err(Diagnostic::new(
                "a declaration is exactly one form; this starts a second one",
                form.pos,
            ));
        }
    }
    let had_defs = !defs.is_empty();
    let (main_form, byte_len) = match body {
        Some(pair) => pair,
        None => {
            if let Some((first_def, end_byte)) = defs.into_iter().next() {
                (first_def, end_byte)
            } else {
                return Err(Diagnostic::unplaced("the declaration is empty"));
            }
        }
    };
    let has_defsyntax = had_defs || main_form.contains_defsyntax().is_some();
    let (head, head_pos) = match &main_form.kind {
        SyntaxKind::List(items) => match items.first() {
            Some(first) => match &first.kind {
                SyntaxKind::Symbol(s) => (Some(s.to_string()), first.pos),
                _ => (None, first.pos),
            },
            None => (None, main_form.pos),
        },
        _ => (None, main_form.pos),
    };
    Ok(FormInfo {
        head,
        head_pos,
        form_pos: main_form.pos,
        has_defsyntax,
        byte_len,
    })
}

/// A parsed klisp s-expression node with its 1-based source position.
#[derive(Clone, Debug, PartialEq)]
pub struct Syntax {
    /// The syntactic form of this node.
    pub kind: SyntaxKind,
    /// 1-based line and column where this node starts.
    pub pos: Pos,
}

/// The kind of a parsed [`Syntax`] node.
#[derive(Clone, Debug, PartialEq)]
pub enum SyntaxKind {
    /// Signed 64-bit integer literal.
    Int(i64),
    /// 64-bit floating-point literal.
    Float(f64),
    /// Boolean literal (`true` or `false`).
    Bool(bool),
    /// Character literal (`\a`, `\space`, ...).
    Char(char),
    /// String literal.
    Str(Arc<str>),
    /// Bare or namespaced symbol (`foo`, `type/def`).
    Symbol(Arc<str>),
    /// Leading-colon keyword (`:key`, `:unique`).
    Key(Arc<str>),
    /// The `unit` literal.
    Unit,
    /// The `nil` literal.
    Nil,
    /// Quoted form (`'x`).
    Quote(Box<Syntax>),
    /// Parenthesized list `(...)`.
    List(Vec<Syntax>),
    /// Bracketed vector `[...]`.
    Vector(Vec<Syntax>),
    /// Hash-braced set `#{...}`.
    Set(Vec<Syntax>),
    /// Braced key-value map `{k v ...}`.
    Map(Vec<(Syntax, Syntax)>),
    /// Reader form not representable in klisp.
    Unsupported,
}

impl Syntax {
    pub(crate) fn new(kind: SyntaxKind, pos: Pos) -> Self {
        Self { kind, pos }
    }

    pub(crate) fn is_defsyntax(&self) -> bool {
        matches!(
            &self.kind,
            SyntaxKind::List(items)
                if matches!(items.first().map(|n| &n.kind), Some(SyntaxKind::Symbol(s)) if s.as_ref() == "defsyntax")
        )
    }

    pub(crate) fn contains_defsyntax(&self) -> Option<Pos> {
        if self.is_defsyntax() {
            return Some(self.pos);
        }
        match &self.kind {
            SyntaxKind::Quote(inner) => inner.contains_defsyntax(),
            SyntaxKind::List(items) | SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
                items.iter().find_map(Syntax::contains_defsyntax)
            }
            SyntaxKind::Map(entries) => entries
                .iter()
                .find_map(|(k, v)| k.contains_defsyntax().or_else(|| v.contains_defsyntax())),
            _ => None,
        }
    }

    #[cfg(any(feature = "modules", feature = "include"))]
    pub(crate) fn is_deftype(&self) -> bool {
        matches!(
            &self.kind,
            SyntaxKind::List(items)
                if matches!(items.first().map(|n| &n.kind), Some(SyntaxKind::Symbol(s)) if s.as_ref() == "deftype")
        )
    }

    #[cfg(any(feature = "modules", feature = "include"))]
    pub(crate) fn is_defdata(&self) -> bool {
        matches!(
            &self.kind,
            SyntaxKind::List(items)
                if matches!(items.first().map(|n| &n.kind), Some(SyntaxKind::Symbol(s)) if s.as_ref() == "defdata")
        )
    }

    #[cfg(any(feature = "modules", feature = "include"))]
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
        NodeKind::Symbol("unit") => SyntaxKind::Unit,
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

/// Parses exactly one klisp s-expression form from `source` under `limits`
/// without macro expansion or evaluation.
pub fn parse_form(source: &str, limits: SourceLimits) -> Result<Syntax, Diagnostic> {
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

#[cfg(any(feature = "macros", feature = "modules", feature = "include"))]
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
    forbid_user_macros: bool,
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
            if forbid_user_macros {
                return Err(Diagnostic::new(
                    "defsyntax is not allowed in declarations",
                    form.pos,
                ));
            }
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
        SyntaxKind::Unit => out.push_str("unit"),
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
