use crate::{
    declare_with, free_symbols, BoundaryType, Budget, BudgetExceeded, CommandSig, CommandType,
    Dialect, HostCallContext, HostFuelExhausted, HostPureError, HostPureFn, Unlimited, Value,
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
