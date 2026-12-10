use crate::{
    declare, format_syntax, parse_form, recompile_artifact, CompiledFn, Dialect, Limits,
    SourceLimits, SyntaxKind, Value,
};
use std::collections::BTreeMap;
use std::sync::Arc;

fn compile(source: &str) -> CompiledFn {
    match declare("anon_fn_test", source) {
        Ok(f) => f,
        Err(d) => panic!("{}", d.render("anon_fn_test", source)),
    }
}

fn call_val(source: &str, args: &[Value]) -> Value {
    let f = compile(source);
    let out = f.call(args, &Limits::unbounded(10_000));
    out.result.unwrap_or_else(|e| panic!("call failed: {e:?}"))
}

fn rec(fields: &[(&str, Value)]) -> Value {
    let mut map: BTreeMap<Arc<str>, Value> = BTreeMap::new();
    for (k, v) in fields {
        map.insert(Arc::from(*k), v.clone());
    }
    Value::record(map)
}

#[test]
fn given_unary_shorthand_fn_when_called_then_applies_arg() {
    let v = call_val("#fn (+ % 1)", &[Value::Int(41)]);
    assert_eq!(v, Value::Int(42));
}

#[test]
fn given_binary_shorthand_fn_when_called_then_applies_both_args() {
    let v = call_val("#fn (+ %1 %2)", &[Value::Int(10), Value::Int(32)]);
    assert_eq!(v, Value::Int(42));
}

#[test]
fn given_percent_and_percent1_together_when_called_then_alias_same_param() {
    let v = call_val("#fn (+ % (+ %1 %2))", &[Value::Int(5), Value::Int(10)]);
    assert_eq!(v, Value::Int(20));
}

#[test]
fn given_sparse_placeholder_percent3_when_called_then_builds_three_arg_lambda() {
    let parsed = parse_form("#fn (+ %3 1)", SourceLimits::default()).expect("parse");
    assert_eq!(
        format_syntax(&parsed),
        "(fn [__arg1 __arg2 __arg3] (+ __arg3 1))"
    );
    let v = call_val("(fn [] (#fn (+ %3 1) 100 200 41))", &[]);
    assert_eq!(v, Value::Int(42));
}

#[test]
fn given_zero_placeholder_shorthand_fn_when_called_then_builds_nullary_lambda() {
    let v = call_val("#fn 42", &[]);
    assert_eq!(v, Value::Int(42));
}

#[test]
fn given_max_arity_16_placeholder_when_called_then_builds_sixteen_arg_lambda() {
    let v = call_val(
        "(fn [] (#fn %16 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16))",
        &[],
    );
    assert_eq!(v, Value::Int(16));
}

#[test]
fn given_sibling_shorthand_fns_when_called_then_both_desugar_independently() {
    let v = call_val(
        "(fn [x] (let [f #fn (+ % 1) g #fn (* % 2)] (g (f x))))",
        &[Value::Int(5)],
    );
    assert_eq!(v, Value::Int(12));
}

#[test]
fn given_shorthand_fn_with_higher_order_builtins_and_record_accessor_then_works() {
    let list = Value::list(vec![Value::Int(-1), Value::Int(2), Value::Int(3)]);
    let mapped = call_val(
        "(fn [xs] (map #fn (+ % 1) xs))",
        std::slice::from_ref(&list),
    );
    assert_eq!(
        mapped,
        Value::list(vec![Value::Int(0), Value::Int(3), Value::Int(4)])
    );

    let filtered = call_val(
        "(fn [xs] (filter #fn (> % 0) xs))",
        std::slice::from_ref(&list),
    );
    assert_eq!(filtered, Value::list(vec![Value::Int(2), Value::Int(3)]));

    let folded = call_val("(fn [xs] (fold #fn (+ %1 %2) 0 xs))", &[list]);
    assert_eq!(folded, Value::Int(4));

    let records = Value::list(vec![
        rec(&[("score", Value::Int(10))]),
        rec(&[("score", Value::Int(20))]),
    ]);
    let scores = call_val("(fn [xs] (map #fn (+ (:score %) 1) xs))", &[records]);
    assert_eq!(scores, Value::list(vec![Value::Int(11), Value::Int(21)]));
}

#[test]
fn given_shorthand_fn_with_defsyntax_macros_when_called_then_expands_cleanly() {
    let src = "
        (defsyntax apply-twice ([?f ?x] (?f (?f ?x))))
        (defsyntax inc-one ([?v] (+ ?v 1)))
        (fn [n] (apply-twice #fn (inc-one %) n))
    ";
    let v = call_val(src, &[Value::Int(10)]);
    assert_eq!(v, Value::Int(12));
}

#[test]
fn given_nested_shorthand_fn_when_parsed_then_rejected() {
    let err = declare("nested", "#fn (+ % (#fn (+ % 1) 2))").unwrap_err();
    assert!(
        err.message.contains("nested #fn"),
        "unexpected error: {}",
        err.message
    );
}

#[test]
fn given_invalid_placeholders_when_parsed_then_rejected() {
    for src in [
        "#fn (+ %0 1)",
        "#fn (+ %01 1)",
        "#fn (+ %17 1)",
        "#fn (+ %foo 1)",
        "#fn (+ %-1 1)",
        "#fn (+ %1a 1)",
    ] {
        let err =
            declare("bad_placeholder", src).expect_err(&format!("expected error for `{src}`"));
        assert!(
            err.message.contains("placeholder"),
            "unexpected error for `{src}`: {}",
            err.message
        );
    }
}

#[test]
fn given_quoted_placeholder_inside_shorthand_fn_when_parsed_then_not_rewritten() {
    let quoted_list = parse_form("#fn '(+ % 1)", SourceLimits::default()).expect("parse");
    assert_eq!(format_syntax(&quoted_list), "(fn [] '(+ % 1))");

    let quoted_sym = parse_form("#fn ' %", SourceLimits::default()).expect("parse");
    assert_eq!(format_syntax(&quoted_sym), "(fn [] '%)");
}

#[test]
fn given_quoted_shorthand_fn_when_parsed_then_quote_wraps_outer_fn_form() {
    let form = parse_form("' #fn (+ % 1)", SourceLimits::default()).expect("parse");
    assert!(matches!(form.kind, SyntaxKind::Quote(_)));
    assert_eq!(format_syntax(&form), "'(fn [__arg1] (+ __arg1 1))");
}

#[test]
fn given_shorthand_fn_when_compiled_then_expanded_is_standard_fn_and_roundtrips_artifact() {
    let compiled = compile("#fn (+ % 1)");
    assert_eq!(compiled.expanded(), "(fn [__arg1] (+ __arg1 1))");
    assert!(!compiled.expanded().contains("#fn"));

    let text = compiled.to_artifact_text();
    let restored = CompiledFn::from_artifact_text(&text).expect("from_artifact_text");
    let recompiled =
        recompile_artifact(&Dialect::new(), "anon_fn_test", &text).expect("recompile_artifact");

    let args = [Value::Int(41)];
    let limits = Limits::unbounded(10_000);
    assert_eq!(
        compiled.call(&args, &limits).result.unwrap(),
        Value::Int(42)
    );
    assert_eq!(
        restored.call(&args, &limits).result.unwrap(),
        Value::Int(42)
    );
    assert_eq!(
        recompiled.call(&args, &limits).result.unwrap(),
        Value::Int(42)
    );
}

#[test]
fn given_unknown_reader_tag_when_declared_then_rejected_as_unsupported() {
    let parsed = parse_form("#foo (+ 1 2)", SourceLimits::default()).expect("parse");
    assert!(matches!(parsed.kind, SyntaxKind::Unsupported));

    let err = declare("unknown_tag", "(fn [x] #foo (+ x 1))").unwrap_err();
    assert!(
        err.message.contains("not supported"),
        "unexpected error: {}",
        err.message
    );
}
