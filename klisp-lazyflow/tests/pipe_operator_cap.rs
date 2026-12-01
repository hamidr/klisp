//! ADR-011 G9: lowering is memoized per distinct input, so its cost follows
//! the distinct stages; run start still costs one unit per expanded operator.

use std::sync::Arc;
use std::time::{Duration, Instant};

use klisp::{
    ChainLimits, CompiledFn, DEFAULT_FUEL, Journal, PipeHead, PipeStage, PipeTerminal, PipeVal,
    StepResult, Value, declare,
};
use klisp_lazyflow::{PipeLimits, PipeRegistry, compile_pipe, run_terminal};

const MAP_SRC: &str = r#"(fn ^(io _) []
  (fold + 0 (! (pipe/collect (pipe/map (pipe/once 1) (fn [x] x))))))"#;

const BUDGET: Duration = Duration::from_millis(100);

fn map_template() -> (Arc<CompiledFn>, PipeStage) {
    let compiled = Arc::new(declare("operator_cap", MAP_SRC).expect("valid map source"));
    let step = compiled.step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL));
    let Ok(StepResult::Pipe {
        terminal: PipeTerminal::Collect(pipe),
        ..
    }) = step.result
    else {
        panic!("expected a pipe/collect terminal");
    };
    let map = pipe.stages().next().cloned().expect("one map stage");
    (compiled, map)
}

fn once_pipe() -> PipeVal {
    PipeVal::new(PipeHead::Once(Value::Int(1)))
}

fn merge_of_uses(uses: usize, input: PipeVal) -> PipeVal {
    let shared = Arc::new(input);
    PipeVal::new(PipeHead::Merge(vec![shared; uses]))
}

fn appended(stage: &PipeStage, count: usize) -> PipeVal {
    (0..count).fold(once_pipe(), |pipe, _| pipe.append(stage.clone()))
}

fn lowering_time(compiled: &Arc<CompiledFn>, pipe: &PipeVal) -> Duration {
    let start = Instant::now();
    let lowered = compile_pipe(
        Arc::clone(compiled),
        pipe,
        Arc::new(PipeRegistry::new()),
        &PipeLimits::default(),
    )
    .expect("pipe lowers");
    let took = start.elapsed();
    drop(lowered);
    took
}

#[test]
fn given_a_merge_and_a_zip_of_one_shared_input_when_collected_then_each_use_runs_independently() {
    let (compiled, map) = map_template();
    let items = match Value::list((1..=3).map(Value::Int).collect()) {
        Value::List(list) => list,
        other => panic!("Value::list built {other:?}"),
    };
    let shared = Arc::new(PipeVal::new(PipeHead::FromList(items)).append(map));
    let merged = PipeVal::new(PipeHead::Merge(vec![
        Arc::clone(&shared),
        Arc::clone(&shared),
    ]));
    let zipped = PipeVal::new(PipeHead::Zip(Arc::clone(&shared), shared));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let collect = |pipe: PipeVal| {
        runtime.block_on(run_terminal(
            Arc::clone(&compiled),
            &PipeTerminal::Collect(Arc::new(pipe)),
            Arc::new(PipeRegistry::new()),
            &PipeLimits::default(),
        ))
    };
    let Ok(Value::List(merged)) = collect(merged) else {
        panic!("the merge collects a list");
    };
    let mut merged: Vec<Value> = merged.as_slice().to_vec();
    merged.sort_by(|a, b| a.compare(b).expect("ints compare"));
    let ints = |items: &[i64]| items.iter().copied().map(Value::Int).collect::<Vec<_>>();
    assert_eq!(merged, ints(&[1, 1, 2, 2, 3, 3]));
    let pairs = (1..=3)
        .map(|n| Value::tuple(vec![Value::Int(n), Value::Int(n)]))
        .collect();
    assert_eq!(collect(zipped).expect("the zip collects"), Value::list(pairs));
}

#[test]
fn given_a_merge_of_1000_uses_of_one_10000_stage_map_pipe_when_lowered_then_it_takes_under_100_ms()
{
    let (compiled, map) = map_template();
    let pipe = merge_of_uses(1_000, appended(&map, 10_000));
    let took = lowering_time(&compiled, &pipe);
    assert!(
        took < BUDGET,
        "lowering 1,000 uses of a 10,000-stage pipe took {took:?}"
    );
}
