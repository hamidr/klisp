use klisp::{declare, Limits, Value};

const HOST_THREAD_STACK: usize = 2 * 1024 * 1024;

fn on_host_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(HOST_THREAD_STACK)
        .spawn(f)
        .expect("spawns")
        .join()
        .expect("no stack overflow on a host thread")
}

#[test]
fn given_a_closure_chain_built_in_a_loop_when_called_and_dropped_on_a_host_thread_then_it_answers()
{
    let out = on_host_thread(|| {
        let f = declare(
            "chain",
            "(fn [s] (let [h (fold (fn [c acc] (fn [y] (acc y))) (fn [y] (+ y 0)) (chars s))] 1))",
        )
        .expect("declares");
        let text = "a".repeat(100_000);
        f.call(&[Value::text(&text)], &Limits::unbounded(10_000_000))
            .result
            .expect("calls")
    });
    assert_eq!(out, Value::Int(1));
}

#[cfg(feature = "pipe")]
fn pipe_chain(grow: &'static str, rounds: usize) -> Result<klisp::PipeVal, klisp::CallError> {
    on_host_thread(move || {
        let src = format!(
            "(fn ^(io _) [s] (let [p (fold (fn [c p] {grow}) (pipe/from_list '(0)) (chars s))] (! (pipe/count p))))"
        );
        let f = declare("stages", &src).expect("declares");
        let text = "a".repeat(rounds);
        let step = f.step(
            &[Value::text(&text)],
            &klisp::Journal::new(),
            &klisp::ChainLimits::unbounded(10_000_000),
        );
        match step.result? {
            klisp::StepResult::Pipe {
                terminal: klisp::PipeTerminal::Count(pipe),
                ..
            } => Ok(klisp::PipeVal::clone(&pipe)),
            other => panic!("expected a pipe/count terminal, got {other:?}"),
        }
    })
}

#[cfg(feature = "pipe")]
const MAP_STAGE: &str = "(pipe/map p (fn [x] (+ x 1)))";

#[cfg(feature = "pipe")]
const TAKE_STAGE: &str = "(pipe/take p 1000)";

#[cfg(feature = "pipe")]
fn assert_stage_cap(err: klisp::CallError) {
    assert!(
        format!("{err:?}").contains(&format!("at most {} stages", klisp::MAX_PIPE_DEPTH)),
        "expected the stage cap, got {err:?}"
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_10000_map_stages_built_in_script_when_stepped_on_a_host_thread_then_the_fused_run_counts_as_one(
) {
    let pipe = pipe_chain(MAP_STAGE, 10_000).expect("a fused map run is accepted");
    assert_eq!(pipe.stage_count(), 10_000);
    assert_eq!(pipe.depth(), 2);
}

#[cfg(feature = "pipe")]
#[test]
fn given_300_alternating_map_and_take_stages_when_stepped_then_the_unfused_chain_is_a_body_error() {
    let err =
        pipe_chain("(pipe/take (pipe/map p (fn [x] (+ x 1))) 1000)", 150).expect_err("refused");
    assert_stage_cap(err);
}

#[cfg(feature = "pipe")]
#[test]
fn given_take_stages_chained_past_the_cap_when_stepped_on_a_host_thread_then_it_is_a_body_error() {
    assert_stage_cap(pipe_chain(TAKE_STAGE, 10_000).expect_err("refused"));
}

#[cfg(feature = "pipe")]
#[test]
fn given_take_stages_exactly_at_the_cap_when_stepped_on_a_host_thread_then_they_are_accepted() {
    let pipe = pipe_chain(TAKE_STAGE, klisp::MAX_PIPE_DEPTH - 1).expect("at the cap");
    assert_eq!(pipe.depth(), klisp::MAX_PIPE_DEPTH);
}

#[cfg(feature = "pipe")]
#[test]
fn given_take_stages_one_past_the_cap_when_stepped_on_a_host_thread_then_it_is_a_body_error() {
    assert_stage_cap(pipe_chain(TAKE_STAGE, klisp::MAX_PIPE_DEPTH).expect_err("refused"));
}

#[cfg(feature = "pipe")]
fn script_stage(grow: &'static str) -> klisp::PipeStage {
    pipe_chain(grow, 1)
        .expect("one stage")
        .stages()
        .next()
        .cloned()
        .expect("a stage")
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_map_run_split_by_a_take_when_counted_then_it_is_two_runs_plus_the_take() {
    let map = script_stage(MAP_STAGE);
    let pipe = from_list_pipe()
        .append(map.clone())
        .append(map.clone())
        .append(klisp::PipeStage::Take(1))
        .append(map.clone())
        .append(map);
    assert_eq!(pipe.stage_count(), 5);
    assert_eq!(pipe.depth(), 1 + 1 + 1 + 1);
}

#[cfg(feature = "pipe")]
#[test]
fn given_filter_and_filter_map_beside_map_when_counted_then_they_join_one_fused_run() {
    let pipe = from_list_pipe()
        .append(script_stage("(pipe/filter p (fn [x] (> x 0)))"))
        .append(script_stage(MAP_STAGE))
        .append(script_stage("(pipe/filter_map p (fn [x] (some x)))"))
        .append(klisp::PipeStage::Enumerate);
    assert_eq!(pipe.depth(), 1 + 1 + 1);
}

#[cfg(feature = "pipe")]
fn expected_to_fuse(stage: &klisp::PipeStage) -> bool {
    use klisp::PipeStage;
    match stage {
        PipeStage::Map(_) | PipeStage::Filter(_) | PipeStage::FilterMap(_) => true,
        PipeStage::FlatMap(_)
        | PipeStage::Scan { .. }
        | PipeStage::Take(_)
        | PipeStage::Drop(_)
        | PipeStage::TakeWhile(_)
        | PipeStage::Chunks(_)
        | PipeStage::Enumerate
        | PipeStage::EvalMap(_)
        | PipeStage::ChunksTimeout { .. }
        | PipeStage::Throttle { .. }
        | PipeStage::Debounce { .. }
        | PipeStage::Timeout { .. }
        | PipeStage::DelayBy { .. } => false,
    }
}

#[cfg(feature = "pipe")]
fn one_stage_of_every_kind() -> Vec<klisp::PipeStage> {
    use klisp::PipeStage;
    let scripted = [
        MAP_STAGE,
        "(pipe/filter p (fn [x] (> x 0)))",
        "(pipe/filter_map p (fn [x] (some x)))",
        "(pipe/flat_map p (fn [x] (pipe/once x)))",
        "(pipe/scan p 0 (fn [acc x] (+ acc x)))",
        "(pipe/take_while p (fn [x] (> x 0)))",
        "(pipe/eval_map p (fn ^(io _) [x] (io/done x)))",
    ];
    let mut stages: Vec<PipeStage> = scripted.into_iter().map(script_stage).collect();
    stages.extend([
        PipeStage::Take(1),
        PipeStage::Drop(1),
        PipeStage::Chunks(2),
        PipeStage::Enumerate,
        PipeStage::ChunksTimeout {
            size: 2,
            timeout_ms: 1,
        },
        PipeStage::Throttle { ms: 1 },
        PipeStage::Debounce { ms: 1 },
        PipeStage::Timeout { ms: 1 },
        PipeStage::DelayBy { ms: 1 },
    ]);
    stages
}

#[cfg(feature = "pipe")]
#[test]
fn given_each_stage_kind_when_asked_if_fusable_then_only_map_filter_and_filter_map_are() {
    use klisp::{FusableStage, PipeStage};
    let stages = one_stage_of_every_kind();
    let kinds: std::collections::HashSet<_> = stages.iter().map(std::mem::discriminant).collect();
    assert_eq!(kinds.len(), 16, "one stage of each of the 16 kinds");
    for stage in &stages {
        let fuses = expected_to_fuse(stage);
        assert_eq!(stage.is_fusable(), fuses, "{stage:?} is_fusable");
        let same_func = match (stage, stage.fusable()) {
            (PipeStage::Map(f), Some(FusableStage::Map(g)))
            | (PipeStage::Filter(f), Some(FusableStage::Filter(g)))
            | (PipeStage::FilterMap(f), Some(FusableStage::FilterMap(g))) => std::ptr::eq(f, g),
            (_, None) => !fuses,
            (_, Some(_)) => false,
        };
        assert!(same_func, "{stage:?} fusable() names its own kind and func");
    }
}

#[cfg(feature = "pipe")]
#[test]
fn given_merge_and_zip_over_fused_runs_when_counted_then_each_combinator_adds_one_over_its_deepest_input(
) {
    use klisp::{PipeHead, PipeStage, PipeVal};
    use std::sync::Arc;
    let map = script_stage(MAP_STAGE);
    let mapped = (0..1_000).fold(from_list_pipe(), |p, _| p.append(map.clone()));
    let taken = from_list_pipe()
        .append(PipeStage::Take(1))
        .append(PipeStage::Take(2));
    assert_eq!(mapped.depth(), 2);
    assert_eq!(taken.depth(), 3);
    let merged = PipeVal::new(PipeHead::Merge(vec![
        Arc::new(mapped.clone()),
        Arc::new(taken),
    ]))
    .append(map.clone())
    .append(map);
    assert_eq!(merged.depth(), 3 + 1 + 1);
    let zipped =
        PipeVal::new(PipeHead::Zip(Arc::new(merged), Arc::new(mapped))).append(PipeStage::Take(1));
    assert_eq!(zipped.depth(), 5 + 1 + 1);
}

#[cfg(feature = "pipe")]
fn from_list_pipe() -> klisp::PipeVal {
    klisp::PipeVal::new(klisp::PipeHead::FromList(klisp::ListVal::new(vec![
        Value::Int(1),
    ])))
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_shared_prefix_when_stages_are_appended_then_the_earlier_pipe_keeps_its_stages() {
    use klisp::PipeStage;
    let prefix = from_list_pipe().append(PipeStage::Take(1));
    let left = prefix.append(PipeStage::Drop(2));
    let right = prefix.append(PipeStage::Chunks(3));
    assert_eq!(prefix.stages().collect::<Vec<_>>(), [&PipeStage::Take(1)]);
    assert_eq!(
        left.stages().collect::<Vec<_>>(),
        [&PipeStage::Take(1), &PipeStage::Drop(2)]
    );
    assert_eq!(
        right.stages().collect::<Vec<_>>(),
        [&PipeStage::Take(1), &PipeStage::Chunks(3)]
    );
    assert_eq!(left.head(), prefix.head());
}

#[cfg(feature = "pipe")]
#[test]
fn given_stages_appended_one_by_one_when_iterated_then_stages_yields_them_in_append_order() {
    use klisp::PipeStage;
    let pipe = (0..5).fold(from_list_pipe(), |p, n| p.append(PipeStage::Take(n)));
    let order: Vec<i64> = pipe
        .stages()
        .map(|s| match s {
            PipeStage::Take(n) => *n,
            other => panic!("unexpected stage {other:?}"),
        })
        .collect();
    assert_eq!(order, [0, 1, 2, 3, 4]);
    assert_eq!(pipe.stage_count(), 5);
    assert_eq!(pipe.depth(), 6);
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_100000_stage_chain_when_compared_and_dropped_on_a_host_thread_then_it_does_not_overflow()
{
    on_host_thread(|| {
        let build =
            || (0..100_000).fold(from_list_pipe(), |p, n| p.append(klisp::PipeStage::Take(n)));
        let (a, b) = (build(), build());
        assert!(a == b);
        assert!(a != b.append(klisp::PipeStage::Enumerate));
        drop(a);
        drop(b);
    });
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_merge_of_4000_once_pipes_and_4000_fused_maps_built_in_script_when_stepped_then_each_depth_check_is_constant_time(
) {
    let rounds = 4_000;
    let (pipe, elapsed) = on_host_thread(move || {
        let f = declare(
            "wide_merge",
            "(fn ^(io _) [s] (let [m (pipe/merge (map (fn [c] (pipe/once 1)) (chars s))) p (fold (fn [c p] (pipe/map p (fn [x] (+ x 1)))) m (chars s))] (! (pipe/count p))))",
        )
        .expect("declares");
        let text = "a".repeat(rounds);
        let started = std::time::Instant::now();
        let step = f.step(
            &[Value::text(&text)],
            &klisp::Journal::new(),
            &klisp::ChainLimits::unbounded(10_000_000),
        );
        let elapsed = started.elapsed();
        match step.result.expect("steps") {
            klisp::StepResult::Pipe {
                terminal: klisp::PipeTerminal::Count(pipe),
                ..
            } => (klisp::PipeVal::clone(&pipe), elapsed),
            other => panic!("expected a pipe/count terminal, got {other:?}"),
        }
    });
    assert_eq!(pipe.stage_count(), rounds);
    assert_eq!(pipe.depth(), 1 + 1 + 1);
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "building took {elapsed:?}"
    );
}

#[cfg(feature = "pipe")]
fn reference_depth(pipe: &klisp::PipeVal) -> usize {
    use klisp::PipeHead;
    let deepest_input = match pipe.head() {
        PipeHead::Merge(inputs) => inputs.iter().map(|p| reference_depth(p)).max(),
        PipeHead::Zip(a, b) => Some(reference_depth(a).max(reference_depth(b))),
        _ => None,
    };
    let mut operators = 0;
    let mut previous_fuses = false;
    for stage in pipe.stages() {
        if !(stage.is_fusable() && previous_fuses) {
            operators += 1;
        }
        previous_fuses = stage.is_fusable();
    }
    deepest_input.unwrap_or(0) + 1 + operators
}

#[cfg(feature = "pipe")]
fn every_head_kind_and_nested_merge_and_zip_with_shared_prefixes() -> [klisp::PipeVal; 10] {
    use klisp::{PipeHead, PipeStage, PipeVal};
    use std::sync::Arc;
    let map = script_stage(MAP_STAGE);
    let filter = script_stage("(pipe/filter p (fn [x] (> x 0)))");
    let prefix = from_list_pipe()
        .append(PipeStage::Take(1))
        .append(map.clone());
    let left = prefix.append(map.clone()).append(PipeStage::Drop(2));
    let right = prefix.append(PipeStage::Chunks(3)).append(filter.clone());
    let shared = Arc::new(left.clone());
    let merged = PipeVal::new(PipeHead::Merge(vec![
        Arc::clone(&shared),
        Arc::new(right.clone()),
        Arc::clone(&shared),
    ]))
    .append(map.clone())
    .append(PipeStage::Enumerate)
    .append(filter);
    let zipped = PipeVal::new(PipeHead::Zip(Arc::new(merged.clone()), shared))
        .append(PipeStage::Take(4))
        .append(map.clone());
    let nested = PipeVal::new(PipeHead::Zip(
        Arc::new(zipped.clone()),
        Arc::new(PipeVal::new(PipeHead::Merge(vec![Arc::new(
            zipped.clone(),
        )]))),
    ))
    .append(map);
    [
        from_list_pipe(),
        PipeVal::new(PipeHead::Empty),
        PipeVal::new(PipeHead::Once(Value::Int(1))),
        PipeVal::new(PipeHead::Merge(Vec::new())),
        prefix,
        left,
        right,
        merged,
        zipped,
        nested,
    ]
}

#[cfg(feature = "pipe")]
#[test]
fn given_every_head_kind_and_nested_merge_and_zip_with_shared_prefixes_when_counted_then_depth_matches_the_graph_walk(
) {
    use klisp::PipeVal;
    let pipes = every_head_kind_and_nested_merge_and_zip_with_shared_prefixes();
    for pipe in &pipes {
        assert_eq!(pipe.depth(), reference_depth(pipe), "depth of {pipe:?}");
    }
    assert_eq!(
        pipes.iter().map(PipeVal::depth).collect::<Vec<_>>(),
        [1, 1, 1, 1, 3, 4, 5, 9, 12, 15]
    );
}

#[cfg(feature = "pipe")]
fn reference_operators(pipe: &klisp::PipeVal) -> usize {
    use klisp::PipeHead;
    let inputs: usize = match pipe.head() {
        PipeHead::Merge(inputs) => inputs.iter().map(|p| reference_operators(p)).sum(),
        PipeHead::Zip(a, b) => reference_operators(a) + reference_operators(b),
        _ => 0,
    };
    let mut operators = 0;
    let mut previous_fuses = false;
    for stage in pipe.stages() {
        if !(stage.is_fusable() && previous_fuses) {
            operators += 1;
        }
        previous_fuses = stage.is_fusable();
    }
    inputs + 1 + operators
}

#[cfg(feature = "pipe")]
#[test]
fn given_every_head_kind_and_nested_merge_and_zip_with_shared_prefixes_when_counted_then_expanded_operators_match_the_tree_walk(
) {
    let pipes = every_head_kind_and_nested_merge_and_zip_with_shared_prefixes();
    for pipe in &pipes {
        assert_eq!(
            pipe.expanded_operators(),
            reference_operators(pipe),
            "expanded operators of {pipe:?}"
        );
    }
}

#[cfg(feature = "pipe")]
#[test]
fn given_every_head_kind_and_nested_merge_and_zip_with_shared_prefixes_when_heap_bytes_is_read_then_each_use_of_an_input_counts(
) {
    for pipe in every_head_kind_and_nested_merge_and_zip_with_shared_prefixes() {
        let expected = reference_heap_bytes(&pipe);
        let pipe = Value::Pipe(klisp::Pipe(std::sync::Arc::new(pipe)));
        assert_eq!(pipe.heap_bytes(), expected, "heap bytes of {pipe:?}");
    }
}

#[cfg(feature = "pipe")]
fn heads_and_stages_holding_values() -> Vec<klisp::PipeVal> {
    use klisp::{PipeHead, PipeStage, PipeVal};
    use std::sync::Arc;
    let PipeStage::Map(step) = script_stage(MAP_STAGE) else {
        panic!("expected a map stage");
    };
    let iterate = PipeVal::new(PipeHead::Iterate {
        init: Value::text("seed"),
        step: step.clone(),
    });
    let unfold = PipeVal::new(PipeHead::Unfold {
        seed: Value::list(vec![Value::Int(1), Value::text("ab")]),
        step: step.clone(),
    });
    let source = PipeVal::new(PipeHead::Source {
        name: Arc::from("ticks"),
        args: vec![Value::text("abc"), Value::Int(2)],
    })
    .append(PipeStage::Scan {
        init: Value::text("acc"),
        step,
    })
    .append(PipeStage::ChunksTimeout {
        size: 2,
        timeout_ms: 5,
    });
    let once = PipeVal::new(PipeHead::Once(Value::text("hello")));
    let shared = Arc::new(source.clone());
    let merged = PipeVal::new(PipeHead::Merge(vec![
        Arc::new(iterate.clone()),
        Arc::clone(&shared),
        shared,
    ]));
    let zipped = PipeVal::new(PipeHead::Zip(
        Arc::new(unfold.clone()),
        Arc::new(once.clone()),
    ));
    vec![iterate, unfold, source, once, merged, zipped]
}

#[cfg(feature = "pipe")]
#[test]
fn given_heads_and_stages_holding_values_when_heap_bytes_is_read_then_the_values_count() {
    for pipe in heads_and_stages_holding_values() {
        let expected = reference_heap_bytes(&pipe);
        let pipe = Value::Pipe(klisp::Pipe(std::sync::Arc::new(pipe)));
        assert_eq!(pipe.heap_bytes(), expected, "heap bytes of {pipe:?}");
    }
}

#[cfg(feature = "pipe")]
#[test]
fn given_pipes_with_and_without_a_host_source_when_asked_then_only_those_reading_one_say_so() {
    let readers = heads_and_stages_holding_values()
        .iter()
        .map(klisp::PipeVal::reads_host_source)
        .collect::<Vec<_>>();
    assert_eq!(readers, [false, false, true, false, true, false]);
    assert!(
        every_head_kind_and_nested_merge_and_zip_with_shared_prefixes()
            .iter()
            .all(|pipe| !pipe.reads_host_source())
    );
}

#[cfg(feature = "pipe")]
fn reference_heap_bytes(pipe: &klisp::PipeVal) -> usize {
    use klisp::{PipeHead, PipeStage};
    let word = std::mem::size_of::<Value>();
    let values = |items: &[Value]| items.iter().map(|v| word + v.heap_bytes()).sum::<usize>();
    let head = match pipe.head() {
        PipeHead::FromList(list) => word + values(list.as_slice()),
        PipeHead::Empty => word,
        PipeHead::Once(v) => word + v.heap_bytes(),
        PipeHead::Iterate { init, .. } => word * 2 + init.heap_bytes(),
        PipeHead::Unfold { seed, .. } => word * 2 + seed.heap_bytes(),
        PipeHead::Source { name, args } => word + name.len() + values(args),
        PipeHead::Merge(inputs) => {
            word + inputs
                .iter()
                .map(|p| word + reference_heap_bytes(p))
                .sum::<usize>()
        }
        PipeHead::Zip(a, b) => word * 2 + reference_heap_bytes(a) + reference_heap_bytes(b),
    };
    let stages: usize = pipe
        .stages()
        .map(|stage| match stage {
            PipeStage::Scan { init, .. } => word * 3 + init.heap_bytes(),
            PipeStage::ChunksTimeout { .. } => word * 3,
            _ => word * 2,
        })
        .sum();
    head + stages
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_stage_prefix_id_when_debug_formatted_then_it_names_no_address() {
    let pipe = from_list_pipe().append(klisp::PipeStage::Take(1));
    let (id, _) = pipe.stage_prefixes().next().expect("one stage");
    assert_eq!(format!("{id:?}"), "StagePrefixId(..)");
    assert_eq!(format!("{id:#?}"), "StagePrefixId(..)");
}

#[cfg(feature = "pipe")]
fn prefix_ids(pipe: &klisp::PipeVal) -> Vec<klisp::StagePrefixId> {
    pipe.stage_prefixes().map(|(id, _)| id).collect()
}

#[cfg(feature = "pipe")]
#[test]
fn given_two_pipes_extending_one_prefix_when_stage_prefixes_are_read_then_shared_stages_share_ids_and_the_branches_diverge(
) {
    use klisp::PipeStage;
    let prefix = from_list_pipe()
        .append(PipeStage::Take(1))
        .append(PipeStage::Take(2));
    let left = prefix.append(PipeStage::Drop(3));
    let right = prefix.append(PipeStage::Chunks(4));
    let (shared, left_ids, right_ids) =
        (prefix_ids(&prefix), prefix_ids(&left), prefix_ids(&right));
    assert_eq!(left_ids.len(), left.stage_count());
    assert_eq!(shared.len(), prefix.stage_count());
    assert_eq!(left_ids[1..], shared[..]);
    assert_eq!(right_ids[1..], shared[..]);
    assert_ne!(left_ids[0], right_ids[0]);
    assert_eq!(prefix_ids(&prefix.clone()), shared);
    let stages: Vec<_> = left.stage_prefixes().map(|(_, stage)| stage).collect();
    assert_eq!(stages, left.stages().rev().collect::<Vec<_>>());
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_built_apart_with_equal_stages_when_stage_prefixes_are_read_then_no_id_is_shared() {
    use klisp::PipeStage;
    let build = || {
        from_list_pipe()
            .append(PipeStage::Take(1))
            .append(PipeStage::Take(2))
    };
    let (one, other) = (build(), build());
    assert_eq!(one, other);
    let other_ids = prefix_ids(&other);
    assert!(prefix_ids(&one).iter().all(|id| !other_ids.contains(id)));
}
