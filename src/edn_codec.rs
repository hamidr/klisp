use crate::syntax::{check_nesting, SourceLimits};
use crate::traverse::{Event, Traversal};
use crate::value::{Child, Children, Key, Value};
use clojure_reader::parse::{parse, Node, NodeKind, SourceReader};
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
    /// The text nests deeper than [`SourceLimits::max_nesting`].
    TooDeep,
    /// The text is not well-formed EDN.
    Parse(String),
    /// The text is well-formed EDN but not exactly one value form.
    InvalidFormat(String),
}

impl fmt::Display for ValueTextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValueTextError::TooLarge => write!(f, "value text exceeds maximum byte length"),
            ValueTextError::TooDeep => write!(f, "value text exceeds maximum nesting depth"),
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
    check_text_limits(text, limits.max_bytes, limits.max_nesting).map_err(|deep| {
        if deep {
            ValueTextError::TooDeep
        } else {
            ValueTextError::TooLarge
        }
    })?;
    let mut reader = SourceReader::new(text);
    let node =
        OwnedNode(parse(&mut reader).map_err(|e| ValueTextError::Parse(format!("{:?}", e.code)))?);
    if is_eof_blank(&node.0, text) {
        return Err(ValueTextError::InvalidFormat(
            "empty value text".to_string(),
        ));
    }
    let next =
        OwnedNode(parse(&mut reader).map_err(|e| ValueTextError::Parse(format!("{:?}", e.code)))?);
    if !is_eof_blank(&next.0, text) {
        return Err(ValueTextError::InvalidFormat(
            "unexpected trailing data".to_string(),
        ));
    }
    decode_value(&node.0).map_err(ValueTextError::InvalidFormat)
}

/// A parsed tree that [`free_node`] frees when it drops, so a tree of any
/// depth is freed without recursion on every return path.
struct OwnedNode<'e>(Node<'e>);

impl Drop for OwnedNode<'_> {
    fn drop(&mut self) {
        free_node(std::mem::take(&mut self.0));
    }
}

/// Frees a parsed tree on a walk of the traversal engine: each node gives up
/// its children, discards included, before it drops, so the drop glue of
/// `Node` never recurses.
pub(crate) fn free_node(node: Node<'_>) {
    let mut walk: Traversal<Node<'_>, Infallible> = Traversal::new();
    walk.enter(node);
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
                std::mem::take(items)
                    .into_iter()
                    .for_each(|n| walk.enter(n));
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
        discards
            .into_iter()
            .for_each(|discard| walk.enter(discard.0));
    }
}

/// A container an EDN writer is inside, resumed after each child.
struct Written<'a> {
    children: Children<'a>,
    close: char,
    spaced: bool,
}

/// Writes `v` in its EDN text form on a walk of the traversal engine, so a
/// value nested at any depth is written with no stack per level.
pub(crate) fn write_value(out: &mut String, v: &Value) {
    let mut walk: Traversal<Written<'_>, Infallible> = Traversal::new();
    write_level(out, v, &mut walk);
    while let Some(event) = walk.next() {
        let mut written = match event {
            Event::Enter(written) => written,
            Event::Exit(never) => match never {},
        };
        let Some(child) = written.children.next() else {
            out.push(written.close);
            continue;
        };
        if written.spaced {
            out.push(' ');
        }
        match child {
            Child::Item(_) => {}
            Child::Entry(key, _) => {
                write_key(out, key);
                out.push(' ');
            }
            Child::Field(name, _) => {
                write_record_key(out, name);
                out.push(' ');
            }
        }
        walk.enter(Written {
            spaced: true,
            ..written
        });
        write_level(out, child.value(), &mut walk);
    }
}

/// Writes `v` when it has no children, or its opening and schedules its
/// children on `walk`.
fn write_level<'a>(out: &mut String, v: &'a Value, walk: &mut Traversal<Written<'a>, Infallible>) {
    let (close, spaced) = match v {
        Value::Int(n) => return out.push_str(&n.to_string()),
        Value::Float(x) => return write_float(out, *x),
        Value::Bool(b) => return out.push_str(if *b { "true" } else { "false" }),
        Value::Text(s) => return write_str(out, s),
        Value::Char(c) => return write_char(out, *c),
        Value::Unit => return out.push_str("unit"),
        Value::Option(None) | Value::Func(_) => return out.push_str("nil"),
        #[cfg(feature = "pipe")]
        Value::Pipe(_) => return out.push_str("nil"),
        Value::Set(s) => {
            out.push_str("#{");
            for (i, k) in s.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_key(out, k);
            }
            return out.push('}');
        }
        Value::Option(Some(_)) => {
            out.push_str("(some ");
            (')', false)
        }
        Value::Variant(variant) => {
            out.push_str("(variant ");
            write_str(out, &variant.enum_name);
            out.push(' ');
            write_str(out, &variant.tag);
            if variant.payload.is_none() {
                return out.push(')');
            }
            (')', true)
        }
        Value::List(_) => {
            out.push('[');
            (']', false)
        }
        Value::Map(_) | Value::Record(_) => {
            out.push('{');
            ('}', false)
        }
        Value::Tuple(_) => {
            out.push_str("(tuple");
            (')', true)
        }
    };
    if let Some(children) = v.children() {
        walk.enter(Written {
            children,
            close,
            spaced,
        });
    }
}

/// A step of a decode walk: a node to read, or a check placed so that the
/// walk reports the error a left-to-right reading meets first.
enum Read<'a, 'e> {
    Node(&'a Node<'e>),
    NotRecordKey(&'a Node<'e>),
    Key(&'static str),
    Fail(String),
}

/// A container a decode walk builds from the values its children left on
/// the output stack, once they are all read.
enum Build {
    List(usize),
    Tuple(usize),
    Set(usize),
    Map(usize),
    Record(Vec<Arc<str>>),
    Some,
    Variant {
        enum_name: String,
        tag: String,
        payload: bool,
    },
}

/// Reads a value from its parsed EDN form on a walk of the traversal engine:
/// each container schedules its children and an exit that builds it from
/// their values, so a form nested at any depth is read with no stack per
/// level. The error is the first one met reading left to right.
pub(crate) fn decode_value(node: &Node) -> Result<Value, String> {
    let mut walk: Traversal<Read<'_, '_>, Build> = Traversal::new();
    let mut built = Vec::new();
    walk.enter(Read::Node(node));
    while let Some(event) = walk.next() {
        match event {
            Event::Enter(Read::Node(node)) => {
                if let Some(value) = read_level(node, &mut walk)? {
                    built.push(value);
                }
            }
            Event::Enter(Read::NotRecordKey(key)) => {
                if decode_record_key(key).is_some() {
                    return Err("mixed record and map keys".to_string());
                }
            }
            Event::Enter(Read::Key(invalid)) => {
                if built.last().and_then(Value::key).is_none() {
                    return Err(invalid.to_string());
                }
            }
            Event::Enter(Read::Fail(error)) => return Err(error),
            Event::Exit(build) => {
                let value = build.finish(&mut built);
                built.push(value);
            }
        }
    }
    Ok(built.pop().unwrap_or_else(Value::nil))
}

/// Reads `node` when it has no children, or schedules its children and its
/// build on `walk` and returns `None`.
fn read_level<'a, 'e>(
    node: &'a Node<'e>,
    walk: &mut Traversal<Read<'a, 'e>, Build>,
) -> Result<Option<Value>, String> {
    let value = match &node.kind {
        NodeKind::Int(n) => Value::Int(*n),
        NodeKind::Double(x) if x.0.is_finite() => Value::Float(x.0),
        NodeKind::Double(_) => return Err("float must be finite".to_string()),
        NodeKind::Bool(b) => Value::Bool(*b),
        NodeKind::Str(s) => Value::Text(Arc::from(unescape_str(s).map_err(str::to_string)?)),
        NodeKind::Char(c) => Value::Char(*c),
        NodeKind::Symbol("unit") => Value::Unit,
        NodeKind::Nil => Value::nil(),
        NodeKind::List(children, _) => {
            schedule_list_form(children, walk)?;
            return Ok(None);
        }
        NodeKind::Vector(items, _) => {
            walk.exit(Build::List(items.len()));
            walk.enter_all(items.iter().map(Read::Node));
            return Ok(None);
        }
        NodeKind::Map(pairs, _) => return schedule_map_form(pairs, walk),
        NodeKind::Set(items, _) => {
            walk.exit(Build::Set(items.len()));
            walk.enter_all(
                items
                    .iter()
                    .flat_map(|item| [Read::Node(item), Read::Key("invalid set key")]),
            );
            return Ok(None);
        }
        _ => return Err("unsupported value form".to_string()),
    };
    Ok(Some(value))
}

fn schedule_list_form<'a, 'e>(
    children: &'a [Node<'e>],
    walk: &mut Traversal<Read<'a, 'e>, Build>,
) -> Result<(), String> {
    match children {
        [head, inner] if matches!(head.kind, NodeKind::Symbol("some")) => {
            walk.exit(Build::Some);
            walk.enter(Read::Node(inner));
        }
        [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("tuple")) => {
            let items = decode_tuple_items(items).map_err(str::to_string)?;
            walk.exit(Build::Tuple(items.len()));
            walk.enter_all(items.iter().map(Read::Node));
        }
        [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("variant")) => {
            let (enum_name, tag, payload) = decode_variant_parts(items).map_err(str::to_string)?;
            walk.exit(Build::Variant {
                enum_name,
                tag,
                payload: payload.is_some(),
            });
            walk.enter_all(payload.map(Read::Node));
        }
        _ => {
            return Err(
                "list value must be (some <value>), (tuple <v1> <v2> ...), or (variant <enum> <tag> [payload])"
                    .to_string(),
            )
        }
    }
    Ok(())
}

fn schedule_map_form<'a, 'e>(
    pairs: &'a [(Node<'e>, Node<'e>)],
    walk: &mut Traversal<Read<'a, 'e>, Build>,
) -> Result<Option<Value>, String> {
    let Some((first_key, _)) = pairs.first() else {
        return Ok(Some(Value::Map(imbl::OrdMap::new())));
    };
    if decode_record_key(first_key).is_some() {
        schedule_record(pairs, walk);
        return Ok(None);
    }
    walk.exit(Build::Map(pairs.len()));
    walk.enter_all(pairs.iter().flat_map(|(key, value)| {
        [
            Read::NotRecordKey(key),
            Read::Node(key),
            Read::Key("invalid map key"),
            Read::Node(value),
        ]
    }));
    Ok(None)
}

/// Schedules a record's values and its build, or, when a key is not a
/// field name or repeats one, the values a left-to-right reading decodes
/// before it meets that error and then the error.
fn schedule_record<'a, 'e>(
    pairs: &'a [(Node<'e>, Node<'e>)],
    walk: &mut Traversal<Read<'a, 'e>, Build>,
) {
    let values =
        |pairs: &'a [(Node<'e>, Node<'e>)]| pairs.iter().map(|(_, value)| Read::Node(value));
    let mut names = Vec::with_capacity(pairs.len());
    let mut seen = BTreeSet::new();
    for (index, (key, _)) in pairs.iter().enumerate() {
        let Some(field) = decode_record_key(key) else {
            let error = Read::Fail("mixed record and map keys".to_string());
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
            Build::Variant {
                enum_name,
                tag,
                payload,
            } => {
                let payload = if payload { built.pop() } else { None };
                Value::variant(enum_name, tag, payload)
            }
        }
    }
}

pub(crate) fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
}

pub(crate) fn write_float(out: &mut String, x: f64) {
    let s = format!("{x}");
    out.push_str(&s);
    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
        out.push_str(".0");
    }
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
    match key {
        Key::Int(n) => out.push_str(&n.to_string()),
        Key::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Key::Char(c) => write_char(out, *c),
        Key::Text(s) => write_str(out, s),
    }
}

const ESCAPED_RECORD_KEY_TAG: &str = "klisp/key";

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

#[cfg(feature = "io")]
pub(crate) fn write_tuple<T, F>(out: &mut String, items: &[T], mut write_item: F)
where
    F: FnMut(&mut String, &T),
{
    out.push_str("(tuple");
    for item in items {
        out.push(' ');
        write_item(out, item);
    }
    out.push(')');
}

pub(crate) fn decode_tuple_items<'a, 'e>(
    items: &'a [Node<'e>],
) -> Result<&'a [Node<'e>], &'static str> {
    if items.len() < 2 {
        return Err("tuple value requires at least 2 elements");
    }
    Ok(items)
}

#[cfg(feature = "io")]
pub(crate) fn write_variant<F>(
    out: &mut String,
    enum_name: &str,
    tag: &str,
    payload: Option<&crate::value::Value>,
    mut write_val: F,
) where
    F: FnMut(&mut String, &crate::value::Value),
{
    out.push_str("(variant ");
    write_str(out, enum_name);
    out.push(' ');
    write_str(out, tag);
    if let Some(inner) = payload {
        out.push(' ');
        write_val(out, inner);
    }
    out.push(')');
}

pub(crate) fn decode_variant_parts<'a, 'e>(
    items: &'a [Node<'e>],
) -> Result<(String, String, Option<&'a Node<'e>>), &'static str> {
    let (enum_node, tag_node, payload_node) = match items {
        [e, t] => (e, t, None),
        [e, t, p] => (e, t, Some(p)),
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
    Ok((enum_name, tag, payload_node))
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

pub(crate) fn check_text_limits(
    text: &str,
    max_bytes: usize,
    max_nesting: usize,
) -> Result<(), bool> {
    if text.len() > max_bytes {
        return Err(false);
    }
    check_nesting(text, max_nesting).map_err(|_| true)
}

pub(crate) fn is_eof_blank(node: &Node<'_>, source: &str) -> bool {
    matches!(node.kind, NodeKind::Nil) && is_blank(&source[node.span.0.ptr..node.span.1.ptr])
}
