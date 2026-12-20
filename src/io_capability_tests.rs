#[cfg(feature = "modules")]
use crate::declare_module;
use crate::{
    artifact_fallback_info, declare_with, recompile_artifact, ArtifactError,
    ArtifactRecompileError, BoundaryType, CommandSig, CommandType, CompiledFn, DiagnosticKind,
    Dialect, EffectPolicy, Effects, HostCallContext, HostPureError, HostPureFn, IoPolicy,
    LiteralArg, SignatureContract, Value,
};
use std::collections::BTreeSet;

#[test]
fn given_command_sig_new_when_inspected_then_io_caps_is_empty() {
    let sig = CommandSig::new("db/query", vec![], CommandType::unit());
    assert!(sig.io_caps.is_empty());
}

#[test]
fn given_command_sig_builders_when_adding_capabilities_then_io_caps_is_deduplicated_and_sorted() {
    let sig = CommandSig::new("db/query", vec![], CommandType::unit())
        .with_io_capability("db/write")
        .with_io_capabilities(["db/read", "db/write", "audit"]);
    let expected: BTreeSet<String> = ["audit", "db/read", "db/write"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(sig.io_caps, expected);
}

#[test]
fn given_invalid_io_capability_names_when_validating_command_or_dialect_then_rejected() {
    for good in [
        "net",
        "clock",
        "db/read",
        "db/write",
        "fs/read",
        "payment/charge",
        "http-get",
        "audit_log",
    ] {
        let sig = CommandSig::new("cmd", vec![], CommandType::unit()).with_io_capability(good);
        assert!(
            sig.validate("command").is_ok(),
            "valid capability `{good}` must be accepted"
        );
        let dialect = Dialect::new().io_capability(good);
        assert!(
            dialect.validate_io_capabilities().is_ok(),
            "valid dialect capability `{good}` must be accepted"
        );
    }

    for bad in [
        "",
        " ",
        "db/read ",
        " db/read",
        "two words",
        ":keyword",
        "123",
        "true",
        "false",
        "nil",
        "io",
        "fail",
        "|",
        "/",
        "/foo",
        "foo/",
        "foo//bar",
        "a/b/c",
        "^cap",
        "(list int)",
        "'cap",
    ] {
        let sig = CommandSig::new("cmd", vec![], CommandType::unit()).with_io_capability(bad);
        assert!(
            sig.validate("command").is_err(),
            "invalid command capability `{bad}` must be rejected"
        );
        let dialect = Dialect::new().io_capability(bad);
        assert!(
            dialect.validate_io_capabilities().is_err(),
            "invalid dialect capability `{bad}` must be rejected"
        );
    }
}

#[test]
fn given_command_with_invalid_io_capability_when_declaring_then_rejected() {
    let dialect = Dialect::new()
        .command(CommandSig::new("db/get", vec![], CommandType::unit()).with_io_capability("io"));
    let err = declare_with(&dialect, "f", "(fn [] (db/get))").unwrap_err();
    assert!(
        err.message.contains("invalid IO capability"),
        "unexpected error: {err:?}"
    );
}

#[test]
fn given_dialect_with_invalid_io_capability_when_declaring_then_rejected() {
    let dialect = Dialect::new().io_capability("bad cap");
    let err = declare_with(&dialect, "f", "(fn [x] (+ x 1))").unwrap_err();
    assert!(
        err.message.contains("invalid IO capability"),
        "unexpected error: {err:?}"
    );
}

#[test]
fn given_effects_with_io_untagged_and_io_caps_when_formatted_then_matches_adr_054_display() {
    let pure = Effects::default();
    assert!(pure.is_pure());
    assert_eq!(pure.to_string(), "");

    let untagged = Effects {
        io: true,
        io_untagged: true,
        io_caps: BTreeSet::new(),
        fails: Vec::new(),
    };
    assert!(!untagged.is_pure());
    assert_eq!(untagged.to_string(), "! {io}");

    let single_cap = Effects {
        io: true,
        io_untagged: false,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: Vec::new(),
    };
    assert!(!single_cap.is_pure());
    assert_eq!(single_cap.to_string(), "! {db/read}");

    let multi_cap = Effects {
        io: true,
        io_untagged: false,
        io_caps: BTreeSet::from(["db/write".to_string(), "db/read".to_string()]),
        fails: Vec::new(),
    };
    assert_eq!(multi_cap.to_string(), "! {db/read, db/write}");

    let untagged_and_cap = Effects {
        io: true,
        io_untagged: true,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: Vec::new(),
    };
    assert_eq!(untagged_and_cap.to_string(), "! {io, db/read}");

    let cap_and_fail = Effects {
        io: true,
        io_untagged: false,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: vec![BoundaryType::Text],
    };
    assert_eq!(cap_and_fail.to_string(), "! {db/read, fail text}");

    let untagged_cap_fail = Effects {
        io: true,
        io_untagged: true,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: vec![BoundaryType::Text],
    };
    assert_eq!(untagged_cap_fail.to_string(), "! {io, db/read, fail text}");
}

#[test]
fn given_io_policy_allowed_capabilities_when_checking_effects_then_enforces_fail_closed_subset() {
    let policy = IoPolicy::allowed_capabilities(["db/read", "clock"]);
    assert_eq!(
        policy,
        IoPolicy::AllowedCapabilities(BTreeSet::from(["clock".to_string(), "db/read".to_string()]))
    );

    let pure = Effects::default();
    assert!(policy.allows_effects(&pure));
    assert!(IoPolicy::AllowedCapabilities(BTreeSet::new()).allows_effects(&pure));

    let read_only = Effects {
        io: true,
        io_untagged: false,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: Vec::new(),
    };
    assert!(policy.allows_effects(&read_only));

    let read_write = Effects {
        io: true,
        io_untagged: false,
        io_caps: BTreeSet::from(["db/read".to_string(), "db/write".to_string()]),
        fails: Vec::new(),
    };
    assert!(!policy.allows_effects(&read_write));

    let read_and_untagged = Effects {
        io: true,
        io_untagged: true,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: Vec::new(),
    };
    assert!(!policy.allows_effects(&read_and_untagged));

    let untagged = Effects {
        io: true,
        io_untagged: true,
        io_caps: BTreeSet::new(),
        fails: Vec::new(),
    };
    assert!(!policy.allows_effects(&untagged));
}

#[test]
fn given_contract_with_allowed_capabilities_when_declaring_pure_or_untagged_io_or_invalid_cap_then_enforces_policy(
) {
    let contract = SignatureContract::new()
        .with_effects(EffectPolicy::new().with_io(IoPolicy::allowed_capabilities(["db/read"])));
    let dialect = Dialect::new()
        .command(CommandSig::new("raw/io", vec![], CommandType::unit()))
        .with_contract(contract);

    let pure_fn = declare_with(&dialect, "pure_fn", "(fn [x] (+ x 1))").unwrap();
    assert!(pure_fn.signature().effects.is_pure());

    let untagged_err = declare_with(&dialect, "untagged_fn", "(fn [] (raw/io))").unwrap_err();
    assert_eq!(untagged_err.kind, DiagnosticKind::Contract);

    let bad_contract = SignatureContract::new().with_effects(EffectPolicy::new().with_io(
        IoPolicy::AllowedCapabilities(BTreeSet::from(["io".to_string()])),
    ));
    let bad_dialect = Dialect::new().with_contract(bad_contract);
    let bad_err = declare_with(&bad_dialect, "f", "(fn [x] (+ x 1))").unwrap_err();
    assert_eq!(bad_err.kind, DiagnosticKind::Contract);
    assert!(
        bad_err.message.contains("invalid IO capability"),
        "unexpected error: {bad_err:?}"
    );
}

fn db_dialect() -> Dialect {
    Dialect::new()
        .command(
            CommandSig::new(
                "db/get",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            )
            .with_io_capability("db/read"),
        )
        .command(
            CommandSig::new(
                "db/put",
                vec![
                    CommandType::Scalar(BoundaryType::Int),
                    CommandType::Scalar(BoundaryType::Int),
                ],
                CommandType::unit(),
            )
            .with_io_capability("db/write"),
        )
        .command(
            CommandSig::new(
                "db/audit-get",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            )
            .with_io_capabilities(["db/read", "audit"]),
        )
        .command(CommandSig::new(
            "raw/io",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .pipe_source(CommandSig::new(
            "rows/all",
            vec![],
            CommandType::Scalar(BoundaryType::Int),
        ))
}

fn caps(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn given_tagged_and_untagged_commands_when_called_directly_then_infers_io_caps_and_io_untagged() {
    let dialect = db_dialect();

    let read_fn = declare_with(&dialect, "read_one", "(fn [id] (db/get id))").unwrap();
    let eff = &read_fn.signature().effects;
    assert!(eff.io);
    assert!(!eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["db/read"]));
    assert_eq!(eff.to_string(), "! {db/read}");

    let multi_fn = declare_with(&dialect, "audit_read", "(fn [id] (db/audit-get id))").unwrap();
    let eff = &multi_fn.signature().effects;
    assert!(eff.io);
    assert!(!eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["audit", "db/read"]));
    assert_eq!(eff.to_string(), "! {audit, db/read}");

    let raw_fn = declare_with(&dialect, "raw_call", "(fn [id] (raw/io id))").unwrap();
    let eff = &raw_fn.signature().effects;
    assert!(eff.io);
    assert!(eff.io_untagged);
    assert!(eff.io_caps.is_empty());
    assert_eq!(eff.to_string(), "! {io}");
}

#[test]
fn given_branches_and_tagged_plus_untagged_when_joined_then_preserves_fail_closed_lattice() {
    let dialect = db_dialect();

    let branch_fn = declare_with(
        &dialect,
        "branch_rw",
        "(fn [flag id] (if flag (db/get id) (let [_ (db/put id 1)] id)))",
    )
    .unwrap();
    let eff = &branch_fn.signature().effects;
    assert!(eff.io);
    assert!(!eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["db/read", "db/write"]));

    let pure_and_read = declare_with(
        &dialect,
        "maybe_read",
        "(fn [flag id] (if flag (db/get id) id))",
    )
    .unwrap();
    let eff = &pure_and_read.signature().effects;
    assert!(eff.io);
    assert!(!eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["db/read"]));

    let mixed_seq = declare_with(
        &dialect,
        "mixed_seq",
        "(fn [id] (+ (db/get id) (raw/io id)))",
    )
    .unwrap();
    let eff = &mixed_seq.signature().effects;
    assert!(eff.io);
    assert!(eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["db/read"]));
    assert_eq!(eff.to_string(), "! {io, db/read}");

    let mixed_branch = declare_with(
        &dialect,
        "mixed_branch",
        "(fn [flag id] (if flag (db/get id) (raw/io id)))",
    )
    .unwrap();
    let eff = &mixed_branch.signature().effects;
    assert!(eff.io);
    assert!(eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["db/read"]));

    let pipe_and_read = declare_with(
        &dialect,
        "pipe_read",
        "(fn [] (pipe/collect (pipe/map (rows/all) (fn [x] (db/get x)))))",
    )
    .unwrap();
    let eff = &pipe_and_read.signature().effects;
    assert!(eff.io);
    assert!(eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["db/read"]));
}

#[test]
fn given_row_polymorphic_hofs_when_callback_has_io_caps_then_propagates_through_tail() {
    let dialect = db_dialect();

    let mapped = declare_with(
        &dialect,
        "map_reads",
        "(fn [ids] (map (fn [id] (db/get id)) ids))",
    )
    .unwrap();
    let eff = &mapped.signature().effects;
    assert!(eff.io);
    assert!(!eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["db/read"]));

    let filtered = declare_with(
        &dialect,
        "filter_reads",
        "(fn [ids] (filter (fn [id] (> (db/get id) 0)) ids))",
    )
    .unwrap();
    let eff = &filtered.signature().effects;
    assert!(eff.io);
    assert!(!eff.io_untagged);
    assert_eq!(eff.io_caps, caps(&["db/read"]));
}

#[test]
fn given_adr_045_specialized_command_when_resolved_per_call_site_then_infers_distinct_io_caps() {
    let dialect = Dialect::new()
        .io_capability("db/read")
        .io_capability("db/write")
        .specialized_command("db/query", |call| {
            let Some(LiteralArg::Text(sql)) = call.literal_args.first() else {
                return Err("db/query requires a literal SQL string".to_string());
            };
            let cap = if sql.trim_start().starts_with("SELECT") {
                "db/read"
            } else {
                "db/write"
            };
            Ok(CommandSig::new(
                "db/query",
                vec![CommandType::Scalar(BoundaryType::Text)],
                CommandType::Scalar(BoundaryType::Int),
            )
            .with_io_capability(cap))
        });

    let select_fn = declare_with(&dialect, "q_read", r#"(fn [] (db/query "SELECT 1"))"#).unwrap();
    assert!(!select_fn.signature().effects.io_untagged);
    assert_eq!(select_fn.signature().effects.io_caps, caps(&["db/read"]));

    let delete_fn =
        declare_with(&dialect, "q_write", r#"(fn [] (db/query "DELETE FROM t"))"#).unwrap();
    assert!(!delete_fn.signature().effects.io_untagged);
    assert_eq!(delete_fn.signature().effects.io_caps, caps(&["db/write"]));

    let both_fn = declare_with(
        &dialect,
        "q_both",
        r#"(fn [] (+ (db/query "SELECT 1") (db/query "DELETE FROM t")))"#,
    )
    .unwrap();
    assert!(!both_fn.signature().effects.io_untagged);
    assert_eq!(
        both_fn.signature().effects.io_caps,
        caps(&["db/read", "db/write"])
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_defsig_with_io_caps_when_checking_module_then_enforces_subsumption_and_hof_polymorphism() {
    let dialect = db_dialect();

    let ok_src = r#"
(defsig apply-twice [(fn [int] int ! e) int] -> int ! e)
(def apply-twice (fn [f x] (f (f x))))

(defsig pure-as-read [int] -> int ! #{db/read})
(def pure-as-read (fn [x] (+ x 1)))

(defsig read-only [int] -> int ! #{db/read})
(def read-only (fn [x] (apply-twice (fn [y] (db/get y)) x)))

(defsig read-write-fail [int] -> int ! #{db/read db/write (fail text)})
(def read-write-fail (fn [x]
  (let [v (db/get x)
        _ (db/put x v)]
    (if (= v 0) (fail "zero") v))))

(defsig any-io-from-read [int] -> int ! #{io})
(def any-io-from-read (fn [x] (db/get x)))

(defsig any-io-from-raw [int] -> int ! #{io})
(def any-io-from-raw (fn [x] (raw/io x)))
"#;
    let module = declare_module(&dialect, "m", ok_src).unwrap();
    let ro_sig = module.get("read-only").unwrap().signature();
    assert!(ro_sig.effects.io);
    assert!(!ro_sig.effects.io_untagged);
    assert_eq!(ro_sig.effects.io_caps, caps(&["db/read"]));

    let any_sig = module.get("any-io-from-read").unwrap().signature();
    assert!(any_sig.effects.io);
    assert!(any_sig.effects.io_untagged);
    assert!(any_sig.effects.io_caps.is_empty());

    let reject_write = r#"
(defsig read-only [int] -> unit ! #{db/read})
(def read-only (fn [x] (db/put x 1)))
"#;
    let err = declare_module(&dialect, "m", reject_write).unwrap_err();
    assert!(
        err.message.contains("db/write"),
        "expected db/write rejection, got: {err:?}"
    );

    let reject_untagged = r#"
(defsig read-only [int] -> int ! #{db/read})
(def read-only (fn [x] (raw/io x)))
"#;
    let err = declare_module(&dialect, "m", reject_untagged).unwrap_err();
    assert!(
        err.message.contains("io"),
        "expected untagged io rejection, got: {err:?}"
    );

    let reject_mixed_untagged = r#"
(defsig read-only [int] -> int ! #{db/read})
(def read-only (fn [x] (+ (db/get x) (raw/io x))))
"#;
    let err = declare_module(&dialect, "m", reject_mixed_untagged).unwrap_err();
    assert!(
        err.message.contains("io"),
        "expected untagged io rejection on mixed call, got: {err:?}"
    );

    let reject_pure_calling_cap = r#"
(defsig pure-fn [int] -> int)
(def pure-fn (fn [x] (db/get x)))
"#;
    let err = declare_module(&dialect, "m", reject_pure_calling_cap).unwrap_err();
    assert!(
        err.message.contains("db/read"),
        "expected db/read rejection on pure defsig, got: {err:?}"
    );

    let reject_dup = r#"
(defsig dup-cap [int] -> int ! #{db/read db/read})
(def dup-cap (fn [x] (db/get x)))
"#;
    let err = declare_module(&dialect, "m", reject_dup).unwrap_err();
    assert!(
        err.message.contains("duplicate"),
        "expected duplicate capability error, got: {err:?}"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_unknown_io_capability_in_defsig_or_inline_hint_then_rejected_at_declare_time() {
    let dialect = db_dialect();

    let typo_defsig = r#"
(defsig read-typo [int] -> int ! #{db/raed})
(def read-typo (fn [x] x))
"#;
    let err = declare_module(&dialect, "m", typo_defsig).unwrap_err();
    assert!(
        err.message.contains("db/raed") && err.message.contains("unknown"),
        "expected unknown capability diagnostic, got: {err:?}"
    );

    let typo_inline = "(fn [^(fn [int] int ! #{db/raed}) f ^int x] (f x))";
    let err = declare_with(&dialect, "inline_typo", typo_inline).unwrap_err();
    assert!(
        err.message.contains("db/raed") && err.message.contains("unknown"),
        "expected unknown capability diagnostic on inline hint, got: {err:?}"
    );

    let dialect_registered =
        Dialect::new()
            .io_capability("db/read")
            .specialized_command("db/query", |_call| {
                Ok(CommandSig::new(
                    "db/query",
                    vec![CommandType::Scalar(BoundaryType::Text)],
                    CommandType::Scalar(BoundaryType::Int),
                )
                .with_io_capability("db/read"))
            });
    let ok_src = r#"
(defsig q [text] -> int ! #{db/read})
(def q (fn [s] (db/query "SELECT 1")))
"#;
    assert!(declare_module(&dialect_registered, "m", ok_src).is_ok());
}

#[test]
fn given_contract_allowed_capabilities_when_declaring_tagged_and_untagged_fns_then_enforces_allowlist(
) {
    let contract = SignatureContract::new()
        .with_effects(EffectPolicy::new().with_io(IoPolicy::allowed_capabilities(["db/read"])));
    let dialect = db_dialect().with_contract(contract);

    let ok_read = declare_with(&dialect, "ok_read", "(fn [id] (db/get id))").unwrap();
    assert_eq!(ok_read.signature().effects.io_caps, caps(&["db/read"]));

    let ok_map = declare_with(
        &dialect,
        "ok_map",
        "(fn [ids] (map (fn [id] (db/get id)) ids))",
    )
    .unwrap();
    assert_eq!(ok_map.signature().effects.io_caps, caps(&["db/read"]));

    let err_write = declare_with(&dialect, "bad_write", "(fn [id] (db/put id 1))").unwrap_err();
    assert_eq!(err_write.kind, DiagnosticKind::Contract);
    assert!(
        err_write.message.contains("db/write"),
        "unexpected error: {err_write:?}"
    );

    let err_both = declare_with(
        &dialect,
        "bad_both",
        "(fn [id] (let [v (db/get id) _ (db/put id v)] v))",
    )
    .unwrap_err();
    assert_eq!(err_both.kind, DiagnosticKind::Contract);
    assert!(
        err_both.message.contains("db/write"),
        "unexpected error: {err_both:?}"
    );

    let err_mixed = declare_with(
        &dialect,
        "bad_mixed",
        "(fn [id] (+ (db/get id) (raw/io id)))",
    )
    .unwrap_err();
    assert_eq!(err_mixed.kind, DiagnosticKind::Contract);
    assert!(
        err_mixed.message.contains("untagged"),
        "unexpected error: {err_mixed:?}"
    );

    let err_pipe =
        declare_with(&dialect, "bad_pipe", "(fn [] (pipe/collect (rows/all)))").unwrap_err();
    assert_eq!(err_pipe.kind, DiagnosticKind::Contract);
}

struct DummyPure;
impl HostPureFn for DummyPure {
    fn call(
        &self,
        _args: &[Value],
        _ctx: &mut HostCallContext<'_>,
    ) -> Result<Value, HostPureError> {
        Ok(Value::Int(0))
    }
}

#[test]
fn given_pipe_source_or_pure_fn_with_io_caps_when_declaring_then_rejected() {
    let pipe_dialect = Dialect::new().pipe_source(
        CommandSig::new("rows/all", vec![], CommandType::Scalar(BoundaryType::Int))
            .with_io_capability("db/read"),
    );
    let err = declare_with(&pipe_dialect, "f", "(fn [x] (+ x 1))").unwrap_err();
    assert!(
        err.message.contains("pipe source") && err.message.contains("IO capabilities"),
        "unexpected error: {err:?}"
    );

    let pure_dialect = Dialect::new().pure_fn(
        CommandSig::new("host/zero", vec![], CommandType::Scalar(BoundaryType::Int))
            .with_io_capability("db/read"),
        DummyPure,
    );
    let err = declare_with(&pure_dialect, "f", "(fn [x] (+ x 1))").unwrap_err();
    assert!(
        err.message.contains("pure host function") && err.message.contains("IO capabilities"),
        "unexpected error: {err:?}"
    );
}

#[test]
fn given_artifacts_with_io_caps_when_round_tripped_then_preserves_io_untagged_and_io_caps() {
    let dialect = db_dialect();

    let pure_fn = declare_with(&dialect, "pure_add", "(fn [x] (+ x 1))").unwrap();
    let pure_text = pure_fn.to_artifact_text();
    assert!(
        !pure_text.contains(":io-untagged"),
        "pure artifact should omit :io-untagged: {pure_text}"
    );
    let pure_loaded = CompiledFn::from_artifact_text(&pure_text).unwrap();
    assert_eq!(pure_loaded.signature(), pure_fn.signature());
    assert!(!pure_loaded.signature().effects.io);
    assert!(!pure_loaded.signature().effects.io_untagged);
    assert!(pure_loaded.signature().effects.io_caps.is_empty());

    let raw_dialect = Dialect::new().command(CommandSig::new(
        "raw/io",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let raw_fn = declare_with(&raw_dialect, "raw_only", "(fn [id] (raw/io id))").unwrap();
    let raw_text = raw_fn.to_artifact_text();
    assert!(
        !raw_text.contains(":io-untagged") && !raw_text.contains(":io-caps"),
        "untagged-only artifact should omit :io-untagged and :io-caps: {raw_text}"
    );
    let raw_loaded = CompiledFn::from_artifact_text_with_dialect(&raw_dialect, &raw_text).unwrap();
    assert_eq!(raw_loaded.signature(), raw_fn.signature());
    assert!(raw_loaded.signature().effects.io);
    assert!(raw_loaded.signature().effects.io_untagged);
    assert!(raw_loaded.signature().effects.io_caps.is_empty());

    let read_fn = declare_with(&dialect, "read_one", "(fn [id] (db/get id))").unwrap();
    let read_text = read_fn.to_artifact_text();
    assert!(
        read_text.contains(":io-untagged false") && read_text.contains(":io-caps [\"db/read\"]"),
        "tagged artifact must serialize :io-untagged and :io-caps: {read_text}"
    );
    let read_loaded = CompiledFn::from_artifact_text(&read_text).unwrap();
    assert_eq!(read_loaded.signature(), read_fn.signature());
    assert!(read_loaded.signature().effects.io);
    assert!(!read_loaded.signature().effects.io_untagged);
    assert_eq!(read_loaded.signature().effects.io_caps, caps(&["db/read"]));
    let read_loaded_d = CompiledFn::from_artifact_text_with_dialect(&dialect, &read_text).unwrap();
    assert_eq!(read_loaded_d.signature(), read_fn.signature());
    let read_info = artifact_fallback_info(&read_text).unwrap();
    assert_eq!(&read_info.signature, read_fn.signature());
    let db_get_sig = read_info
        .commands
        .iter()
        .find(|c| c.name == "db/get")
        .expect("db/get command in fallback info");
    assert_eq!(db_get_sig.io_caps, caps(&["db/read"]));
    let read_recompiled = recompile_artifact(&dialect, "read_one", &read_text).unwrap();
    assert_eq!(read_recompiled.signature(), read_fn.signature());

    let mixed_fn = declare_with(
        &dialect,
        "mixed_io",
        "(fn [id] (+ (db/get id) (raw/io id)))",
    )
    .unwrap();
    let mixed_text = mixed_fn.to_artifact_text();
    assert!(
        mixed_text.contains(":io-untagged true") && mixed_text.contains(":io-caps [\"db/read\"]"),
        "mixed artifact must serialize :io-untagged true and :io-caps: {mixed_text}"
    );
    let mixed_loaded = CompiledFn::from_artifact_text_with_dialect(&dialect, &mixed_text).unwrap();
    assert_eq!(mixed_loaded.signature(), mixed_fn.signature());
    assert!(mixed_loaded.signature().effects.io);
    assert!(mixed_loaded.signature().effects.io_untagged);
    assert_eq!(mixed_loaded.signature().effects.io_caps, caps(&["db/read"]));
    let mixed_recompiled = recompile_artifact(&dialect, "mixed_io", &mixed_text).unwrap();
    assert_eq!(mixed_recompiled.signature(), mixed_fn.signature());
}

#[test]
fn given_legacy_io_true_artifact_without_io_caps_fields_when_decoded_then_decodes_as_untagged() {
    let raw_dialect = Dialect::new().command(CommandSig::new(
        "raw/io",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let raw_fn = declare_with(&raw_dialect, "legacy_io", "(fn [id] (raw/io id))").unwrap();
    let legacy_text = raw_fn.to_artifact_text();
    assert!(legacy_text.contains(":effects {:io true :fails []}"));
    assert!(!legacy_text.contains(":io-untagged"));
    assert!(!legacy_text.contains(":io-caps"));

    let loaded = CompiledFn::from_artifact_text(&legacy_text).unwrap();
    assert!(loaded.signature().effects.io);
    assert!(loaded.signature().effects.io_untagged);
    assert!(loaded.signature().effects.io_caps.is_empty());

    let info = artifact_fallback_info(&legacy_text).unwrap();
    assert!(info.signature.effects.io);
    assert!(info.signature.effects.io_untagged);
    assert!(info.signature.effects.io_caps.is_empty());
    assert!(info.commands[0].io_caps.is_empty());
}

#[test]
fn given_host_reclassifies_command_io_caps_when_loading_or_recompiling_artifact_then_detects_drift()
{
    let read_dialect = Dialect::new().command(
        CommandSig::new(
            "db/get",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        )
        .with_io_capability("db/read"),
    );
    let read_fn = declare_with(&read_dialect, "read_one", "(fn [id] (db/get id))").unwrap();
    let text = read_fn.to_artifact_text();

    let write_dialect = Dialect::new().command(
        CommandSig::new(
            "db/get",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        )
        .with_io_capability("db/write"),
    );
    assert!(
        matches!(
            CompiledFn::from_artifact_text_with_dialect(&write_dialect, &text),
            Err(ArtifactError::InvalidFormat(_))
        ),
        "from_artifact_text_with_dialect must reject db/read -> db/write drift"
    );
    assert!(
        matches!(
            recompile_artifact(&write_dialect, "read_one", &text),
            Err(ArtifactRecompileError::CapabilityMismatch {
                kind: "command",
                ref name,
                ..
            }) if name == "db/get"
        ),
        "recompile_artifact must reject db/read -> db/write drift"
    );

    let untagged_dialect = Dialect::new().command(CommandSig::new(
        "db/get",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    assert!(
        matches!(
            CompiledFn::from_artifact_text_with_dialect(&untagged_dialect, &text),
            Err(ArtifactError::InvalidFormat(_))
        ),
        "from_artifact_text_with_dialect must reject db/read -> untagged drift"
    );
    assert!(
        matches!(
            recompile_artifact(&untagged_dialect, "read_one", &text),
            Err(ArtifactRecompileError::CapabilityMismatch {
                kind: "command",
                ref name,
                ..
            }) if name == "db/get"
        ),
        "recompile_artifact must reject db/read -> untagged drift"
    );

    let untagged_fn = declare_with(&untagged_dialect, "raw_one", "(fn [id] (db/get id))").unwrap();
    let untagged_text = untagged_fn.to_artifact_text();
    assert!(
        matches!(
            CompiledFn::from_artifact_text_with_dialect(&read_dialect, &untagged_text),
            Err(ArtifactError::InvalidFormat(_))
        ),
        "from_artifact_text_with_dialect must reject untagged -> db/read drift"
    );
    assert!(
        matches!(
            recompile_artifact(&read_dialect, "raw_one", &untagged_text),
            Err(ArtifactRecompileError::CapabilityMismatch {
                kind: "command",
                ref name,
                ..
            }) if name == "db/get"
        ),
        "recompile_artifact must reject untagged -> db/read drift"
    );

    let spec_read_dialect =
        Dialect::new()
            .io_capability("db/read")
            .specialized_command("db/query", |_call| {
                Ok(CommandSig::new(
                    "db/query",
                    vec![CommandType::Scalar(BoundaryType::Text)],
                    CommandType::Scalar(BoundaryType::Int),
                )
                .with_io_capability("db/read"))
            });
    let spec_fn =
        declare_with(&spec_read_dialect, "q", r#"(fn [] (db/query "SELECT 1"))"#).unwrap();
    let spec_text = spec_fn.to_artifact_text();

    let spec_write_dialect = Dialect::new()
        .io_capability("db/write")
        .specialized_command("db/query", |_call| {
            Ok(CommandSig::new(
                "db/query",
                vec![CommandType::Scalar(BoundaryType::Text)],
                CommandType::Scalar(BoundaryType::Int),
            )
            .with_io_capability("db/write"))
        });
    assert!(
        matches!(
            recompile_artifact(&spec_write_dialect, "q", &spec_text),
            Err(ArtifactRecompileError::SignatureMismatch { .. })
        ),
        "recompile_artifact must detect specialized command capability drift"
    );
}

#[test]
fn given_malformed_or_inconsistent_io_caps_in_artifact_when_decoded_then_rejected_with_artifact_error(
) {
    let dialect = Dialect::new()
        .command(
            CommandSig::new(
                "db/get",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            )
            .with_io_capability("db/read"),
        )
        .pipe_source(CommandSig::new(
            "rows/all",
            vec![],
            CommandType::Scalar(BoundaryType::Int),
        ));
    let f = declare_with(&dialect, "read_one", "(fn [id] (db/get id))").unwrap();
    let base = f.to_artifact_text();

    let bad_cases = [
        (
            "invalid cap name in effects",
            base.replacen(":io-caps [\"db/read\"]", ":io-caps [\"io\"]", 1),
        ),
        (
            "empty cap name in effects",
            base.replacen(":io-caps [\"db/read\"]", ":io-caps [\"\"]", 1),
        ),
        (
            "duplicate cap name in effects",
            base.replacen(
                ":io-caps [\"db/read\"]",
                ":io-caps [\"db/read\" \"db/read\"]",
                1,
            ),
        ),
        (
            "non-vector io-caps in effects",
            base.replacen(":io-caps [\"db/read\"]", ":io-caps \"db/read\"", 1),
        ),
        (
            "non-string element in io-caps",
            base.replacen(":io-caps [\"db/read\"]", ":io-caps [123]", 1),
        ),
        (
            "non-bool io-untagged in effects",
            base.replacen(":io-untagged false", ":io-untagged \"false\"", 1),
        ),
        (
            "io false with io-untagged true",
            base.replacen(
                ":effects {:io true :io-untagged false :io-caps [\"db/read\"]",
                ":effects {:io false :io-untagged true :io-caps []",
                1,
            ),
        ),
        (
            "io false with non-empty io-caps",
            base.replacen(
                ":effects {:io true :io-untagged false :io-caps [\"db/read\"]",
                ":effects {:io false :io-untagged false :io-caps [\"db/read\"]",
                1,
            ),
        ),
        (
            "io true with io-untagged false and empty io-caps",
            base.replacen(
                ":effects {:io true :io-untagged false :io-caps [\"db/read\"]",
                ":effects {:io true :io-untagged false :io-caps []",
                1,
            ),
        ),
        (
            "invalid cap name in command sig",
            base.replace(
                ":ret [\"scalar\" \"int\"] :io-caps [\"db/read\"]",
                ":ret [\"scalar\" \"int\"] :io-caps [\"bad cap\"]",
            ),
        ),
        (
            "non-empty io-caps on pipe source",
            base.replace(
                ":pipe_sources [{:name \"rows/all\" :params [] :ret [\"scalar\" \"int\"]}]",
                ":pipe_sources [{:name \"rows/all\" :params [] :ret [\"scalar\" \"int\"] :io-caps [\"db/read\"]}]",
            ),
        ),
    ];

    for (label, mutated) in bad_cases {
        assert_ne!(
            mutated, base,
            "mutation `{label}` did not alter artifact text"
        );
        let err = CompiledFn::from_artifact_text(&mutated);
        assert!(
            matches!(err, Err(ArtifactError::InvalidFormat(_))),
            "expected InvalidFormat for `{label}`, got: {err:?}"
        );
    }
}
