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
        tail_origin: None,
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
        tail_origin: None,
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
        tail_origin: None,
    };
    let closed = EffectRow {
        io: true,
        io_origin: None,
        fails: vec![FailEffect {
            ty: Type::Int,
            origin: None,
        }],
        tail: None,
        tail_origin: None,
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
        tail_origin: None,
    };
    let s2 = EffectRow {
        io: false,
        io_origin: None,
        fails: vec![FailEffect {
            ty: Type::Text,
            origin: None,
        }],
        tail: Some(shared),
        tail_origin: None,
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
        r#"(fn [x]
             (finally
               (recover (let [v (ping x)]
                          (if (> v 0) v (fail "bad")))
                 "bad" 99)
               (+ x 1)))"#,
    )
    .expect("fn with recover and finally around command call declares");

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

#[cfg(feature = "modules")]
#[test]
fn given_pure_defsig_when_body_fails_then_rejected_with_effect_and_call() {
    use crate::{declare_module, Dialect};

    let src = r#"
(defdata Err Bad)
(defsig id [a] -> a)
(def id (fn [x] (fail Err/Bad)))
"#;
    let err = declare_module(&Dialect::new(), "test", src).unwrap_err();
    assert!(
        err.message.contains("fail Err"),
        "expected effect name `fail Err` in diagnostic, got: {}",
        err.message
    );
    assert!(
        err.message.contains("fail"),
        "expected introducing call in diagnostic, got: {}",
        err.message
    );
}

#[cfg(all(feature = "modules", feature = "io"))]
#[test]
fn given_pure_defsig_when_body_calls_io_defsig_then_rejected_with_effect_and_call() {
    use crate::{declare_module, Dialect};

    let src = r#"
(defsig do-io [int] -> int ! #{io})
(def do-io (fn [x] x))

(defsig pure-fn [int] -> int)
(def pure-fn (fn [x] (do-io x)))
"#;
    let err = declare_module(&Dialect::new(), "test", src).unwrap_err();
    assert!(
        err.message.contains("io"),
        "expected effect name `io` in diagnostic, got: {}",
        err.message
    );
    assert!(
        err.message.contains("do-io"),
        "expected introducing call `do-io` in diagnostic, got: {}",
        err.message
    );

    let ok_src = r#"
(defsig do-io [int] -> int ! #{io})
(def do-io (fn [x] x))

(defsig io-caller [int] -> int ! #{io})
(def io-caller (fn [x] (do-io x)))
"#;
    let m = declare_module(&Dialect::new(), "test", ok_src).expect("matching ! #{io} declares");
    let f = m.functions().get("io-caller").expect("io-caller exported");
    assert!(f.signature().effects.io);
    assert_eq!(f.signature().effects.to_string(), "! {io}");
}

#[cfg(feature = "modules")]
#[test]
fn given_closed_fail_defsig_when_checked_then_accepts_listed_and_rejects_unlisted() {
    use crate::{declare_module, Dialect};

    let ok_src = r#"
(defdata ErrA A)
(defdata ErrB (B text))

(defsig only-a [int] -> int ! #{(fail ErrA)})
(def only-a (fn [x] (if (> x 0) x (fail ErrA/A))))

(defsig either [int] -> int ! #{(fail ErrB) (fail ErrA)})
(def either (fn [x] (if (> x 0) (only-a x) (fail (ErrB/B "neg")))))

(defsig subset-only [int] -> int ! #{(fail ErrA) (fail ErrB)})
(def subset-only (fn [x] (only-a x)))
"#;
    let m = declare_module(&Dialect::new(), "test", ok_src).expect("closed fail defsigs declare");
    let only_a = m.functions().get("only-a").expect("only-a exported");
    assert_eq!(only_a.signature().effects.to_string(), "! {fail ErrA}");
    let either = m.functions().get("either").expect("either exported");
    assert_eq!(
        either.signature().effects.to_string(),
        "! {fail ErrA, fail ErrB}"
    );
    let r = either
        .call(&[Value::Int(-1)], &Limits::unbounded(DEFAULT_FUEL))
        .result
        .unwrap_err();
    assert_eq!(
        r,
        CallError::Failed(Value::variant("ErrB", "B", Some(Value::text("neg"))))
    );

    let bad_src = r#"
(defdata ErrA A)
(defdata ErrB B)

(defsig only-a [int] -> int ! #{(fail ErrA)})
(def only-a (fn [x] (if (> x 0) x (fail ErrB/B))))
"#;
    let err = declare_module(&Dialect::new(), "test", bad_src).unwrap_err();
    assert!(
        err.message.contains("fail ErrB"),
        "expected `fail ErrB` in diagnostic, got: {}",
        err.message
    );
    assert!(
        err.message.contains("fail"),
        "expected introducing call in diagnostic, got: {}",
        err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_rigid_effect_row_defsig_when_checked_then_allows_polymorphic_and_rejects_secret_effects() {
    use crate::{declare_module, Dialect};

    let ok_src = r#"
(defdata Err Bad)

(defsig opt-map [(fn [a] b ! e) (option a)] -> (option b) ! e)
(def opt-map
  (fn [f opt]
    (match opt
      nil nil
      (some x) (some (f x)))))

(defsig with-err [(fn [a] b ! e) (option a)] -> (option b) ! #{(fail Err) | e})
(def with-err
  (fn [f opt]
    (match opt
      nil (fail Err/Bad)
      (some x) (some (f x)))))

(defsig pure-use [(option int)] -> (option int))
(def pure-use (fn [opt] (opt-map (fn [x] (+ x 1)) opt)))

(defsig fail-use [(option int)] -> (option int) ! #{(fail text)})
(def fail-use
  (fn [opt]
    (opt-map (fn [x] (if (> x 0) x (fail "non-pos"))) opt)))

(defsig combined-use [(option int)] -> (option int) ! #{(fail Err) (fail text)})
(def combined-use
  (fn [opt]
    (with-err (fn [x] (if (> x 0) x (fail "non-pos"))) opt)))
"#;
    let m =
        declare_module(&Dialect::new(), "test", ok_src).expect("row-polymorphic defsigs declare");
    let pure_use = m.functions().get("pure-use").expect("pure-use exported");
    assert!(pure_use.signature().effects.is_pure());
    assert_eq!(
        pure_use
            .call(
                &[Value::Option(Some(Arc::new(Value::Int(2))))],
                &Limits::unbounded(DEFAULT_FUEL)
            )
            .result,
        Ok(Value::Option(Some(Arc::new(Value::Int(3)))))
    );

    let fail_use = m.functions().get("fail-use").expect("fail-use exported");
    assert_eq!(fail_use.signature().effects.to_string(), "! {fail text}");

    let combined = m
        .functions()
        .get("combined-use")
        .expect("combined-use exported");
    assert_eq!(
        combined.signature().effects.to_string(),
        "! {fail Err, fail text}"
    );

    let secret_fail_src = r#"
(defdata OtherErr Oops)
(defsig opt-map [(fn [a] b ! e) (option a)] -> (option b) ! e)
(def opt-map
  (fn [f opt]
    (match opt
      nil (fail OtherErr/Oops)
      (some x) (some (f x)))))
"#;
    let err = declare_module(&Dialect::new(), "test", secret_fail_src).unwrap_err();
    assert!(
        err.message.contains("fail OtherErr"),
        "expected `fail OtherErr` in diagnostic, got: {}",
        err.message
    );

    let distinct_rigid_src = r#"
(defsig bad-two [(fn [int] int ! e1) (fn [int] int ! e2) int] -> int ! e1)
(def bad-two (fn [f g x] (g (f x))))
"#;
    assert!(
        declare_module(&Dialect::new(), "test", distinct_rigid_src).is_err(),
        "two distinct rigid effect row variables must not unify"
    );

    let leak_rigid_src = r#"
(defsig leak [(fn [int] int ! e) int] -> int)
(def leak (fn [f x] (f x)))
"#;
    let leak_err = declare_module(&Dialect::new(), "test", leak_rigid_src).unwrap_err();
    assert!(
        leak_err.message.contains("effect mismatch"),
        "expected effect mismatch when rigid row leaks into pure defsig, got: {}",
        leak_err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_polymorphic_recursion_with_defsig_effect_rows_when_checked_then_succeeds() {
    use crate::{declare_module, Dialect};

    let src = r#"
(defsig nest [int (fn [a] a ! e) a] -> a ! e)
(def nest
  (fn [n f x]
    (if (<= n 0)
      (f x)
      (let [[r _] (nest (- n 1) (fn [p] (let [[u v] p] [(f u) (f v)])) [x x])]
        r))))

(defsig run-pure [int] -> int)
(def run-pure (fn [x] (nest 2 (fn [v] (+ v 1)) x)))

(defsig run-fail [int] -> int ! #{(fail text)})
(def run-fail (fn [x] (nest 2 (fn [v] (if (> v 0) v (fail "neg"))) x)))
"#;
    let m = declare_module(&Dialect::new(), "test", src)
        .expect("polymorphic recursion with effect rows declares");
    let run_pure = m.functions().get("run-pure").expect("run-pure exported");
    assert!(run_pure.signature().effects.is_pure());
    assert_eq!(
        run_pure
            .call(&[Value::Int(10)], &Limits::unbounded(DEFAULT_FUEL))
            .result,
        Ok(Value::Int(11))
    );
    let run_fail = m.functions().get("run-fail").expect("run-fail exported");
    assert_eq!(run_fail.signature().effects.to_string(), "! {fail text}");
    assert_eq!(
        run_fail
            .call(&[Value::Int(-1)], &Limits::unbounded(DEFAULT_FUEL))
            .result,
        Err(CallError::Failed(Value::text("neg")))
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_malformed_defsig_effect_clauses_when_declared_then_refused_with_diagnostics() {
    use crate::{declare_module, Dialect};

    let cases = [
        (
            "value and effect var collision at top level",
            "(defsig f [e] -> e ! e)\n(def f (fn [x] x))",
        ),
        (
            "value and effect var collision in nested fn",
            "(defsig f [(fn [e] e ! e)] -> int)\n(def f (fn [g] 1))",
        ),
        (
            "type variable in fail",
            "(defsig f [a] -> a ! #{(fail a)})\n(def f (fn [x] x))",
        ),
        (
            "char in fail",
            "(defsig f [int] -> int ! #{(fail char)})\n(def f (fn [x] x))",
        ),
        (
            "fn in fail",
            "(defsig f [int] -> int ! #{(fail (fn [int] int))})\n(def f (fn [x] x))",
        ),
        (
            "open record in fail",
            "(defsig f [int] -> int ! #{(fail (open {:a int}))})\n(def f (fn [x] x))",
        ),
        (
            "bare ! io",
            "(defsig f [int] -> int ! io)\n(def f (fn [x] x))",
        ),
        (
            "duplicate fail",
            "(defsig f [int] -> int ! #{(fail text) (fail text)})\n(def f (fn [x] x))",
        ),
        (
            "multiple pipe separators",
            "(defsig f [int] -> int ! #{(fail text) | e | e2})\n(def f (fn [x] x))",
        ),
        (
            "non-lowercase row var after pipe",
            "(defsig f [int] -> int ! #{(fail text) | E})\n(def f (fn [x] x))",
        ),
        (
            "pipe not followed by symbol",
            "(defsig f [int] -> int ! #{(fail text) |})\n(def f (fn [x] x))",
        ),
        (
            "pipe followed by non-symbol",
            "(defsig f [int] -> int ! #{(fail text) | (fail int)})\n(def f (fn [x] x))",
        ),
        (
            "trailing bang with no row",
            "(defsig f [int] -> int !)\n(def f (fn [x] x))",
        ),
        (
            "list instead of set after bang",
            "(defsig f [int] -> int ! (fail text))\n(def f (fn [x] x))",
        ),
    ];
    for (label, src) in cases {
        assert!(
            declare_module(&Dialect::new(), "test", src).is_err(),
            "expected `{label}` to be refused"
        );
    }

    #[cfg(feature = "io")]
    {
        let io_cases = [(
            "duplicate io",
            "(defsig f [int] -> int ! #{io io})\n(def f (fn [x] x))",
        )];
        for (label, src) in io_cases {
            assert!(
                declare_module(&Dialect::new(), "test", src).is_err(),
                "expected `{label}` to be refused"
            );
        }
    }

    #[cfg(feature = "pipe")]
    {
        let pipe_fail = "(defsig f [int] -> int ! #{(fail (pipe int))})\n(def f (fn [x] x))";
        assert!(
            declare_module(&Dialect::new(), "test", pipe_fail).is_err(),
            "expected pipe in fail to be refused"
        );
    }
}

#[cfg(all(feature = "modules", not(feature = "io")))]
#[test]
fn given_no_io_feature_when_defsig_uses_io_effect_then_refused() {
    use crate::{declare_module, Dialect};

    let src = "(defsig f [int] -> int ! #{io})\n(def f (fn [x] x))";
    let err = declare_module(&Dialect::new(), "test", src).unwrap_err();
    assert!(
        err.message.contains("io"),
        "expected diagnostic mentioning `io` feature, got: {}",
        err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_rigid_effect_row_in_infer_when_unified_with_flexible_then_rigidity_propagates_and_cannot_escape(
) {
    let mut inf = Infer::default();
    let rigid_e = inf.fresh_rigid_effect_var(Arc::from("e"));
    let rigid_e2 = inf.fresh_rigid_effect_var(Arc::from("e2"));
    let flex_v = inf.fresh_effect_var();

    inf.unify_effect_rows(&EffectRow::open(flex_v), &EffectRow::open(rigid_e))
        .expect("flexible effect var unifies with rigid effect var");

    let fn_with_flex = Type::Fn(
        vec![Type::Int],
        Box::new(Type::Int),
        Box::new(EffectRow::open(flex_v)),
    );
    assert!(
        inf.contains_rigid_row(&fn_with_flex),
        "rigidity must propagate through flexible effect var"
    );

    assert!(
        inf.unify_effect_rows(&EffectRow::open(flex_v), &EffectRow::fail(Type::Text, None))
            .is_err(),
        "flexible var bound to rigid row must reject concrete effects"
    );
    assert!(
        inf.unify_effect_rows(&EffectRow::open(rigid_e), &EffectRow::open(rigid_e2))
            .is_err(),
        "two distinct rigid effect rows must not unify"
    );
    assert!(
        inf.unify_effect_rows(
            &EffectRow::open(rigid_e),
            &EffectRow {
                io: false,
                io_origin: None,
                fails: vec![FailEffect {
                    ty: Type::Text,
                    origin: None,
                }],
                tail: Some(rigid_e),
                tail_origin: None,
            }
        )
        .is_err(),
        "rigid effect row must not unify with itself plus extra concrete effect"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_explicit_empty_set_and_pipe_tail_and_deftype_fail_when_declared_then_accepted() {
    use crate::{declare_module, Dialect};

    let src = r#"
(deftype Msg text)
(defsig pure-set [int] -> int ! #{})
(def pure-set (fn [x] (+ x 1)))

(defsig tail-set [(fn [a] b ! #{| e}) a] -> b ! #{| e})
(def tail-set (fn [f x] (f x)))

(defsig alias-fail [int] -> int ! #{(fail Msg)})
(def alias-fail (fn [x] (if (> x 0) x (fail "bad"))))

(defsig run [int] -> int ! #{(fail Msg)})
(def run (fn [x] (tail-set alias-fail (pure-set x))))
"#;
    let m = declare_module(&Dialect::new(), "test", src)
        .expect("empty set, #{| e}, and deftype fail alias declare");
    let run = m.functions().get("run").expect("run exported");
    assert_eq!(run.signature().effects.to_string(), "! {fail text}");
    assert_eq!(
        run.call(&[Value::Int(-5)], &Limits::unbounded(DEFAULT_FUEL))
            .result,
        Err(CallError::Failed(Value::text("bad")))
    );
}

#[test]
fn given_flexible_effect_tail_in_recover_when_var_pattern_is_unconstrained_then_rejected_at_compile_time(
) {
    let err = declare(
        "unsound_hof",
        r#"(fn []
             (let [h (fn [f] (recover (let [_ (f)] nil) e (some e)))]
               (match (h (fn [] (fail "oops")))
                 (some n) (+ n 1)
                 nil 0)))"#,
    )
    .expect_err("unconstrained recover var on flexible effect tail must be rejected");
    assert!(
        err.message.contains("ambiguous failure variable pattern"),
        "expected ambiguity diagnostic, got: {}",
        err.message
    );
}

#[cfg(feature = "io")]
#[test]
fn given_io_only_command_in_recover_when_var_pattern_is_used_then_type_checked_and_never_unsound() {
    use crate::{declare_with, ChainLimits, CommandSig, CommandType, Dialect, Journal};

    let dialect = Dialect::new().command(CommandSig::new("cmd", vec![], CommandType::unit()));

    let err = declare_with(
        &dialect,
        "unsound_io_var",
        r#"(fn []
             (match (recover (let [_ (cmd)] nil) e (some e))
               (some n) (+ n 1)
               nil 0))"#,
    )
    .expect_err("io-only recover var defaults to text and must not unify with int");
    assert!(
        err.message.contains("text") || err.message.contains("int"),
        "expected text/int type mismatch, got: {}",
        err.message
    );

    let int_rec = declare_with(
        &dialect,
        "typed_io_int_recover",
        r#"(fn []
             (recover (let [_ (cmd)] 0) e (+ e 1)))"#,
    )
    .expect("concrete int recover var on io-only command declares with runtime type guard");
    let mut journal = Journal::new();
    journal.push_error("cmd", vec![], "boom");
    let step = int_rec.step(&[], &journal, &ChainLimits::unbounded(DEFAULT_FUEL));
    assert_eq!(
        step.result,
        Err(CallError::Failed(Value::text("boom"))),
        "runtime type check must prevent text failure from binding as int"
    );
}
