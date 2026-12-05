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

fn literal_value(form: &Syntax) -> Result<Value, String> {
    match &form.kind {
        SyntaxKind::Int(n) => Ok(Value::Int(*n)),
        SyntaxKind::Float(x) => Ok(Value::Float(*x)),
        SyntaxKind::Bool(b) => Ok(Value::Bool(*b)),
        SyntaxKind::Char(c) => Ok(Value::Char(*c)),
        SyntaxKind::Str(s) => Ok(Value::Text(Arc::clone(s))),
        SyntaxKind::Unit => Ok(Value::Unit),
        SyntaxKind::Nil => Ok(Value::nil()),
        SyntaxKind::Vector(items) if items.len() >= 2 => Ok(Value::tuple(literal_values(items)?)),
        SyntaxKind::Vector(_) => Err("a tuple literal needs at least 2 elements".to_string()),
        SyntaxKind::Quote(inner) => match &inner.kind {
            SyntaxKind::List(items) => Ok(Value::list(literal_values(items)?)),
            _ => Err("only a list can be quoted".to_string()),
        },
        SyntaxKind::Set(members) => Ok(Value::set(
            members
                .iter()
                .map(literal_key)
                .collect::<Result<Vec<_>, _>>()?,
        )),
        SyntaxKind::Map(entries) => map_value(entries),
        SyntaxKind::Symbol(name) => Err(format!("`{name}` is a symbol, not a literal")),
        SyntaxKind::Key(raw) => Err(format!(
            "`{raw}` is a field accessor, not a literal; keywords are literal only as record keys"
        )),
        SyntaxKind::List(_) => Err("a call is not a literal".to_string()),
        SyntaxKind::Unsupported => Err("this form is not a klisp literal".to_string()),
    }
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

fn map_value(entries: &[(Syntax, Syntax)]) -> Result<Value, String> {
    let fields: Vec<(&str, &Syntax)> = entries
        .iter()
        .filter_map(|(key, value)| match &key.kind {
            SyntaxKind::Key(raw) => Some((raw.strip_prefix(':').unwrap_or(raw), value)),
            _ => None,
        })
        .collect();
    if fields.is_empty() {
        let pairs = entries
            .iter()
            .map(|(key, value)| Ok((literal_key(key)?, literal_value(value)?)))
            .collect::<Result<Vec<_>, String>>()?;
        return Ok(Value::map(pairs));
    }
    if fields.len() != entries.len() {
        return Err("a literal cannot mix keyword and non-keyword keys".to_string());
    }
    let record = fields
        .into_iter()
        .map(|(name, value)| Ok((Arc::from(name), literal_value(value)?)))
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    Ok(Value::record(record))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use klisp::{Key, Value};

    use super::expected_value;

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
            expected_value("[1 \"a\"]"),
            Ok(Value::tuple(vec![Value::Int(1), Value::text("a")]))
        );
        assert_eq!(
            expected_value("'(1 [2 3])"),
            Ok(Value::list(vec![
                Value::Int(1),
                Value::tuple(vec![Value::Int(2), Value::Int(3)]),
            ]))
        );
        assert_eq!(
            expected_value("{:a 1 :b [true \\c]}"),
            Ok(Value::record(BTreeMap::from([
                (Arc::from("a"), Value::Int(1)),
                (
                    Arc::from("b"),
                    Value::tuple(vec![Value::Bool(true), Value::Char('c')]),
                ),
            ])))
        );
        assert_eq!(
            expected_value("{1 \"one\" 2 \"two\"}"),
            Ok(Value::map([
                (Key::Int(1), Value::text("one")),
                (Key::Int(2), Value::text("two")),
            ]))
        );
        assert_eq!(expected_value("{}"), Ok(Value::map([])));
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
            "[1]",
            "{:a 1 2 3}",
            "Color/Red",
            "1 2",
            "1] [2",
        ] {
            assert!(expected_value(text).is_err(), "`{text}` was accepted");
        }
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
}
