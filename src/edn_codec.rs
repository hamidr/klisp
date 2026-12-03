#[cfg(feature = "io")]
use crate::value::Key;
use clojure_reader::parse::{Node, NodeKind};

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

#[cfg(feature = "io")]
pub(crate) fn write_key(out: &mut String, key: &Key) {
    match key {
        Key::Int(n) => out.push_str(&n.to_string()),
        Key::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Key::Char(c) => write_char(out, *c),
        Key::Text(s) => write_str(out, s),
    }
}

#[cfg(feature = "io")]
pub(crate) fn write_record_key(out: &mut String, key: &str) {
    out.push(':');
    out.push_str(key);
}

#[cfg(feature = "io")]
pub(crate) fn decode_record_key<'e>(node: &Node<'e>) -> Option<&'e str> {
    match node.kind {
        NodeKind::Key(k) => Some(k.strip_prefix(':').unwrap_or(k)),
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

#[cfg(feature = "io")]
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

#[cfg(feature = "io")]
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
    let mut depth = 0usize;
    for b in text.bytes() {
        match b {
            b'(' | b'[' | b'{' => {
                depth += 1;
                if depth > max_nesting {
                    return Err(true);
                }
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn is_eof_blank(node: &Node<'_>, source: &str) -> bool {
    matches!(node.kind, NodeKind::Nil) && is_blank(&source[node.span.0.ptr..node.span.1.ptr])
}
