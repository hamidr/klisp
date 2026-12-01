//! ADR-013 G5: a pipe terminal that an `eval_map` closure or a `for_each`
//! action runs is compiled with the base of the stage that called the closure,
//! so io closures that nest pipe terminals past `MAX_PIPE_DEPTH` end the stream
//! with an error instead of aborting the host.
//!
//! Each level of `eval_map_levels` runs `pipe/collect` over a `pipe/once` and
//! an `eval_map` (depth 2) whose closure runs the next level; each level of
//! `for_each_levels` runs `pipe/for_each` over a `pipe/once` (depth 1) whose
//! action runs the next level. Uncapped, 1,000 such levels overflow a 2 MiB
//! debug thread, which aborts the process, so those cases run in a child
//! process: the test re-invokes this binary on an ignored test and reads its
//! exit status. The cases at the cap, and `for_each_levels` one level past it
//! (refused only at its deepest level, so it needs the same stack), run in a
//! child too: their margin on a 2 MiB debug thread is thin (about 3 KiB for
//! `for_each_levels`, measured on aarch64-darwin debug with rustc 1.100.0 and
//! lazyflow 0.14.3), and an overflow there must fail that test, not abort the
//! whole binary.

mod common;

use std::sync::Arc;

use klisp::{
    CallError, ChainLimits, CompiledFn, DEFAULT_FUEL, Dialect, Journal, MAX_PIPE_DEPTH, Value,
    declare_module,
};
use klisp_lazyflow::{DriveError, PipeLimits, PipeRegistry, drive_fn};

use common::assert_child_passes;

const STACK_BYTES: usize = 2 * 1024 * 1024;
const NESTING_CAP_ERROR: &str = "pipe nesting exceeds MAX_PIPE_DEPTH";
const DEEP_LEVELS: i64 = 1000;

const NESTING_SRC: &str = r#"
(def eval_map_levels
  (fn ^(io _) [n]
    (if (= n 0)
      0
      (fold + 0 (! (pipe/collect
        (pipe/eval_map (pipe/once n) (fn ^(io _) [x] (! (eval_map_levels (- n 1)))))))))))

(def for_each_levels
  (fn ^(io _) [n]
    (if (= n 0)
      0
      (! (pipe/for_each (pipe/once n) (fn ^(io _) [x] (! (for_each_levels (- n 1)))))))))

(def leaf
  (fn [n] (pipe/map (pipe/once n) (fn [x] x))))

(def nest
  (fn [n]
    (if (= n 0)
      (leaf 0)
      (pipe/map (pipe/flat_map (pipe/once n) (fn [x] (nest (- n 1)))) (fn [x] x)))))

(def flat_map_under_eval_map_levels
  (fn ^(io _) [n flat_levels]
    (if (= n 0)
      (fold + 0 (! (pipe/collect (nest flat_levels))))
      (fold + 0 (! (pipe/collect
        (pipe/eval_map (pipe/once n)
          (fn ^(io _) [x] (! (flat_map_under_eval_map_levels (- n 1) flat_levels))))))))))
"#;

const EVAL_MAP_LEVEL_DEPTH: usize = 2;
const FOR_EACH_LEVEL_DEPTH: usize = 1;
const FLAT_LEAF_DEPTH: usize = 2;
const FLAT_LEVEL_DEPTH: usize = 3;

fn function(name: &str) -> Arc<CompiledFn> {
    let module = declare_module(&Dialect::new(), "io_nesting", NESTING_SRC).expect("valid module");
    let mut functions = module.into_functions();
    Arc::new(functions.remove(name).expect("declared function"))
}

fn drive_on_a_2_mib_thread(
    name: &'static str,
    args: Vec<Value>,
) -> (Result<Value, String>, Journal) {
    std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("current-thread runtime");
            let mut journal = Journal::new();
            let out = runtime.block_on(drive_fn(
                function(name),
                &args,
                &mut journal,
                Arc::new(PipeRegistry::new()),
                &ChainLimits::unbounded(DEFAULT_FUEL),
                &PipeLimits::default(),
            ));
            let out = out.map_err(|err| match err {
                DriveError::Call(CallError::IoError(msg)) => msg,
                other => panic!("expected the terminal's error result, got {other}"),
            });
            (out, journal)
        })
        .expect("spawn 2 MiB thread")
        .join()
        .expect("drive runs without a panic")
}

fn assert_fails_on_the_nesting_cap(out: Result<Value, String>, journal: &Journal, terminal: &str) {
    let msg = out.expect_err("the stream fails past the cap");
    assert!(msg.contains(NESTING_CAP_ERROR), "unexpected error: {msg}");
    let [entry] = journal.entries() else {
        panic!("one terminal recorded, got {:?}", journal.entries());
    };
    assert_eq!(entry.command, terminal);
    let recorded = entry
        .error
        .as_deref()
        .expect("the terminal recorded an error");
    assert!(
        recorded.contains(NESTING_CAP_ERROR),
        "unexpected recorded error: {recorded}"
    );
}

fn levels_at_the_cap(level_depth: usize) -> i64 {
    let levels = MAX_PIPE_DEPTH / level_depth;
    assert_eq!(levels * level_depth, MAX_PIPE_DEPTH);
    levels as i64
}

#[test]
#[ignore = "child process of given_io_closures_that_nest_pipe_terminals_1000_deep_when_an_eval_map_closure_runs_them_on_a_2_mib_thread_then_the_terminal_returns_the_nesting_cap_error"]
fn child_runs_eval_map_closures_nesting_pipe_terminals_1000_deep_on_a_2_mib_thread() {
    let (out, journal) = drive_on_a_2_mib_thread("eval_map_levels", vec![Value::Int(DEEP_LEVELS)]);
    assert_fails_on_the_nesting_cap(out, &journal, "pipe/collect");
}

#[test]
fn given_io_closures_that_nest_pipe_terminals_1000_deep_when_an_eval_map_closure_runs_them_on_a_2_mib_thread_then_the_terminal_returns_the_nesting_cap_error()
 {
    assert_child_passes(
        "child_runs_eval_map_closures_nesting_pipe_terminals_1000_deep_on_a_2_mib_thread",
    );
}

#[test]
#[ignore = "child process of given_io_closures_that_nest_pipe_terminals_1000_deep_when_a_for_each_action_runs_them_on_a_2_mib_thread_then_the_terminal_returns_the_nesting_cap_error"]
fn child_runs_for_each_actions_nesting_pipe_terminals_1000_deep_on_a_2_mib_thread() {
    let (out, journal) = drive_on_a_2_mib_thread("for_each_levels", vec![Value::Int(DEEP_LEVELS)]);
    assert_fails_on_the_nesting_cap(out, &journal, "pipe/for_each");
}

#[test]
fn given_io_closures_that_nest_pipe_terminals_1000_deep_when_a_for_each_action_runs_them_on_a_2_mib_thread_then_the_terminal_returns_the_nesting_cap_error()
 {
    assert_child_passes(
        "child_runs_for_each_actions_nesting_pipe_terminals_1000_deep_on_a_2_mib_thread",
    );
}

#[test]
#[ignore = "child process of given_eval_map_closures_nesting_pipe_terminals_that_sum_to_the_cap_when_run_on_a_2_mib_thread_then_they_run_to_completion"]
fn child_runs_eval_map_closures_nesting_pipe_terminals_to_the_cap_on_a_2_mib_thread() {
    let levels = levels_at_the_cap(EVAL_MAP_LEVEL_DEPTH);
    let (out, journal) = drive_on_a_2_mib_thread("eval_map_levels", vec![Value::Int(levels)]);
    assert_eq!(out, Ok(Value::Int(0)));
    assert_eq!(journal.entries()[0].error, None);
}

#[test]
fn given_eval_map_closures_nesting_pipe_terminals_that_sum_to_the_cap_when_run_on_a_2_mib_thread_then_they_run_to_completion()
 {
    assert_child_passes(
        "child_runs_eval_map_closures_nesting_pipe_terminals_to_the_cap_on_a_2_mib_thread",
    );
}

#[test]
fn given_eval_map_closures_nesting_pipe_terminals_one_level_past_the_cap_when_run_then_the_terminal_returns_the_nesting_cap_error()
 {
    let levels = levels_at_the_cap(EVAL_MAP_LEVEL_DEPTH) + 1;
    let (out, journal) = drive_on_a_2_mib_thread("eval_map_levels", vec![Value::Int(levels)]);
    assert_fails_on_the_nesting_cap(out, &journal, "pipe/collect");
}

#[test]
#[ignore = "child process of given_for_each_actions_nesting_pipe_terminals_that_sum_to_the_cap_when_run_on_a_2_mib_thread_then_they_run_to_completion"]
fn child_runs_for_each_actions_nesting_pipe_terminals_to_the_cap_on_a_2_mib_thread() {
    let levels = levels_at_the_cap(FOR_EACH_LEVEL_DEPTH);
    let (out, journal) = drive_on_a_2_mib_thread("for_each_levels", vec![Value::Int(levels)]);
    assert_eq!(out, Ok(Value::Int(1)));
    assert_eq!(journal.entries()[0].error, None);
}

#[test]
fn given_for_each_actions_nesting_pipe_terminals_that_sum_to_the_cap_when_run_on_a_2_mib_thread_then_they_run_to_completion()
 {
    assert_child_passes(
        "child_runs_for_each_actions_nesting_pipe_terminals_to_the_cap_on_a_2_mib_thread",
    );
}

#[test]
#[ignore = "child process of given_for_each_actions_nesting_pipe_terminals_one_level_past_the_cap_when_run_then_the_terminal_returns_the_nesting_cap_error"]
fn child_runs_for_each_actions_nesting_pipe_terminals_one_level_past_the_cap_on_a_2_mib_thread() {
    let levels = levels_at_the_cap(FOR_EACH_LEVEL_DEPTH) + 1;
    let (out, journal) = drive_on_a_2_mib_thread("for_each_levels", vec![Value::Int(levels)]);
    assert_fails_on_the_nesting_cap(out, &journal, "pipe/for_each");
}

#[test]
fn given_for_each_actions_nesting_pipe_terminals_one_level_past_the_cap_when_run_then_the_terminal_returns_the_nesting_cap_error()
 {
    assert_child_passes(
        "child_runs_for_each_actions_nesting_pipe_terminals_one_level_past_the_cap_on_a_2_mib_thread",
    );
}

fn flat_levels_under(eval_map_levels: usize) -> usize {
    let flat_budget = MAX_PIPE_DEPTH - eval_map_levels * EVAL_MAP_LEVEL_DEPTH;
    (flat_budget - FLAT_LEAF_DEPTH) / FLAT_LEVEL_DEPTH
}

#[test]
fn given_a_flat_map_inside_an_eval_map_closure_terminal_that_sums_with_the_enclosing_base_to_the_cap_when_run_then_it_runs_to_completion()
 {
    let eval_map_levels = 9;
    let flat_levels = flat_levels_under(eval_map_levels);
    assert_eq!(
        eval_map_levels * EVAL_MAP_LEVEL_DEPTH + flat_levels * FLAT_LEVEL_DEPTH + FLAT_LEAF_DEPTH,
        MAX_PIPE_DEPTH
    );
    let (out, _) = drive_on_a_2_mib_thread(
        "flat_map_under_eval_map_levels",
        vec![
            Value::Int(eval_map_levels as i64),
            Value::Int(flat_levels as i64),
        ],
    );
    assert_eq!(out, Ok(Value::Int(0)));
}

#[test]
fn given_a_flat_map_inside_an_eval_map_closure_terminal_when_it_passes_the_cap_only_with_the_enclosing_base_then_the_stream_fails_on_the_nesting_cap()
 {
    let eval_map_levels = 9;
    let flat_levels = flat_levels_under(eval_map_levels) + 1;
    assert!(flat_levels * FLAT_LEVEL_DEPTH + FLAT_LEAF_DEPTH <= MAX_PIPE_DEPTH);
    let (out, journal) = drive_on_a_2_mib_thread(
        "flat_map_under_eval_map_levels",
        vec![
            Value::Int(eval_map_levels as i64),
            Value::Int(flat_levels as i64),
        ],
    );
    assert_fails_on_the_nesting_cap(out, &journal, "pipe/collect");
}
