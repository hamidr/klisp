use crate::syntax::SourceLimits;
use crate::traverse::{DebugOut, DropDrain, Event, Traversal};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt;
use std::sync::Arc;

/// Error returned when parsing JSON into a [`DynVal`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum JsonError {
    /// The input exceeds [`SourceLimits::max_bytes`].
    TooLarge,
    /// The JSON nesting depth exceeds [`SourceLimits::max_nesting`].
    TooDeep,
    /// The input is not valid RFC 8259 JSON.
    Syntax { offset: usize, message: String },
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JsonError::TooLarge => write!(f, "JSON input exceeds maximum byte length"),
            JsonError::TooDeep => write!(f, "JSON nesting exceeds maximum depth"),
            JsonError::Syntax { offset, message } => {
                write!(f, "JSON syntax error at byte {offset}: {message}")
            }
        }
    }
}

impl std::error::Error for JsonError {}

/// Immutable JSON-model dynamic value tree (`Send + Sync`).
///
/// All tree operations (`Drop`, `Clone`, `PartialEq`, `heap_bytes`, `Display`,
/// `Debug`, JSON parsing, and JSON serialization) run iteratively on a heap
/// stack so arbitrarily deep trees stay stack-safe.
pub enum DynVal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(Arc<str>),
    Array(Vec<DynVal>),
    Object(BTreeMap<String, DynVal>),
}

impl DynVal {
    /// Builds a JSON `null` dynamic value.
    pub fn null() -> Self {
        DynVal::Null
    }

    /// Builds a boolean dynamic value.
    pub fn bool(value: bool) -> Self {
        DynVal::Bool(value)
    }

    /// Builds a 64-bit signed integer dynamic value.
    pub fn int(value: i64) -> Self {
        DynVal::Int(value)
    }

    /// Builds a finite floating-point dynamic value, returning `None` for NaN or infinity.
    pub fn float(value: f64) -> Option<Self> {
        value.is_finite().then_some(DynVal::Float(value))
    }

    /// Builds a UTF-8 text dynamic value.
    pub fn text(value: impl Into<Arc<str>>) -> Self {
        DynVal::Text(value.into())
    }

    /// Builds an array dynamic value.
    pub fn array(items: Vec<DynVal>) -> Self {
        DynVal::Array(items)
    }

    /// Builds an object dynamic value with deterministic sorted keys.
    pub fn object(entries: BTreeMap<String, DynVal>) -> Self {
        DynVal::Object(entries)
    }

    /// Returns the dynamic kind name (`"null"`, `"bool"`, `"int"`, `"float"`,
    /// `"text"`, `"array"`, or `"object"`).
    pub fn kind_name(&self) -> &'static str {
        match self {
            DynVal::Null => "null",
            DynVal::Bool(_) => "bool",
            DynVal::Int(_) => "int",
            DynVal::Float(_) => "float",
            DynVal::Text(_) => "text",
            DynVal::Array(_) => "array",
            DynVal::Object(_) => "object",
        }
    }

    /// Returns the heap bytes owned by this dynamic value and all nested children.
    pub fn heap_bytes(&self) -> usize {
        let mut walk: Traversal<&DynVal, Infallible> = Traversal::new();
        walk.enter(self);
        let mut total = 0usize;
        while let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(v) => v,
                Event::Exit(never) => match never {},
            };
            match cur {
                DynVal::Null | DynVal::Bool(_) | DynVal::Int(_) | DynVal::Float(_) => {}
                DynVal::Text(s) => total = total.saturating_add(s.len()),
                DynVal::Array(items) => {
                    total = total
                        .saturating_add(items.len().saturating_mul(std::mem::size_of::<DynVal>()));
                    walk.enter_all(items.iter());
                }
                DynVal::Object(entries) => {
                    let entry_overhead =
                        std::mem::size_of::<String>().saturating_add(std::mem::size_of::<DynVal>());
                    for (k, v) in entries {
                        total = total.saturating_add(entry_overhead).saturating_add(k.len());
                        walk.enter(v);
                    }
                }
            }
        }
        total
    }

    /// Parses RFC 8259 JSON under [`SourceLimits::default`].
    pub fn from_json(text: &str) -> Result<DynVal, JsonError> {
        Self::from_json_with(text, SourceLimits::default())
    }

    /// Parses RFC 8259 JSON under custom [`SourceLimits`].
    pub fn from_json_with(text: &str, limits: SourceLimits) -> Result<DynVal, JsonError> {
        if text.len() > limits.max_bytes {
            return Err(JsonError::TooLarge);
        }
        let mut parser = JsonParser {
            bytes: text.as_bytes(),
            pos: 0,
            max_nesting: limits.max_nesting,
        };
        parser.parse()
    }

    /// Serializes this dynamic value to canonical compact RFC 8259 JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        let _ = write_json_fmt(self, &mut out);
        out
    }

    #[cold]
    #[inline(never)]
    fn release_orphans(&mut self) {
        if let Some(orphans) = self.take_orphans() {
            orphans.release();
        }
    }

    fn take_orphans(&mut self) -> Option<DynOrphans> {
        match self {
            DynVal::Array(items) if !items.is_empty() => {
                Some(DynOrphans::Array(std::mem::take(items)))
            }
            DynVal::Object(entries) if !entries.is_empty() => {
                Some(DynOrphans::Object(std::mem::take(entries)))
            }
            _ => None,
        }
    }
}

enum DynOrphans {
    Array(Vec<DynVal>),
    Object(BTreeMap<String, DynVal>),
}

thread_local! {
    static DYN_DRAIN: DropDrain<DynOrphans> = const { DropDrain::new() };
}

impl DynOrphans {
    fn release(self) {
        let mut orphans = Some(self);
        let _ = DYN_DRAIN.try_with(|drain| {
            if let Some(orphans) = orphans.take() {
                drain.free(orphans);
            }
        });
        if let Some(orphans) = orphans {
            orphans.free_without_drain();
        }
    }

    fn free_without_drain(self) {
        let mut pending: Traversal<DynOrphans, Infallible> = Traversal::new();
        let mut values = Vec::new();
        pending.enter(self);
        while let Some(event) = pending.next() {
            let orphans = match event {
                Event::Enter(orphans) => orphans,
                Event::Exit(never) => match never {},
            };
            match orphans {
                DynOrphans::Array(items) => values.extend(items),
                DynOrphans::Object(entries) => values.extend(entries.into_values()),
            }
            for mut value in values.drain(..) {
                if let Some(children) = value.take_orphans() {
                    pending.enter(children);
                }
            }
        }
    }
}

impl Drop for DynVal {
    #[inline]
    fn drop(&mut self) {
        if matches!(self, DynVal::Array(v) if !v.is_empty())
            || matches!(self, DynVal::Object(m) if !m.is_empty())
        {
            self.release_orphans();
        }
    }
}

enum CloneExit {
    Array(usize),
    Object(Vec<String>),
}

impl Clone for DynVal {
    fn clone(&self) -> Self {
        match self {
            DynVal::Null => return DynVal::Null,
            DynVal::Bool(b) => return DynVal::Bool(*b),
            DynVal::Int(n) => return DynVal::Int(*n),
            DynVal::Float(x) => return DynVal::Float(*x),
            DynVal::Text(s) => return DynVal::Text(Arc::clone(s)),
            DynVal::Array(v) if v.is_empty() => return DynVal::Array(Vec::new()),
            DynVal::Object(m) if m.is_empty() => return DynVal::Object(BTreeMap::new()),
            _ => {}
        }
        let mut walk: Traversal<&DynVal, CloneExit> = Traversal::new();
        let mut built: Vec<DynVal> = Vec::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(cur) => match cur {
                    DynVal::Null => built.push(DynVal::Null),
                    DynVal::Bool(b) => built.push(DynVal::Bool(*b)),
                    DynVal::Int(n) => built.push(DynVal::Int(*n)),
                    DynVal::Float(x) => built.push(DynVal::Float(*x)),
                    DynVal::Text(s) => built.push(DynVal::Text(Arc::clone(s))),
                    DynVal::Array(items) => {
                        walk.exit(CloneExit::Array(items.len()));
                        walk.enter_all(items.iter());
                    }
                    DynVal::Object(entries) => {
                        let mut keys = Vec::with_capacity(entries.len());
                        let mut vals = Vec::with_capacity(entries.len());
                        for (k, v) in entries {
                            keys.push(k.clone());
                            vals.push(v);
                        }
                        walk.exit(CloneExit::Object(keys));
                        walk.enter_all(vals);
                    }
                },
                Event::Exit(CloneExit::Array(len)) => {
                    let items = built.split_off(built.len().saturating_sub(len));
                    built.push(DynVal::Array(items));
                }
                Event::Exit(CloneExit::Object(keys)) => {
                    let vals = built.split_off(built.len().saturating_sub(keys.len()));
                    let mut map = BTreeMap::new();
                    for (k, v) in keys.into_iter().zip(vals) {
                        map.insert(k, v);
                    }
                    built.push(DynVal::Object(map));
                }
            }
        }
        built.pop().expect("clone root")
    }
}

impl PartialEq for DynVal {
    fn eq(&self, other: &DynVal) -> bool {
        let mut walk: Traversal<(&DynVal, &DynVal), Infallible> = Traversal::new();
        walk.enter((self, other));
        while let Some(event) = walk.next() {
            let (a, b) = match event {
                Event::Enter(pair) => pair,
                Event::Exit(never) => match never {},
            };
            match (a, b) {
                (DynVal::Null, DynVal::Null) => {}
                (DynVal::Bool(x), DynVal::Bool(y)) if x == y => {}
                (DynVal::Int(x), DynVal::Int(y)) if x == y => {}
                (DynVal::Float(x), DynVal::Float(y)) if x == y || (x.is_nan() && y.is_nan()) => {}
                (DynVal::Text(x), DynVal::Text(y)) if x == y => {}
                (DynVal::Array(x), DynVal::Array(y)) if x.len() == y.len() => {
                    walk.enter_all(x.iter().zip(y.iter()));
                }
                (DynVal::Object(x), DynVal::Object(y)) if x.len() == y.len() => {
                    for ((kx, vx), (ky, vy)) in x.iter().zip(y.iter()) {
                        if kx != ky {
                            return false;
                        }
                        walk.enter((vx, vy));
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

impl Eq for DynVal {}

impl fmt::Display for DynVal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("#<dyn ")?;
        write_json_fmt(self, f)?;
        f.write_str(">")
    }
}

enum DebugFrame<'a> {
    Array(std::slice::Iter<'a, DynVal>, bool),
    Object(std::collections::btree_map::Iter<'a, String, DynVal>, bool),
    EntryValue(&'a DynVal),
    CloseTuple,
}

impl fmt::Debug for DynVal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = DebugOut::new(f);
        let mut walk: Traversal<DebugFrame<'_>, Infallible> = Traversal::new();
        debug_open_dyn(self, &mut out, &mut walk)?;
        while let Some(event) = walk.next() {
            let frame = match event {
                Event::Enter(frame) => frame,
                Event::Exit(never) => match never {},
            };
            match frame {
                DebugFrame::Array(mut iter, started) => {
                    let Some(item) = iter.next() else {
                        out.items_end("]", started)?;
                        continue;
                    };
                    out.item_start(started)?;
                    walk.enter(DebugFrame::Array(iter, true));
                    debug_open_dyn(item, &mut out, &mut walk)?;
                }
                DebugFrame::Object(mut iter, started) => {
                    let Some((key, val)) = iter.next() else {
                        out.items_end("}", started)?;
                        continue;
                    };
                    out.item_start(started)?;
                    walk.enter(DebugFrame::Object(iter, true));
                    walk.enter(DebugFrame::EntryValue(val));
                    out.flagged(key)?;
                }
                DebugFrame::EntryValue(val) => {
                    out.text(": ")?;
                    debug_open_dyn(val, &mut out, &mut walk)?;
                }
                DebugFrame::CloseTuple => {
                    out.fields_end(true)?;
                }
            }
        }
        Ok(())
    }
}

fn debug_open_dyn<'a>(
    val: &'a DynVal,
    out: &mut DebugOut<'_, '_>,
    walk: &mut Traversal<DebugFrame<'a>, Infallible>,
) -> fmt::Result {
    match val {
        DynVal::Null => out.text("Null"),
        DynVal::Bool(b) => {
            out.text("Bool")?;
            out.field_start(0, None)?;
            out.flagged(b)?;
            out.fields_end(true)
        }
        DynVal::Int(n) => {
            out.text("Int")?;
            out.field_start(0, None)?;
            out.flagged(n)?;
            out.fields_end(true)
        }
        DynVal::Float(x) => {
            out.text("Float")?;
            out.field_start(0, None)?;
            out.flagged(x)?;
            out.fields_end(true)
        }
        DynVal::Text(s) => {
            out.text("Text")?;
            out.field_start(0, None)?;
            out.flagged(&**s)?;
            out.fields_end(true)
        }
        DynVal::Array(items) => {
            out.text("Array")?;
            out.field_start(0, None)?;
            out.text("[")?;
            walk.enter(DebugFrame::CloseTuple);
            walk.enter(DebugFrame::Array(items.iter(), false));
            Ok(())
        }
        DynVal::Object(entries) => {
            out.text("Object")?;
            out.field_start(0, None)?;
            out.text("{")?;
            walk.enter(DebugFrame::CloseTuple);
            walk.enter(DebugFrame::Object(entries.iter(), false));
            Ok(())
        }
    }
}

enum JsonWriteFrame<'a> {
    Array(std::slice::Iter<'a, DynVal>, bool),
    Object(std::collections::btree_map::Iter<'a, String, DynVal>, bool),
}

fn write_json_fmt(root: &DynVal, out: &mut impl fmt::Write) -> fmt::Result {
    let mut walk: Traversal<JsonWriteFrame<'_>, Infallible> = Traversal::new();
    write_json_open(root, out, &mut walk)?;
    while let Some(event) = walk.next() {
        let frame = match event {
            Event::Enter(frame) => frame,
            Event::Exit(never) => match never {},
        };
        match frame {
            JsonWriteFrame::Array(mut iter, started) => {
                let Some(item) = iter.next() else {
                    out.write_char(']')?;
                    continue;
                };
                if started {
                    out.write_char(',')?;
                }
                walk.enter(JsonWriteFrame::Array(iter, true));
                write_json_open(item, out, &mut walk)?;
            }
            JsonWriteFrame::Object(mut iter, started) => {
                let Some((key, val)) = iter.next() else {
                    out.write_char('}')?;
                    continue;
                };
                if started {
                    out.write_char(',')?;
                }
                write_json_str(out, key)?;
                out.write_char(':')?;
                walk.enter(JsonWriteFrame::Object(iter, true));
                write_json_open(val, out, &mut walk)?;
            }
        }
    }
    Ok(())
}

fn write_json_open<'a>(
    val: &'a DynVal,
    out: &mut impl fmt::Write,
    walk: &mut Traversal<JsonWriteFrame<'a>, Infallible>,
) -> fmt::Result {
    match val {
        DynVal::Null => out.write_str("null"),
        DynVal::Bool(b) => out.write_str(if *b { "true" } else { "false" }),
        DynVal::Int(n) => write!(out, "{n}"),
        DynVal::Float(x) => {
            if !x.is_finite() {
                return out.write_str("null");
            }
            crate::edn_codec::fmt_float(out, *x)
        }
        DynVal::Text(s) => write_json_str(out, s),
        DynVal::Array(items) => {
            out.write_char('[')?;
            walk.enter(JsonWriteFrame::Array(items.iter(), false));
            Ok(())
        }
        DynVal::Object(entries) => {
            out.write_char('{')?;
            walk.enter(JsonWriteFrame::Object(entries.iter(), false));
            Ok(())
        }
    }
}

fn write_json_str(out: &mut impl fmt::Write, s: &str) -> fmt::Result {
    out.write_char('"')?;
    for c in s.chars() {
        match c {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            '\u{0008}' => out.write_str("\\b")?,
            '\u{000C}' => out.write_str("\\f")?,
            '\n' => out.write_str("\\n")?,
            '\r' => out.write_str("\\r")?,
            '\t' => out.write_str("\\t")?,
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32)?,
            c => out.write_char(c)?,
        }
    }
    out.write_char('"')
}

enum ParseFrame {
    Array(Vec<DynVal>),
    Object(BTreeMap<String, DynVal>, Option<String>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    max_nesting: usize,
}

impl<'a> JsonParser<'a> {
    fn syntax(&self, offset: usize, message: impl Into<String>) -> JsonError {
        JsonError::Syntax {
            offset,
            message: message.into(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse(&mut self) -> Result<DynVal, JsonError> {
        let mut frames: Vec<ParseFrame> = Vec::new();
        loop {
            self.skip_ws();
            let start = self.pos;
            let Some(b) = self.peek() else {
                return Err(self.syntax(start, "unexpected end of input"));
            };
            let mut val = match b {
                b'[' => {
                    if frames.len() >= self.max_nesting {
                        return Err(JsonError::TooDeep);
                    }
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        self.pos += 1;
                        DynVal::Array(Vec::new())
                    } else {
                        frames.push(ParseFrame::Array(Vec::new()));
                        continue;
                    }
                }
                b'{' => {
                    if frames.len() >= self.max_nesting {
                        return Err(JsonError::TooDeep);
                    }
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b'}') {
                        self.pos += 1;
                        DynVal::Object(BTreeMap::new())
                    } else {
                        let key = self.parse_string()?;
                        self.skip_ws();
                        if self.peek() != Some(b':') {
                            return Err(self.syntax(self.pos, "expected ':' after object key"));
                        }
                        self.pos += 1;
                        frames.push(ParseFrame::Object(BTreeMap::new(), Some(key)));
                        continue;
                    }
                }
                b'"' => DynVal::Text(Arc::from(self.parse_string()?)),
                b't' => {
                    self.expect_literal(b"true")?;
                    DynVal::Bool(true)
                }
                b'f' => {
                    self.expect_literal(b"false")?;
                    DynVal::Bool(false)
                }
                b'n' => {
                    self.expect_literal(b"null")?;
                    DynVal::Null
                }
                b'-' | b'0'..=b'9' => self.parse_number()?,
                _ => return Err(self.syntax(start, "unexpected token")),
            };

            loop {
                let Some(frame) = frames.last_mut() else {
                    self.skip_ws();
                    if self.pos != self.bytes.len() {
                        return Err(self.syntax(self.pos, "unexpected trailing token"));
                    }
                    return Ok(val);
                };
                match frame {
                    ParseFrame::Array(items) => {
                        items.push(val);
                        self.skip_ws();
                        match self.peek() {
                            Some(b',') => {
                                self.pos += 1;
                                break;
                            }
                            Some(b']') => {
                                self.pos += 1;
                                let Some(ParseFrame::Array(items)) = frames.pop() else {
                                    unreachable!();
                                };
                                val = DynVal::Array(items);
                            }
                            _ => {
                                return Err(self.syntax(self.pos, "expected ',' or ']' in array"));
                            }
                        }
                    }
                    ParseFrame::Object(entries, pending_key) => {
                        let key = pending_key.take().expect("object pending key");
                        entries.insert(key, val);
                        self.skip_ws();
                        match self.peek() {
                            Some(b',') => {
                                self.pos += 1;
                                self.skip_ws();
                                let next_key = self.parse_string()?;
                                self.skip_ws();
                                if self.peek() != Some(b':') {
                                    return Err(
                                        self.syntax(self.pos, "expected ':' after object key")
                                    );
                                }
                                self.pos += 1;
                                *pending_key = Some(next_key);
                                break;
                            }
                            Some(b'}') => {
                                self.pos += 1;
                                let Some(ParseFrame::Object(entries, _)) = frames.pop() else {
                                    unreachable!();
                                };
                                val = DynVal::Object(entries);
                            }
                            _ => {
                                return Err(self.syntax(self.pos, "expected ',' or '}' in object"));
                            }
                        }
                    }
                }
            }
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), JsonError> {
        let start = self.pos;
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(self.syntax(start, "invalid literal"))
        }
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        let start = self.pos;
        if self.peek() != Some(b'"') {
            return Err(self.syntax(start, "expected string"));
        }
        self.pos += 1;
        let mut out = String::new();
        let mut chunk_start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                out.push_str(
                    std::str::from_utf8(&self.bytes[chunk_start..self.pos])
                        .expect("valid UTF-8 slice from &str"),
                );
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                out.push_str(
                    std::str::from_utf8(&self.bytes[chunk_start..self.pos])
                        .expect("valid UTF-8 slice from &str"),
                );
                self.pos += 1;
                let esc_pos = self.pos;
                let Some(esc) = self.peek() else {
                    return Err(self.syntax(esc_pos, "unterminated escape sequence"));
                };
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        let ch = self.decode_unicode_escape(code, esc_pos)?;
                        out.push(ch);
                    }
                    _ => return Err(self.syntax(esc_pos, "invalid escape character")),
                }
                chunk_start = self.pos;
                continue;
            }
            if b < 0x20 {
                return Err(self.syntax(self.pos, "unescaped control character in string"));
            }
            self.pos += 1;
        }
        Err(self.syntax(start, "unterminated string"))
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        let start = self.pos;
        if self.pos + 4 > self.bytes.len() {
            return Err(self.syntax(start, "incomplete \\uXXXX escape"));
        }
        let mut val: u16 = 0;
        for i in 0..4 {
            let b = self.bytes[self.pos + i];
            let digit = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err(self.syntax(self.pos + i, "invalid hex digit in \\uXXXX escape")),
            };
            val = (val << 4) | digit;
        }
        self.pos += 4;
        Ok(val)
    }

    fn decode_unicode_escape(&mut self, first: u16, esc_pos: usize) -> Result<char, JsonError> {
        if (0xD800..=0xDBFF).contains(&first) {
            if self.pos + 2 > self.bytes.len()
                || self.bytes[self.pos] != b'\\'
                || self.bytes[self.pos + 1] != b'u'
            {
                return Err(self.syntax(esc_pos, "unpaired high UTF-16 surrogate"));
            }
            self.pos += 2;
            let second = self.parse_hex4()?;
            if !(0xDC00..=0xDFFF).contains(&second) {
                return Err(self.syntax(esc_pos, "invalid low UTF-16 surrogate"));
            }
            let cp = 0x10000 + (((first as u32) - 0xD800) << 10) + ((second as u32) - 0xDC00);
            char::from_u32(cp).ok_or_else(|| self.syntax(esc_pos, "invalid unicode scalar"))
        } else if (0xDC00..=0xDFFF).contains(&first) {
            Err(self.syntax(esc_pos, "unpaired low UTF-16 surrogate"))
        } else {
            char::from_u32(first as u32)
                .ok_or_else(|| self.syntax(esc_pos, "invalid unicode scalar"))
        }
    }

    fn parse_number(&mut self) -> Result<DynVal, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(self.syntax(start, "leading zeros are not allowed in JSON numbers"));
                }
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(self.syntax(self.pos, "expected digit in number")),
        }

        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.syntax(self.pos, "expected digit after decimal point"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.syntax(self.pos, "expected digit in exponent"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }

        let token = std::str::from_utf8(&self.bytes[start..self.pos])
            .expect("ASCII number token is valid UTF-8");
        if !is_float {
            if let Ok(n) = token.parse::<i64>() {
                return Ok(DynVal::Int(n));
            }
        }
        let x: f64 = token
            .parse()
            .map_err(|_| self.syntax(start, "invalid number"))?;
        if !x.is_finite() {
            return Err(self.syntax(start, "number out of finite f64 range"));
        }
        Ok(DynVal::Float(x))
    }
}
