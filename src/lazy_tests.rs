use crate::{
    declare, declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, CompiledFn, Dialect,
    IoCache, Journal, Key, Limits, StepResult, Value,
};
use std::collections::BTreeMap;
use std::sync::Arc;

fn compile(source: &str) -> CompiledFn {
    match declare("lazy_test", source) {
        Ok(f) => f,
        Err(d) => panic!("{}", d.render("lazy_test", source)),
    }
}

fn call_val(source: &str, args: &[Value]) -> Value {
    let f = compile(source);
    let out = f.call(args, &Limits::unbounded(50_000));
    out.result.unwrap_or_else(|e| panic!("call failed: {e:?}"))
}

#[test]
fn given_unused_lazy_in_if_when_called_then_not_evaluated() {
    let v = call_val("(fn [] (if false '(/ 1 0) 42))", &[]);
    assert_eq!(v, Value::Int(42));
}

#[test]
fn given_unused_lazy_in_non_forcing_positions_when_called_then_not_evaluated() {
    assert_eq!(call_val("(fn [] (let [x '(/ 1 0)] 7))", &[]), Value::Int(7));
    assert_eq!(
        call_val("(fn [] (let [k (fn [a b] b)] (k '(/ 1 0) 9)))", &[]),
        Value::Int(9)
    );
    assert_eq!(
        call_val(
            "(fn [] (let [xs ['(/ 1 0) 10]] (match xs [_ y] y _ 0)))",
            &[]
        ),
        Value::Int(10)
    );
    assert_eq!(
        call_val("(fn [] (let [t (tuple '(/ 1 0) 11)] (snd t)))", &[]),
        Value::Int(11)
    );
    assert_eq!(
        call_val("(fn [] (let [r {:bad '(/ 1 0) :good 12}] (:good r)))", &[]),
        Value::Int(12)
    );
    assert_eq!(
        call_val(
            "(fn [] (let [m (hmap \"bad\" '(/ 1 0) \"good\" 13)] (get-or m \"good\" 0)))",
            &[]
        ),
        Value::Int(13)
    );
    assert_eq!(
        call_val(
            "(fn [] (let [o (some '(/ 1 0))] (if (is-nil o) 0 14)))",
            &[]
        ),
        Value::Int(14)
    );
}

#[test]
fn given_lazy_expr_forced_twice_when_called_then_memoizes_and_saves_fuel() {
    let once_fn = compile(
        "(fn [n] (let [x '(loop [i n acc 0] (if (= i 0) acc (recur (- i 1) (+ acc i))))] x))",
    );
    let twice_fn = compile(
        "(fn [n] (let [x '(loop [i n acc 0] (if (= i 0) acc (recur (- i 1) (+ acc i))))] (+ x x)))",
    );
    let eager_twice_fn = compile(
        "(fn [n] (let [work (fn [] (loop [i n acc 0] (if (= i 0) acc (recur (- i 1) (+ acc i)))))] (+ (work) (work))))",
    );
    let lim = Limits::unbounded(500_000);
    let once = once_fn.call(&[Value::Int(200)], &lim);
    let twice = twice_fn.call(&[Value::Int(200)], &lim);
    let eager_twice = eager_twice_fn.call(&[Value::Int(200)], &lim);

    assert_eq!(once.result.unwrap(), Value::Int(20100));
    assert_eq!(twice.result.unwrap(), Value::Int(40200));
    assert_eq!(eager_twice.result.unwrap(), Value::Int(40200));
    assert!(
        twice.fuel_used < eager_twice.fuel_used * 3 / 4,
        "expected memoized twice ({}) to use far less fuel than recomputed twice ({})",
        twice.fuel_used,
        eager_twice.fuel_used
    );
    assert!(
        twice.fuel_used - once.fuel_used < 50,
        "second force should be O(1), diff was {}",
        twice.fuel_used.saturating_sub(once.fuel_used)
    );
}

#[test]
fn given_nested_lazy_in_structural_eq_when_compared_then_forces_iteratively() {
    assert_eq!(
        call_val("(fn [] (= ['(+ 1 2)] [3]))", &[]),
        Value::Bool(true)
    );
    assert_eq!(
        call_val("(fn [] (= {:a '(+ 1 2)} {:a 3}))", &[]),
        Value::Bool(true)
    );
    assert_eq!(
        call_val("(fn [] (!= ['(+ 1 2)] [4]))", &[]),
        Value::Bool(true)
    );
    assert_eq!(
        call_val("(fn [] (= (tuple '(+ 1 1) 'true) (tuple 2 true)))", &[]),
        Value::Bool(true)
    );
    assert_eq!(
        call_val("(fn [] (= (some '(+ 1 2)) (some 3)))", &[]),
        Value::Bool(true)
    );
}

#[test]
fn given_lazy_map_and_set_keys_when_converted_then_forces_keys() {
    let m = call_val("(fn [] (hmap '(+ 1 1) \"two\"))", &[]);
    assert_eq!(m, Value::map([(Key::Int(2), Value::text("two"))]));
    assert_eq!(
        call_val(
            "(fn [] (get-or (hmap '(+ 1 1) \"two\") '(+ 1 1) \"miss\"))",
            &[]
        ),
        Value::text("two")
    );
    assert_eq!(
        call_val(
            "(fn [] (contains (set/from-list ['(+ 1 1) '(+ 2 2)]) '(+ 1 1)))",
            &[]
        ),
        Value::Bool(true)
    );
}

#[test]
fn given_lazy_in_strict_ops_when_called_then_forces_transparently() {
    assert_eq!(call_val("(fn [] (if 'true 1 2))", &[]), Value::Int(1));
    assert_eq!(call_val("(fn [] (not 'false))", &[]), Value::Bool(true));
    assert_eq!(
        call_val("(fn [] (+ '(+ 1 2) '(* 3 4)))", &[]),
        Value::Int(15)
    );
    assert_eq!(
        call_val("(fn [] (let [r '{:x '(+ 4 5)}] (:x r)))", &[]),
        Value::Int(9)
    );
    assert_eq!(
        call_val("(fn [] (let [f '(fn [x] (+ x 1))] (f 41)))", &[]),
        Value::Int(42)
    );
    assert_eq!(
        call_val("(fn [] (match ['(+ 1 2) '(/ 1 0)] [3 _] 99 _ 0))", &[]),
        Value::Int(99)
    );
    assert_eq!(
        call_val("(fn [] (str ['\\a '\\b]))", &[]),
        Value::text("ab")
    );
    assert_eq!(
        call_val(
            "(fn [] (get-or (from-entries ['(tuple '(+ 1 1) '(/ 1 0)) '(tuple 3 30)]) 3 0))",
            &[]
        ),
        Value::Int(30)
    );
}

#[test]
fn given_io_or_fail_inside_lazy_when_declared_then_rejected_at_compile_time() {
    let dialect = Dialect::new().command(CommandSig::new(
        "ping",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let io_err = declare_with(&dialect, "lazy_io", "(fn [] '(ping 1))")
        .expect_err("io inside lazy must be rejected");
    let io_msg = io_err.render("lazy_io", "(fn [] '(ping 1))");
    assert!(
        io_msg.contains("effect") || io_msg.contains("pure"),
        "unexpected io error: {io_msg}"
    );

    let fail_err = declare("lazy_fail", "(fn [] '(fail \"boom\"))")
        .expect_err("fail inside lazy must be rejected");
    let fail_msg = fail_err.render("lazy_fail", "(fn [] '(fail \"boom\"))");
    assert!(
        fail_msg.contains("effect") || fail_msg.contains("pure"),
        "unexpected fail error: {fail_msg}"
    );
}

#[test]
fn given_nested_lazy_returned_to_host_when_called_then_deep_forced() {
    let f = compile("(fn [] (tuple '(+ 1 2) {:a '(+ 3 4) :b (some '(+ 5 6))}))");
    let v = f.call(&[], &Limits::unbounded(10_000)).result.unwrap();
    let expected_rec = Value::record(BTreeMap::from([
        (Arc::from("a"), Value::Int(7)),
        (Arc::from("b"), Value::some(Value::Int(11))),
    ]));
    let expected = Value::tuple(vec![Value::Int(3), expected_rec]);
    assert_eq!(v, expected);

    let step_out = f.step(
        &[],
        &Journal::new(),
        &ChainLimits::new(Limits::unbounded(10_000)),
    );
    assert_eq!(step_out.result.unwrap(), StepResult::Done(expected.clone()));

    let mut cache = IoCache::new();
    let cached_out = f.step_cached(
        &[],
        &Journal::new(),
        &mut cache,
        &ChainLimits::new(Limits::unbounded(10_000)),
    );
    assert_eq!(cached_out.result.unwrap(), StepResult::Done(expected));
}

#[test]
fn given_lazy_arg_to_host_command_when_stepped_then_deep_forced() {
    let dialect = Dialect::new().command(CommandSig::new(
        "send",
        vec![CommandType::list(CommandType::Scalar(BoundaryType::Int))],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let f = declare_with(&dialect, "lazy_cmd", "(fn [] (send ['(+ 1 2) '(+ 3 4)]))").unwrap();
    let out = f.step(
        &[],
        &Journal::new(),
        &ChainLimits::new(Limits::unbounded(10_000)),
    );
    match out.result.unwrap() {
        StepResult::Command { command, .. } => {
            assert_eq!(command.name, "send");
            assert_eq!(
                command.args,
                vec![Value::list(vec![Value::Int(3), Value::Int(7)])]
            );
        }
        other => panic!("expected Command, got {other:?}"),
    }
}

#[test]
fn given_lazy_in_pipe_boundary_when_applied_then_deep_forced() {
    let f = compile("(fn [] (pipe/map (pipe/from-list [1]) (fn [x] ['(+ x 1)])))");
    let lim = Limits::unbounded(10_000);
    let pipe_val = f.call(&[], &lim).result.unwrap();
    let Value::Pipe(ref pipe) = pipe_val else {
        panic!("expected Pipe");
    };
    let Some(crate::PipeStage::Map(cb)) = pipe.0.stages().next() else {
        panic!("expected PipeStage::Map");
    };
    let applied = f.apply_func(cb, &[Value::Int(41)], &lim).result.unwrap();
    assert_eq!(applied, Value::list(vec![Value::Int(42)]));

    let stepped = f
        .step_func(
            cb,
            &[Value::Int(41)],
            &Journal::new(),
            &ChainLimits::new(lim),
        )
        .result
        .unwrap();
    assert_eq!(stepped, StepResult::Done(Value::list(vec![Value::Int(42)])));
}

#[test]
fn given_lazy_artifact_when_round_tripped_then_executes_identically() {
    let f = compile("(fn [x] (let [y '(+ x 10)] (+ y y)))");
    let text = f.to_artifact_text();
    let restored = CompiledFn::from_artifact_text(&text).expect("decode artifact");
    let out = restored
        .call(&[Value::Int(5)], &Limits::unbounded(10_000))
        .result
        .unwrap();
    assert_eq!(out, Value::Int(30));
}

#[test]
fn given_deep_chained_lazy_thunks_when_forced_on_small_stack_then_no_overflow() {
    let handle = std::thread::Builder::new()
        .name("deep-lazy-force".to_string())
        .stack_size(512 * 1024)
        .spawn(|| {
            let f =
                compile("(fn [n] (loop [i n acc '0] (if (= i 0) (+ acc 1) (recur (- i 1) 'acc))))");
            let mut limits = Limits::unbounded(5_000_000);
            limits.max_depth = 20_000;
            let out = f.call(&[Value::Int(6_000)], &limits);
            assert_eq!(out.result.unwrap(), Value::Int(1));
        })
        .expect("spawn deep-lazy-force thread");
    handle.join().expect("deep-lazy-force thread panicked");
}

#[test]
fn given_deep_nested_lazy_values_when_dropped_on_small_stack_then_no_overflow() {
    use crate::value::{Callable, Func, LazyVal};

    let handle = std::thread::Builder::new()
        .name("deep-lazy-drop".to_string())
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut val = Value::Int(0);
            for _ in 0..10_000 {
                val = Value::Lazy(LazyVal::new(Func(Callable::Closure {
                    chunk_id: 0,
                    captures: crate::value::Captures::new(vec![val]),
                })));
            }
            drop(val);
        })
        .expect("spawn deep-lazy-drop thread");
    handle.join().expect("deep-lazy-drop thread panicked");
}

#[test]
fn given_self_referential_lazy_cell_when_forced_then_returns_cyclic_body_error_and_rolls_back() {
    use crate::eval::{run_with, Stop};
    use crate::value::{Callable, Func, LazyState, LazyVal};
    use std::sync::Mutex;

    let f = compile("(fn [x] (let [t '(+ x 1)] (+ t 0)))");
    let lazy_slot = Arc::new(Mutex::new(LazyState::Evaluated(Value::Unit)));
    let lazy = LazyVal(Arc::clone(&lazy_slot));
    let thunk_chunk = f
        .program
        .chunks
        .iter()
        .enumerate()
        .find(|(idx, c)| *idx != f.program.entry_chunk as usize && c.params_count == 0)
        .map(|(idx, _)| idx as u32)
        .expect("lazy thunk chunk");
    let self_closure = Func(Callable::Closure {
        chunk_id: thunk_chunk,
        captures: crate::value::Captures::new(vec![Value::Lazy(lazy.clone())]),
    });
    *lazy_slot.lock().unwrap() = LazyState::Unevaluated(self_closure);

    let (res, _) = run_with(
        &f.program,
        vec![Value::Lazy(lazy.clone())],
        &Limits::unbounded(10_000),
    );
    match res {
        Err(Stop::Body(reason, _, _)) => {
            assert_eq!(reason, "cyclic lazy evaluation");
        }
        other => panic!("expected cyclic lazy evaluation Body error, got {other:?}"),
    }
    assert!(
        matches!(&*lazy_slot.lock().unwrap(), LazyState::Unevaluated(_)),
        "cyclic lazy cell must roll back to Unevaluated"
    );
}

#[test]
fn given_fuel_exhaustion_during_force_when_retried_then_cell_is_not_blackholed() {
    use crate::eval::{run_with, Stop};
    use crate::value::{Callable, Func, LazyState, LazyVal};
    use std::sync::Mutex;

    let f = compile(
        "(fn [x n] (let [_ '(loop [i n acc 0] (if (= i 0) acc (recur (- i 1) (+ acc i))))] (+ x 0)))",
    );
    let thunk_chunk = f
        .program
        .chunks
        .iter()
        .enumerate()
        .find(|(idx, c)| *idx != f.program.entry_chunk as usize && c.params_count == 0)
        .map(|(idx, _)| idx as u32)
        .expect("lazy thunk chunk");
    let closure = Func(Callable::Closure {
        chunk_id: thunk_chunk,
        captures: crate::value::Captures::new(vec![Value::Int(100)]),
    });
    let lazy_slot = Arc::new(Mutex::new(LazyState::Unevaluated(closure)));
    let lazy = LazyVal(Arc::clone(&lazy_slot));

    let (exhausted, _) = run_with(
        &f.program,
        vec![Value::Lazy(lazy.clone()), Value::Int(0)],
        &Limits::unbounded(20),
    );
    assert!(matches!(exhausted, Err(Stop::Fuel)));
    assert!(
        matches!(&*lazy_slot.lock().unwrap(), LazyState::Unevaluated(_)),
        "fuel exhaustion must roll back cell to Unevaluated"
    );

    let (succeeded, _) = run_with(
        &f.program,
        vec![Value::Lazy(lazy.clone()), Value::Int(0)],
        &Limits::unbounded(50_000),
    );
    assert_eq!(succeeded.unwrap(), Value::Int(5050));
    assert!(
        matches!(
            &*lazy_slot.lock().unwrap(),
            LazyState::Evaluated(Value::Int(5050))
        ),
        "successful retry must cache Evaluated(5050)"
    );
}

#[test]
fn given_body_error_during_force_when_retried_then_cell_rolls_back_to_unevaluated() {
    use crate::eval::{run_with, Stop};
    use crate::value::{Callable, Func, LazyState, LazyVal};
    use std::sync::Mutex;

    let f = compile("(fn [x] (let [_ '(/ 1 0)] (+ x 0)))");
    let thunk_chunk = f
        .program
        .chunks
        .iter()
        .enumerate()
        .find(|(idx, c)| *idx != f.program.entry_chunk as usize && c.params_count == 0)
        .map(|(idx, _)| idx as u32)
        .expect("lazy thunk chunk");
    let closure = Func(Callable::Closure {
        chunk_id: thunk_chunk,
        captures: crate::value::Captures::empty(),
    });
    let lazy_slot = Arc::new(Mutex::new(LazyState::Unevaluated(closure)));
    let lazy = LazyVal(Arc::clone(&lazy_slot));

    let (failed, _) = run_with(
        &f.program,
        vec![Value::Lazy(lazy.clone())],
        &Limits::unbounded(10_000),
    );
    assert!(matches!(failed, Err(Stop::Body(ref msg, _, _)) if msg == "division by zero"));
    assert!(
        matches!(&*lazy_slot.lock().unwrap(), LazyState::Unevaluated(_)),
        "body error must roll back cell to Unevaluated"
    );
}

#[test]
fn given_unforced_lazy_when_folded_with_value_folder_then_routes_to_other() {
    use crate::value::{Callable, Func, LazyVal, ValueFolder};
    use imbl::OrdSet;

    struct OtherCounter(usize);
    impl ValueFolder for OtherCounter {
        type Out = ();
        type Err = ();
        fn unit(&mut self) -> Result<(), ()> {
            Ok(())
        }
        fn int(&mut self, _: i64) -> Result<(), ()> {
            Ok(())
        }
        fn float(&mut self, _: f64) -> Result<(), ()> {
            Ok(())
        }
        fn bool(&mut self, _: bool) -> Result<(), ()> {
            Ok(())
        }
        fn text(&mut self, _: &Arc<str>) -> Result<(), ()> {
            Ok(())
        }
        fn bytes(&mut self, _: &Arc<[u8]>) -> Result<(), ()> {
            Ok(())
        }
        fn opaque(&mut self, _: &Arc<crate::OpaqueVal>) -> Result<(), ()> {
            Ok(())
        }
        fn dyn_val(&mut self, _: &crate::DynVal) -> Result<(), ()> {
            Ok(())
        }
        fn option(&mut self, _: Option<()>) -> Result<(), ()> {
            Ok(())
        }
        fn result_ok(&mut self, _: ()) -> Result<(), ()> {
            Ok(())
        }
        fn result_err(&mut self, _: ()) -> Result<(), ()> {
            Ok(())
        }
        fn list(&mut self, _: Vec<()>) -> Result<(), ()> {
            Ok(())
        }
        fn tuple(&mut self, _: Vec<()>) -> Result<(), ()> {
            Ok(())
        }
        fn map(&mut self, _: Vec<(&Key, ())>) -> Result<(), ()> {
            Ok(())
        }
        fn set(&mut self, _: &OrdSet<Key>) -> Result<(), ()> {
            Ok(())
        }
        fn record(&mut self, _: Vec<(&Arc<str>, ())>) -> Result<(), ()> {
            Ok(())
        }
        fn variant(&mut self, _: &str, _: &str, _: Option<()>) -> Result<(), ()> {
            Ok(())
        }
        fn pipe(&mut self, _: &crate::Pipe) -> Result<(), ()> {
            Ok(())
        }
        fn other(&mut self, val: &Value) -> Result<(), ()> {
            assert!(matches!(val, Value::Lazy(_)));
            self.0 += 1;
            Ok(())
        }
    }

    let lazy = Value::Lazy(LazyVal::new(Func(Callable::Closure {
        chunk_id: 0,
        captures: crate::value::Captures::empty(),
    })));
    let val = Value::list(vec![Value::Int(1), lazy]);
    let mut counter = OtherCounter(0);
    val.try_fold_ref(&mut counter).unwrap();
    assert_eq!(counter.0, 1);
}

#[test]
fn given_higher_order_builtin_callbacks_with_lazy_elements_when_called_then_forces_without_panic() {
    assert_eq!(
        call_val("(fn [] (map not ['true 'false]))", &[]),
        Value::list(vec![Value::Bool(false), Value::Bool(true)])
    );
    assert_eq!(call_val("(fn [] (fold + 0 ['1 '2]))", &[]), Value::Int(3));
    assert_eq!(
        call_val("(fn [] (update {:a 'true} :a not))", &[]),
        Value::record(BTreeMap::from([(Arc::from("a"), Value::Bool(false))]))
    );
    assert_eq!(
        call_val("(fn [] (map reverse ['[1 2] '[3 4]]))", &[]),
        Value::list(vec![
            Value::list(vec![Value::Int(2), Value::Int(1)]),
            Value::list(vec![Value::Int(4), Value::Int(3)]),
        ])
    );
    assert_eq!(
        call_val("(fn [] (map str (map chars ['\"ab\"])))", &[]),
        Value::list(vec![Value::text("ab")])
    );
}

#[test]
fn given_map_over_host_command_with_lazy_elements_when_stepped_then_command_args_are_deep_forced() {
    let dialect = Dialect::new().command(CommandSig::new(
        "send",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let f = declare_with(&dialect, "lazy_map_cmd", "(fn [] (map send ['(+ 1 2)]))").unwrap();
    let out = f.step(
        &[],
        &Journal::new(),
        &ChainLimits::new(Limits::unbounded(10_000)),
    );
    match out.result.unwrap() {
        StepResult::Command { command, .. } => {
            assert_eq!(command.name, "send");
            assert_eq!(command.args, vec![Value::Int(3)]);
        }
        other => panic!("expected Command, got {other:?}"),
    }

    let nested_dialect = Dialect::new().command(CommandSig::new(
        "send-list",
        vec![CommandType::list(CommandType::Scalar(BoundaryType::Int))],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let f2 = declare_with(
        &nested_dialect,
        "lazy_map_cmd_nested",
        "(fn [] (map send-list [['(+ 1 2) '(+ 3 4)]]))",
    )
    .unwrap();
    let out2 = f2.step(
        &[],
        &Journal::new(),
        &ChainLimits::new(Limits::unbounded(10_000)),
    );
    match out2.result.unwrap() {
        StepResult::Command { command, .. } => {
            assert_eq!(command.name, "send-list");
            assert_eq!(
                command.args,
                vec![Value::list(vec![Value::Int(3), Value::Int(7)])]
            );
        }
        other => panic!("expected Command, got {other:?}"),
    }
}

fn ping_dialect() -> Dialect {
    Dialect::new().command(CommandSig::new(
        "ping",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ))
}

fn step_through_round_trip(
    f: &CompiledFn,
    args: &[Value],
    reply: Value,
    fuel_budget: u64,
) -> (Value, u64, u64) {
    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let out1 = f.step_cached(
        args,
        &journal,
        &mut cache,
        &ChainLimits::new(Limits::unbounded(fuel_budget)),
    );
    let cmd = match out1.result.unwrap() {
        StepResult::Command { command, .. } => command,
        other => panic!("expected Command, got {other:?}"),
    };
    let snap_text = cache.to_text();
    let mut restored = IoCache::from_text(&snap_text).expect("IoCache round-trip must succeed");
    journal.push(cmd.name, cmd.args, reply);
    let out2 = f.step_cached(
        args,
        &journal,
        &mut restored,
        &ChainLimits::new(Limits::unbounded(fuel_budget)),
    );
    match out2.result.unwrap() {
        StepResult::Done(val) => (val, out1.fuel_used, out2.fuel_used),
        other => panic!("expected Done, got {other:?}"),
    }
}

#[test]
fn given_unevaluated_lazy_across_io_when_cache_round_tripped_then_resumes_correctly() {
    let dialect = ping_dialect();
    let f = declare_with(
        &dialect,
        "lazy_io_uneval",
        "(fn [n] (let [x '(+ n 10) r (ping 1)] (+ r x)))",
    )
    .unwrap();
    let (val, _, _) = step_through_round_trip(&f, &[Value::Int(5)], Value::Int(100), 100_000);
    assert_eq!(val, Value::Int(115));
}

#[test]
fn given_evaluated_lazy_across_io_when_cache_round_tripped_then_does_not_reevaluate() {
    let dialect = ping_dialect();
    let f = declare_with(
        &dialect,
        "lazy_io_eval",
        "(fn [n]
           (let [x '(loop [i n acc 0] (if (= i 0) acc (recur (- i 1) (+ acc i))))
                 a (+ x 0)
                 r (ping 1)]
             (+ a (+ r x))))",
    )
    .unwrap();
    let (val, fuel1, fuel2) =
        step_through_round_trip(&f, &[Value::Int(200)], Value::Int(7), 500_000);
    assert_eq!(val, Value::Int(20100 + 7 + 20100));
    assert!(
        fuel2 < fuel1 / 4,
        "expected already-evaluated thunk not to re-evaluate after IoCache round-trip: fuel1={fuel1}, fuel2={fuel2}"
    );
}

#[test]
fn given_aliased_lazy_across_io_when_cache_round_tripped_then_evaluates_once_with_fuel_parity() {
    let dialect = ping_dialect();
    let f = declare_with(
        &dialect,
        "lazy_io_alias",
        "(fn [n]
           (let [x '(loop [i n acc 0] (if (= i 0) acc (recur (- i 1) (+ acc i))))
                 y x
                 pair [x y]
                 r (ping 1)]
             (match pair
               [a b] (+ r (+ a (+ b (+ x y))))
               _ 0)))",
    )
    .unwrap();

    let args = [Value::Int(200)];
    let reply = Value::Int(3);

    let (cached_val, fuel1, fuel2) = step_through_round_trip(&f, &args, reply.clone(), 500_000);
    assert_eq!(cached_val, Value::Int(3 + 4 * 20100));

    let mut journal = Journal::new();
    let step1 = f.step(
        &args,
        &journal,
        &ChainLimits::new(Limits::unbounded(500_000)),
    );
    let cmd = match step1.result.unwrap() {
        StepResult::Command { command, .. } => command,
        other => panic!("expected Command, got {other:?}"),
    };
    journal.push(cmd.name, cmd.args, reply);
    let step2 = f.step(
        &args,
        &journal,
        &ChainLimits::new(Limits::unbounded(500_000)),
    );
    let replay_val = match step2.result.unwrap() {
        StepResult::Done(v) => v,
        other => panic!("expected Done, got {other:?}"),
    };
    assert_eq!(replay_val, cached_val);
    assert_eq!(
        fuel1 + fuel2,
        step2.fuel_used,
        "aliased thunk across IoCache round-trip must match uninterrupted step fuel parity: fuel1={fuel1}, fuel2={fuel2}, replay={}",
        step2.fuel_used
    );
}

#[test]
fn given_nested_lazy_in_containers_and_closures_across_io_when_cache_round_tripped_then_resumes_correctly(
) {
    let dialect = ping_dialect();
    let source = "
      (fn [n]
        (let [base '(+ n 1)
              nested '['(+ base 2)]
              rec {:k '(+ base 3)}
              tup (tuple '(+ base 4) 'base)
              mp (hmap \"v\" '(+ base 5))
              opt (some '(+ base 6))
              clo (fn [] '(+ base 7))
              r (ping 1)]
          (let [v1 (match nested [x] x _ 0)
                v2 (:k rec)
                v3 (+ (fst tup) (snd tup))
                v4 (get-or mp \"v\" 0)
                v5 (match opt (some x) x nil 0)
                v6 (clo)]
            (+ r (+ v1 (+ v2 (+ v3 (+ v4 (+ v5 v6)))))))))
    ";
    let f = declare_with(&dialect, "lazy_io_nested", source)
        .unwrap_or_else(|d| panic!("{}", d.render("lazy_io_nested", source)));
    let (val, _, _) = step_through_round_trip(&f, &[Value::Int(10)], Value::Int(100), 200_000);
    assert_eq!(val, Value::Int(204));
}

#[cfg(feature = "modules")]
#[test]
fn given_nested_lazy_in_variant_across_io_when_cache_round_tripped_then_resumes_correctly() {
    let dialect = ping_dialect();
    let source = "
      (defdata Box (Wrap int))
      (def run (fn [n]
        (let [base '(+ n 1)
              var (Box/Wrap '(+ base 6))
              r (ping 1)]
          (match var (Box/Wrap x) (+ r x)))))
    ";
    let module = crate::declare_module(&dialect, "lazy_io_variant", source)
        .unwrap_or_else(|d| panic!("{}", d.render("lazy_io_variant", source)));
    let f = module.get("run").expect("run exported");
    let (val, _, _) = step_through_round_trip(f, &[Value::Int(10)], Value::Int(100), 200_000);
    assert_eq!(val, Value::Int(117));
}

#[test]
fn given_invalid_lazy_thunk_id_in_io_cache_when_decoded_then_returns_invalid_format() {
    let dialect = ping_dialect();
    let f = declare_with(
        &dialect,
        "lazy_io_bad_id",
        "(fn [n] (let [x '(+ n 1) r (ping 1)] (+ r x)))",
    )
    .unwrap();
    let mut cache = IoCache::new();
    let _ = f.step_cached(
        &[Value::Int(1)],
        &Journal::new(),
        &mut cache,
        &ChainLimits::new(Limits::unbounded(10_000)),
    );
    let snap = cache.to_text();
    let corrupted = snap.replacen("(lazy 0)", "(lazy 99)", 1);
    assert_ne!(snap, corrupted, "expected snapshot to contain (lazy 0)");
    let err = IoCache::from_text(&corrupted).unwrap_err();
    assert!(
        matches!(err, crate::ArtifactError::InvalidFormat(_)),
        "expected InvalidFormat, got {err:?}"
    );
}

const LAZY_SOURCE: &str = "(fn [x] (let [t '(+ x 1)] (+ t 0)))";
const EAGER_SOURCE: &str = "(fn [x] (let [t (+ x 1)] (+ t 0)))";

fn round_trip(f: &CompiledFn) -> CompiledFn {
    CompiledFn::from_artifact_text(&f.to_artifact_text())
        .unwrap_or_else(|e| panic!("artifact load failed: {e:?}"))
}

#[test]
fn given_declared_program_with_lazy_expr_when_built_then_chunks_report_may_create_lazy() {
    let f = compile(LAZY_SOURCE);
    assert!(f.program.chunks.may_create_lazy());
}

#[test]
fn given_declared_program_without_lazy_expr_when_built_then_chunks_report_no_lazy() {
    let f = compile(EAGER_SOURCE);
    assert!(!f.program.chunks.may_create_lazy());
}

#[test]
fn given_artifact_of_program_with_lazy_expr_when_loaded_then_chunks_report_may_create_lazy() {
    let loaded = round_trip(&compile(LAZY_SOURCE));
    assert!(loaded.program.chunks.may_create_lazy());
}

#[test]
fn given_artifact_of_program_without_lazy_expr_when_loaded_then_chunks_report_no_lazy() {
    let loaded = round_trip(&compile(EAGER_SOURCE));
    assert!(!loaded.program.chunks.may_create_lazy());
}

fn forcing_entries_during(source: &str, args: &[Value]) -> (Value, u64) {
    let f = compile(source);
    let before = crate::eval::builtin_arg_forcing_entries();
    let out = f.call(args, &Limits::unbounded(50_000));
    let after = crate::eval::builtin_arg_forcing_entries();
    let v = out.result.unwrap_or_else(|e| panic!("call failed: {e:?}"));
    (v, after - before)
}

fn int_list(items: &[i64]) -> Value {
    Value::list(items.iter().map(|&n| Value::Int(n)).collect())
}

#[test]
fn given_eager_program_when_builtin_runs_as_map_callback_then_forcing_path_is_skipped() {
    let (v, entries) = forcing_entries_during("(fn [] (map reverse [[1 2] [3]]))", &[]);
    assert_eq!(v, Value::list(vec![int_list(&[2, 1]), int_list(&[3])]));
    assert_eq!(entries, 0);
}

#[test]
fn given_lazy_item_when_builtin_runs_as_map_callback_then_argument_is_forced() {
    let (v, entries) = forcing_entries_during("(fn [] (map reverse ['[1 2] [3]]))", &[]);
    assert_eq!(v, Value::list(vec![int_list(&[2, 1]), int_list(&[3])]));
    assert!(entries > 0);
}

#[test]
fn given_eager_program_when_builtin_is_called_by_name_then_forcing_path_is_skipped() {
    let (v, entries) = forcing_entries_during("(fn [] (reverse [1 2]))", &[]);
    assert_eq!(v, int_list(&[2, 1]));
    assert_eq!(entries, 0);
}

#[test]
fn given_lazy_argument_when_builtin_is_called_by_name_then_argument_is_forced() {
    let (v, entries) = forcing_entries_during("(fn [] (reverse '[1 2]))", &[]);
    assert_eq!(v, int_list(&[2, 1]));
    assert!(entries > 0);
}

#[test]
fn given_eager_program_when_builtin_is_called_as_a_value_then_forcing_path_is_skipped() {
    let (v, entries) = forcing_entries_during(
        "(fn [x] (let [f (if (= x 0) reverse cdr)] (f [1 2])))",
        &[Value::Int(0)],
    );
    assert_eq!(v, int_list(&[2, 1]));
    assert_eq!(entries, 0);
}

#[test]
fn given_lazy_argument_when_builtin_is_called_as_a_value_then_argument_is_forced() {
    let (v, entries) = forcing_entries_during(
        "(fn [x] (let [f (if (= x 0) reverse cdr)] (f '[1 2])))",
        &[Value::Int(0)],
    );
    assert_eq!(v, int_list(&[2, 1]));
    assert!(entries > 0);
}

fn pipe_terminal_and_forcing_entries(source: &str) -> (crate::PipeTerminal, u64) {
    let f = compile(source);
    let before = crate::eval::builtin_arg_forcing_entries();
    let out = f.step(
        &[],
        &Journal::new(),
        &ChainLimits::new(Limits::unbounded(10_000)),
    );
    let after = crate::eval::builtin_arg_forcing_entries();
    match out.result.unwrap_or_else(|e| panic!("step failed: {e:?}")) {
        StepResult::Pipe { terminal, .. } => (terminal, after - before),
        other => panic!("expected a pipe terminal, got {other:?}"),
    }
}

const EAGER_PIPE_SOURCE: &str = "(fn [] (pipe/collect (pipe/from-list [3 4])))";

#[test]
fn given_eager_program_when_pipe_terminal_runs_then_deep_check_is_skipped() {
    let (terminal, entries) = pipe_terminal_and_forcing_entries(EAGER_PIPE_SOURCE);
    assert!(matches!(terminal, crate::PipeTerminal::Collect(_)));
    assert_eq!(entries, 0);
}

#[test]
fn given_lazy_value_inside_pipe_when_pipe_terminal_runs_then_it_is_deep_forced() {
    let (terminal, entries) =
        pipe_terminal_and_forcing_entries("(fn [] (pipe/collect (pipe/from-list ['(+ 1 2) 4])))");
    let (eager_terminal, _) = pipe_terminal_and_forcing_entries(EAGER_PIPE_SOURCE);
    assert_eq!(terminal, eager_terminal);
    assert!(entries > 0);
}

fn forcing_entries_in_lazy_program(source: &str, args: &[Value]) -> (Value, u64) {
    assert!(
        compile(source).program.chunks.may_create_lazy(),
        "test program must contain a lazy expression: {source}"
    );
    forcing_entries_during(source, args)
}

#[test]
fn given_lazy_program_when_builtin_runs_as_map_callback_with_plain_items_then_forcing_path_is_skipped(
) {
    let (v, entries) = forcing_entries_in_lazy_program(
        "(fn [x] (let [t '[[9]]] (if (= x 1) t (map reverse [[1 2] [3]]))))",
        &[Value::Int(0)],
    );
    assert_eq!(v, Value::list(vec![int_list(&[2, 1]), int_list(&[3])]));
    assert_eq!(entries, 0);
}

#[test]
fn given_lazy_program_when_builtin_is_called_by_name_with_plain_arguments_then_forcing_path_is_skipped(
) {
    let (v, entries) = forcing_entries_in_lazy_program(
        "(fn [x] (let [t '[9]] (if (= x 1) t (reverse [1 2]))))",
        &[Value::Int(0)],
    );
    assert_eq!(v, int_list(&[2, 1]));
    assert_eq!(entries, 0);
}

#[test]
fn given_lazy_program_when_builtin_is_called_as_a_value_with_plain_arguments_then_forcing_path_is_skipped(
) {
    let (v, entries) = forcing_entries_in_lazy_program(
        "(fn [x] (let [t '[9] f (if (= x 0) reverse cdr)] (if (= x 1) t (f [1 2]))))",
        &[Value::Int(0)],
    );
    assert_eq!(v, int_list(&[2, 1]));
    assert_eq!(entries, 0);
}

#[test]
fn given_lazy_item_inside_list_argument_when_str_is_called_then_it_is_forced() {
    let (v, entries) = forcing_entries_in_lazy_program("(fn [] (str ['\\a '\\b]))", &[]);
    assert_eq!(v, Value::text("ab"));
    assert!(entries > 0);
}

#[test]
fn given_lazy_item_inside_list_argument_when_set_from_list_is_called_then_it_is_forced() {
    let (v, entries) =
        forcing_entries_in_lazy_program("(fn [] (contains (set/from-list ['(+ 1 1) 4]) 2))", &[]);
    assert_eq!(v, Value::Bool(true));
    assert!(entries > 0);
}

#[test]
fn given_lazy_entry_inside_list_argument_when_from_entries_is_called_then_it_is_forced() {
    let (v, entries) = forcing_entries_in_lazy_program(
        "(fn [] (get-or (from-entries ['(tuple '(+ 1 1) 20) (tuple 3 30)]) 2 0))",
        &[],
    );
    assert_eq!(v, Value::Int(20));
    assert!(entries > 0);
}

#[test]
fn given_lazy_pipe_inside_list_argument_when_pipe_merge_is_called_then_it_is_forced() {
    let (terminal, entries) = pipe_terminal_and_forcing_entries(
        "(fn [] (pipe/collect (pipe/merge (cons '(pipe/once 1) []))))",
    );
    assert!(matches!(terminal, crate::PipeTerminal::Collect(_)));
    assert!(entries > 0);
}

fn boundary_scans_during<T>(run: impl FnOnce() -> T) -> (T, u64) {
    let before = crate::eval::boundary_lazy_scans();
    let out = run();
    let after = crate::eval::boundary_lazy_scans();
    (out, after - before)
}

fn call_outcome(source: &str) -> (Result<Value, crate::CallError>, u64) {
    let f = compile(source);
    boundary_scans_during(|| f.call(&[], &Limits::unbounded(10_000)).result)
}

fn step_outcome(f: &CompiledFn) -> (Result<StepResult, crate::CallError>, u64) {
    boundary_scans_during(|| {
        f.step(
            &[],
            &Journal::new(),
            &ChainLimits::new(Limits::unbounded(10_000)),
        )
        .result
    })
}

const EAGER_RETURN_SOURCE: &str = "(fn [] (tuple 3 {:a 7}))";
const LAZY_RETURN_SOURCE: &str = "(fn [] (tuple '(+ 1 2) {:a '(+ 3 4)}))";

#[test]
fn given_eager_program_when_container_is_returned_by_call_then_boundary_scan_is_skipped() {
    let (out, scans) = call_outcome(EAGER_RETURN_SOURCE);
    assert!(out.is_ok());
    assert_eq!(scans, 0);
}

#[test]
fn given_lazy_value_inside_returned_container_when_called_then_it_is_deep_forced() {
    let (out, scans) = call_outcome(LAZY_RETURN_SOURCE);
    let (eager, _) = call_outcome(EAGER_RETURN_SOURCE);
    assert_eq!(out.unwrap(), eager.unwrap());
    assert!(scans > 0);
}

#[test]
fn given_eager_program_when_container_is_returned_by_step_then_boundary_scan_is_skipped() {
    let (out, scans) = step_outcome(&compile(EAGER_RETURN_SOURCE));
    assert!(matches!(out, Ok(StepResult::Done(_))));
    assert_eq!(scans, 0);
}

#[test]
fn given_lazy_value_inside_returned_container_when_stepped_then_it_is_deep_forced() {
    let (out, scans) = step_outcome(&compile(LAZY_RETURN_SOURCE));
    let (eager, _) = step_outcome(&compile(EAGER_RETURN_SOURCE));
    assert_eq!(out.unwrap(), eager.unwrap());
    assert!(scans > 0);
}

const EAGER_FAIL_SOURCE: &str = "(fn [] (if true (fail [3 4]) 0))";
const LAZY_FAIL_SOURCE: &str = "(fn [] (if true (fail ['(+ 1 2) 4]) 0))";

#[test]
fn given_eager_program_when_fail_carries_container_by_call_then_boundary_scan_is_skipped() {
    let (out, scans) = call_outcome(EAGER_FAIL_SOURCE);
    assert_eq!(out, Err(crate::CallError::Failed(int_list(&[3, 4]))));
    assert_eq!(scans, 0);
}

#[test]
fn given_lazy_value_inside_failure_when_called_then_it_is_deep_forced() {
    let (out, scans) = call_outcome(LAZY_FAIL_SOURCE);
    let (eager, _) = call_outcome(EAGER_FAIL_SOURCE);
    assert_eq!(out, eager);
    assert!(scans > 0);
}

#[test]
fn given_eager_program_when_fail_carries_container_by_step_then_boundary_scan_is_skipped() {
    let (out, scans) = step_outcome(&compile(EAGER_FAIL_SOURCE));
    assert_eq!(out, Err(crate::CallError::Failed(int_list(&[3, 4]))));
    assert_eq!(scans, 0);
}

#[test]
fn given_lazy_value_inside_failure_when_stepped_then_it_is_deep_forced() {
    let (out, scans) = step_outcome(&compile(LAZY_FAIL_SOURCE));
    let (eager, _) = step_outcome(&compile(EAGER_FAIL_SOURCE));
    assert_eq!(out, eager);
    assert!(scans > 0);
}

fn send_list_dialect() -> Dialect {
    Dialect::new().command(CommandSig::new(
        "send-list",
        vec![CommandType::list(CommandType::Scalar(BoundaryType::Int))],
        CommandType::Scalar(BoundaryType::Int),
    ))
}

fn command_args_and_scans(source: &str) -> (Vec<Value>, u64) {
    let f = declare_with(&send_list_dialect(), "boundary_cmd", source)
        .unwrap_or_else(|d| panic!("{}", d.render("boundary_cmd", source)));
    match step_outcome(&f) {
        (Ok(StepResult::Command { command, .. }), scans) => (command.args, scans),
        (other, _) => panic!("expected Command, got {other:?}"),
    }
}

const EAGER_COMMAND_SOURCE: &str = "(fn [] (send-list [3 7]))";

#[test]
fn given_eager_program_when_command_is_called_with_container_then_boundary_scan_is_skipped() {
    let (args, scans) = command_args_and_scans(EAGER_COMMAND_SOURCE);
    assert_eq!(args, vec![int_list(&[3, 7])]);
    assert_eq!(scans, 0);
}

#[test]
fn given_lazy_value_inside_command_argument_when_called_then_it_is_deep_forced() {
    let (args, scans) = command_args_and_scans("(fn [] (send-list ['(+ 1 2) '(+ 3 4)]))");
    let (eager, _) = command_args_and_scans(EAGER_COMMAND_SOURCE);
    assert_eq!(args, eager);
    assert!(scans > 0);
}

const EAGER_MAPPED_COMMAND_SOURCE: &str = "(fn [] (map send-list [[3 7]]))";

#[test]
fn given_eager_program_when_command_runs_as_map_callback_then_boundary_scan_is_skipped() {
    let (args, scans) = command_args_and_scans(EAGER_MAPPED_COMMAND_SOURCE);
    assert_eq!(args, vec![int_list(&[3, 7])]);
    assert_eq!(scans, 0);
}

#[test]
fn given_lazy_value_inside_mapped_command_argument_when_called_then_it_is_deep_forced() {
    let (args, scans) = command_args_and_scans("(fn [] (map send-list [['(+ 1 2) '(+ 3 4)]]))");
    let (eager, _) = command_args_and_scans(EAGER_MAPPED_COMMAND_SOURCE);
    assert_eq!(args, eager);
    assert!(scans > 0);
}

fn host_args_and_scans(source: &str) -> (Vec<Vec<Value>>, u64) {
    let seen: Arc<std::sync::Mutex<Vec<Vec<Value>>>> = Arc::default();
    let record = Arc::clone(&seen);
    let dialect = Dialect::new().pure_fn(
        CommandSig::new(
            "host/count",
            vec![CommandType::list(CommandType::Scalar(BoundaryType::Int))],
            CommandType::Scalar(BoundaryType::Int),
        ),
        move |args: &[Value], _ctx: &mut crate::HostCallContext<'_>| {
            record.lock().unwrap().push(args.to_vec());
            Ok(Value::Int(args.len() as i64))
        },
    );
    let f = declare_with(&dialect, "boundary_host", source)
        .unwrap_or_else(|d| panic!("{}", d.render("boundary_host", source)));
    let (out, scans) = boundary_scans_during(|| f.call(&[], &Limits::unbounded(10_000)).result);
    out.unwrap_or_else(|e| panic!("call failed: {e:?}"));
    let args = seen.lock().unwrap().clone();
    (args, scans)
}

const EAGER_HOST_SOURCE: &str = "(fn [] (host/count [3 7]))";

#[test]
fn given_eager_program_when_host_pure_fn_gets_container_then_boundary_scan_is_skipped() {
    let (args, scans) = host_args_and_scans(EAGER_HOST_SOURCE);
    assert_eq!(args, vec![vec![int_list(&[3, 7])]]);
    assert_eq!(scans, 0);
}

#[test]
fn given_lazy_value_inside_host_pure_argument_when_called_then_it_is_deep_forced() {
    let (args, scans) = host_args_and_scans("(fn [] (host/count ['(+ 1 2) '(+ 3 4)]))");
    let (eager, _) = host_args_and_scans(EAGER_HOST_SOURCE);
    assert_eq!(args, eager);
    assert!(scans > 0);
}
