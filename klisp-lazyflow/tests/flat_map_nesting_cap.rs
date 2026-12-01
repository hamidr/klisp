//! ADR-013 G1 and G2: pipes that `pipe/flat_map` compiles while a stream runs
//! are charged the depth already on the stack, so run-time nesting past
//! `MAX_PIPE_DEPTH` ends the stream with an error instead of aborting the host.
//!
//! G1 nests 1,000 levels, each a `map` over a `flat_map`: the `map` below each
//! `flat_map` stays on the stack while the inner pipe is pulled, so 1,000 such
//! levels overflow a 2 MiB debug thread when uncapped. G2 runs the deepest
//! nesting the cap allows on a 512 KiB thread, a quarter of 2 MiB, to hold
//! ADR-013 G3's margin. An overflow aborts the process, so both cases run in a
//! child process: the test re-invokes this binary on an ignored test and reads
//! its exit status. The cap's error is the terminal's error result, recorded
//! in the journal with `push_error`.

use std::process::Command;
use std::sync::Arc;

use klisp::{
    CallError, ChainLimits, CompiledFn, DEFAULT_FUEL, Dialect, Journal, MAX_PIPE_DEPTH, Value,
    declare_module,
};
use klisp_lazyflow::{DriveError, PipeLimits, PipeRegistry, drive_fn};

const STACK_BYTES: usize = 2 * 1024 * 1024;
const MARGIN_STACK_BYTES: usize = STACK_BYTES / 4;
const NESTING_CAP_ERROR: &str = "pipe nesting exceeds MAX_PIPE_DEPTH";

const NESTING_SRC: &str = r#"
(def leaf
  (fn [n] (pipe/map (pipe/once n) (fn [x] x))))

(def nest
  (fn [n]
    (if (= n 0)
      (leaf 0)
      (pipe/map (pipe/flat_map (pipe/once n) (fn [x] (nest (- n 1)))) (fn [x] x)))))

(def takes
  (fn [p n]
    (if (= n 0) p (takes (pipe/take p 1000) (- n 1)))))

(def collect_nested
  (fn ^(io _) [levels]
    (fold + 0 (! (pipe/collect (nest levels))))))

(def collect_merged
  (fn ^(io _) [inner_levels padding]
    (let [nested (pipe/flat_map (pipe/once 0) (fn [x] (nest inner_levels)))
          padded (takes (pipe/once 0) padding)]
      (fold + 0 (! (pipe/collect (pipe/merge (cons nested (cons padded '())))))))))
"#;

const LEAF_DEPTH: usize = 2;
const LEVEL_DEPTH: usize = 3;

fn function(name: &str) -> Arc<CompiledFn> {
    let module = declare_module(&Dialect::new(), "nesting", NESTING_SRC).expect("valid module");
    let mut functions = module.into_functions();
    Arc::new(functions.remove(name).expect("declared function"))
}

fn drive_on_a_2_mib_thread(
    name: &'static str,
    args: Vec<Value>,
) -> (Result<Value, String>, Journal) {
    drive_on_a_thread(STACK_BYTES, name, args)
}

fn drive_on_a_thread(
    stack_bytes: usize,
    name: &'static str,
    args: Vec<Value>,
) -> (Result<Value, String>, Journal) {
    std::thread::Builder::new()
        .stack_size(stack_bytes)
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
        .expect("spawn drive thread")
        .join()
        .expect("drive runs without a panic")
}

fn assert_fails_on_the_nesting_cap(out: Result<Value, String>, journal: &Journal) {
    let msg = out.expect_err("the stream fails past the cap");
    assert!(msg.contains(NESTING_CAP_ERROR), "unexpected error: {msg}");
    let [entry] = journal.entries() else {
        panic!("one terminal recorded, got {:?}", journal.entries());
    };
    assert_eq!(entry.command, "pipe/collect");
    let recorded = entry
        .error
        .as_deref()
        .expect("the terminal recorded an error");
    assert!(
        recorded.contains(NESTING_CAP_ERROR),
        "unexpected recorded error: {recorded}"
    );
}

#[test]
#[ignore = "child process of given_a_closure_that_nests_flat_map_1000_deep_each_level_a_map_over_a_flat_map_when_collected_on_a_2_mib_thread_then_the_terminal_returns_the_nesting_cap_error"]
fn child_collects_a_closure_nesting_flat_map_1000_deep_on_a_2_mib_thread() {
    let (out, journal) = drive_on_a_2_mib_thread("collect_nested", vec![Value::Int(1000)]);
    assert_fails_on_the_nesting_cap(out, &journal);
}

fn assert_child_passes(child_test: &str) {
    let exe = std::env::current_exe().expect("test binary path");
    let output = Command::new(exe)
        .args([child_test, "--exact", "--ignored", "--nocapture"])
        .output()
        .expect("run child test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "child ended with {}:\n{stderr}",
        output.status
    );
}

#[test]
fn given_a_closure_that_nests_flat_map_1000_deep_each_level_a_map_over_a_flat_map_when_collected_on_a_2_mib_thread_then_the_terminal_returns_the_nesting_cap_error()
 {
    assert_child_passes("child_collects_a_closure_nesting_flat_map_1000_deep_on_a_2_mib_thread");
}

#[test]
#[ignore = "child process of given_flat_map_nesting_that_sums_to_the_cap_when_collected_on_a_512_kib_thread_then_it_runs_to_completion"]
fn child_collects_flat_map_nesting_that_sums_to_the_cap_on_a_512_kib_thread() {
    let levels = (MAX_PIPE_DEPTH - LEAF_DEPTH) / LEVEL_DEPTH;
    assert_eq!(levels * LEVEL_DEPTH + LEAF_DEPTH, MAX_PIPE_DEPTH);
    let (out, journal) = drive_on_a_thread(
        MARGIN_STACK_BYTES,
        "collect_nested",
        vec![Value::Int(levels as i64)],
    );
    assert_eq!(out, Ok(Value::Int(0)));
    assert_eq!(journal.entries()[0].error, None);
}

#[test]
fn given_flat_map_nesting_that_sums_to_the_cap_when_collected_on_a_512_kib_thread_then_it_runs_to_completion()
 {
    assert_child_passes("child_collects_flat_map_nesting_that_sums_to_the_cap_on_a_512_kib_thread");
}

#[test]
fn given_flat_map_nesting_that_sums_to_the_cap_and_one_level_more_when_collected_then_the_stream_fails_on_the_nesting_cap()
 {
    let levels = (MAX_PIPE_DEPTH - LEAF_DEPTH) / LEVEL_DEPTH + 1;
    let (out, journal) = drive_on_a_2_mib_thread("collect_nested", vec![Value::Int(levels as i64)]);
    assert_fails_on_the_nesting_cap(out, &journal);
}

fn merged_padding_at_the_cap() -> usize {
    let merge_depth = |padding: usize| 1 + (1 + padding);
    let padding = MAX_PIPE_DEPTH - LEAF_DEPTH - 2;
    assert_eq!(merge_depth(padding) + LEAF_DEPTH, MAX_PIPE_DEPTH);
    padding
}

#[test]
fn given_a_flat_map_in_a_merge_input_whose_inner_pipe_sums_with_the_root_depth_to_the_cap_when_collected_then_it_runs_to_completion()
 {
    let padding = merged_padding_at_the_cap() as i64;
    let (out, _) =
        drive_on_a_2_mib_thread("collect_merged", vec![Value::Int(0), Value::Int(padding)]);
    assert_eq!(out, Ok(Value::Int(0)));
}

#[test]
fn given_a_flat_map_in_a_merge_input_when_the_root_depth_plus_its_inner_pipe_passes_the_cap_then_the_stream_fails_on_the_nesting_cap()
 {
    let padding = merged_padding_at_the_cap() as i64 + 1;
    let (out, journal) =
        drive_on_a_2_mib_thread("collect_merged", vec![Value::Int(0), Value::Int(padding)]);
    assert_fails_on_the_nesting_cap(out, &journal);
}
