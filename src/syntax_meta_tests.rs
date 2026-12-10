use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{
    declare, declare_with, recompile_artifact, ArtifactError, CompiledFn, Dialect, Key, Limits,
    Value, DEFAULT_FUEL,
};

fn call_one(f: &CompiledFn, arg: Value) -> Value {
    f.call(&[arg], &Limits::unbounded(DEFAULT_FUEL))
        .result
        .expect("call succeeds")
}

#[test]
fn given_defsyntax_with_unordered_map_and_syntax_opt_when_emitting_syntax_meta_then_meta_and_runtime_work(
) {
    let prelude = r#"
(defsyntax agg
  ([{:class ?c :monotone (syntax/opt ?m false) :init ?i :step ?s}]
   (syntax/meta {:class ?c :monotone ?m}
     (fn [xs] (fold ?s ?i xs)))))
"#;
    let dialect = Dialect::new().prelude(prelude);

    let sum_fn = declare_with(
        &dialect,
        "sum",
        "(agg {:step (fn [acc x] (+ acc x)) :class :distributive :init 0})",
    )
    .expect("declare agg with default monotone");

    assert_eq!(
        sum_fn.meta().get("class"),
        Some(&Value::text("distributive"))
    );
    assert_eq!(sum_fn.meta().get("monotone"), Some(&Value::Bool(false)));
    assert_eq!(sum_fn.meta().len(), 2);
    assert_eq!(sum_fn.signature().to_string(), "((list int)) -> int");
    assert_eq!(
        call_one(
            &sum_fn,
            Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)])
        ),
        Value::Int(6)
    );

    let max_fn = declare_with(
        &dialect,
        "count_pos",
        "(agg {:monotone true :class :algebraic :init 0 :step (fn [acc x] (+ acc x))})",
    )
    .expect("declare agg with explicit monotone");

    assert_eq!(max_fn.meta().get("class"), Some(&Value::text("algebraic")));
    assert_eq!(max_fn.meta().get("monotone"), Some(&Value::Bool(true)));
}

#[test]
fn given_direct_syntax_meta_with_all_literal_kinds_when_declared_then_values_match() {
    let source = r#"
(syntax/meta
  {:k 42
   :ratio 2.5
   :flag true
   :ch \a
   :label "hello"
   :kw :distributive
   :nothing nil
   :u unit
   :tags ["x" "y"]
   :quoted '(1 2 3)
   :nested {:a true :b :ok}
   :empty_map {}
   :int_map {1 "one" 2 "two"}
   :keys #{1 2}}
  (fn [x] (+ x 1)))
"#;
    let compiled = declare("f", source).expect("declare with all literal kinds");
    let meta = compiled.meta();

    assert_eq!(meta.get("k"), Some(&Value::Int(42)));
    assert_eq!(meta.get("ratio"), Some(&Value::Float(2.5)));
    assert_eq!(meta.get("flag"), Some(&Value::Bool(true)));
    assert_eq!(meta.get("ch"), Some(&Value::Char('a')));
    assert_eq!(meta.get("label"), Some(&Value::text("hello")));
    assert_eq!(meta.get("kw"), Some(&Value::text("distributive")));
    assert_eq!(meta.get("nothing"), Some(&Value::nil()));
    assert_eq!(meta.get("u"), Some(&Value::Unit));
    assert_eq!(
        meta.get("tags"),
        Some(&Value::list(vec![Value::text("x"), Value::text("y")]))
    );
    assert_eq!(
        meta.get("quoted"),
        Some(&Value::list(vec![
            Value::Int(1),
            Value::Int(2),
            Value::Int(3)
        ]))
    );
    let mut expected_nested = BTreeMap::new();
    expected_nested.insert(Arc::from("a"), Value::Bool(true));
    expected_nested.insert(Arc::from("b"), Value::text("ok"));
    assert_eq!(meta.get("nested"), Some(&Value::record(expected_nested)));
    assert_eq!(meta.get("empty_map"), Some(&Value::map([])));
    assert_eq!(
        meta.get("int_map"),
        Some(&Value::map([
            (Key::Int(1), Value::text("one")),
            (Key::Int(2), Value::text("two")),
        ]))
    );
    assert_eq!(
        meta.get("keys"),
        Some(&Value::set([Key::Int(1), Key::Int(2)]))
    );
    assert_eq!(compiled.signature().to_string(), "(int) -> int");
    assert_eq!(call_one(&compiled, Value::Int(41)), Value::Int(42));
}

#[test]
fn given_function_without_syntax_meta_when_declared_then_meta_is_empty_and_artifact_omits_meta() {
    let compiled = declare("id", "(fn [x] (+ x 1))").expect("declare plain fn");
    assert!(compiled.meta().is_empty());
    let text = compiled.to_artifact_text();
    assert!(
        !text.contains(":meta"),
        "artifact unexpectedly contains :meta: {text}"
    );
    let restored = CompiledFn::from_artifact_text(&text).expect("restore plain artifact");
    assert!(restored.meta().is_empty());
}

#[test]
fn given_invalid_syntax_meta_forms_when_declared_then_each_is_rejected() {
    let cases = [
        ("non-literal call", "(syntax/meta {:k (+ 1 2)} (fn [x] x))"),
        ("non-literal symbol", "(syntax/meta {:k x} (fn [x] x))"),
        ("non-keyword key str", "(syntax/meta {\"k\" 1} (fn [x] x))"),
        ("non-keyword key int", "(syntax/meta {1 2} (fn [x] x))"),
        ("duplicate key", "(syntax/meta {:a 1 :a 2} (fn [x] x))"),
        (
            "duplicate nested record key",
            "(syntax/meta {:r {:a 1 :a 2}} (fn [x] x))",
        ),
        (
            "mixed nested map keys",
            "(syntax/meta {:m {:a 1 2 3}} (fn [x] x))",
        ),
        ("wrong arity 0", "(syntax/meta)"),
        ("wrong arity 1", "(syntax/meta {:a 1})"),
        ("wrong arity 3", "(syntax/meta {:a 1} (fn [x] x) 99)"),
        ("non-map first arg", "(syntax/meta 42 (fn [x] x))"),
        (
            "nested syntax/meta",
            "(syntax/meta {:a 1} (syntax/meta {:b 2} (fn [x] x)))",
        ),
        ("syntax/meta in fn body", "(fn [x] (syntax/meta {:a 1} x))"),
        (
            "syntax/meta in let",
            "(fn [x] (let [y (syntax/meta {:a 1} x)] y))",
        ),
        (
            "quoted non-list in meta",
            "(syntax/meta {:q 'foo} (fn [x] x))",
        ),
    ];

    for (label, source) in cases {
        let err = declare("f", source).expect_err(label);
        assert!(
            !err.message.is_empty(),
            "empty diagnostic for refusal case {label}"
        );
    }
}

#[test]
fn given_syntax_meta_when_round_tripped_through_artifact_and_recompile_then_meta_is_preserved() {
    let prelude = r#"
(defsyntax agg
  ([{:class ?c :monotone (syntax/opt ?m false) :fn ?f}]
   (syntax/meta {:class ?c :monotone ?m} ?f)))
"#;
    let dialect = Dialect::new().prelude(prelude);
    let compiled = declare_with(
        &dialect,
        "f",
        "(agg {:class :distributive :fn (fn [x] (+ x 1))})",
    )
    .expect("declare");

    let text = compiled.to_artifact_text();
    assert!(text.contains(":meta "), "artifact missing :meta: {text}");

    let restored = CompiledFn::from_artifact_text(&text).expect("from_artifact_text");
    assert_eq!(restored.meta(), compiled.meta());
    assert_eq!(call_one(&restored, Value::Int(5)), Value::Int(6));

    let recompiled = recompile_artifact(&Dialect::new(), "f", &text).expect("recompile_artifact");
    assert_eq!(recompiled.meta(), compiled.meta());
    assert_eq!(recompiled.signature(), compiled.signature());
    assert_eq!(call_one(&recompiled, Value::Int(5)), Value::Int(6));
}

#[test]
fn given_malformed_meta_in_artifact_when_decoded_then_invalid_format_is_returned() {
    let compiled = declare("f", "(syntax/meta {:a 1} (fn [x] (+ x 1)))").expect("declare");
    let valid = compiled.to_artifact_text();

    let non_map = valid.replace(":meta {\"a\" [\"int\" 1]}", ":meta 42");
    assert!(matches!(
        CompiledFn::from_artifact_text(&non_map),
        Err(ArtifactError::InvalidFormat(_))
    ));

    let bad_key = valid.replace(":meta {\"a\" [\"int\" 1]}", ":meta {1 [\"int\" 1]}");
    assert!(matches!(
        CompiledFn::from_artifact_text(&bad_key),
        Err(ArtifactError::InvalidFormat(_))
    ));

    let bad_val = valid.replace(":meta {\"a\" [\"int\" 1]}", ":meta {\"a\" 99}");
    assert!(matches!(
        CompiledFn::from_artifact_text(&bad_val),
        Err(ArtifactError::InvalidFormat(_))
    ));
}

#[cfg(feature = "modules")]
#[test]
fn given_module_and_helper_entrypoints_when_using_syntax_meta_then_meta_is_exposed() {
    use crate::{declare_module, declare_with_helpers, declare_with_resolver, ResolverOptions};

    let dialect = Dialect::new();

    let module = declare_module(
        &dialect,
        "m",
        "(def helper (fn [x] (+ x 1)))\n(def main (syntax/meta {:class :algebraic} (fn [x] (helper x))))",
    )
    .expect("declare_module");
    let main_fn = module.get("main").expect("main fn");
    assert_eq!(main_fn.meta().get("class"), Some(&Value::text("algebraic")));
    assert!(module.get("helper").expect("helper fn").meta().is_empty());
    assert_eq!(call_one(main_fn, Value::Int(10)), Value::Int(11));

    let with_helpers = declare_with_helpers(
        &dialect,
        "main",
        "(syntax/meta {:role :agg} (fn [x] (helper x)))",
        [("helper", "(fn [x] (+ x 2))")],
    )
    .expect("declare_with_helpers");
    assert_eq!(with_helpers.meta().get("role"), Some(&Value::text("agg")));
    assert_eq!(call_one(&with_helpers, Value::Int(10)), Value::Int(12));

    let resolved = declare_with_resolver(
        &dialect,
        &ResolverOptions::default(),
        "main",
        "(syntax/meta {:role :agg :v 3} (fn [x] (helper x)))",
        |name| {
            if name == "helper" {
                Ok(Some("(fn [x] (+ x 3))".to_string()))
            } else {
                Ok(None)
            }
        },
    )
    .expect("declare_with_resolver");
    assert_eq!(
        resolved.compiled.meta().get("role"),
        Some(&Value::text("agg"))
    );
    assert_eq!(resolved.compiled.meta().get("v"), Some(&Value::Int(3)));
    assert_eq!(call_one(&resolved.compiled, Value::Int(10)), Value::Int(13));
}
