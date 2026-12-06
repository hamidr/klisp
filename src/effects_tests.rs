use crate::types::{EffectOrigin, EffectRow, FailEffect, Infer, Type, UnifyError};
use crate::{
    artifact_expanded_text, declare, special_forms, ArtifactError, BoundaryType, Budget,
    BudgetExceeded, CallError, CompiledFn, Effects, Limits, Pos, Value, DEFAULT_FUEL,
};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct CapBudget {
    limit: usize,
    used: AtomicUsize,
}

impl CapBudget {
    fn new(limit: usize) -> Self {
        CapBudget {
            limit,
            used: AtomicUsize::new(0),
        }
    }
}

impl Budget for CapBudget {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        let mut cur = self.used.load(Ordering::Relaxed);
        loop {
            let next = cur.checked_add(bytes).ok_or(BudgetExceeded)?;
            if next > self.limit {
                return Err(BudgetExceeded);
            }
            match self
                .used
                .compare_exchange(cur, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return Ok(()),
                Err(actual) => cur = actual,
            }
        }
    }

    fn release(&self, bytes: usize) {
        let mut cur = self.used.load(Ordering::Relaxed);
        loop {
            let next = cur.saturating_sub(bytes);
            match self
                .used
                .compare_exchange(cur, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return,
                Err(actual) => cur = actual,
            }
        }
    }
}

#[test]
fn special_forms_includes_core_effect_forms() {
    let forms: Vec<&str> = special_forms().collect();
    for name in ["fail", "recover", "finally", "?"] {
        assert!(
            forms.contains(&name),
            "expected `{name}` in special_forms(), got {forms:?}"
        );
    }
}

#[test]
fn effect_row_display_formats_pure_closed_canonical_and_open_rows() {
    assert_eq!(EffectRow::pure().to_string(), "");

    let err_a = Type::Enum(Arc::from("ErrA"), BTreeMap::new());
    let err_b = Type::Enum(Arc::from("ErrB"), BTreeMap::new());

    let mut multi = EffectRow::io(None);
    multi.union_concrete_in_place(&EffectRow::fail(err_b.clone(), None));
    multi.union_concrete_in_place(&EffectRow::fail(err_a.clone(), None));
    assert_eq!(multi.to_string(), "! {io, fail ErrA, fail ErrB}");

    let mut open_io = EffectRow::io(None);
    open_io.tail = Some(0);
    assert_eq!(open_io.to_string(), "! {io | e}");

    let open_only = EffectRow::open(0);
    assert_eq!(open_only.to_string(), "! e");

    let fn_ty = Type::Fn(vec![Type::Text], Box::new(Type::Int), Box::new(open_io));
    assert_eq!(fn_ty.to_string(), "(fn (text) int ! {io | e})");

    let pure_fn_ty = Type::Fn(
        vec![Type::Text],
        Box::new(Type::Int),
        Box::new(EffectRow::pure()),
    );
    assert_eq!(pure_fn_ty.to_string(), "(fn (text) int)");
}

#[test]
fn effect_row_unification_merges_open_rows_and_reports_mismatch_with_origin() {
    let mut inf = Infer::default();
    let e1 = inf.fresh_effect_var();
    let e2 = inf.fresh_effect_var();
    let a = EffectRow {
        io: true,
        io_origin: Some(EffectOrigin {
            call: Arc::from("fetch"),
            pos: Pos { line: 1, col: 5 },
        }),
        fails: Vec::new(),
        tail: Some(e1),
    };
    let b = EffectRow {
        io: false,
        io_origin: None,
        fails: vec![FailEffect {
            ty: Type::Text,
            origin: Some(EffectOrigin {
                call: Arc::from("fail"),
                pos: Pos { line: 2, col: 3 },
            }),
        }],
        tail: Some(e2),
    };
    inf.unify_effect_rows(&a, &b)
        .expect("two open rows unify by sharing fresh tail");
    let ra = inf.resolve_effect_row(&a);
    let rb = inf.resolve_effect_row(&b);
    assert_eq!(ra, rb);
    assert_eq!(ra.to_string(), "! {io, fail text | e}");

    let closed_pure = EffectRow::pure();
    let err = inf.unify_effect_rows(&a, &closed_pure).unwrap_err();
    assert_eq!(
        err,
        UnifyError::EffectMismatch {
            effect: "io".to_string(),
            origin: Some(EffectOrigin {
                call: Arc::from("fetch"),
                pos: Pos { line: 1, col: 5 },
            }),
        }
    );

    // Open vs closed (both directions) always resolves to equal rows.
    let mut inf2 = Infer::default();
    let e3 = inf2.fresh_effect_var();
    let open = EffectRow {
        io: true,
        io_origin: None,
        fails: Vec::new(),
        tail: Some(e3),
    };
    let closed = EffectRow {
        io: true,
        io_origin: None,
        fails: vec![FailEffect {
            ty: Type::Int,
            origin: None,
        }],
        tail: None,
    };
    inf2.unify_effect_rows(&open, &closed)
        .expect("open subset unifies with closed superset");
    assert_eq!(
        inf2.resolve_effect_row(&open),
        inf2.resolve_effect_row(&closed)
    );

    // Shared tail with different concrete effects resolves to equal rows.
    let mut inf3 = Infer::default();
    let shared = inf3.fresh_effect_var();
    let s1 = EffectRow {
        io: true,
        io_origin: None,
        fails: Vec::new(),
        tail: Some(shared),
    };
    let s2 = EffectRow {
        io: false,
        io_origin: None,
        fails: vec![FailEffect {
            ty: Type::Text,
            origin: None,
        }],
        tail: Some(shared),
    };
    inf3.unify_effect_rows(&s1, &s2)
        .expect("shared-tail rows unify by extending shared tail");
    assert_eq!(inf3.resolve_effect_row(&s1), inf3.resolve_effect_row(&s2));
    assert_eq!(
        inf3.resolve_effect_row(&s1).to_string(),
        "! {io, fail text | e}"
    );
}

#[test]
fn fail_raises_boundary_value_and_updates_signature_display() {
    let f = declare("pos", r#"(fn [x] (if (> x 0) x (fail "non-positive")))"#)
        .expect("fail with text declares in default build");
    assert_eq!(f.signature().to_string(), "(int) -> int ! {fail text}");
    assert_eq!(
        f.signature().effects,
        Effects {
            io: false,
            fails: vec![BoundaryType::Text],
        }
    );

    let limits = Limits::unbounded(DEFAULT_FUEL);
    assert_eq!(f.call(&[Value::Int(5)], &limits).result, Ok(Value::Int(5)));
    assert_eq!(
        f.call(&[Value::Int(0)], &limits).result,
        Err(CallError::Failed(Value::text("non-positive")))
    );
}

#[test]
fn multiple_fail_types_sort_canonically_in_signature() {
    let f = declare(
        "multi_fail",
        r#"(fn [x] (cond (< x 0) (fail "neg") (= x 0) (fail 0) :else x))"#,
    )
    .expect("multiple fail types declare");
    assert_eq!(
        f.signature().to_string(),
        "(int) -> int ! {fail int, fail text}"
    );

    let limits = Limits::unbounded(DEFAULT_FUEL);
    assert_eq!(
        f.call(&[Value::Int(-1)], &limits).result,
        Err(CallError::Failed(Value::text("neg")))
    );
    assert_eq!(
        f.call(&[Value::Int(0)], &limits).result,
        Err(CallError::Failed(Value::Int(0)))
    );
    assert_eq!(f.call(&[Value::Int(3)], &limits).result, Ok(Value::Int(3)));
}

#[test]
fn non_boundary_and_open_fail_types_fail_to_declare() {
    let err_fn = declare("bad_fn_fail", "(fn ^int [] (fail (fn [y] (+ y 1))))")
        .expect_err("function fail type must fail to declare");
    assert!(
        err_fn.message.contains("not a boundary type"),
        "{}",
        err_fn.message
    );

    let err_char = declare("bad_char_fail", r#"(fn ^int [] (fail \a))"#)
        .expect_err("char fail type must fail to declare");
    assert!(
        err_char.message.contains("not a boundary type"),
        "{}",
        err_char.message
    );
}

#[test]
fn recover_handles_or_propagates_and_removes_exhaustively_handled_fails() {
    let limits = Limits::unbounded(DEFAULT_FUEL);

    let exhaustive_var = declare(
        "catch_all_text",
        r#"(fn [x] (recover (if (> x 0) "ok" (fail "bad")) e (str "caught:" e)))"#,
    )
    .expect("exhaustive var recover declares");
    assert_eq!(exhaustive_var.signature().to_string(), "(int) -> text");
    assert!(exhaustive_var.signature().effects.is_pure());
    assert_eq!(
        exhaustive_var.call(&[Value::Int(1)], &limits).result,
        Ok(Value::text("ok"))
    );
    assert_eq!(
        exhaustive_var.call(&[Value::Int(0)], &limits).result,
        Ok(Value::text("caught:bad"))
    );

    let partial_lit = declare(
        "catch_one_lit",
        r#"(fn [x] (recover (if (= x 0) (fail "zero") (if (< x 0) (fail "neg") x)) "zero" 42))"#,
    )
    .expect("partial literal recover declares");
    assert_eq!(
        partial_lit.signature().to_string(),
        "(int) -> int ! {fail text}"
    );
    assert_eq!(
        partial_lit.call(&[Value::Int(0)], &limits).result,
        Ok(Value::Int(42))
    );
    assert_eq!(
        partial_lit.call(&[Value::Int(-1)], &limits).result,
        Err(CallError::Failed(Value::text("neg")))
    );
    assert_eq!(
        partial_lit.call(&[Value::Int(7)], &limits).result,
        Ok(Value::Int(7))
    );

    let typed_multi = declare(
        "catch_text_leave_int",
        r#"(fn [x]
             (recover
               (cond (< x 0) (fail "neg")
                     (= x 0) (fail 99)
                     :else x)
               s (if (= s "neg") -1 -2)))"#,
    )
    .expect("typed var recover on multi-fail declares");
    assert_eq!(
        typed_multi.signature().to_string(),
        "(int) -> int ! {fail int}"
    );
    assert_eq!(
        typed_multi.call(&[Value::Int(-5)], &limits).result,
        Ok(Value::Int(-1))
    );
    assert_eq!(
        typed_multi.call(&[Value::Int(0)], &limits).result,
        Err(CallError::Failed(Value::Int(99)))
    );
}

#[test]
fn recover_and_finally_never_catch_runtime_errors() {
    let limits = Limits::unbounded(DEFAULT_FUEL);

    let div_recover = declare("div_rec", "(fn [x] (recover (/ 10 x) _ 0))")
        .expect("recover around division declares");
    assert!(matches!(
        div_recover.call(&[Value::Int(0)], &limits).result,
        Err(CallError::Body { .. })
    ));

    let div_finally = declare("div_fin", r#"(fn [x] (finally (/ 10 x) (fail "cleanup")))"#)
        .expect("finally around division declares");
    assert!(matches!(
        div_finally.call(&[Value::Int(0)], &limits).result,
        Err(CallError::Body { .. })
    ));
}

#[test]
fn finally_runs_cleanup_on_normal_and_fail_and_unions_effects() {
    let limits = Limits::unbounded(DEFAULT_FUEL);

    let normal_cleanup = declare("fin_normal", r#"(fn [x] (finally (+ x 1) (+ x 100)))"#)
        .expect("pure finally declares");
    assert_eq!(normal_cleanup.signature().to_string(), "(int) -> int");
    assert_eq!(
        normal_cleanup.call(&[Value::Int(4)], &limits).result,
        Ok(Value::Int(5))
    );

    let fail_reraises = declare(
        "fin_reraise",
        r#"(fn [x]
             (let [label "err:neg"]
               (finally (if (> x 0) x (fail label)) (+ x 1))))"#,
    )
    .expect("finally preserving fail declares");
    assert_eq!(
        fail_reraises.signature().to_string(),
        "(int) -> int ! {fail text}"
    );
    assert_eq!(
        fail_reraises.call(&[Value::Int(-2)], &limits).result,
        Err(CallError::Failed(Value::text("err:neg")))
    );

    let cleanup_fails = declare(
        "fin_cleanup_fail",
        r#"(fn [x] (finally (if (> x 0) x (fail "body")) (fail 404)))"#,
    )
    .expect("finally unioning body and cleanup effects declares");
    assert_eq!(
        cleanup_fails.signature().to_string(),
        "(int) -> int ! {fail int, fail text}"
    );
    assert_eq!(
        cleanup_fails.call(&[Value::Int(5)], &limits).result,
        Err(CallError::Failed(Value::Int(404)))
    );
    assert_eq!(
        cleanup_fails.call(&[Value::Int(-1)], &limits).result,
        Err(CallError::Failed(Value::Int(404)))
    );
}

#[test]
fn try_operator_unwraps_some_returns_nil_from_enclosing_fn_and_never_appears_in_effects() {
    let limits = Limits::unbounded(DEFAULT_FUEL);

    let f = declare("add_opt", "(fn [a b] (some (+ (? a) (? b))))")
        .expect("? in option-returning fn declares");
    assert_eq!(
        f.signature().to_string(),
        "((option int), (option int)) -> int?"
    );
    assert!(f.signature().effects.is_pure());
    assert_eq!(
        f.call(
            &[Value::some(Value::Int(2)), Value::some(Value::Int(3))],
            &limits
        )
        .result,
        Ok(Value::some(Value::Int(5)))
    );
    assert_eq!(
        f.call(&[Value::nil(), Value::some(Value::Int(3))], &limits)
            .result,
        Ok(Value::nil())
    );
    assert_eq!(
        f.call(&[Value::some(Value::Int(2)), Value::nil()], &limits)
            .result,
        Ok(Value::nil())
    );

    let nested = declare(
        "nested_try",
        "(fn [x] (let [inner (fn [y] (some (+ 10 (? y))))] (match (inner x) (some n) n nil -1)))",
    )
    .expect("nested fn isolates ?");
    assert_eq!(nested.signature().to_string(), "((option int)) -> int");
    assert_eq!(
        nested.call(&[Value::some(Value::Int(5))], &limits).result,
        Ok(Value::Int(15))
    );
    assert_eq!(
        nested.call(&[Value::nil()], &limits).result,
        Ok(Value::Int(-1))
    );

    let try_in_finally = declare(
        "try_finally",
        r#"(fn [x] (finally (some (+ (? x) 1)) (fail "cleanup-ran")))"#,
    )
    .expect("? inside finally runs cleanup on nil");
    assert_eq!(
        try_in_finally.call(&[Value::nil()], &limits).result,
        Err(CallError::Failed(Value::text("cleanup-ran")))
    );

    let bad_ret = declare("bad_try_ret", "(fn [x] (+ (? x) 1))")
        .expect_err("? in non-option-returning fn must be rejected");
    assert!(
        bad_ret.message.contains("option"),
        "expected option return error, got: {}",
        bad_ret.message
    );
}

#[test]
fn row_polymorphism_works_through_hofs_list_builtins_and_partial() {
    let limits = Limits::unbounded(DEFAULT_FUEL);

    let hof = declare(
        "hof_both",
        r#"(fn [x]
             (let [apply (fn [f v] (f v))
                   pure_out (apply (fn [n] (+ n 1)) x)
                   eff_out (apply (fn [n] (if (> n 0) n (fail "bad"))) pure_out)]
               eff_out))"#,
    )
    .expect("row-polymorphic HOF declares");
    assert_eq!(hof.signature().to_string(), "(int) -> int ! {fail text}");
    assert_eq!(
        hof.call(&[Value::Int(2)], &limits).result,
        Ok(Value::Int(3))
    );
    assert_eq!(
        hof.call(&[Value::Int(-2)], &limits).result,
        Err(CallError::Failed(Value::text("bad")))
    );

    let map_pure =
        declare("map_pure", "(fn [xs] (map (fn [x] (+ x 1)) xs))").expect("pure map declares");
    assert_eq!(
        map_pure.signature().to_string(),
        "((list int)) -> (list int)"
    );
    assert!(map_pure.signature().effects.is_pure());

    let map_fail = declare(
        "map_fail",
        r#"(fn [xs] (map (fn [x] (if (> x 0) x (fail "neg"))) xs))"#,
    )
    .expect("failing map declares");
    assert_eq!(
        map_fail.signature().to_string(),
        "((list int)) -> (list int) ! {fail text}"
    );
    assert_eq!(
        map_fail
            .call(&[Value::list(vec![Value::Int(1), Value::Int(-2)])], &limits)
            .result,
        Err(CallError::Failed(Value::text("neg")))
    );

    let filter_fail = declare(
        "filter_fail",
        r#"(fn [xs] (filter (fn [x] (if (>= x 0) (> x 1) (fail "neg"))) xs))"#,
    )
    .expect("failing filter declares");
    assert_eq!(
        filter_fail.signature().to_string(),
        "((list int)) -> (list int) ! {fail text}"
    );

    let fold_fail = declare(
        "fold_fail",
        r#"(fn [xs] (fold (fn [x acc] (if (> x 0) (+ acc x) (fail "neg"))) 0 xs))"#,
    )
    .expect("failing fold declares");
    assert_eq!(
        fold_fail.signature().to_string(),
        "((list int)) -> int ! {fail text}"
    );

    let partial_eff = declare(
        "partial_fail",
        r#"(fn [x]
             (let [check (fn [limit n] (if (> n limit) n (fail "too-small")))
                   above_ten (partial check 10)]
               (above_ten x)))"#,
    )
    .expect("partial preserves effect row");
    assert_eq!(
        partial_eff.signature().to_string(),
        "(int) -> int ! {fail text}"
    );
    assert_eq!(
        partial_eff.call(&[Value::Int(5)], &limits).result,
        Err(CallError::Failed(Value::text("too-small")))
    );
    assert_eq!(
        partial_eff.call(&[Value::Int(15)], &limits).result,
        Ok(Value::Int(15))
    );
}

#[test]
fn effect_mismatch_diagnostic_names_effect_and_introducing_call() {
    let err = declare(
        "branch_mismatch",
        r#"(fn [c x]
             (let [f (if c
                       (fn [n] (fail "boom"))
                       (fn [n] (+ n 1)))]
               (f x)))"#,
    )
    .expect_err("effect mismatch between pure and failing closure must be rejected");
    assert!(
        err.message.contains("fail text"),
        "diagnostic should name the effect: {}",
        err.message
    );
    assert!(
        err.message.contains("fail"),
        "diagnostic should name the introducing call: {}",
        err.message
    );

    let err_named = declare(
        "named_call_mismatch",
        r#"(fn [c x]
             (let [boom (fn [n] (if (= n 0) (fail "zero") n))
                   f (if c
                       (fn [n] (boom n))
                       (fn [n] (+ n 1)))]
               (f x)))"#,
    )
    .expect_err("effect mismatch via named call must be rejected");
    assert!(
        err_named.message.contains("fail text"),
        "diagnostic should name the effect: {}",
        err_named.message
    );
    assert!(
        err_named.message.contains("boom"),
        "diagnostic should name the introducing call `boom`: {}",
        err_named.message
    );
}

#[test]
fn failure_value_counts_against_memory_limit() {
    let f = declare(
        "big_fail",
        r#"(fn ^int [] (fail "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"))"#,
    )
    .expect("big_fail declares");
    let tiny_budget = CapBudget::new(64);
    let cancel = || false;
    let limits = Limits {
        fuel: DEFAULT_FUEL,
        budget: &tiny_budget,
        cancel: &cancel,
        max_depth: 64,
        max_pipe_operators: 64,
    };
    assert_eq!(f.call(&[], &limits).result, Err(CallError::Memory));
}

#[test]
fn artifact_v3_round_trips_effects_and_ops_while_v2_rejects_but_keeps_expanded() {
    let f = declare(
        "eff_roundtrip",
        r#"(fn [x]
             (finally
               (recover (if (< x 0) (fail "neg") (if (= x 0) (fail 0) x))
                 "neg" -1)
               (+ x 1)))"#,
    )
    .expect("eff_roundtrip declares");
    let art = f.to_artifact_text();
    assert!(art.starts_with("{:version 3 "), "{art}");
    let restored = CompiledFn::from_artifact_text(&art).expect("v3 artifact round-trips");
    assert_eq!(restored.signature(), f.signature());
    assert_eq!(
        restored.signature().to_string(),
        "(int) -> int ! {fail int, fail text}"
    );
    let limits = Limits::unbounded(DEFAULT_FUEL);
    assert_eq!(
        restored.call(&[Value::Int(-3)], &limits).result,
        Ok(Value::Int(-1))
    );
    assert_eq!(
        restored.call(&[Value::Int(0)], &limits).result,
        Err(CallError::Failed(Value::Int(0)))
    );
    assert_eq!(
        restored.call(&[Value::Int(5)], &limits).result,
        Ok(Value::Int(5))
    );

    let v2 = art.replacen("{:version 3 ", "{:version 2 ", 1);
    assert_eq!(
        CompiledFn::from_artifact_text(&v2).unwrap_err(),
        ArtifactError::UnsupportedVersion(2)
    );
    assert_eq!(
        artifact_expanded_text(&v2).expect("v2 expanded text still readable"),
        f.expanded()
    );

    // Diverging Op::Fail at tail/arm positions must pass verify_chunk_stack on v3 decode.
    for (name, src, args, expected) in [
        (
            "pure_fail",
            r#"(fn ^int [] (fail "boom"))"#,
            vec![],
            Err(CallError::Failed(Value::text("boom"))),
        ),
        (
            "recover_fail",
            r#"(fn [] (recover (fail "boom") _ 0))"#,
            vec![],
            Ok(Value::Int(0)),
        ),
        (
            "finally_fail",
            r#"(fn ^int [] (finally (fail "boom") 0))"#,
            vec![],
            Err(CallError::Failed(Value::text("boom"))),
        ),
    ] {
        let compiled = declare(name, src).unwrap_or_else(|e| panic!("{name} declares: {e:?}"));
        let text = compiled.to_artifact_text();
        let decoded = CompiledFn::from_artifact_text(&text)
            .unwrap_or_else(|e| panic!("{name} v3 artifact decodes: {e:?}"));
        assert_eq!(decoded.signature(), compiled.signature());
        assert_eq!(decoded.call(&args, &limits).result, expected);
    }
}

#[test]
fn recover_compound_patterns_enforce_types_and_exhaustiveness_and_guard_multi_fail() {
    let limits = Limits::unbounded(DEFAULT_FUEL);

    // Single-fail closed row: compound patterns must unify with the failure type.
    assert!(
        declare(
            "bad_some",
            r#"(fn [] (recover (fail (some "hi")) (some x) (+ x 1)))"#
        )
        .is_err(),
        "mismatched (some x) payload type in single-fail recover must be rejected at compile time"
    );
    let bad_list_err = declare(
        "bad_list",
        r#"(fn [] (recover (fail (cons "hi" '())) (cons x _) (+ x 1)))"#,
    )
    .expect_err("mismatched list element type in single-fail recover must be rejected");
    assert!(
        bad_list_err.message.contains("text"),
        "{}",
        bad_list_err.message
    );
    assert!(
        declare(
            "bad_tuple",
            r#"(fn [] (recover (fail ["hi" 1]) [a _] (+ a 1)))"#
        )
        .is_err(),
        "mismatched tuple element type in single-fail recover must be rejected at compile time"
    );
    assert!(
        declare(
            "bad_record",
            r#"(fn [] (recover (fail {:a "hi"}) {:a x} (+ x 1)))"#
        )
        .is_err(),
        "mismatched record field type in single-fail recover must be rejected at compile time"
    );

    // Exhaustive option/list patterns remove fail E from the signature.
    let opt_exhaustive = declare(
        "opt_exh",
        "(fn [x] (recover (if (> x 0) x (fail (some 1))) (some n) n nil 0))",
    )
    .expect("exhaustive option recover declares");
    assert_eq!(opt_exhaustive.signature().to_string(), "(int) -> int");
    assert!(opt_exhaustive.signature().effects.is_pure());
    assert_eq!(
        opt_exhaustive.call(&[Value::Int(0)], &limits).result,
        Ok(Value::Int(1))
    );

    let list_exhaustive = declare(
        "list_exh",
        "(fn [x] (recover (if (> x 0) x (fail (cons 7 (cons 8 '())))) (cons h _) h '() 0))",
    )
    .expect("exhaustive list recover declares");
    assert_eq!(list_exhaustive.signature().to_string(), "(int) -> int");
    assert!(list_exhaustive.signature().effects.is_pure());
    assert_eq!(
        list_exhaustive.call(&[Value::Int(0)], &limits).result,
        Ok(Value::Int(7))
    );

    // Multi-fail with compound pattern: TypeCheck guards runtime dispatch safely.
    let multi_opt = declare(
        "multi_opt",
        r#"(fn [x]
             (recover
               (cond (< x 0) (fail (some "hi"))
                     (= x 0) (fail (some 1))
                     :else x)
               (some n) (+ n 1)))"#,
    )
    .expect("multi-fail compound recover declares");
    assert_eq!(
        multi_opt.call(&[Value::Int(0)], &limits).result,
        Ok(Value::Int(2))
    );
    assert_eq!(
        multi_opt.call(&[Value::Int(-1)], &limits).result,
        Err(CallError::Failed(Value::some(Value::text("hi"))))
    );
}

#[test]
fn failure_value_memory_limit_accounts_for_sets_and_map_keys() {
    let f_set = declare(
        "big_set_fail",
        r#"(fn ^int [] (fail #{"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}))"#,
    )
    .expect("big_set_fail declares");
    let f_map = declare(
        "big_map_fail",
        r#"(fn ^int [] (fail {"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" 1 "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb" 2}))"#,
    )
    .expect("big_map_fail declares");
    let cancel = || false;
    for f in [f_set, f_map] {
        let tiny_budget = CapBudget::new(64);
        let limits = Limits {
            fuel: DEFAULT_FUEL,
            budget: &tiny_budget,
            cancel: &cancel,
            max_depth: 64,
            max_pipe_operators: 64,
        };
        assert_eq!(f.call(&[], &limits).result, Err(CallError::Memory));
    }
}

#[cfg(feature = "modules")]
#[test]
fn recover_on_defdata_removes_exhaustively_handled_enum_and_keeps_partial() {
    use crate::{declare_module, Dialect};

    let src = r#"
        (defdata Err (NotFound text) Denied)
        (defdata Other (Timeout int))

        (def both (fn [x]
          (cond (= x 0) (fail (Err/NotFound "a"))
                (= x 1) (fail Err/Denied)
                (= x 2) (fail (Other/Timeout 5))
                :else x)))

        (def handle_all_err (fn [x]
          (recover (both x)
            (Err/NotFound _) 10
            Err/Denied 20)))

        (def handle_partial_err (fn [x]
          (recover (both x)
            (Err/NotFound _) 10)))
    "#;
    let module = declare_module(&Dialect::default(), "m", src).expect("module compiles");
    assert_eq!(
        module.get("both").unwrap().signature().to_string(),
        "(int) -> int ! {fail Err, fail Other}"
    );
    assert_eq!(
        module
            .get("handle_all_err")
            .unwrap()
            .signature()
            .to_string(),
        "(int) -> int ! {fail Other}"
    );
    assert_eq!(
        module
            .get("handle_partial_err")
            .unwrap()
            .signature()
            .to_string(),
        "(int) -> int ! {fail Err, fail Other}"
    );

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let f = module.get("handle_all_err").unwrap();
    assert_eq!(f.call(&[Value::Int(0)], &limits).result, Ok(Value::Int(10)));
    assert_eq!(f.call(&[Value::Int(1)], &limits).result, Ok(Value::Int(20)));
    assert_eq!(
        f.call(&[Value::Int(2)], &limits).result,
        Err(CallError::Failed(Value::variant(
            "Other",
            "Timeout",
            Some(Value::Int(5))
        )))
    );
}

#[cfg(feature = "macros")]
#[test]
fn standard_prelude_do_or_fail_and_try_opt_macros_work_hygienically() {
    use crate::{declare_with, Dialect};

    let dialect = Dialect::new().with_standard_prelude();
    let limits = Limits::unbounded(DEFAULT_FUEL);

    let f_do = declare_with(&dialect, "seq", "(fn [x] (do (+ x 1) (+ x 2) (+ x 3)))")
        .expect("do macro declares");
    assert_eq!(
        f_do.call(&[Value::Int(10)], &limits).result,
        Ok(Value::Int(13))
    );

    let f_or_fail = declare_with(
        &dialect,
        "unwrap_or_fail",
        r#"(fn [opt] (-> opt (or-fail "missing") (+ 1)))"#,
    )
    .expect("or-fail macro declares");
    assert_eq!(
        f_or_fail.signature().to_string(),
        "((option int)) -> int ! {fail text}"
    );
    assert_eq!(
        f_or_fail
            .call(&[Value::some(Value::Int(4))], &limits)
            .result,
        Ok(Value::Int(5))
    );
    assert_eq!(
        f_or_fail.call(&[Value::nil()], &limits).result,
        Err(CallError::Failed(Value::text("missing")))
    );

    let f_try_opt = declare_with(
        &dialect,
        "bridge_opt",
        r#"(fn [x] (some (+ (? (try-opt (if (> x 0) x (fail "neg")))) 10)))"#,
    )
    .expect("try-opt macro declares");
    assert_eq!(f_try_opt.signature().to_string(), "(int) -> int?");
    assert!(f_try_opt.signature().effects.is_pure());
    assert_eq!(
        f_try_opt.call(&[Value::Int(5)], &limits).result,
        Ok(Value::some(Value::Int(15)))
    );
    assert_eq!(
        f_try_opt.call(&[Value::Int(-1)], &limits).result,
        Ok(Value::nil())
    );
}

#[cfg(feature = "io")]
#[test]
fn journal_v2_round_trips_typed_variant_failures_and_reads_v1_string_errors() {
    use crate::Journal;

    let mut j = Journal::new();
    let err_val = Value::variant("Err", "NotFound", Some(Value::text("user-1")));
    j.push_failed("get_user", vec![Value::Int(1)], err_val.clone());
    j.push_error("legacy_cmd", vec![Value::Int(2)], "timeout");

    let text = j.to_text();
    assert!(text.starts_with("{:version 2 "), "{text}");
    let decoded = Journal::from_text(&text).expect("v2 journal round-trips");
    assert_eq!(decoded, j);
    assert_eq!(decoded.entries()[0].failed, Some(err_val));
    assert_eq!(decoded.entries()[1].failed, Some(Value::text("timeout")));
    assert_eq!(decoded.entries()[1].error, Some("timeout".to_string()));

    let v1 = r#"{:version 1 :entries [{:command "legacy_cmd" :args [2] :error "v1-boom"}]}"#;
    let decoded_v1 = Journal::from_text(v1).expect("v1 journal decodes");
    assert_eq!(decoded_v1.entries()[0].failed, Some(Value::text("v1-boom")));
    assert_eq!(decoded_v1.entries()[0].error, Some("v1-boom".to_string()));
}

#[cfg(feature = "io")]
#[test]
fn io_cache_v2_round_trips_recover_and_finally_frames_and_rejects_v1() {
    use crate::{
        declare_with, ChainLimits, CommandSig, CommandType, Dialect, IoCache, Journal, StepResult,
    };

    let dialect = Dialect::new().command(CommandSig::new(
        "ping",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let f = declare_with(
        &dialect,
        "suspend_in_recover_finally",
        r#"(fn ^(io _) [x]
             (finally
               (recover (let [v (! (ping x))]
                          (if (> v 0) v (fail "bad")))
                 "bad" 99)
               (+ x 1)))"#,
    )
    .expect("fn with recover and finally around ! declares");

    let args = [Value::Int(5)];
    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);

    let s0 = f.step_cached(&args, &journal, &mut cache, &limits);
    assert!(matches!(
        s0.result,
        Ok(StepResult::Command { index: 0, .. })
    ));

    let snap = cache.to_text();
    assert!(snap.starts_with("{:version 2 "), "{snap}");
    assert!(snap.contains(r#"["recover""#), "{snap}");
    assert!(snap.contains(r#"["finally""#), "{snap}");
    assert_eq!(
        IoCache::from_text(&snap.replacen("{:version 2 ", "{:version 1 ", 1)).unwrap_err(),
        ArtifactError::UnsupportedVersion(1)
    );

    let mut restored = IoCache::from_text(&snap).expect("v2 cache with handlers restores");
    journal.push("ping", vec![Value::Int(5)], Value::Int(-1));
    let s1 = f.step_cached(&args, &journal, &mut restored, &limits);
    assert_eq!(s1.result, Ok(StepResult::Done(Value::Int(99))));
}
