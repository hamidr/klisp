use crate::bytecode::{Chunk, ChunkPools, ChunkSet, Op};
use crate::eval::{self, Program};
use crate::{
    declare, ArtifactError, BatchRowError, BoundaryType, CallError, ChainLimits, CompiledFn,
    Effects, IoCache, Journal, Limits, Pos, Signature, Value, DEFAULT_FUEL,
};
use std::collections::BTreeMap;
use std::sync::Arc;

fn helper_signature() -> Signature {
    Signature {
        params: vec![BoundaryType::Int],
        ret: BoundaryType::Int,
        ret_optional: false,
        effects: Effects::default(),
    }
}

fn unlinked_fn(extern_name: &str) -> CompiledFn {
    let chunk = Chunk {
        params_count: 1,
        locals_count: 1,
        code: vec![Op::LoadExtern(0), Op::LoadLocal(0), Op::Call(1), Op::Return],
        positions: vec![Pos::default(); 4],
        pools: ChunkPools::default(),
        source: Some(Arc::from("caller")),
        has_effects: false,
    };
    let mut program = Program::from_bytecode(
        Arc::from("caller"),
        Arc::new(ChunkSet::new(vec![chunk])),
        0,
        Vec::new(),
        Vec::new(),
    );
    program.externs = Arc::new(vec![(extern_name.to_string(), helper_signature())]);
    CompiledFn {
        program,
        signature: helper_signature(),
        expanded: "(fn [x] (helper x))".to_string(),
        artifact_expanded: None,
        meta: BTreeMap::new(),
        linked_from_externs: false,
    }
}

#[test]
fn given_op_load_extern_when_checking_size_then_op_remains_16_bytes() {
    assert_eq!(std::mem::size_of::<Op>(), 16);
    assert_eq!(Op::LoadExtern(7), Op::LoadExtern(7));
}

#[test]
fn given_standalone_fn_when_checking_externs_and_is_linked_then_empty_and_linked() {
    let f = declare("inc", "(fn [x] (+ x 1))").expect("declare standalone fn");
    assert!(f.externs().is_empty());
    assert!(f.is_linked());
}

#[test]
fn given_unlinked_fn_when_checking_externs_and_is_linked_then_reports_externs_and_not_linked() {
    let f = unlinked_fn("helper");
    assert_eq!(f.externs(), &[("helper".to_string(), helper_signature())]);
    assert!(!f.is_linked());
}

#[test]
fn given_unlinked_fn_when_called_via_call_batch_and_step_then_fails_immediately_with_zero_fuel() {
    let f = unlinked_fn("tax_rate");
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let chain_limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let args = [Value::Int(10)];

    let outcome = f.call(&args, &limits);
    assert_eq!(outcome.fuel_used, 0);
    assert!(
        matches!(outcome.result, Err(CallError::Body { ref reason, .. }) if reason.contains("tax_rate")),
        "expected unlinked CallError naming tax_rate, got {:?}",
        outcome.result
    );

    let batch = f.call_batch(&[vec![Value::Int(10)]], &limits);
    assert_eq!(batch.total_fuel_used, 0);
    assert!(
        matches!(
            batch.result,
            Err(BatchRowError {
                row: 0,
                error: CallError::Body { ref reason, .. }
            }) if reason.contains("tax_rate")
        ),
        "expected unlinked BatchRowError naming tax_rate, got {:?}",
        batch.result
    );

    let batch_all = f.call_batch_all(&[vec![Value::Int(10)], vec![Value::Int(20)]], &limits);
    assert_eq!(batch_all.len(), 2);
    for row in &batch_all {
        assert_eq!(row.fuel_used, 0);
        assert!(
            matches!(row.result, Err(CallError::Body { ref reason, .. }) if reason.contains("tax_rate")),
            "expected unlinked CallError naming tax_rate, got {:?}",
            row.result
        );
    }

    let step = f.step(&args, &Journal::new(), &chain_limits);
    assert_eq!(step.fuel_used, 0);
    assert!(
        matches!(step.result, Err(CallError::Body { ref reason, .. }) if reason.contains("tax_rate")),
        "expected unlinked step CallError naming tax_rate, got {:?}",
        step.result
    );

    let mut cache = IoCache::default();
    let step_cached = f.step_cached(&args, &Journal::new(), &mut cache, &chain_limits);
    assert_eq!(step_cached.fuel_used, 0);
    assert!(
        matches!(step_cached.result, Err(CallError::Body { ref reason, .. }) if reason.contains("tax_rate")),
        "expected unlinked step_cached CallError naming tax_rate, got {:?}",
        step_cached.result
    );
}

#[test]
fn given_chunk_executing_load_extern_directly_in_eval_when_run_then_returns_body_error() {
    let f = unlinked_fn("missing_dep");
    let outcome = eval::eval_pure(
        &f.program,
        &[Value::Int(1)],
        false,
        &Limits::unbounded(DEFAULT_FUEL),
    );
    assert!(
        matches!(outcome.result, Err(CallError::Body { ref reason, .. }) if reason.contains("missing_dep")),
        "expected VM defense-in-depth CallError naming missing_dep, got {:?}",
        outcome.result
    );
}

#[test]
fn given_standalone_and_unlinked_fn_when_try_to_artifact_text_then_succeeds() {
    let standalone = declare("inc", "(fn [x] (+ x 1))").expect("declare standalone fn");
    let text = standalone
        .try_to_artifact_text()
        .expect("standalone artifact serialization should succeed");
    assert_eq!(text, standalone.to_artifact_text());

    let unlinked = unlinked_fn("helper");
    let unlinked_text = unlinked
        .try_to_artifact_text()
        .expect("unlinked artifact serialization should succeed");
    assert!(unlinked_text.contains("load_extern"));
}

#[test]
fn given_linked_from_externs_fn_when_try_to_artifact_text_then_returns_artifact_error() {
    let mut linked = declare("inc", "(fn [x] (+ x 1))").expect("declare fn");
    linked.linked_from_externs = true;
    let err = linked
        .try_to_artifact_text()
        .expect_err("linked function should refuse artifact serialization");
    assert!(
        matches!(err, ArtifactError::InvalidFormat(ref msg) if msg.contains("linked")),
        "expected ArtifactError::InvalidFormat mentioning linked, got {err:?}"
    );
}

#[test]
fn given_v4_artifact_when_decoded_and_recompiled_then_returns_unsupported_version_4_and_upgrades() {
    use crate::{artifact_fallback_info, recompile_artifact_with, Dialect, SourceLimits};

    let standalone = declare("inc", "(fn [^int x] (+ x 1))").expect("declare standalone fn");
    let v6_text = standalone.to_artifact_text();
    assert!(
        v6_text.starts_with("{:version 7 "),
        "expected v6 artifact, got: {v6_text}"
    );
    let v4_text = v6_text.replacen("{:version 7 ", "{:version 4 ", 1);
    assert_eq!(
        CompiledFn::from_artifact_text(&v4_text).unwrap_err(),
        ArtifactError::UnsupportedVersion(4)
    );

    let info = artifact_fallback_info(&v4_text).expect("v4 fallback info must still parse");
    assert_eq!(info.expanded, standalone.expanded());
    assert_eq!(&info.signature, standalone.signature());
    assert!(info.externs.is_empty());

    let recompiled =
        recompile_artifact_with(&Dialect::new(), "inc", &v4_text, SourceLimits::default())
            .expect("v4 artifact must recompile via fallback");
    assert_eq!(recompiled.signature(), standalone.signature());
    assert!(recompiled.externs().is_empty());
    assert!(recompiled.is_linked());
    assert_eq!(
        recompiled
            .call(&[Value::Int(41)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Int(42)
    );
}

#[test]
fn given_unlinked_artifact_when_round_tripped_verified_and_recompiled_without_modules_then_externs_preserved(
) {
    use crate::{artifact_fallback_info_with, recompile_artifact_with, Dialect, SourceLimits};

    let unlinked = unlinked_fn("helper");
    let text = unlinked
        .try_to_artifact_text()
        .expect("unlinked artifact serialization");
    assert!(text.starts_with("{:version 7 "), "expected v6: {text}");
    assert!(text.contains(":externs ["), "expected :externs in {text}");

    let restored = CompiledFn::from_artifact_text_with_dialect(&Dialect::new(), &text)
        .expect("unlinked v5 artifact should round-trip");
    assert_eq!(restored.externs(), unlinked.externs());
    assert!(!restored.is_linked());

    let oob_text = text.replacen(r#"["load_extern" 0]"#, r#"["load_extern" 1]"#, 1);
    let oob_err = CompiledFn::from_artifact_text_with_dialect(&Dialect::new(), &oob_text)
        .expect_err("out-of-bounds LoadExtern must be rejected");
    assert!(
        matches!(oob_err, ArtifactError::InvalidFormat(ref msg) if msg.contains("extern")),
        "expected InvalidFormat mentioning extern, got {oob_err:?}"
    );

    let future_text = text.replacen("{:version 7 ", "{:version 999 ", 1);
    let info = artifact_fallback_info_with(&future_text, SourceLimits::default())
        .expect("future version fallback info must extract :externs");
    assert_eq!(info.externs, unlinked.externs());

    let recompiled = recompile_artifact_with(
        &Dialect::new(),
        "caller",
        &future_text,
        SourceLimits::default(),
    )
    .expect("recompile_artifact_with must recompile unlinked artifact without helper source");
    assert_eq!(recompiled.signature(), unlinked.signature());
    assert_eq!(recompiled.externs(), unlinked.externs());
    assert!(!recompiled.is_linked());
}

#[cfg(feature = "modules")]
mod declare_with_externs_tests {
    use crate::bytecode::Op;
    use crate::{
        declare_with_externs, BoundaryType, CallError, CommandSig, CommandType, DiagnosticKind,
        Dialect, EffectPolicy, Effects, HostCallContext, HostPureError, Limits, Signature,
        SignatureContract, Value, DEFAULT_FUEL,
    };
    use std::collections::{BTreeMap, BTreeSet};

    fn pure_sig(params: Vec<BoundaryType>, ret: BoundaryType, ret_optional: bool) -> Signature {
        Signature {
            params,
            ret,
            ret_optional,
            effects: Effects::default(),
        }
    }

    #[test]
    fn given_pure_scalar_extern_when_declared_then_emits_load_extern_and_guards_unlinked_call() {
        let dialect = Dialect::new();
        let helper_sig = pure_sig(vec![BoundaryType::Int], BoundaryType::Int, false);
        let compiled = declare_with_externs(
            &dialect,
            "caller",
            "(fn [^int x] (+ (double x) 1))",
            |sym| match sym {
                "double" => Ok(Some(helper_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare_with_externs should succeed");

        assert_eq!(compiled.signature().to_string(), "(int) -> int");
        assert_eq!(compiled.externs(), &[("double".to_string(), helper_sig)]);
        assert!(!compiled.is_linked());
        assert!(
            compiled.program.chunks[0].code.contains(&Op::LoadExtern(0)),
            "expected Op::LoadExtern(0) in caller bytecode"
        );

        let out = compiled.call(&[Value::Int(5)], &Limits::unbounded(DEFAULT_FUEL));
        assert_eq!(out.fuel_used, 0);
        assert!(
            matches!(out.result, Err(CallError::Body { ref reason, .. }) if reason.contains("double")),
            "expected unlinked CallError naming double, got {:?}",
            out.result
        );
    }

    #[test]
    fn given_first_class_extern_when_passed_to_map_then_types_and_emits_load_extern() {
        let dialect = Dialect::new();
        let inc_sig = pure_sig(vec![BoundaryType::Int], BoundaryType::Int, false);
        let compiled =
            declare_with_externs(
                &dialect,
                "inc_all",
                "(fn [xs] (map inc xs))",
                |sym| match sym {
                    "inc" => Ok(Some(inc_sig.clone())),
                    _ => Ok(None),
                },
            )
            .expect("first-class extern should compile");

        assert_eq!(
            compiled.signature().to_string(),
            "((list int)) -> (list int)"
        );
        assert_eq!(compiled.externs(), &[("inc".to_string(), inc_sig)]);
        assert!(!compiled.is_linked());
        assert!(compiled.program.chunks[0].code.contains(&Op::LoadExtern(0)));
    }

    #[test]
    fn given_optional_return_extern_when_declared_then_wraps_ret_in_option() {
        let dialect = Dialect::new();
        let lookup_sig = pure_sig(vec![BoundaryType::Text], BoundaryType::Int, true);

        let unwrapped = declare_with_externs(
            &dialect,
            "lookup_or_zero",
            "(fn [k] (match (lookup k) (some v) (+ v 1) nil 0))",
            |sym| match sym {
                "lookup" => Ok(Some(lookup_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("matching optional extern return should succeed");
        assert_eq!(unwrapped.signature().to_string(), "(text) -> int");

        let passthrough = declare_with_externs(
            &dialect,
            "forward_lookup",
            "(fn [k] (lookup k))",
            |sym| match sym {
                "lookup" => Ok(Some(lookup_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("forwarding optional extern return should succeed");
        assert!(passthrough.signature().ret_optional);
        assert_eq!(passthrough.signature().ret, BoundaryType::Int);
    }

    #[test]
    fn given_open_record_extern_when_called_with_extra_fields_then_instantiates_fresh_row_vars() {
        let dialect = Dialect::new();
        let mut req = BTreeMap::new();
        req.insert("a".to_string(), BoundaryType::Int);
        let get_a_sig = pure_sig(
            vec![BoundaryType::OpenRecord(req)],
            BoundaryType::Int,
            false,
        );

        let compiled = declare_with_externs(
            &dialect,
            "sum_two_records",
            r#"(fn [] (+ (get_a {:a 1 :b "x"}) (get_a {:a 2 :c true})))"#,
            |sym| match sym {
                "get_a" => Ok(Some(get_a_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("open record extern should accept distinct extra fields per call");
        assert_eq!(compiled.signature().to_string(), "() -> int");

        let err = declare_with_externs(
            &dialect,
            "missing_field",
            r#"(fn [] (get_a {:b "x"}))"#,
            |sym| match sym {
                "get_a" => Ok(Some(get_a_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect_err("missing required field should fail type checking");
        assert_eq!(err.kind, DiagnosticKind::Type);
    }

    #[test]
    fn given_pipe_extern_when_taking_and_returning_pipe_then_types_correctly() {
        let dialect = Dialect::new();
        let make_pipe_sig = pure_sig(
            vec![BoundaryType::Int],
            BoundaryType::Pipe(Box::new(BoundaryType::Int)),
            false,
        );
        let sum_pipe_sig = pure_sig(
            vec![BoundaryType::Pipe(Box::new(BoundaryType::Int))],
            BoundaryType::Int,
            false,
        );

        let compiled = declare_with_externs(
            &dialect,
            "pipeline_sum",
            "(fn [^int n] (sum_pipe (make_pipe n)))",
            |sym| match sym {
                "make_pipe" => Ok(Some(make_pipe_sig.clone())),
                "sum_pipe" => Ok(Some(sum_pipe_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("pipe externs should compose");
        assert_eq!(compiled.signature().to_string(), "(int) -> int");
        assert_eq!(compiled.externs().len(), 2);
        assert_eq!(compiled.externs()[0].0, "make_pipe");
        assert_eq!(compiled.externs()[1].0, "sum_pipe");
    }

    #[test]
    fn given_effectful_externs_when_declared_then_effects_propagate_and_contract_enforces() {
        let dialect = Dialect::new();

        let io_sig = Signature {
            params: vec![BoundaryType::Int],
            ret: BoundaryType::Int,
            ret_optional: false,
            effects: Effects {
                io: true,
                io_untagged: true,
                io_caps: BTreeSet::new(),
                fails: Vec::new(),
            },
        };
        let io_caller =
            declare_with_externs(
                &dialect,
                "io_caller",
                "(fn [x] (do_io x))",
                |sym| match sym {
                    "do_io" => Ok(Some(io_sig.clone())),
                    _ => Ok(None),
                },
            )
            .expect("untagged io extern should compile");
        assert!(io_caller.signature().effects.io);
        assert!(io_caller.signature().effects.io_untagged);
        assert!(io_caller.signature().effects.io_caps.is_empty());

        let mut caps = BTreeSet::new();
        caps.insert("db/read".to_string());
        let cap_sig = Signature {
            params: vec![BoundaryType::Int],
            ret: BoundaryType::Text,
            ret_optional: false,
            effects: Effects {
                io: true,
                io_untagged: false,
                io_caps: caps.clone(),
                fails: Vec::new(),
            },
        };
        let cap_caller = declare_with_externs(
            &dialect,
            "cap_caller",
            "(fn [id] (db_read id))",
            |sym| match sym {
                "db_read" => Ok(Some(cap_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("capability-tagged io extern should compile");
        assert!(cap_caller.signature().effects.io);
        assert!(!cap_caller.signature().effects.io_untagged);
        assert_eq!(cap_caller.signature().effects.io_caps, caps);

        let fail_sig = Signature {
            params: vec![BoundaryType::Int],
            ret: BoundaryType::Int,
            ret_optional: false,
            effects: Effects {
                io: false,
                io_untagged: false,
                io_caps: BTreeSet::new(),
                fails: vec![BoundaryType::Text],
            },
        };
        let fail_caller = declare_with_externs(
            &dialect,
            "fail_caller",
            "(fn [x] (may_fail x))",
            |sym| match sym {
                "may_fail" => Ok(Some(fail_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("failing extern should compile");
        assert_eq!(
            fail_caller.signature().effects.fails,
            vec![BoundaryType::Text]
        );

        let recovered = declare_with_externs(
            &dialect,
            "recovered_caller",
            "(fn [x] (recover (may_fail x) _ 0))",
            |sym| match sym {
                "may_fail" => Ok(Some(fail_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("recovering failing extern should compile");
        assert!(recovered.signature().effects.is_pure());

        let pure_dialect = Dialect::new()
            .with_contract(SignatureContract::new().with_effects(EffectPolicy::pure()));
        let contract_err = declare_with_externs(
            &pure_dialect,
            "bad_pure",
            "(fn [x] (do_io x))",
            |sym| match sym {
                "do_io" => Ok(Some(io_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect_err("pure contract must reject io extern");
        assert_eq!(contract_err.kind, DiagnosticKind::Contract);
    }

    #[test]
    fn given_resolver_laziness_and_errors_when_declaring_then_only_free_symbols_queried() {
        let dialect = Dialect::new()
            .with_core_prelude()
            .command(CommandSig::new(
                "host/log",
                vec![CommandType::Scalar(BoundaryType::Text)],
                CommandType::unit(),
            ))
            .pure_fn(
                CommandSig::new(
                    "host/double",
                    vec![CommandType::Scalar(BoundaryType::Int)],
                    CommandType::Scalar(BoundaryType::Int),
                ),
                |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
                    [Value::Int(n)] => Ok(Value::Int(n * 2)),
                    _ => Err(HostPureError::new("bad args")),
                },
            );

        let helper_sig = pure_sig(vec![BoundaryType::Int], BoundaryType::Int, false);
        let mut queried = Vec::new();
        let compiled = declare_with_externs(
            &dialect,
            "self_rec",
            r#"(fn [^int n]
                 (let [shadowed 10]
                   (if (<= n 0)
                     (+ shadowed (+ (-> n (ext_fn) (host/double)) (ext_fn 1)))
                     (do (host/log "step") (self_rec (- n 1))))))"#,
            |sym| {
                queried.push(sym.to_string());
                match sym {
                    "ext_fn" => Ok(Some(helper_sig.clone())),
                    _ => Ok(None),
                }
            },
        )
        .expect("declare_with_externs should skip locals, self, builtins, commands, pure_fns");
        assert_eq!(queried, vec!["ext_fn".to_string()]);
        assert_eq!(compiled.externs().len(), 1);

        let none_err = declare_with_externs(&dialect, "missing", "(fn [x] (nope x))", |_| Ok(None))
            .expect_err("Ok(None) must fail with unknown symbol");
        assert_eq!(none_err.kind, DiagnosticKind::Type);
        assert!(
            none_err.message.contains("unknown symbol"),
            "expected unknown symbol diagnostic, got: {}",
            none_err.message
        );

        let resolver_err = declare_with_externs(&dialect, "broken", "(fn [x] (bad_ext x))", |_| {
            Err("catalog unavailable".to_string())
        })
        .expect_err("Err(msg) must fail with DiagnosticKind::Resolver");
        assert_eq!(resolver_err.kind, DiagnosticKind::Resolver);
        assert!(
            resolver_err.message.contains("catalog unavailable"),
            "expected resolver message, got: {}",
            resolver_err.message
        );
    }

    #[test]
    fn given_type_mismatch_against_extern_when_declared_then_rejected_at_declare_time() {
        let dialect = Dialect::new();
        let helper_sig = pure_sig(vec![BoundaryType::Int], BoundaryType::Int, false);

        let bad_arg = declare_with_externs(
            &dialect,
            "bad_arg",
            r#"(fn [] (helper "not-an-int"))"#,
            |sym| match sym {
                "helper" => Ok(Some(helper_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect_err("wrong arg type should fail");
        assert_eq!(bad_arg.kind, DiagnosticKind::Type);

        let bad_arity = declare_with_externs(
            &dialect,
            "bad_arity",
            "(fn [] (helper 1 2))",
            |sym| match sym {
                "helper" => Ok(Some(helper_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect_err("wrong arity should fail");
        assert_eq!(bad_arity.kind, DiagnosticKind::Type);
    }

    #[test]
    fn given_zero_externs_when_declared_with_externs_then_immediately_linked_and_callable() {
        let dialect = Dialect::new();
        let mut called = false;
        let compiled = declare_with_externs(&dialect, "add_one", "(fn [x] (+ x 1))", |_| {
            called = true;
            Ok(None)
        })
        .expect("zero-extern function should compile");

        assert!(!called);
        assert!(compiled.externs().is_empty());
        assert!(compiled.is_linked());
        let out = compiled.call(&[Value::Int(41)], &Limits::unbounded(DEFAULT_FUEL));
        assert_eq!(out.result.expect("should execute directly"), Value::Int(42));
    }

    #[test]
    fn given_declare_with_externs_when_serialized_round_tripped_and_recompiled_then_omits_helper_and_preserves_externs(
    ) {
        use crate::{
            artifact_fallback_info_with, declare, recompile_artifact_with, ArtifactError,
            CompiledFn, SourceLimits,
        };

        let helper = declare(
            "secret_helper",
            r#"(fn [^int x] (let [tag "HELPER_ONLY_SENTINEL_STRING"] (if (= tag "") 0 (+ x 1))))"#,
        )
        .expect("declare helper");
        let helper_sig = helper.signature().clone();

        let dialect = Dialect::new();
        let caller = declare_with_externs(
            &dialect,
            "caller",
            "(fn [^int x] (+ (secret_helper x) 1))",
            |sym| match sym {
                "secret_helper" => Ok(Some(helper_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare_with_externs");

        let artifact = caller.to_artifact_text();
        assert_eq!(
            caller.try_to_artifact_text().expect("try_to_artifact_text"),
            artifact
        );
        assert!(
            artifact.starts_with("{:version 7 "),
            "expected v6 artifact, got: {artifact}"
        );
        assert!(
            artifact.contains(":externs ["),
            "expected :externs in artifact, got: {artifact}"
        );
        assert!(
            artifact.contains("secret_helper"),
            "expected extern name in artifact"
        );
        assert!(
            !artifact.contains("HELPER_ONLY_SENTINEL_STRING"),
            "caller artifact must not contain helper string/bytecode"
        );
        assert_eq!(
            caller.program.chunks.len(),
            1,
            "caller should have only its own chunk"
        );

        let restored = CompiledFn::from_artifact_text_with_dialect(&dialect, &artifact)
            .expect("v5 unlinked artifact round-trips");
        assert_eq!(restored.signature(), caller.signature());
        assert_eq!(
            restored.externs(),
            &[("secret_helper".to_string(), helper_sig.clone())]
        );
        assert!(!restored.is_linked());

        let oob = artifact.replacen(r#"["load_extern" 0]"#, r#"["load_extern" 1]"#, 1);
        assert!(matches!(
            CompiledFn::from_artifact_text_with_dialect(&dialect, &oob),
            Err(ArtifactError::InvalidFormat(_))
        ));

        let future = artifact.replacen("{:version 7 ", "{:version 999 ", 1);
        assert_eq!(
            CompiledFn::from_artifact_text_with_dialect(&dialect, &future).unwrap_err(),
            ArtifactError::UnsupportedVersion(999)
        );
        let info = artifact_fallback_info_with(&future, SourceLimits::default())
            .expect("fallback info from future v999 artifact");
        assert_eq!(
            info.externs,
            vec![("secret_helper".to_string(), helper_sig.clone())]
        );

        let recompiled =
            recompile_artifact_with(&dialect, "caller", &future, SourceLimits::default()).expect(
                "recompile_artifact_with should upgrade unlinked artifact without helper source",
            );
        assert_eq!(recompiled.signature(), caller.signature());
        assert_eq!(
            recompiled.externs(),
            &[("secret_helper".to_string(), helper_sig)]
        );
        assert!(!recompiled.is_linked());
        assert!(recompiled.program.chunks[0]
            .code
            .contains(&Op::LoadExtern(0)));
    }
}

#[cfg(feature = "modules")]
mod linker_tests {
    use crate::{
        declare, declare_with, declare_with_externs, recompile_artifact_with, ArtifactError,
        BoundaryType, CallError, ChainLimits, CommandSig, CommandType, CompiledFn, Dialect, DynVal,
        HostCallContext, HostPureError, Journal, Limits, LinkError, Linker, ListVal,
        OpaqueTypeSpec, PipeStage, PipeTerminal, SourceLimits, StepResult, Value, DEFAULT_FUEL,
    };
    use std::collections::BTreeMap;
    use std::sync::Arc;

    #[test]
    fn given_two_roots_sharing_helper_when_linked_via_bundle_then_share_chunkset_and_execute() {
        let dialect = Dialect::new();
        let helper = Arc::new(
            declare_with(&dialect, "shared_inc", "(fn [^int x] (+ x 1))").expect("declare helper"),
        );
        let helper_sig = helper.signature().clone();

        let root_a = Arc::new(
            declare_with_externs(
                &dialect,
                "root_a",
                "(fn [^int x] (* (shared_inc x) 2))",
                |sym| match sym {
                    "shared_inc" => Ok(Some(helper_sig.clone())),
                    _ => Ok(None),
                },
            )
            .expect("declare root_a"),
        );
        let root_b = Arc::new(
            declare_with_externs(
                &dialect,
                "root_b",
                "(fn [^int x] (+ (shared_inc x) 10))",
                |sym| match sym {
                    "shared_inc" => Ok(Some(helper_sig.clone())),
                    _ => Ok(None),
                },
            )
            .expect("declare root_b"),
        );

        let mut linker = Linker::new();
        linker
            .add("root_a", Arc::clone(&root_a))
            .expect("add root_a")
            .add("root_b", Arc::clone(&root_b))
            .expect("add root_b");

        let dup_err = linker
            .add("root_a", Arc::clone(&root_a))
            .expect_err("duplicate root must be rejected");
        assert_eq!(
            dup_err,
            LinkError::DuplicateRoot {
                name: "root_a".to_string()
            }
        );

        let mut resolve_count = 0usize;
        let bundle = linker
            .link(|sym| {
                resolve_count += 1;
                match sym {
                    "shared_inc" => Ok(Some(Arc::clone(&helper))),
                    _ => Ok(None),
                }
            })
            .expect("bundle link should succeed");

        assert_eq!(resolve_count, 1, "shared helper should be resolved once");
        let names: Vec<&str> = bundle.names().collect();
        assert_eq!(names, vec!["root_a", "root_b"]);

        let linked_a = bundle.get("root_a").expect("root_a in bundle");
        let linked_b = bundle.get("root_b").expect("root_b in bundle");
        assert!(bundle.get("missing").is_none());

        assert!(
            Arc::ptr_eq(&linked_a.program.chunks, &linked_b.program.chunks),
            "bundle roots must share the exact same Arc<ChunkSet>"
        );
        assert!(linked_a.is_linked());
        assert!(linked_b.is_linked());
        assert!(linked_a.externs().is_empty());
        assert!(linked_b.externs().is_empty());
        assert_eq!(linked_a.name(), "root_a");
        assert_eq!(linked_b.name(), "root_b");

        let limits = Limits::unbounded(DEFAULT_FUEL);
        assert_eq!(
            linked_a.call(&[Value::Int(5)], &limits).result.unwrap(),
            Value::Int(12)
        );
        assert_eq!(
            linked_b.call(&[Value::Int(5)], &limits).result.unwrap(),
            Value::Int(16)
        );

        assert!(matches!(
            linked_a.try_to_artifact_text(),
            Err(ArtifactError::InvalidFormat(_))
        ));
    }

    #[test]
    fn given_direct_transitive_diamond_first_class_and_closure_externs_when_linked_then_execute() {
        let dialect = Dialect::new();

        let d_fn =
            Arc::new(declare_with(&dialect, "leaf_d", "(fn [^int x] (+ x 3))").expect("declare d"));
        let d_sig = d_fn.signature().clone();

        let b_fn = Arc::new(
            declare_with_externs(&dialect, "mid_b", "(fn [^int x] (* (leaf_d x) 2))", |sym| {
                match sym {
                    "leaf_d" => Ok(Some(d_sig.clone())),
                    _ => Ok(None),
                }
            })
            .expect("declare b"),
        );
        let b_sig = b_fn.signature().clone();

        let c_fn = Arc::new(
            declare_with_externs(
                &dialect,
                "mid_c",
                "(fn [^int x] (+ (leaf_d x) 10))",
                |sym| match sym {
                    "leaf_d" => Ok(Some(d_sig.clone())),
                    _ => Ok(None),
                },
            )
            .expect("declare c"),
        );
        let c_sig = c_fn.signature().clone();

        let a_fn = declare_with_externs(
            &dialect,
            "top_a",
            "(fn [^int x] (+ (mid_b x) (mid_c x)))",
            |sym| match sym {
                "mid_b" => Ok(Some(b_sig.clone())),
                "mid_c" => Ok(Some(c_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare a");

        let mut d_resolves = 0usize;
        let linked_a = a_fn
            .link(|sym| match sym {
                "mid_b" => Ok(Some(Arc::clone(&b_fn))),
                "mid_c" => Ok(Some(Arc::clone(&c_fn))),
                "leaf_d" => {
                    d_resolves += 1;
                    Ok(Some(Arc::clone(&d_fn)))
                }
                _ => Ok(None),
            })
            .expect("diamond link should succeed");
        assert_eq!(d_resolves, 1, "diamond leaf must be resolved once");
        assert_eq!(
            linked_a.program.chunks.len(),
            a_fn.program.chunks.len()
                + b_fn.program.chunks.len()
                + c_fn.program.chunks.len()
                + d_fn.program.chunks.len(),
            "diamond leaf chunks must be merged once"
        );
        let limits = Limits::unbounded(DEFAULT_FUEL);
        assert_eq!(
            linked_a.call(&[Value::Int(4)], &limits).result.unwrap(),
            Value::Int((4 + 3) * 2 + (4 + 3 + 10))
        );

        let chain_top = declare_with_externs(
            &dialect,
            "chain_top",
            "(fn [^int x] (+ (mid_b x) 1))",
            |sym| match sym {
                "mid_b" => Ok(Some(b_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare chain_top");
        let linked_chain = chain_top
            .link(|sym| match sym {
                "mid_b" => Ok(Some(Arc::clone(&b_fn))),
                "leaf_d" => Ok(Some(Arc::clone(&d_fn))),
                _ => Ok(None),
            })
            .expect("transitive chain link");
        assert_eq!(
            linked_chain.call(&[Value::Int(5)], &limits).result.unwrap(),
            Value::Int((5 + 3) * 2 + 1)
        );

        let map_caller =
            declare_with_externs(&dialect, "map_caller", "(fn [xs] (map leaf_d xs))", |sym| {
                match sym {
                    "leaf_d" => Ok(Some(d_sig.clone())),
                    _ => Ok(None),
                }
            })
            .expect("declare map_caller");
        let linked_map = map_caller
            .link(|sym| match sym {
                "leaf_d" => Ok(Some(Arc::clone(&d_fn))),
                _ => Ok(None),
            })
            .expect("first-class extern link");
        let list_arg = Value::List(ListVal::new(vec![Value::Int(1), Value::Int(2)]));
        assert_eq!(
            linked_map.call(&[list_arg], &limits).result.unwrap(),
            Value::List(ListVal::new(vec![Value::Int(4), Value::Int(5)]))
        );

        let closure_helper = Arc::new(
            declare_with(
                &dialect,
                "add_offset_all",
                "(fn [^int offset ^(list int) xs] (map (fn [y] (+ y offset)) xs))",
            )
            .expect("declare closure_helper"),
        );
        let closure_sig = closure_helper.signature().clone();
        let closure_caller = declare_with_externs(
            &dialect,
            "closure_caller",
            "(fn [^int offset ^(list int) xs] (add_offset_all offset xs))",
            |sym| match sym {
                "add_offset_all" => Ok(Some(closure_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare closure_caller");
        let linked_closure = closure_caller
            .link(|sym| match sym {
                "add_offset_all" => Ok(Some(Arc::clone(&closure_helper))),
                _ => Ok(None),
            })
            .expect("closure helper link");
        assert_eq!(
            linked_closure
                .call(
                    &[
                        Value::Int(10),
                        Value::List(ListVal::new(vec![Value::Int(1), Value::Int(2)])),
                    ],
                    &limits,
                )
                .result
                .unwrap(),
            Value::List(ListVal::new(vec![Value::Int(11), Value::Int(12)]))
        );

        let standalone = declare("standalone", "(fn [^int x] (+ x 1))").expect("standalone");
        let linked_standalone = standalone
            .link(|_| Ok(None))
            .expect("zero-extern link succeeds");
        assert!(linked_standalone.is_linked());
        assert_eq!(
            linked_standalone
                .call(&[Value::Int(9)], &limits)
                .result
                .unwrap(),
            Value::Int(10)
        );
    }

    #[test]
    fn given_effectful_io_fail_and_pipe_externs_when_linked_then_execute() {
        let dialect = Dialect::new()
            .io_capability("db/read")
            .command(
                CommandSig::new(
                    "db/get",
                    vec![CommandType::Scalar(BoundaryType::Int)],
                    CommandType::Scalar(BoundaryType::Int),
                )
                .with_io_capability("db/read"),
            )
            .pipe_source(CommandSig::new(
                "nums/stream",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ));

        let io_helper = Arc::new(
            declare_with(
                &dialect,
                "fetch_plus_one",
                "(fn [^int id] (+ (db/get id) 1))",
            )
            .expect("declare io_helper"),
        );
        let io_sig = io_helper.signature().clone();
        let io_caller = declare_with_externs(
            &dialect,
            "io_caller",
            "(fn [^int id] (* (fetch_plus_one id) 10))",
            |sym| match sym {
                "fetch_plus_one" => Ok(Some(io_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare io_caller");
        let linked_io = io_caller
            .link(|sym| match sym {
                "fetch_plus_one" => Ok(Some(Arc::clone(&io_helper))),
                _ => Ok(None),
            })
            .expect("link io_caller");

        let chain_limits = ChainLimits::unbounded(DEFAULT_FUEL);
        let mut journal = Journal::new();
        let step1 = linked_io
            .step(&[Value::Int(7)], &journal, &chain_limits)
            .result
            .expect("step1");
        match step1 {
            StepResult::Command { command: cmd, .. } => {
                assert_eq!(cmd.name, "db/get");
                assert_eq!(cmd.args, vec![Value::Int(7)]);
                journal.push(cmd.name, cmd.args, Value::Int(41));
            }
            other => panic!("expected Command(db/get), got {other:?}"),
        }
        let step2 = linked_io
            .step(&[Value::Int(7)], &journal, &chain_limits)
            .result
            .expect("step2");
        assert_eq!(step2, StepResult::Done(Value::Int(420)));

        let fail_helper = Arc::new(
            declare_with(
                &dialect,
                "risky",
                r#"(fn [^int x] (if (< x 0) (fail "neg") (+ x 1)))"#,
            )
            .expect("declare fail_helper"),
        );
        let fail_sig = fail_helper.signature().clone();
        let recover_caller = declare_with_externs(
            &dialect,
            "safe_caller",
            "(fn [^int x] (recover (risky x) _ 0))",
            |sym| match sym {
                "risky" => Ok(Some(fail_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare recover_caller");
        let linked_recover = recover_caller
            .link(|sym| match sym {
                "risky" => Ok(Some(Arc::clone(&fail_helper))),
                _ => Ok(None),
            })
            .expect("link recover_caller");
        let limits = Limits::unbounded(DEFAULT_FUEL);
        assert_eq!(
            linked_recover
                .call(&[Value::Int(-5)], &limits)
                .result
                .unwrap(),
            Value::Int(0)
        );
        assert_eq!(
            linked_recover
                .call(&[Value::Int(5)], &limits)
                .result
                .unwrap(),
            Value::Int(6)
        );

        let pipe_helper = Arc::new(
            declare_with(
                &dialect,
                "make_doubled_pipe",
                "(fn [^(list int) xs] (pipe/map (pipe/from-list xs) (fn [x] (* x 2))))",
            )
            .expect("declare pipe_helper"),
        );
        let pipe_sig = pipe_helper.signature().clone();
        let pipe_caller = declare_with_externs(
            &dialect,
            "pipe_caller",
            "(fn [^(list int) xs] (pipe/collect (make_doubled_pipe xs)))",
            |sym| match sym {
                "make_doubled_pipe" => Ok(Some(pipe_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare pipe_caller");
        let linked_pipe = pipe_caller
            .link(|sym| match sym {
                "make_doubled_pipe" => Ok(Some(Arc::clone(&pipe_helper))),
                _ => Ok(None),
            })
            .expect("link pipe_caller");
        let xs = Value::List(ListVal::new(vec![Value::Int(2), Value::Int(5)]));
        match linked_pipe
            .step(&[xs], &Journal::new(), &chain_limits)
            .result
            .unwrap()
        {
            StepResult::Pipe {
                terminal: PipeTerminal::Collect(pipe_val),
                ..
            } => {
                assert_eq!(pipe_val.stages().len(), 1);
                match pipe_val.stages().next().expect("map stage") {
                    PipeStage::Map(f) => {
                        assert_eq!(
                            linked_pipe
                                .apply_func(f, &[Value::Int(5)], &limits)
                                .result
                                .unwrap(),
                            Value::Int(10)
                        );
                    }
                    other => panic!("expected PipeStage::Map, got {other:?}"),
                }
            }
            other => panic!("expected StepResult::Pipe(Collect), got {other:?}"),
        }
    }

    #[test]
    fn given_host_pure_fns_and_dyn_schemas_in_both_units_when_linked_then_rebased_correctly() {
        let host_add10 = |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
            [Value::Int(n)] => Ok(Value::Int(n + 10)),
            _ => Err(HostPureError::new("bad args")),
        };
        let host_mul3 = |args: &[Value], _ctx: &mut HostCallContext<'_>| match args {
            [Value::Int(n)] => Ok(Value::Int(n * 3)),
            _ => Err(HostPureError::new("bad args")),
        };
        let sig_add10 = CommandSig::new(
            "host/add10",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        );
        let sig_mul3 = CommandSig::new(
            "host/mul3",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        );

        let helper_dialect = Dialect::new().pure_fn(sig_mul3.clone(), host_mul3);
        let caller_dialect = Dialect::new().pure_fn(sig_add10.clone(), host_add10);

        let helper = Arc::new(
            declare_with(
                &helper_dialect,
                "helper_pure_dyn",
                r#"(fn [^dyn d]
                     (match (decode {:b int} d)
                       (ok r) (host/mul3 (:b r))
                       (err _) 0))"#,
            )
            .expect("declare helper_pure_dyn"),
        );
        let helper_sig = helper.signature().clone();

        let caller = declare_with_externs(
            &caller_dialect,
            "caller_pure_dyn",
            r#"(fn [^dyn d1 ^dyn d2]
                 (+ (match (decode {:a int} d1)
                      (ok r) (host/add10 (:a r))
                      (err _) 0)
                    (helper_pure_dyn d2)))"#,
            |sym| match sym {
                "helper_pure_dyn" => Ok(Some(helper_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare caller_pure_dyn");

        let linked = caller
            .link(|sym| match sym {
                "helper_pure_dyn" => Ok(Some(Arc::clone(&helper))),
                _ => Ok(None),
            })
            .expect("link with rebased host_pure_fns and dyn_schemas");

        let mut m1 = BTreeMap::new();
        m1.insert("a".to_string(), DynVal::Int(5));
        let mut m2 = BTreeMap::new();
        m2.insert("b".to_string(), DynVal::Int(7));
        let limits = Limits::unbounded(DEFAULT_FUEL);
        let out = linked
            .call(
                &[
                    Value::Dyn(Arc::new(DynVal::object(m1))),
                    Value::Dyn(Arc::new(DynVal::object(m2))),
                ],
                &limits,
            )
            .result
            .expect("call linked");
        assert_eq!(out, Value::Int((5 + 10) + (7 * 3)));
    }

    #[test]
    fn given_lazy_helper_and_strict_caller_when_linked_then_may_create_lazy_and_digest_updated() {
        let dialect = Dialect::new();
        let lazy_helper_v1 = Arc::new(
            declare_with(
                &dialect,
                "lazy_h",
                "(fn [^int x] (let [t '(+ x 1)] (+ t 0)))",
            )
            .expect("declare lazy_h v1"),
        );
        let lazy_helper_v2 = Arc::new(
            declare_with(
                &dialect,
                "lazy_h",
                "(fn [^int x] (let [t '(+ x 2)] (+ t 0)))",
            )
            .expect("declare lazy_h v2"),
        );
        assert!(lazy_helper_v1.program.chunks.may_create_lazy());

        let sig = lazy_helper_v1.signature().clone();
        let caller = declare_with_externs(
            &dialect,
            "strict_caller",
            "(fn [^int x] (lazy_h x))",
            |sym| match sym {
                "lazy_h" => Ok(Some(sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare strict_caller");
        assert!(!caller.program.chunks.may_create_lazy());

        let linked_v1 = caller
            .link(|sym| match sym {
                "lazy_h" => Ok(Some(Arc::clone(&lazy_helper_v1))),
                _ => Ok(None),
            })
            .expect("link v1");
        let linked_v2 = caller
            .link(|sym| match sym {
                "lazy_h" => Ok(Some(Arc::clone(&lazy_helper_v2))),
                _ => Ok(None),
            })
            .expect("link v2");

        assert!(linked_v1.program.chunks.may_create_lazy());
        assert_ne!(
            linked_v1.program.chunks_digest(),
            linked_v2.program.chunks_digest(),
            "chunks_digest must reflect linked helper bytecode"
        );

        let limits = Limits::unbounded(DEFAULT_FUEL);
        assert_eq!(
            linked_v1.call(&[Value::Int(10)], &limits).result.unwrap(),
            Value::Int(11)
        );
        assert_eq!(
            linked_v2.call(&[Value::Int(10)], &limits).result.unwrap(),
            Value::Int(12)
        );
    }

    #[test]
    fn given_body_error_in_linked_helper_when_called_then_attributes_source_to_helper() {
        let helper = Arc::new(
            declare("div_helper", "(fn [^int x ^int y] (/ x y))").expect("declare div_helper"),
        );
        let sig = helper.signature().clone();
        let caller = declare_with_externs(
            &Dialect::new(),
            "div_caller",
            "(fn [^int x] (div_helper x 0))",
            |sym| match sym {
                "div_helper" => Ok(Some(sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare div_caller");

        let linked = caller
            .link(|sym| match sym {
                "div_helper" => Ok(Some(Arc::clone(&helper))),
                _ => Ok(None),
            })
            .expect("link div_caller");

        let err = linked
            .call(&[Value::Int(10)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .expect_err("division by zero must error");
        assert!(
            matches!(err, CallError::Body { source: Some(ref src), .. } if src == "div_helper"),
            "expected Body error attributed to div_helper, got {err:?}"
        );
    }

    #[test]
    fn given_link_safety_violations_when_linking_then_returns_structured_link_errors() {
        let dialect = Dialect::new();
        let helper = Arc::new(declare("h", "(fn [^int x] (+ x 1))").expect("declare h"));
        let h_sig = helper.signature().clone();

        let caller = declare_with_externs(&dialect, "c", "(fn [^int x] (h x))", |sym| match sym {
            "h" => Ok(Some(h_sig.clone())),
            _ => Ok(None),
        })
        .expect("declare c");

        let missing = caller
            .link(|_| Ok(None))
            .expect_err("missing extern must fail");
        assert_eq!(
            missing,
            LinkError::MissingExtern {
                caller: "c".to_string(),
                extern_name: "h".to_string(),
            }
        );

        let resolver_err = caller
            .link(|_| Err("db offline".to_string()))
            .expect_err("resolver error must fail");
        assert_eq!(
            resolver_err,
            LinkError::Resolver {
                caller: "c".to_string(),
                extern_name: "h".to_string(),
                message: "db offline".to_string(),
            }
        );

        let wrong_helper =
            Arc::new(declare("h", r#"(fn [^text s] (str s "!"))"#).expect("declare wrong_helper"));
        let sig_mismatch = caller
            .link(|sym| match sym {
                "h" => Ok(Some(Arc::clone(&wrong_helper))),
                _ => Ok(None),
            })
            .expect_err("signature mismatch must fail");
        assert_eq!(
            sig_mismatch,
            LinkError::SignatureMismatch {
                caller: "c".to_string(),
                extern_name: "h".to_string(),
                expected: Box::new(h_sig.clone()),
                found: Box::new(wrong_helper.signature().clone()),
            }
        );

        let cyc_a = Arc::new(
            declare_with_externs(
                &dialect,
                "cyc_a",
                "(fn [^int x] (cyc_b x))",
                |sym| match sym {
                    "cyc_b" => Ok(Some(h_sig.clone())),
                    _ => Ok(None),
                },
            )
            .expect("declare cyc_a"),
        );
        let cyc_b = Arc::new(
            declare_with_externs(
                &dialect,
                "cyc_b",
                "(fn [^int x] (cyc_a x))",
                |sym| match sym {
                    "cyc_a" => Ok(Some(h_sig.clone())),
                    _ => Ok(None),
                },
            )
            .expect("declare cyc_b"),
        );
        let cycle_err = cyc_a
            .link(|sym| match sym {
                "cyc_b" => Ok(Some(Arc::clone(&cyc_b))),
                "cyc_a" => Ok(Some(Arc::clone(&cyc_a))),
                _ => Ok(None),
            })
            .expect_err("cycle must be rejected");
        assert_eq!(
            cycle_err,
            LinkError::Cycle {
                path: vec![
                    "cyc_a".to_string(),
                    "cyc_b".to_string(),
                    "cyc_a".to_string(),
                ],
            }
        );

        let d1 = Dialect::new().pure_fn(
            CommandSig::new(
                "host/f",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ),
            |args: &[Value], _ctx: &mut HostCallContext<'_>| Ok(args[0].clone()),
        );
        let d2 = Dialect::new().pure_fn(
            CommandSig::new(
                "host/f",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Text),
            ),
            |_args: &[Value], _ctx: &mut HostCallContext<'_>| Ok(Value::Text("x".into())),
        );
        let h_conflict =
            Arc::new(declare_with(&d2, "hc", "(fn [^int x] (host/f x))").expect("declare hc"));
        let hc_sig = h_conflict.signature().clone();
        let c_conflict = declare_with_externs(
            &d1,
            "cc",
            "(fn [^int x] (let [_ (host/f x)] (hc x)))",
            |sym| match sym {
                "hc" => Ok(Some(hc_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare cc");
        let conflict_err = c_conflict
            .link(|sym| match sym {
                "hc" => Ok(Some(Arc::clone(&h_conflict))),
                _ => Ok(None),
            })
            .expect_err("conflicting host_pure_fn must fail");
        assert_eq!(
            conflict_err,
            LinkError::CapabilityConflict {
                kind: "host_pure_fn",
                name: "host/f".to_string(),
            }
        );

        let od1 = Dialect::new().opaque_type(OpaqueTypeSpec::new("Tok").with_key(true));
        let od2 = Dialect::new().opaque_type(OpaqueTypeSpec::new("Tok").with_key(false));
        let oh = Arc::new(declare_with(&od2, "oh", "(fn [^int x] (+ x 1))").expect("declare oh"));
        let oh_sig = oh.signature().clone();
        let oc = declare_with_externs(&od1, "oc", "(fn [^int x] (oh x))", |sym| match sym {
            "oh" => Ok(Some(oh_sig.clone())),
            _ => Ok(None),
        })
        .expect("declare oc");
        let opaque_err = oc
            .link(|sym| match sym {
                "oh" => Ok(Some(Arc::clone(&oh))),
                _ => Ok(None),
            })
            .expect_err("conflicting opaque_type must fail");
        assert_eq!(
            opaque_err,
            LinkError::CapabilityConflict {
                kind: "opaque_type",
                name: "Tok".to_string(),
            }
        );

        let cd1 = Dialect::new().command(CommandSig::new(
            "io/cmd",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ));
        let cd2 = Dialect::new().command(CommandSig::new(
            "io/cmd",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Text),
        ));
        let ch =
            Arc::new(declare_with(&cd2, "ch", "(fn [^int x] (io/cmd x))").expect("declare ch"));
        let ch_sig = ch.signature().clone();
        let cc = declare_with_externs(&cd1, "cc_cmd", "(fn [^int x] (ch x))", |sym| match sym {
            "ch" => Ok(Some(ch_sig.clone())),
            _ => Ok(None),
        })
        .expect("declare cc_cmd");
        let cmd_err = cc
            .link(|sym| match sym {
                "ch" => Ok(Some(Arc::clone(&ch))),
                _ => Ok(None),
            })
            .expect_err("conflicting command must fail");
        assert_eq!(
            cmd_err,
            LinkError::CapabilityConflict {
                kind: "command",
                name: "io/cmd".to_string(),
            }
        );
    }

    #[test]
    fn given_v5_artifact_roundtrip_and_recompile_when_linked_then_executes() {
        let dialect = Dialect::new();
        let helper = Arc::new(
            declare_with(&dialect, "triple", "(fn [^int x] (* x 3))").expect("declare triple"),
        );
        let triple_sig = helper.signature().clone();

        let caller = declare_with_externs(
            &dialect,
            "triple_plus_one",
            "(fn [^int x] (+ (triple x) 1))",
            |sym| match sym {
                "triple" => Ok(Some(triple_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare_with_externs");

        let artifact = caller.to_artifact_text();
        let restored = CompiledFn::from_artifact_text_with_dialect(&dialect, &artifact)
            .expect("restore v5 artifact");
        let linked_restored = restored
            .link(|sym| match sym {
                "triple" => Ok(Some(Arc::clone(&helper))),
                _ => Ok(None),
            })
            .expect("link restored");

        let limits = Limits::unbounded(DEFAULT_FUEL);
        assert_eq!(
            linked_restored
                .call(&[Value::Int(10)], &limits)
                .result
                .unwrap(),
            Value::Int(31)
        );

        let future_artifact = artifact.replacen("{:version 7 ", "{:version 999 ", 1);
        let recompiled = recompile_artifact_with(
            &dialect,
            "triple_plus_one",
            &future_artifact,
            SourceLimits::default(),
        )
        .expect("recompile future artifact");
        let linked_recompiled = recompiled
            .link(|sym| match sym {
                "triple" => Ok(Some(Arc::clone(&helper))),
                _ => Ok(None),
            })
            .expect("link recompiled");
        assert_eq!(
            linked_recompiled
                .call(&[Value::Int(10)], &limits)
                .result
                .unwrap(),
            Value::Int(31)
        );
    }

    #[test]
    fn given_linked_caller_with_handler_and_effectful_extern_when_artifact_v6_round_tripped_and_linked_then_intercepts_and_fails_closed(
    ) {
        use crate::{BoundaryType, ChainLimits, CommandSig, CommandType, Journal, StepResult};

        let dialect = Dialect::new().effect("db/read", |e| {
            e.op(CommandSig::new(
                "db/fetch",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ))
            .op(CommandSig::new(
                "db/scan",
                vec![],
                CommandType::Scalar(BoundaryType::Int),
            ))
        });

        let helper = declare_with(&dialect, "helper", "(fn [^int k] (db/fetch k))")
            .expect("declare effectful helper");
        assert!(helper.signature().effects.io);
        assert!(helper.signature().effects.io_caps.contains("db/read"));
        let helper_sig = helper.signature().clone();

        let partial_caller = declare_with_externs(
            &dialect,
            "partial_caller",
            "(fn [^int x] (with [db/fetch (fn [k] (+ k 100))] (helper x)))",
            |sym| match sym {
                "helper" => Ok(Some(helper_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare partial_caller");
        assert!(
            partial_caller
                .signature()
                .effects
                .io_caps
                .contains("db/read"),
            "partial with over opaque extern must fail closed on db/read"
        );

        let full_caller = declare_with_externs(
            &dialect,
            "full_caller",
            "(fn [^int x] (with [db/fetch (fn [k] (+ k 100)) db/scan (fn [] 0)] (helper x)))",
            |sym| match sym {
                "helper" => Ok(Some(helper_sig.clone())),
                _ => Ok(None),
            },
        )
        .expect("declare full_caller");
        assert!(
            full_caller.signature().effects.is_pure(),
            "full with covering all ops of db/read must discharge opaque extern capability"
        );

        let helper_art = helper.try_to_artifact_text().expect("helper artifact");
        let partial_art = partial_caller
            .try_to_artifact_text()
            .expect("partial artifact");
        let full_art = full_caller.try_to_artifact_text().expect("full artifact");
        assert!(helper_art.starts_with("{:version 7 "), "{helper_art}");
        assert!(partial_art.starts_with("{:version 7 "), "{partial_art}");
        assert!(full_art.starts_with("{:version 7 "), "{full_art}");

        let restored_helper = Arc::new(
            CompiledFn::from_artifact_text_with_dialect(&dialect, &helper_art)
                .expect("restore helper v6"),
        );
        let restored_partial = CompiledFn::from_artifact_text_with_dialect(&dialect, &partial_art)
            .expect("restore partial v6");
        let restored_full = CompiledFn::from_artifact_text_with_dialect(&dialect, &full_art)
            .expect("restore full v6");

        let linked_partial = restored_partial
            .link(|sym| match sym {
                "helper" => Ok(Some(Arc::clone(&restored_helper))),
                _ => Ok(None),
            })
            .expect("link partial_caller");
        let step = linked_partial.step(
            &[Value::Int(7)],
            &Journal::new(),
            &ChainLimits::unbounded(DEFAULT_FUEL),
        );
        assert_eq!(step.result, Ok(StepResult::Done(Value::Int(107))));

        let linked_full = restored_full
            .link(|sym| match sym {
                "helper" => Ok(Some(Arc::clone(&restored_helper))),
                _ => Ok(None),
            })
            .expect("link full_caller");
        assert_eq!(
            linked_full
                .call(&[Value::Int(7)], &Limits::unbounded(DEFAULT_FUEL))
                .result,
            Ok(Value::Int(107))
        );
    }
}
