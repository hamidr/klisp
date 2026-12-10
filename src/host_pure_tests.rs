use crate::{
    declare_with, free_symbols, ArtifactError, BoundaryType, Budget, BudgetExceeded, CallError,
    ChainLimits, CommandSig, CommandType, CompiledFn, Dialect, HostCallContext, HostFuelExhausted,
    HostPureError, HostPureFn, IoCache, Journal, Limits, SourceLimits, StepResult, Unlimited,
    Value,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

struct StaticScaler {
    factor: i64,
}

impl HostPureFn for StaticScaler {
    fn call(&self, args: &[Value], ctx: &mut HostCallContext<'_>) -> Result<Value, HostPureError> {
        ctx.charge_fuel(1)?;
        match args {
            [Value::Int(n)] => Ok(Value::Int(n.saturating_mul(self.factor))),
            _ => Err(HostPureError::new("expected single int")),
        }
    }
}

fn text_len_sig() -> CommandSig {
    CommandSig::new(
        "text/len_host",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Int),
    )
}

fn add_pair_sig() -> CommandSig {
    CommandSig::new(
        "math/add_pair",
        vec![
            CommandType::Scalar(BoundaryType::Int),
            CommandType::Scalar(BoundaryType::Int),
        ],
        CommandType::Scalar(BoundaryType::Int),
    )
}

fn stub_int_handler(
    _args: &[Value],
    _ctx: &mut HostCallContext<'_>,
) -> Result<Value, HostPureError> {
    Ok(Value::Int(0))
}

#[test]
fn given_pure_fn_when_declared_then_signature_is_pure_with_empty_effect_row() {
    let sig = text_len_sig();
    let dialect = Dialect::new().pure_fn(
        sig.clone(),
        |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
            [Value::Text(s)] => Ok(Value::Int(s.len() as i64)),
            _ => Err(HostPureError::new("expected text")),
        },
    );

    assert_eq!(dialect.pure_fns(), &[sig]);

    let compiled = declare_with(&dialect, "measure", "(fn [s] (text/len_host s))")
        .expect("pure host function call must compile");
    assert_eq!(compiled.signature().to_string(), "(text) -> int");
    assert!(compiled.signature().effects.is_pure());
    assert!(!compiled.signature().effects.io);
    assert!(compiled.signature().effects.fails.is_empty());
}

#[test]
fn given_pure_fn_when_called_with_wrong_arg_type_or_arity_then_compile_fails() {
    let dialect = Dialect::new().pure_fn(text_len_sig(), stub_int_handler);

    let type_err = declare_with(&dialect, "bad_type", "(fn [n] (text/len_host (+ n 1)))")
        .expect_err("wrong argument type must fail at compile time");
    assert!(
        type_err.message.contains("text") || type_err.message.contains("int"),
        "unexpected diagnostic: {}",
        type_err.message
    );

    let arity_hi = declare_with(&dialect, "too_many", "(fn [s] (text/len_host s s))")
        .expect_err("too many arguments must fail at compile time");
    assert!(
        arity_hi.message.contains("argument") || arity_hi.message.contains("arity"),
        "unexpected diagnostic: {}",
        arity_hi.message
    );

    let arity_lo = declare_with(&dialect, "too_few", "(fn [] (text/len_host))")
        .expect_err("too few arguments must fail at compile time");
    assert!(
        arity_lo.message.contains("argument") || arity_lo.message.contains("arity"),
        "unexpected diagnostic: {}",
        arity_lo.message
    );
}

#[test]
fn given_pure_fn_with_open_record_any_unit_and_enum_when_declared_then_signatures_infer_pure() {
    let outcome_ty = CommandType::enum_type(
        "Outcome",
        BTreeMap::from([
            ("Ok".to_string(), None),
            ("Err".to_string(), Some(BoundaryType::Text)),
        ]),
    );
    let closed_rec = CommandType::record(BTreeMap::from([(
        "score".to_string(),
        CommandType::Scalar(BoundaryType::Int),
    )]));
    let open_rec = CommandType::open_record(BTreeMap::from([(
        "email".to_string(),
        CommandType::Scalar(BoundaryType::Text),
    )]));

    let dialect = Dialect::new()
        .pure_fn(
            CommandSig::new("check_open", vec![open_rec], closed_rec),
            |_args: &[Value], _ctx: &mut HostCallContext<'_>| Ok(Value::Unit),
        )
        .pure_fn(
            CommandSig::new(
                "touch_any_rec",
                vec![CommandType::any_record()],
                CommandType::unit(),
            ),
            |_args: &[Value], _ctx: &mut HostCallContext<'_>| Ok(Value::Unit),
        )
        .pure_fn(
            CommandSig::new("classify_any", vec![CommandType::Any], outcome_ty),
            |_args: &[Value], _ctx: &mut HostCallContext<'_>| Ok(Value::Unit),
        );

    let f_open = declare_with(
        &dialect,
        "f_open",
        r#"(fn [ev] (:score (check_open {:email (str "" (:email ev)) :extra 1})))"#,
    )
    .expect("open record param with closed record return must compile pure");
    assert_eq!(
        f_open.signature().to_string(),
        "({:email text, ...}) -> int"
    );
    assert!(f_open.signature().effects.is_pure());

    let f_unit = declare_with(&dialect, "f_unit", "(fn [x] (touch_any_rec {:k (+ x 1)}))")
        .expect("any_record param with unit return must compile pure");
    assert_eq!(f_unit.signature().to_string(), "(int) -> unit");
    assert!(f_unit.signature().effects.is_pure());

    let f_enum = declare_with(&dialect, "f_enum", "(fn [x] (classify_any (+ x 1)))")
        .expect("Any param with enum return must compile pure");
    assert_eq!(f_enum.signature().to_string(), "(int) -> Outcome");
    assert!(f_enum.signature().effects.is_pure());
}

#[test]
fn given_pure_fn_with_invalid_command_sig_when_declared_then_compile_fails() {
    let open_ret = Dialect::new().pure_fn(
        CommandSig::new(
            "bad_open_ret",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::any_record(),
        ),
        stub_int_handler,
    );
    let err = declare_with(&open_ret, "f", "(fn [x] (+ x 1))")
        .expect_err("open record return must be rejected");
    assert!(err.message.contains("OpenRecord"), "got: {}", err.message);

    let any_ret = Dialect::new().pure_fn(
        CommandSig::new(
            "bad_any_ret",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Any,
        ),
        stub_int_handler,
    );
    let err =
        declare_with(&any_ret, "f", "(fn [x] (+ x 1))").expect_err("Any return must be rejected");
    assert!(err.message.contains("Any"), "got: {}", err.message);

    let pipe_param = Dialect::new().pure_fn(
        CommandSig::new(
            "bad_pipe_param",
            vec![CommandType::Scalar(BoundaryType::pipe(BoundaryType::Int))],
            CommandType::Scalar(BoundaryType::Int),
        ),
        stub_int_handler,
    );
    let err = declare_with(&pipe_param, "f", "(fn [x] (+ x 1))")
        .expect_err("Pipe parameter must be rejected");
    assert!(err.message.contains("Pipe"), "got: {}", err.message);

    let pipe_ret = Dialect::new().pure_fn(
        CommandSig::new(
            "bad_pipe_ret",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::pipe(BoundaryType::Int)),
        ),
        stub_int_handler,
    );
    let err =
        declare_with(&pipe_ret, "f", "(fn [x] (+ x 1))").expect_err("Pipe return must be rejected");
    assert!(err.message.contains("Pipe"), "got: {}", err.message);

    let dup_pure = Dialect::new()
        .pure_fn(text_len_sig(), stub_int_handler)
        .pure_fn(text_len_sig(), stub_int_handler);
    let err = declare_with(&dup_pure, "f", "(fn [x] (+ x 1))")
        .expect_err("duplicate pure_fn name must be rejected");
    assert!(err.message.contains("duplicate"), "got: {}", err.message);

    let clash_cmd = Dialect::new()
        .command(text_len_sig())
        .pure_fn(text_len_sig(), stub_int_handler);
    let err = declare_with(&clash_cmd, "f", "(fn [x] (+ x 1))")
        .expect_err("pure_fn colliding with command must be rejected");
    assert!(err.message.contains("conflicts"), "got: {}", err.message);

    let clash_builtin = Dialect::new().pure_fn(
        CommandSig::new(
            "+",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ),
        stub_int_handler,
    );
    let err = declare_with(&clash_builtin, "f", "(fn [x] (+ x 1))")
        .expect_err("pure_fn colliding with builtin must be rejected");
    assert!(err.message.contains("builtin"), "got: {}", err.message);
}

#[test]
fn given_pure_fn_in_first_class_and_partial_positions_when_declared_then_type_checks_pure() {
    let dialect = Dialect::new()
        .pure_fn(text_len_sig(), stub_int_handler)
        .pure_fn(add_pair_sig(), stub_int_handler);

    let mapped = declare_with(&dialect, "lens", "(fn [xs] (map text/len_host xs))")
        .expect("first-class pure_fn in map must compile");
    assert_eq!(
        mapped.signature().to_string(),
        "((list text)) -> (list int)"
    );
    assert!(mapped.signature().effects.is_pure());

    let partially = declare_with(
        &dialect,
        "add_ten",
        "(fn [x] (let [f (partial math/add_pair x)] (f 10)))",
    )
    .expect("partial on pure_fn must compile");
    assert_eq!(partially.signature().to_string(), "(int) -> int");
    assert!(partially.signature().effects.is_pure());
}

#[test]
fn given_pure_fn_when_querying_free_symbols_then_pure_fn_excluded() {
    let dialect = Dialect::new().pure_fn(text_len_sig(), stub_int_handler);
    let free = free_symbols(&dialect, "(fn [s] (+ (text/len_host s) (helper_fn s)))")
        .expect("free_symbols must succeed");
    assert_eq!(free, BTreeSet::from(["helper_fn".to_string()]));
}

#[cfg(feature = "modules")]
#[test]
fn given_pure_fn_when_using_resolver_and_module_then_pure_fn_excluded_and_typed_pure() {
    use crate::{declare_module, declare_with_resolver, ResolverOptions};

    let dialect = Dialect::new().pure_fn(text_len_sig(), stub_int_handler);
    let mut asked = Vec::new();
    let resolved = declare_with_resolver(
        &dialect,
        &ResolverOptions::default(),
        "entry",
        "(fn [s] (+ (text/len_host s) (bonus s)))",
        |name| {
            asked.push(name.to_string());
            if name == "bonus" {
                Ok(Some("(fn [t] (text/len_host t))".to_string()))
            } else {
                Ok(None)
            }
        },
    )
    .expect("declare_with_resolver must resolve helper without asking for pure_fn");

    assert_eq!(asked, vec!["bonus".to_string()]);
    assert_eq!(resolved.compiled.signature().to_string(), "(text) -> int");
    assert!(resolved.compiled.signature().effects.is_pure());

    let module = declare_module(&dialect, "m", "(def measure (fn [s] (text/len_host s)))")
        .expect("declare_module must type-check pure_fn as pure");
    let f = module.get("measure").expect("measure exported");
    assert_eq!(f.signature().to_string(), "(text) -> int");
    assert!(f.signature().effects.is_pure());
}

#[test]
fn given_dialect_with_pure_fn_then_is_send_sync_clone_debug() {
    fn assert_bounds<T: Send + Sync + Clone + std::fmt::Debug>() {}
    assert_bounds::<Dialect>();

    let arc_handler: Arc<dyn HostPureFn> = Arc::new(StaticScaler { factor: 3 });
    let dialect = Dialect::new()
        .pure_fn_arc(
            CommandSig::new(
                "scale3",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ),
            arc_handler,
        )
        .pure_fn(
            CommandSig::new(
                "scale5",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ),
            StaticScaler { factor: 5 },
        );

    let cloned = dialect.clone();
    assert_eq!(cloned.pure_fns().len(), 2);
    let dbg = format!("{cloned:?}");
    assert!(dbg.contains("pure_fns"));
    assert!(dbg.contains("scale3"));
    assert!(dbg.contains("scale5"));

    fn assert_compiled_bounds<T: Send + Sync + std::fmt::Debug>() {}
    assert_compiled_bounds::<crate::CompiledFn>();
    let compiled = declare_with(&dialect, "s", "(fn [x] (scale3 x))").unwrap();
    let cdbg = format!("{compiled:?}");
    assert!(cdbg.contains("host_pure_fns"));
}

#[test]
fn given_host_call_context_when_charging_fuel_budget_and_checking_cancel_then_behaves_correctly() {
    struct CountingBudget {
        charged: AtomicUsize,
        limit: usize,
    }
    impl Budget for CountingBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            let prev = self.charged.fetch_add(bytes, Ordering::Relaxed);
            if prev + bytes > self.limit {
                self.charged.fetch_sub(bytes, Ordering::Relaxed);
                Err(BudgetExceeded)
            } else {
                Ok(())
            }
        }
        fn release(&self, bytes: usize) {
            self.charged.fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    let budget = CountingBudget {
        charged: AtomicUsize::new(0),
        limit: 128,
    };
    let cancelled = AtomicBool::new(false);
    let cancel_fn = || cancelled.load(Ordering::Relaxed);
    let mut fuel = 10u64;

    let mut ctx = HostCallContext::new(&mut fuel, &budget, &cancel_fn);
    assert_eq!(ctx.fuel_remaining(), 10);
    assert!(!ctx.fuel_exhausted());
    assert!(!ctx.is_cancelled());

    ctx.charge_fuel(4).expect("4 <= 10");
    assert_eq!(ctx.fuel_remaining(), 6);
    assert!(!ctx.fuel_exhausted());

    ctx.budget().charge(64).expect("64 <= 128");
    assert_eq!(ctx.budget().charge(100), Err(BudgetExceeded));
    ctx.budget().release(64);

    cancelled.store(true, Ordering::Relaxed);
    assert!(ctx.is_cancelled());

    let err = ctx.charge_fuel(7).expect_err("7 > 6 must exhaust fuel");
    assert_eq!(err, HostFuelExhausted);
    assert_eq!(ctx.fuel_remaining(), 0);
    assert!(ctx.fuel_exhausted());

    let err_from_str: HostPureError = "boom".into();
    assert_eq!(err_from_str.message(), "boom");
    assert_eq!(err_from_str.to_string(), "boom");

    let err_from_string: HostPureError = String::from("owned").into();
    assert_eq!(err_from_string.message(), "owned");

    let err_from_fuel: HostPureError = HostFuelExhausted.into();
    assert!(!err_from_fuel.message().is_empty());

    let err_from_budget: HostPureError = BudgetExceeded.into();
    assert!(!err_from_budget.message().is_empty());

    let mut fuel2 = 5u64;
    let never = || false;
    let mut ctx2 = HostCallContext::new(&mut fuel2, &Unlimited, &never);
    let handler = StaticScaler { factor: 4 };
    assert_eq!(
        handler.call(&[Value::Int(6)], &mut ctx2),
        Ok(Value::Int(24))
    );
    assert_eq!(ctx2.fuel_remaining(), 4);
}

struct CapBudget {
    used: AtomicUsize,
    limit: usize,
}

impl CapBudget {
    fn new(limit: usize) -> Self {
        Self {
            used: AtomicUsize::new(0),
            limit,
        }
    }
}

impl Budget for CapBudget {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        let prev = self.used.fetch_add(bytes, Ordering::Relaxed);
        if prev.saturating_add(bytes) > self.limit {
            self.used.fetch_sub(bytes, Ordering::Relaxed);
            Err(BudgetExceeded)
        } else {
            Ok(())
        }
    }

    fn release(&self, bytes: usize) {
        self.used.fetch_sub(bytes, Ordering::Relaxed);
    }
}

#[test]
fn given_pure_fn_returning_scalar_record_list_option_unit_enum_when_called_then_values_match() {
    let outcome_ty = CommandType::enum_type(
        "Outcome",
        BTreeMap::from([
            ("Ok".to_string(), None),
            ("Err".to_string(), Some(BoundaryType::Text)),
        ]),
    );
    let rec_ty = CommandType::record(BTreeMap::from([
        ("len".to_string(), CommandType::Scalar(BoundaryType::Int)),
        ("upper".to_string(), CommandType::Scalar(BoundaryType::Text)),
    ]));
    let list_ty = CommandType::list(CommandType::Scalar(BoundaryType::Int));
    let opt_ty = CommandType::Option(BoundaryType::Int);

    let dialect = Dialect::new()
        .pure_fn(
            text_len_sig(),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Text(s)] => Ok(Value::Int(s.len() as i64)),
                _ => Err(HostPureError::new("expected text")),
            },
        )
        .pure_fn(
            CommandSig::new(
                "text/info",
                vec![CommandType::Scalar(BoundaryType::Text)],
                rec_ty,
            ),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Text(s)] => Ok(Value::Record(Arc::new(BTreeMap::from([
                    (Arc::from("len"), Value::Int(s.len() as i64)),
                    (Arc::from("upper"), Value::Text(Arc::from(s.to_uppercase()))),
                ])))),
                _ => Err(HostPureError::new("expected text")),
            },
        )
        .pure_fn(
            CommandSig::new(
                "math/range3",
                vec![CommandType::Scalar(BoundaryType::Int)],
                list_ty,
            ),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Int(n)] => Ok(Value::list(vec![
                    Value::Int(*n),
                    Value::Int(n + 1),
                    Value::Int(n + 2),
                ])),
                _ => Err(HostPureError::new("expected int")),
            },
        )
        .pure_fn(
            CommandSig::new(
                "math/half_even",
                vec![CommandType::Scalar(BoundaryType::Int)],
                opt_ty,
            ),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Int(n)] if n % 2 == 0 => Ok(Value::some(Value::Int(n / 2))),
                [Value::Int(_)] => Ok(Value::nil()),
                _ => Err(HostPureError::new("expected int")),
            },
        )
        .pure_fn(
            CommandSig::new(
                "noop/unit",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::unit(),
            ),
            |_args: &[Value], _ctx: &mut HostCallContext<'_>| Ok(Value::Unit),
        )
        .pure_fn(
            CommandSig::new(
                "check/sign",
                vec![CommandType::Scalar(BoundaryType::Int)],
                outcome_ty,
            ),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Int(n)] if *n >= 0 => Ok(Value::variant("Outcome", "Ok", None)),
                [Value::Int(_)] => Ok(Value::variant(
                    "Outcome",
                    "Err",
                    Some(Value::Text(Arc::from("negative"))),
                )),
                _ => Err(HostPureError::new("expected int")),
            },
        );

    let limits = Limits::unbounded(10_000);

    let f_scalar = declare_with(&dialect, "f_scalar", "(fn [s] (+ 1 (text/len_host s)))").unwrap();
    let out = f_scalar.call(&[Value::Text(Arc::from("hello"))], &limits);
    assert_eq!(out.result, Ok(Value::Int(6)));

    let f_rec = declare_with(
        &dialect,
        "f_rec",
        "(fn [s] (let [r (text/info s)] (:upper r)))",
    )
    .unwrap();
    assert_eq!(
        f_rec.call(&[Value::Text(Arc::from("abc"))], &limits).result,
        Ok(Value::Text(Arc::from("ABC")))
    );

    let f_list = declare_with(&dialect, "f_list", "(fn [n] (math/range3 n))").unwrap();
    assert_eq!(
        f_list.call(&[Value::Int(10)], &limits).result,
        Ok(Value::list(vec![
            Value::Int(10),
            Value::Int(11),
            Value::Int(12)
        ]))
    );

    let f_opt = declare_with(&dialect, "f_opt", "(fn [n] (math/half_even n))").unwrap();
    assert_eq!(
        f_opt.call(&[Value::Int(8)], &limits).result,
        Ok(Value::some(Value::Int(4)))
    );
    assert_eq!(
        f_opt.call(&[Value::Int(7)], &limits).result,
        Ok(Value::nil())
    );

    let f_unit = declare_with(&dialect, "f_unit", "(fn [n] (noop/unit n))").unwrap();
    assert_eq!(
        f_unit.call(&[Value::Int(1)], &limits).result,
        Ok(Value::Unit)
    );

    let f_enum = declare_with(&dialect, "f_enum", "(fn [n] (check/sign n))").unwrap();
    assert_eq!(
        f_enum.call(&[Value::Int(5)], &limits).result,
        Ok(Value::variant("Outcome", "Ok", None))
    );
    assert_eq!(
        f_enum.call(&[Value::Int(-2)], &limits).result,
        Ok(Value::variant(
            "Outcome",
            "Err",
            Some(Value::Text(Arc::from("negative")))
        ))
    );
}

#[test]
fn given_pure_fn_in_tail_position_when_called_then_executes_and_returns_result() {
    let dialect = Dialect::new().pure_fn(
        add_pair_sig(),
        |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
            [Value::Int(a), Value::Int(b)] => Ok(Value::Int(a + b)),
            _ => Err(HostPureError::new("expected two ints")),
        },
    );

    let f = declare_with(
        &dialect,
        "tail_sum",
        "(fn [n acc] (if (<= n 0) (math/add_pair acc 100) (tail_sum (- n 1) (+ acc n))))",
    )
    .unwrap();
    let out = f.call(&[Value::Int(5), Value::Int(0)], &Limits::unbounded(10_000));
    assert_eq!(out.result, Ok(Value::Int(115)));
}

#[test]
fn given_pure_fn_in_first_class_map_and_partial_when_called_then_executes() {
    let dialect = Dialect::new()
        .pure_fn(
            text_len_sig(),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Text(s)] => Ok(Value::Int(s.len() as i64)),
                _ => Err(HostPureError::new("expected text")),
            },
        )
        .pure_fn(
            add_pair_sig(),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Int(a), Value::Int(b)] => Ok(Value::Int(a + b)),
                _ => Err(HostPureError::new("expected two ints")),
            },
        );
    let limits = Limits::unbounded(10_000);

    let f_map = declare_with(&dialect, "lens", "(fn [xs] (map text/len_host xs))").unwrap();
    let input = Value::list(vec![
        Value::Text(Arc::from("a")),
        Value::Text(Arc::from("bbb")),
        Value::Text(Arc::from("cc")),
    ]);
    assert_eq!(
        f_map.call(&[input], &limits).result,
        Ok(Value::list(vec![
            Value::Int(1),
            Value::Int(3),
            Value::Int(2)
        ]))
    );

    let f_partial = declare_with(
        &dialect,
        "add_ten",
        "(fn [x] (let [f (partial math/add_pair x)] (f 10)))",
    )
    .unwrap();
    assert_eq!(
        f_partial.call(&[Value::Int(32)], &limits).result,
        Ok(Value::Int(42))
    );

    let f_val = declare_with(
        &dialect,
        "indirect_len",
        "(fn [s] (let [g text/len_host] (g s)))",
    )
    .unwrap();
    assert_eq!(
        f_val
            .call(&[Value::Text(Arc::from("rust"))], &limits)
            .result,
        Ok(Value::Int(4))
    );
}

#[test]
fn given_pure_fn_charging_fuel_when_fuel_exceeded_then_returns_call_error_fuel() {
    let dialect = Dialect::new().pure_fn(
        CommandSig::new(
            "work/burn",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ),
        |args: &[Value], ctx: &mut HostCallContext<'_>| match args {
            [Value::Int(cost)] => {
                ctx.charge_fuel(*cost as u64)?;
                Ok(Value::Int(*cost))
            }
            _ => Err(HostPureError::new("expected int")),
        },
    );

    let f = declare_with(&dialect, "burn", "(fn [n] (work/burn n))").unwrap();

    let ok_out = f.call(&[Value::Int(50)], &Limits::unbounded(1_000));
    assert_eq!(ok_out.result, Ok(Value::Int(50)));
    assert!(
        ok_out.fuel_used >= 51,
        "expected fuel_used >= 51, got {}",
        ok_out.fuel_used
    );

    let oom_fuel = f.call(&[Value::Int(500)], &Limits::unbounded(100));
    assert_eq!(oom_fuel.result, Err(CallError::Fuel));
}

#[test]
fn given_pure_fn_exceeding_budget_when_called_then_returns_call_error_memory() {
    let dialect = Dialect::new()
        .pure_fn(
            CommandSig::new(
                "mem/charge",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ),
            |args: &[Value], ctx: &mut HostCallContext<'_>| match args {
                [Value::Int(bytes)] => {
                    ctx.budget().charge(*bytes as usize)?;
                    ctx.budget().release(*bytes as usize);
                    Ok(Value::Int(*bytes))
                }
                _ => Err(HostPureError::new("expected int")),
            },
        )
        .pure_fn(
            CommandSig::new(
                "mem/big_text",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Text),
            ),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Int(len)] => Ok(Value::Text(Arc::from("x".repeat(*len as usize)))),
                _ => Err(HostPureError::new("expected int")),
            },
        );

    let f_charge = declare_with(&dialect, "f_charge", "(fn [n] (mem/charge n))").unwrap();
    let tight = CapBudget::new(1024);
    let limits = Limits::unbounded(10_000).with_budget(&tight);
    assert_eq!(
        f_charge.call(&[Value::Int(2048)], &limits).result,
        Err(CallError::Memory)
    );

    let f_big = declare_with(&dialect, "f_big", "(fn [n] (mem/big_text n))").unwrap();
    let tight2 = CapBudget::new(512);
    let limits2 = Limits::unbounded(10_000).with_budget(&tight2);
    assert_eq!(
        f_big.call(&[Value::Int(2048)], &limits2).result,
        Err(CallError::Memory)
    );
}

#[test]
fn given_pure_fn_when_cancelled_then_is_cancelled_is_true_and_returns_call_error_cancelled() {
    let saw_cancelled = Arc::new(AtomicBool::new(false));
    let saw_clone = Arc::clone(&saw_cancelled);

    let dialect = Dialect::new().pure_fn(
        CommandSig::new(
            "work/check_cancel",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ),
        move |args: &[Value], ctx: &mut HostCallContext<'_>| {
            if ctx.is_cancelled() {
                saw_clone.store(true, Ordering::Relaxed);
                return Err(HostPureError::new("cancelled in host"));
            }
            Ok(args[0].clone())
        },
    );

    let f = declare_with(&dialect, "check_c", "(fn [n] (work/check_cancel n))").unwrap();
    let cancelled = AtomicBool::new(true);
    let cancel_fn = || cancelled.load(Ordering::Relaxed);
    let limits = Limits::unbounded(10_000).with_cancel(&cancel_fn);

    let out = f.call(&[Value::Int(7)], &limits);
    assert!(saw_cancelled.load(Ordering::Relaxed));
    assert_eq!(out.result, Err(CallError::Cancelled));
}

#[test]
fn given_pure_fn_returning_host_error_when_wrapped_in_recover_then_maps_to_body_and_is_not_caught()
{
    let dialect = Dialect::new().pure_fn(
        CommandSig::new(
            "boom/fail",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ),
        |_args: &[Value], _ctx: &mut HostCallContext<'_>| {
            Err(HostPureError::new("deterministic host fault"))
        },
    );

    let f = declare_with(
        &dialect,
        "try_boom",
        "(fn [n] (recover (boom/fail n) _ 999))",
    )
    .unwrap();
    let out = f.call(&[Value::Int(1)], &Limits::unbounded(10_000));
    match out.result {
        Err(CallError::Body { reason, .. }) => {
            assert!(
                reason.contains("deterministic host fault"),
                "unexpected reason: {reason}"
            );
        }
        other => panic!("expected CallError::Body, got {other:?}"),
    }
}

#[test]
fn given_pure_fn_returning_wrong_value_type_when_called_then_rejected_with_call_error_body() {
    let dialect = Dialect::new().pure_fn(
        text_len_sig(),
        |_args: &[Value], _ctx: &mut HostCallContext<'_>| Ok(Value::Text(Arc::from("not an int"))),
    );

    let f = declare_with(&dialect, "bad_ret", "(fn [s] (text/len_host s))").unwrap();
    let out = f.call(&[Value::Text(Arc::from("hi"))], &Limits::unbounded(10_000));
    match out.result {
        Err(CallError::Body { reason, .. }) => {
            assert!(
                reason.contains("text/len_host") && reason.contains("text"),
                "unexpected reason: {reason}"
            );
        }
        other => panic!("expected CallError::Body on type mismatch, got {other:?}"),
    }
}

#[test]
fn given_pure_fn_when_executed_via_step_step_cached_and_step_batch_then_runs_synchronously() {
    let dialect = Dialect::new().pure_fn(
        text_len_sig(),
        |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
            [Value::Text(s)] => Ok(Value::Int(s.len() as i64)),
            _ => Err(HostPureError::new("expected text")),
        },
    );

    let f = declare_with(&dialect, "measure", "(fn [s] (+ 10 (text/len_host s)))").unwrap();
    let arg = [Value::Text(Arc::from("klisp"))];
    let chain = ChainLimits::new(Limits::unbounded(10_000));
    let journal = Journal::new();

    assert_eq!(
        f.step(&arg, &journal, &chain).result,
        Ok(StepResult::Done(Value::Int(15)))
    );

    let mut cache = IoCache::new();
    assert_eq!(
        f.step_cached(&arg, &journal, &mut cache, &chain).result,
        Ok(StepResult::Done(Value::Int(15)))
    );

    let batch = f.step_batch(&arg, &journal, &chain);
    assert_eq!(
        batch.result,
        Ok(crate::BatchStepResult::Done(Value::Int(15)))
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_pure_fn_in_module_and_resolver_when_called_then_executes_synchronously() {
    use crate::{declare_module, declare_with_resolver, ResolverOptions};

    let dialect = Dialect::new().pure_fn(
        text_len_sig(),
        |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
            [Value::Text(s)] => Ok(Value::Int(s.len() as i64)),
            _ => Err(HostPureError::new("expected text")),
        },
    );
    let limits = Limits::unbounded(10_000);

    let resolved = declare_with_resolver(
        &dialect,
        &ResolverOptions::default(),
        "entry",
        "(fn [s] (+ (text/len_host s) (bonus s)))",
        |name| {
            if name == "bonus" {
                Ok(Some("(fn [t] (* 2 (text/len_host t)))".to_string()))
            } else {
                Ok(None)
            }
        },
    )
    .unwrap();
    assert_eq!(
        resolved
            .compiled
            .call(&[Value::Text(Arc::from("abcd"))], &limits)
            .result,
        Ok(Value::Int(12))
    );

    let module = declare_module(
        &dialect,
        "m",
        "(def measure (fn [s] (+ 1 (text/len_host s))))",
    )
    .unwrap();
    let f = module.get("measure").unwrap();
    assert_eq!(
        f.call(&[Value::Text(Arc::from("hello"))], &limits).result,
        Ok(Value::Int(6))
    );
}

#[test]
fn given_pure_fn_in_pipe_map_when_invoked_via_apply_func_then_executes_synchronously() {
    use crate::PipeStage;

    let dialect = Dialect::new().pure_fn(
        text_len_sig(),
        |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
            [Value::Text(s)] => Ok(Value::Int(s.len() as i64)),
            _ => Err(HostPureError::new("expected text")),
        },
    );
    let f = declare_with(
        &dialect,
        "len_pipe",
        "(fn [xs] (pipe/map (pipe/from_list xs) text/len_host))",
    )
    .unwrap();
    let limits = Limits::unbounded(10_000);
    let out = f
        .call(&[Value::list(vec![Value::Text(Arc::from("hi"))])], &limits)
        .result
        .unwrap();
    let Value::Pipe(ref pipe) = out else {
        panic!("expected Pipe value, got {out:?}");
    };
    let stages: Vec<&PipeStage> = pipe.0.stages().collect();
    let Some(PipeStage::Map(func)) = stages.last() else {
        panic!("expected PipeStage::Map, got {stages:?}");
    };
    assert!(!f.func_has_effects(func));
    let applied = f.apply_func(func, &[Value::Text(Arc::from("world"))], &limits);
    assert_eq!(applied.result, Ok(Value::Int(5)));
}

#[test]
fn given_pure_fn_artifact_with_call_tail_call_first_class_partial_when_reloaded_with_dialect_then_executes_identically(
) {
    let compile_dialect = Dialect::new()
        .pure_fn(
            text_len_sig(),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Text(s)] => Ok(Value::Int(s.len() as i64)),
                _ => Err(HostPureError::new("expected text")),
            },
        )
        .pure_fn(
            add_pair_sig(),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Int(a), Value::Int(b)] => Ok(Value::Int(a + b)),
                _ => Err(HostPureError::new("expected two ints")),
            },
        );

    let reload_dialect = Dialect::new()
        .pure_fn(
            CommandSig::new(
                "extra/unused",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ),
            stub_int_handler,
        )
        .pure_fn(
            add_pair_sig(),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Int(a), Value::Int(b)] => Ok(Value::Int(a + b)),
                _ => Err(HostPureError::new("expected two ints")),
            },
        )
        .pure_fn(
            text_len_sig(),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                [Value::Text(s)] => Ok(Value::Int(s.len() as i64)),
                _ => Err(HostPureError::new("expected text")),
            },
        );

    let limits = Limits::unbounded(10_000);

    let f_call = declare_with(
        &compile_dialect,
        "f_call",
        "(fn [s] (+ 1 (text/len_host s)))",
    )
    .unwrap();
    let call_text = f_call.to_artifact_text();
    assert!(call_text.contains(":host_pure_fns"));
    let f_call_reloaded =
        CompiledFn::from_artifact_text_with_dialect(&reload_dialect, &call_text).unwrap();
    assert_eq!(f_call_reloaded.signature(), f_call.signature());
    assert_eq!(
        f_call_reloaded
            .call(&[Value::Text(Arc::from("hello"))], &limits)
            .result,
        Ok(Value::Int(6))
    );

    let f_tail = declare_with(
        &compile_dialect,
        "f_tail",
        "(fn [n acc] (if (<= n 0) (math/add_pair acc 100) (f_tail (- n 1) (+ acc n))))",
    )
    .unwrap();
    let tail_text = f_tail.to_artifact_text();
    assert!(tail_text.contains("tail_call_host_pure"));
    let f_tail_reloaded = CompiledFn::from_artifact_text_with_dialect_and_limits(
        &reload_dialect,
        &tail_text,
        SourceLimits::default(),
    )
    .unwrap();
    assert_eq!(
        f_tail_reloaded
            .call(&[Value::Int(5), Value::Int(0)], &limits)
            .result,
        Ok(Value::Int(115))
    );

    let f_map = declare_with(
        &compile_dialect,
        "f_map",
        "(fn [xs] (map text/len_host xs))",
    )
    .unwrap();
    let map_text = f_map.to_artifact_text();
    let f_map_reloaded =
        CompiledFn::from_artifact_text_with_dialect(&reload_dialect, &map_text).unwrap();
    let input = Value::list(vec![
        Value::Text(Arc::from("a")),
        Value::Text(Arc::from("bbb")),
    ]);
    assert_eq!(
        f_map_reloaded.call(&[input], &limits).result,
        Ok(Value::list(vec![Value::Int(1), Value::Int(3)]))
    );

    let f_partial = declare_with(
        &compile_dialect,
        "f_partial",
        "(fn [x] (let [g (partial math/add_pair x)] (g 10)))",
    )
    .unwrap();
    let partial_text = f_partial.to_artifact_text();
    let f_partial_reloaded =
        CompiledFn::from_artifact_text_with_dialect(&reload_dialect, &partial_text).unwrap();
    assert_eq!(
        f_partial_reloaded.call(&[Value::Int(32)], &limits).result,
        Ok(Value::Int(42))
    );
}

#[test]
fn given_pure_artifact_without_pure_fns_when_serialized_then_omits_host_pure_fns_and_loads_cleanly()
{
    let plain_dialect = Dialect::new();
    let f = declare_with(&plain_dialect, "inc", "(fn [x] (+ x 1))").unwrap();
    let text = f.to_artifact_text();
    assert!(
        !text.contains(":host_pure_fns"),
        "artifact without pure_fns must omit :host_pure_fns for v3 compatibility"
    );

    let limits = Limits::unbounded(10_000);
    let loaded_plain = CompiledFn::from_artifact_text(&text).unwrap();
    assert_eq!(
        loaded_plain.call(&[Value::Int(41)], &limits).result,
        Ok(Value::Int(42))
    );

    let dialect_with_pure = Dialect::new().pure_fn(text_len_sig(), stub_int_handler);
    let loaded_with_dialect =
        CompiledFn::from_artifact_text_with_dialect(&dialect_with_pure, &text).unwrap();
    assert_eq!(
        loaded_with_dialect.call(&[Value::Int(41)], &limits).result,
        Ok(Value::Int(42))
    );
}

#[test]
fn given_artifact_with_host_pure_fns_when_loaded_without_dialect_then_fails_with_invalid_format() {
    let dialect = Dialect::new().pure_fn(text_len_sig(), stub_int_handler);
    let f = declare_with(&dialect, "measure", "(fn [s] (text/len_host s))").unwrap();
    let text = f.to_artifact_text();

    match CompiledFn::from_artifact_text(&text) {
        Err(ArtifactError::InvalidFormat(msg)) => {
            assert!(
                msg.contains("text/len_host"),
                "expected missing fn name in error, got: {msg}"
            );
        }
        other => panic!("expected ArtifactError::InvalidFormat, got {other:?}"),
    }

    match CompiledFn::from_artifact_text_with(&text, SourceLimits::default()) {
        Err(ArtifactError::InvalidFormat(msg)) => {
            assert!(
                msg.contains("text/len_host"),
                "expected missing fn name in error, got: {msg}"
            );
        }
        other => panic!("expected ArtifactError::InvalidFormat, got {other:?}"),
    }
}

#[test]
fn given_artifact_with_host_pure_fns_when_dialect_missing_fn_then_fails_with_invalid_format() {
    let compile_dialect = Dialect::new()
        .pure_fn(text_len_sig(), stub_int_handler)
        .pure_fn(add_pair_sig(), stub_int_handler);
    let f = declare_with(
        &compile_dialect,
        "both",
        "(fn [s] (math/add_pair (text/len_host s) 1))",
    )
    .unwrap();
    let text = f.to_artifact_text();

    let partial_dialect = Dialect::new().pure_fn(add_pair_sig(), stub_int_handler);
    match CompiledFn::from_artifact_text_with_dialect(&partial_dialect, &text) {
        Err(ArtifactError::InvalidFormat(msg)) => {
            assert!(
                msg.contains("text/len_host"),
                "expected missing fn name in error, got: {msg}"
            );
        }
        other => panic!("expected ArtifactError::InvalidFormat, got {other:?}"),
    }
}

#[test]
fn given_artifact_with_host_pure_fns_when_dialect_sig_mismatches_then_fails_with_invalid_format() {
    let compile_dialect = Dialect::new().pure_fn(text_len_sig(), stub_int_handler);
    let f = declare_with(&compile_dialect, "measure", "(fn [s] (text/len_host s))").unwrap();
    let text = f.to_artifact_text();

    let wrong_param = Dialect::new().pure_fn(
        CommandSig::new(
            "text/len_host",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ),
        stub_int_handler,
    );
    match CompiledFn::from_artifact_text_with_dialect(&wrong_param, &text) {
        Err(ArtifactError::InvalidFormat(msg)) => {
            assert!(msg.contains("text/len_host"), "got: {msg}");
        }
        other => panic!("expected InvalidFormat on param mismatch, got {other:?}"),
    }

    let wrong_ret = Dialect::new().pure_fn(
        CommandSig::new(
            "text/len_host",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Text),
        ),
        stub_int_handler,
    );
    match CompiledFn::from_artifact_text_with_dialect(&wrong_ret, &text) {
        Err(ArtifactError::InvalidFormat(msg)) => {
            assert!(msg.contains("text/len_host"), "got: {msg}");
        }
        other => panic!("expected InvalidFormat on return mismatch, got {other:?}"),
    }

    let wrong_arity = Dialect::new().pure_fn(
        CommandSig::new(
            "text/len_host",
            vec![
                CommandType::Scalar(BoundaryType::Text),
                CommandType::Scalar(BoundaryType::Text),
            ],
            CommandType::Scalar(BoundaryType::Int),
        ),
        stub_int_handler,
    );
    match CompiledFn::from_artifact_text_with_dialect(&wrong_arity, &text) {
        Err(ArtifactError::InvalidFormat(msg)) => {
            assert!(msg.contains("text/len_host"), "got: {msg}");
        }
        other => panic!("expected InvalidFormat on arity mismatch, got {other:?}"),
    }
}

#[test]
fn given_crafted_artifact_with_oob_call_host_pure_index_or_wrong_argc_then_fails_invalid_format() {
    let dialect = Dialect::new()
        .pure_fn(text_len_sig(), stub_int_handler)
        .pure_fn(add_pair_sig(), stub_int_handler);

    let f_call = declare_with(&dialect, "f_call", "(fn [s] (+ 1 (text/len_host s)))").unwrap();
    let call_text = f_call.to_artifact_text();
    assert!(call_text.contains(r#"["call_host_pure" 0 1]"#));

    let oob_call = call_text.replace(r#"["call_host_pure" 0 1]"#, r#"["call_host_pure" 5 1]"#);
    assert!(matches!(
        CompiledFn::from_artifact_text_with_dialect(&dialect, &oob_call),
        Err(ArtifactError::InvalidFormat(_))
    ));

    let bad_argc_call = call_text.replace(r#"["call_host_pure" 0 1]"#, r#"["call_host_pure" 0 2]"#);
    assert!(matches!(
        CompiledFn::from_artifact_text_with_dialect(&dialect, &bad_argc_call),
        Err(ArtifactError::InvalidFormat(_))
    ));

    let f_tail = declare_with(&dialect, "f_tail", "(fn [a b] (math/add_pair a b))").unwrap();
    let tail_text = f_tail.to_artifact_text();
    assert!(tail_text.contains(r#"["tail_call_host_pure" 1 2]"#));

    let oob_tail = tail_text.replace(
        r#"["tail_call_host_pure" 1 2]"#,
        r#"["tail_call_host_pure" 9 2]"#,
    );
    assert!(matches!(
        CompiledFn::from_artifact_text_with_dialect(&dialect, &oob_tail),
        Err(ArtifactError::InvalidFormat(_))
    ));

    let bad_argc_tail = tail_text.replace(
        r#"["tail_call_host_pure" 1 2]"#,
        r#"["tail_call_host_pure" 1 1]"#,
    );
    assert!(matches!(
        CompiledFn::from_artifact_text_with_dialect(&dialect, &bad_argc_tail),
        Err(ArtifactError::InvalidFormat(_))
    ));
}
