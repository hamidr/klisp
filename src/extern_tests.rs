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
