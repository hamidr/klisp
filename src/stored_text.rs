//! klisp's own reader for stored text (ADR-032 Decision 5): journal,
//! artifact, IO cache and value text. It reads the EDN subset klisp writes
//! into the same [`Node`] trees `clojure-reader` builds, so the decoders stay
//! as they are, but on a heap stack: input of any depth reads in linear time,
//! and a tree is freed on the traversal engine on every path, a parse error
//! at any depth included.
//!
//! The subset: vectors, lists, maps and sets; the `#klisp/key` tag before a
//! string; strings with the escapes `\\`, `\"`, `\n`, `\r` and `\t`;
//! characters written `\c`, `\newline`, `\space` or `\tab`; decimal integers
//! and floats; keywords, symbols, `nil`, `true` and `false`. Blanks, commas
//! and `;` comments separate forms. Anything else, such as a discard (`#_`),
//! another tag, `\return`, or a hex, radix, ratio or `+`-signed number, is a
//! parse error. Errors name the same `clojure-reader` error codes.

use crate::edn_codec::{BYTES_VALUE_TAG, DYN_VALUE_TAG, ESCAPED_RECORD_KEY_TAG, OPAQUE_VALUE_TAG};
use crate::traverse::{Event, Traversal};
use clojure_reader::error::Code;
use clojure_reader::parse::{Node, NodeKind, Position, Span};
use std::convert::Infallible;

/// Why stored text was refused before decoding.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StoredTextError {
    /// The text is not in the subset: the `clojure-reader` error code's name.
    Parse(String),
    /// A second form follows the first.
    Trailing,
}

/// The one form of a stored text, freed on the traversal engine when it
/// drops.
pub(crate) struct StoredForm<'e> {
    root: Option<Node<'e>>,
}

impl<'e> StoredForm<'e> {
    /// The form, or `None` when the text holds only blanks and comments.
    pub(crate) fn root(&self) -> Option<&Node<'e>> {
        self.root.as_ref()
    }
}

impl Drop for StoredForm<'_> {
    fn drop(&mut self) {
        free_nodes(self.root.take());
    }
}

/// Reads the one form of `text`: a malformed first or second form is a
/// parse error, and a second form is trailing data.
pub(crate) fn read_stored_form(text: &str) -> Result<StoredForm<'_>, StoredTextError> {
    let mut reader = Reader::new(text);
    let parse = |code: Code| StoredTextError::Parse(format!("{code:?}"));
    let first = StoredForm {
        root: reader.form().map_err(parse)?,
    };
    let second = StoredForm {
        root: reader.form().map_err(parse)?,
    };
    if second.root.is_some() {
        return Err(StoredTextError::Trailing);
    }
    Ok(first)
}

/// Frees parsed trees on a walk of the traversal engine: each node gives up
/// its children, discards included, before it drops, so the drop glue of
/// `Node` never recurses.
pub(crate) fn free_nodes<'e>(nodes: impl IntoIterator<Item = Node<'e>>) {
    let mut walk: Traversal<Node<'e>, Infallible> = Traversal::new();
    walk.enter_all(nodes);
    while let Some(event) = walk.next() {
        let mut node = match event {
            Event::Enter(node) => node,
            Event::Exit(never) => match never {},
        };
        let mut discards = std::mem::take(&mut node.leading_discards);
        match &mut node.kind {
            NodeKind::Vector(items, trailing)
            | NodeKind::List(items, trailing)
            | NodeKind::Set(items, trailing) => {
                walk.enter_all(std::mem::take(items));
                discards.append(trailing);
            }
            NodeKind::Map(entries, trailing) => {
                for (key, value) in std::mem::take(entries) {
                    walk.enter(key);
                    walk.enter(value);
                }
                discards.append(trailing);
            }
            NodeKind::Tagged(_, _, inner) => walk.enter(std::mem::take(&mut **inner)),
            _ => {}
        }
        walk.enter_all(discards.into_iter().map(|discard| discard.0));
    }
}

const DELIMITERS: [char; 8] = [',', ']', '}', ')', ';', '(', '[', '{'];

fn is_token_boundary(c: char) -> bool {
    c.is_whitespace() || DELIMITERS.contains(&c) || c == '"'
}

/// A container still open, with the children read so far.
enum Open<'e> {
    Vector(Vec<Node<'e>>),
    List(Vec<Node<'e>>),
    Set(Vec<Node<'e>>),
    Map(Vec<(Node<'e>, Node<'e>)>, Option<Node<'e>>),
}

struct Frame<'e> {
    open: Open<'e>,
    start: Position,
}

/// The containers open while one form is read, outermost first; whatever
/// they hold is freed on the traversal engine if reading stops early.
struct Frames<'e>(Vec<Frame<'e>>);

impl Drop for Frames<'_> {
    fn drop(&mut self) {
        free_nodes(self.0.drain(..).flat_map(|frame| {
            match frame.open {
                Open::Vector(items) | Open::List(items) | Open::Set(items) => items,
                Open::Map(entries, pending) => entries
                    .into_iter()
                    .flat_map(|(key, value)| [key, value])
                    .chain(pending)
                    .collect(),
            }
        }));
    }
}

/// A cursor over stored text that counts lines and columns the way
/// `clojure-reader` does, so the spans of the trees agree.
struct Reader<'e> {
    text: &'e str,
    at: Position,
}

impl<'e> Reader<'e> {
    fn new(text: &'e str) -> Self {
        Reader {
            text,
            at: Position {
                line: 1,
                column: 1,
                ptr: 0,
            },
        }
    }

    fn peek(&self) -> Option<char> {
        self.text[self.at.ptr..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        let crlf = c == '\n' && self.text[..self.at.ptr].ends_with('\r');
        self.at.ptr += c.len_utf8();
        if c == '\r' || (c == '\n' && !crlf) {
            self.at.line += 1;
            self.at.column = 1;
        } else if !crlf {
            self.at.column += 1;
        }
        Some(c)
    }

    fn skip_blanks(&mut self) {
        while let Some(c) = self.peek() {
            if c == ';' {
                while self.peek().is_some_and(|c| !matches!(c, '\n' | '\r')) {
                    self.bump();
                }
            } else if c == ',' || c.is_whitespace() {
                self.bump();
            } else {
                break;
            }
        }
    }

    /// Reads the next form, or `None` at the end of the text.
    fn form(&mut self) -> Result<Option<Node<'e>>, Code> {
        let mut frames = Frames(Vec::new());
        loop {
            self.skip_blanks();
            let start = self.at;
            let Some(c) = self.peek() else {
                if frames.0.is_empty() {
                    return Ok(None);
                }
                return Err(Code::UnexpectedEOF);
            };
            let open = match c {
                '[' => Some(Open::Vector(Vec::new())),
                '(' => Some(Open::List(Vec::new())),
                '{' => Some(Open::Map(Vec::new(), None)),
                '#' if self.text[start.ptr + 1..].starts_with('{') => {
                    self.bump();
                    Some(Open::Set(Vec::new()))
                }
                _ => None,
            };
            if let Some(open) = open {
                self.bump();
                frames.0.push(Frame { open, start });
                continue;
            }
            let node = match c {
                ']' | ')' | '}' => self.close(&mut frames, c)?,
                '#' => self.tagged(start)?,
                '"' => self.string(start)?,
                '\\' => self.character(start)?,
                _ => self.atom(start)?,
            };
            match frames.0.last_mut() {
                None => return Ok(Some(node)),
                Some(frame) => frame.open.push(node),
            }
        }
    }

    fn close(&mut self, frames: &mut Frames<'e>, delimiter: char) -> Result<Node<'e>, Code> {
        let unmatched = Code::UnmatchedDelimiter(delimiter);
        let expected = match frames.0.last().map(|frame| &frame.open) {
            None => return Err(unmatched),
            Some(Open::Vector(_)) => ']',
            Some(Open::List(_)) => ')',
            Some(Open::Map(_, Some(_))) if delimiter == '}' => return Err(Code::UnexpectedEOF),
            Some(Open::Map(..) | Open::Set(_)) => '}',
        };
        if delimiter != expected {
            return Err(unmatched);
        }
        let frame = frames.0.pop().ok_or(unmatched)?;
        self.bump();
        let kind = match frame.open {
            Open::Vector(items) => NodeKind::Vector(items, Vec::new()),
            Open::List(items) => NodeKind::List(items, Vec::new()),
            Open::Set(items) => NodeKind::Set(items, Vec::new()),
            Open::Map(entries, _) => NodeKind::Map(entries, Vec::new()),
        };
        Ok(Node::no_discards(kind, Span(frame.start, self.at)))
    }

    /// Reads `#klisp/key "name"` or `#klisp/opaque ["Name" "<base64>"]`,
    /// the only tags klisp writes.
    fn tagged(&mut self, start: Position) -> Result<Node<'e>, Code> {
        self.bump();
        match self.peek() {
            None => return Err(Code::UnexpectedEOF),
            Some(c) if c.is_whitespace() || DELIMITERS.contains(&c) => {
                return Err(Code::InvalidTag)
            }
            Some(_) => {}
        }
        let tag_start = self.at;
        while let Some(c) = self.peek() {
            if is_token_boundary(c) {
                break;
            }
            self.bump();
        }
        if self.peek().is_none() {
            return Err(Code::UnexpectedEOF);
        }
        let tag = &self.text[tag_start.ptr..self.at.ptr];
        let tag_span = Span(tag_start, self.at);
        match tag {
            ESCAPED_RECORD_KEY_TAG | BYTES_VALUE_TAG | DYN_VALUE_TAG => {
                self.skip_blanks();
                let inner_start = self.at;
                let inner = match self.peek() {
                    None => return Err(Code::UnexpectedEOF),
                    Some('"') => self.string(inner_start)?,
                    Some(c @ (']' | ')' | '}')) => return Err(Code::UnmatchedDelimiter(c)),
                    Some(_) => return Err(Code::InvalidTag),
                };
                let kind = NodeKind::Tagged(tag, tag_span, Box::new(inner));
                Ok(Node::no_discards(kind, Span(start, self.at)))
            }
            OPAQUE_VALUE_TAG => {
                self.skip_blanks();
                let vec_start = self.at;
                let inner = match self.peek() {
                    None => return Err(Code::UnexpectedEOF),
                    Some('[') => self.flat_vector(vec_start)?,
                    Some(c @ (']' | ')' | '}')) => return Err(Code::UnmatchedDelimiter(c)),
                    Some(_) => return Err(Code::InvalidTag),
                };
                let kind = NodeKind::Tagged(tag, tag_span, Box::new(inner));
                Ok(Node::no_discards(kind, Span(start, self.at)))
            }
            _ => Err(Code::InvalidTag),
        }
    }

    fn flat_vector(&mut self, start: Position) -> Result<Node<'e>, Code> {
        self.bump();
        let mut items = Vec::new();
        loop {
            self.skip_blanks();
            let item_start = self.at;
            let Some(c) = self.peek() else {
                free_nodes(items);
                return Err(Code::UnexpectedEOF);
            };
            match c {
                ']' => {
                    self.bump();
                    return Ok(Node::no_discards(
                        NodeKind::Vector(items, Vec::new()),
                        Span(start, self.at),
                    ));
                }
                ')' | '}' => {
                    free_nodes(items);
                    return Err(Code::UnmatchedDelimiter(c));
                }
                '"' => match self.string(item_start) {
                    Ok(node) => items.push(node),
                    Err(code) => {
                        free_nodes(items);
                        return Err(code);
                    }
                },
                '\\' => match self.character(item_start) {
                    Ok(node) => items.push(node),
                    Err(code) => {
                        free_nodes(items);
                        return Err(code);
                    }
                },
                '[' | '(' | '{' | '#' => {
                    free_nodes(items);
                    return Err(Code::InvalidTag);
                }
                _ => match self.atom(item_start) {
                    Ok(node) => items.push(node),
                    Err(code) => {
                        free_nodes(items);
                        return Err(code);
                    }
                },
            }
        }
    }

    fn string(&mut self, start: Position) -> Result<Node<'e>, Code> {
        self.bump();
        let raw_start = self.at.ptr;
        let mut escape = false;
        loop {
            let Some(c) = self.bump() else {
                return Err(Code::UnexpectedEOF);
            };
            if escape {
                if !matches!(c, 't' | 'r' | 'n' | '\\' | '"') {
                    return Err(Code::InvalidEscape);
                }
                escape = false;
            } else if c == '"' {
                let raw = &self.text[raw_start..self.at.ptr - 1];
                return Ok(Node::no_discards(NodeKind::Str(raw), Span(start, self.at)));
            } else {
                escape = c == '\\';
            }
        }
    }

    fn character(&mut self, start: Position) -> Result<Node<'e>, Code> {
        let mut len = 0;
        while let Some(c) = self.peek() {
            if len > 1 && (c.is_whitespace() || DELIMITERS.contains(&c)) {
                break;
            }
            self.bump();
            len += c.len_utf8();
        }
        let name = &self.text[start.ptr + 1..start.ptr + len];
        let c = match name {
            "newline" => '\n',
            "space" => ' ',
            "tab" => '\t',
            _ => {
                let mut chars = name.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => c,
                    _ => return Err(Code::InvalidChar),
                }
            }
        };
        Ok(Node::no_discards(NodeKind::Char(c), Span(start, self.at)))
    }

    fn atom(&mut self, start: Position) -> Result<Node<'e>, Code> {
        while self.peek().is_some_and(|c| !is_token_boundary(c)) {
            self.bump();
        }
        let token = &self.text[start.ptr..self.at.ptr];
        let kind = match token {
            "nil" => NodeKind::Nil,
            "true" => NodeKind::Bool(true),
            "false" => NodeKind::Bool(false),
            _ if token.starts_with(':') => match &token[1..] {
                "" => return Err(Code::InvalidKeyword),
                name => NodeKind::Key(name),
            },
            _ if is_numeric(token) => number(token)?,
            _ => NodeKind::Symbol(token),
        };
        Ok(Node::no_discards(kind, Span(start, self.at)))
    }
}

impl<'e> Open<'e> {
    fn push(&mut self, node: Node<'e>) {
        match self {
            Open::Vector(items) | Open::List(items) | Open::Set(items) => items.push(node),
            Open::Map(entries, pending) => match pending.take() {
                Some(key) => entries.push((key, node)),
                None => *pending = Some(node),
            },
        }
    }
}

/// Whether `token` reads as a number: it starts with a digit, or with a
/// sign and a digit, as `clojure-reader` decides.
fn is_numeric(token: &str) -> bool {
    let mut chars = token.chars();
    match (chars.next(), chars.next()) {
        (Some(first), _) if first.is_numeric() => true,
        (Some('-' | '+'), Some(second)) => second.is_numeric(),
        _ => false,
    }
}

/// Reads a decimal integer or float, optionally negative.
fn number(token: &str) -> Result<NodeKind<'_>, Code> {
    let (negative, digits) = match token.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, token),
    };
    if !digits.starts_with(|c: char| c.is_ascii_digit()) {
        return Err(Code::InvalidNumber);
    }
    if digits.bytes().all(|b| b.is_ascii_digit()) {
        let magnitude: u64 = digits.parse().map_err(|_| Code::InvalidNumber)?;
        let n = if negative {
            0i64.checked_sub_unsigned(magnitude)
        } else {
            i64::try_from(magnitude).ok()
        };
        return n.map(NodeKind::Int).ok_or(Code::InvalidNumber);
    }
    let float_chars = digits
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
    if !float_chars || !digits.contains(['.', 'e', 'E']) {
        return Err(Code::InvalidNumber);
    }
    let x: f64 = digits.parse().map_err(|_| Code::InvalidNumber)?;
    Ok(NodeKind::Double(if negative { -x } else { x }.into()))
}
