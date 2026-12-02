use crate::{
    declare, declare_with, ArtifactError, BoundaryType, Budget, BudgetExceeded, CallError,
    CompiledFn, Dialect, Limits, SourceLimits, Value,
};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

fn function(name: &str, source: &str) -> CompiledFn {
    match declare(name, source) {
        Ok(f) => f,
        Err(d) => panic!("{}", d.render(name, source)),
    }
}

#[test]
fn given_a_declared_function_when_called_then_it_returns_the_value_and_the_fuel_spent() {
    let f = function("add", "(fn [a b] (+ a b))");
    let out = f.call(&[Value::Int(2), Value::Int(3)], &Limits::unbounded(1_000));
    assert_eq!(out.result.unwrap(), Value::Int(5));
    assert!(out.fuel_used > 0 && out.fuel_used < 20, "{}", out.fuel_used);
}

#[test]
fn given_the_wrong_number_of_arguments_when_called_then_the_error_is_arity() {
    let f = function("add", "(fn [a b] (+ a b))");
    let out = f.call(&[Value::Int(2)], &Limits::unbounded(1_000));
    assert!(matches!(
        out.result,
        Err(CallError::Arity {
            expected: 2,
            found: 1
        })
    ));
}

#[test]
fn given_an_argument_of_the_wrong_type_when_called_then_the_error_names_the_position() {
    let f = function("add", "(fn [a b] (+ a b))");
    let out = f.call(
        &[Value::Int(2), Value::text("x")],
        &Limits::unbounded(1_000),
    );
    match out.result {
        Err(CallError::ArgType {
            index,
            expected,
            found,
        }) => {
            assert_eq!(index, 1);
            assert_eq!(expected, BoundaryType::Int);
            assert_eq!(found, "text");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn given_an_optional_result_when_called_then_a_plain_value_comes_back_as_some() {
    let f = function(
        "nick",
        r#"(fn [first last] (if (= last "") nil (str first "." last)))"#,
    );
    let limits = Limits::unbounded(1_000);
    let hit = f.call(&[Value::text("ada"), Value::text("l")], &limits);
    assert_eq!(hit.result.unwrap(), Value::some(Value::text("ada.l")));
    let miss = f.call(&[Value::text("ada"), Value::text("")], &limits);
    assert_eq!(miss.result.unwrap(), Value::nil());
}

#[test]
fn given_a_body_that_never_terminates_when_called_then_it_returns_within_its_fuel() {
    let f = function("spin", "(fn ^int [^int n] (spin n))");
    let out = f.call(&[Value::Int(1)], &Limits::unbounded(50_000));
    assert!(matches!(out.result, Err(CallError::Fuel)));
    assert_eq!(out.fuel_used, 50_000);
}

#[test]
fn given_unbounded_non_tail_recursion_when_called_then_depth_stops_it_without_a_stack_overflow() {
    let f = function("deep", "(fn ^int [^int n] (+ 1 (deep n)))");
    let out = f.call(&[Value::Int(1)], &Limits::unbounded(10_000_000));
    match out.result {
        Err(CallError::Body { reason, .. }) => assert_eq!(reason, "recursion too deep"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn given_unbounded_recursion_on_a_one_mebibyte_stack_when_called_then_the_depth_limit_holds() {
    let handle = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(|| {
            let f = function("deep", "(fn ^int [^int n] (+ 1 (deep n)))");
            f.call(&[Value::Int(1)], &Limits::unbounded(10_000_000))
                .result
        })
        .unwrap();
    assert!(matches!(
        handle.join().unwrap(),
        Err(CallError::Body { .. })
    ));
}

#[test]
fn given_a_cancel_check_that_turns_true_when_called_then_the_call_stops_within_10000_steps() {
    let f = function("spin", "(fn ^int [^int n] (spin n))");
    let polls = Cell::new(0u32);
    let cancel = || {
        polls.set(polls.get() + 1);
        polls.get() >= 2
    };
    let limits = Limits::unbounded(10_000_000).with_cancel(&cancel);
    let out = f.call(&[Value::Int(1)], &limits);
    assert!(matches!(out.result, Err(CallError::Cancelled)));
    assert_eq!(polls.get(), 2);
    assert!(out.fuel_used <= 20_000, "{}", out.fuel_used);
}

#[test]
fn given_a_short_call_when_called_then_the_cancel_check_is_not_polled() {
    let f = function("add", "(fn [a b] (+ a b))");
    let polls = Cell::new(0u32);
    let cancel = || {
        polls.set(polls.get() + 1);
        false
    };
    let limits = Limits::unbounded(1_000).with_cancel(&cancel);
    f.call(&[Value::Int(1), Value::Int(2)], &limits);
    assert_eq!(polls.get(), 0);
}

#[test]
fn given_100000_calls_of_one_function_when_run_then_the_reader_is_never_entered() {
    let f = function("add", "(fn [a b] (+ a b))");
    let before = crate::lower::reads_on_this_thread();
    let limits = Limits::unbounded(1_000);
    let mut sum = 0;
    for i in 0..100_000i64 {
        match f.call(&[Value::Int(i), Value::Int(1)], &limits).result {
            Ok(Value::Int(n)) => sum += n,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(sum, 100_000 * 99_999 / 2 + 100_000);
    assert_eq!(crate::lower::reads_on_this_thread(), before);
}

#[test]
fn given_declaring_a_function_when_counted_then_the_reader_ran_once() {
    let before = crate::lower::reads_on_this_thread();
    function("add", "(fn [a b] (+ a b))");
    assert_eq!(crate::lower::reads_on_this_thread(), before + 1);
}

#[derive(Default)]
struct Meter {
    live: AtomicUsize,
    peak: AtomicUsize,
    cap: Option<usize>,
}

impl Budget for Meter {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        let live = self.live.fetch_add(bytes, Ordering::SeqCst) + bytes;
        match self.cap {
            Some(cap) if live > cap => {
                self.live.fetch_sub(bytes, Ordering::SeqCst);
                Err(BudgetExceeded)
            }
            _ => {
                self.peak.fetch_max(live, Ordering::SeqCst);
                Ok(())
            }
        }
    }

    fn release(&self, bytes: usize) {
        self.live.fetch_sub(bytes, Ordering::SeqCst);
    }
}

#[test]
fn given_a_call_that_builds_values_when_it_returns_then_every_charge_is_released() {
    let f = function("rev", "(fn [s] (str (reverse (chars s))))");
    let meter = Meter::default();
    let limits = Limits::unbounded(100_000).with_budget(&meter);
    let out = f.call(&[Value::text("hello world")], &limits);
    assert_eq!(out.result.unwrap(), Value::text("dlrow olleh"));
    assert!(meter.peak.load(Ordering::SeqCst) > 0);
    assert_eq!(meter.live.load(Ordering::SeqCst), 0);
}

#[test]
fn given_a_text_that_doubles_in_a_loop_when_the_budget_is_small_then_the_call_fails_on_memory() {
    let f = function(
        "grow",
        "(fn [^text s ^int n] (if (= n 0) s (grow (str s s) (- n 1))))",
    );
    let meter = Meter {
        cap: Some(4_096),
        ..Meter::default()
    };
    let limits = Limits::unbounded(1_000_000).with_budget(&meter);
    let out = f.call(&[Value::text("abcdefgh"), Value::Int(40)], &limits);
    assert!(matches!(out.result, Err(CallError::Memory)));
    assert_eq!(meter.live.load(Ordering::SeqCst), 0);
}

#[test]
fn given_a_compiled_function_when_shared_then_it_is_send_and_sync() {
    fn check<T: Send + Sync>() {}
    check::<CompiledFn>();
    check::<Value>();
}

#[test]
fn given_a_plain_function_when_expanded_then_redeclaring_keeps_signature_and_result() {
    let f = function("add", "(fn ^float [^float x] (+ x 1.0))");
    let expanded = f.expanded();
    let again = function("add", expanded);
    assert_eq!(again.signature(), f.signature());
    assert_eq!(again.expanded(), expanded);
    let limits = Limits::unbounded(1_000);
    assert_eq!(
        again.call(&[Value::Float(2.5)], &limits).result,
        f.call(&[Value::Float(2.5)], &limits).result
    );
}

#[test]
fn given_custom_source_limits_on_dialect_when_declared_then_byte_and_nesting_caps_are_enforced() {
    let small_bytes = Dialect::new().with_source_limits(SourceLimits {
        max_bytes: 20,
        max_nesting: 100,
        ..SourceLimits::default()
    });
    let err_bytes = declare_with(&small_bytes, "f", "(fn [x] (+ x 123456789))").unwrap_err();
    assert!(
        err_bytes.message.contains("larger than 20 bytes"),
        "{}",
        err_bytes.message
    );

    let shallow_nest = Dialect::new().with_source_limits(SourceLimits {
        max_bytes: 65_536,
        max_nesting: 3,
        ..SourceLimits::default()
    });
    let err_nest = declare_with(&shallow_nest, "f", "(fn [x] (+ 1 (+ 2 (+ 3 x))))").unwrap_err();
    assert!(
        err_nest.message.contains("more than 3 levels deep"),
        "{}",
        err_nest.message
    );
}

#[test]
fn given_custom_max_depth_on_limits_when_called_then_recursion_stops_at_configured_depth() {
    let f = function(
        "sum_down",
        "(fn ^int [^int n] (if (<= n 0) 0 (+ 1 (sum_down (- n 1)))))",
    );
    let ok_out = f.call(
        &[Value::Int(5)],
        &Limits::unbounded(100_000).with_max_depth(10),
    );
    assert_eq!(ok_out.result.unwrap(), Value::Int(5));

    let deep_out = f.call(
        &[Value::Int(12)],
        &Limits::unbounded(100_000).with_max_depth(5),
    );
    match deep_out.result {
        Err(CallError::Body { reason, .. }) => assert_eq!(reason, "recursion too deep"),
        other => panic!("expected recursion too deep, got {other:?}"),
    }
}

#[test]
fn artifact_round_trip_preserves_signature_closures_and_recursion_without_recompiling() {
    let f = function(
        "dash_and_count",
        r"(fn [s]
            (let [prefix '(\> \space)
                  mapped (map (fn [c] (if (= c \space) \- c)) (chars s))]
              (str (fold (fn [c acc] (cons c acc)) mapped (reverse prefix)))))",
    );
    let text = f.to_artifact_text();
    let before_reads = crate::lower::reads_on_this_thread();
    let restored = CompiledFn::from_artifact_text(&text).expect("valid bytecode artifact");
    assert_eq!(crate::lower::reads_on_this_thread(), before_reads);
    assert_eq!(restored.name(), f.name());
    assert_eq!(restored.signature(), f.signature());
    assert_eq!(restored.expanded(), f.expanded());

    let limits = Limits::unbounded(100_000);
    let args = [Value::text("a b c")];
    assert_eq!(
        restored.call(&args, &limits).result.unwrap(),
        Value::text("> a-b-c")
    );
    assert_eq!(
        CompiledFn::from_artifact_text("{:version 99}").unwrap_err(),
        ArtifactError::UnsupportedVersion(99)
    );

    let corpus_v1 = include_str!("../tests/corpus/artifacts/v1/tier.klisp");
    let tier = CompiledFn::from_artifact_text(corpus_v1).expect("v1 artifact corpus loads");
    assert_eq!(tier.signature().to_string(), "(int) -> text");
    assert_eq!(
        tier.call(&[Value::Int(95)], &limits).result.unwrap(),
        Value::text("gold")
    );
    assert_eq!(
        tier.call(&[Value::Int(60)], &limits).result.unwrap(),
        Value::text("silver")
    );
    assert_eq!(
        tier.call(&[Value::Int(10)], &limits).result.unwrap(),
        Value::text("bronze")
    );
}

#[test]
fn given_tampered_bytecode_artifacts_when_decoded_then_verifier_rejects_each_without_panicking() {
    let base = function("f", "(fn [x] (if (> x 0) (+ x 1) 0))").to_artifact_text();

    let bad_slot = base.replace(r#"["load_local" 0]"#, r#"["load_local" 99]"#);
    assert!(matches!(
        CompiledFn::from_artifact_text(&bad_slot),
        Err(ArtifactError::InvalidFormat(msg)) if msg.contains("local slot out of bounds")
    ));

    let bad_move_slot = base.replace(r#"["move_local" 0]"#, r#"["move_local" 99]"#);
    assert_ne!(bad_move_slot, base, "expected move_local in artifact");
    assert!(matches!(
        CompiledFn::from_artifact_text(&bad_move_slot),
        Err(ArtifactError::InvalidFormat(msg)) if msg.contains("local slot out of bounds")
    ));

    let dead_cap_fn = function("f", r#"(fn [x] (let [f (fn [y] (+ x y))] (f 1)))"#);
    let dead_cap_art = dead_cap_fn.to_artifact_text();
    assert!(
        dead_cap_art.contains(r#"["closure_move""#),
        "expected closure_move for dead captured local, got: {dead_cap_art}"
    );
    let decoded = CompiledFn::from_artifact_text(&dead_cap_art).unwrap();
    let limits = Limits::unbounded(100_000);
    assert_eq!(
        decoded.call(&[Value::Int(41)], &limits).result.unwrap(),
        Value::Int(42)
    );

    let live_cap_fn = function("g", r#"(fn [x] (let [f (fn [y] (+ x y))] (+ (f 1) x)))"#);
    assert_eq!(
        live_cap_fn.call(&[Value::Int(10)], &limits).result.unwrap(),
        Value::Int(21)
    );

    let const_col_fn = function(
        "h",
        r##"(fn [k] (if (contains #{"a" "b"} k) (get_or {"a" 10 "b" 20} k 0) (:x {:x 99})))"##,
    );
    let const_col_art = const_col_fn.to_artifact_text();
    assert!(
        const_col_art.contains(r#"["const""#),
        "expected hoisted const op in artifact, got: {const_col_art}"
    );
    let const_col_dec = CompiledFn::from_artifact_text(&const_col_art).unwrap();
    assert_eq!(
        const_col_dec
            .call(&[Value::text("b")], &limits)
            .result
            .unwrap(),
        Value::Int(20)
    );
    assert_eq!(
        const_col_dec
            .call(&[Value::text("z")], &limits)
            .result
            .unwrap(),
        Value::Int(99)
    );

    assert!(
        base.contains(r#"["call_builtin" ">" 2]"#),
        "expected fused call_builtin in artifact, got: {base}"
    );
    assert!(
        base.contains(r#"["tail_call_builtin" "+" 2]"#),
        "expected fused tail_call_builtin in artifact, got: {base}"
    );
    let base_dec = CompiledFn::from_artifact_text(&base).unwrap();
    assert_eq!(
        base_dec.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::Int(6)
    );
    assert_eq!(
        base_dec.call(&[Value::Int(-1)], &limits).result.unwrap(),
        Value::Int(0)
    );

    let folded_fn = function("fold_c", "(fn [x] (+ x (if true (* 6 7) (/ 1 0))))");
    let folded_art = folded_fn.to_artifact_text();
    assert!(
        folded_art.contains(r#"["int" 42]"#),
        "expected constant-folded 42 in artifact, got: {folded_art}"
    );
    assert!(
        !folded_art.contains("jfalse") && !folded_art.contains(r#""*""#),
        "expected dead branch and constant op eliminated, got: {folded_art}"
    );
    assert_eq!(
        folded_fn.call(&[Value::Int(8)], &limits).result.unwrap(),
        Value::Int(50)
    );

    let div_zero = function("dz", "(fn [] (/ 1 0))");
    assert!(div_zero.call(&[], &limits).result.is_err());

    let bad_jump = base.replace(r#"["jfalse" "#, r#"["jfalse" 999"#);
    assert!(matches!(
        CompiledFn::from_artifact_text(&bad_jump),
        Err(ArtifactError::InvalidFormat(msg)) if msg.contains("jump target out of bounds")
    ));

    let bad_entry = base.replace(":entry_chunk 0", ":entry_chunk 7");
    assert!(matches!(
        CompiledFn::from_artifact_text(&bad_entry),
        Err(ArtifactError::InvalidFormat(msg)) if msg.contains("entry_chunk out of bounds")
    ));

    let bad_global = base.replace(r#"["int" 1]"#, r#"["load_global" 42]"#);
    assert!(matches!(
        CompiledFn::from_artifact_text(&bad_global),
        Err(ArtifactError::InvalidFormat(msg)) if msg.contains("global chunk id out of bounds")
    ));

    let bad_closure = base.replace(r#"["int" 1]"#, r#"["closure" 99 [0]]"#);
    assert!(matches!(
        CompiledFn::from_artifact_text(&bad_closure),
        Err(ArtifactError::InvalidFormat(msg)) if msg.contains("closure chunk id out of bounds")
    ));

    let bad_stack_underflow = base.replace(r#"["int" 1]"#, r#"["call" 5]"#);
    assert!(matches!(
        CompiledFn::from_artifact_text(&bad_stack_underflow),
        Err(ArtifactError::InvalidFormat(msg)) if msg.contains("stack underflow")
    ));
}

proptest::proptest! {
    #[test]
    fn artifact_round_trip_proptest(a in -1000i64..1000, b in -1000i64..1000, k in 1i64..50) {
        let src = format!(
            r#"(fn [x y]
                 (let [m {{{a} "hit" {b} "alt"}}
                       s #{{{a} {b}}}]
                   (if (contains s (+ x {k}))
                     (get_or m x "miss")
                     (match (car (cons y '()))
                       nil "empty"
                       (some v) (if (= v {b}) "matched" "other")))))"#
        );
        let f = function("prop_fn", &src);
        let text = f.to_artifact_text();
        let restored = CompiledFn::from_artifact_text(&text).expect("proptest artifact parses");
        let limits = Limits::unbounded(50_000);
        let args = [Value::Int(a), Value::Int(b)];
        proptest::prop_assert_eq!(
            f.call(&args, &limits).result,
            restored.call(&args, &limits).result
        );
    }
}

#[test]
fn tuple_eval_and_patterns_fst_snd_let_and_equality() {
    let limits = Limits::unbounded(10_000);

    let f_fst = function("f_fst", r#"(fn [^int x] (fst [x "hi"]))"#);
    assert_eq!(
        f_fst.call(&[Value::Int(10)], &limits).result.unwrap(),
        Value::Int(10)
    );

    let f_snd = function("f_snd", r#"(fn [^int x] (snd [x "hi"]))"#);
    assert_eq!(
        f_snd.call(&[Value::Int(10)], &limits).result.unwrap(),
        Value::text("hi")
    );

    let f_let = function(
        "f_let",
        r#"(fn [x]
             (let [[a b c] [(+ x 1) "two" true]]
               (if c (str b ":" (if (= a 2) "two" "other")) "no")))"#,
    );
    assert_eq!(
        f_let.call(&[Value::Int(1)], &limits).result.unwrap(),
        Value::text("two:two")
    );

    let f_nested = function(
        "f_nested",
        "(fn [z] (let [[[x y] w] [[10 20] z]] (+ (+ x y) w)))",
    );
    assert_eq!(
        f_nested.call(&[Value::Int(30)], &limits).result.unwrap(),
        Value::Int(60)
    );

    let f_eq = function(
        "f_eq",
        r#"(fn [x] (and (= [x "a" [true 1]] [1 "a" [true 1]])
                        (!= [x "a"] [2 "a"])))"#,
    );
    assert_eq!(
        f_eq.call(&[Value::Int(1)], &limits).result.unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        f_eq.call(&[Value::Int(2)], &limits).result.unwrap(),
        Value::Bool(false)
    );
}

#[test]
fn tuple_eval_and_patterns_match_and_artifact_round_trip() {
    let limits = Limits::unbounded(50_000);
    let f = function(
        "step_pairs",
        r#"(fn [n]
             (let [items (cons [1 "one"] (cons [2 "two"] '()))
                   opt (if (> n 0) (some [n "pos"]) nil)]
               (match opt
                 nil "none"
                 (some [0 _]) "zero"
                 (some [x tag])
                   (match items
                     (cons [k v] _) (if (= x k) v (str tag ":" v))
                     '() tag))))"#,
    );
    assert_eq!(
        f.call(&[Value::Int(0)], &limits).result.unwrap(),
        Value::text("none")
    );
    assert_eq!(
        f.call(&[Value::Int(1)], &limits).result.unwrap(),
        Value::text("one")
    );
    assert_eq!(
        f.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::text("pos:one")
    );

    let text = f.to_artifact_text();
    let restored = CompiledFn::from_artifact_text(&text).expect("valid tuple artifact");
    assert_eq!(restored.signature(), f.signature());
    assert_eq!(restored.expanded(), f.expanded());
    for arg in [-1, 0, 1, 2, 5] {
        assert_eq!(
            restored.call(&[Value::Int(arg)], &limits).result,
            f.call(&[Value::Int(arg)], &limits).result
        );
    }

    let redeclared = function("step_pairs", f.expanded());
    assert_eq!(
        redeclared.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::text("pos:one")
    );
}

#[test]
fn tuple_eval_and_patterns_memory_budget_accounting() {
    let f = function(
        "build_tuples",
        r#"(fn [n]
             (let [t1 [n "a" true [1 2 3] [4 5 6] [7 8 9]]
                   t2 [t1 t1 t1 [10 20 30] [40 50 60]]]
               (+ (fst [n "done"]) 1)))"#,
    );
    let meter = Meter {
        cap: Some(128),
        ..Meter::default()
    };
    let limits = Limits::unbounded(100_000).with_budget(&meter);
    let out = f.call(&[Value::Int(1)], &limits);
    assert!(matches!(out.result, Err(CallError::Memory)));
    assert_eq!(meter.live.load(Ordering::SeqCst), 0);
}

#[test]
fn given_partial_on_builtin_when_called_then_it_fixes_leading_arguments() {
    let f = function(
        "sub10",
        r#"(fn [x]
             (let [from10 (partial - 10)
                   xs (map (partial + 1) '(1 2 3))]
               (+ (from10 x) (fold + 0 xs))))"#,
    );
    let out = f.call(&[Value::Int(3)], &Limits::unbounded(10_000));
    assert_eq!(out.result.unwrap(), Value::Int(16));
}

#[test]
fn given_partial_on_closure_and_nested_partial_when_called_then_argument_order_is_preserved() {
    let f = function(
        "pack",
        r#"(fn [x]
             (let [combine (fn [a b c d] (+ (* a 1000) (+ (* b 100) (+ (* c 10) d))))
                   p2 (partial combine 1 2)
                   p_nested (partial (partial combine 1) 2)
                   apply_deferred (fn [g a b xs] (map (partial (partial g a) b) xs))
                   three (fn [a b c] (+ (* a 100) (+ (* b 10) c)))]
               (+ (+ (p2 3 x) (p_nested 3 x))
                  (fold + 0 (apply_deferred three 1 2 '(3 4))))))"#,
    );
    let out = f.call(&[Value::Int(4)], &Limits::unbounded(10_000));
    assert_eq!(out.result.unwrap(), Value::Int(1234 + 1234 + 123 + 124));
}

#[test]
fn given_partial_on_self_recursive_function_when_called_then_it_evaluates() {
    let f = function(
        "sum_from",
        r#"(fn ^int [^int step ^int n]
             (if (<= n 0)
               0
               (let [next (partial sum_from step)]
                 (+ n (next (- n step))))))"#,
    );
    let out = f.call(&[Value::Int(2), Value::Int(6)], &Limits::unbounded(10_000));
    assert_eq!(out.result.unwrap(), Value::Int(12));
}

#[test]
fn given_partial_on_variadic_map_builtins_when_called_then_canonical_arity_works() {
    let f = function(
        "map_ops",
        r#"(fn [v]
             (let [base {"a" 1 "b" 2}
                   put (partial assoc base)
                   put_c (partial assoc base "c")
                   drop_from (partial dissoc base)
                   merge_into (partial merge base)
                   m1 (put "c" v)
                   m2 (put_c v)
                   m3 (drop_from "a")
                   m4 (merge_into {"b" v})]
               (+ (+ (get_or m1 "c" 0) (get_or m2 "c" 0))
                  (+ (get_or m3 "a" 10) (get_or m4 "b" 0)))))"#,
    );
    let out = f.call(&[Value::Int(7)], &Limits::unbounded(10_000));
    assert_eq!(out.result.unwrap(), Value::Int(7 + 7 + 10 + 7));
}

#[test]
fn given_partial_inside_lambda_capturing_outer_locals_when_called_then_captures_are_preserved() {
    let f = function(
        "make_adder",
        r#"(fn [base]
             (let [combine (fn [a b c] (+ a (+ b c)))
                   factory (fn [mid] (partial combine base mid))
                   p (factory 20)]
               (p 3)))"#,
    );
    let out = f.call(&[Value::Int(100)], &Limits::unbounded(10_000));
    assert_eq!(out.result.unwrap(), Value::Int(123));
}

#[test]
fn given_shadowed_partial_binding_when_called_then_it_invokes_the_local_binding() {
    let f = function(
        "shadowed",
        r#"(fn [x]
             (let [call_param (fn [partial] (partial x))
                   local_let (let [partial (fn [a] (+ a 10))] (partial x))]
               (+ (call_param (fn [n] (* n 2))) local_let)))"#,
    );
    let out = f.call(&[Value::Int(5)], &Limits::unbounded(10_000));
    assert_eq!(out.result.unwrap(), Value::Int(25));
}

#[test]
fn given_partial_with_failing_bound_argument_when_never_called_then_it_fails_eagerly() {
    let f = function(
        "eager_err",
        r#"(fn [d]
             (let [p (partial + (/ 1 d))]
               42))"#,
    );
    let ok = f.call(&[Value::Int(1)], &Limits::unbounded(10_000));
    assert_eq!(ok.result.unwrap(), Value::Int(42));
    let err = f.call(&[Value::Int(0)], &Limits::unbounded(10_000));
    assert!(matches!(
        err.result,
        Err(CallError::Body { ref reason, .. }) if reason == "division by zero"
    ));
}

#[test]
fn given_partial_with_expensive_bound_argument_when_called_repeatedly_then_bound_arg_runs_once() {
    let once = function(
        "once",
        r#"(fn [n]
             (let [work (loop [i n acc 0]
                          (if (= i 0) acc (recur (- i 1) (+ acc i))))
                   p (partial + work)]
               (p 1)))"#,
    );
    let ten_times = function(
        "ten_times",
        r#"(fn [n]
             (let [p (partial + (loop [i n acc 0]
                                  (if (= i 0) acc (recur (- i 1) (+ acc i)))))]
               (loop [k 10 acc 0]
                 (if (= k 0) acc (recur (- k 1) (+ acc (p 1)))))))"#,
    );
    let limits = Limits::unbounded(1_000_000);
    let out_once = once.call(&[Value::Int(500)], &limits);
    let out_ten = ten_times.call(&[Value::Int(500)], &limits);
    assert_eq!(out_once.result.unwrap(), Value::Int(125_251));
    assert_eq!(out_ten.result.unwrap(), Value::Int(1_252_510));
    assert!(
        out_ten.fuel_used < out_once.fuel_used * 2,
        "bound argument should be evaluated once: once={}, ten={}",
        out_once.fuel_used,
        out_ten.fuel_used
    );
}

#[test]
fn given_partial_in_tail_position_when_iterated_past_max_depth_then_stack_does_not_grow() {
    let f = function(
        "tail_partial",
        r#"(fn ^int [^int n ^int acc]
             (if (= n 0)
               acc
               ((partial tail_partial (- n 1)) (+ acc 1))))"#,
    );
    let out = f.call(
        &[Value::Int(2_000), Value::Int(0)],
        &Limits::unbounded(1_000_000),
    );
    assert_eq!(out.result.unwrap(), Value::Int(2_000));
}

#[test]
fn given_partial_closures_when_budget_is_small_then_memory_error_is_returned_and_released() {
    let f = function(
        "many_partials",
        r#"(fn [n]
             (let [combine (fn [a b c d] (+ a (+ b (+ c d))))]
               (loop [i n last (partial combine 1 2 3)]
                 (if (= i 0)
                   (last 0)
                   (recur (- i 1) (partial combine i 2 3))))))"#,
    );
    let meter = Meter {
        cap: Some(512),
        ..Meter::default()
    };
    let limits = Limits::unbounded(1_000_000).with_budget(&meter);
    let out = f.call(&[Value::Int(200)], &limits);
    assert!(matches!(out.result, Err(CallError::Memory)));
    assert_eq!(meter.live.load(Ordering::SeqCst), 0);
}

#[test]
fn given_partial_in_update_callback_when_called_then_map_entry_is_updated_and_artifact_round_trips()
{
    let f = function(
        "bump_entry",
        r#"(fn [^text k ^int delta]
             (let [m (update {"a" 10 "b" 20} k (partial + delta))]
               (get_or m k -1)))"#,
    );
    let limits = Limits::unbounded(10_000);
    assert_eq!(
        f.call(&[Value::text("a"), Value::Int(5)], &limits)
            .result
            .unwrap(),
        Value::Int(15)
    );
    assert_eq!(
        f.call(&[Value::text("missing"), Value::Int(5)], &limits)
            .result
            .unwrap(),
        Value::Int(-1)
    );

    let expanded = f.expanded();
    assert!(expanded.contains("(partial + delta)"), "got: {expanded}");
    let redeclared = function("bump_entry", expanded);
    assert_eq!(redeclared.signature(), f.signature());
    assert_eq!(redeclared.expanded(), expanded);
    assert_eq!(
        redeclared
            .call(&[Value::text("b"), Value::Int(7)], &limits)
            .result
            .unwrap(),
        Value::Int(27)
    );

    let artifact_text = f.to_artifact_text();
    let restored = CompiledFn::from_artifact_text(&artifact_text).unwrap();
    assert_eq!(restored.signature(), f.signature());
    assert_eq!(restored.expanded(), expanded);
    assert_eq!(
        restored
            .call(&[Value::text("a"), Value::Int(9)], &limits)
            .result
            .unwrap(),
        Value::Int(19)
    );
}

#[test]
fn given_records_accessors_assoc_and_update_when_called_then_values_and_artifact_round_trip() {
    let f = function(
        "record_pipeline",
        r#"(fn [^int base]
             (let [users '({:name "ada" :age 30 :active true}
                           {:name "lin" :age 17 :active false}
                           {:name "grace" :age 40 :active true})
                   active (filter :active users)
                   ages (map :age active)
                   total (fold (fn [x acc] (+ x acc)) 0 ages)
                   u {:name "ada" :age base :tag "init"}
                   u2 (assoc u :age (+ base 1) :tag "updated")
                   u3 (update u2 :age (fn [a] (+ a total)))
                   bonus (cond
                           (= (:tag u3) "updated") 5
                           :else 0)]
               (+ (:age u3) bonus)))"#,
    );
    let limits = Limits::unbounded(50_000);
    assert_eq!(
        f.call(&[Value::Int(10)], &limits).result.unwrap(),
        Value::Int(86)
    );

    let artifact_text = f.to_artifact_text();
    let restored = CompiledFn::from_artifact_text(&artifact_text).unwrap();
    assert_eq!(restored.signature(), f.signature());
    assert_eq!(
        restored.call(&[Value::Int(10)], &limits).result.unwrap(),
        Value::Int(86)
    );
}

#[test]
fn given_lambdas_capturing_locals_in_record_ops_when_called_then_captures_are_preserved() {
    let f = function(
        "record_captures",
        r#"(fn [^int x ^int y]
             (let [mk (fn [z] {:a x :b (+ y z)})
                   bump (fn [r] (assoc r :a (+ x 1)))
                   inc_b (fn [r] (update r :b (fn [v] (+ v y))))
                   get_sum (fn [r] (+ (:a r) (:b r)))]
               (get_sum (inc_b (bump (mk 3))))))"#,
    );
    let out = f.call(&[Value::Int(10), Value::Int(4)], &Limits::unbounded(10_000));
    assert_eq!(out.result.unwrap(), Value::Int(22));
}

#[test]
fn given_shadowed_assoc_and_update_when_called_with_keyword_then_local_binding_wins() {
    let f = function(
        "shadow_rec_ops",
        r#"(fn [^int n]
             (let [assoc (fn [r f v] (+ (f r) v))
                   update (fn [r f g] (g (f r)))
                   r {:age n}]
               (+ (assoc r :age 5) (update r :age (fn [a] (* a 2))))))"#,
    );
    let out = f.call(&[Value::Int(10)], &Limits::unbounded(10_000));
    assert_eq!(out.result.unwrap(), Value::Int(35));
}

#[test]
fn given_record_allocations_and_updates_when_budget_is_small_then_memory_error_is_returned() {
    let alloc_fn = function(
        "alloc_records",
        r#"(fn [^int n]
             (loop [i n acc '()]
               (if (= i 0)
                 (fold (fn [_ n] (+ n 1)) 0 acc)
                 (recur (- i 1) (cons {:id i :label "item"} acc)))))"#,
    );
    let meter = Meter {
        cap: Some(256),
        ..Meter::default()
    };
    let limits = Limits::unbounded(100_000).with_budget(&meter);
    let out = alloc_fn.call(&[Value::Int(100)], &limits);
    assert!(matches!(out.result, Err(CallError::Memory)));
    assert_eq!(meter.live.load(Ordering::SeqCst), 0);

    let update_fn = function(
        "update_records",
        r#"(fn [^int n]
             (loop [i n r {:a 1 :b 2 :c 3 :d 4} acc '()]
               (if (= i 0)
                 (fold (fn [_ n] (+ n 1)) 0 acc)
                 (let [r2 (assoc r :a i)]
                   (recur (- i 1) r2 (cons r2 acc))))))"#,
    );
    let meter2 = Meter {
        cap: Some(256),
        ..Meter::default()
    };
    let limits2 = Limits::unbounded(100_000).with_budget(&meter2);
    let out2 = update_fn.call(&[Value::Int(100)], &limits2);
    assert!(matches!(out2.result, Err(CallError::Memory)));
    assert_eq!(meter2.live.load(Ordering::SeqCst), 0);
}

#[test]
fn given_record_destructuring_across_forms_when_called_then_values_and_artifact_round_trip() {
    let f = function(
        "rec_destruct_all",
        r#"(fn [^int n]
             (let [u {:name "ada" :age n :meta {:bonus 5 :ok true}}
                   {:keys [age] :meta {:keys [bonus] :ok flag}} u
                   adult? (fn [{:keys [age]}] (>= age 18))
                   sum_to (fn [{:keys [k acc]}]
                            (if (= k 0)
                              acc
                              (recur {:k (- k 1) :acc (+ acc k)})))
                   loop_sum (loop [{:keys [i total]} {:i 4 :total 0}]
                              (if (= i 0)
                                total
                                (recur {:i (- i 1) :total (+ total i)})))
                   matched (match {:user u :tag (if (adult? u) (some "adult") nil)}
                             {:user {:age 0} :tag _} 0
                             {:user {:name "ada" :age a} :tag (some "adult")} (+ a 100)
                             {:user {:keys [age]} :tag nil} age
                             _ -1)]
               (if flag
                 (+ (+ matched bonus) (+ (sum_to {:k 3 :acc 0}) loop_sum))
                 0)))"#,
    );
    let limits = Limits::unbounded(50_000);
    assert_eq!(
        f.call(&[Value::Int(20)], &limits).result.unwrap(),
        Value::Int(141)
    );
    assert_eq!(
        f.call(&[Value::Int(10)], &limits).result.unwrap(),
        Value::Int(31)
    );
    assert_eq!(
        f.call(&[Value::Int(0)], &limits).result.unwrap(),
        Value::Int(21)
    );

    let artifact_text = f.to_artifact_text();
    let restored = CompiledFn::from_artifact_text(&artifact_text).unwrap();
    assert_eq!(restored.signature(), f.signature());
    assert_eq!(
        restored.call(&[Value::Int(20)], &limits).result.unwrap(),
        Value::Int(141)
    );
    assert_eq!(
        restored.call(&[Value::Int(10)], &limits).result.unwrap(),
        Value::Int(31)
    );
}

#[test]
fn given_record_pattern_binding_shadowing_and_captures_when_called_then_scoping_is_accurate() {
    let f = function(
        "rec_pat_scope",
        r#"(fn [^int base]
             (let [{:keys [assoc offset]} {:assoc (fn [r k v] (+ (k r) v)) :offset base}
                   add_off (fn [{:keys [x]}] (+ x offset))
                   r {:x 10}]
               (+ (assoc r :x 3) (add_off r))))"#,
    );
    let out = f.call(&[Value::Int(7)], &Limits::unbounded(10_000));
    assert_eq!(out.result.unwrap(), Value::Int(30));
}
