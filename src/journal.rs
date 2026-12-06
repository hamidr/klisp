use crate::edn_codec::{
    check_text_limits, decode_record_key, decode_tuple_items, decode_variant_parts, find_field,
    is_eof_blank, unescape_str, write_char, write_float, write_key, write_record_key, write_str,
    write_tuple, write_variant,
};
use crate::io::Journal;
use crate::syntax::SourceLimits;
use crate::value::Value;
use clojure_reader::parse::{parse, Node, NodeKind, SourceReader};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

const JOURNAL_VERSION: i64 = 2;

/// Error returned when decoding a stored text [`Journal`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JournalError {
    TooLarge,
    TooDeep,
    Parse(String),
    UnsupportedVersion(i64),
    InvalidFormat(String),
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JournalError::TooLarge => write!(f, "journal exceeds maximum byte length"),
            JournalError::TooDeep => write!(f, "journal exceeds maximum nesting depth"),
            JournalError::Parse(msg) => write!(f, "journal parse error: {msg}"),
            JournalError::UnsupportedVersion(v) => {
                write!(f, "unsupported journal format version {v}")
            }
            JournalError::InvalidFormat(msg) => write!(f, "invalid journal format: {msg}"),
        }
    }
}

impl std::error::Error for JournalError {}

pub(crate) fn to_text(journal: &Journal) -> String {
    let mut out = String::new();
    out.push_str("{:version 2 :entries [");
    for (i, entry) in journal.entries().iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str("{:command ");
        write_str(&mut out, &entry.command);
        out.push_str(" :args [");
        for (j, arg) in entry.args.iter().enumerate() {
            if j > 0 {
                out.push(' ');
            }
            write_value(&mut out, arg);
        }
        if let Some(failed) = &entry.failed {
            out.push_str("] :failed ");
            write_value(&mut out, failed);
        } else if let Some(err) = &entry.error {
            out.push_str("] :failed ");
            write_str(&mut out, err);
        } else {
            out.push_str("] :result ");
            write_value(&mut out, &entry.result);
        }
        out.push('}');
    }
    out.push_str("]}");
    out
}

fn write_value(out: &mut String, v: &Value) {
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
        Value::Func(_) | Value::Io(_) => out.push_str("nil"),
        #[cfg(feature = "pipe")]
        Value::Pipe(_) => out.push_str("nil"),
    }
}

pub(crate) fn from_text(text: &str) -> Result<Journal, JournalError> {
    from_text_with(text, SourceLimits::default())
}

pub(crate) fn from_text_with(text: &str, limits: SourceLimits) -> Result<Journal, JournalError> {
    check_text_limits(text, limits.max_bytes, limits.max_nesting).map_err(|deep| {
        if deep {
            JournalError::TooDeep
        } else {
            JournalError::TooLarge
        }
    })?;
    let mut reader = SourceReader::new(text);
    let node = parse(&mut reader).map_err(|e| JournalError::Parse(format!("{:?}", e.code)))?;
    let next = parse(&mut reader).map_err(|e| JournalError::Parse(format!("{:?}", e.code)))?;
    if !is_eof_blank(&next, text) {
        return Err(JournalError::InvalidFormat(
            "unexpected trailing data".to_string(),
        ));
    }
    decode_root(&node)
}

fn decode_root(node: &Node) -> Result<Journal, JournalError> {
    let NodeKind::Map(pairs, _) = &node.kind else {
        return Err(JournalError::InvalidFormat(
            "root must be a map".to_string(),
        ));
    };
    let Some(ver_node) = find_field(pairs, "version") else {
        return Err(JournalError::InvalidFormat(
            "missing :version field".to_string(),
        ));
    };
    let NodeKind::Int(ver) = ver_node.kind else {
        return Err(JournalError::InvalidFormat(
            ":version must be an int".to_string(),
        ));
    };
    if ver != 1 && ver != JOURNAL_VERSION {
        return Err(JournalError::UnsupportedVersion(ver));
    }
    let Some(entries_node) = find_field(pairs, "entries") else {
        return Err(JournalError::InvalidFormat(
            "missing :entries field".to_string(),
        ));
    };
    let NodeKind::Vector(entry_nodes, _) = &entries_node.kind else {
        return Err(JournalError::InvalidFormat(
            ":entries must be a vector".to_string(),
        ));
    };
    let mut journal = Journal::new();
    for entry_node in entry_nodes {
        match decode_entry(entry_node, ver)? {
            DecodedEntry::Ok(cmd, args, result) => journal.push(cmd, args, result),
            DecodedEntry::Failed(cmd, args, val) => journal.push_failed(cmd, args, val),
        }
    }
    Ok(journal)
}

enum DecodedEntry {
    Ok(String, Vec<Value>, Value),
    Failed(String, Vec<Value>, Value),
}

fn decode_entry(node: &Node, version: i64) -> Result<DecodedEntry, JournalError> {
    let NodeKind::Map(pairs, _) = &node.kind else {
        return Err(JournalError::InvalidFormat(
            "entry must be a map".to_string(),
        ));
    };
    let Some(Node {
        kind: NodeKind::Str(cmd),
        ..
    }) = find_field(pairs, "command")
    else {
        return Err(JournalError::InvalidFormat(
            "entry missing string :command".to_string(),
        ));
    };
    let Some(Node {
        kind: NodeKind::Vector(arg_nodes, _),
        ..
    }) = find_field(pairs, "args")
    else {
        return Err(JournalError::InvalidFormat(
            "entry missing vector :args".to_string(),
        ));
    };
    let mut args = Vec::with_capacity(arg_nodes.len());
    for a in arg_nodes {
        args.push(decode_value(a)?);
    }
    let cmd = unescape_str(cmd).map_err(|e| JournalError::InvalidFormat(e.to_string()))?;
    if version == 1 {
        if let Some(err_node) = find_field(pairs, "error") {
            let NodeKind::Str(err_str) = &err_node.kind else {
                return Err(JournalError::InvalidFormat(
                    "entry :error must be a string".to_string(),
                ));
            };
            let msg =
                unescape_str(err_str).map_err(|e| JournalError::InvalidFormat(e.to_string()))?;
            return Ok(DecodedEntry::Failed(cmd, args, Value::text(&msg)));
        }
    } else if let Some(failed_node) = find_field(pairs, "failed") {
        let val = decode_value(failed_node)?;
        return Ok(DecodedEntry::Failed(cmd, args, val));
    }
    let Some(res_node) = find_field(pairs, "result") else {
        return Err(JournalError::InvalidFormat(
            "entry missing :result".to_string(),
        ));
    };
    let result = decode_value(res_node)?;
    Ok(DecodedEntry::Ok(cmd, args, result))
}

fn decode_value(node: &Node) -> Result<Value, JournalError> {
    match &node.kind {
        NodeKind::Int(n) => Ok(Value::Int(*n)),
        NodeKind::Double(x) => {
            if !x.0.is_finite() {
                return Err(JournalError::InvalidFormat(
                    "float must be finite".to_string(),
                ));
            }
            Ok(Value::Float(x.0))
        }
        NodeKind::Bool(b) => Ok(Value::Bool(*b)),
        NodeKind::Str(s) => {
            Ok(Value::Text(Arc::from(unescape_str(s).map_err(|e| {
                JournalError::InvalidFormat(e.to_string())
            })?)))
        }
        NodeKind::Char(c) => Ok(Value::Char(*c)),
        NodeKind::Symbol("unit") => Ok(Value::Unit),
        NodeKind::Nil => Ok(Value::nil()),
        NodeKind::List(children, _) => match children.as_slice() {
            [head, inner] if matches!(head.kind, NodeKind::Symbol("some")) => {
                Ok(Value::some(decode_value(inner)?))
            }
            [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("tuple")) => {
                let items = decode_tuple_items(items)
                    .map_err(|e| JournalError::InvalidFormat(e.to_string()))?;
                let mut vals = Vec::with_capacity(items.len());
                for item in items {
                    vals.push(decode_value(item)?);
                }
                Ok(Value::tuple(vals))
            }
            [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("variant")) => {
                let (enum_name, tag, payload_node) = decode_variant_parts(items)
                    .map_err(|e| JournalError::InvalidFormat(e.to_string()))?;
                let payload = match payload_node {
                    Some(node) => Some(decode_value(node)?),
                    None => None,
                };
                Ok(Value::variant(enum_name, tag, payload))
            }
            _ => Err(JournalError::InvalidFormat(
                "list value must be (some <value>), (tuple <v1> <v2> ...), or (variant <enum> <tag> [payload])"
                    .to_string(),
            )),
        },
        NodeKind::Vector(items, _) => {
            let mut vals = Vec::with_capacity(items.len());
            for item in items {
                vals.push(decode_value(item)?);
            }
            Ok(Value::list(vals))
        }
        NodeKind::Map(pairs, _) => {
            if pairs.is_empty() {
                return Ok(Value::Map(imbl::OrdMap::new()));
            }
            let first_is_record_key = decode_record_key(&pairs[0].0).is_some();
            if first_is_record_key {
                let mut rec = BTreeMap::new();
                for (k, v) in pairs {
                    let Some(field) = decode_record_key(k) else {
                        return Err(JournalError::InvalidFormat(
                            "mixed record and map keys".to_string(),
                        ));
                    };
                    if rec.insert(Arc::from(field.as_str()), decode_value(v)?).is_some() {
                        return Err(JournalError::InvalidFormat(format!(
                            "duplicate record key :{field}"
                        )));
                    }
                }
                return Ok(Value::Record(Arc::new(rec)));
            }
            let mut map = imbl::OrdMap::new();
            for (k, v) in pairs {
                if decode_record_key(k).is_some() {
                    return Err(JournalError::InvalidFormat(
                        "mixed record and map keys".to_string(),
                    ));
                }
                let key = decode_value(k)?
                    .key()
                    .ok_or_else(|| JournalError::InvalidFormat("invalid map key".to_string()))?;
                map.insert(key, decode_value(v)?);
            }
            Ok(Value::Map(map))
        }
        NodeKind::Set(items, _) => {
            let mut set = imbl::OrdSet::new();
            for item in items {
                let key = decode_value(item)?
                    .key()
                    .ok_or_else(|| JournalError::InvalidFormat("invalid set key".to_string()))?;
                set.insert(key);
            }
            Ok(Value::Set(set))
        }
        _ => Err(JournalError::InvalidFormat(
            "unsupported value in journal".to_string(),
        )),
    }
}

#[cfg(test)]
mod record_journal_tests {
    use super::*;

    #[test]
    fn given_journal_with_record_and_empty_map_when_round_tripped_then_record_and_empty_map_stay_distinct(
    ) {
        let mut fields = BTreeMap::new();
        fields.insert(Arc::from("age"), Value::Int(30));
        fields.insert(Arc::from("name"), Value::text("ada"));
        let rec = Value::record(fields);
        let empty_map = Value::Map(imbl::OrdMap::new());

        let mut journal = Journal::new();
        journal.push("save", vec![rec.clone(), empty_map.clone()], rec.clone());

        let text = to_text(&journal);
        assert!(text.contains("{:age 30 :name \"ada\"}"));
        assert!(text.contains("{}"));

        let decoded = from_text(&text).expect("decode journal");
        assert_eq!(decoded.entries().len(), 1);
        assert_eq!(decoded.entries()[0].args, vec![rec.clone(), empty_map]);
        assert_eq!(decoded.entries()[0].result, rec);
    }

    #[test]
    fn given_journal_with_mixed_record_and_map_keys_or_duplicate_keys_when_decoded_then_rejected() {
        let mixed = r#"{:version 1 :entries [{:command "c" :args [] :result {:a 1 "b" 2}}]}"#;
        assert!(matches!(
            from_text(mixed),
            Err(JournalError::InvalidFormat(_))
        ));

        let dup = r#"{:version 1 :entries [{:command "c" :args [] :result {:a 1 :a 2}}]}"#;
        assert!(matches!(
            from_text(dup),
            Err(JournalError::InvalidFormat(_))
        ));
    }

    #[test]
    fn given_journal_with_unit_values_when_round_tripped_then_bare_unit_preserved() {
        let mut fields = BTreeMap::new();
        fields.insert(Arc::from("done"), Value::Unit);
        let rec = Value::record(fields);
        let nested = Value::tuple(vec![Value::Unit, Value::some(Value::Unit), rec]);

        let mut journal = Journal::new();
        journal.push(
            "log/info",
            vec![Value::text("hello"), Value::Unit, nested.clone()],
            Value::Unit,
        );

        let text = to_text(&journal);
        assert!(text.contains(":result unit"));
        assert!(text.contains("(some unit)"));

        let decoded = from_text(&text).expect("decode unit journal");
        assert_eq!(decoded.entries().len(), 1);
        assert_eq!(
            decoded.entries()[0].args,
            vec![Value::text("hello"), Value::Unit, nested]
        );
        assert_eq!(decoded.entries()[0].result, Value::Unit);
    }

    #[test]
    fn given_journal_with_variant_values_when_round_tripped_then_unit_and_payload_preserved() {
        let pending = Value::variant("Event", "Pending", None);
        let signup = Value::variant(
            "Event",
            "Signup",
            Some(Value::record(BTreeMap::from([(
                Arc::from("email"),
                Value::text("ada@example.test"),
            )]))),
        );
        let nested = Value::variant("Outer", "Wrap", Some(signup.clone()));

        let mut journal = Journal::new();
        journal.push(
            "emit",
            vec![pending.clone(), signup.clone()],
            nested.clone(),
        );

        let text = to_text(&journal);
        assert!(text.contains(r#"(variant "Event" "Pending")"#));
        assert!(text.contains(r#"(variant "Event" "Signup" {:email "ada@example.test"})"#));

        let decoded = from_text(&text).expect("decode variant journal");
        assert_eq!(decoded.entries().len(), 1);
        assert_eq!(decoded.entries()[0].args, vec![pending, signup]);
        assert_eq!(decoded.entries()[0].result, nested);

        let bad_empty =
            r#"{:version 1 :entries [{:command "c" :args [] :result (variant "" "Tag")}]}"#;
        assert!(matches!(
            from_text(bad_empty),
            Err(JournalError::InvalidFormat(_))
        ));
        let bad_arity =
            r#"{:version 1 :entries [{:command "c" :args [] :result (variant "Event")}]}"#;
        assert!(matches!(
            from_text(bad_arity),
            Err(JournalError::InvalidFormat(_))
        ));
    }
}
