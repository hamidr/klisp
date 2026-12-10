use crate::{
    declare_with, ArityConstraint, BoundaryType, Dialect, EffectPolicy, FailPolicy, IoPolicy,
    ParamConstraint, PipePolicy, ReturnConstraint, SignatureContract,
};
use std::collections::BTreeMap;

fn trigger_event_open_record() -> BoundaryType {
    BoundaryType::open_record(BTreeMap::from([
        ("entity".to_string(), BoundaryType::Int),
        ("event".to_string(), BoundaryType::Text),
    ]))
}

#[test]
fn dialect_with_contract_preserves_send_sync_clone_debug() {
    fn assert_traits<T: Send + Sync + Clone + std::fmt::Debug>() {}
    assert_traits::<Dialect>();
    assert_traits::<SignatureContract>();

    let contract = SignatureContract::new()
        .with_arity(ArityConstraint::Exact(1))
        .with_param(0, ParamConstraint::Exact(trigger_event_open_record()))
        .with_return(ReturnConstraint::NonOptional(BoundaryType::Bool))
        .with_effects(EffectPolicy::pure());

    let dialect = Dialect::new().with_contract(contract.clone());
    assert_eq!(dialect.contract(), Some(&contract));
    assert_eq!(Dialect::new().contract(), None);

    let default_eff = EffectPolicy::default();
    assert_eq!(default_eff.io, IoPolicy::Allow);
    assert_eq!(default_eff.fails, FailPolicy::Allow);
    assert_eq!(default_eff.pipes, PipePolicy::Allow);

    let pure_eff = EffectPolicy::pure();
    assert_eq!(pure_eff.io, IoPolicy::Forbid);
    assert_eq!(pure_eff.fails, FailPolicy::Forbid);
    assert_eq!(pure_eff.pipes, PipePolicy::Forbid);
}

#[test]
fn arity_constraint_exact_accepts_matching_and_rejects_mismatch() {
    let dialect = Dialect::new()
        .with_contract(SignatureContract::new().with_arity(ArityConstraint::Exact(2)));

    let ok = declare_with(&dialect, "add", "(fn [a b] (+ a b))").expect("2 params");
    assert_eq!(ok.signature().params.len(), 2);

    let err_few = declare_with(&dialect, "one", "(fn [a] (+ a 1))").unwrap_err();
    assert!(
        err_few.message.contains("2"),
        "expected arity error mentioning 2, got: {}",
        err_few.message
    );
    assert_eq!(err_few.pos.map(|p| p.line), Some(1));

    let err_many = declare_with(&dialect, "three", "(fn [a b c] (+ a (+ b c)))").unwrap_err();
    assert!(
        err_many.message.contains("2"),
        "expected arity error mentioning 2, got: {}",
        err_many.message
    );
}

#[test]
fn arity_constraint_at_least_accepts_enough_and_rejects_too_few() {
    let dialect = Dialect::new()
        .with_contract(SignatureContract::new().with_arity(ArityConstraint::AtLeast(1)));

    let ok1 = declare_with(&dialect, "one", "(fn [a] (+ a 1))").expect("1 param");
    assert_eq!(ok1.signature().params.len(), 1);

    let ok2 = declare_with(&dialect, "two", "(fn [a b] (+ a b))").expect("2 params");
    assert_eq!(ok2.signature().params.len(), 2);

    let err0 = declare_with(&dialect, "zero", "(fn [] 42)").unwrap_err();
    assert!(
        err0.message.contains("1"),
        "expected arity error mentioning 1, got: {}",
        err0.message
    );
}

#[test]
fn open_record_param_infers_extra_fields_and_preserves_unread_base_fields() {
    let dialect = Dialect::new().with_contract(
        SignatureContract::new()
            .with_arity(ArityConstraint::Exact(1))
            .with_param(0, ParamConstraint::Exact(trigger_event_open_record())),
    );

    let compiled = declare_with(
        &dialect,
        "on_signup",
        r#"(fn [ev] (str (:event ev) ":" (:email ev)))"#,
    )
    .expect("open record should infer extra :email field and preserve unread :entity");

    assert_eq!(
        compiled.signature().params,
        vec![BoundaryType::open_record(BTreeMap::from([
            ("email".to_string(), BoundaryType::Text),
            ("entity".to_string(), BoundaryType::Int),
            ("event".to_string(), BoundaryType::Text),
        ]))]
    );
    assert_eq!(compiled.signature().ret, BoundaryType::Text);
}

#[test]
fn open_record_param_accepts_keys_destructuring_and_preserves_base_fields() {
    let dialect = Dialect::new().with_contract(
        SignatureContract::new()
            .with_arity(ArityConstraint::Exact(1))
            .with_param(0, ParamConstraint::Exact(trigger_event_open_record())),
    );

    let compiled = declare_with(
        &dialect,
        "destructure_ev",
        r#"(fn [{:keys [event email]}] (str event ":" email))"#,
    )
    .expect("{:keys [event email]} should unify with OpenRecord contract");

    assert_eq!(
        compiled.signature().params,
        vec![BoundaryType::open_record(BTreeMap::from([
            ("email".to_string(), BoundaryType::Text),
            ("entity".to_string(), BoundaryType::Int),
            ("event".to_string(), BoundaryType::Text),
        ]))]
    );
}

#[test]
fn open_record_param_reports_type_error_at_offending_subexpression() {
    let dialect = Dialect::new().with_contract(
        SignatureContract::new()
            .with_arity(ArityConstraint::Exact(1))
            .with_param(0, ParamConstraint::Exact(trigger_event_open_record())),
    );

    let src = "(fn [ev]\n  (+ (:event ev) 1))";
    let err = declare_with(&dialect, "bad_add", src).unwrap_err();
    let pos = err.pos.expect("diagnostic should have source position");
    assert_eq!(
        pos.line, 2,
        "error should point at line 2 (+ expression), not root_pos line 1; got pos={pos:?}, msg={}",
        err.message
    );
    assert!(
        pos.col >= 3,
        "error col should be inside (+ ...), got pos={pos:?}, msg={}",
        err.message
    );
}

#[test]
fn param_constraint_any_pipe_matches_pipe_and_rejects_non_pipe() {
    let dialect = Dialect::new().with_contract(
        SignatureContract::new()
            .with_arity(ArityConstraint::Exact(1))
            .with_param(0, ParamConstraint::AnyPipe),
    );

    let ok = declare_with(
        &dialect,
        "inc_pipe",
        "(fn [p] (pipe/map p (fn [x] (+ x 1))))",
    )
    .expect("pipe parameter should satisfy AnyPipe");
    assert_eq!(
        ok.signature().params,
        vec![BoundaryType::pipe(BoundaryType::Int)]
    );

    let err = declare_with(&dialect, "not_pipe", "(fn [p]\n  (+ p 1))").unwrap_err();
    assert_eq!(
        err.pos.map(|p| p.line),
        Some(2),
        "non-pipe misuse should report at line 2, got: {:?}",
        err
    );
}

#[test]
fn param_constraint_scalar_accepts_scalars_and_rejects_compound() {
    let dialect = Dialect::new()
        .with_contract(SignatureContract::new().with_all_params(ParamConstraint::Scalar));

    let ok = declare_with(
        &dialect,
        "scalars",
        "(fn [i f b t] (if (and b (> (+ i 1) 0) (> (+ f 1.0) 0.0)) (str t \"!\") t))",
    )
    .expect("int, float, bool, text are all scalars");
    assert_eq!(
        ok.signature().params,
        vec![
            BoundaryType::Int,
            BoundaryType::Float,
            BoundaryType::Bool,
            BoundaryType::Text,
        ]
    );

    let err_list = declare_with(&dialect, "bad_list", "(fn [xs] (car xs))").unwrap_err();
    assert!(
        err_list.message.contains("scalar"),
        "expected scalar contract error, got: {}",
        err_list.message
    );

    let err_rec = declare_with(&dialect, "bad_rec", "(fn [r] (:a r))").unwrap_err();
    assert!(
        err_rec.message.contains("scalar"),
        "expected scalar contract error, got: {}",
        err_rec.message
    );
}

#[test]
fn specific_param_constraint_overrides_all_params() {
    let dialect = Dialect::new().with_contract(
        SignatureContract::new()
            .with_arity(ArityConstraint::Exact(2))
            .with_all_params(ParamConstraint::Scalar)
            .with_param(0, ParamConstraint::Exact(trigger_event_open_record())),
    );

    let ok = declare_with(&dialect, "mixed", "(fn [ev n] (+ (:entity ev) n))")
        .expect("param 0 OpenRecord overrides all_params Scalar");
    assert_eq!(ok.signature().params.len(), 2);
    assert_eq!(ok.signature().params[1], BoundaryType::Int);
}

#[test]
fn return_constraint_non_optional_bool_and_float() {
    let bool_dialect = Dialect::new().with_contract(
        SignatureContract::new().with_return(ReturnConstraint::NonOptional(BoundaryType::Bool)),
    );

    let ok_bool = declare_with(&bool_dialect, "pos", "(fn [x] (> x 0))").expect("returns bool");
    assert_eq!(ok_bool.signature().ret, BoundaryType::Bool);
    assert!(!ok_bool.signature().ret_optional);

    let err_opt = declare_with(
        &bool_dialect,
        "opt_bool",
        "(fn [x] (if (> x 0) (some true) nil))",
    )
    .unwrap_err();
    assert!(
        err_opt.message.contains("bool"),
        "expected bool return mismatch, got: {}",
        err_opt.message
    );

    let err_int = declare_with(&bool_dialect, "ret_int", "(fn [x] (+ x 1))").unwrap_err();
    assert!(
        err_int.message.contains("bool"),
        "expected bool return mismatch, got: {}",
        err_int.message
    );

    let float_dialect = Dialect::new().with_contract(
        SignatureContract::new().with_return(ReturnConstraint::NonOptional(BoundaryType::Float)),
    );

    let ok_float = declare_with(&float_dialect, "sum_f", "(fn [x y] (+ x y))")
        .expect("polymorphic + should unify with Float return contract");
    assert_eq!(
        ok_float.signature().params,
        vec![BoundaryType::Float, BoundaryType::Float]
    );
    assert_eq!(ok_float.signature().ret, BoundaryType::Float);
    assert!(!ok_float.signature().ret_optional);
}

#[test]
fn return_constraint_exact_option() {
    let dialect = Dialect::new().with_contract(SignatureContract::new().with_return(
        ReturnConstraint::Exact(BoundaryType::option(BoundaryType::Text)),
    ));

    let ok = declare_with(&dialect, "maybe_str", r#"(fn [b] (if b (some "ok") nil))"#)
        .expect("returns option text");
    assert_eq!(ok.signature().ret, BoundaryType::Text);
    assert!(ok.signature().ret_optional);

    let err = declare_with(&dialect, "plain_str", r#"(fn [b] (if b "a" "b"))"#).unwrap_err();
    assert!(
        err.message.contains("option") || err.message.contains("text?"),
        "expected option return mismatch, got: {}",
        err.message
    );
}

#[test]
fn return_constraint_pipe_record_accepts_superset_and_rejects_missing_or_wrong_field() {
    let dialect = Dialect::new().with_contract(SignatureContract::new().with_return(
        ReturnConstraint::PipeRecord(BTreeMap::from([("entity".to_string(), BoundaryType::Int)])),
    ));

    let ok = declare_with(
        &dialect,
        "scores",
        "(fn [xs] (pipe/map (pipe/from_list xs) (fn [id] {:entity id :score 1.0})))",
    )
    .expect("pipe of record containing :entity int should pass");
    assert_eq!(
        ok.signature().ret,
        BoundaryType::pipe(BoundaryType::record(BTreeMap::from([
            ("entity".to_string(), BoundaryType::Int),
            ("score".to_string(), BoundaryType::Float),
        ])))
    );

    let err_missing = declare_with(
        &dialect,
        "missing_entity",
        "(fn [xs] (pipe/map (pipe/from_list xs) (fn [s] {:score s})))",
    )
    .unwrap_err();
    assert!(
        err_missing.message.contains("entity") || err_missing.message.contains("return"),
        "expected missing :entity error, got: {}",
        err_missing.message
    );

    let err_wrong_ty = declare_with(
        &dialect,
        "wrong_entity",
        r#"(fn [xs] (pipe/map (pipe/from_list xs) (fn [s] {:entity (str s "!")})))"#,
    )
    .unwrap_err();
    assert!(
        err_wrong_ty.message.contains("int") || err_wrong_ty.message.contains("return"),
        "expected wrong :entity type error, got: {}",
        err_wrong_ty.message
    );

    let err_not_pipe = declare_with(&dialect, "not_pipe", "(fn [x] (+ x 1))").unwrap_err();
    assert!(
        err_not_pipe.message.contains("pipe") || err_not_pipe.message.contains("return"),
        "expected pipe return error, got: {}",
        err_not_pipe.message
    );
}

#[test]
fn return_constraint_scalar_accepts_scalars_and_rejects_compound() {
    let dialect = Dialect::new()
        .with_contract(SignatureContract::new().with_return(ReturnConstraint::Scalar));

    assert!(declare_with(&dialect, "ret_int", "(fn [x] (+ x 1))").is_ok());
    assert!(declare_with(&dialect, "ret_text", r#"(fn [x] (str x "!"))"#).is_ok());
    assert!(declare_with(&dialect, "ret_bool", "(fn [x] (> x 0))").is_ok());
    assert!(declare_with(&dialect, "ret_float", "(fn [x] (+ x 1.0))").is_ok());

    let err_unit = declare_with(&dialect, "ret_unit", "(fn [] unit)").unwrap_err();
    assert!(
        err_unit.message.contains("scalar"),
        "expected scalar return error, got: {}",
        err_unit.message
    );

    let err_opt = declare_with(&dialect, "ret_opt", "(fn [x] (some (+ x 1)))").unwrap_err();
    assert!(
        err_opt.message.contains("scalar"),
        "expected scalar return error, got: {}",
        err_opt.message
    );
}

#[test]
fn param_index_out_of_bounds_reports_arity_error() {
    let dialect = Dialect::new().with_contract(
        SignatureContract::new().with_param(2, ParamConstraint::Exact(BoundaryType::Int)),
    );

    let err = declare_with(&dialect, "too_short", "(fn [a b] (+ a b))").unwrap_err();
    assert!(
        err.message.contains("parameter 2"),
        "expected out-of-bounds param error, got: {}",
        err.message
    );
}
