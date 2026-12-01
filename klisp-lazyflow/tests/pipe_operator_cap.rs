//! ADR-011 G9: lowering is memoized per distinct input, so its cost follows
//! the distinct stages; run start still costs one unit per expanded operator.

use std::sync::Arc;
use std::time::{Duration, Instant};

use klisp::{
    ChainLimits, CompiledFn, DEFAULT_FUEL, DEFAULT_MAX_PIPE_OPERATORS, Journal, PipeHead,
    PipeStage, PipeTerminal, PipeVal, StepResult, Value, declare,
};
use klisp_lazyflow::{Pipe, PipeLimits, PipeRegistry, PullOperator, compile_pipe, run_terminal};
use lazyflow::pull::ChunkFut;
use std::sync::atomic::{AtomicUsize, Ordering};

struct OneShot(Option<Vec<Value>>);

impl PullOperator<Value> for OneShot {
    fn next_chunk(&mut self) -> ChunkFut<'_, Value> {
        let next = self.0.take();
        Box::pin(async move { Ok(next) })
    }
}

fn single_use_source_registry(calls: &Arc<AtomicUsize>) -> Arc<PipeRegistry> {
    let calls = Arc::clone(calls);
    Arc::new(PipeRegistry::new().with_source("oneshot", move |_| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(Pipe::from_pull_once(OneShot(Some(vec![
            Value::Int(1),
            Value::Int(2),
        ]))))
    }))
}

#[test]
fn given_a_single_use_host_source_shared_by_a_merge_and_a_zip_when_collected_then_each_use_calls_the_factory()
 {
    let (compiled, map) = map_template();
    let shared = Arc::new(source_pipe("oneshot").append(map));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let collect = |head: PipeHead| {
        let calls = Arc::new(AtomicUsize::new(0));
        let out = runtime.block_on(run_terminal(
            Arc::clone(&compiled),
            &PipeTerminal::Collect(Arc::new(PipeVal::new(head))),
            single_use_source_registry(&calls),
            &PipeLimits::default(),
        ));
        (calls.load(Ordering::SeqCst), out)
    };
    let (calls, merged) = collect(PipeHead::Merge(vec![
        Arc::clone(&shared),
        Arc::clone(&shared),
    ]));
    assert_eq!(calls, 2, "the merge calls the factory once per use");
    let Ok(Value::List(merged)) = merged else {
        panic!("the merge collects a list, got {merged:?}");
    };
    let mut merged = merged.as_slice().to_vec();
    merged.sort_by(|a, b| a.compare(b).expect("ints compare"));
    assert_eq!(merged, [1, 1, 2, 2].map(Value::Int));
    let (calls, zipped) = collect(PipeHead::Zip(Arc::clone(&shared), shared));
    assert_eq!(calls, 2, "the zip calls the factory once per use");
    let pairs = [1, 2].map(|n| Value::tuple(vec![Value::Int(n), Value::Int(n)]));
    assert_eq!(
        zipped.expect("the zip collects"),
        Value::list(pairs.to_vec())
    );
}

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

fn source_pipe(name: &str) -> PipeVal {
    PipeVal::new(PipeHead::Source {
        name: Arc::from(name),
        args: Vec::new(),
    })
}

fn merge_of_uses(uses: usize, input: PipeVal) -> PipeVal {
    let shared = Arc::new(input);
    PipeVal::new(PipeHead::Merge(vec![shared; uses]))
}

fn appended(base: PipeVal, stage: &PipeStage, count: usize) -> PipeVal {
    (0..count).fold(base, |pipe, _| pipe.append(stage.clone()))
}

fn lowering_time(
    compiled: &Arc<CompiledFn>,
    pipe: &PipeVal,
    registry: Arc<PipeRegistry>,
) -> Duration {
    let start = Instant::now();
    let lowered = compile_pipe(Arc::clone(compiled), pipe, registry, &PipeLimits::default())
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
    assert_eq!(
        collect(zipped).expect("the zip collects"),
        Value::list(pairs)
    );
}

#[test]
fn given_a_merge_of_1000_uses_of_one_10000_stage_map_pipe_when_lowered_then_it_takes_under_100_ms()
{
    let (compiled, map) = map_template();
    let pipe = merge_of_uses(1_000, appended(once_pipe(), &map, 10_000));
    let took = lowering_time(&compiled, &pipe, Arc::new(PipeRegistry::new()));
    assert!(
        took < BUDGET,
        "lowering 1,000 uses of a 10,000-stage pipe took {took:?}"
    );
}

#[test]
fn given_8191_uses_of_one_source_headed_10000_stage_map_pipe_when_lowered_then_it_takes_under_100_ms()
 {
    let (compiled, map) = map_template();
    let pipe = merge_of_uses(8_191, appended(source_pipe("oneshot"), &map, 10_000));
    assert!(pipe.expanded_operators() <= DEFAULT_MAX_PIPE_OPERATORS);
    let calls = Arc::new(AtomicUsize::new(0));
    let took = lowering_time(&compiled, &pipe, single_use_source_registry(&calls));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        8_191,
        "each use calls the factory"
    );
    assert!(
        took < BUDGET,
        "lowering 8,191 uses of a source-headed 10,000-stage pipe took {took:?}"
    );
}

const EXTENSIONS_AT_THE_CAP: usize = 5_461;

fn merge_of_extensions(
    prefix: &PipeVal,
    stage: impl Fn(i64) -> PipeStage,
    count: usize,
) -> PipeVal {
    PipeVal::new(PipeHead::Merge(
        (0..count as i64)
            .map(|n| Arc::new(prefix.append(stage(n))))
            .collect(),
    ))
}

#[test]
fn given_pipes_that_extend_one_long_prefix_by_one_distinct_take_when_their_merge_is_lowered_then_it_takes_under_100_ms()
 {
    let (compiled, map) = map_template();
    let prefix = appended(once_pipe(), &map, 10_000);
    for extensions in [1_000, EXTENSIONS_AT_THE_CAP] {
        let pipe = merge_of_extensions(&prefix, PipeStage::Take, extensions);
        assert!(pipe.expanded_operators() <= DEFAULT_MAX_PIPE_OPERATORS);
        let took = lowering_time(&compiled, &pipe, Arc::new(PipeRegistry::new()));
        assert!(
            took < BUDGET,
            "lowering {extensions} extensions of a 10,000-stage prefix took {took:?}"
        );
    }
}

#[test]
fn given_source_headed_pipes_that_extend_one_long_prefix_at_the_operator_cap_when_lowered_then_each_use_calls_the_factory_within_100_ms()
 {
    let (compiled, map) = map_template();
    let prefix = appended(source_pipe("oneshot"), &map, 10_000);
    let pipe = merge_of_extensions(&prefix, PipeStage::Take, EXTENSIONS_AT_THE_CAP);
    assert_eq!(pipe.expanded_operators(), DEFAULT_MAX_PIPE_OPERATORS);
    let calls = Arc::new(AtomicUsize::new(0));
    let took = lowering_time(&compiled, &pipe, single_use_source_registry(&calls));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        EXTENSIONS_AT_THE_CAP,
        "each use calls the factory"
    );
    assert!(
        took < BUDGET,
        "lowering {EXTENSIONS_AT_THE_CAP} source-headed extensions took {took:?}"
    );
}

#[test]
fn given_pipes_that_extend_a_fused_prefix_by_one_more_map_when_their_merge_is_lowered_then_it_takes_under_100_ms()
 {
    let (compiled, map) = map_template();
    let prefix = appended(once_pipe(), &map, 10_000);
    let pipe = merge_of_extensions(&prefix, |_| map.clone(), 1_000);
    let took = lowering_time(&compiled, &pipe, Arc::new(PipeRegistry::new()));
    assert!(
        took < BUDGET,
        "lowering 1,000 one-map extensions of a 10,000-map prefix took {took:?}"
    );
}

const CHAINED_EXTENSIONS_AT_THE_CAP: usize = 8_191;

fn merge_of_chained_extensions(base: PipeVal, stage: &PipeStage, count: usize) -> PipeVal {
    let chain = (0..count).scan(base, |pipe, _| {
        *pipe = pipe.append(stage.clone());
        Some(Arc::new(pipe.clone()))
    });
    PipeVal::new(PipeHead::Merge(chain.collect()))
}

#[test]
fn given_a_merge_of_pipes_each_extending_the_previous_one_at_the_operator_cap_when_lowered_then_it_takes_under_100_ms()
 {
    let (compiled, map) = map_template();
    for (head, base, factory_calls) in [
        ("once", once_pipe(), 0),
        (
            "source",
            source_pipe("oneshot"),
            CHAINED_EXTENSIONS_AT_THE_CAP,
        ),
    ] {
        let pipe = merge_of_chained_extensions(base, &map, CHAINED_EXTENSIONS_AT_THE_CAP);
        assert!(pipe.expanded_operators() <= DEFAULT_MAX_PIPE_OPERATORS);
        let calls = Arc::new(AtomicUsize::new(0));
        let took = lowering_time(&compiled, &pipe, single_use_source_registry(&calls));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            factory_calls,
            "each {head}-headed use calls the factory once"
        );
        assert!(
            took < BUDGET,
            "lowering {CHAINED_EXTENSIONS_AT_THE_CAP} {head}-headed chained extensions took {took:?}"
        );
    }
}

#[test]
fn given_two_extensions_of_one_single_use_source_prefix_when_collected_then_each_calls_the_factory_and_yields_its_own_run()
 {
    let (compiled, map) = map_template();
    let prefix = source_pipe("oneshot").append(map);
    let pipe = merge_of_extensions(&prefix, |n| PipeStage::Take(n + 1), 2);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let calls = Arc::new(AtomicUsize::new(0));
    let out = runtime.block_on(run_terminal(
        compiled,
        &PipeTerminal::Collect(Arc::new(pipe)),
        single_use_source_registry(&calls),
        &PipeLimits::default(),
    ));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "each use calls the factory"
    );
    let Ok(Value::List(merged)) = out else {
        panic!("the merge collects a list, got {out:?}");
    };
    let mut merged = merged.as_slice().to_vec();
    merged.sort_by(|a, b| a.compare(b).expect("ints compare"));
    assert_eq!(merged, [1, 1, 2].map(Value::Int));
}

const MEASURED_OPERATORS: usize = 1 << 15;
const REPEATS: usize = 4;

#[derive(Clone, Copy, Debug)]
enum Shape {
    SelfMerge,
    SelfZip,
    SelfMergeOverTimers,
    MergeOfOnce,
    MergeOfTake,
    MergeOfMap,
    MergeOfZips,
    MergeOfThrottle,
    MergeOfTimeout,
    MergeOfDelayBy,
    MergeOfSourceHeadedMap,
    MergeOfChainedMaps,
    MergeOfSourceHeadedChainedMaps,
}

const SHAPES: [Shape; 13] = [
    Shape::SelfMerge,
    Shape::SelfZip,
    Shape::SelfMergeOverTimers,
    Shape::MergeOfOnce,
    Shape::MergeOfTake,
    Shape::MergeOfMap,
    Shape::MergeOfZips,
    Shape::MergeOfThrottle,
    Shape::MergeOfTimeout,
    Shape::MergeOfDelayBy,
    Shape::MergeOfSourceHeadedMap,
    Shape::MergeOfChainedMaps,
    Shape::MergeOfSourceHeadedChainedMaps,
];

fn self_nested(operators: usize, leaf: PipeVal, wrap: fn(Arc<PipeVal>) -> PipeHead) -> PipeVal {
    let mut pipe = leaf;
    loop {
        let next = PipeVal::new(wrap(Arc::new(pipe.clone())));
        if next.expanded_operators() > operators {
            return pipe;
        }
        pipe = next;
    }
}

fn fan_out(operators: usize, input: PipeVal) -> PipeVal {
    let uses = (operators - 1) / input.expanded_operators();
    merge_of_uses(uses, input)
}

fn self_merge(p: Arc<PipeVal>) -> PipeHead {
    PipeHead::Merge(vec![Arc::clone(&p), p])
}

fn once_then(stages: &[PipeStage]) -> PipeVal {
    stages
        .iter()
        .fold(once_pipe(), |pipe, stage| pipe.append(stage.clone()))
}

const THROTTLE: PipeStage = PipeStage::Throttle { ms: 0 };
const TIMEOUT: PipeStage = PipeStage::Timeout { ms: 60_000 };
const DELAY_BY: PipeStage = PipeStage::DelayBy { ms: 0 };

impl Shape {
    fn build(self, operators: usize, map: &PipeStage) -> PipeVal {
        match self {
            Shape::SelfMerge => self_nested(operators, once_pipe(), self_merge),
            Shape::SelfZip => {
                self_nested(operators, once_pipe(), |p| PipeHead::Zip(Arc::clone(&p), p))
            }
            Shape::SelfMergeOverTimers => self_nested(
                operators,
                once_then(&[THROTTLE, TIMEOUT, DELAY_BY]),
                self_merge,
            ),
            Shape::MergeOfOnce => fan_out(operators, once_pipe()),
            Shape::MergeOfTake => fan_out(operators, once_then(&[PipeStage::Take(9)])),
            Shape::MergeOfMap => fan_out(operators, once_then(std::slice::from_ref(map))),
            Shape::MergeOfZips => fan_out(
                operators,
                PipeVal::new(PipeHead::Zip(Arc::new(once_pipe()), Arc::new(once_pipe()))),
            ),
            Shape::MergeOfThrottle => fan_out(operators, once_then(&[THROTTLE])),
            Shape::MergeOfTimeout => fan_out(operators, once_then(&[TIMEOUT])),
            Shape::MergeOfDelayBy => fan_out(operators, once_then(&[DELAY_BY])),
            Shape::MergeOfSourceHeadedMap => {
                fan_out(operators, appended(source_pipe("ends"), map, 10_000))
            }
            Shape::MergeOfChainedMaps => {
                merge_of_chained_extensions(once_pipe(), map, (operators - 1) / 2)
            }
            Shape::MergeOfSourceHeadedChainedMaps => {
                merge_of_chained_extensions(source_pipe("ends"), map, (operators - 1) / 2)
            }
        }
    }
}

/// One reused current-thread runtime, as a host runs pipes. Its clock is
/// paused, so a timer stage's wait advances the clock instead of the wall
/// time, and a start measures CPU spent lowering and reaching the first
/// element, not timer waits. Its `ends` source yields nothing, so a pipe over
/// it runs to its end without evaluating a closure, which fuel meters.
struct Host {
    runtime: tokio::runtime::Runtime,
    compiled: Arc<CompiledFn>,
    registry: Arc<PipeRegistry>,
}

struct Start {
    first: Duration,
    teardown: Duration,
}

impl Host {
    fn new(compiled: Arc<CompiledFn>) -> Host {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .expect("current-thread runtime");
        let registry = Arc::new(
            PipeRegistry::new().with_source("ends", |_| Ok(Pipe::from_pull_once(OneShot(None)))),
        );
        Host {
            runtime,
            compiled,
            registry,
        }
    }

    fn first_element(&self, pipe: PipeVal) -> Duration {
        let terminal = PipeTerminal::First(Arc::new(pipe));
        let start = Instant::now();
        let first = self.runtime.block_on(run_terminal(
            Arc::clone(&self.compiled),
            &terminal,
            Arc::clone(&self.registry),
            &PipeLimits::default(),
        ));
        let took = start.elapsed();
        first.expect("the pipe runs to its first element or its end");
        took
    }

    fn drain(&self) -> Duration {
        let start = Instant::now();
        while self.runtime.metrics().num_alive_tasks() > 0 {
            self.runtime.block_on(tokio::task::yield_now());
        }
        start.elapsed()
    }

    fn start(&self, pipe: PipeVal) -> Start {
        let first = self.first_element(pipe);
        Start {
            first,
            teardown: self.drain(),
        }
    }
}

#[test]
#[ignore = "timing measurement for ADR-011 G9"]
fn measure_run_start_time_per_expanded_operator() {
    let (compiled, map) = map_template();
    let fan_out = merge_of_uses(1_000, appended(once_pipe(), &map, 10_000));
    println!(
        "1,000 uses of a 10,000-stage map pipe lower in {:?}",
        lowering_time(&compiled, &fan_out, Arc::new(PipeRegistry::new()))
    );
    let source_fan_out = merge_of_uses(8_191, appended(source_pipe("oneshot"), &map, 10_000));
    println!(
        "8,191 uses of a source-headed 10,000-stage map pipe lower in {:?}",
        lowering_time(
            &compiled,
            &source_fan_out,
            single_use_source_registry(&Arc::new(AtomicUsize::new(0)))
        )
    );
    for (head, prefix) in [
        ("once", appended(once_pipe(), &map, 10_000)),
        ("source", appended(source_pipe("oneshot"), &map, 10_000)),
    ] {
        for extensions in [1_000, EXTENSIONS_AT_THE_CAP] {
            let pipe = merge_of_extensions(&prefix, PipeStage::Take, extensions);
            let registry = single_use_source_registry(&Arc::new(AtomicUsize::new(0)));
            println!(
                "{extensions} one-take extensions of a {head}-headed 10,000-stage map prefix lower in {:?}",
                lowering_time(&compiled, &pipe, registry)
            );
        }
    }
    for (head, base) in [("once", once_pipe()), ("source", source_pipe("oneshot"))] {
        let pipe = merge_of_chained_extensions(base, &map, CHAINED_EXTENSIONS_AT_THE_CAP);
        let registry = single_use_source_registry(&Arc::new(AtomicUsize::new(0)));
        println!(
            "{CHAINED_EXTENSIONS_AT_THE_CAP} {head}-headed pipes, each one map past the previous, lower in {:?}",
            lowering_time(&compiled, &pipe, registry)
        );
    }
    let host = Host::new(compiled);
    let mut worst = Duration::ZERO;
    for shape in SHAPES {
        let pipe = shape.build(MEASURED_OPERATORS, &map);
        let operators = pipe.expanded_operators() as u32;
        let start = host.start(pipe);
        let per_operator = start.first / operators;
        println!(
            "{shape:?}: {operators} operators, {per_operator:?} per operator to start, {:?} per operator to tear down",
            start.teardown / operators
        );
        worst = worst.max(per_operator);
    }
    println!(
        "worst {worst:?} per operator: {} operators start in {BUDGET:?}",
        BUDGET.as_nanos() / worst.as_nanos()
    );
    let undrained: Vec<Duration> = (0..REPEATS)
        .map(|_| host.first_element(Shape::SelfMerge.build(DEFAULT_MAX_PIPE_OPERATORS, &map)))
        .collect();
    println!(
        "SelfMerge at the cap, {REPEATS} starts without draining aborted tasks: {undrained:?}, then {:?} to drain",
        host.drain()
    );
    for shape in SHAPES {
        let starts: Vec<Start> = (0..REPEATS)
            .map(|_| host.start(shape.build(DEFAULT_MAX_PIPE_OPERATORS, &map)))
            .collect();
        let slowest = starts.iter().map(|s| s.first).max().expect("repeats");
        let teardown = starts.iter().map(|s| s.teardown).max().expect("repeats");
        println!(
            "{shape:?} at the cap: slowest of {REPEATS} starts {slowest:?}, slowest teardown {teardown:?}"
        );
        assert!(
            slowest < BUDGET,
            "{shape:?} at the cap starts in {slowest:?}"
        );
    }
}
