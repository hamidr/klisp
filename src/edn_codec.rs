use crate::syntax::{check_nesting, SourceLimits};
use crate::value::{Key, Value};
use clojure_reader::parse::{parse, Node, NodeKind, SourceReader};
use std::collections::BTreeMap;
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
    let node = parse(&mut reader).map_err(|e| ValueTextError::Parse(format!("{:?}", e.code)))?;
    if is_eof_blank(&node, text) {
        return Err(ValueTextError::InvalidFormat(
            "empty value text".to_string(),
        ));
    }
    let next = parse(&mut reader).map_err(|e| ValueTextError::Parse(format!("{:?}", e.code)))?;
    if !is_eof_blank(&next, text) {
        return Err(ValueTextError::InvalidFormat(
            "unexpected trailing data".to_string(),
        ));
    }
    decode_value(&node).map_err(ValueTextError::InvalidFormat)
}

pub(crate) fn write_value(out: &mut String, v: &Value) {
    match v {
        Value::Int(n) => out.push_str(&n.to_string()),
        Value::Float(x) => write_float(out, *x),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Text(s) => write_str(out, s),
        Value::Char(c) => write_char(out, *c),
        Value::Unit => out.push_str("unit"),
        Value::Option(None) => out.push_str("nil"),
        Value::Option(Some(inner)) => {
            out.push_str("(some ");
            write_value(out, inner);
            out.push(')');
        }
        Value::Variant(variant) => write_variant(
            out,
            &variant.enum_name,
            &variant.tag,
            variant.payload.as_ref(),
            write_value,
        ),
        Value::List(l) => {
            out.push('[');
            for (i, item) in l.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Map(m) => {
            out.push('{');
            for (i, (k, val)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_key(out, k);
                out.push(' ');
                write_value(out, val);
            }
            out.push('}');
        }
        Value::Record(r) => {
            out.push('{');
            for (i, (k, val)) in r.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_record_key(out, k);
                out.push(' ');
                write_value(out, val);
            }
            out.push('}');
        }
        Value::Tuple(items) => write_tuple(out, items, write_value),
        Value::Set(s) => {
            out.push_str("#{");
            for (i, k) in s.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_key(out, k);
            }
            out.push('}');
        }
        Value::Func(_) => out.push_str("nil"),
        #[cfg(feature = "pipe")]
        Value::Pipe(_) => out.push_str("nil"),
    }
}

pub(crate) fn decode_value(node: &Node) -> Result<Value, String> {
    match &node.kind {
        NodeKind::Int(n) => Ok(Value::Int(*n)),
        NodeKind::Double(x) if x.0.is_finite() => Ok(Value::Float(x.0)),
        NodeKind::Double(_) => Err("float must be finite".to_string()),
        NodeKind::Bool(b) => Ok(Value::Bool(*b)),
        NodeKind::Str(s) => Ok(Value::Text(Arc::from(
            unescape_str(s).map_err(str::to_string)?,
        ))),
        NodeKind::Char(c) => Ok(Value::Char(*c)),
        NodeKind::Symbol("unit") => Ok(Value::Unit),
        NodeKind::Nil => Ok(Value::nil()),
        NodeKind::List(children, _) => decode_list_form(children),
        NodeKind::Vector(items, _) => Ok(Value::list(decode_values(items)?)),
        NodeKind::Map(pairs, _) => decode_map_form(pairs),
        NodeKind::Set(items, _) => {
            let mut set = imbl::OrdSet::new();
            for item in items {
                set.insert(decode_key(item, "invalid set key")?);
            }
            Ok(Value::Set(set))
        }
        _ => Err("unsupported value form".to_string()),
    }
}

fn decode_values(items: &[Node]) -> Result<Vec<Value>, String> {
    items.iter().map(decode_value).collect()
}

fn decode_key(node: &Node, invalid: &str) -> Result<Key, String> {
    decode_value(node)?.key().ok_or_else(|| invalid.to_string())
}

fn decode_list_form(children: &[Node]) -> Result<Value, String> {
    match children {
        [head, inner] if matches!(head.kind, NodeKind::Symbol("some")) => {
            Ok(Value::some(decode_value(inner)?))
        }
        [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("tuple")) => Ok(Value::tuple(
            decode_values(decode_tuple_items(items).map_err(str::to_string)?)?,
        )),
        [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("variant")) => {
            let (enum_name, tag, payload_node) =
                decode_variant_parts(items).map_err(str::to_string)?;
            let payload = payload_node.map(decode_value).transpose()?;
            Ok(Value::variant(enum_name, tag, payload))
        }
        _ => Err(
            "list value must be (some <value>), (tuple <v1> <v2> ...), or (variant <enum> <tag> [payload])"
                .to_string(),
        ),
    }
}

fn decode_map_form(pairs: &[(Node, Node)]) -> Result<Value, String> {
    let Some((first_key, _)) = pairs.first() else {
        return Ok(Value::Map(imbl::OrdMap::new()));
    };
    if decode_record_key(first_key).is_some() {
        let mut rec = BTreeMap::new();
        for (k, v) in pairs {
            let Some(field) = decode_record_key(k) else {
                return Err("mixed record and map keys".to_string());
            };
            if rec
                .insert(Arc::from(field.as_str()), decode_value(v)?)
                .is_some()
            {
                return Err(format!("duplicate record key :{field}"));
            }
        }
        return Ok(Value::Record(Arc::new(rec)));
    }
    let mut map = imbl::OrdMap::new();
    for (k, v) in pairs {
        if decode_record_key(k).is_some() {
            return Err("mixed record and map keys".to_string());
        }
        map.insert(decode_key(k, "invalid map key")?, decode_value(v)?);
    }
    Ok(Value::Map(map))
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
