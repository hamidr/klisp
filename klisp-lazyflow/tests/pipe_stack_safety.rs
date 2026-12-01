use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use klisp::{
    BoundaryType, ChainLimits, CommandSig, CommandType, CompiledFn, DEFAULT_FUEL, Dialect, IoCache,
    Journal, PipeTerminal, PipeVal, SourceLimits, StepResult, Value, declare_module,
};
use klisp_lazyflow::{DriveError, PipeLimits, PipeRegistry, drive_fn, run_terminal};

const STACK_BYTES: usize = 256 * 1024;
const DEEP_GRAPH_LEVELS: i64 = 1_000;
const DEEP_RUNTIME_LEVELS: i64 = 550;

const GRAPH_SRC: &str = r#"
(def deep_merge
  (fn [n p]
    (if (<= n 0)
      p
      (deep_merge (- n 1) (pipe/merge (cons p (cons (pipe/once n) '())))))))

(def deep_zip
  (fn [n p]
    (if (<= n 0)
      p
      (deep_zip (- n 1) (pipe/map (pipe/zip p (pipe/once n)) (fn [pair] (fst pair)))))))

(def collect_deep_merge
  (fn ^(io _) [^int n]
    (fold + 0 (! (pipe/collect (deep_merge n (pipe/once 0)))))))

(def collect_deep_zip
  (fn ^(io _) [^int n]
    (fold + 0 (! (pipe/collect (deep_zip n (pipe/once 7)))))))
"#;

const RUNTIME_NESTING_SRC: &str = r#"
(def nest_flat
  (fn [n]
    (if (<= n 0)
      (pipe/once 1)
      (pipe/map
        (pipe/flat_map (pipe/once n) (fn [x] (nest_flat (- n 1))))
        (fn [x] (+ x 1))))))

(def run_flat
  (fn ^(io _) [^int n]
    (fold + 0 (! (pipe/collect (nest_flat n))))))

(def nest_eval
  (fn ^(io _) [^int n]
    (if (<= n 0)
      0
      (fold + 0 (! (pipe/collect
        (pipe/eval_map (pipe/once n)
          (fn ^(io _) [x] (+ 1 (! (nest_eval (- n 1))))))))))))

(def nest_for_each
  (fn ^(io _) [^int n]
    (if (<= n 0)
      (! (hit 1))
      (! (pipe/for_each (pipe/once n)
        (fn ^(io _) [x] (! (nest_for_each (- n 1)))))))))

(def inf_flat
  (fn [n]
    (pipe/flat_map (pipe/once n) (fn [x] (inf_flat (+ x 1))))))

(def run_inf_flat
  (fn ^(io _) [^int n]
    (fold + 0 (! (pipe/collect (inf_flat n))))))

(def inf_eval
  (fn ^(io _) [^int n]
    (fold + 0 (! (pipe/collect
      (pipe/eval_map (pipe/once n)
        (fn ^(io _) [x] (! (inf_eval (+ x 1))))))))))

(def inf_for_each
  (fn ^(io _) [^int n]
    (! (pipe/for_each (pipe/once n)
      (fn ^(io _) [x] (! (inf_for_each (+ x 1))))))))

(def dynamic_inner
  (fn ^(io _) [^int n]
    (fold + 0 (! (pipe/collect
      (pipe/flat_map (pipe/once n)
        (fn [x] (pipe/take (pipe/take (pipe/take (pipe/once x) 1) 1) 1))))))))
"#;

fn module_fn(dialect: &Dialect, name: &str, src: &str, fn_name: &str) -> Arc<CompiledFn> {
    let module = declare_module(dialect, name, src).expect("valid module");
    let mut functions = module.into_functions();
    Arc::new(functions.remove(fn_name).expect("declared function"))
}

fn round_trip_pending_collect(
    compiled: &CompiledFn,
    args: &[Value],
) -> (Arc<PipeVal>, Arc<PipeVal>) {
    let journal = Journal::new();
    let mut cache = IoCache::new();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let step = compiled.step_cached(args, &journal, &mut cache, &limits);
    let Ok(StepResult::Pipe {
        terminal: PipeTerminal::Collect(original),
        ..
    }) = step.result
    else {
        panic!("expected pending pipe/collect, got {:?}", step.result);
    };

    let snapshot_text = cache.to_text();
    let source_limits = SourceLimits {
        max_bytes: snapshot_text.len().max(SourceLimits::default().max_bytes),
        ..SourceLimits::default()
    };
    let mut restored_cache =
        IoCache::from_text_with(&snapshot_text, source_limits).expect("snapshot decodes");
    let restored_step = compiled.step_cached(args, &journal, &mut restored_cache, &limits);
    let Ok(StepResult::Pipe {
        terminal: PipeTerminal::Collect(restored),
        ..
    }) = restored_step.result
    else {
        panic!(
            "expected restored pending pipe/collect, got {:?}",
            restored_step.result
        );
    };
    assert_eq!(restored.expanded_operators(), original.expanded_operators());
    drop(cache);
    drop(restored_cache);
    (original, restored)
}

#[test]
fn deep_merge_and_zip_1000_on_256k_stack() {
    let dialect = Dialect::new();
    let merge_fn = module_fn(&dialect, "graph", GRAPH_SRC, "collect_deep_merge");
    let zip_fn = module_fn(&dialect, "graph", GRAPH_SRC, "collect_deep_zip");

    std::thread::Builder::new()
        .name("deep-merge-and-zip-256k".into())
        .stack_size(STACK_BYTES)
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("current-thread runtime");
            let registry = Arc::new(PipeRegistry::new());
            let pipe_limits = PipeLimits::default();

            let (orig_merge, restored_merge) =
                round_trip_pending_collect(&merge_fn, &[Value::Int(DEEP_GRAPH_LEVELS)]);
            let merged_val = rt
                .block_on(run_terminal(
                    Arc::clone(&merge_fn),
                    &PipeTerminal::Collect(Arc::clone(&restored_merge)),
                    Arc::clone(&registry),
                    &pipe_limits,
                ))
                .expect("collect 1000-deep merge");
            let Value::List(items) = merged_val else {
                panic!("expected list from merge collect, got {merged_val:?}");
            };
            let mut sorted: Vec<i64> = items
                .as_slice()
                .iter()
                .map(|v| match v {
                    Value::Int(n) => *n,
                    other => panic!("expected int, got {other:?}"),
                })
                .collect();
            sorted.sort_unstable();
            let expected: Vec<i64> = (0..=DEEP_GRAPH_LEVELS).collect();
            assert_eq!(sorted, expected);
            drop(restored_merge);
            drop(orig_merge);

            let (orig_zip, restored_zip) =
                round_trip_pending_collect(&zip_fn, &[Value::Int(DEEP_GRAPH_LEVELS)]);
            let zipped_val = rt
                .block_on(run_terminal(
                    Arc::clone(&zip_fn),
                    &PipeTerminal::Collect(Arc::clone(&restored_zip)),
                    registry,
                    &pipe_limits,
                ))
                .expect("collect 1000-deep zip");
            assert_eq!(zipped_val, Value::list(vec![Value::Int(7)]));
            drop(restored_zip);
            drop(orig_zip);
        })
        .expect("spawn 256 KiB thread")
        .join()
        .expect("deep merge and zip completed without stack overflow");
}

fn drive_on_runtime(
    rt: &tokio::runtime::Runtime,
    func: Arc<CompiledFn>,
    args: &[Value],
    registry: Arc<PipeRegistry>,
    pipe_limits: &PipeLimits,
) -> Result<Value, DriveError> {
    let mut journal = Journal::new();
    let chain_limits = ChainLimits::unbounded(DEFAULT_FUEL);
    rt.block_on(drive_fn(
        func,
        args,
        &mut journal,
        registry,
        &chain_limits,
        pipe_limits,
    ))
}

#[test]
fn deep_runtime_nesting_on_256k_stack() {
    let dialect = Dialect::new().command(CommandSig::new(
        "hit",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let run_flat = module_fn(&dialect, "nesting", RUNTIME_NESTING_SRC, "run_flat");
    let nest_eval = module_fn(&dialect, "nesting", RUNTIME_NESTING_SRC, "nest_eval");
    let nest_for_each = module_fn(&dialect, "nesting", RUNTIME_NESTING_SRC, "nest_for_each");
    let run_inf_flat = module_fn(&dialect, "nesting", RUNTIME_NESTING_SRC, "run_inf_flat");
    let inf_eval = module_fn(&dialect, "nesting", RUNTIME_NESTING_SRC, "inf_eval");
    let inf_for_each = module_fn(&dialect, "nesting", RUNTIME_NESTING_SRC, "inf_for_each");

    std::thread::Builder::new()
        .name("deep-runtime-nesting-256k".into())
        .stack_size(STACK_BYTES)
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("current-thread runtime");
            let hits = Arc::new(AtomicUsize::new(0));
            let hits_c = Arc::clone(&hits);
            let registry = Arc::new(PipeRegistry::new().with_command("hit", move |args| {
                let hits_c = Arc::clone(&hits_c);
                async move {
                    hits_c.fetch_add(1, Ordering::SeqCst);
                    Ok(args.into_iter().next().unwrap_or(Value::Int(0)))
                }
            }));
            let default_limits = PipeLimits::default();

            let flat_out = drive_on_runtime(
                &rt,
                run_flat,
                &[Value::Int(DEEP_RUNTIME_LEVELS)],
                Arc::clone(&registry),
                &default_limits,
            )
            .expect("550-deep flat_map succeeds");
            assert_eq!(flat_out, Value::Int(DEEP_RUNTIME_LEVELS + 1));

            let eval_out = drive_on_runtime(
                &rt,
                nest_eval,
                &[Value::Int(DEEP_RUNTIME_LEVELS)],
                Arc::clone(&registry),
                &default_limits,
            )
            .expect("550-deep eval_map succeeds");
            assert_eq!(eval_out, Value::Int(DEEP_RUNTIME_LEVELS));

            let for_each_out = drive_on_runtime(
                &rt,
                nest_for_each,
                &[Value::Int(DEEP_RUNTIME_LEVELS)],
                Arc::clone(&registry),
                &default_limits,
            )
            .expect("550-deep for_each succeeds");
            assert_eq!(for_each_out, Value::Int(1));
            assert_eq!(hits.load(Ordering::SeqCst), 1);

            for (label, func) in [
                ("infinite flat_map", run_inf_flat),
                ("infinite eval_map", inf_eval),
                ("infinite for_each", inf_for_each),
            ] {
                let fuel_limits = PipeLimits::default().with_max_total_fuel(10_000);
                let err = drive_on_runtime(
                    &rt,
                    func,
                    &[Value::Int(0)],
                    Arc::clone(&registry),
                    &fuel_limits,
                )
                .expect_err(&format!("{label} must hit max_total_fuel"));
                assert!(
                    err.to_string().contains("max_total_fuel"),
                    "{label} returned unexpected error: {err}"
                );
            }
        })
        .expect("spawn 256 KiB thread")
        .join()
        .expect("deep runtime nesting completed without stack overflow");
}

#[tokio::test]
async fn given_stricter_pipe_limits_max_pipe_operators_when_flat_map_builds_inner_pipe_then_it_is_refused()
 {
    let dialect = Dialect::new().command(CommandSig::new(
        "hit",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let func = module_fn(&dialect, "nesting", RUNTIME_NESTING_SRC, "dynamic_inner");
    let registry = Arc::new(PipeRegistry::new());
    let chain_limits = ChainLimits::unbounded(DEFAULT_FUEL);

    let mut ok_journal = Journal::new();
    let ok = drive_fn(
        Arc::clone(&func),
        &[Value::Int(7)],
        &mut ok_journal,
        Arc::clone(&registry),
        &chain_limits,
        &PipeLimits::default().with_max_pipe_operators(4),
    )
    .await
    .expect("4 operators allowed for dynamic inner pipe");
    assert_eq!(ok, Value::Int(7));

    let mut err_journal = Journal::new();
    let err = drive_fn(
        func,
        &[Value::Int(7)],
        &mut err_journal,
        registry,
        &chain_limits,
        &PipeLimits::default().with_max_pipe_operators(3),
    )
    .await
    .expect_err("3-operator cap refuses 4-operator dynamic inner pipe");
    assert!(
        err.to_string().contains("at most 3 operators"),
        "unexpected error: {err}"
    );
}
