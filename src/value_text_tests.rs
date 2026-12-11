use crate::value::{Key, Value};
use crate::{SourceLimits, ValueTextError};
use std::collections::BTreeMap;
use std::sync::Arc;

fn record(fields: &[(&str, Value)]) -> Value {
    Value::record(
        fields
            .iter()
            .map(|(k, v)| (Arc::from(*k), v.clone()))
            .collect::<BTreeMap<_, _>>(),
    )
}

fn text_key(s: &str) -> Key {
    Key::Text(Arc::from(s))
}

fn boundary_values() -> Vec<(Value, &'static str)> {
    let signup = Value::variant(
        "Event",
        "Signup",
        Some(record(&[("email", Value::text("a@b.test"))])),
    );
    let nested = Value::list(vec![record(&[
        ("tags", Value::set([text_key("a")])),
        (
            "when",
            Value::some(Value::tuple(vec![
                Value::Int(1),
                Value::variant(
                    "Outer",
                    "Wrap",
                    Some(Value::map([(Key::Int(1), Value::list(vec![Value::Unit]))])),
                ),
            ])),
        ),
    ])]);
    vec![
        (Value::Int(0), "0"),
        (Value::Int(-42), "-42"),
        (Value::Int(i64::MAX), "9223372036854775807"),
        (Value::Float(1.5), "1.5"),
        (Value::Float(-2.5), "-2.5"),
        (Value::Float(3.0), "3.0"),
        (Value::Float(1e-7), "0.0000001"),
        (Value::Bool(true), "true"),
        (Value::Bool(false), "false"),
        (Value::text(""), r#""""#),
        (Value::text("plain"), r#""plain""#),
        (Value::text("say \"hi\"\\\n\r\t"), r#""say \"hi\"\\\n\r\t""#),
        (Value::text("a\0b"), "\"a\0b\""),
        (Value::text("caf\u{e9}"), "\"caf\u{e9}\""),
        (Value::Char('a'), r"\a"),
        (Value::Char(' '), r"\space"),
        (Value::Char('\n'), r"\newline"),
        (Value::Char('\t'), r"\tab"),
        (Value::Unit, "unit"),
        (Value::nil(), "nil"),
        (Value::some(Value::Int(1)), "(some 1)"),
        (Value::some(Value::nil()), "(some nil)"),
        (Value::list(vec![]), "[]"),
        (
            Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]),
            "[1 2 3]",
        ),
        (
            Value::tuple(vec![Value::Int(1), Value::text("x")]),
            r#"(tuple 1 "x")"#,
        ),
        (Value::map([]), "(hmap)"),
        (
            Value::map([
                (Key::Int(2), Value::text("b")),
                (Key::Int(1), Value::text("a")),
            ]),
            r#"(hmap 1 "a" 2 "b")"#,
        ),
        (
            Value::map([(text_key("k"), Value::Bool(true))]),
            r#"(hmap "k" true)"#,
        ),
        (
            Value::map([
                (Key::Bool(true), Value::Int(1)),
                (Key::Bool(false), Value::Int(0)),
            ]),
            "(hmap false 0 true 1)",
        ),
        (
            Value::map([(Key::Char('a'), Value::Int(1))]),
            r"(hmap \a 1)",
        ),
        (Value::set([]), "#{}"),
        (Value::set([Key::Int(3), Key::Int(1)]), "#{1 3}"),
        (Value::set([text_key("y"), text_key("x")]), r#"#{"x" "y"}"#),
        (Value::record(BTreeMap::new()), "{}"),
        (
            record(&[("name", Value::text("ada")), ("age", Value::Int(30))]),
            r#"{:age 30 :name "ada"}"#,
        ),
        (
            record(&[("ok", Value::Bool(true)), ("full name", Value::Int(1))]),
            r#"{#klisp/key "full name" 1 :ok true}"#,
        ),
        (
            Value::variant("Event", "Pending", None),
            r#"(variant "Event" "Pending")"#,
        ),
        (signup, r#"(variant "Event" "Signup" {:email "a@b.test"})"#),
        (
            nested,
            r#"[{:tags #{"a"} :when (some (tuple 1 (variant "Outer" "Wrap" (hmap 1 [unit]))))}]"#,
        ),
    ]
}

#[test]
fn given_every_boundary_value_kind_when_written_as_edn_text_then_text_matches_the_journal_form() {
    for (value, expected) in boundary_values() {
        assert_eq!(value.to_edn_text(), expected, "{value:?}");
    }
}

#[test]
fn given_every_boundary_value_kind_when_round_tripped_through_edn_text_then_value_is_unchanged() {
    for (value, _) in boundary_values() {
        let text = value.to_edn_text();
        assert_eq!(Value::from_edn_text(&text), Ok(value.clone()), "{text}");
    }
}

#[test]
fn given_edn_text_with_surrounding_blanks_and_comments_when_read_then_value_is_decoded() {
    assert_eq!(
        Value::from_edn_text("  ; note\n [1, 2]\n ; trailing\n"),
        Ok(Value::list(vec![Value::Int(1), Value::Int(2)]))
    );
}

#[test]
fn given_an_empty_record_and_empty_map_when_round_tripped_then_they_stay_distinct() {
    let empty_rec = Value::record(BTreeMap::new());
    assert_eq!(empty_rec.to_edn_text(), "{}");
    assert_eq!(Value::from_edn_text("{}"), Ok(empty_rec));

    let empty_map = Value::map([]);
    assert_eq!(empty_map.to_edn_text(), "(hmap)");
    assert_eq!(Value::from_edn_text("(hmap)"), Ok(empty_map));
}

#[test]
fn given_non_finite_float_text_when_read_then_it_is_refused() {
    for text in ["##Inf", "##-Inf", "##NaN", "[1.0 ##Inf]"] {
        assert!(
            matches!(
                Value::from_edn_text(text),
                Err(ValueTextError::InvalidFormat(_) | ValueTextError::Parse(_))
            ),
            "{text}: {:?}",
            Value::from_edn_text(text)
        );
    }
}

#[test]
fn given_non_finite_float_value_when_written_then_its_text_is_refused_on_read() {
    for x in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        let text = Value::Float(x).to_edn_text();
        assert!(Value::from_edn_text(&text).is_err(), "{text}");
    }
}

#[test]
fn given_text_nested_past_the_source_nesting_limit_when_read_with_limits_then_it_is_read() {
    let limits = SourceLimits {
        max_nesting: 3,
        ..SourceLimits::default()
    };
    assert_eq!(
        Value::from_edn_text_with("[[[[1]]]]", limits),
        Ok(Value::list(vec![Value::list(vec![Value::list(vec![
            Value::list(vec![Value::Int(1)])
        ])])]))
    );
    let deep = format!("{}1{}", "[".repeat(10_000), "]".repeat(10_000));
    assert_eq!(
        Value::from_edn_text(&deep).map(|v| v.to_edn_text()),
        Ok(deep)
    );
}

#[test]
fn given_text_longer_than_the_byte_limit_when_read_with_limits_then_too_large() {
    let limits = SourceLimits {
        max_bytes: 4,
        ..SourceLimits::default()
    };
    assert_eq!(
        Value::from_edn_text_with("1234", limits),
        Ok(Value::Int(1234))
    );
    assert_eq!(
        Value::from_edn_text_with("12345", limits),
        Err(ValueTextError::TooLarge)
    );
}

#[test]
fn given_malformed_text_when_read_then_parse_error() {
    for text in ["[1 2", "{:a}", "\"open", r#""bad \q escape""#] {
        assert!(
            matches!(Value::from_edn_text(text), Err(ValueTextError::Parse(_))),
            "{text}: {:?}",
            Value::from_edn_text(text)
        );
    }
}

#[test]
fn given_well_formed_text_that_is_not_a_value_when_read_then_invalid_format() {
    for text in [
        "",
        "  ; only a comment",
        "1 2",
        "foo",
        ":kw",
        "(some)",
        "(tuple 1)",
        r#"(variant "" "Tag")"#,
        r#"(variant "Event")"#,
        r#"{:a 1 "b" 2}"#,
        "{:a 1 :a 2}",
        "{[1] 2}",
        "#{[1]}",
    ] {
        assert!(
            matches!(
                Value::from_edn_text(text),
                Err(ValueTextError::InvalidFormat(_))
            ),
            "{text:?}: {:?}",
            Value::from_edn_text(text)
        );
    }
}

#[test]
fn given_value_text_errors_when_displayed_then_messages_name_the_value_text() {
    assert_eq!(
        ValueTextError::TooLarge.to_string(),
        "value text exceeds maximum byte length"
    );
    assert_eq!(
        ValueTextError::InvalidFormat("x".into()).to_string(),
        "invalid value text: x"
    );
}

#[test]
fn given_every_boundary_value_kind_when_journaled_then_journal_text_embeds_the_edn_form_unchanged()
{
    use crate::io::Journal;
    for (value, expected) in boundary_values() {
        let mut journal = Journal::new();
        journal.push("c", vec![value.clone()], value.clone());
        let text = journal.to_text();
        assert_eq!(
            text,
            format!(
                r#"{{:version 2 :entries [{{:command "c" :args [{expected}] :result {expected}}}]}}"#
            )
        );
        let decoded = Journal::from_text(&text).expect("decode journal");
        assert_eq!(decoded.entries()[0].args, vec![value.clone()]);
        assert_eq!(decoded.entries()[0].result, value);
    }
}
