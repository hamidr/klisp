#[cfg(feature = "modules")]
use crate::{declare_module, declare_with_helpers, declare_with_resolver, ResolverOptions};
use crate::{
    declare_with, ArityConstraint, BoundaryType, CommandSig, CommandType, Dialect, EffectPolicy,
    FailPolicy, IoPolicy, ParamConstraint, PipePolicy, ReturnConstraint, SignatureContract,
};
use std::collections::BTreeMap;

fn log_command() -> CommandSig {
    CommandSig::new(
        "log!",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::unit(),
    )
}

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

#[test]
fn effect_policy_io_forbid_allow_require() {
    let base = Dialect::new().command(log_command());

    let forbid = base.clone().with_contract(
        SignatureContract::new().with_effects(EffectPolicy::new().with_io(IoPolicy::Forbid)),
    );
    assert!(declare_with(&forbid, "pure_fn", "(fn [x] (+ x 1))").is_ok());
    let err_io = declare_with(&forbid, "impure_fn", "(fn [msg]\n  (log! msg))").unwrap_err();
    assert!(
        err_io.message.contains("io"),
        "expected io forbid error, got: {}",
        err_io.message
    );
    assert_eq!(
        err_io.pos.map(|p| p.line),
        Some(2),
        "io forbid error should point at offending call line 2, got: {:?}",
        err_io
    );

    let allow = base.clone().with_contract(
        SignatureContract::new().with_effects(EffectPolicy::new().with_io(IoPolicy::Allow)),
    );
    assert!(declare_with(&allow, "pure_ok", "(fn [x] (+ x 1))").is_ok());
    assert!(declare_with(&allow, "io_ok", "(fn [msg] (log! msg))").is_ok());

    let require = base.with_contract(
        SignatureContract::new().with_effects(EffectPolicy::new().with_io(IoPolicy::Require)),
    );
    assert!(declare_with(&require, "io_req_ok", "(fn [msg] (log! msg))").is_ok());
    let err_pure = declare_with(&require, "pure_rejected", "(fn [x] (+ x 1))").unwrap_err();
    assert!(
        err_pure.message.contains("io"),
        "expected io require error, got: {}",
        err_pure.message
    );
}

#[test]
fn effect_policy_fails_forbid_allow_and_allowed() {
    let forbid = Dialect::new().with_contract(
        SignatureContract::new().with_effects(EffectPolicy::new().with_fails(FailPolicy::Forbid)),
    );
    assert!(declare_with(&forbid, "pure_ok", "(fn [x] (+ x 1))").is_ok());
    assert!(declare_with(
        &forbid,
        "handled_ok",
        r#"(fn [x] (recover (if (> x 0) x (fail "neg")) _ 0))"#
    )
    .is_ok());
    let err_fail = declare_with(
        &forbid,
        "unhandled_fail",
        "(fn [x]\n  (if (> x 0) x (fail \"neg\")))",
    )
    .unwrap_err();
    assert!(
        err_fail.message.contains("fail text"),
        "expected unhandled fail text error, got: {}",
        err_fail.message
    );
    assert_eq!(
        err_fail.pos.map(|p| p.line),
        Some(2),
        "fail forbid error should point at fail line 2, got: {:?}",
        err_fail
    );

    let allow = Dialect::new().with_contract(
        SignatureContract::new().with_effects(EffectPolicy::new().with_fails(FailPolicy::Allow)),
    );
    assert!(declare_with(
        &allow,
        "allow_fail",
        r#"(fn [x] (if (> x 0) x (fail "neg")))"#
    )
    .is_ok());

    let allowed = Dialect::new().with_contract(SignatureContract::new().with_effects(
        EffectPolicy::new().with_fails(FailPolicy::Allowed(vec![BoundaryType::Text])),
    ));
    assert!(declare_with(
        &allowed,
        "allowed_text",
        r#"(fn [x] (if (> x 0) x (fail "neg")))"#
    )
    .is_ok());
    let err_disallowed = declare_with(
        &allowed,
        "disallowed_int",
        "(fn [x]\n  (if (> x 0) x (fail 42)))",
    )
    .unwrap_err();
    assert!(
        err_disallowed.message.contains("fail int"),
        "expected disallowed fail int error, got: {}",
        err_disallowed.message
    );
    assert_eq!(err_disallowed.pos.map(|p| p.line), Some(2));
}

#[test]
fn effect_policy_pipes_forbid_and_allow() {
    let forbid = Dialect::new().with_contract(
        SignatureContract::new().with_effects(EffectPolicy::new().with_pipes(PipePolicy::Forbid)),
    );
    assert!(declare_with(
        &forbid,
        "internal_pipe_ok",
        "(fn [xs] (pipe/count (pipe/map (pipe/from_list xs) (fn [x] (+ x 1)))))"
    )
    .is_ok());
    let err_param = declare_with(
        &forbid,
        "pipe_param",
        "(fn [p] (pipe/count (pipe/map p (fn [x] (+ x 1)))))",
    )
    .unwrap_err();
    assert!(
        err_param.message.contains("pipe"),
        "expected pipe forbid error on param, got: {}",
        err_param.message
    );
    let err_ret = declare_with(
        &forbid,
        "pipe_ret",
        "(fn [xs] (pipe/map (pipe/from_list xs) (fn [x] (+ x 1))))",
    )
    .unwrap_err();
    assert!(
        err_ret.message.contains("pipe"),
        "expected pipe forbid error on return, got: {}",
        err_ret.message
    );

    let allow = Dialect::new().with_contract(
        SignatureContract::new().with_effects(EffectPolicy::new().with_pipes(PipePolicy::Allow)),
    );
    assert!(declare_with(
        &allow,
        "pipe_allowed",
        "(fn [p] (pipe/map p (fn [x] (+ x 1))))"
    )
    .is_ok());
}

#[test]
fn effect_policy_pure_forbids_io_fail_and_pipe() {
    let dialect = Dialect::new()
        .command(log_command())
        .with_contract(SignatureContract::new().with_effects(EffectPolicy::pure()));

    assert!(declare_with(&dialect, "ok", "(fn [x] (+ x 1))").is_ok());
    assert!(declare_with(&dialect, "bad_io", r#"(fn [msg] (log! msg))"#).is_err());
    assert!(declare_with(
        &dialect,
        "bad_fail",
        r#"(fn [x] (if (> x 0) x (fail "e")))"#
    )
    .is_err());
    assert!(declare_with(
        &dialect,
        "bad_pipe",
        "(fn [xs] (pipe/map (pipe/from_list xs) (fn [x] (+ x 1))))"
    )
    .is_err());
}

#[cfg(feature = "modules")]
#[test]
fn declare_with_helpers_enforces_contract_on_target_only() {
    let dialect = Dialect::new().command(log_command()).with_contract(
        SignatureContract::new()
            .with_arity(ArityConstraint::Exact(1))
            .with_param(0, ParamConstraint::Exact(trigger_event_open_record()))
            .with_return(ReturnConstraint::NonOptional(BoundaryType::Text))
            .with_effects(EffectPolicy::pure()),
    );

    let compiled = declare_with_helpers(
        &dialect,
        "on_event",
        r#"(fn [ev] (fmt_pair (id (:event ev)) (id (:email ev)) ":"))"#,
        [
            ("id", "(fn [x] x)"),
            ("fmt_pair", "(fn [a b sep] (str a sep b))"),
        ],
    )
    .expect("target matches contract while polymorphic helpers have different arity and types");

    assert_eq!(
        compiled.signature().params,
        vec![BoundaryType::open_record(BTreeMap::from([
            ("email".to_string(), BoundaryType::Text),
            ("entity".to_string(), BoundaryType::Int),
            ("event".to_string(), BoundaryType::Text),
        ]))]
    );
    assert_eq!(compiled.signature().ret, BoundaryType::Text);

    let err_io = declare_with_helpers(
        &dialect,
        "on_event",
        "(fn [ev]\n  (let [_ (emit_log (:event ev))] (:event ev)))",
        [("emit_log", "(fn [m] (log! m))")],
    )
    .unwrap_err();
    assert!(
        err_io.message.contains("io"),
        "expected io error propagated from helper, got: {}",
        err_io.message
    );
    assert_eq!(err_io.source.as_deref(), Some("on_event"));
    assert_eq!(err_io.pos.map(|p| p.line), Some(2));

    let err_fail = declare_with_helpers(
        &dialect,
        "on_event",
        "(fn [ev]\n  (must_text (:event ev)))",
        [("must_text", r#"(fn [s] (if (= s "") (fail "empty") s))"#)],
    )
    .unwrap_err();
    assert!(
        err_fail.message.contains("fail text"),
        "expected fail text error propagated from helper, got: {}",
        err_fail.message
    );
    assert_eq!(err_fail.source.as_deref(), Some("on_event"));

    let ok_handled = declare_with_helpers(
        &dialect,
        "on_event",
        r#"(fn [ev] (recover (must_text (:event ev)) _ "fallback"))"#,
        [("must_text", r#"(fn [s] (if (= s "") (fail "empty") s))"#)],
    )
    .expect("recovering helper failure should satisfy pure contract");
    assert_eq!(ok_handled.signature().ret, BoundaryType::Text);

    let err_arity = declare_with_helpers(
        &dialect,
        "on_event",
        "(fn [ev extra] (str (:event ev) extra))",
        [("id", "(fn [x] x)")],
    )
    .unwrap_err();
    assert!(
        err_arity.message.contains("1"),
        "expected arity error on target, got: {}",
        err_arity.message
    );
    assert_eq!(err_arity.source.as_deref(), Some("on_event"));
}

#[cfg(feature = "modules")]
#[test]
fn declare_with_resolver_enforces_contract_on_target_only() {
    let dialect = Dialect::new().command(log_command()).with_contract(
        SignatureContract::new()
            .with_arity(ArityConstraint::Exact(1))
            .with_param(0, ParamConstraint::Exact(trigger_event_open_record()))
            .with_return(ReturnConstraint::NonOptional(BoundaryType::Int))
            .with_effects(EffectPolicy::pure()),
    );
    let opts = ResolverOptions::new();

    let resolved = declare_with_resolver(
        &dialect,
        &opts,
        "score_event",
        "(fn [ev] (sum3 (id (:entity ev)) (:weight ev) 1))",
        |dep| match dep {
            "id" => Ok(Some("(fn [x] x)".to_string())),
            "sum3" => Ok(Some("(fn [a b c] (+ a (+ b c)))".to_string())),
            _ => Ok(None),
        },
    )
    .expect("resolved target should pass while polymorphic helpers remain unconstrained");
    assert_eq!(resolved.compiled.signature().ret, BoundaryType::Int);
    assert_eq!(
        resolved.compiled.signature().params,
        vec![BoundaryType::open_record(BTreeMap::from([
            ("entity".to_string(), BoundaryType::Int),
            ("event".to_string(), BoundaryType::Text),
            ("weight".to_string(), BoundaryType::Int),
        ]))]
    );

    let err_ret = declare_with_resolver(
        &dialect,
        &opts,
        "score_event",
        "(fn [ev] (id (:event ev)))",
        |dep| match dep {
            "id" => Ok(Some("(fn [x] x)".to_string())),
            _ => Ok(None),
        },
    )
    .unwrap_err();
    assert!(
        err_ret.message.contains("int") || err_ret.message.contains("text"),
        "expected return type mismatch on target, got: {}",
        err_ret.message
    );
    assert_eq!(err_ret.source.as_deref(), Some("score_event"));

    let err_io = declare_with_resolver(
        &dialect,
        &opts,
        "score_event",
        "(fn [ev] (let [_ (emit_log (:event ev))] (:entity ev)))",
        |dep| match dep {
            "emit_log" => Ok(Some("(fn [m] (log! m))".to_string())),
            _ => Ok(None),
        },
    )
    .unwrap_err();
    assert!(
        err_io.message.contains("io"),
        "expected io forbid error on target, got: {}",
        err_io.message
    );
    assert_eq!(err_io.source.as_deref(), Some("score_event"));
}

#[cfg(feature = "modules")]
#[test]
fn declare_module_ignores_single_target_contract() {
    let dialect = Dialect::new().command(log_command()).with_contract(
        SignatureContract::new()
            .with_arity(ArityConstraint::Exact(1))
            .with_param(0, ParamConstraint::Exact(BoundaryType::Int))
            .with_return(ReturnConstraint::NonOptional(BoundaryType::Bool))
            .with_effects(EffectPolicy::pure()),
    );

    let module = declare_module(
        &dialect,
        "multi",
        r#"
        (def add2 (fn [a b] (+ a b)))
        (def noisy (fn [m] (log! m)))
        (def risky (fn [x] (if (> x 0) x (fail "bad"))))
        (def stream (fn [xs] (pipe/map (pipe/from_list xs) (fn [x] (+ x 1)))))
        "#,
    )
    .expect("declare_module must ignore Dialect::with_contract");

    assert!(module.get("add2").is_some());
    assert!(module.get("noisy").is_some());
    assert!(module.get("risky").is_some());
    assert!(module.get("stream").is_some());
}

#[test]
fn given_optional_scalar_return_constraint_when_declaring_then_scalars_and_optional_scalars_pass_and_others_fail(
) {
    let dialect = Dialect::new()
        .with_contract(SignatureContract::new().with_return(ReturnConstraint::OptionalScalar));

    assert!(declare_with(&dialect, "ret_int", "(fn [x] (+ x 1))").is_ok());
    assert!(declare_with(&dialect, "ret_text", r#"(fn [x] (str x "!"))"#).is_ok());
    assert!(declare_with(&dialect, "ret_bool", "(fn [x] (> x 0))").is_ok());
    assert!(declare_with(&dialect, "ret_float", "(fn [x] (+ x 1.0))").is_ok());
    assert!(declare_with(&dialect, "ret_opt_int", "(fn [x] (some (+ x 1)))").is_ok());
    assert!(declare_with(
        &dialect,
        "ret_opt_text",
        r#"(fn [x] (if (> x 0) (some "ok") nil))"#
    )
    .is_ok());
    assert!(declare_with(&dialect, "ret_opt_bool", "(fn [x] (some (> x 0)))").is_ok());
    assert!(declare_with(&dialect, "ret_opt_float", "(fn [x] (some (+ x 1.0)))").is_ok());

    for (name, src) in [
        ("ret_list", "(fn [] '(1 2))"),
        ("ret_opt_list", "(fn [] (some '(1 2)))"),
        ("ret_opt_opt", "(fn [x] (some (some (+ x 1))))"),
        ("ret_unit", "(fn [] unit)"),
        ("ret_opt_unit", "(fn [] (some unit))"),
    ] {
        let err = declare_with(&dialect, name, src).expect_err(&format!(
            "{name} must fail ReturnConstraint::OptionalScalar"
        ));
        assert_eq!(
            err.kind(),
            crate::DiagnosticKind::Contract,
            "{name} should report DiagnosticKind::Contract, got: {err:?}"
        );
    }
}

#[test]
fn given_meta_contract_when_prelude_emits_streaming_meta_then_selected_contract_is_enforced() {
    let dialect = Dialect::new()
        .prelude(
            r#"(defsyntax role-agg
                 ([:streaming ?body] (syntax/meta {:streaming true} ?body))
                 ([:pure ?body] (syntax/meta {:streaming false} ?body)))"#,
        )
        .command(log_command())
        .with_meta_contract(|meta| match meta.get("streaming") {
            Some(crate::Value::Bool(true)) => Ok(Some(
                SignatureContract::new()
                    .with_param(0, ParamConstraint::AnyPipe)
                    .with_effects(EffectPolicy::new().with_io(IoPolicy::Require)),
            )),
            Some(crate::Value::Bool(false)) => Ok(Some(
                SignatureContract::new().with_effects(EffectPolicy::pure()),
            )),
            _ => Err("missing :streaming metadata".to_string()),
        });

    assert!(declare_with(
        &dialect,
        "stream_ok",
        "(role-agg :streaming (fn [xs] (pipe/fold xs 0 (fn [acc x] (+ acc x)))))"
    )
    .is_ok());
    let err_stream_param = declare_with(
        &dialect,
        "stream_bad_param",
        "(role-agg :streaming (fn [^int x] (+ x 1)))",
    )
    .unwrap_err();
    assert!(
        err_stream_param.message.contains("pipe"),
        "expected pipe mismatch, got: {}",
        err_stream_param.message
    );

    let err_stream_pure = declare_with(
        &dialect,
        "stream_bad_io",
        "(role-agg :streaming (fn [xs] (pipe/map xs (fn [^int x] (+ x 1)))))",
    )
    .unwrap_err();
    assert_eq!(err_stream_pure.kind(), crate::DiagnosticKind::Contract);

    assert!(declare_with(&dialect, "pure_ok", "(role-agg :pure (fn [x] (+ x 1)))").is_ok());
    let err_pure_io =
        declare_with(&dialect, "pure_bad", "(role-agg :pure (fn [m] (log! m)))").unwrap_err();
    assert_eq!(err_pure_io.kind(), crate::DiagnosticKind::Contract);

    let err_missing = declare_with(&dialect, "no_meta", "(fn [x] x)").unwrap_err();
    assert_eq!(err_missing.kind(), crate::DiagnosticKind::Contract);
    assert!(err_missing.message.contains("missing :streaming metadata"));
}

#[test]
fn given_meta_contract_returning_none_when_static_contract_is_set_then_static_contract_applies() {
    let dialect = Dialect::new()
        .with_contract(SignatureContract::new().with_arity(ArityConstraint::Exact(1)))
        .with_meta_contract(|_| Ok(None));

    assert!(declare_with(&dialect, "ok1", "(fn [x] (+ x 1))").is_ok());
    let err = declare_with(&dialect, "bad2", "(fn [a b] (+ a b))").unwrap_err();
    assert_eq!(err.kind(), crate::DiagnosticKind::Contract);
}

#[cfg(feature = "modules")]
#[test]
fn given_meta_contract_when_declaring_with_resolver_then_target_meta_selects_contract() {
    let dialect = Dialect::new().with_meta_contract(|meta| {
        if meta.get("pure") == Some(&crate::Value::Bool(true)) {
            Ok(Some(
                SignatureContract::new().with_effects(EffectPolicy::pure()),
            ))
        } else {
            Ok(None)
        }
    });
    let opts = crate::ResolverOptions::default();
    let res = crate::declare_with_resolver(
        &dialect,
        &opts,
        "main",
        "(syntax/meta {:pure true} (fn [x] (inc x)))",
        |name| match name {
            "inc" => Ok(Some("(fn [n] (+ n 1))".to_string())),
            _ => Ok(None),
        },
    );
    assert!(
        res.is_ok(),
        "pure target with pure helper must pass: {res:?}"
    );
}
