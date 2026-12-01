//! ADR-011 T13: planning a pipe that extends the previous one holds O(1)
//! more, so a merge of chained extensions at the operator cap lowers in
//! memory linear in its pipes. The heap peak is read from a counting global
//! allocator, so this binary holds this one test alone.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use klisp::{
    ChainLimits, DEFAULT_FUEL, DEFAULT_MAX_PIPE_OPERATORS, Journal, PipeHead, PipeTerminal,
    PipeVal, StepResult, Value, declare,
};
use klisp_lazyflow::{PipeLimits, PipeRegistry, compile_pipe};

struct PeakCounting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for PeakCounting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: PeakCounting = PeakCounting;

const MAP_SRC: &str = r#"(fn ^(io _) []
  (fold + 0 (! (pipe/collect (pipe/map (pipe/once 1) (fn [x] x))))))"#;

const CHAINED_EXTENSIONS_AT_THE_CAP: usize = 8_191;
const PEAK_BUDGET_BYTES: usize = 16 << 20;

#[test]
fn given_a_merge_of_pipes_each_extending_the_previous_one_at_the_operator_cap_when_lowered_then_its_heap_peak_stays_under_16_mib()
 {
    let compiled = Arc::new(declare("chained", MAP_SRC).expect("valid map source"));
    let step = compiled.step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL));
    let Ok(StepResult::Pipe {
        terminal: PipeTerminal::Collect(template),
        ..
    }) = step.result
    else {
        panic!("expected a pipe/collect terminal");
    };
    let map = template.stages().next().cloned().expect("one map stage");
    let chain = (0..CHAINED_EXTENSIONS_AT_THE_CAP).scan(
        PipeVal::new(PipeHead::Once(Value::Int(1))),
        |pipe, _| {
            *pipe = pipe.append(map.clone());
            Some(Arc::new(pipe.clone()))
        },
    );
    let pipe = PipeVal::new(PipeHead::Merge(chain.collect()));
    assert!(pipe.expanded_operators() <= DEFAULT_MAX_PIPE_OPERATORS);
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let lowered = compile_pipe(
        compiled,
        &pipe,
        Arc::new(PipeRegistry::new()),
        &PipeLimits::default(),
    )
    .expect("pipe lowers");
    let peak = PEAK.load(Ordering::Relaxed) - before;
    drop(lowered);
    println!(
        "lowering {CHAINED_EXTENSIONS_AT_THE_CAP} chained extensions peaked at {peak} heap bytes"
    );
    assert!(
        peak < PEAK_BUDGET_BYTES,
        "lowering {CHAINED_EXTENSIONS_AT_THE_CAP} chained extensions peaked at {peak} heap bytes"
    );
}
