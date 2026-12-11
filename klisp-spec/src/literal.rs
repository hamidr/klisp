use std::collections::BTreeMap;
use std::sync::Arc;

use klisp::{Key, SourceLimits, Syntax, SyntaxKind, Value, parse_form};

pub(crate) fn expected_value(text: &str) -> Result<Value, String> {
    let wrapped = parse_form(&format!("[{text}]"), SourceLimits::default())
        .map_err(|diagnostic| format!("`{text}` does not parse: {diagnostic:?}"))?;
    match &wrapped.kind {
        SyntaxKind::Vector(forms) if forms.len() == 1 => literal_value(&forms[0]),
        _ => Err(format!("`{text}` is not exactly one form")),
    }
}

pub(crate) fn text_literal(text: &str) -> Result<String, String> {
    match expected_value(text)? {
        Value::Text(ref s) => Ok(s.to_string()),
        _ => Err(format!("`{text}` is not a text literal")),
    }
}

pub(crate) fn symbol_name(text: &str) -> Result<&str, String> {
    match parse_form(text, SourceLimits::default()).map(Syntax::into_kind) {
        Ok(SyntaxKind::Symbol(_)) => Ok(text),
        _ => Err(format!("`{text}` is not a function name")),
    }
}

pub(crate) fn literal_value(form: &Syntax) -> Result<Value, String> {
    match &form.kind {
        SyntaxKind::Int(n) => Ok(Value::Int(*n)),
        SyntaxKind::Float(x) => Ok(Value::Float(*x)),
        SyntaxKind::Bool(b) => Ok(Value::Bool(*b)),
        SyntaxKind::Char(c) => Ok(Value::Char(*c)),
        SyntaxKind::Str(s) => Ok(Value::Text(Arc::clone(s))),
        SyntaxKind::Unit => Ok(Value::Unit),
        SyntaxKind::Nil => Ok(Value::nil()),
        SyntaxKind::Vector(items) => Ok(Value::list(literal_values(items)?)),
        SyntaxKind::Quote(_) => {
            Err("quoted lists `'(...)` were removed; use `[...]` for lists".to_string())
        }
        SyntaxKind::Set(members) => Ok(Value::set(
            members
                .iter()
                .map(literal_key)
                .collect::<Result<Vec<_>, _>>()?,
        )),
        SyntaxKind::Map(entries) => record_value(entries),
        SyntaxKind::Symbol(name) => {
            if let Some((enum_name, tag)) = split_variant_name(name) {
                Ok(Value::variant(enum_name, tag, None))
            } else {
                Err(format!("`{name}` is a symbol, not a literal"))
            }
        }
        SyntaxKind::Key(raw) => Err(format!(
            "`{raw}` is a field accessor, not a literal; keywords are literal only as record keys"
        )),
        SyntaxKind::List(items) => match items.as_slice() {
            [
                Syntax {
                    kind: SyntaxKind::Symbol(head),
                    ..
                },
                inner,
            ] if head.as_ref() == "some" => Ok(Value::some(literal_value(inner)?)),
            [
                Syntax {
                    kind: SyntaxKind::Symbol(head),
                    ..
                },
                ..,
            ] if head.as_ref() == "some" => Err("`some` takes one literal argument".to_string()),
            [
                Syntax {
                    kind: SyntaxKind::Symbol(head),
                    ..
                },
                rest @ ..,
            ] if head.as_ref() == "hmap" => hmap_value(rest),
            [
                Syntax {
                    kind: SyntaxKind::Symbol(head),
                    ..
                },
                rest @ ..,
            ] if head.as_ref() == "tuple" => {
                if rest.len() < 2 {
                    Err("a tuple literal needs at least 2 elements".to_string())
                } else {
                    Ok(Value::tuple(literal_values(rest)?))
                }
            }
            [
                Syntax {
                    kind: SyntaxKind::Symbol(head),
                    ..
                },
                payload,
            ] if split_variant_name(head).is_some() => {
                let (enum_name, tag) = split_variant_name(head).unwrap();
                Ok(Value::variant(
                    enum_name,
                    tag,
                    Some(literal_value(payload)?),
                ))
            }
            [
                Syntax {
                    kind: SyntaxKind::Symbol(head),
                    ..
                },
                ..,
            ] if split_variant_name(head).is_some() => {
                Err(format!("`{head}` takes one literal payload argument"))
            }
            _ => Err("a call is not a literal".to_string()),
        },
        SyntaxKind::Unsupported => Err("this form is not a klisp literal".to_string()),
    }
}

fn split_variant_name(name: &str) -> Option<(&str, &str)> {
    let (enum_name, tag) = name.split_once('/')?;
    if enum_name.is_empty() || tag.is_empty() || tag.contains('/') {
        return None;
    }
    if !enum_name.starts_with(|c: char| c.is_ascii_uppercase())
        || !tag.starts_with(|c: char| c.is_ascii_uppercase())
    {
        return None;
    }
    Some((enum_name, tag))
}

fn literal_values(items: &[Syntax]) -> Result<Vec<Value>, String> {
    items.iter().map(literal_value).collect()
}

fn literal_key(form: &Syntax) -> Result<Key, String> {
    match &form.kind {
        SyntaxKind::Int(n) => Ok(Key::Int(*n)),
        SyntaxKind::Bool(b) => Ok(Key::Bool(*b)),
        SyntaxKind::Char(c) => Ok(Key::Char(*c)),
        SyntaxKind::Str(s) => Ok(Key::Text(Arc::clone(s))),
        _ => Err("a set member or map key must be an int, bool, char or text literal".to_string()),
    }
}

fn record_value(entries: &[(Syntax, Syntax)]) -> Result<Value, String> {
    let mut record = BTreeMap::new();
    for (key, value) in entries {
        let SyntaxKind::Key(raw) = &key.kind else {
            return Err(
                "record literal keys must be `:keyword` labels; use `(hmap k v ...)` for maps"
                    .to_string(),
            );
        };
        let name = raw.strip_prefix(':').unwrap_or(raw);
        let v = literal_value(value)?;
        if record.insert(Arc::from(name), v).is_some() {
            return Err(format!("duplicate record field `:{name}`"));
        }
    }
    Ok(Value::record(record))
}

fn hmap_value(items: &[Syntax]) -> Result<Value, String> {
    if !items.len().is_multiple_of(2) {
        return Err("`hmap` takes an even number of key and value arguments".to_string());
    }
    let mut pairs = BTreeMap::new();
    for [k_node, v_node] in items.as_chunks::<2>().0 {
        let k = literal_key(k_node)?;
        let v = literal_value(v_node)?;
        if pairs.insert(k.clone(), v).is_some() {
            return Err(format!("duplicate map key `{k}`"));
        }
    }
    Ok(Value::map(pairs))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use klisp::{Key, Value};

    use super::{expected_value, symbol_name, text_literal};

    #[test]
    fn given_a_text_literal_with_escapes_when_read_as_text_then_the_escapes_are_decoded() {
        assert_eq!(
            text_literal(r#""say \"hi\"\n\\ \t""#),
            Ok("say \"hi\"\n\\ \t".to_string())
        );
        assert!(text_literal("1").is_err());
        assert!(text_literal("s").is_err());
    }

    #[test]
    fn given_a_symbol_or_another_form_when_read_as_a_function_name_then_only_the_symbol_is_accepted()
     {
        assert_eq!(symbol_name("sum-of-squares"), Ok("sum-of-squares"));
        assert!(symbol_name("(inc 1)").is_err());
        assert!(symbol_name("\"inc\"").is_err());
    }

    #[test]
    fn given_atom_literals_when_decoded_then_values_are_built_in_rust() {
        assert_eq!(expected_value("42"), Ok(Value::Int(42)));
        assert_eq!(expected_value("-7"), Ok(Value::Int(-7)));
        assert_eq!(expected_value("1.5"), Ok(Value::Float(1.5)));
        assert_eq!(expected_value("true"), Ok(Value::Bool(true)));
        assert_eq!(expected_value("\\a"), Ok(Value::Char('a')));
        assert_eq!(expected_value("\"hi\""), Ok(Value::text("hi")));
        assert_eq!(expected_value("unit"), Ok(Value::Unit));
        assert_eq!(expected_value("nil"), Ok(Value::nil()));
    }

    #[test]
    fn given_compound_literals_when_decoded_then_values_are_built_in_rust() {
        assert_eq!(
            expected_value("(tuple 1 \"a\")"),
            Ok(Value::tuple(vec![Value::Int(1), Value::text("a")]))
        );
        assert_eq!(expected_value("[]"), Ok(Value::list(vec![])));
        assert_eq!(expected_value("[1]"), Ok(Value::list(vec![Value::Int(1)])));
        assert_eq!(
            expected_value("[1 (tuple 2 3)]"),
            Ok(Value::list(vec![
                Value::Int(1),
                Value::tuple(vec![Value::Int(2), Value::Int(3)]),
            ]))
        );
        assert_eq!(
            expected_value("{:a 1 :b (tuple true \\c)}"),
            Ok(Value::record(BTreeMap::from([
                (Arc::from("a"), Value::Int(1)),
                (
                    Arc::from("b"),
                    Value::tuple(vec![Value::Bool(true), Value::Char('c')]),
                ),
            ])))
        );
        assert_eq!(
            expected_value("(hmap 1 \"one\" 2 \"two\")"),
            Ok(Value::map([
                (Key::Int(1), Value::text("one")),
                (Key::Int(2), Value::text("two")),
            ]))
        );
        assert_eq!(expected_value("(hmap)"), Ok(Value::map([])));
        assert_eq!(expected_value("{}"), Ok(Value::record(BTreeMap::new())));
        assert_eq!(
            expected_value("#{\"x\" \"y\"}"),
            Ok(Value::set([
                Key::Text(Arc::from("x")),
                Key::Text(Arc::from("y"))
            ]))
        );
    }

    #[test]
    fn given_symbols_or_calls_when_decoded_then_they_are_rejected() {
        for text in [
            "y",
            "(+ 1 2)",
            "[1 y]",
            "'(1 (f))",
            "{:a y}",
            "#{y}",
            ":k",
            "'x",
            "'(1 2)",
            "(tuple)",
            "(tuple 1)",
            "{:a 1 2 3}",
            "{\"a\" 1}",
            "(hmap 1)",
            "1 2",
            "1] [2",
        ] {
            assert!(expected_value(text).is_err(), "`{text}` was accepted");
        }
    }

    #[test]
    fn given_defdata_variant_literals_when_decoded_then_variant_values_are_built_in_rust() {
        assert_eq!(
            expected_value("Color/Red").unwrap(),
            Value::variant("Color", "Red", None)
        );
        assert_eq!(
            expected_value("(Shape/Circle 3)").unwrap(),
            Value::variant("Shape", "Circle", Some(Value::Int(3)))
        );
        assert!(expected_value("(Shape/Circle 1 2)").is_err());
    }

    #[test]
    fn given_a_wrong_actual_value_when_compared_with_the_expected_literal_then_they_differ() {
        let expected = expected_value("{:n 3 :tags #{\"a\"}}").unwrap();
        let right = Value::record(BTreeMap::from([
            (Arc::from("n"), Value::Int(3)),
            (Arc::from("tags"), Value::set([Key::Text(Arc::from("a"))])),
        ]));
        let wrong = Value::record(BTreeMap::from([
            (Arc::from("n"), Value::Int(4)),
            (Arc::from("tags"), Value::set([Key::Text(Arc::from("a"))])),
        ]));

        assert_eq!(expected, right);
        assert_ne!(expected, wrong);
    }

    #[test]
    fn given_duplicate_record_or_map_keys_when_decoded_then_they_are_rejected() {
        let rec_err = expected_value("{:a 1 :a 2}").unwrap_err();
        assert!(
            rec_err.contains("duplicate record field `:a`"),
            "unexpected error: {rec_err}"
        );

        let nested_rec_err = expected_value("[1 {:x 1 :y 2 :x 3}]").unwrap_err();
        assert!(
            nested_rec_err.contains("duplicate record field `:x`"),
            "unexpected error: {nested_rec_err}"
        );

        let int_map_err = expected_value("(hmap 1 \"a\" 1 \"b\")").unwrap_err();
        assert!(
            int_map_err.contains("duplicate map key `1`"),
            "unexpected error: {int_map_err}"
        );

        let text_map_err = expected_value("(hmap \"k\" 1 \"k\" 2)").unwrap_err();
        assert!(
            text_map_err.contains("duplicate map key `\"k\"`"),
            "unexpected error: {text_map_err}"
        );

        let char_map_err = expected_value("(hmap \\a 1 \\a 2)").unwrap_err();
        assert!(
            char_map_err.contains("duplicate map key `\\a`"),
            "unexpected error: {char_map_err}"
        );
    }

    #[test]
    fn given_some_literals_when_decoded_then_present_and_nested_options_are_built_in_rust() {
        assert_eq!(expected_value("(some 1)"), Ok(Value::some(Value::Int(1))));
        assert_eq!(expected_value("(some nil)"), Ok(Value::some(Value::nil())));
        assert_eq!(
            expected_value("(some (some \"a\"))"),
            Ok(Value::some(Value::some(Value::text("a"))))
        );
        assert_eq!(
            expected_value("(tuple 1 (some \"a\"))"),
            Ok(Value::tuple(vec![
                Value::Int(1),
                Value::some(Value::text("a")),
            ]))
        );
        assert_eq!(
            expected_value("{:opt (some 1)}"),
            Ok(Value::record(BTreeMap::from([(
                Arc::from("opt"),
                Value::some(Value::Int(1)),
            )])))
        );

        for bad in ["(some)", "(some 1 2)", "(some x)", "(some (+ 1 2))"] {
            assert!(expected_value(bad).is_err(), "`{bad}` was accepted");
        }
    }
}
