use crate::{
    declare, declare_with, BoundaryType, CommandSig, CommandType, CompiledFn, Dialect, Limits,
    Value,
};

fn compile(source: &str) -> CompiledFn {
    match declare("match_guard_or_test", source) {
        Ok(f) => f,
        Err(d) => panic!("{}", d.render("match_guard_or_test", source)),
    }
}

fn call_val(source: &str, args: &[Value]) -> Value {
    let f = compile(source);
    let out = f.call(args, &Limits::unbounded(10_000));
    out.result.unwrap_or_else(|e| panic!("call failed: {e:?}"))
}

#[test]
fn given_match_when_guard_binds_pattern_var_then_evaluates_and_falls_through_on_false() {
    let src = r#"
        (fn [x]
          (match x
            n :when (> n 10) (+ n 100)
            n :when (> n 0) (+ n 10)
            _ 0))
    "#;
    assert_eq!(call_val(src, &[Value::Int(20)]), Value::Int(120));
    assert_eq!(call_val(src, &[Value::Int(5)]), Value::Int(15));
    assert_eq!(call_val(src, &[Value::Int(-3)]), Value::Int(0));
}

#[test]
fn given_match_when_guard_with_non_bool_type_then_type_error() {
    let err = declare("t", "(fn [x] (match x n :when (+ n 1) n _ 0))")
        .expect_err("non-bool guard must be rejected");
    assert!(
        err.message.contains("bool"),
        "unexpected error: {}",
        err.message
    );
}

#[test]
fn given_match_when_only_guarded_arms_on_bool_then_exhaustiveness_fails() {
    let err = declare(
        "t",
        "(fn [b] (match b true :when b 1 false :when (not b) 2))",
    )
    .expect_err("guarded arms must not satisfy exhaustiveness");
    assert!(
        err.message.contains("not exhaustive"),
        "unexpected error: {}",
        err.message
    );
}

#[test]
fn given_match_when_guard_with_fail_effect_then_effect_propagates() {
    let src = r#"
        (fn [x]
          (recover
            (match x
              n :when (if (< n 0) (fail "neg") (> n 10)) "big"
              _ "small")
            msg msg))
    "#;
    assert_eq!(call_val(src, &[Value::Int(20)]), Value::text("big"));
    assert_eq!(call_val(src, &[Value::Int(3)]), Value::text("small"));
    assert_eq!(call_val(src, &[Value::Int(-1)]), Value::text("neg"));
}

#[test]
fn given_match_when_guard_with_io_effect_then_effect_propagates() {
    let dialect = Dialect::new().command(CommandSig::new(
        "is-allowed",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Bool),
    ));
    let f = declare_with(
        &dialect,
        "guard_io",
        r#"
        (fn [x]
          (match x
            n :when (is-allowed n) n
            _ 0))
    "#,
    )
    .expect("guard with io command must compile");
    assert!(
        f.signature().effects.io,
        "expected io effect from guard, got {:?}",
        f.signature().effects
    );
}

#[test]
fn given_match_when_malformed_arms_then_clear_diagnostics() {
    let err_missing_cond =
        declare("t", "(fn [x] (match x n :when))").expect_err("missing guard condition must fail");
    assert!(
        err_missing_cond.message.contains("condition"),
        "unexpected error: {}",
        err_missing_cond.message
    );
    let err_missing_body = declare("t", "(fn [x] (match x n :when (> n 0)))")
        .expect_err("missing guard arm body must fail");
    assert!(
        err_missing_body.message.contains("result"),
        "unexpected error: {}",
        err_missing_body.message
    );
    let err_trailing = declare("t", "(fn [x] (match x n :when (> n 0) n _))")
        .expect_err("trailing unclosed arm must fail");
    assert!(
        err_trailing.message.contains("result"),
        "unexpected error: {}",
        err_trailing.message
    );
}

#[test]
fn given_match_when_guard_captures_outer_local_in_lambda_then_works() {
    let src = r#"
        (fn [limit]
          (let [check (fn [x]
                        (match x
                          n :when (> n limit) "over"
                          _ "under"))]
            (tuple (check 15) (check 5))))
    "#;
    assert_eq!(
        call_val(src, &[Value::Int(10)]),
        Value::tuple(vec![Value::text("over"), Value::text("under")])
    );
}

#[test]
fn given_match_or_pattern_with_literals_and_guard_then_evaluates_correctly() {
    let src = r#"
        (fn [p]
          (match p
            (or (tuple 1 x) (tuple 2 x)) :when (> x 10) (+ x 100)
            (or (tuple 1 x) (tuple 2 x)) x
            _ 0))
    "#;
    assert_eq!(
        call_val(src, &[Value::tuple(vec![Value::Int(1), Value::Int(20)])]),
        Value::Int(120)
    );
    assert_eq!(
        call_val(src, &[Value::tuple(vec![Value::Int(2), Value::Int(5)])]),
        Value::Int(5)
    );
    assert_eq!(
        call_val(src, &[Value::tuple(vec![Value::Int(3), Value::Int(50)])]),
        Value::Int(0)
    );
}

#[test]
fn given_match_or_pattern_covering_bool_then_exhaustive() {
    let src = "(fn [b] (match b (or true false) 1))";
    assert_eq!(call_val(src, &[Value::Bool(true)]), Value::Int(1));
    assert_eq!(call_val(src, &[Value::Bool(false)]), Value::Int(1));
}

#[test]
fn given_match_or_pattern_with_mismatched_vars_then_rejected() {
    let err = declare("t", "(fn [p] (match p (or [1 x] [2 y]) x _ 0))")
        .expect_err("mismatched variable sets must be rejected");
    assert!(
        err.message.contains("or-pattern"),
        "unexpected error: {}",
        err.message
    );
}

#[test]
fn given_match_or_pattern_with_mismatched_var_types_then_rejected() {
    let err = declare("t", "(fn [p] (match p (or [1 x] [x \"b\"]) x _ 0))")
        .expect_err("mismatched variable types must be rejected");
    assert!(
        err.message.contains("int")
            || err.message.contains("text")
            || err.message.contains("mismatch"),
        "unexpected error: {}",
        err.message
    );
}

#[test]
fn given_match_or_pattern_with_fewer_than_two_alts_then_rejected() {
    let err0 = declare("t", "(fn [x] (match x (or) 1 _ 2))")
        .expect_err("0-alt or-pattern must be rejected");
    assert!(
        err0.message.contains("at least 2"),
        "unexpected error: {}",
        err0.message
    );
    let err1 = declare("t", "(fn [x] (match x (or 1) 1 _ 2))")
        .expect_err("1-alt or-pattern must be rejected");
    assert!(
        err1.message.contains("at least 2"),
        "unexpected error: {}",
        err1.message
    );
}

#[test]
fn given_nested_or_pattern_or_non_match_or_pattern_then_rejected() {
    let cases = [
        "(fn [x] (match x [(or 1 2) _] 1 _ 2))",
        "(fn [x] (match x (some (or 1 2)) 1 _ 2))",
        "(fn [x] (match x (or (or 1 2) 3) 1 _ 2))",
        "(fn [(or x y)] x)",
        "(fn [a] (let [(or x y) a] x))",
    ];
    for src in cases {
        let err = declare("t", src).expect_err(&format!("must reject: {src}"));
        assert!(
            err.message.contains("top level") || err.message.contains("or"),
            "unexpected error for {src}: {}",
            err.message
        );
    }
}

#[test]
fn given_recover_with_or_pattern_then_matches_alternatives_and_discharges_fail() {
    let src = r#"
        (fn [x]
          (recover
            (if (= x 1) (fail "e1") (if (= x 2) (fail "e2") "ok"))
            (or "e1" "e2") "handled"
            _ "other"))
    "#;
    assert_eq!(call_val(src, &[Value::Int(1)]), Value::text("handled"));
    assert_eq!(call_val(src, &[Value::Int(2)]), Value::text("handled"));
    assert_eq!(call_val(src, &[Value::Int(3)]), Value::text("ok"));
}

#[test]
fn given_compiled_fn_with_when_and_or_when_artifact_round_tripped_then_v3_compatible() {
    let src = r#"
        (fn [p]
          (match p
            (or (tuple 1 x) (tuple 2 x)) :when (> x 5) (+ x 10)
            (or (tuple 1 x) (tuple 2 x)) x
            _ 0))
    "#;
    let f = compile(src);
    let text = f.to_artifact_text();
    assert!(
        text.contains(":version 4"),
        "expected ARTIFACT_VERSION = 4 in artifact text"
    );
    let restored = CompiledFn::from_artifact_text(&text).expect("artifact round-trip must succeed");
    let out = restored.call(
        &[Value::tuple(vec![Value::Int(2), Value::Int(8)])],
        &Limits::unbounded(10_000),
    );
    assert_eq!(out.result.unwrap(), Value::Int(18));
    let out2 = restored.call(
        &[Value::tuple(vec![Value::Int(1), Value::Int(3)])],
        &Limits::unbounded(10_000),
    );
    assert_eq!(out2.result.unwrap(), Value::Int(3));
}

#[cfg(feature = "modules")]
mod enum_tests {
    use crate::{declare_module, Dialect, Limits, Value};

    #[test]
    fn given_enum_or_pattern_unit_and_payload_variants_then_exhaustive_and_bound() {
        let src = r#"
            (defdata Status Ok Cached Miss)
            (defdata Event (Order int) (Refund int) Ping)
            (def check-status (fn [s]
              (match s
                (or Status/Ok Status/Cached) "hit"
                Status/Miss "miss")))
            (def check-event (fn [e]
              (match e
                (or (Event/Order n) (Event/Refund n)) :when (> n 100) (+ n 1)
                (or (Event/Order n) (Event/Refund n)) n
                Event/Ping 0)))
        "#;
        let module = declare_module(&Dialect::new(), "m", src)
            .unwrap_or_else(|d| panic!("{}", d.render("m", src)));
        let check_status = module.get("check-status").unwrap();
        let check_event = module.get("check-event").unwrap();

        assert_eq!(
            check_status
                .call(
                    &[Value::variant("Status", "Ok", None)],
                    &Limits::unbounded(10_000)
                )
                .result
                .unwrap(),
            Value::text("hit")
        );
        assert_eq!(
            check_status
                .call(
                    &[Value::variant("Status", "Cached", None)],
                    &Limits::unbounded(10_000)
                )
                .result
                .unwrap(),
            Value::text("hit")
        );
        assert_eq!(
            check_status
                .call(
                    &[Value::variant("Status", "Miss", None)],
                    &Limits::unbounded(10_000)
                )
                .result
                .unwrap(),
            Value::text("miss")
        );
        assert_eq!(
            check_event
                .call(
                    &[Value::variant("Event", "Order", Some(Value::Int(200)))],
                    &Limits::unbounded(10_000)
                )
                .result
                .unwrap(),
            Value::Int(201)
        );
        assert_eq!(
            check_event
                .call(
                    &[Value::variant("Event", "Refund", Some(Value::Int(50)))],
                    &Limits::unbounded(10_000)
                )
                .result
                .unwrap(),
            Value::Int(50)
        );
        assert_eq!(
            check_event
                .call(
                    &[Value::variant("Event", "Ping", None)],
                    &Limits::unbounded(10_000)
                )
                .result
                .unwrap(),
            Value::Int(0)
        );
    }

    #[test]
    fn given_enum_or_pattern_with_mismatched_payload_types_then_rejected() {
        let src = r#"
            (defdata Val (Num int) (Str text))
            (def f (fn [v]
              (match v
                (or (Val/Num x) (Val/Str x)) x)))
        "#;
        let err = declare_module(&Dialect::new(), "m", src)
            .expect_err("mismatched payload types in or-pattern must fail");
        assert!(
            err.message.contains("int")
                || err.message.contains("text")
                || err.message.contains("mismatch"),
            "unexpected error: {}",
            err.message
        );
    }

    #[test]
    fn given_enum_recover_with_or_pattern_then_discharges_enum_fail() {
        let src = r#"
            (defdata Err NotFound Denied)
            (def f (fn [b]
              (recover
                (if b (fail Err/NotFound) (fail Err/Denied))
                (or Err/NotFound Err/Denied) "handled")))
        "#;
        let module = declare_module(&Dialect::new(), "m", src)
            .unwrap_or_else(|d| panic!("{}", d.render("m", src)));
        let f = module.get("f").unwrap();
        assert!(
            f.signature().effects.fails.is_empty(),
            "expected all enum fail effects to be discharged, got {:?}",
            f.signature().effects.fails
        );
        assert_eq!(
            f.call(&[Value::Bool(true)], &Limits::unbounded(10_000))
                .result
                .unwrap(),
            Value::text("handled")
        );
        assert_eq!(
            f.call(&[Value::Bool(false)], &Limits::unbounded(10_000))
                .result
                .unwrap(),
            Value::text("handled")
        );
    }
}
