use crate::{
    declare, declare_with, BatchCallOutcome, BatchRowError, BoundaryType, Budget, BudgetExceeded,
    CallError, ChainLimits, CommandSig, CommandType, CompiledFn, Dialect, Journal, Limits,
    StepResult, Value,
};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

fn function(name: &str, source: &str) -> CompiledFn {
    match declare(name, source) {
        Ok(f) => f,
        Err(d) => panic!("{}", d.render(name, source)),
    }
}

fn io_dialect() -> Dialect {
    Dialect::new().command(CommandSig::new(
        "io/ping",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ))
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

fn assert_call_matches_step(f: &CompiledFn, args: &[Value], limits: &Limits<'_>) {
    let call_out = f.call(args, limits);
    let step_out = f.step(args, &Journal::new(), &ChainLimits::new(*limits));
    let expected = match step_out.result {
        Ok(StepResult::Done(v)) => Ok(v),
        Ok(StepResult::Command { .. }) | Ok(StepResult::Pipe { .. }) => Err(CallError::Body {
            reason: "IO function must be run with step".to_string(),
            pos: crate::Pos::default(),
            source: None,
        }),
        Err(e) => Err(e),
    };
    assert_eq!(call_out.result, expected);
    assert_eq!(call_out.fuel_used, step_out.fuel_used);
}

#[test]
fn given_pure_function_when_called_then_result_and_fuel_match_step() {
    let f = function("calc", "(fn [a b] (+ (* a 2) b))");
    assert_call_matches_step(
        &f,
        &[Value::Int(7), Value::Int(5)],
        &Limits::unbounded(1_000),
    );
}

#[test]
fn given_pure_optional_function_when_called_then_some_and_nil_match_step() {
    let f = function("opt", r#"(fn [x] (if (= x 0) nil (+ x 10)))"#);
    let limits = Limits::unbounded(1_000);
    assert_call_matches_step(&f, &[Value::Int(3)], &limits);
    assert_call_matches_step(&f, &[Value::Int(0)], &limits);
}

#[test]
fn given_pure_lazy_return_when_called_then_forced_value_and_fuel_match_step() {
    let f = function("lazy_ret", "(fn [n] ['(+ n 1) '(+ n 2)])");
    assert_call_matches_step(&f, &[Value::Int(10)], &Limits::unbounded(5_000));
}

#[test]
fn given_pure_function_errors_when_called_then_every_error_variant_matches_step() {
    let add = function("add", "(fn [a b] (+ a b))");
    let limits = Limits::unbounded(1_000);
    assert_call_matches_step(&add, &[Value::Int(1)], &limits);
    assert_call_matches_step(&add, &[Value::Int(1), Value::text("x")], &limits);

    let spin = function("spin", "(fn ^int [^int n] (spin n))");
    assert_call_matches_step(&spin, &[Value::Int(1)], &Limits::unbounded(5_000));

    let grow = function(
        "grow",
        "(fn [^text s ^int n] (if (= n 0) s (grow (str s s) (- n 1))))",
    );
    let meter = Meter {
        cap: Some(2_048),
        ..Meter::default()
    };
    let mem_limits = Limits::unbounded(100_000).with_budget(&meter);
    let call_mem = grow.call(&[Value::text("abcd"), Value::Int(20)], &mem_limits);
    assert_eq!(call_mem.result, Err(CallError::Memory));
    assert_eq!(meter.live.load(Ordering::SeqCst), 0);

    let polls = Cell::new(0u32);
    let cancel = || {
        polls.set(polls.get() + 1);
        polls.get() >= 2
    };
    let cancel_limits = Limits::unbounded(1_000_000).with_cancel(&cancel);
    let call_cancel = spin.call(&[Value::Int(1)], &cancel_limits);
    assert_eq!(call_cancel.result, Err(CallError::Cancelled));

    let fail_fn = function("boom", r#"(fn [x] (if (= x 0) (fail "boom") x))"#);
    assert_call_matches_step(&fail_fn, &[Value::Int(0)], &limits);

    let div_fn = function("div", "(fn [a b] (/ a b))");
    assert_call_matches_step(&div_fn, &[Value::Int(1), Value::Int(0)], &limits);
}

#[test]
fn given_io_function_when_called_then_rejected_immediately_with_zero_fuel() {
    let dialect = io_dialect();
    let f = declare_with(&dialect, "maybe_io", "(fn [x] (if (= x 0) 42 (io/ping x)))").unwrap();
    let limits = Limits::unbounded(1_000);
    for arg in [0, 7] {
        let out = f.call(&[Value::Int(arg)], &limits);
        assert_eq!(out.fuel_used, 0);
        match out.result {
            Err(CallError::Body { ref reason, .. }) => {
                assert_eq!(reason, "IO function must be run with step");
            }
            other => panic!("expected IO body error, got {other:?}"),
        }
    }
}

#[test]
fn given_empty_batch_when_call_batch_then_returns_empty_vec_with_zero_fuel() {
    let f = function("inc", "(fn [x] (+ x 1))");
    let rows: Vec<[Value; 1]> = Vec::new();
    let out: BatchCallOutcome = f.call_batch(&rows, &Limits::unbounded(1_000));
    assert_eq!(out.result, Ok(Vec::new()));
    assert_eq!(out.total_fuel_used, 0);
}

#[test]
fn given_250_rows_when_call_batch_then_results_and_total_fuel_match_single_calls() {
    let f = function("opt_inc", "(fn [x] (if (= x 0) nil (+ x 1)))");
    let limits = Limits::unbounded(1_000);
    let rows: Vec<[Value; 1]> = (0..250i64).map(|i| [Value::Int(i)]).collect();

    let mut expected_vals = Vec::with_capacity(rows.len());
    let mut expected_fuel = 0u64;
    for row in &rows {
        let single = f.call(row, &limits);
        expected_vals.push(single.result.unwrap());
        expected_fuel += single.fuel_used;
    }

    let batch = f.call_batch(&rows, &limits);
    assert_eq!(batch.result, Ok(expected_vals));
    assert_eq!(batch.total_fuel_used, expected_fuel);
}

#[test]
fn given_failing_row_mid_batch_when_call_batch_then_stops_fail_fast_at_row_k() {
    let limits = Limits::unbounded(2_000);

    let add = function("add", "(fn [a b] (+ a b))");
    let single_fuel = add.call(&[Value::Int(1), Value::Int(2)], &limits).fuel_used;

    let arg_type_rows = vec![
        vec![Value::Int(1), Value::Int(2)],
        vec![Value::Int(3), Value::Int(4)],
        vec![Value::Int(5), Value::text("bad")],
        vec![Value::Int(7), Value::Int(8)],
    ];
    let out = add.call_batch(&arg_type_rows, &limits);
    assert_eq!(
        out.result,
        Err(BatchRowError {
            row: 2,
            error: CallError::ArgType {
                index: 1,
                expected: BoundaryType::Int,
                found: "text",
            },
        })
    );
    assert_eq!(out.total_fuel_used, single_fuel * 2);

    let arity_rows = vec![vec![Value::Int(1), Value::Int(2)], vec![Value::Int(3)]];
    let out_arity = add.call_batch(&arity_rows, &limits);
    assert_eq!(
        out_arity.result,
        Err(BatchRowError {
            row: 1,
            error: CallError::Arity {
                expected: 2,
                found: 1,
            },
        })
    );
    assert_eq!(out_arity.total_fuel_used, single_fuel);

    let spin_if = function("spin_if", "(fn ^int [^int n] (if (= n 0) 1 (spin_if n)))");
    let ok_fuel = spin_if.call(&[Value::Int(0)], &limits).fuel_used;
    let fuel_rows = [[Value::Int(0)], [Value::Int(1)], [Value::Int(0)]];
    let out_fuel = spin_if.call_batch(&fuel_rows, &limits);
    assert_eq!(
        out_fuel.result,
        Err(BatchRowError {
            row: 1,
            error: CallError::Fuel,
        })
    );
    assert_eq!(out_fuel.total_fuel_used, ok_fuel + limits.fuel);

    let grow = function(
        "grow",
        "(fn [^text s ^int n] (if (= n 0) s (grow (str s s) (- n 1))))",
    );
    let meter = Meter {
        cap: Some(2_048),
        ..Meter::default()
    };
    let mem_limits = Limits::unbounded(100_000).with_budget(&meter);
    let mem_rows = [
        [Value::text("ab"), Value::Int(2)],
        [Value::text("ab"), Value::Int(20)],
        [Value::text("ab"), Value::Int(1)],
    ];
    let out_mem = grow.call_batch(&mem_rows, &mem_limits);
    assert_eq!(
        out_mem.result,
        Err(BatchRowError {
            row: 1,
            error: CallError::Memory,
        })
    );
    assert_eq!(meter.live.load(Ordering::SeqCst), 0);

    let fail_fn = function("boom", r#"(fn [x] (if (= x 2) (fail "bad") x))"#);
    let fail_rows = [[Value::Int(0)], [Value::Int(1)], [Value::Int(2)]];
    let out_fail = fail_fn.call_batch(&fail_rows, &limits);
    assert_eq!(
        out_fail.result,
        Err(BatchRowError {
            row: 2,
            error: CallError::Failed(Value::text("bad")),
        })
    );

    let div_fn = function("div", "(fn [a b] (/ a b))");
    let div_rows = [
        [Value::Int(10), Value::Int(2)],
        [Value::Int(10), Value::Int(0)],
        [Value::Int(10), Value::Int(5)],
    ];
    let out_div = div_fn.call_batch(&div_rows, &limits);
    match out_div.result {
        Err(BatchRowError {
            row: 1,
            error: CallError::Body { .. },
        }) => {}
        other => panic!("expected Body error at row 1, got {other:?}"),
    }
}

#[test]
fn given_expensive_rows_when_call_batch_then_fuel_resets_per_row() {
    let countdown = function(
        "countdown",
        "(fn ^int [^int n] (if (<= n 0) 0 (countdown (- n 1))))",
    );
    let single_fuel = countdown
        .call(&[Value::Int(100)], &Limits::unbounded(100_000))
        .fuel_used;
    let per_row_limit = (single_fuel * 5) / 4;
    assert!(single_fuel * 2 > per_row_limit);

    let rows = [[Value::Int(100)], [Value::Int(100)], [Value::Int(100)]];
    let out = countdown.call_batch(&rows, &Limits::unbounded(per_row_limit));
    assert_eq!(
        out.result,
        Ok(vec![Value::Int(0), Value::Int(0), Value::Int(0)])
    );
    assert_eq!(out.total_fuel_used, single_fuel * 3);
}

#[test]
fn given_allocating_rows_when_call_batch_then_budget_releases_between_rows() {
    let grow = function(
        "grow",
        "(fn [^text s ^int n] (if (= n 0) s (grow (str s s) (- n 1))))",
    );
    let probe = Meter::default();
    let probe_limits = Limits::unbounded(100_000).with_budget(&probe);
    let one = grow.call(&[Value::text("abcdefgh"), Value::Int(5)], &probe_limits);
    assert!(one.result.is_ok());
    let single_peak = probe.peak.load(Ordering::SeqCst);
    assert!(single_peak > 0);
    assert_eq!(probe.live.load(Ordering::SeqCst), 0);

    let meter = Meter {
        cap: Some(single_peak + 256),
        ..Meter::default()
    };
    let limits = Limits::unbounded(100_000).with_budget(&meter);
    let rows: Vec<[Value; 2]> = (0..100)
        .map(|_| [Value::text("abcdefgh"), Value::Int(5)])
        .collect();
    let out = grow.call_batch(&rows, &limits);
    assert_eq!(out.result.unwrap().len(), 100);
    assert_eq!(meter.live.load(Ordering::SeqCst), 0);
}

#[test]
fn given_cancel_triggering_mid_batch_when_call_batch_then_stops_before_next_row() {
    let inc = function("inc", "(fn [x] (+ x 1))");
    let single_fuel = inc
        .call(&[Value::Int(1)], &Limits::unbounded(1_000))
        .fuel_used;
    let checks = Cell::new(0usize);
    let cancel = || {
        let n = checks.get();
        checks.set(n + 1);
        n >= 3
    };
    let limits = Limits::unbounded(1_000).with_cancel(&cancel);
    let rows = [
        [Value::Int(0)],
        [Value::Int(1)],
        [Value::Int(2)],
        [Value::Int(3)],
        [Value::Int(4)],
    ];
    let out = inc.call_batch(&rows, &limits);
    assert_eq!(
        out.result,
        Err(BatchRowError {
            row: 3,
            error: CallError::Cancelled,
        })
    );
    assert_eq!(out.total_fuel_used, single_fuel * 3);
}

#[test]
fn given_io_function_when_call_batch_then_rejected_immediately_at_row_zero() {
    let dialect = io_dialect();
    let f = declare_with(&dialect, "maybe_io", "(fn [x] (if (= x 0) 42 (io/ping x)))").unwrap();
    let limits = Limits::unbounded(1_000);
    let rows = [[Value::Int(0)], [Value::Int(1)]];
    let out = f.call_batch(&rows, &limits);
    assert_eq!(
        out.result,
        Err(BatchRowError {
            row: 0,
            error: CallError::Body {
                reason: "IO function must be run with step".to_string(),
                pos: crate::Pos::default(),
                source: None,
            },
        })
    );
    assert_eq!(out.total_fuel_used, 0);
}

#[test]
fn given_mixed_ok_and_error_rows_when_call_batch_all_then_later_rows_succeed_with_fresh_limits() {
    let f = function(
        "mixed",
        r#"(fn ^int [^int n]
             (if (= n -1)
               (fail "neg")
               (if (= n -2)
                 (/ 1 0)
                 (if (= n -3)
                   (mixed -3)
                   (if (<= n 0)
                     100
                     (+ 1 (mixed (- n 1))))))))"#,
    );
    let probe_fuel = f
        .call(&[Value::Int(40)], &Limits::unbounded(100_000))
        .fuel_used;
    let per_row_fuel = (probe_fuel * 5) / 4;
    let meter = Meter::default();
    let limits = Limits::unbounded(per_row_fuel).with_budget(&meter);

    let rows: Vec<Vec<Value>> = vec![
        vec![Value::Int(40)],
        vec![Value::text("wrong")],
        vec![],
        vec![Value::Int(-1)],
        vec![Value::Int(-2)],
        vec![Value::Int(-3)],
        vec![Value::Int(40)],
    ];
    let outcomes = f.call_batch_all(&rows, &limits);
    assert_eq!(outcomes.len(), rows.len());
    assert_eq!(outcomes[0].result, Ok(Value::Int(140)));
    assert_eq!(outcomes[0].fuel_used, probe_fuel);
    assert!(matches!(outcomes[1].result, Err(CallError::ArgType { .. })));
    assert_eq!(outcomes[1].fuel_used, 0);
    assert!(matches!(outcomes[2].result, Err(CallError::Arity { .. })));
    assert_eq!(outcomes[2].fuel_used, 0);
    assert_eq!(
        outcomes[3].result,
        Err(CallError::Failed(Value::text("neg")))
    );
    assert!(matches!(outcomes[4].result, Err(CallError::Body { .. })));
    assert_eq!(outcomes[5].result, Err(CallError::Fuel));
    assert_eq!(outcomes[5].fuel_used, per_row_fuel);
    assert_eq!(outcomes[6].result, Ok(Value::Int(140)));
    assert_eq!(outcomes[6].fuel_used, probe_fuel);
    assert_eq!(meter.live.load(Ordering::SeqCst), 0);
}

#[test]
fn given_memory_error_row_when_call_batch_all_then_next_row_succeeds_and_budget_is_balanced() {
    let grow = function(
        "grow",
        "(fn [^text s ^int n] (if (= n 0) s (grow (str s s) (- n 1))))",
    );
    let meter = Meter {
        cap: Some(2_048),
        ..Meter::default()
    };
    let limits = Limits::unbounded(100_000).with_budget(&meter);
    let rows = [
        [Value::text("ab"), Value::Int(20)],
        [Value::text("ab"), Value::Int(2)],
    ];
    let outcomes = grow.call_batch_all(&rows, &limits);
    assert_eq!(outcomes.len(), 2);
    assert_eq!(outcomes[0].result, Err(CallError::Memory));
    assert_eq!(outcomes[1].result, Ok(Value::text("abababab")));
    assert_eq!(meter.live.load(Ordering::SeqCst), 0);
}

#[test]
fn given_io_function_when_call_batch_all_then_returns_io_error_for_every_row() {
    let dialect = io_dialect();
    let f = declare_with(&dialect, "ping", "(fn [x] (io/ping x))").unwrap();
    let rows = [[Value::Int(1)], [Value::Int(2)], [Value::Int(3)]];
    let outcomes = f.call_batch_all(&rows, &Limits::unbounded(1_000));
    assert_eq!(outcomes.len(), 3);
    for out in outcomes {
        assert_eq!(
            out.result,
            Err(CallError::Body {
                reason: "IO function must be run with step".to_string(),
                pos: crate::Pos::default(),
                source: None,
            })
        );
        assert_eq!(out.fuel_used, 0);
    }

    let empty: Vec<[Value; 1]> = Vec::new();
    assert!(f
        .call_batch_all(&empty, &Limits::unbounded(1_000))
        .is_empty());
}

#[test]
fn given_cancel_mid_batch_when_call_batch_all_then_subsequent_rows_return_cancelled() {
    let inc = function("inc", "(fn [x] (+ x 1))");
    let checks = Cell::new(0usize);
    let cancel = || {
        let n = checks.get();
        checks.set(n + 1);
        n >= 2
    };
    let limits = Limits::unbounded(1_000).with_cancel(&cancel);
    let rows = [
        [Value::Int(10)],
        [Value::Int(20)],
        [Value::Int(30)],
        [Value::Int(40)],
    ];
    let outcomes = inc.call_batch_all(&rows, &limits);
    assert_eq!(outcomes.len(), 4);
    assert_eq!(outcomes[0].result, Ok(Value::Int(11)));
    assert_eq!(outcomes[1].result, Ok(Value::Int(21)));
    assert_eq!(outcomes[2].result, Err(CallError::Cancelled));
    assert_eq!(outcomes[2].fuel_used, 0);
    assert_eq!(outcomes[3].result, Err(CallError::Cancelled));
    assert_eq!(outcomes[3].fuel_used, 0);
}

#[test]
fn given_dyn_and_match_function_when_called_then_stays_on_fast_path_and_matches_step() {
    let f = function(
        "dyn_nav",
        r#"(fn [^dyn doc]
             (if (= (dyn/kind doc) "object")
               (match (dyn/get doc "items")
                 nil 0
                 (some items)
                   (match (dyn/at items 1)
                     nil 0
                     (some item)
                       (match (dyn/get item "id")
                         nil 0
                         (some _) 1)))
               0))"#,
    );
    let doc = Value::dyn_val(
        crate::DynVal::from_json(r#"{"items":[{"id":10},{"id":20}]}"#).expect("parse json"),
    );
    let limits = Limits::unbounded(10_000);
    let before = crate::eval::batch_fast_path_bailouts();
    let out = f.call(std::slice::from_ref(&doc), &limits);
    let after = crate::eval::batch_fast_path_bailouts();
    assert_eq!(out.result, Ok(Value::Int(1)));
    assert_eq!(
        after, before,
        "dyn/kind, dyn/get, dyn/at, and match should stay on fast path"
    );
    assert_call_matches_step(&f, &[doc], &limits);
}

#[test]
fn given_o1_builtins_when_called_then_stay_on_fast_path_and_match_step() {
    let f = function(
        "o1_ops",
        r#"(fn [^bytes bs ^(list int) xs]
             (let [n (bytes/len bs)
                   b (match (bytes/get bs 0) nil 0 (some v) v)
                   ys (cons (+ n b) (cdr xs))
                   opt (some ys)
                   r1 (ok opt)
                   r2 (err "bad")]
               (match r1
                 (ok (some [h & _])) (match r2 (err _) h _ 0)
                 _ 0)))"#,
    );
    let args = [
        Value::bytes(vec![65, 66, 67]),
        Value::list(vec![Value::Int(1), Value::Int(2)]),
    ];
    let limits = Limits::unbounded(10_000);
    let before = crate::eval::batch_fast_path_bailouts();
    let out = f.call(&args, &limits);
    let after = crate::eval::batch_fast_path_bailouts();
    assert_eq!(out.result, Ok(Value::Int(68)));
    assert_eq!(
        after, before,
        "bytes/len, bytes/get, cdr, cons, some, ok, err, and match should stay on fast path"
    );
    assert_call_matches_step(&f, &args, &limits);
}

#[test]
fn given_lazy_args_to_o1_builtins_and_match_when_called_then_force_and_match_step() {
    let f = function(
        "lazy_o1",
        r#"(fn [^dyn doc ^bytes bs ^(list int) xs]
             (let [ld 'doc
                   lb 'bs
                   lx 'xs
                   _ (some '(/ 1 0))
                   _ (ok '(/ 1 0))
                   _ (err '(/ 1 0))
                   n (bytes/len lb)
                   b (match (bytes/get lb 0) nil 0 (some v) v)
                   ys (cons n (cdr lx))
                   k (dyn/kind ld)
                   g (match (dyn/get ld "k") nil 0 (some _) 1)]
               (+ (+ n b) (+ g (if (= k "object") (match ys [h & _] h [] 0) 0)))))"#,
    );
    let args = [
        Value::dyn_val(crate::DynVal::from_json(r#"{"k":1}"#).expect("parse json")),
        Value::bytes(vec![10, 20]),
        Value::list(vec![Value::Int(5), Value::Int(6)]),
    ];
    let limits = Limits::unbounded(10_000);
    assert_call_matches_step(&f, &args, &limits);
}
