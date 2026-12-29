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
    let v5_text = standalone.to_artifact_text();
    assert!(
        v5_text.starts_with("{:version 5 "),
        "expected v5 artifact, got: {v5_text}"
    );
    let v4_text = v5_text.replacen("{:version 5 ", "{:version 4 ", 1);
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
    assert!(text.starts_with("{:version 5 "), "expected v5: {text}");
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

    let future_text = text.replacen("{:version 5 ", "{:version 999 ", 1);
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
            artifact.starts_with("{:version 5 "),
            "expected v5 artifact, got: {artifact}"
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

        let future = artifact.replacen("{:version 5 ", "{:version 999 ", 1);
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
