use crate::stored_text::{read_stored_form, StoredTextError};
use crate::syntax::SourceLimits;
use crate::traverse::{Event, Traversal};
use crate::value::{Child, Children, Key, Value};
use clojure_reader::parse::{Node, NodeKind};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::sync::Arc;

/// Error returned when reading a [`Value`] from its EDN text form.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ValueTextError {
    /// The text is longer than [`SourceLimits::max_bytes`].
    TooLarge,
    /// The text is not in the EDN subset klisp writes.
    Parse(String),
    /// The text is well-formed EDN but not exactly one value form.
    InvalidFormat(String),
}

impl fmt::Display for ValueTextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValueTextError::TooLarge => write!(f, "value text exceeds maximum byte length"),
            ValueTextError::Parse(msg) => write!(f, "value text parse error: {msg}"),
            ValueTextError::InvalidFormat(msg) => write!(f, "invalid value text: {msg}"),
        }
    }
}

impl std::error::Error for ValueTextError {}

pub(crate) fn value_to_text(v: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, v);
    out
}

pub(crate) fn value_from_text(text: &str, limits: SourceLimits) -> Result<Value, ValueTextError> {
    if text.len() > limits.max_bytes {
        return Err(ValueTextError::TooLarge);
    }
    let form = read_stored_form(text).map_err(|e| match e {
        StoredTextError::Parse(code) => ValueTextError::Parse(code),
        StoredTextError::Trailing => {
            ValueTextError::InvalidFormat("unexpected trailing data".to_string())
        }
    })?;
    let Some(root) = form.root() else {
        return Err(ValueTextError::InvalidFormat(
            "empty value text".to_string(),
        ));
    };
    decode_value_with(root, limits).map_err(ValueTextError::InvalidFormat)
}

/// A container a text walk is inside, resumed after each child: the
/// children still to write and the text that closes it.
pub(crate) struct Level<'a> {
    pub(crate) children: Children<'a>,
    pub(crate) close: &'static str,
    pub(crate) spaced: bool,
}

/// How one stored-text format writes values, for [`write_with`].
pub(crate) trait ValueWriter<'a> {
    /// Writes `v` when its text has no children to visit and returns
    /// `None`, or writes its opening and returns the level that the walk
    /// finishes.
    fn open(&mut self, out: &mut String, v: &'a Value) -> Option<Level<'a>>;

    /// Writes the key of a map entry, before its value.
    fn entry_key(&mut self, out: &mut String, key: &Key);

    /// Writes the name of a record field, before its value.
    fn field_name(&mut self, out: &mut String, name: &str);
}

/// Writes `v` in `writer`'s text form on a walk of the traversal engine, so
/// a value nested at any depth is written with no stack per level.
pub(crate) fn write_with<'a>(out: &mut String, v: &'a Value, writer: &mut impl ValueWriter<'a>) {
    let mut walk: Traversal<Level<'a>, Infallible> = Traversal::new();
    walk.enter_all(writer.open(out, v));
    while let Some(event) = walk.next() {
        let mut level = match event {
            Event::Enter(level) => level,
            Event::Exit(never) => match never {},
        };
        let Some(child) = level.children.next() else {
            out.push_str(level.close);
            continue;
        };
        if level.spaced {
            out.push(' ');
        }
        match child {
            Child::Item(_) => {}
            Child::Entry(key, _) => {
                writer.entry_key(out, key);
                out.push(' ');
            }
            Child::Field(name, _) => {
                writer.field_name(out, name);
                out.push(' ');
            }
        }
        walk.enter(Level {
            spaced: true,
            ..level
        });
        walk.enter_all(writer.open(out, child.value()));
    }
}

/// The value text form: functions and pipes are written as `nil`.
pub(crate) struct ValueText;

impl<'a> ValueWriter<'a> for ValueText {
    fn open(&mut self, out: &mut String, v: &'a Value) -> Option<Level<'a>> {
        open_value_text(out, v)
    }

    fn entry_key(&mut self, out: &mut String, key: &Key) {
        write_key(out, key);
    }

    fn field_name(&mut self, out: &mut String, name: &str) {
        write_record_key(out, name);
    }
}

/// Writes `v` in its EDN text form.
pub(crate) fn write_value(out: &mut String, v: &Value) {
    write_with(out, v, &mut ValueText);
}

/// Opens `v` in the value text form, which writes functions and pipes as
/// `nil`.
pub(crate) fn open_value_text<'a>(out: &mut String, v: &'a Value) -> Option<Level<'a>> {
    let (close, spaced) = match v {
        Value::Int(n) => {
            out.push_str(&n.to_string());
            return None;
        }
        Value::Float(x) => {
            write_float(out, *x);
            return None;
        }
        Value::Bool(b) => {
            out.push_str(if *b { "true" } else { "false" });
            return None;
        }
        Value::Text(s) => {
            write_str(out, s);
            return None;
        }
        Value::Char(c) => {
            write_char(out, *c);
            return None;
        }
        Value::Unit => {
            out.push_str("unit");
            return None;
        }
        Value::Option(None) | Value::Func(_) | Value::Lazy(_) => {
            out.push_str("nil");
            return None;
        }
        Value::Pipe(_) => {
            out.push_str("nil");
            return None;
        }
        Value::Bytes(bytes) => {
            out.push_str("#klisp/bytes \"");
            write_base64(out, bytes);
            out.push('"');
            return None;
        }
        Value::Opaque(opaque) => {
            write_opaque(out, opaque);
            return None;
        }
        Value::Dyn(dyn_val) => {
            out.push('#');
            out.push_str(DYN_VALUE_TAG);
            out.push(' ');
            write_str(out, &dyn_val.to_json());
            return None;
        }
        Value::Set(s) => {
            out.push_str("#{");
            for (i, k) in s.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_key(out, k);
            }
            out.push('}');
            return None;
        }
        Value::Option(Some(_)) => {
            out.push_str("(some ");
            (")", false)
        }
        Value::Result(Ok(_)) => {
            out.push_str("(ok ");
            (")", false)
        }
        Value::Result(Err(_)) => {
            out.push_str("(err ");
            (")", false)
        }
        Value::Variant(variant) => {
            out.push_str("(variant ");
            write_str(out, &variant.enum_name);
            out.push(' ');
            write_str(out, &variant.tag);
            if variant.ordinal != 0 {
                out.push_str(" :ord ");
                out.push_str(&variant.ordinal.to_string());
            }
            if variant.payload.is_none() {
                out.push(')');
                return None;
            }
            (")", true)
        }
        Value::List(_) => {
            out.push('[');
            ("]", false)
        }
        Value::Map(map) if map.is_empty() => {
            out.push_str("(hmap)");
            return None;
        }
        Value::Map(_) => {
            out.push_str("(hmap");
            (")", true)
        }
        Value::Record(_) => {
            out.push('{');
            ("}", false)
        }
        Value::Tuple(_) => {
            out.push_str("(tuple");
            (")", true)
        }
    };
    v.children().map(|children| Level {
        children,
        close,
        spaced,
    })
}

/// A step of a decode walk: a node to read, or a check placed so that the
/// walk reports the error a left-to-right reading meets first.
pub(crate) enum Read<'a, 'e> {
    Node(&'a Node<'e>),
    Key(&'static str),
    Fail(String),
}

/// A container a decode walk builds from the values its children left on
/// the output stack, once they are all read.
pub(crate) enum Build {
    List(usize),
    Tuple(usize),
    Set(usize),
    Map(usize),
    Record(Vec<Arc<str>>),
    Some,
    Ok,
    Err,
    Variant {
        enum_name: String,
        tag: String,
        ordinal: u32,
        payload: bool,
    },
    Closure {
        chunk_id: u32,
        captures: usize,
    },
}

pub(crate) type DecodeWalk<'a, 'e> = Traversal<Read<'a, 'e>, Build>;

/// How one stored-text format reads values, for [`decode_with`].
pub(crate) trait ValueReader<'a, 'e> {
    type Error;

    /// The error for a form this format cannot read.
    fn invalid(&self, message: String) -> Self::Error;

    /// Reads `node` when it has no children, or schedules its children and
    /// its build on `walk` and returns `None`.
    fn level(
        &self,
        node: &'a Node<'e>,
        walk: &mut DecodeWalk<'a, 'e>,
    ) -> Result<Option<Value>, Self::Error>;
}

/// Reads a value from its parsed form on a walk of the traversal engine:
/// each container schedules its children and an exit that builds it from
/// their values, so a form nested at any depth is read with no stack per
/// level. The error is the first one met reading left to right.
pub(crate) fn decode_with<'a, 'e, R: ValueReader<'a, 'e>>(
    node: &'a Node<'e>,
    reader: &R,
) -> Result<Value, R::Error> {
    let mut walk: DecodeWalk<'a, 'e> = Traversal::new();
    let mut built = Vec::new();
    walk.enter(Read::Node(node));
    while let Some(event) = walk.next() {
        match event {
            Event::Enter(Read::Node(node)) => {
                if let Some(value) = reader.level(node, &mut walk)? {
                    built.push(value);
                }
            }
            Event::Enter(Read::Key(invalid)) => {
                if built.last().and_then(Value::key).is_none() {
                    return Err(reader.invalid(invalid.to_string()));
                }
            }
            Event::Enter(Read::Fail(error)) => return Err(reader.invalid(error)),
            Event::Exit(build) => {
                let value = build.finish(&mut built);
                built.push(value);
            }
        }
    }
    Ok(built.pop().unwrap_or_else(Value::nil))
}

/// A dialect of the EDN value form: value text, or the runtime values of an
/// IO cache, which add list forms of their own.
pub(crate) trait EdnDialect<'a, 'e>: ValueReader<'a, 'e> {
    /// The error for a list form that is none of the dialect's.
    const UNSUPPORTED_LIST: &'static str;
    /// The error for a form that is no value at all.
    const UNSUPPORTED_VALUE: &'static str;

    /// Reads a list form `(head args...)` this dialect adds, or `None` when
    /// `head` and `args` are not one.
    fn head_form(
        &self,
        head: &str,
        args: &'a [Node<'e>],
        walk: &mut DecodeWalk<'a, 'e>,
    ) -> Option<Result<Option<Value>, Self::Error>>;

    /// Source limits applied when decoding embedded `#klisp/dyn` JSON payloads.
    fn source_limits(&self) -> SourceLimits {
        SourceLimits::default()
    }
}

struct ValueTextReader {
    limits: SourceLimits,
}

impl<'a, 'e> ValueReader<'a, 'e> for ValueTextReader {
    type Error = String;

    fn invalid(&self, message: String) -> String {
        message
    }

    fn level(
        &self,
        node: &'a Node<'e>,
        walk: &mut DecodeWalk<'a, 'e>,
    ) -> Result<Option<Value>, String> {
        read_edn_level(self, node, walk)
    }
}

impl<'a, 'e> EdnDialect<'a, 'e> for ValueTextReader {
    const UNSUPPORTED_LIST: &'static str =
        "list value must be (some <value>), (ok <value>), (err <value>), (tuple <v1> <v2> ...), (hmap [k v ...]), or (variant <enum> <tag> [payload])";
    const UNSUPPORTED_VALUE: &'static str = "unsupported value form";

    fn head_form(
        &self,
        _head: &str,
        _args: &'a [Node<'e>],
        _walk: &mut DecodeWalk<'a, 'e>,
    ) -> Option<Result<Option<Value>, String>> {
        None
    }

    fn source_limits(&self) -> SourceLimits {
        self.limits
    }
}

/// Reads a value from its parsed value text form.
#[cfg(test)]
pub(crate) fn decode_value(node: &Node) -> Result<Value, String> {
    decode_value_with(node, SourceLimits::default())
}

/// Reads a value from its parsed value text form under `limits`.
pub(crate) fn decode_value_with(node: &Node, limits: SourceLimits) -> Result<Value, String> {
    decode_with(node, &ValueTextReader { limits })
}

/// Reads `node` in `dialect`'s EDN value form when it has no children, or
/// schedules its children and its build on `walk` and returns `None`.
pub(crate) fn read_edn_level<'a, 'e, D: EdnDialect<'a, 'e>>(
    dialect: &D,
    node: &'a Node<'e>,
    walk: &mut DecodeWalk<'a, 'e>,
) -> Result<Option<Value>, D::Error> {
    let invalid = |message: &str| dialect.invalid(message.to_string());
    let value = match &node.kind {
        NodeKind::Int(n) => Value::Int(*n),
        NodeKind::Double(x) if x.0.is_finite() => Value::Float(x.0),
        NodeKind::Double(_) => return Err(invalid("float must be finite")),
        NodeKind::Bool(b) => Value::Bool(*b),
        NodeKind::Str(s) => Value::Text(Arc::from(unescape_str(s).map_err(invalid)?)),
        NodeKind::Char(c) => Value::Char(*c),
        NodeKind::Symbol("unit") => Value::Unit,
        NodeKind::Nil => Value::nil(),
        NodeKind::List(children, _) => {
            if let [Node {
                kind: NodeKind::Symbol(head),
                ..
            }, args @ ..] = children.as_slice()
            {
                if let Some(read) = dialect.head_form(head, args, walk) {
                    return read;
                }
            }
            schedule_list_form(children, walk).map_err(|_| invalid(D::UNSUPPORTED_LIST))?;
            return Ok(None);
        }
        NodeKind::Vector(items, _) => {
            walk.exit(Build::List(items.len()));
            walk.enter_all(items.iter().map(Read::Node));
            return Ok(None);
        }
        NodeKind::Map(pairs, _) => return Ok(schedule_map_form(pairs, walk)),
        NodeKind::Set(items, _) => {
            walk.exit(Build::Set(items.len()));
            walk.enter_all(
                items
                    .iter()
                    .flat_map(|item| [Read::Node(item), Read::Key("invalid set key")]),
            );
            return Ok(None);
        }
        NodeKind::Tagged(tag, _, inner) if *tag == OPAQUE_VALUE_TAG => {
            decode_opaque(inner).map_err(invalid)?
        }
        NodeKind::Tagged(tag, _, inner) if *tag == BYTES_VALUE_TAG => {
            decode_bytes(inner).map_err(invalid)?
        }
        NodeKind::Tagged(tag, _, inner) if *tag == DYN_VALUE_TAG => {
            decode_dyn(inner, dialect.source_limits()).map_err(|e| dialect.invalid(e))?
        }
        _ => return Err(invalid(D::UNSUPPORTED_VALUE)),
    };
    Ok(Some(value))
}

/// Schedules `(some v)`, `(tuple ...)` or `(variant ...)`; a malformed tuple
/// or variant schedules its error, and any other list is `Err`.
fn schedule_list_form<'a, 'e>(
    children: &'a [Node<'e>],
    walk: &mut DecodeWalk<'a, 'e>,
) -> Result<(), ()> {
    match children {
        [head, inner] if matches!(head.kind, NodeKind::Symbol("some")) => {
            walk.exit(Build::Some);
            walk.enter(Read::Node(inner));
        }
        [head, inner] if matches!(head.kind, NodeKind::Symbol("ok")) => {
            walk.exit(Build::Ok);
            walk.enter(Read::Node(inner));
        }
        [head, inner] if matches!(head.kind, NodeKind::Symbol("err")) => {
            walk.exit(Build::Err);
            walk.enter(Read::Node(inner));
        }
        [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("tuple")) => {
            match decode_tuple_items(items) {
                Ok(items) => {
                    walk.exit(Build::Tuple(items.len()));
                    walk.enter_all(items.iter().map(Read::Node));
                }
                Err(error) => walk.enter(Read::Fail(error.to_string())),
            }
        }
        [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("hmap")) => {
            if !items.len().is_multiple_of(2) {
                walk.enter(Read::Fail(
                    "hmap requires an even number of arguments".to_string(),
                ));
            } else {
                walk.exit(Build::Map(items.len() / 2));
                walk.enter_all(items.as_chunks::<2>().0.iter().flat_map(|[k, v]| {
                    [Read::Node(k), Read::Key("invalid map key"), Read::Node(v)]
                }));
            }
        }
        [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("variant")) => {
            match decode_variant_parts(items) {
                Ok((enum_name, tag, ordinal, payload)) => {
                    walk.exit(Build::Variant {
                        enum_name,
                        tag,
                        ordinal,
                        payload: payload.is_some(),
                    });
                    walk.enter_all(payload.map(Read::Node));
                }
                Err(error) => walk.enter(Read::Fail(error.to_string())),
            }
        }
        _ => return Err(()),
    }
    Ok(())
}

fn schedule_map_form<'a, 'e>(
    pairs: &'a [(Node<'e>, Node<'e>)],
    walk: &mut DecodeWalk<'a, 'e>,
) -> Option<Value> {
    if pairs.is_empty() {
        return Some(Value::Record(Arc::new(BTreeMap::new())));
    }
    schedule_record(pairs, walk);
    None
}

/// Schedules a record's values and its build, or, when a key is not a
/// field name or repeats one, the values a left-to-right reading decodes
/// before it meets that error and then the error.
fn schedule_record<'a, 'e>(pairs: &'a [(Node<'e>, Node<'e>)], walk: &mut DecodeWalk<'a, 'e>) {
    let values =
        |pairs: &'a [(Node<'e>, Node<'e>)]| pairs.iter().map(|(_, value)| Read::Node(value));
    let mut names = Vec::with_capacity(pairs.len());
    let mut seen = BTreeSet::new();
    for (index, (key, _)) in pairs.iter().enumerate() {
        let Some(field) = decode_record_key(key) else {
            let error = Read::Fail("record keys must be keywords".to_string());
            walk.enter_all(values(&pairs[..index]).chain([error]));
            return;
        };
        let name: Arc<str> = Arc::from(field.as_str());
        if !seen.insert(Arc::clone(&name)) {
            let error = Read::Fail(format!("duplicate record key :{field}"));
            walk.enter_all(values(&pairs[..=index]).chain([error]));
            return;
        }
        names.push(name);
    }
    walk.exit(Build::Record(names));
    walk.enter_all(values(pairs));
}

impl Build {
    /// Builds this container from the values of its children, the last
    /// ones on `built`.
    fn finish(self, built: &mut Vec<Value>) -> Value {
        fn take(built: &mut Vec<Value>, count: usize) -> Vec<Value> {
            built.split_off(built.len().saturating_sub(count))
        }
        match self {
            Build::List(len) => Value::list(take(built, len)),
            Build::Tuple(len) => Value::tuple(take(built, len)),
            Build::Set(len) => Value::Set(take(built, len).iter().filter_map(Value::key).collect()),
            Build::Map(len) => {
                let mut map = imbl::OrdMap::new();
                let mut entries = take(built, len.saturating_mul(2)).into_iter();
                while let (Some(key), Some(value)) = (entries.next(), entries.next()) {
                    if let Some(key) = key.key() {
                        map.insert(key, value);
                    }
                }
                Value::Map(map)
            }
            Build::Record(names) => {
                let values = take(built, names.len());
                let mut record = BTreeMap::new();
                for (name, value) in names.into_iter().zip(values) {
                    record.insert(name, value);
                }
                Value::Record(Arc::new(record))
            }
            Build::Some => Value::Option(built.pop().map(Arc::new)),
            Build::Ok => Value::ok(built.pop().unwrap_or_else(Value::nil)),
            Build::Err => Value::err(built.pop().unwrap_or_else(Value::nil)),
            Build::Variant {
                enum_name,
                tag,
                ordinal,
                payload,
            } => {
                let payload = if payload { built.pop() } else { None };
                Value::variant_with_ordinal(enum_name, tag, ordinal, payload)
            }
            Build::Closure { chunk_id, captures } => {
                Value::Func(crate::value::Func(crate::value::Callable::Closure {
                    chunk_id,
                    captures: crate::value::Captures::new(take(built, captures)),
                }))
            }
        }
    }
}

pub(crate) fn fmt_str(out: &mut impl fmt::Write, s: &str) -> fmt::Result {
    out.write_char('"')?;
    for c in s.chars() {
        match c {
            '\\' => out.write_str("\\\\")?,
            '"' => out.write_str("\\\"")?,
            '\n' => out.write_str("\\n")?,
            '\r' => out.write_str("\\r")?,
            '\t' => out.write_str("\\t")?,
            c => out.write_char(c)?,
        }
    }
    out.write_char('"')
}

pub(crate) fn write_str(out: &mut String, s: &str) {
    let _ = fmt_str(out, s);
}

pub(crate) fn fmt_float(out: &mut impl fmt::Write, x: f64) -> fmt::Result {
    let s = format!("{x}");
    out.write_str(&s)?;
    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
        out.write_str(".0")?;
    }
    Ok(())
}

pub(crate) fn write_float(out: &mut String, x: f64) {
    let _ = fmt_float(out, x);
}

pub(crate) fn write_char(out: &mut String, c: char) {
    match c {
        ' ' => out.push_str("\\space"),
        '\n' => out.push_str("\\newline"),
        '\t' => out.push_str("\\tab"),
        c => {
            out.push('\\');
            out.push(c);
        }
    }
}

pub(crate) fn write_key(out: &mut String, key: &Key) {
    let mut cur = key;
    let mut closes = 0usize;
    loop {
        match cur {
            Key::Int(n) => {
                out.push_str(&n.to_string());
                break;
            }
            Key::Bool(b) => {
                out.push_str(if *b { "true" } else { "false" });
                break;
            }
            Key::Char(c) => {
                write_char(out, *c);
                break;
            }
            Key::Text(s) => {
                write_str(out, s);
                break;
            }
            Key::Bytes(bytes) => {
                out.push_str("#klisp/bytes \"");
                write_base64(out, bytes);
                out.push('"');
                break;
            }
            Key::Opaque(opaque) => {
                write_opaque(out, opaque);
                break;
            }
            Key::Variant(variant) => {
                out.push_str("(variant ");
                write_str(out, &variant.enum_name);
                out.push(' ');
                write_str(out, &variant.tag);
                if variant.ordinal != 0 {
                    out.push_str(" :ord ");
                    out.push_str(&variant.ordinal.to_string());
                }
                match &variant.payload {
                    None => {
                        out.push(')');
                        break;
                    }
                    Some(next) => {
                        out.push(' ');
                        closes += 1;
                        cur = next;
                    }
                }
            }
        }
    }
    for _ in 0..closes {
        out.push(')');
    }
}

pub(crate) const ESCAPED_RECORD_KEY_TAG: &str = "klisp/key";
pub(crate) const OPAQUE_VALUE_TAG: &str = "klisp/opaque";

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn write_base64(out: &mut String, bytes: &[u8]) {
    let (chunks, remainder) = bytes.as_chunks::<3>();
    for chunk in chunks {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        out.push(BASE64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(BASE64_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        out.push(BASE64_ALPHABET[(n & 0x3f) as usize] as char);
    }
    match remainder {
        [] => {}
        [b0] => {
            let n = u32::from(*b0) << 16;
            out.push(BASE64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(BASE64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        [b0, b1] => {
            let n = (u32::from(*b0) << 16) | (u32::from(*b1) << 8);
            out.push(BASE64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(BASE64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
            out.push(BASE64_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => unreachable!(),
    }
}

#[cfg(test)]
pub(crate) fn encode_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3).saturating_mul(4));
    write_base64(&mut out, bytes);
    out
}

fn base64_sextet(b: u8) -> Result<u8, &'static str> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err("invalid base64 character"),
    }
}

pub(crate) fn decode_base64(input: &str) -> Result<Vec<u8>, &'static str> {
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("invalid base64 length");
    }
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let (chunks, _) = bytes.as_chunks::<4>();
    let total_chunks = chunks.len();
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = idx + 1 == total_chunks;
        let pad_count = match chunk {
            [_, _, b'=', b'='] if is_last => 2,
            [_, _, _, b'='] if is_last => 1,
            [a, b, c, d] if *a != b'=' && *b != b'=' && *c != b'=' && *d != b'=' => 0,
            _ => return Err("invalid base64 padding"),
        };
        let s0 = base64_sextet(chunk[0])?;
        let s1 = base64_sextet(chunk[1])?;
        match pad_count {
            0 => {
                let s2 = base64_sextet(chunk[2])?;
                let s3 = base64_sextet(chunk[3])?;
                out.push((s0 << 2) | (s1 >> 4));
                out.push((s1 << 4) | (s2 >> 2));
                out.push((s2 << 6) | s3);
            }
            1 => {
                let s2 = base64_sextet(chunk[2])?;
                if (s2 & 0x03) != 0 {
                    return Err("non-canonical base64 padding bits");
                }
                out.push((s0 << 2) | (s1 >> 4));
                out.push((s1 << 4) | (s2 >> 2));
            }
            2 => {
                if (s1 & 0x0f) != 0 {
                    return Err("non-canonical base64 padding bits");
                }
                out.push((s0 << 2) | (s1 >> 4));
            }
            _ => unreachable!(),
        }
    }
    Ok(out)
}

pub(crate) fn write_opaque(out: &mut String, opaque: &crate::value::OpaqueVal) {
    out.push('#');
    out.push_str(OPAQUE_VALUE_TAG);
    out.push_str(" [");
    write_str(out, opaque.tag());
    out.push_str(" \"");
    write_base64(out, opaque.bytes());
    out.push_str("\"]");
}

pub(crate) fn decode_opaque(inner: &Node<'_>) -> Result<Value, &'static str> {
    let NodeKind::Vector(items, _) = &inner.kind else {
        return Err("opaque value must be #klisp/opaque [\"Name\" \"<base64>\"]");
    };
    let [Node {
        kind: NodeKind::Str(raw_name),
        ..
    }, Node {
        kind: NodeKind::Str(raw_b64),
        ..
    }] = items.as_slice()
    else {
        return Err("opaque value must be #klisp/opaque [\"Name\" \"<base64>\"]");
    };
    let name = unescape_str(raw_name)?;
    if name.is_empty() {
        return Err("opaque value tag must be non-empty");
    }
    let b64 = unescape_str(raw_b64)?;
    let bytes = decode_base64(&b64)?;
    Ok(Value::opaque_bytes(name, bytes))
}

pub(crate) const BYTES_VALUE_TAG: &str = "klisp/bytes";
pub(crate) const DYN_VALUE_TAG: &str = "klisp/dyn";

pub(crate) fn decode_bytes(inner: &Node<'_>) -> Result<Value, &'static str> {
    let NodeKind::Str(raw_b64) = &inner.kind else {
        return Err("bytes value must be #klisp/bytes \"<base64>\"");
    };
    let b64 = unescape_str(raw_b64)?;
    let bytes = decode_base64(&b64)?;
    Ok(Value::bytes(bytes))
}

pub(crate) fn decode_dyn(inner: &Node<'_>, limits: SourceLimits) -> Result<Value, String> {
    let NodeKind::Str(raw_json) = &inner.kind else {
        return Err("dyn value must be #klisp/dyn \"<json>\"".to_string());
    };
    let json = unescape_str(raw_json).map_err(|e| e.to_string())?;
    let dyn_val =
        crate::dyn_val::DynVal::from_json_with(&json, limits).map_err(|e| e.to_string())?;
    Ok(Value::dyn_val(dyn_val))
}

fn is_bare_record_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first == ':' || first == '/' || first.is_ascii_digit() {
        return false;
    }
    key.chars().all(|c| {
        !c.is_whitespace()
            && !matches!(
                c,
                '(' | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '"'
                    | ';'
                    | ','
                    | '\\'
                    | '#'
                    | '^'
                    | '\''
                    | '`'
                    | '~'
                    | '@'
            )
    })
}

pub(crate) fn write_record_key(out: &mut String, key: &str) {
    if is_bare_record_key(key) {
        out.push(':');
        out.push_str(key);
    } else {
        out.push('#');
        out.push_str(ESCAPED_RECORD_KEY_TAG);
        out.push(' ');
        write_str(out, key);
    }
}

pub(crate) fn decode_record_key(node: &Node<'_>) -> Option<String> {
    match &node.kind {
        NodeKind::Key(k) => Some(k.strip_prefix(':').unwrap_or(k).to_string()),
        NodeKind::Tagged(tag, _, inner) if *tag == ESCAPED_RECORD_KEY_TAG => match &inner.kind {
            NodeKind::Str(raw) => unescape_str(raw).ok(),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn decode_tuple_items<'a, 'e>(
    items: &'a [Node<'e>],
) -> Result<&'a [Node<'e>], &'static str> {
    if items.len() < 2 {
        return Err("tuple value requires at least 2 elements");
    }
    Ok(items)
}

fn decode_variant_ordinal(node: &Node<'_>) -> Result<u32, &'static str> {
    match &node.kind {
        NodeKind::Int(n) => u32::try_from(*n).map_err(|_| "variant ordinal out of range"),
        _ => Err("variant ordinal must be a non-negative integer"),
    }
}

pub(crate) fn decode_variant_parts<'a, 'e>(
    items: &'a [Node<'e>],
) -> Result<(String, String, u32, Option<&'a Node<'e>>), &'static str> {
    let (enum_node, tag_node, rest) = match items {
        [e, t, rest @ ..] => (e, t, rest),
        _ => return Err("variant value requires (variant \"Enum\" \"Tag\" [payload])"),
    };
    let NodeKind::Str(raw_enum) = &enum_node.kind else {
        return Err("variant enum name must be a string");
    };
    let NodeKind::Str(raw_tag) = &tag_node.kind else {
        return Err("variant tag must be a string");
    };
    let enum_name = unescape_str(raw_enum)?;
    let tag = unescape_str(raw_tag)?;
    if enum_name.is_empty() || tag.is_empty() {
        return Err("variant enum name and tag must be non-empty");
    }
    let (ordinal, payload_node) = match rest {
        [] => (0, None),
        [p] => (0, Some(p)),
        [ord_key, ord_val] if key_matches(ord_key, "ord") => {
            (decode_variant_ordinal(ord_val)?, None)
        }
        [ord_key, ord_val, p] if key_matches(ord_key, "ord") => {
            (decode_variant_ordinal(ord_val)?, Some(p))
        }
        _ => return Err("variant value requires (variant \"Enum\" \"Tag\" [payload])"),
    };
    Ok((enum_name, tag, ordinal, payload_node))
}

pub(crate) fn is_blank(text: &str) -> bool {
    text.lines().all(|l| {
        l.split(';')
            .next()
            .unwrap_or("")
            .trim_matches(|c: char| c.is_whitespace() || c == ',')
            .is_empty()
    })
}

pub(crate) fn key_matches(node: &Node, expected: &str) -> bool {
    matches!(node.kind, clojure_reader::parse::NodeKind::Key(k) if k == expected || k.strip_prefix(':') == Some(expected))
}

pub(crate) fn find_field<'a, 'e>(
    pairs: &'a [(Node<'e>, Node<'e>)],
    name: &str,
) -> Option<&'a Node<'e>> {
    pairs
        .iter()
        .find(|(k, _)| key_matches(k, name))
        .map(|(_, v)| v)
}

pub(crate) fn unescape_str(s: &str) -> Result<String, &'static str> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            _ => return Err("invalid string escape"),
        }
    }
    Ok(out)
}
