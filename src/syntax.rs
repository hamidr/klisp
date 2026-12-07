use crate::ast::Pos;
use crate::diag::Diagnostic;
use crate::edn_codec::{is_blank, unescape_str, write_float, write_str};
use clojure_reader::error::{Code, Error as ReadError};
use clojure_reader::parse::{parse, Node, NodeKind, SourceReader, Span};
use std::fmt::Write;
use std::ops::Range;
use std::sync::Arc;

/// Default maximum byte length of a declaration (or module with includes).
pub const DEFAULT_MAX_SOURCE_BYTES: usize = 65_536;
/// Default maximum nesting depth: each open delimiter (`(`, `[`, `{`, `#{`)
/// and each quote (`'`), tag (`#tag`) or discard (`#_`) still waiting for its
/// form counts one level. Delimiters inside strings, character literals, and
/// comments do not count.
pub const DEFAULT_MAX_NESTING: usize = 100;

pub(crate) const SYNTAX_PREFIX: &str = "syntax/";
pub(crate) const RESERVED_CORE_PREFIXES: &[&str] = &[SYNTAX_PREFIX, "pipe/"];

pub(crate) fn reserved_core_prefix(name: &str) -> Option<&'static str> {
    RESERVED_CORE_PREFIXES
        .iter()
        .copied()
        .find(|prefix| name.starts_with(prefix))
}

/// Bounds on source byte size, nesting depth, and decoded pipe operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceLimits {
    /// Maximum source length in bytes (across all included files combined).
    pub max_bytes: usize,
    /// Maximum nesting depth: each open delimiter (`(`, `[`, `{`, `#{`) and
    /// each quote (`'`), tag (`#tag`) or discard (`#_`) still waiting for its
    /// form counts one level. Delimiters inside strings, character literals,
    /// and comments do not count, and the error is placed at the delimiter,
    /// quote, tag or discard that crosses the limit. Stored journal, artifact
    /// and IO cache text is bounded by the same count and reports `TooDeep`.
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
/// prefixes (`'`), and metadata prefixes (`^type`, `^(list int)`) are respected.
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
    let input = ReaderInput::new(source, limits)?;
    let mut forms = input.forms();
    let mut defs = Vec::new();
    let mut body: Option<(Syntax, usize)> = None;
    while let Some((form, end_byte)) = forms.next_form()? {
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum SymbolOrigin {
    #[default]
    User,
    #[cfg_attr(not(feature = "macros"), allow(dead_code))]
    Module,
    Prelude,
}

/// A parsed klisp s-expression node with its 1-based source position and
/// optional source byte span.
///
/// [`PartialEq`] compares nodes structurally (ignoring source position and
/// byte span), so identical forms parsed at different offsets compare equal.
#[derive(Clone, Debug)]
pub struct Syntax {
    /// The syntactic form of this node.
    pub kind: SyntaxKind,
    /// 1-based line and column where this node starts.
    pub pos: Pos,
    pub(crate) origin: SymbolOrigin,
    span: Option<Range<usize>>,
}

impl PartialEq for Syntax {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.origin == other.origin
    }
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
    /// Source byte range (`start..end`) of this node in the input text, or
    /// `None` for nodes synthesized without a direct source slice (such as
    /// macro-expanded syntax).
    pub fn span(&self) -> Option<Range<usize>> {
        self.span.clone()
    }

    #[cfg(any(feature = "macros", test))]
    pub(crate) fn new(kind: SyntaxKind, pos: Pos) -> Self {
        Self {
            kind,
            pos,
            origin: SymbolOrigin::User,
            span: None,
        }
    }

    fn with_span(kind: SyntaxKind, pos: Pos, span: Option<Range<usize>>) -> Self {
        Self {
            kind,
            pos,
            origin: SymbolOrigin::User,
            span,
        }
    }

    #[cfg(feature = "macros")]
    pub(crate) fn with_origin(kind: SyntaxKind, pos: Pos, origin: SymbolOrigin) -> Self {
        Self {
            kind,
            pos,
            origin,
            span: None,
        }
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

    #[cfg(feature = "modules")]
    pub(crate) fn is_defsig(&self) -> bool {
        matches!(
            &self.kind,
            SyntaxKind::List(items)
                if matches!(items.first().map(|n| &n.kind), Some(SyntaxKind::Symbol(s)) if s.as_ref() == "defsig")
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

fn check_source_size(source: &str, max_bytes: usize) -> Result<(), Diagnostic> {
    if source.len() > max_bytes {
        return Err(Diagnostic::unplaced(format!(
            "declaration is larger than {max_bytes} bytes"
        )));
    }
    Ok(())
}

fn is_eof_node(node: &Node<'_>, source: &str) -> bool {
    matches!(node.kind, NodeKind::Nil) && is_blank(&source[node.span.0.ptr..node.span.1.ptr])
}

const READER_DELIMITERS: [char; 8] = [',', ']', '}', ')', ';', '(', '[', '{'];

fn is_token_boundary(c: char) -> bool {
    c.is_whitespace() || READER_DELIMITERS.contains(&c) || c == '"'
}

/// A standalone `'` reader prefix: its byte offset, its position, and the byte
/// offset of the form it quotes.
#[derive(Clone, Copy, Debug)]
struct QuotePrefix {
    offset: usize,
    target: usize,
    pos: Pos,
}

/// Source text prepared for `clojure_reader`, which reads a standalone `'` as
/// a separate symbol node. Each standalone quote becomes a space, which keeps
/// every byte offset, line, and column, so the reader sees whole forms (a map
/// pairs its real keys and values, and a top-level quote is one form). The
/// quote is then re-attached to the node that starts at its target offset.
struct ReaderInput<'s> {
    text: std::borrow::Cow<'s, str>,
    quotes: Vec<QuotePrefix>,
}

impl<'s> ReaderInput<'s> {
    fn new(source: &'s str, limits: SourceLimits) -> Result<Self, Diagnostic> {
        check_source_size(source, limits.max_bytes)?;
        let marks = standalone_quotes(source, limits.max_nesting)?;
        if marks.is_empty() {
            return Ok(Self {
                text: std::borrow::Cow::Borrowed(source),
                quotes: Vec::new(),
            });
        }
        let quotes = quote_targets(source, &marks)?;
        Ok(Self {
            text: std::borrow::Cow::Owned(blank_offsets(source, &marks)),
            quotes,
        })
    }

    fn forms(&self) -> Forms<'_> {
        Forms {
            reader: SourceReader::new(&self.text),
            text: &self.text,
            quotes: &self.quotes,
        }
    }
}

struct Forms<'s> {
    reader: SourceReader<'s>,
    text: &'s str,
    quotes: &'s [QuotePrefix],
}

impl Forms<'_> {
    fn next_form(&mut self) -> Result<Option<(Syntax, usize)>, Diagnostic> {
        let node = parse(&mut self.reader).map_err(|e| read_error(&e))?;
        if is_eof_node(&node, self.text) {
            return Ok(None);
        }
        Ok(Some((from_node(&node, self.quotes)?, node.span.1.ptr)))
    }
}

fn blank_offsets(source: &str, marks: &[(usize, Pos)]) -> String {
    let mut text = String::with_capacity(source.len());
    let mut copied = 0;
    for &(offset, _) in marks {
        text.push_str(&source[copied..offset]);
        text.push(' ');
        copied = offset + 1;
    }
    text.push_str(&source[copied..]);
    text
}

fn quote_targets(source: &str, marks: &[(usize, Pos)]) -> Result<Vec<QuotePrefix>, Diagnostic> {
    let mut quotes = Vec::with_capacity(marks.len());
    let mut later: Option<(usize, usize)> = None;
    for &(offset, pos) in marks.iter().rev() {
        let start = next_form_start(source, offset + 1);
        let target = match later {
            Some((later_offset, later_target)) if later_offset == start => later_target,
            _ => start,
        };
        quotes.push(QuotePrefix {
            offset,
            target,
            pos,
        });
        later = Some((offset, target));
    }
    quotes.reverse();
    if let Some(dangling) = quotes.iter().find(|q| {
        let rest = &source[q.target..];
        rest.is_empty() || rest.starts_with([')', ']', '}']) || rest.starts_with("#_")
    }) {
        return Err(Diagnostic::new(
            "a quote has nothing to quote",
            dangling.pos,
        ));
    }
    Ok(quotes)
}

fn next_form_start(text: &str, from: usize) -> usize {
    let mut in_comment = false;
    for (idx, c) in text[from..].char_indices() {
        if in_comment {
            in_comment = !matches!(c, '\n' | '\r');
        } else if c == ';' {
            in_comment = true;
        } else if c != ',' && !c.is_whitespace() {
            return from + idx;
        }
    }
    text.len()
}

/// Walks source text the way `clojure_reader` tokenizes it, tracking the
/// reader's line and column.
struct TokenScan<'s> {
    chars: std::iter::Peekable<std::str::CharIndices<'s>>,
    line: u32,
    col: u32,
    after_cr: bool,
}

impl<'s> TokenScan<'s> {
    fn new(source: &'s str) -> Self {
        Self {
            chars: source.char_indices().peekable(),
            line: 1,
            col: 1,
            after_cr: false,
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.chars.peek().map(|&(_, c)| c)
    }

    fn bump(&mut self) -> Option<(usize, char, Pos)> {
        let (idx, c) = self.chars.next()?;
        let pos = Pos {
            line: self.line,
            col: self.col,
        };
        if c == '\r' || (c == '\n' && !self.after_cr) {
            self.line = self.line.saturating_add(1);
            self.col = 1;
        } else if c != '\n' {
            self.col = self.col.saturating_add(1);
        }
        self.after_cr = c == '\r';
        Some((idx, c, pos))
    }

    fn skip_while(&mut self, keep: impl Fn(char) -> bool) {
        while self.peek().is_some_and(&keep) {
            self.bump();
        }
    }

    fn skip_string(&mut self) {
        let mut escape = false;
        while let Some((_, c, _)) = self.bump() {
            if escape {
                escape = false;
            } else if c == '"' {
                return;
            } else {
                escape = c == '\\';
            }
        }
    }

    fn quote_run(&mut self, first: (usize, Pos)) -> Vec<(usize, Pos)> {
        let mut run = vec![first];
        while self.peek() == Some('\'') {
            if let Some((idx, _, pos)) = self.bump() {
                run.push((idx, pos));
            }
        }
        if self.peek().is_none_or(is_token_boundary) {
            return run;
        }
        self.skip_while(|c| !is_token_boundary(c));
        Vec::new()
    }
}

/// One level of [`FormDepth`], matching one context on `clojure_reader`'s
/// parse stack.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    /// An open `(`, `[`, `{` or `#{`.
    Bracket,
    /// A `'` or `#tag` waiting for the form it wraps.
    Prefix,
    /// A `#_` waiting for the form it drops; the dropped form satisfies only
    /// this level, never a prefix below it.
    Discard,
}

/// Nesting of open brackets, of quotes and tags still waiting for their form
/// and of discards still waiting for the form they drop, where each level
/// counts against `max_nesting`.
struct FormDepth {
    levels: Vec<Level>,
    max_nesting: usize,
}

impl FormDepth {
    fn open(&mut self, level: Level, pos: Pos) -> Result<(), Diagnostic> {
        self.levels.push(level);
        if self.levels.len() > self.max_nesting {
            return Err(Diagnostic::new(
                format!(
                    "declaration nests forms more than {} levels deep",
                    self.max_nesting
                ),
                pos,
            ));
        }
        Ok(())
    }

    fn form_done(&mut self) {
        while self.levels.last() == Some(&Level::Prefix) {
            self.levels.pop();
        }
        if self.levels.last() == Some(&Level::Discard) {
            self.levels.pop();
        }
    }

    fn close_bracket(&mut self) {
        while let Some(level) = self.levels.pop() {
            if level == Level::Bracket {
                break;
            }
        }
        self.form_done();
    }
}

/// Checks that `text` nests forms at most `max_nesting` levels deep, counting
/// levels as [`SourceLimits::max_nesting`] describes, and places the error at
/// the delimiter, quote, tag or discard that crosses the limit.
///
/// Stored-text loaders (`edn_codec::check_text_limits` for artifacts,
/// `CompiledFn`, `Journal`, and `IoCache`) call this check and reduce its
/// `Diagnostic` error to their own `TooDeep` variant.
///
/// `clojure_reader` reads a standalone `'` as a symbol, so for text read
/// without `ReaderInput` a quote counts one level more than the reader
/// nests, never fewer.
pub(crate) fn check_nesting(text: &str, max_nesting: usize) -> Result<(), Diagnostic> {
    scan_levels(text, max_nesting, |_| {})
}

fn standalone_quotes(source: &str, max_nesting: usize) -> Result<Vec<(usize, Pos)>, Diagnostic> {
    let mut quotes = Vec::new();
    scan_levels(source, max_nesting, |run| quotes.extend_from_slice(run))?;
    Ok(quotes)
}

fn scan_levels(
    source: &str,
    max_nesting: usize,
    mut on_quotes: impl FnMut(&[(usize, Pos)]),
) -> Result<(), Diagnostic> {
    let mut scan = TokenScan::new(source);
    let mut depth = FormDepth {
        levels: Vec::new(),
        max_nesting,
    };
    while let Some((idx, c, pos)) = scan.bump() {
        match c {
            '"' => {
                scan.skip_string();
                depth.form_done();
            }
            ';' => scan.skip_while(|c| !matches!(c, '\n' | '\r')),
            '\\' => {
                scan.bump();
                scan.skip_while(|c| !c.is_whitespace() && !READER_DELIMITERS.contains(&c));
                depth.form_done();
            }
            '#' if scan.peek() == Some('{') => {
                scan.bump();
                depth.open(Level::Bracket, pos)?;
            }
            '#' if scan.peek() == Some('_') => {
                scan.bump();
                depth.open(Level::Discard, pos)?;
            }
            '#' if scan.peek().is_some_and(|c| !is_token_boundary(c)) => {
                scan.skip_while(|c| !is_token_boundary(c));
                depth.open(Level::Prefix, pos)?;
            }
            '#' => {}
            '\'' => {
                let run = scan.quote_run((idx, pos));
                if run.is_empty() {
                    depth.form_done();
                }
                for &(_, quote_pos) in &run {
                    depth.open(Level::Prefix, quote_pos)?;
                }
                on_quotes(&run);
            }
            '(' | '[' | '{' => depth.open(Level::Bracket, pos)?,
            ')' | ']' | '}' => depth.close_bracket(),
            c if is_token_boundary(c) => {}
            _ => {
                scan.skip_while(|c| !is_token_boundary(c));
                depth.form_done();
            }
        }
    }
    Ok(())
}

fn quote_wrapped(form: Syntax, start: usize, quotes: &[QuotePrefix]) -> Syntax {
    let first = quotes.partition_point(|q| q.target < start);
    let last = quotes.partition_point(|q| q.target <= start);
    quotes[first..last].iter().rev().fold(form, |inner, q| {
        let span = inner.span.as_ref().map(|r| q.offset..r.end);
        Syntax::with_span(SyntaxKind::Quote(Box::new(inner)), q.pos, span)
    })
}

fn from_nodes(nodes: &[Node<'_>], quotes: &[QuotePrefix]) -> Result<Vec<Syntax>, Diagnostic> {
    nodes.iter().map(|node| from_node(node, quotes)).collect()
}

fn from_node(node: &Node<'_>, quotes: &[QuotePrefix]) -> Result<Syntax, Diagnostic> {
    let pos = pos_of(node.span);
    let kind = match &node.kind {
        NodeKind::Int(n) => SyntaxKind::Int(*n),
        NodeKind::Double(x) => SyntaxKind::Float(x.0),
        NodeKind::Bool(b) => SyntaxKind::Bool(*b),
        NodeKind::Char(c) => SyntaxKind::Char(*c),
        NodeKind::Str(s) => SyntaxKind::Str(Arc::from(
            unescape_str(s).map_err(|msg| Diagnostic::new(msg, pos))?,
        )),
        NodeKind::Symbol("unit") => SyntaxKind::Unit,
        NodeKind::Symbol(s) => SyntaxKind::Symbol(Arc::from(*s)),
        NodeKind::Key(k) => SyntaxKind::Key(Arc::from(*k)),
        NodeKind::Nil => SyntaxKind::Nil,
        NodeKind::List(children, _) => SyntaxKind::List(from_nodes(children, quotes)?),
        NodeKind::Vector(children, _) => SyntaxKind::Vector(from_nodes(children, quotes)?),
        NodeKind::Set(children, _) => SyntaxKind::Set(from_nodes(children, quotes)?),
        NodeKind::Map(entries, _) => SyntaxKind::Map(
            entries
                .iter()
                .map(|(k, v)| Ok((from_node(k, quotes)?, from_node(v, quotes)?)))
                .collect::<Result<Vec<_>, Diagnostic>>()?,
        ),
        _ => SyntaxKind::Unsupported,
    };
    Ok(quote_wrapped(
        Syntax::with_span(kind, pos, Some(node.span.0.ptr..node.span.1.ptr)),
        node.span.0.ptr,
        quotes,
    ))
}

/// Parses exactly one klisp s-expression form from `source` under `limits`
/// without macro expansion or evaluation.
pub fn parse_form(source: &str, limits: SourceLimits) -> Result<Syntax, Diagnostic> {
    let input = ReaderInput::new(source, limits)?;
    let mut forms = input.forms();
    let Some((form, _)) = forms.next_form()? else {
        return Err(Diagnostic::unplaced("the declaration is empty"));
    };
    if let Some((next, _)) = forms.next_form()? {
        return Err(Diagnostic::new(
            "a declaration is exactly one form; this starts a second one",
            next.pos,
        ));
    }
    Ok(form)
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
    let input = ReaderInput::new(source, limits)?;
    let mut forms = input.forms();
    let mut out = Vec::new();
    while let Some((form, _)) = forms.next_form()? {
        out.push(form);
    }
    Ok(out)
}

#[cfg(all(feature = "macros", not(feature = "include")))]
pub(crate) fn parse_declaration_forms_with(
    source: &str,
    limits: SourceLimits,
    forbid_user_macros: bool,
) -> Result<(Vec<Syntax>, Syntax), Diagnostic> {
    let input = ReaderInput::new(source, limits)?;
    let mut forms = input.forms();
    let mut defs = Vec::new();
    let body = loop {
        let Some((form, _)) = forms.next_form()? else {
            if defs.is_empty() {
                return Err(Diagnostic::unplaced("the declaration is empty"));
            }
            return Err(Diagnostic::unplaced(
                "the declaration has no function form after defsyntax",
            ));
        };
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
    if let Some((next, _)) = forms.next_form()? {
        return Err(Diagnostic::new(
            "a declaration is exactly one form; this starts a second one",
            next.pos,
        ));
    }
    Ok((defs, body))
}

/// Formats a parsed [`Syntax`] form into its canonical klisp text (the same
/// representation produced by `(syntax/text ...)`).
pub fn format_syntax(node: &Syntax) -> String {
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
        attach_next = matches!(&item.kind, SyntaxKind::Symbol(s) if s.as_ref() == "^");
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
