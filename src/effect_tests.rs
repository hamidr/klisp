#[cfg(feature = "modules")]
use crate::declare_module;
use crate::{
    artifact_fallback_info, declare_with, recompile_artifact, BoundaryType, ChainLimits,
    CommandSig, CommandType, CompiledFn, DiagnosticKind, Dialect, EffectBuilder, EffectPolicy,
    IoPolicy, Journal, LiteralArg, SignatureContract, StepResult, Value, DEFAULT_FUEL,
};
use std::collections::BTreeSet;

fn caps(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn db_effect_dialect() -> Dialect {
    Dialect::new()
        .effect("db/read", |e: EffectBuilder| {
            e.op(CommandSig::new(
                "db/fetch",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ))
            .op(CommandSig::new(
                "fetch-audited",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            )
            .with_io_capability("audit"))
            .specialized_op("db/query", |call| {
                let Some(LiteralArg::Text(sql)) = call.literal_args.first() else {
                    return Err("db/query requires a literal SQL string".to_string());
                };
                let mut sig = CommandSig::new(
                    "db/query",
                    vec![CommandType::Scalar(BoundaryType::Text)],
                    CommandType::Scalar(BoundaryType::Int),
                );
                if sql.contains("AUDIT") {
                    sig = sig.with_io_capability("audit");
                }
                Ok(sig)
            })
        })
        .effect("db/write", |e| {
            e.op(CommandSig::new(
                "db/put",
                vec![
                    CommandType::Scalar(BoundaryType::Int),
                    CommandType::Scalar(BoundaryType::Int),
                ],
                CommandType::unit(),
            ))
        })
}

#[test]
fn given_dialect_effect_with_ops_and_specialized_op_when_inspected_then_registers_capability_commands_and_reserved_names(
) {
    let dialect = db_effect_dialect();

    assert_eq!(dialect.io_capabilities(), &caps(&["db/read", "db/write"]));

    let fetch = dialect
        .commands()
        .iter()
        .find(|c| c.name == "db/fetch")
        .expect("db/fetch must be registered");
    assert_eq!(fetch.io_caps, caps(&["db/read"]));

    let audited = dialect
        .commands()
        .iter()
        .find(|c| c.name == "fetch-audited")
        .expect("fetch-audited must be registered");
    assert_eq!(audited.io_caps, caps(&["audit", "db/read"]));

    let put = dialect
        .commands()
        .iter()
        .find(|c| c.name == "db/put")
        .expect("db/put must be registered");
    assert_eq!(put.io_caps, caps(&["db/write"]));

    let spec_names: Vec<&str> = dialect.specialized_command_names().collect();
    assert_eq!(spec_names, vec!["db/query"]);

    assert!(dialect.is_reserved_name("db/fetch").unwrap());
    assert!(dialect.is_reserved_name("fetch-audited").unwrap());
    assert!(dialect.is_reserved_name("db/query").unwrap());
    assert!(dialect.is_reserved_name("db/put").unwrap());
    assert!(!dialect.is_reserved_name("db/read/db/fetch").unwrap());
    assert!(!dialect.is_reserved_name("user_defined_fn").unwrap());
}

#[test]
fn given_dialect_effect_ops_when_declared_then_infers_io_caps_identically_to_adr_054() {
    let dialect = db_effect_dialect();

    let read_fn = declare_with(&dialect, "read_one", "(fn [id] (db/fetch id))").unwrap();
    let eff = &read_fn.signature().effects;
    assert!(eff.io);
    assert!(!eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["db/read"]));
    assert_eq!(eff.to_string(), "! {db/read}");

    let audited_fn =
        declare_with(&dialect, "read_audited", "(fn [id] (fetch-audited id))").unwrap();
    let eff = &audited_fn.signature().effects;
    assert!(eff.io);
    assert!(!eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["audit", "db/read"]));
    assert_eq!(eff.to_string(), "! {audit, db/read}");
}

#[test]
fn given_dialect_effect_specialized_op_when_resolved_then_attaches_effect_cap_and_preserves_extra_caps(
) {
    let dialect = db_effect_dialect();

    let plain_q = declare_with(&dialect, "q_plain", r#"(fn [] (db/query "SELECT 1"))"#).unwrap();
    let eff = &plain_q.signature().effects;
    assert!(eff.io);
    assert!(!eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["db/read"]));
    assert_eq!(eff.to_string(), "! {db/read}");

    let audited_q = declare_with(
        &dialect,
        "q_audit",
        r#"(fn [] (db/query "SELECT AUDIT 1"))"#,
    )
    .unwrap();
    let eff = &audited_q.signature().effects;
    assert!(eff.io);
    assert!(!eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["audit", "db/read"]));
    assert_eq!(eff.to_string(), "! {audit, db/read}");

    let err = declare_with(&dialect, "q_dyn", "(fn [s] (db/query s))").unwrap_err();
    assert!(
        err.message
            .contains("db/query requires a literal SQL string"),
        "expected resolver error, got: {err:?}"
    );
}

#[test]
fn given_invalid_effect_capability_name_when_validating_or_declaring_then_rejected() {
    for bad in ["", "io", "fail", "bad cap", "a/b/c", ":kw"] {
        let dialect = Dialect::new().effect(bad, |e| e);
        assert!(
            dialect.validate_io_capabilities().is_err(),
            "invalid effect capability `{bad}` must fail validate_io_capabilities"
        );
        let err = declare_with(&dialect, "f", "(fn [x] (+ x 1))").unwrap_err();
        assert!(
            err.message.contains("invalid IO capability"),
            "expected invalid IO capability error for `{bad}`, got: {err:?}"
        );
    }

    let bad_extra_op = Dialect::new().effect("db/read", |e| {
        e.op(CommandSig::new("db/get", vec![], CommandType::unit()).with_io_capability("io"))
    });
    let err = declare_with(&bad_extra_op, "f", "(fn [] (db/get))").unwrap_err();
    assert!(
        err.message.contains("invalid IO capability"),
        "expected invalid extra cap error, got: {err:?}"
    );
}

#[test]
fn given_multi_effect_dialect_when_combining_effects_then_infers_union_and_enforces_contract() {
    let contract = SignatureContract::new()
        .with_effects(EffectPolicy::new().with_io(IoPolicy::allowed_capabilities(["db/read"])));
    let dialect = db_effect_dialect().with_contract(contract);

    let read_fn = declare_with(&dialect, "read_ok", "(fn [id] (db/fetch id))").unwrap();
    assert_eq!(read_fn.signature().effects.io_caps, caps(&["db/read"]));

    let spec_read_fn =
        declare_with(&dialect, "spec_ok", r#"(fn [] (db/query "SELECT 1"))"#).unwrap();
    assert_eq!(spec_read_fn.signature().effects.io_caps, caps(&["db/read"]));

    let write_err = declare_with(&dialect, "write_bad", "(fn [id] (db/put id 1))").unwrap_err();
    assert_eq!(write_err.kind, DiagnosticKind::Contract);
    assert!(
        write_err.message.contains("db/write"),
        "unexpected contract error: {write_err:?}"
    );

    let both_dialect = db_effect_dialect();
    let both_fn = declare_with(
        &both_dialect,
        "rw",
        "(fn [id] (let [v (db/fetch id) _ (db/put id (+ v 1))] v))",
    )
    .unwrap();
    assert!(!both_fn.signature().effects.io_untagged);
    assert_eq!(
        both_fn.signature().effects.io_caps,
        caps(&["db/read", "db/write"])
    );
}

#[test]
fn given_dialect_effect_when_stepping_then_yields_step_result_with_direct_op_name() {
    let dialect = db_effect_dialect();

    let f = declare_with(&dialect, "load", "(fn [id] (+ (db/fetch id) 1))").unwrap();
    let args = [Value::Int(41)];
    let mut journal = Journal::new();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);

    let step0 = f.step(&args, &journal, &limits);
    let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
        panic!("expected db/fetch command");
    };
    assert_eq!(command.name, "db/fetch");
    assert_eq!(command.args, vec![Value::Int(41)]);
    journal.push(command.name, command.args, Value::Int(99));

    let step1 = f.step(&args, &journal, &limits);
    assert_eq!(step1.result.unwrap(), StepResult::Done(Value::Int(100)));

    let q = declare_with(&dialect, "query", r#"(fn [] (db/query "SELECT 1"))"#).unwrap();
    let mut q_journal = Journal::new();
    let q0 = q.step(&[], &q_journal, &limits);
    let StepResult::Command {
        index: 0,
        command: q_cmd,
    } = q0.result.unwrap()
    else {
        panic!("expected db/query command");
    };
    assert_eq!(q_cmd.name, "db/query");
    assert_eq!(q_cmd.args, vec![Value::text("SELECT 1")]);
    q_journal.push(q_cmd.name, q_cmd.args, Value::Int(7));

    let q1 = q.step(&[], &q_journal, &limits);
    assert_eq!(q1.result.unwrap(), StepResult::Done(Value::Int(7)));
}

#[test]
fn given_dialect_effect_when_interoperating_with_command_io_capability_and_artifacts_then_round_trips_seamlessly(
) {
    let dialect = db_effect_dialect()
        .io_capability("clock")
        .command(CommandSig::new(
            "raw/io",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ));

    assert_eq!(
        dialect.io_capabilities(),
        &caps(&["clock", "db/read", "db/write"])
    );

    let mixed = declare_with(
        &dialect,
        "mixed",
        r#"(fn [id] (+ (db/fetch id) (+ (db/query "SELECT 1") (raw/io id))))"#,
    )
    .unwrap();
    let eff = &mixed.signature().effects;
    assert!(eff.io);
    assert!(eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["db/read"]));

    let text = mixed.to_artifact_text();
    let info = artifact_fallback_info(&text).unwrap();
    assert_eq!(&info.signature, mixed.signature());
    assert_eq!(info.specialized_commands, vec!["db/query".to_string()]);
    let fetch_sig = info
        .commands
        .iter()
        .find(|c| c.name == "db/fetch")
        .expect("db/fetch in artifact fallback info");
    assert_eq!(fetch_sig.io_caps, caps(&["db/read"]));

    let loaded = CompiledFn::from_artifact_text_with_dialect(&dialect, &text).unwrap();
    assert_eq!(loaded.signature(), mixed.signature());

    let recompiled = recompile_artifact(&dialect, "mixed", &text).unwrap();
    assert_eq!(recompiled.signature(), mixed.signature());
}

#[cfg(feature = "modules")]
#[test]
fn given_dialect_effect_when_checking_defsig_in_module_then_enforces_capability_rows() {
    let dialect = db_effect_dialect().effect("metrics", |e| e);

    let ok_src = r#"
(defsig load-both [int] -> int ! #{db/read})
(def load-both (fn [id] (+ (db/fetch id) (db/query "SELECT 1"))))

(defsig pure-as-metrics [int] -> int ! #{metrics})
(def pure-as-metrics (fn [x] (+ x 1)))
"#;
    let module = declare_module(&dialect, "m", ok_src).unwrap();
    assert_eq!(
        module.get("load-both").unwrap().signature().effects.io_caps,
        caps(&["db/read"])
    );

    let bad_src = r#"
(defsig read-only [int] -> unit ! #{db/read})
(def read-only (fn [id] (db/put id 1)))
"#;
    let err = declare_module(&dialect, "m", bad_src).unwrap_err();
    assert!(
        err.message.contains("db/write"),
        "expected db/write rejection, got: {err:?}"
    );
}
