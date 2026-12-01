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
