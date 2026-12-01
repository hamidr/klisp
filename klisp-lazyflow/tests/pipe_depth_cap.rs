//! ADR-011 G3: the operator depth at which lowering plus a run of a pipe
//! overflows a 2 MiB thread, and `MAX_PIPE_DEPTH` held to a quarter of it.
//! ADR-013 G3 holds that margin in the always-run suite: every probe at the
//! deepest depth the cap allows runs on a 512 KiB thread, a quarter of 2 MiB.
//!
//! A stack overflow aborts the process, so both run each probe in a child
//! process: they re-invoke this test binary on the ignored probe test,
//! passing the probe and the stack size in an environment variable, and read
//! the exit status.
//!
//! The 512 KiB margin is calibrated on aarch64-darwin debug builds (rustc
//! 1.100.0, lazyflow 0.14.3). On a new target, run
//! `cargo test --manifest-path klisp-lazyflow/Cargo.toml --test pipe_depth_cap -- --ignored measure`
//! before trusting or changing the cap.

mod common;

use std::sync::Arc;

use klisp::{
    ChainLimits, CompiledFn, DEFAULT_FUEL, Journal, MAX_PIPE_DEPTH, PipeHead, PipeStage,
    PipeTerminal, PipeVal, StepResult, Value, declare,
};
use klisp_lazyflow::{Pipe, PipeError, PipeLimits, PipeRegistry, run_terminal};

use common::{ChildRun, run_ignored_test};

const MEASURE_STACK_BYTES: usize = 2 * 1024 * 1024;
const MARGIN_STACK_BYTES: usize = MEASURE_STACK_BYTES / 4;
const PROBE_ENV: &str = "KLISP_PIPE_DEPTH_PROBE";
const PROBE_TEST: &str = "probe_lowers_and_runs_the_pipe_named_in_the_environment";
const SEARCH_START: usize = 16;
const SEARCH_CEILING: usize = 1 << 16;
const SOURCE_NAME: &str = "ticks";
const FLAT_MAP_INNER_DEPTH: usize = 1;
const NESTING_CAP_ERROR: &str = "pipe nesting exceeds MAX_PIPE_DEPTH";

const FUNC_STAGES_SRC: &str = r#"(fn ^(io _) []
  (let [p (pipe/once 1)
        mapped (pipe/map p (fn [x] x))
        scanned (pipe/scan mapped 0 (fn [acc x] x))
        kept (pipe/take_while scanned (fn [x] true))
        flat (pipe/flat_map kept (fn [x] (pipe/once x)))
        evaled (pipe/eval_map flat (fn ^(io _) [x] (io/done x)))]
    (fold + 0 (! (pipe/collect evaled)))))"#;

const UNFUSED_KINDS: [&str; 13] = [
    "scan",
    "take_while",
    "flat_map",
    "eval_map",
    "take",
    "drop",
    "chunks",
    "enumerate",
    "chunks_timeout",
    "throttle",
    "debounce",
    "timeout",
    "delay_by",
];

const LINEAR_HEADS: [&str; 3] = ["from_list", "once", "source"];

struct Templates {
    compiled: Arc<CompiledFn>,
    map: PipeStage,
    unfused: Vec<(&'static str, PipeStage)>,
}

impl Templates {
    fn new() -> Templates {
        let compiled = Arc::new(declare("depth_cap", FUNC_STAGES_SRC).expect("valid stage source"));
        let step = compiled.step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL));
        let Ok(StepResult::Pipe {
            terminal: PipeTerminal::Collect(pipe),
            ..
        }) = step.result
        else {
            panic!("expected a pipe/collect terminal");
        };
        let [map, scan, take_while, flat_map, eval_map]: [PipeStage; 5] = pipe
            .stages()
            .cloned()
            .collect::<Vec<_>>()
            .try_into()
            .expect("five scripted stages");
        let unfused = vec![
            ("scan", scan),
            ("take_while", take_while),
            ("flat_map", flat_map),
            ("eval_map", eval_map),
            ("take", PipeStage::Take(i64::MAX)),
            ("drop", PipeStage::Drop(0)),
            ("chunks", PipeStage::Chunks(1)),
            ("enumerate", PipeStage::Enumerate),
            (
                "chunks_timeout",
                PipeStage::ChunksTimeout {
                    size: 1,
                    timeout_ms: 60_000,
                },
            ),
            ("throttle", PipeStage::Throttle { ms: 0 }),
            ("debounce", PipeStage::Debounce { ms: 0 }),
            ("timeout", PipeStage::Timeout { ms: 60_000 }),
            ("delay_by", PipeStage::DelayBy { ms: 0 }),
        ];
        Templates {
            compiled,
            map,
            unfused,
        }
    }

    fn unfused(&self, kind: &str) -> PipeStage {
        self.unfused
            .iter()
            .find(|(name, _)| *name == kind)
            .map(|(_, stage)| stage.clone())
            .unwrap_or_else(|| panic!("unknown stage kind {kind}"))
    }

    fn build(&self, probe: &Probe, depth: usize) -> PipeVal {
        let pipe = match probe.kind.as_str() {
            "zip" => nested(depth, |inner| {
                PipeHead::Zip(Arc::new(inner), Arc::new(once_pipe()))
            }),
            "merge" => nested(depth, |inner| {
                PipeHead::Merge(vec![Arc::new(inner), Arc::new(once_pipe())])
            }),
            kind => {
                let cycle = match kind.strip_prefix("map+") {
                    Some(unfused) => vec![self.map.clone(), self.unfused(unfused)],
                    None => vec![self.unfused(kind)],
                };
                let mut pipe = PipeVal::new(head(probe.head));
                for stage in cycle.iter().cycle() {
                    if pipe.depth() >= depth {
                        break;
                    }
                    pipe = pipe.append(stage.clone());
                }
                pipe
            }
        };
        assert_eq!(pipe.depth(), depth, "{probe} builds to the asked depth");
        pipe
    }
}

fn once_pipe() -> PipeVal {
    PipeVal::new(PipeHead::Once(Value::Int(1)))
}

fn nested(depth: usize, wrap: impl Fn(PipeVal) -> PipeHead) -> PipeVal {
    let mut pipe = once_pipe();
    while pipe.depth() < depth {
        pipe = PipeVal::new(wrap(pipe));
    }
    pipe
}

fn head(name: &str) -> PipeHead {
    match name {
        "from_list" => match Value::list(vec![Value::Int(1)]) {
            Value::List(list) => PipeHead::FromList(list),
            other => panic!("Value::list built {other:?}"),
        },
        "once" => PipeHead::Once(Value::Int(1)),
        "source" => PipeHead::Source {
            name: Arc::from(SOURCE_NAME),
            args: Vec::new(),
        },
        other => panic!("unknown head {other}"),
    }
}

fn registry() -> Arc<PipeRegistry> {
    Arc::new(
        PipeRegistry::new().with_source(SOURCE_NAME, |_| Ok(Pipe::from_iter(vec![Value::Int(1)]))),
    )
}

#[derive(Clone, Debug, PartialEq)]
struct Probe {
    kind: String,
    head: &'static str,
}

impl Probe {
    fn flat_maps(&self) -> bool {
        self.kind.ends_with("flat_map")
    }
}

impl std::fmt::Display for Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} over {}", self.kind, self.head)
    }
}

fn every_probe() -> Vec<Probe> {
    let linear_kinds = UNFUSED_KINDS
        .iter()
        .map(|kind| kind.to_string())
        .chain(UNFUSED_KINDS.iter().map(|kind| format!("map+{kind}")));
    let mut probes: Vec<Probe> = linear_kinds
        .flat_map(|kind| {
            LINEAR_HEADS.iter().map(move |head| Probe {
                kind: kind.clone(),
                head,
            })
        })
        .collect();
    probes.extend(["zip", "merge"].map(|kind| Probe {
        kind: kind.to_string(),
        head: "once",
    }));
    probes
}

fn encode(probe: &Probe, depth: usize, stack_bytes: usize) -> String {
    format!("{}|{}|{depth}|{stack_bytes}", probe.kind, probe.head)
}

fn decode(spec: &str) -> (Probe, usize, usize) {
    let [kind, head_name, depth, stack_bytes] = spec.split('|').collect::<Vec<_>>()[..] else {
        panic!("malformed probe spec {spec}");
    };
    let head = LINEAR_HEADS
        .into_iter()
        .find(|name| *name == head_name)
        .unwrap_or_else(|| panic!("unknown head {head_name}"));
    let probe = Probe {
        kind: kind.to_string(),
        head,
    };
    (
        probe,
        depth.parse().expect("probe depth"),
        stack_bytes.parse().expect("probe stack size"),
    )
}

fn collect_on_a_thread(
    probe: &Probe,
    depth: usize,
    stack_bytes: usize,
) -> Result<Value, PipeError> {
    let probe = probe.clone();
    std::thread::Builder::new()
        .stack_size(stack_bytes)
        .spawn(move || {
            let templates = Templates::new();
            let pipe = templates.build(&probe, depth);
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("current-thread runtime");
            runtime.block_on(run_terminal(
                Arc::clone(&templates.compiled),
                &PipeTerminal::Collect(Arc::new(pipe)),
                registry(),
                &PipeLimits::default(),
            ))
        })
        .expect("spawn probe thread")
        .join()
        .expect("probe runs without a panic")
}

fn lower_and_run_on_a_thread(probe: Probe, depth: usize, stack_bytes: usize) {
    match collect_on_a_thread(&probe, depth, stack_bytes) {
        Ok(Value::List(items)) => assert!(!items.is_empty(), "{probe} yields elements"),
        other => panic!("{probe} at depth {depth} collected {other:?}"),
    }
}

#[derive(Clone, Copy)]
enum Stop {
    Overflows,
    Refused,
}

enum Outcome {
    Runs,
    Stops(Stop),
}

enum Search {
    RunsAtTheCeiling,
    StopsAt(usize, Stop),
}

fn probe_in_child(probe: &Probe, depth: usize, stack_bytes: usize) -> Outcome {
    let spec = encode(probe, depth, stack_bytes);
    let run = run_ignored_test(PROBE_TEST, &[(PROBE_ENV, &spec)]);
    outcome(probe, depth, &run)
}

fn outcome(probe: &Probe, depth: usize, run: &ChildRun) -> Outcome {
    if run.status.success() {
        assert!(
            run.passed(),
            "the child for {probe} at depth {depth} exited cleanly but matched no test named {PROBE_TEST}:\n{}",
            run.stdout
        );
        return Outcome::Runs;
    }
    if run.stderr.contains(NESTING_CAP_ERROR) {
        return Outcome::Stops(Stop::Refused);
    }
    assert!(
        run.overflowed_its_stack(),
        "{probe} at depth {depth} failed without a stack overflow or the nesting cap ({}):\n{}",
        run.status,
        run.stderr
    );
    Outcome::Stops(Stop::Overflows)
}

fn smallest_stopping_depth(probe: &Probe) -> Search {
    let mut runs = 1;
    let mut stops = SEARCH_START;
    let mut stop = loop {
        match probe_in_child(probe, stops, MEASURE_STACK_BYTES) {
            Outcome::Stops(stop) => break stop,
            Outcome::Runs if stops >= SEARCH_CEILING => return Search::RunsAtTheCeiling,
            Outcome::Runs => {
                runs = stops;
                stops *= 2;
            }
        }
    };
    while stops - runs > 1 {
        let mid = runs + (stops - runs) / 2;
        match probe_in_child(probe, mid, MEASURE_STACK_BYTES) {
            Outcome::Runs => runs = mid,
            Outcome::Stops(found) => {
                stops = mid;
                stop = found;
            }
        }
    }
    Search::StopsAt(stops, stop)
}

#[test]
#[ignore = "child process of the overflow measurement and the 512 KiB margin test"]
fn probe_lowers_and_runs_the_pipe_named_in_the_environment() {
    let spec = std::env::var(PROBE_ENV).expect("probe spec in the environment");
    let (probe, depth, stack_bytes) = decode(&spec);
    lower_and_run_on_a_thread(probe, depth, stack_bytes);
}

#[test]
#[should_panic(expected = "matched no test")]
fn given_a_probe_child_that_matches_no_test_when_its_run_is_classified_then_it_fails_instead_of_counting_as_running()
 {
    let probe = every_probe().remove(0);
    let run = run_ignored_test("no_probe_test_has_this_name", &[]);
    outcome(&probe, MAX_PIPE_DEPTH, &run);
}

#[test]
#[ignore = "spawns about a thousand child processes; run for ADR-011 G3"]
fn measure_the_operator_depth_that_overflows_a_2_mib_thread() {
    let mut worst: Option<(usize, Probe)> = None;
    let mut refused = Vec::new();
    for probe in every_probe() {
        match smallest_stopping_depth(&probe) {
            Search::StopsAt(depth, Stop::Overflows) => {
                println!("{probe}: overflows at depth {depth}");
                if worst.as_ref().is_none_or(|(least, _)| depth < *least) {
                    worst = Some((depth, probe));
                }
            }
            Search::StopsAt(depth, Stop::Refused) => {
                assert!(
                    probe.flat_maps(),
                    "{probe} was refused by the nesting cap at depth {depth}, but only flat_map probes nest at run time"
                );
                println!("{probe}: refused at depth {depth} by the cap");
                refused.push(format!("{probe} at {depth}"));
            }
            Search::RunsAtTheCeiling => println!("{probe}: runs at depth {SEARCH_CEILING}"),
        }
    }
    let (depth, probe) = worst.expect("some probe overflows");
    println!("overflow at {depth} unfused operators (kind {probe})");
    println!(
        "refused by the cap before overflowing: {}",
        refused.join(", ")
    );
    assert!(
        MAX_PIPE_DEPTH * 4 <= depth,
        "MAX_PIPE_DEPTH {MAX_PIPE_DEPTH} exceeds a quarter of {depth}"
    );
}

#[test]
fn given_every_operator_kind_and_head_when_a_pipe_is_as_deep_as_the_cap_allows_then_it_lowers_and_runs_on_a_512_kib_thread()
 {
    let overflowed: Vec<String> = every_probe()
        .into_iter()
        .filter_map(|probe| {
            let depth = match probe.flat_maps() {
                true => MAX_PIPE_DEPTH - FLAT_MAP_INNER_DEPTH,
                false => MAX_PIPE_DEPTH,
            };
            match probe_in_child(&probe, depth, MARGIN_STACK_BYTES) {
                Outcome::Runs => None,
                Outcome::Stops(Stop::Overflows) => Some(format!("{probe} at depth {depth}")),
                Outcome::Stops(Stop::Refused) => {
                    panic!("{probe} at depth {depth} was refused by the nesting cap")
                }
            }
        })
        .collect();
    assert!(
        overflowed.is_empty(),
        "overflowed a {MARGIN_STACK_BYTES}-byte thread: {}",
        overflowed.join(", ")
    );
}

#[test]
fn given_a_flat_map_pipe_max_pipe_depth_deep_when_its_inner_pipe_is_charged_the_whole_root_depth_then_the_stream_fails_on_the_nesting_cap()
 {
    for probe in every_probe().into_iter().filter(Probe::flat_maps) {
        let err = collect_on_a_thread(&probe, MAX_PIPE_DEPTH, MEASURE_STACK_BYTES)
            .expect_err("the inner pipe passes the cap");
        assert!(
            err.to_string().contains(NESTING_CAP_ERROR),
            "{probe}: unexpected error {err}"
        );
    }
}
