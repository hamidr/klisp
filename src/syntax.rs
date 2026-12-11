use crate::ast::Pos;
use crate::diag::Diagnostic;
use crate::edn_codec::{is_blank, unescape_str};
use crate::stored_text::free_nodes;
use crate::traverse::{DropDrain, Event, Traversal};
use clojure_reader::error::{Code, Error as ReadError};
use clojure_reader::parse::{parse, Node, NodeKind, SourceReader, Span};
use std::convert::Infallible;
use std::ops::Range;
use std::sync::Arc;

mod render;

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
    /// quote, tag or discard that crosses the limit. This is a rule for
    /// source text: stored journal, artifact, IO cache and value text are
    /// read at any depth, within `max_bytes`.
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
            ))
            .with_kind(crate::diag::DiagnosticKind::Limit));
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
fn map_syntax_err(d: Diagnostic) -> Diagnostic {
    if d.kind == crate::diag::DiagnosticKind::Type {
        d.with_kind(crate::diag::DiagnosticKind::Syntax)
    } else {
        d
    }
}

/// Unclosed openers, unmatched/mismatched closers, and unterminated string
/// literals return a [`Diagnostic`] with their 1-based [`Pos`].
pub fn scan_balanced_form(input: &str, limits: SourceLimits) -> Result<usize, Diagnostic> {
    scan_balanced_form_inner(input, limits).map_err(map_syntax_err)
}

fn scan_balanced_form_inner(input: &str, limits: SourceLimits) -> Result<usize, Diagnostic> {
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
                )
                .with_kind(crate::diag::DiagnosticKind::Limit));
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
                )
                .with_kind(crate::diag::DiagnosticKind::Limit));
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
    inspect_form_inner(source, limits).map_err(map_syntax_err)
}

fn inspect_form_inner(source: &str, limits: SourceLimits) -> Result<FormInfo, Diagnostic> {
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
    Module,
    Prelude,
}

/// A parsed klisp s-expression node with its 1-based source position and
/// optional source byte span.
///
/// [`PartialEq`] compares nodes structurally (ignoring source position and
/// byte span), so identical forms parsed at different offsets compare equal.
pub struct Syntax {
    /// The syntactic form of this node.
    pub kind: SyntaxKind,
    /// 1-based line and column where this node starts.
    pub pos: Pos,
    pub(crate) origin: SymbolOrigin,
    span: Option<Range<usize>>,
}

/// The kind of a parsed [`Syntax`] node.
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

enum SyntaxOrphans {
    Boxed(Box<Syntax>),
    Items(Vec<Syntax>),
    Entries(Vec<(Syntax, Syntax)>),
}

impl SyntaxOrphans {
    fn release(self) {
        let mut orphans = Some(self);
        let _ = DRAIN.try_with(|drain| {
            if let Some(orphans) = orphans.take() {
                drain.free(orphans);
            }
        });
        if let Some(orphans) = orphans {
            orphans.free_without_drain();
        }
    }

    fn free_without_drain(self) {
        let mut pending: Traversal<SyntaxOrphans, Infallible> = Traversal::new();
        let mut nodes = Vec::new();
        pending.enter(self);
        while let Some(event) = pending.next() {
            let orphans = match event {
                Event::Enter(orphans) => orphans,
                Event::Exit(never) => match never {},
            };
            match orphans {
                SyntaxOrphans::Boxed(mut boxed) => {
                    if let Some(children) = boxed.take_orphans() {
                        pending.enter(children);
                    }
                }
                SyntaxOrphans::Items(items) => nodes.extend(items),
                SyntaxOrphans::Entries(entries) => {
                    for (k, v) in entries {
                        nodes.push(k);
                        nodes.push(v);
                    }
                }
            }
            for mut node in nodes.drain(..) {
                if let Some(children) = node.take_orphans() {
                    pending.enter(children);
                }
            }
        }
    }
}

thread_local! {
    static DRAIN: DropDrain<SyntaxOrphans> = const { DropDrain::new() };
}

impl Drop for Syntax {
    #[inline]
    fn drop(&mut self) {
        if self.has_children() {
            self.release_orphans();
        }
    }
}

impl Syntax {
    #[inline]
    fn has_children(&self) -> bool {
        match &self.kind {
            SyntaxKind::Quote(_) => true,
            SyntaxKind::List(items) | SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
                !items.is_empty()
            }
            SyntaxKind::Map(entries) => !entries.is_empty(),
            _ => false,
        }
    }

    #[cold]
    #[inline(never)]
    fn release_orphans(&mut self) {
        if let Some(orphans) = self.take_orphans() {
            orphans.release();
        }
    }

    fn take_orphans(&mut self) -> Option<SyntaxOrphans> {
        match &mut self.kind {
            SyntaxKind::Quote(_) => {
                if let SyntaxKind::Quote(inner) = std::mem::replace(&mut self.kind, SyntaxKind::Nil)
                {
                    Some(SyntaxOrphans::Boxed(inner))
                } else {
                    None
                }
            }
            SyntaxKind::List(items) | SyntaxKind::Vector(items) | SyntaxKind::Set(items)
                if !items.is_empty() =>
            {
                Some(SyntaxOrphans::Items(std::mem::take(items)))
            }
            SyntaxKind::Map(entries) if !entries.is_empty() => {
                Some(SyntaxOrphans::Entries(std::mem::take(entries)))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum SeqKind {
    List,
    Vector,
    Set,
}

enum CloneExit {
    Quote {
        pos: Pos,
        origin: SymbolOrigin,
        span: Option<Range<usize>>,
    },
    Seq {
        kind: SeqKind,
        len: usize,
        pos: Pos,
        origin: SymbolOrigin,
        span: Option<Range<usize>>,
    },
    Map {
        pairs: usize,
        pos: Pos,
        origin: SymbolOrigin,
        span: Option<Range<usize>>,
    },
}

fn clone_leaf_kind(kind: &SyntaxKind) -> Option<SyntaxKind> {
    Some(match kind {
        SyntaxKind::Int(n) => SyntaxKind::Int(*n),
        SyntaxKind::Float(x) => SyntaxKind::Float(*x),
        SyntaxKind::Bool(b) => SyntaxKind::Bool(*b),
        SyntaxKind::Char(c) => SyntaxKind::Char(*c),
        SyntaxKind::Str(s) => SyntaxKind::Str(Arc::clone(s)),
        SyntaxKind::Symbol(s) => SyntaxKind::Symbol(Arc::clone(s)),
        SyntaxKind::Key(k) => SyntaxKind::Key(Arc::clone(k)),
        SyntaxKind::Unit => SyntaxKind::Unit,
        SyntaxKind::Nil => SyntaxKind::Nil,
        SyntaxKind::Unsupported => SyntaxKind::Unsupported,
        SyntaxKind::List(items) if items.is_empty() => SyntaxKind::List(Vec::new()),
        SyntaxKind::Vector(items) if items.is_empty() => SyntaxKind::Vector(Vec::new()),
        SyntaxKind::Set(items) if items.is_empty() => SyntaxKind::Set(Vec::new()),
        SyntaxKind::Map(entries) if entries.is_empty() => SyntaxKind::Map(Vec::new()),
        _ => return None,
    })
}

fn drain_pairs(built: &mut Vec<Syntax>, pairs: usize) -> Vec<(Syntax, Syntax)> {
    let start = built.len() - pairs * 2;
    let mut iter = built.drain(start..);
    let mut entries = Vec::with_capacity(pairs);
    while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
        entries.push((k, v));
    }
    entries
}

fn wrap_seq(kind: SeqKind, items: Vec<Syntax>) -> SyntaxKind {
    match kind {
        SeqKind::List => SyntaxKind::List(items),
        SeqKind::Vector => SyntaxKind::Vector(items),
        SeqKind::Set => SyntaxKind::Set(items),
    }
}

impl Clone for Syntax {
    fn clone(&self) -> Self {
        let mut walk: Traversal<&Syntax, CloneExit> = Traversal::new();
        let mut built: Vec<Syntax> = Vec::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(node) => {
                    if let Some(kind) = clone_leaf_kind(&node.kind) {
                        built.push(Syntax {
                            kind,
                            pos: node.pos,
                            origin: node.origin,
                            span: node.span.clone(),
                        });
                        continue;
                    }
                    match &node.kind {
                        SyntaxKind::Quote(inner) => {
                            walk.exit(CloneExit::Quote {
                                pos: node.pos,
                                origin: node.origin,
                                span: node.span.clone(),
                            });
                            walk.enter(inner);
                        }
                        SyntaxKind::List(items) => {
                            walk.exit(CloneExit::Seq {
                                kind: SeqKind::List,
                                len: items.len(),
                                pos: node.pos,
                                origin: node.origin,
                                span: node.span.clone(),
                            });
                            walk.enter_all(items.iter());
                        }
                        SyntaxKind::Vector(items) => {
                            walk.exit(CloneExit::Seq {
                                kind: SeqKind::Vector,
                                len: items.len(),
                                pos: node.pos,
                                origin: node.origin,
                                span: node.span.clone(),
                            });
                            walk.enter_all(items.iter());
                        }
                        SyntaxKind::Set(items) => {
                            walk.exit(CloneExit::Seq {
                                kind: SeqKind::Set,
                                len: items.len(),
                                pos: node.pos,
                                origin: node.origin,
                                span: node.span.clone(),
                            });
                            walk.enter_all(items.iter());
                        }
                        SyntaxKind::Map(entries) => {
                            walk.exit(CloneExit::Map {
                                pairs: entries.len(),
                                pos: node.pos,
                                origin: node.origin,
                                span: node.span.clone(),
                            });
                            walk.enter_all(entries.iter().flat_map(|(k, v)| [k, v]));
                        }
                        _ => unreachable!("leaf kinds handled above"),
                    }
                }
                Event::Exit(exit) => {
                    let (kind, pos, origin, span) = match exit {
                        CloneExit::Quote { pos, origin, span } => {
                            let inner = built.pop().expect("quoted child");
                            (SyntaxKind::Quote(Box::new(inner)), pos, origin, span)
                        }
                        CloneExit::Seq {
                            kind,
                            len,
                            pos,
                            origin,
                            span,
                        } => {
                            let start = built.len() - len;
                            let items: Vec<Syntax> = built.drain(start..).collect();
                            (wrap_seq(kind, items), pos, origin, span)
                        }
                        CloneExit::Map {
                            pairs,
                            pos,
                            origin,
                            span,
                        } => (
                            SyntaxKind::Map(drain_pairs(&mut built, pairs)),
                            pos,
                            origin,
                            span,
                        ),
                    };
                    built.push(Syntax {
                        kind,
                        pos,
                        origin,
                        span,
                    });
                }
            }
        }
        built.pop().expect("root syntax")
    }
}

impl Clone for SyntaxKind {
    fn clone(&self) -> Self {
        if let Some(leaf) = clone_leaf_kind(self) {
            return leaf;
        }
        match self {
            SyntaxKind::Quote(inner) => SyntaxKind::Quote(Box::new((**inner).clone())),
            SyntaxKind::List(items) => SyntaxKind::List(items.iter().map(Syntax::clone).collect()),
            SyntaxKind::Vector(items) => {
                SyntaxKind::Vector(items.iter().map(Syntax::clone).collect())
            }
            SyntaxKind::Set(items) => SyntaxKind::Set(items.iter().map(Syntax::clone).collect()),
            SyntaxKind::Map(entries) => SyntaxKind::Map(
                entries
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            ),
            _ => unreachable!("leaf kinds handled above"),
        }
    }
}

fn kind_eq_step<'a>(
    a: &'a SyntaxKind,
    b: &'a SyntaxKind,
    walk: &mut Traversal<(&'a Syntax, &'a Syntax), Infallible>,
) -> bool {
    match (a, b) {
        (SyntaxKind::Int(x), SyntaxKind::Int(y)) => x == y,
        (SyntaxKind::Float(x), SyntaxKind::Float(y)) => x == y,
        (SyntaxKind::Bool(x), SyntaxKind::Bool(y)) => x == y,
        (SyntaxKind::Char(x), SyntaxKind::Char(y)) => x == y,
        (SyntaxKind::Str(x), SyntaxKind::Str(y)) => x == y,
        (SyntaxKind::Symbol(x), SyntaxKind::Symbol(y)) => x == y,
        (SyntaxKind::Key(x), SyntaxKind::Key(y)) => x == y,
        (SyntaxKind::Unit, SyntaxKind::Unit)
        | (SyntaxKind::Nil, SyntaxKind::Nil)
        | (SyntaxKind::Unsupported, SyntaxKind::Unsupported) => true,
        (SyntaxKind::Quote(x), SyntaxKind::Quote(y)) => {
            walk.enter((x, y));
            true
        }
        (SyntaxKind::List(x), SyntaxKind::List(y))
        | (SyntaxKind::Vector(x), SyntaxKind::Vector(y))
        | (SyntaxKind::Set(x), SyntaxKind::Set(y)) => {
            if x.len() != y.len() {
                return false;
            }
            walk.enter_all(x.iter().zip(y.iter()));
            true
        }
        (SyntaxKind::Map(x), SyntaxKind::Map(y)) => {
            if x.len() != y.len() {
                return false;
            }
            walk.enter_all(
                x.iter()
                    .zip(y.iter())
                    .flat_map(|((k1, v1), (k2, v2))| [(k1, k2), (v1, v2)]),
            );
            true
        }
        _ => false,
    }
}

fn drain_eq_walk<'a>(walk: &mut Traversal<(&'a Syntax, &'a Syntax), Infallible>) -> bool {
    while let Some(event) = walk.next() {
        let (x, y) = match event {
            Event::Enter(pair) => pair,
            Event::Exit(never) => match never {},
        };
        if x.origin != y.origin || !kind_eq_step(&x.kind, &y.kind, walk) {
            return false;
        }
    }
    true
}

impl PartialEq for Syntax {
    fn eq(&self, other: &Self) -> bool {
        let mut walk: Traversal<(&Syntax, &Syntax), Infallible> = Traversal::new();
        walk.enter((self, other));
        drain_eq_walk(&mut walk)
    }
}

impl PartialEq for SyntaxKind {
    fn eq(&self, other: &Self) -> bool {
        let mut walk: Traversal<(&Syntax, &Syntax), Infallible> = Traversal::new();
        kind_eq_step(self, other, &mut walk) && drain_eq_walk(&mut walk)
    }
}

impl Syntax {
    /// Source byte range (`start..end`) of this node in the input text, or
    /// `None` for nodes synthesized without a direct source slice (such as
    /// macro-expanded syntax).
    pub fn span(&self) -> Option<Range<usize>> {
        self.span.clone()
    }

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

    pub(crate) fn with_origin(kind: SyntaxKind, pos: Pos, origin: SymbolOrigin) -> Self {
        Self {
            kind,
            pos,
            origin,
            span: None,
        }
    }

    /// Consumes this node and returns its [`SyntaxKind`].
    ///
    /// Because [`Syntax`] implements [`Drop`], Rust forbids moving `node.kind`
    /// out directly (`E0509`); this method provides a zero-copy by-value path.
    pub fn into_kind(mut self) -> SyntaxKind {
        std::mem::replace(&mut self.kind, SyntaxKind::Nil)
    }

    pub(crate) fn is_defsyntax(&self) -> bool {
        matches!(
            &self.kind,
            SyntaxKind::List(items)
                if matches!(items.first().map(|n| &n.kind), Some(SyntaxKind::Symbol(s)) if s.as_ref() == "defsyntax")
        )
    }

    pub(crate) fn contains_defsyntax(&self) -> Option<Pos> {
        let mut walk: Traversal<&Syntax, Infallible> = Traversal::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            let node = match event {
                Event::Enter(node) => node,
                Event::Exit(never) => match never {},
            };
            if node.is_defsyntax() {
                return Some(node.pos);
            }
            match &node.kind {
                SyntaxKind::Quote(inner) => walk.enter(inner),
                SyntaxKind::List(items) | SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
                    walk.enter_all(items.iter());
                }
                SyntaxKind::Map(entries) => {
                    walk.enter_all(entries.iter().flat_map(|(k, v)| [k, v]));
                }
                _ => {}
            }
        }
        None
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
        return Err(
            Diagnostic::unplaced(format!("declaration is larger than {max_bytes} bytes"))
                .with_kind(crate::diag::DiagnosticKind::Limit),
        );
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
            if !node.leading_discards.is_empty() {
                free_nodes([node]);
            }
            return Ok(None);
        }
        let end = node.span.1.ptr;
        let result = from_node(node, self.quotes)?;
        Ok(Some((result, end)))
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

const INLINE_DEPTH: usize = 64;

/// Nesting of open brackets, of quotes and tags still waiting for their form
/// and of discards still waiting for the form they drop, where each level
/// counts against `max_nesting`.
struct FormDepth {
    inline: [Level; INLINE_DEPTH],
    inline_len: usize,
    overflow: Vec<Level>,
    max_nesting: usize,
}

impl FormDepth {
    fn new(max_nesting: usize) -> Self {
        Self {
            inline: [Level::Bracket; INLINE_DEPTH],
            inline_len: 0,
            overflow: Vec::new(),
            max_nesting,
        }
    }

    #[inline]
    fn len(&self) -> usize {
        self.inline_len + self.overflow.len()
    }

    #[inline]
    fn last(&self) -> Option<Level> {
        if let Some(&l) = self.overflow.last() {
            Some(l)
        } else if self.inline_len > 0 {
            Some(self.inline[self.inline_len - 1])
        } else {
            None
        }
    }

    #[inline]
    fn pop(&mut self) -> Option<Level> {
        if let Some(l) = self.overflow.pop() {
            Some(l)
        } else if self.inline_len > 0 {
            self.inline_len -= 1;
            Some(self.inline[self.inline_len])
        } else {
            None
        }
    }

    #[inline]
    fn open(&mut self, level: Level, pos: Pos) -> Result<(), Diagnostic> {
        if self.inline_len < INLINE_DEPTH {
            self.inline[self.inline_len] = level;
            self.inline_len += 1;
        } else {
            self.overflow.push(level);
        }
        if self.len() > self.max_nesting {
            return Err(Diagnostic::new(
                format!(
                    "declaration nests forms more than {} levels deep",
                    self.max_nesting
                ),
                pos,
            )
            .with_kind(crate::diag::DiagnosticKind::Limit));
        }
        Ok(())
    }

    #[inline]
    fn form_done(&mut self) {
        while self.last() == Some(Level::Prefix) {
            self.pop();
        }
        if self.last() == Some(Level::Discard) {
            self.pop();
        }
    }

    #[inline]
    fn close_bracket(&mut self) {
        while let Some(level) = self.pop() {
            if level == Level::Bracket {
                break;
            }
        }
        self.form_done();
    }
}

fn fast_ascii_check_no_quotes(source: &str, max_nesting: usize) -> Option<()> {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        i += 1;
        match b {
            b'(' | b'[' | b'{' => {
                depth += 1;
                if depth > max_nesting {
                    return None;
                }
            }
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
            }
            b'"' => {
                while i < bytes.len() {
                    let sb = bytes[i];
                    i += 1;
                    if sb == b'\\' {
                        if i < bytes.len() {
                            i += 1;
                        }
                    } else if sb == b'"' {
                        break;
                    }
                }
            }
            b';' => {
                while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
            }
            b'\'' | b'#' | b'\\' => return None,
            0x80..=0xff => return None,
            _ => {}
        }
    }
    Some(())
}

fn standalone_quotes(source: &str, max_nesting: usize) -> Result<Vec<(usize, Pos)>, Diagnostic> {
    if fast_ascii_check_no_quotes(source, max_nesting).is_some() {
        return Ok(Vec::new());
    }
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
    let mut depth = FormDepth::new(max_nesting);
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

#[inline]
fn quote_wrapped(form: Syntax, start: usize, quotes: &[QuotePrefix]) -> Syntax {
    if quotes.is_empty() {
        return form;
    }
    let first = quotes.partition_point(|q| q.target < start);
    let last = quotes.partition_point(|q| q.target <= start);
    quotes[first..last].iter().rev().fold(form, |inner, q| {
        let span = inner.span.as_ref().map(|r| q.offset..r.end);
        Syntax::with_span(SyntaxKind::Quote(Box::new(inner)), q.pos, span)
    })
}

enum NodeExit {
    Seq {
        kind: SeqKind,
        len: usize,
        pos: Pos,
        span: Range<usize>,
    },
    Map {
        pairs: usize,
        pos: Pos,
        span: Range<usize>,
    },
    AnonFn {
        pos: Pos,
        span: Range<usize>,
    },
}

const MAX_ANON_FN_ARITY: usize = 16;

fn parse_anon_fn_placeholder(sym: &str, pos: Pos) -> Result<usize, Diagnostic> {
    if sym == "%" {
        return Ok(1);
    }
    let rest = &sym[1..];
    let valid_digits = !rest.is_empty()
        && matches!(rest.as_bytes()[0], b'1'..=b'9')
        && rest.bytes().all(|b| b.is_ascii_digit());
    if valid_digits {
        if let Ok(idx) = rest.parse::<usize>() {
            if idx <= MAX_ANON_FN_ARITY {
                return Ok(idx);
            }
        }
    }
    Err(Diagnostic::new(
        format!("invalid #fn placeholder `{sym}`: expected `%` or `%1`..`%{MAX_ANON_FN_ARITY}`"),
        pos,
    ))
}

fn rewrite_anon_fn_placeholders(body: &mut Syntax) -> Result<usize, Diagnostic> {
    let mut max_arity = 0usize;
    let mut stack: Vec<&mut Syntax> = vec![body];
    while let Some(node) = stack.pop() {
        let pos = node.pos;
        match &mut node.kind {
            SyntaxKind::Symbol(sym) if sym.starts_with('%') => {
                let idx = parse_anon_fn_placeholder(sym, pos)?;
                *sym = Arc::from(format!("__arg{idx}"));
                max_arity = max_arity.max(idx);
            }
            SyntaxKind::Quote(_) => {}
            SyntaxKind::List(items) | SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
                stack.extend(items.iter_mut().rev());
            }
            SyntaxKind::Map(entries) => {
                for (k, v) in entries.iter_mut().rev() {
                    stack.push(v);
                    stack.push(k);
                }
            }
            _ => {}
        }
    }
    Ok(max_arity)
}

fn build_anon_fn(mut body: Syntax, pos: Pos) -> Result<SyntaxKind, Diagnostic> {
    let arity = rewrite_anon_fn_placeholders(&mut body)?;
    let mut params = Vec::with_capacity(arity);
    for idx in 1..=arity {
        params.push(Syntax::new(
            SyntaxKind::Symbol(Arc::from(format!("__arg{idx}"))),
            pos,
        ));
    }
    Ok(SyntaxKind::List(vec![
        Syntax::new(SyntaxKind::Symbol(Arc::from("fn")), pos),
        Syntax::new(SyntaxKind::Vector(params), pos),
        body,
    ]))
}

fn drain_walk_nodes<'e>(walk: &mut Traversal<Node<'e>, NodeExit>) {
    let mut rem = Vec::new();
    while let Some(event) = walk.next() {
        if let Event::Enter(n) = event {
            rem.push(n);
        }
    }
    if !rem.is_empty() {
        free_nodes(rem);
    }
}

fn from_node(root: Node<'_>, quotes: &[QuotePrefix]) -> Result<Syntax, Diagnostic> {
    let mut walk: Traversal<Node<'_>, NodeExit> = Traversal::with_capacity(16);
    let mut built: Vec<Syntax> = Vec::with_capacity(16);
    let mut anon_fn_depth: usize = 0;
    walk.enter(root);
    while let Some(event) = walk.next() {
        match event {
            Event::Enter(mut node) => {
                let pos = pos_of(node.span);
                let start = node.span.0.ptr;
                let end = node.span.1.ptr;
                if !node.leading_discards.is_empty() {
                    let discards = std::mem::take(&mut node.leading_discards);
                    free_nodes(discards.into_iter().map(|d| d.0));
                }
                let leaf = match &mut node.kind {
                    NodeKind::Int(n) => Some(SyntaxKind::Int(*n)),
                    NodeKind::Double(x) => Some(SyntaxKind::Float(x.0)),
                    NodeKind::Bool(b) => Some(SyntaxKind::Bool(*b)),
                    NodeKind::Char(c) => Some(SyntaxKind::Char(*c)),
                    NodeKind::Str(s) => match unescape_str(s) {
                        Ok(u) => Some(SyntaxKind::Str(Arc::from(u))),
                        Err(msg) => {
                            drain_walk_nodes(&mut walk);
                            return Err(Diagnostic::new(msg, pos));
                        }
                    },
                    NodeKind::Symbol("unit") => Some(SyntaxKind::Unit),
                    NodeKind::Symbol(s) => Some(SyntaxKind::Symbol(Arc::from(*s))),
                    NodeKind::Key(k) => Some(SyntaxKind::Key(Arc::from(*k))),
                    NodeKind::Nil => Some(SyntaxKind::Nil),
                    NodeKind::List(children, trailing) => {
                        if !trailing.is_empty() {
                            let t = std::mem::take(trailing);
                            free_nodes(t.into_iter().map(|d| d.0));
                        }
                        if children.is_empty() {
                            Some(SyntaxKind::List(Vec::new()))
                        } else {
                            let items = std::mem::take(children);
                            walk.exit(NodeExit::Seq {
                                kind: SeqKind::List,
                                len: items.len(),
                                pos,
                                span: start..end,
                            });
                            walk.enter_all(items);
                            None
                        }
                    }
                    NodeKind::Vector(children, trailing) => {
                        if !trailing.is_empty() {
                            let t = std::mem::take(trailing);
                            free_nodes(t.into_iter().map(|d| d.0));
                        }
                        if children.is_empty() {
                            Some(SyntaxKind::Vector(Vec::new()))
                        } else {
                            let items = std::mem::take(children);
                            walk.exit(NodeExit::Seq {
                                kind: SeqKind::Vector,
                                len: items.len(),
                                pos,
                                span: start..end,
                            });
                            walk.enter_all(items);
                            None
                        }
                    }
                    NodeKind::Set(children, trailing) => {
                        if !trailing.is_empty() {
                            let t = std::mem::take(trailing);
                            free_nodes(t.into_iter().map(|d| d.0));
                        }
                        if children.is_empty() {
                            Some(SyntaxKind::Set(Vec::new()))
                        } else {
                            let items = std::mem::take(children);
                            walk.exit(NodeExit::Seq {
                                kind: SeqKind::Set,
                                len: items.len(),
                                pos,
                                span: start..end,
                            });
                            walk.enter_all(items);
                            None
                        }
                    }
                    NodeKind::Map(entries, trailing) => {
                        if !trailing.is_empty() {
                            let t = std::mem::take(trailing);
                            free_nodes(t.into_iter().map(|d| d.0));
                        }
                        if entries.is_empty() {
                            Some(SyntaxKind::Map(Vec::new()))
                        } else {
                            let pairs = std::mem::take(entries);
                            walk.exit(NodeExit::Map {
                                pairs: pairs.len(),
                                pos,
                                span: start..end,
                            });
                            walk.enter_all(pairs.into_iter().flat_map(|(k, v)| [k, v]));
                            None
                        }
                    }
                    NodeKind::Tagged("fn", _, _) => {
                        if anon_fn_depth > 0 {
                            free_nodes([node]);
                            drain_walk_nodes(&mut walk);
                            return Err(Diagnostic::new("nested #fn is not allowed", pos));
                        }
                        if let NodeKind::Tagged(_, _, inner) =
                            std::mem::replace(&mut node.kind, NodeKind::Nil)
                        {
                            anon_fn_depth += 1;
                            walk.exit(NodeExit::AnonFn {
                                pos,
                                span: start..end,
                            });
                            walk.enter(*inner);
                        }
                        None
                    }
                    NodeKind::Tagged(_, _, _) => {
                        free_nodes([node]);
                        Some(SyntaxKind::Unsupported)
                    }
                    _ => Some(SyntaxKind::Unsupported),
                };
                if let Some(kind) = leaf {
                    built.push(quote_wrapped(
                        Syntax::with_span(kind, pos, Some(start..end)),
                        start,
                        quotes,
                    ));
                }
            }
            Event::Exit(exit) => {
                let (kind, pos, span) = match exit {
                    NodeExit::Seq {
                        kind,
                        len,
                        pos,
                        span,
                    } => {
                        let start = built.len() - len;
                        let items: Vec<Syntax> = built.drain(start..).collect();
                        (wrap_seq(kind, items), pos, span)
                    }
                    NodeExit::Map { pairs, pos, span } => {
                        (SyntaxKind::Map(drain_pairs(&mut built, pairs)), pos, span)
                    }
                    NodeExit::AnonFn { pos, span } => {
                        anon_fn_depth -= 1;
                        let body = built.pop().expect("anon fn body");
                        let kind = match build_anon_fn(body, pos) {
                            Ok(kind) => kind,
                            Err(diag) => {
                                drain_walk_nodes(&mut walk);
                                return Err(diag);
                            }
                        };
                        (kind, pos, span)
                    }
                };
                let start = span.start;
                built.push(quote_wrapped(
                    Syntax::with_span(kind, pos, Some(span)),
                    start,
                    quotes,
                ));
            }
        }
    }
    Ok(built.pop().expect("root syntax"))
}

#[inline]
fn is_ascii_ws_only(s: &str) -> bool {
    s.bytes()
        .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b','))
}

/// Parses exactly one klisp s-expression form from `source` under `limits`
/// without macro expansion or evaluation.
pub fn parse_form(source: &str, limits: SourceLimits) -> Result<Syntax, Diagnostic> {
    parse_form_inner(source, limits).map_err(map_syntax_err)
}

fn parse_form_inner(source: &str, limits: SourceLimits) -> Result<Syntax, Diagnostic> {
    let input = ReaderInput::new(source, limits)?;
    let mut forms = input.forms();
    let Some((form, end)) = forms.next_form()? else {
        return Err(Diagnostic::unplaced("the declaration is empty"));
    };
    if !is_ascii_ws_only(&input.text[end..]) {
        if let Some((next, _)) = forms.next_form()? {
            return Err(Diagnostic::new(
                "a declaration is exactly one form; this starts a second one",
                next.pos,
            ));
        }
    }
    Ok(form)
}

pub(crate) fn parse_prelude_forms_with(
    source: &str,
    limits: SourceLimits,
) -> Result<Vec<Syntax>, Diagnostic> {
    parse_prelude_forms_with_inner(source, limits).map_err(map_syntax_err)
}

fn parse_prelude_forms_with_inner(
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

#[cfg(not(feature = "include"))]
pub(crate) fn parse_declaration_forms_with(
    source: &str,
    limits: SourceLimits,
    forbid_user_macros: bool,
) -> Result<(Vec<Syntax>, Syntax), Diagnostic> {
    parse_declaration_forms_with_inner(source, limits, forbid_user_macros).map_err(map_syntax_err)
}

#[cfg(not(feature = "include"))]
fn parse_declaration_forms_with_inner(
    source: &str,
    limits: SourceLimits,
    forbid_user_macros: bool,
) -> Result<(Vec<Syntax>, Syntax), Diagnostic> {
    let input = ReaderInput::new(source, limits)?;
    let mut forms = input.forms();
    let mut defs = Vec::new();
    let (body, end) = loop {
        let Some((form, end)) = forms.next_form()? else {
            if defs.is_empty() {
                return Err(Diagnostic::unplaced("the declaration is empty"));
            }
            return Err(Diagnostic::unplaced(
                "the declaration has no function form after defsyntax",
            ));
        };
        if form.is_defsyntax() {
            if forbid_user_macros {
                return Err(
                    Diagnostic::new("defsyntax is not allowed in declarations", form.pos)
                        .with_kind(crate::diag::DiagnosticKind::Macro),
                );
            }
            defs.push(form);
        } else {
            break (form, end);
        }
    };
    if !is_ascii_ws_only(&input.text[end..]) {
        if let Some((next, _)) = forms.next_form()? {
            return Err(Diagnostic::new(
                "a declaration is exactly one form; this starts a second one",
                next.pos,
            ));
        }
    }
    Ok((defs, body))
}

/// Formats a parsed [`Syntax`] form into its canonical klisp text (the same
/// representation produced by `(syntax/text ...)`).
pub fn format_syntax(node: &Syntax) -> String {
    format_syntax_with_capacity(node, 0)
}

pub(crate) fn format_syntax_with_capacity(node: &Syntax, cap: usize) -> String {
    let mut out = String::with_capacity(cap);
    let _ = render::write_syntax(node, &mut out);
    out
}

#[cfg(test)]
mod walk_tests;
