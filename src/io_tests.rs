use crate::{
    declare_with, BatchStepResult, BoundaryType, CallError, ChainLimits, Command, CommandSig,
    CommandType, Dialect, IndexedCommand, IoCache, Journal, JournalError, Key, KeyType, StepResult,
    Value, DEFAULT_FUEL,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::sync::Arc;

fn post_dialect() -> Dialect {
    Dialect::new().command(CommandSig::new(
        "post",
        vec![
            CommandType::Scalar(BoundaryType::Text),
            CommandType::Scalar(BoundaryType::Text),
        ],
        CommandType::Scalar(BoundaryType::Int),
    ))
}

fn refused(dialect: &Dialect, name: &str, source: &str) -> String {
    match declare_with(dialect, name, source) {
        Ok(f) => panic!("`{source}` was accepted as {}", f.signature()),
        Err(d) => d.render(name, source),
    }
}

#[test]
fn io_result_refused_without_io_hint() {
    let dialect = post_dialect();
    let err = refused(&dialect, "notify", r#"(fn [url] (post url "hi"))"#);
    assert!(err.contains("^(io _)"), "{err}");
    let err_done = refused(&dialect, "done", "(fn [x] (io/done (+ x 1)))");
    assert!(err_done.contains("^(io _)"), "{err_done}");
}

#[test]
fn io_parameter_refused() {
    let dialect = post_dialect();
    let err = refused(&dialect, "bad", "(fn [^(io _) m] m)");
    assert!(err.contains("parameters cannot be hinted ^(io _)"), "{err}");
    let err_inferred = refused(
        &dialect,
        "bad2",
        "(fn ^(io _) [m] (io/then m (fn [x] (io/done (+ x 1)))))",
    );
    assert!(
        err_inferred.contains("not a boundary type"),
        "{err_inferred}"
    );
}

#[test]
fn given_cached_step_when_resumed_across_a_chain_then_it_avoids_replay_and_matches_step_result() {
    let dialect = Dialect::new().command(CommandSig::new(
        "tick",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let f = declare_with(
        &dialect,
        "loop_io",
        "(fn ^(io _) [n]
           (if (<= n 0)
             (io/done 0)
             (io/then (tick n)
                      (fn [next] (loop_io (- next 1))))))",
    )
    .unwrap();

    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let mut cached_fuel = 0u64;
    let mut uncached_fuel = 0u64;
    let args = [Value::Int(4)];

    loop {
        let uncached = f.step(
            &args,
            &journal,
            &ChainLimits::unbounded(DEFAULT_FUEL).with_fuel_spent(uncached_fuel),
        );
        uncached_fuel += uncached.fuel_used;

        let cached = f.step_cached(
            &args,
            &journal,
            &mut cache,
            &ChainLimits::unbounded(DEFAULT_FUEL).with_fuel_spent(cached_fuel),
        );
        cached_fuel += cached.fuel_used;

        assert_eq!(cached.result, uncached.result);
        match cached.result.unwrap() {
            StepResult::Done(v) => {
                assert_eq!(v, Value::Int(0));
                break;
            }
            StepResult::Command { index, command } => {
                let next_n = 4 - (index as i64);
                journal.push(command.name, command.args, Value::Int(next_n));
            }
            #[cfg(feature = "pipe")]
            StepResult::Pipe { .. } => unreachable!(),
        }
    }
    assert!(
        cached_fuel < uncached_fuel,
        "cached fuel {cached_fuel} should be strictly less than uncached replay fuel {uncached_fuel}"
    );
}

#[test]
fn given_cached_step_when_journal_or_args_diverge_from_cache_then_it_falls_back_to_full_replay() {
    let dialect = post_dialect();
    let f = declare_with(
        &dialect,
        "notify",
        r#"(fn ^(io _) [url]
             (io/then (post url "hi")
                      (fn [status] (io/done (= status 200)))))"#,
    )
    .unwrap();
    let mut cache = IoCache::new();
    let journal = Journal::new();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);

    let s0 = f.step_cached(
        &[Value::text("https://a.test")],
        &journal,
        &mut cache,
        &limits,
    );
    assert!(matches!(
        s0.result,
        Ok(StepResult::Command { index: 0, .. })
    ));

    let s_other_arg = f.step_cached(
        &[Value::text("https://b.test")],
        &journal,
        &mut cache,
        &limits,
    );
    assert_eq!(
        s_other_arg.result.unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "post".to_string(),
                args: vec![Value::text("https://b.test"), Value::text("hi")],
            },
        }
    );

    let mut wrong_journal = Journal::new();
    wrong_journal.push(
        "post",
        vec![Value::text("https://wrong.test"), Value::text("hi")],
        Value::Int(200),
    );
    let diverged = f.step_cached(
        &[Value::text("https://b.test")],
        &wrong_journal,
        &mut cache,
        &limits,
    );
    assert!(matches!(
        diverged.result,
        Err(CallError::Journal { index: 0, .. })
    ));
}

#[test]
fn io_error_channel_recovers_with_catch_and_round_trips_journal_errors() {
    let dialect = post_dialect();
    let f = declare_with(
        &dialect,
        "safe_post",
        r#"(fn ^(io _) [url]
             (io/catch
               (io/then (post url "hi")
                        (fn [status]
                          (if (= status 200)
                            (io/done "ok")
                            (io/fail (str "bad status")))))
               (fn [err] (io/done (str "recovered: " err)))))"#,
    )
    .unwrap();
    assert_eq!(f.signature().to_string(), "(text) -> (io text)");

    let args = [Value::text("https://example.test")];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);

    let mut j_fail = Journal::new();
    j_fail.push(
        "post",
        vec![Value::text("https://example.test"), Value::text("hi")],
        Value::Int(500),
    );
    let out_fail = f.step(&args, &j_fail, &limits);
    assert_eq!(
        out_fail.result.unwrap(),
        StepResult::Done(Value::text("recovered: bad status"))
    );

    let mut j_cmd_err = Journal::new();
    j_cmd_err.push_error(
        "post",
        vec![Value::text("https://example.test"), Value::text("hi")],
        "timeout",
    );
    let text = j_cmd_err.to_text();
    assert_eq!(
        text,
        r#"{:version 2 :entries [{:command "post" :args ["https://example.test" "hi"] :failed "timeout"}]}"#
    );
    let decoded = Journal::from_text(&text).expect("v2 journal with :failed parses");
    assert_eq!(decoded, j_cmd_err);
    let v1_text = r#"{:version 1 :entries [{:command "post" :args ["https://example.test" "hi"] :error "timeout"}]}"#;
    let decoded_v1 = Journal::from_text(v1_text).expect("v1 journal with :error parses");
    assert_eq!(decoded_v1, j_cmd_err);
    assert_eq!(decoded_v1.entries()[0].failed, Some(Value::text("timeout")));

    let out_cmd_err = f.step(&args, &decoded, &limits);
    assert_eq!(
        out_cmd_err.result.unwrap(),
        StepResult::Done(Value::text("recovered: timeout"))
    );

    let uncaught = declare_with(
        &dialect,
        "uncaught_post",
        r#"(fn ^(io _) [url] (post url "hi"))"#,
    )
    .unwrap();
    let out_uncaught = uncaught.step(&args, &decoded, &limits);
    assert_eq!(
        out_uncaught.result,
        Err(CallError::IoError("timeout".to_string()))
    );
}

#[test]
fn io_applicative_batch_emits_frontier_commands_in_one_step_and_completes() {
    let dialect = Dialect::new().command(CommandSig::new(
        "fetch",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let f = declare_with(
        &dialect,
        "fetch_pair",
        "(fn ^(io _) [a b]
           (io/map (fn [xs] (fold (fn [x acc] (+ x acc)) 0 xs))
                   (io/both (fetch a) (fetch b))))",
    )
    .unwrap();
    assert_eq!(f.signature().to_string(), "(int, int) -> (io int)");

    let args = [Value::Int(10), Value::Int(20)];
    let mut journal = Journal::new();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);

    let b0 = f.step_batch(&args, &journal, &limits);
    assert_eq!(
        b0.result.unwrap(),
        BatchStepResult::Commands(vec![
            IndexedCommand {
                index: 0,
                command: Command {
                    name: "fetch".to_string(),
                    args: vec![Value::Int(10)],
                },
            },
            IndexedCommand {
                index: 1,
                command: Command {
                    name: "fetch".to_string(),
                    args: vec![Value::Int(20)],
                },
            },
        ])
    );

    journal.push("fetch", vec![Value::Int(10)], Value::Int(100));
    journal.push("fetch", vec![Value::Int(20)], Value::Int(200));

    let b1 = f.step_batch(&args, &journal, &limits.with_fuel_spent(b0.fuel_used));
    assert_eq!(b1.result.unwrap(), BatchStepResult::Done(Value::Int(300)));
}

#[test]
fn io_cache_snapshot_round_trip_resumes_across_instances_without_replaying_prefix() {
    let dialect = Dialect::new().command(CommandSig::new(
        "tick",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let src = "(fn ^(io _) [n]
                 (if (<= n 0)
                   (io/done 0)
                   (io/then (tick n)
                            (fn [next] (loop_io (- next 1))))))";
    let f1 = declare_with(&dialect, "loop_io", src).unwrap();
    let artifact_text = f1.to_artifact_text();
    let f2 = crate::CompiledFn::from_artifact_text(&artifact_text).unwrap();

    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let args = [Value::Int(3)];

    for expected_idx in 0..2 {
        let out = f1.step_cached(
            &args,
            &journal,
            &mut cache,
            &ChainLimits::unbounded(DEFAULT_FUEL),
        );
        match out.result.unwrap() {
            StepResult::Command { index, command } => {
                assert_eq!(index, expected_idx);
                let next_n = 3 - (index as i64);
                journal.push(command.name, command.args, Value::Int(next_n));
            }
            other => panic!("expected command, got {other:?}"),
        }
    }

    let snapshot_text = cache.to_text();
    let mut restored_cache = IoCache::from_text(&snapshot_text).expect("valid cache snapshot");

    let cached_step2 = f2.step_cached(
        &args,
        &journal,
        &mut restored_cache,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    let uncached_step2 = f2.step(&args, &journal, &ChainLimits::unbounded(DEFAULT_FUEL));
    assert_eq!(cached_step2.result, uncached_step2.result);
    assert!(
        cached_step2.fuel_used < uncached_step2.fuel_used,
        "restored snapshot fuel {} must be less than full replay fuel {}",
        cached_step2.fuel_used,
        uncached_step2.fuel_used
    );
}

#[test]
fn given_recompiled_function_with_different_body_when_resumed_with_old_cache_then_it_detects_change_and_replays(
) {
    let dialect = post_dialect();
    let f_v1 = declare_with(
        &dialect,
        "notify",
        r#"(fn ^(io _) [url]
             (io/then (post url "hi")
                      (fn [status] (io/done (= status 200)))))"#,
    )
    .unwrap();
    let f_v2 = declare_with(
        &dialect,
        "notify",
        r#"(fn ^(io _) [url]
             (io/then (post url "hi")
                      (fn [status] (io/done (= status 201)))))"#,
    )
    .unwrap();

    let args = [Value::text("https://example.test")];
    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);

    let s0 = f_v1.step_cached(&args, &journal, &mut cache, &limits);
    assert!(matches!(
        s0.result,
        Ok(StepResult::Command { index: 0, .. })
    ));

    let snap_text = cache.to_text();
    let mut restored_cache = IoCache::from_text(&snap_text).unwrap();

    journal.push(
        "post",
        vec![Value::text("https://example.test"), Value::text("hi")],
        Value::Int(200),
    );
    let out_on_v2 = f_v2.step_cached(&args, &journal, &mut restored_cache, &limits);
    assert_eq!(
        out_on_v2.result.unwrap(),
        StepResult::Done(Value::Bool(false))
    );
}

#[test]
fn given_cache_with_map_catch_and_all_frames_when_serialized_then_it_round_trips_and_resumes() {
    let dialect = Dialect::new().command(CommandSig::new(
        "fetch",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let f = declare_with(
        &dialect,
        "complex_io",
        "(fn ^(io _) [a b]
           (io/catch
             (io/map (fn [xs] (fold (fn [x acc] (+ x acc)) 0 xs))
                     (io/all '((fetch a) (fetch b))))
             (fn [err] (io/done -1))))",
    )
    .unwrap();

    let args = [Value::Int(1), Value::Int(2)];
    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);

    let s0 = f.step_cached(&args, &journal, &mut cache, &limits);
    assert!(matches!(
        s0.result,
        Ok(StepResult::Command { index: 0, .. })
    ));

    let text0 = cache.to_text();
    let mut cache0 = IoCache::from_text(&text0).expect("map/catch/all snapshot parses");
    journal.push("fetch", vec![Value::Int(1)], Value::Int(10));

    let s1 = f.step_cached(&args, &journal, &mut cache0, &limits);
    assert!(matches!(
        s1.result,
        Ok(StepResult::Command { index: 1, .. })
    ));

    let text1 = cache0.to_text();
    let mut cache1 = IoCache::from_text(&text1).expect("second step snapshot parses");
    journal.push("fetch", vec![Value::Int(2)], Value::Int(20));

    let s2 = f.step_cached(&args, &journal, &mut cache1, &limits);
    assert_eq!(s2.result.unwrap(), StepResult::Done(Value::Int(30)));
}

#[test]
fn given_large_journal_result_when_replayed_under_small_memory_budget_then_it_fails_with_memory() {
    use crate::{Budget, BudgetExceeded, Limits};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct CapBudget {
        live: AtomicUsize,
        cap: usize,
    }
    impl Budget for CapBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            let next = self.live.fetch_add(bytes, Ordering::SeqCst) + bytes;
            if next > self.cap {
                self.live.fetch_sub(bytes, Ordering::SeqCst);
                Err(BudgetExceeded)
            } else {
                Ok(())
            }
        }
        fn release(&self, bytes: usize) {
            self.live.fetch_sub(bytes, Ordering::SeqCst);
        }
    }

    let dialect = Dialect::new().command(CommandSig::new(
        "read_file",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Text),
    ));
    let f = declare_with(
        &dialect,
        "reader",
        r#"(fn ^(io _) [path] (read_file path))"#,
    )
    .unwrap();

    let mut journal = Journal::new();
    let big_payload = "x".repeat(8_192);
    journal.push(
        "read_file",
        vec![Value::text("a.txt")],
        Value::text(&big_payload),
    );

    let budget = CapBudget {
        live: AtomicUsize::new(0),
        cap: 1_024,
    };
    let limits = ChainLimits::new(Limits::unbounded(DEFAULT_FUEL).with_budget(&budget));
    let out = f.step(&[Value::text("a.txt")], &journal, &limits);
    assert_eq!(out.result, Err(CallError::Memory));
    assert_eq!(budget.live.load(Ordering::SeqCst), 0);
}

#[test]
fn chain_limits_hits_steps_fuel_result_type_and_journal() {
    let dialect = Dialect::new().command(CommandSig::new(
        "tick",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let f = declare_with(
        &dialect,
        "loop_io",
        "(fn ^(io _) [n]
           (if (<= n 0)
             (io/done 0)
             (io/then (tick n)
                      (fn [next] (loop_io (- next 1))))))",
    )
    .unwrap();

    let mut journal = Journal::new();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL).with_max_steps(2);
    for i in 0..2 {
        let out = f.step(&[Value::Int(5)], &journal, &limits);
        match out.result.unwrap() {
            StepResult::Command { index, command } => {
                assert_eq!(index, i);
                let next_n = 5 - (i as i64);
                journal.push(command.name, command.args, Value::Int(next_n));
            }
            other => panic!("expected command, got {other:?}"),
        }
    }
    let over_steps = f.step(&[Value::Int(5)], &journal, &limits);
    assert_eq!(over_steps.result, Err(CallError::Steps));

    let mut bad_type = Journal::new();
    bad_type.push("tick", vec![Value::Int(5)], Value::text("not-an-int"));
    let res_type = f.step(
        &[Value::Int(5)],
        &bad_type,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    assert_eq!(
        res_type.result,
        Err(CallError::ResultType {
            index: 0,
            command: "tick".to_string(),
        })
    );

    let mut wrong_cmd = Journal::new();
    wrong_cmd.push("other", vec![Value::Int(5)], Value::Int(5));
    let diverged_cmd = f.step(
        &[Value::Int(5)],
        &wrong_cmd,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    assert!(matches!(
        diverged_cmd.result,
        Err(CallError::Journal { index: 0, .. })
    ));

    let mut wrong_args = Journal::new();
    wrong_args.push("tick", vec![Value::Int(99)], Value::Int(5));
    let diverged_args = f.step(
        &[Value::Int(5)],
        &wrong_args,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    assert!(matches!(
        diverged_args.result,
        Err(CallError::Journal { index: 0, .. })
    ));

    let mut extra = Journal::new();
    extra.push("tick", vec![Value::Int(0)], Value::Int(0));
    let trailing = f.step(
        &[Value::Int(0)],
        &extra,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    assert!(matches!(
        trailing.result,
        Err(CallError::Journal { index: 0, .. })
    ));

    let mut fuel_journal = Journal::new();
    let step0 = f.step(
        &[Value::Int(3)],
        &fuel_journal,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    let first_cost = step0.fuel_used;
    fuel_journal.push("tick", vec![Value::Int(3)], Value::Int(3));
    let tight = ChainLimits::unbounded(first_cost + 1).with_fuel_spent(first_cost);
    let out_of_fuel = f.step(&[Value::Int(3)], &fuel_journal, &tight);
    assert_eq!(out_of_fuel.result, Err(CallError::Fuel));
}

#[test]
fn command_containers_accept_list_and_map_and_refuse_mismatches() {
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "batch",
            vec![CommandType::list(CommandType::Scalar(BoundaryType::Int))],
            CommandType::map(KeyType::Text, CommandType::Scalar(BoundaryType::Int)),
        ))
        .command(CommandSig::new(
            "fetch_ids",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::list(CommandType::Scalar(BoundaryType::Int)),
        ));

    let f = declare_with(
        &dialect,
        "lookup",
        r#"(fn ^(io _) [tag]
             (io/then (fetch_ids tag)
                      (fn [ids]
                        (io/then (batch ids)
                                 (fn [m] (io/done (get_or m "total" 0)))))))"#,
    )
    .unwrap();
    assert_eq!(f.signature().to_string(), "(text) -> (io int)");

    let bad_arg = refused(
        &dialect,
        "bad_batch",
        r#"(fn ^(io _) [] (batch '("a" "b")))"#,
    );
    assert!(
        bad_arg.contains("expected (list int), found (list text)"),
        "{bad_arg}"
    );

    let mut journal = Journal::new();
    let s0 = f.step(
        &[Value::text("k")],
        &journal,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    assert_eq!(
        s0.result.unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "fetch_ids".to_string(),
                args: vec![Value::text("k")],
            },
        }
    );

    let mut bad_list = Journal::new();
    bad_list.push(
        "fetch_ids",
        vec![Value::text("k")],
        Value::list(vec![Value::text("bad")]),
    );
    assert!(matches!(
        f.step(
            &[Value::text("k")],
            &bad_list,
            &ChainLimits::unbounded(DEFAULT_FUEL)
        )
        .result,
        Err(CallError::ResultType { index: 0, .. })
    ));

    let ids = Value::list(vec![Value::Int(1), Value::Int(2)]);
    journal.push("fetch_ids", vec![Value::text("k")], ids.clone());
    let s1 = f.step(
        &[Value::text("k")],
        &journal,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    assert_eq!(
        s1.result.unwrap(),
        StepResult::Command {
            index: 1,
            command: Command {
                name: "batch".to_string(),
                args: vec![ids.clone()],
            },
        }
    );

    let mut bad_map = BTreeMap::new();
    bad_map.insert(Key::Text(Arc::from("total")), Value::text("wrong"));
    let mut bad_map_journal = journal.clone();
    bad_map_journal.push("batch", vec![ids.clone()], Value::map(bad_map));
    assert!(matches!(
        f.step(
            &[Value::text("k")],
            &bad_map_journal,
            &ChainLimits::unbounded(DEFAULT_FUEL)
        )
        .result,
        Err(CallError::ResultType { index: 1, .. })
    ));

    let mut good_map = BTreeMap::new();
    good_map.insert(Key::Text(Arc::from("total")), Value::Int(42));
    journal.push("batch", vec![ids], Value::map(good_map));
    let s2 = f.step(
        &[Value::text("k")],
        &journal,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    assert_eq!(s2.result.unwrap(), StepResult::Done(Value::Int(42)));
}

#[test]
fn tuple_codec_and_io_accepts_heterogeneous_tuples_and_round_trips_journal_and_cache() {
    let pair_ty = CommandType::tuple(vec![
        CommandType::Scalar(BoundaryType::Int),
        CommandType::Scalar(BoundaryType::Text),
    ]);
    let nested_ret_ty = CommandType::tuple(vec![
        CommandType::Scalar(BoundaryType::Bool),
        CommandType::list(pair_ty.clone()),
        CommandType::Option(BoundaryType::Int),
    ]);
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "send_pair",
            vec![pair_ty.clone()],
            nested_ret_ty,
        ))
        .command(CommandSig::new(
            "finish_label",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        ));

    let f = declare_with(
        &dialect,
        "tuple_flow",
        r#"(fn ^(io _) [n label]
             (io/then (send_pair [n label])
                      (fn [res]
                        (let [[ok pairs maybe_bonus] res]
                          (if ok
                            (match pairs
                              '() (io/done 0)
                              (cons [first_n first_lbl] _)
                                (io/then (finish_label first_lbl)
                                         (fn [extra]
                                           (io/done (+ first_n (+ extra (match maybe_bonus nil 0 (some b) b)))))))
                            (io/done -1))))))"#,
    )
    .unwrap();
    assert_eq!(f.signature().to_string(), "(int, text) -> (io int)");

    // Artifact round-trip with CommandType::Tuple
    let art_text = f.to_artifact_text();
    let f = crate::CompiledFn::from_artifact_text(&art_text).expect("tuple command sig artifact");

    let args = [Value::Int(10), Value::text("alpha")];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    let s0 = f.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        s0.result.unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "send_pair".to_string(),
                args: vec![Value::tuple(vec![Value::Int(10), Value::text("alpha")])],
            },
        }
    );

    // IoCache round-trip when suspended with pending tuple args
    let cache0_text = cache.to_text();
    let mut cache = IoCache::from_text(&cache0_text).expect("cache with pending tuple round-trips");

    // Reject mismatched tuple element type
    let mut bad_elem_journal = Journal::new();
    bad_elem_journal.push(
        "send_pair",
        vec![Value::tuple(vec![Value::Int(10), Value::text("alpha")])],
        Value::tuple(vec![
            Value::Bool(true),
            Value::list(vec![Value::tuple(vec![
                Value::text("wrong-not-int"),
                Value::text("beta"),
            ])]),
            Value::some(Value::Int(5)),
        ]),
    );
    assert_eq!(
        f.step(&args, &bad_elem_journal, &limits).result,
        Err(CallError::ResultType {
            index: 0,
            command: "send_pair".to_string(),
        })
    );

    // Reject mismatched tuple arity
    let mut bad_arity_journal = Journal::new();
    bad_arity_journal.push(
        "send_pair",
        vec![Value::tuple(vec![Value::Int(10), Value::text("alpha")])],
        Value::tuple(vec![Value::Bool(true), Value::list(vec![])]),
    );
    assert_eq!(
        f.step(&args, &bad_arity_journal, &limits).result,
        Err(CallError::ResultType {
            index: 0,
            command: "send_pair".to_string(),
        })
    );

    // Valid nested tuple result
    let nested_result = Value::tuple(vec![
        Value::Bool(true),
        Value::list(vec![Value::tuple(vec![
            Value::Int(20),
            Value::text("beta"),
        ])]),
        Value::some(Value::Int(5)),
    ]);
    journal.push(
        "send_pair",
        vec![Value::tuple(vec![Value::Int(10), Value::text("alpha")])],
        nested_result,
    );

    // Journal round-trip with nested tuples, lists, options
    let j_text = journal.to_text();
    let journal = Journal::from_text(&j_text).expect("journal with tuples parses");

    // Step 1 via restored IoCache and restored Journal
    let s1 = f.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        s1.result.unwrap(),
        StepResult::Command {
            index: 1,
            command: Command {
                name: "finish_label".to_string(),
                args: vec![Value::text("beta")],
            },
        }
    );

    // IoCache round-trip mid-chain after tuple destructuring in continuation
    let cache1_text = cache.to_text();
    let mut cache = IoCache::from_text(&cache1_text).expect("mid-chain cache round-trips");

    let mut journal2 = journal;
    journal2.push("finish_label", vec![Value::text("beta")], Value::Int(7));
    let j2_text = journal2.to_text();
    let journal2 = Journal::from_text(&j2_text).expect("second journal with tuples parses");

    let s2 = f.step_cached(&args, &journal2, &mut cache, &limits);
    assert_eq!(s2.result.unwrap(), StepResult::Done(Value::Int(32)));

    // Also verify 0-arg or 1-arg (tuple ...) in journal text is rejected
    assert!(matches!(
        Journal::from_text(r#"{:version 1 :entries [{:command "c" :args [] :result (tuple 1)}]}"#),
        Err(JournalError::InvalidFormat(_))
    ));
}

#[test]
fn journal_corpus_v1_resumes_and_checks_version() {
    let text = include_str!("../tests/corpus/journals/v1/post_and_containers.klisp");
    let journal = Journal::from_text(text).expect("v1 corpus journal parses");
    assert_eq!(journal.len(), 2);

    let dialect = Dialect::new()
        .command(CommandSig::new(
            "post",
            vec![
                CommandType::Scalar(BoundaryType::Text),
                CommandType::Scalar(BoundaryType::Text),
            ],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "batch",
            vec![CommandType::list(CommandType::Scalar(BoundaryType::Int))],
            CommandType::map(KeyType::Text, CommandType::Scalar(BoundaryType::Int)),
        ));

    let f = declare_with(
        &dialect,
        "resume_v1",
        r#"(fn ^(io _) [url]
             (io/then (post url "hello")
                      (fn [status]
                        (io/then (batch '(1 2))
                                 (fn [m] (io/done (+ status (get_or m "ok" 0))))))))"#,
    )
    .unwrap();

    let out = f.step(
        &[Value::text("https://example.test")],
        &journal,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    assert_eq!(out.result.unwrap(), StepResult::Done(Value::Int(207)));

    assert_eq!(
        Journal::from_text("{:version 99 :entries []}"),
        Err(JournalError::UnsupportedVersion(99))
    );
}

fn journal_with_arg(arg: &str) -> String {
    format!(r#"{{:version 1 :entries [{{:command "c" :args [{arg}] :result 1}}]}}"#)
}

#[test]
fn given_101_stacked_tags_or_discards_in_a_journal_when_loaded_then_it_is_too_deep() {
    let empty = "{:version 1 :entries []}";
    let tagged = format!("{}{empty}", "#a ".repeat(101));
    let discarded = format!("{}{}{empty}", "#_ ".repeat(101), "1 ".repeat(101));
    let tagged_arg = journal_with_arg(&format!("{}1", "#a ".repeat(101)));
    let discarded_arg = journal_with_arg(&format!("{}{}1", "#_ ".repeat(101), "1 ".repeat(101)));
    for text in [tagged, discarded, tagged_arg, discarded_arg] {
        assert_eq!(
            Journal::from_text(&text),
            Err(JournalError::TooDeep),
            "{text}"
        );
    }
}

#[test]
fn given_100_levels_of_nested_vectors_in_a_journal_when_loaded_then_it_loads_and_one_more_is_too_deep(
) {
    let nested =
        |depth: usize| journal_with_arg(&format!("{}1{}", "[".repeat(depth), "]".repeat(depth)));
    let journal = Journal::from_text(&nested(96)).expect("4 frame levels plus 96 vectors fit");
    assert_eq!(journal.entries().len(), 1);
    assert_eq!(Journal::from_text(&nested(97)), Err(JournalError::TooDeep));
}

#[test]
fn given_brackets_inside_journal_strings_when_loaded_then_they_do_not_count_toward_depth() {
    let opens = "([{".repeat(50);
    let text = format!(
        r#"{{:version 1 :entries [{{:command "{opens}" :args ["{opens}"] :result "{opens}"}}]}}"#
    );
    let journal = Journal::from_text(&text).expect("brackets in strings are not nesting");
    let entry = &journal.entries()[0];
    assert_eq!(entry.command, opens);
    assert_eq!(entry.args, vec![Value::text(opens.as_str())]);
    assert_eq!(entry.result, Value::text(opens.as_str()));
}

#[test]
fn given_tens_of_thousands_of_tags_or_discards_when_a_journal_or_cache_is_loaded_then_it_is_refused_without_crashing(
) {
    let tags = format!("{}{{}}", "#a ".repeat(21_000));
    let discards = format!("{}{}{{}}", "#_ ".repeat(13_000), "1 ".repeat(13_000));
    for text in [tags, discards] {
        assert_eq!(Journal::from_text(&text), Err(JournalError::TooDeep));
        assert_eq!(
            IoCache::from_text(&text).err(),
            Some(crate::ArtifactError::TooDeep)
        );
    }
}

#[test]
fn io_await_eval_and_higher_order_supports_direct_style_let_if_match_loops_batch_and_catch() {
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "get_bal",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "is_active",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Bool),
        ))
        .command(CommandSig::new(
            "lookup_tag",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Option(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "cmd1",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "cmd2",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        ));

    // 1. Direct-style ^(io _) function with ! and io/await inside let, if, match,
    // returning a plain value without io/done.
    let f_control = declare_with(
        &dialect,
        "direct_control",
        r#"(fn ^(io _) [tag uid]
             (let [maybe_bonus (! (lookup_tag tag))
                   base (if (! (is_active uid))
                          (io/await (get_bal uid))
                          0)]
               (match maybe_bonus
                 nil base
                 (some b) (+ base b))))"#,
    )
    .unwrap();
    assert_eq!(f_control.signature().to_string(), "(text, int) -> (io int)");

    // Also verify artifact round-trip with Op::WrapIoDone
    let art = f_control.to_artifact_text();
    let f_control = crate::CompiledFn::from_artifact_text(&art).expect("artifact round-trip");

    // Calling CompiledFn::call (pure entry point) on an IO function fails cleanly without panic.
    let pure_call = f_control.call(
        &[Value::text("vip"), Value::Int(7)],
        &crate::Limits::unbounded(DEFAULT_FUEL),
    );
    assert!(matches!(pure_call.result, Err(CallError::Body { .. })));

    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let args = [Value::text("vip"), Value::Int(7)];
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    let s0 = f_control.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        s0.result.unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "lookup_tag".to_string(),
                args: vec![Value::text("vip")],
            },
        }
    );
    journal.push(
        "lookup_tag",
        vec![Value::text("vip")],
        Value::some(Value::Int(50)),
    );

    let s1 = f_control.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        s1.result.unwrap(),
        StepResult::Command {
            index: 1,
            command: Command {
                name: "is_active".to_string(),
                args: vec![Value::Int(7)],
            },
        }
    );
    journal.push("is_active", vec![Value::Int(7)], Value::Bool(true));

    let s2 = f_control.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        s2.result.unwrap(),
        StepResult::Command {
            index: 2,
            command: Command {
                name: "get_bal".to_string(),
                args: vec![Value::Int(7)],
            },
        }
    );
    journal.push("get_bal", vec![Value::Int(7)], Value::Int(100));

    let s3 = f_control.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(s3.result.unwrap(), StepResult::Done(Value::Int(150)));
    // Full replay via step matches step_cached
    assert_eq!(
        f_control.step(&args, &journal, &limits).result.unwrap(),
        StepResult::Done(Value::Int(150))
    );

    // 2. ! inside filter, map, and fold callbacks over lists
    let f_loops = declare_with(
        &dialect,
        "higher_order_io",
        r#"(fn ^(io _) [bonus]
             (let [active (filter (fn [u] (! (is_active u))) '(10 20 30))
                   bals (map (fn [u] (+ (! (get_bal u)) bonus)) active)]
               (fold (fn [b acc] (+ acc b)) 0 bals)))"#,
    )
    .unwrap();
    assert_eq!(f_loops.signature().to_string(), "(int) -> (io int)");

    let f_fold_io = declare_with(
        &dialect,
        "fold_io",
        r#"(fn ^(io _) [seed]
             (fold (fn [uid acc] (+ acc (! (get_bal uid)))) seed '(10 20 30)))"#,
    )
    .unwrap();
    assert_eq!(f_fold_io.signature().to_string(), "(int) -> (io int)");

    let mut fold_journal = Journal::new();
    let mut fold_cache = IoCache::new();
    for (idx, (uid, bal)) in [(10, 100), (20, 250), (30, 50)].into_iter().enumerate() {
        let step_out =
            f_fold_io.step_cached(&[Value::Int(5)], &fold_journal, &mut fold_cache, &limits);
        assert_eq!(
            step_out.result.unwrap(),
            StepResult::Command {
                index: idx,
                command: Command {
                    name: "get_bal".to_string(),
                    args: vec![Value::Int(uid)],
                },
            }
        );
        fold_journal.push("get_bal", vec![Value::Int(uid)], Value::Int(bal));
    }
    let fold_done =
        f_fold_io.step_cached(&[Value::Int(5)], &fold_journal, &mut fold_cache, &limits);
    assert_eq!(fold_done.result.unwrap(), StepResult::Done(Value::Int(405)));

    let mut loop_journal = Journal::new();
    loop_journal.push("is_active", vec![Value::Int(10)], Value::Bool(true));
    loop_journal.push("is_active", vec![Value::Int(20)], Value::Bool(false));
    loop_journal.push("is_active", vec![Value::Int(30)], Value::Bool(true));
    loop_journal.push("get_bal", vec![Value::Int(10)], Value::Int(100));
    loop_journal.push("get_bal", vec![Value::Int(30)], Value::Int(300));
    let loop_done = f_loops.step(&[Value::Int(1)], &loop_journal, &limits);
    assert_eq!(loop_done.result.unwrap(), StepResult::Done(Value::Int(402)));

    // 3. (! (io/both (cmd1 "a") (cmd2 "b"))) under step_batch
    let f_batch = declare_with(
        &dialect,
        "batch_await",
        r#"(fn ^(io _) [k]
             (let [pair (! (io/both (cmd1 k) (cmd2 k)))]
               (fold + 0 pair)))"#,
    )
    .unwrap();
    let mut batch_journal = Journal::new();
    let b0 = f_batch.step_batch(&[Value::text("a")], &batch_journal, &limits);
    assert_eq!(
        b0.result.unwrap(),
        BatchStepResult::Commands(vec![
            IndexedCommand {
                index: 0,
                command: Command {
                    name: "cmd1".to_string(),
                    args: vec![Value::text("a")],
                },
            },
            IndexedCommand {
                index: 1,
                command: Command {
                    name: "cmd2".to_string(),
                    args: vec![Value::text("a")],
                },
            },
        ])
    );
    batch_journal.push("cmd1", vec![Value::text("a")], Value::Int(19));
    batch_journal.push("cmd2", vec![Value::text("a")], Value::Int(23));
    let b1 = f_batch.step_batch(&[Value::text("a")], &batch_journal, &limits);
    assert_eq!(b1.result.unwrap(), BatchStepResult::Done(Value::Int(42)));

    // 4. (! (io/catch ...)) recovery and uncaught (! (io/fail "boom")) unwinding
    let f_catch = declare_with(
        &dialect,
        "catch_await",
        r#"(fn ^(io _) [uid]
             (+ 1 (! (io/catch (get_bal uid) (fn [_] (io/done 99))))))"#,
    )
    .unwrap();
    let mut catch_journal = Journal::new();
    catch_journal.push_error("get_bal", vec![Value::Int(1)], "db timeout");
    let c_done = f_catch.step(&[Value::Int(1)], &catch_journal, &limits);
    assert_eq!(c_done.result.unwrap(), StepResult::Done(Value::Int(100)));

    let f_uncaught = declare_with(
        &dialect,
        "uncaught_await",
        r#"(fn ^(io _) [x]
             (+ x (! (io/fail "boom"))))"#,
    )
    .unwrap();
    let u_done = f_uncaught.step(&[Value::Int(1)], &Journal::new(), &limits);
    assert_eq!(u_done.result, Err(CallError::IoError("boom".to_string())));

    // 5. Also verify `cond`, first-class `!` passed to `map`, and module `def ^(io _)` helper lifting
    #[cfg(feature = "macros")]
    {
        let dialect_std = dialect.clone().with_standard_prelude();
        let f_cond = declare_with(
            &dialect_std,
            "cond_await",
            r#"(fn ^(io _) [uid]
                 (cond
                   (! (is_active uid)) (+ (! (get_bal uid)) 10)
                   :else 0))"#,
        )
        .unwrap();
        let mut cond_journal = Journal::new();
        cond_journal.push("is_active", vec![Value::Int(9)], Value::Bool(true));
        cond_journal.push("get_bal", vec![Value::Int(9)], Value::Int(90));
        let cond_done = f_cond.step(&[Value::Int(9)], &cond_journal, &limits);
        assert_eq!(cond_done.result.unwrap(), StepResult::Done(Value::Int(100)));
    }

    let f_first_class_await = declare_with(
        &dialect,
        "first_class_await",
        r#"(fn ^(io _) []
             (let [cmds (map get_bal '(10 20))]
               (fold + 0 (map ! cmds))))"#,
    )
    .unwrap();
    let mut fc_journal = Journal::new();
    fc_journal.push("get_bal", vec![Value::Int(10)], Value::Int(15));
    fc_journal.push("get_bal", vec![Value::Int(20)], Value::Int(27));
    let fc_done = f_first_class_await.step(&[], &fc_journal, &limits);
    assert_eq!(fc_done.result.unwrap(), StepResult::Done(Value::Int(42)));

    #[cfg(feature = "modules")]
    {
        let m = crate::declare_module(
            &dialect,
            "io_mod",
            r#"(def fetch_plus_one (fn ^(io _) [u] (+ (! (get_bal u)) 1)))
               (def run_two (fn ^(io _) [a b] (+ (! (fetch_plus_one a)) (! (fetch_plus_one b)))))"#,
        )
        .unwrap();
        let run_two = m.get("run_two").unwrap();
        let mut mod_journal = Journal::new();
        mod_journal.push("get_bal", vec![Value::Int(1)], Value::Int(10));
        mod_journal.push("get_bal", vec![Value::Int(2)], Value::Int(20));
        let mod_done = run_two.step(&[Value::Int(1), Value::Int(2)], &mod_journal, &limits);
        assert_eq!(mod_done.result.unwrap(), StepResult::Done(Value::Int(32)));
    }
}

#[test]
fn io_await_cache_snapshot_round_trips_vm_frames_across_fold_map_filter_helpers_and_catch() {
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "get_bal",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "is_active",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Bool),
        ))
        .command(CommandSig::new(
            "check_opt",
            vec![CommandType::Option(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Bool),
        ));

    let limits = ChainLimits::unbounded(DEFAULT_FUEL);

    // 1. Mid-fold with expensive pure prefix to verify O(1) resumption fuel savings
    // after IoCache::to_text / IoCache::from_text round-trip.
    let f_fold = declare_with(
        &dialect,
        "fold_snap",
        r#"(fn ^(io _) [seed]
             (let [burn (fold (fn [x acc] (+ acc x))
                              0
                              '(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20))
                   total (fold (fn [uid acc] (+ acc (! (get_bal uid))))
                               (+ seed burn)
                               '(10 20 30))]
               total))"#,
    )
    .unwrap();

    let args = [Value::Int(5)];
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    for (idx, (uid, bal)) in [(10, 100), (20, 200), (30, 300)].into_iter().enumerate() {
        let step_out = f_fold.step_cached(&args, &journal, &mut cache, &limits);
        assert_eq!(
            step_out.result.unwrap(),
            StepResult::Command {
                index: idx,
                command: Command {
                    name: "get_bal".to_string(),
                    args: vec![Value::Int(uid)],
                },
            }
        );
        // Serialize and restore IoCache at every mid-fold suspension
        let saved_cache = cache.to_text();
        cache = IoCache::from_text(&saved_cache).expect("valid mid-fold IoCache snapshot");
        journal.push("get_bal", vec![Value::Int(uid)], Value::Int(bal));
    }

    let resumed_done = f_fold.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        resumed_done.result.unwrap(),
        StepResult::Done(Value::Int(815))
    );

    let cold_replay = f_fold.step(&args, &journal, &limits);
    assert_eq!(
        cold_replay.result.unwrap(),
        StepResult::Done(Value::Int(815))
    );
    assert!(
        resumed_done.fuel_used * 3 < cold_replay.fuel_used,
        "expected O(1) cached resume fuel ({}) to be < 1/3 of cold replay fuel ({})",
        resumed_done.fuel_used,
        cold_replay.fuel_used
    );

    // 2. Mid-filter (including filtering a list of `(option int)` where `pending` can be `Some(Value::Option(None))`),
    // mid-map, nested Bytecode helper call, and io/catch frame around ResumeVm.
    let f_complex = declare_with(
        &dialect,
        "complex_snap",
        r#"(fn ^(io _) [offset]
             (let [helper (fn [u] (+ (! (get_bal u)) offset))
                   opts (filter (fn [opt] (! (check_opt opt)))
                                (cons nil (cons (some 10) (cons (some 20) '()))))
                   uids (map (fn [opt] (match opt nil 99 (some v) v)) opts)
                   active (filter (fn [u] (! (is_active u))) uids)
                   mapped (map (fn [u] (helper u)) active)
                   recovered (! (io/catch
                                  (get_bal 999)
                                  (fn [_] (io/done (fold + 0 mapped)))))]
               recovered))"#,
    )
    .unwrap();

    let mut c_journal = Journal::new();
    let mut c_cache = IoCache::new();
    let c_args = [Value::Int(1)];

    let expected_steps: Vec<(&str, Vec<Value>, Value)> = vec![
        ("check_opt", vec![Value::nil()], Value::Bool(false)),
        (
            "check_opt",
            vec![Value::some(Value::Int(10))],
            Value::Bool(true),
        ),
        (
            "check_opt",
            vec![Value::some(Value::Int(20))],
            Value::Bool(true),
        ),
        ("is_active", vec![Value::Int(10)], Value::Bool(true)),
        ("is_active", vec![Value::Int(20)], Value::Bool(true)),
        ("get_bal", vec![Value::Int(10)], Value::Int(100)),
        ("get_bal", vec![Value::Int(20)], Value::Int(200)),
        ("get_bal", vec![Value::Int(999)], Value::Int(10)),
    ];

    for (idx, (cmd_name, cmd_args, reply)) in expected_steps.into_iter().enumerate() {
        let out = f_complex.step_cached(&c_args, &c_journal, &mut c_cache, &limits);
        assert_eq!(
            out.result.unwrap(),
            StepResult::Command {
                index: idx,
                command: Command {
                    name: cmd_name.to_string(),
                    args: cmd_args.clone(),
                },
            }
        );
        let saved = c_cache.to_text();
        c_cache = IoCache::from_text(&saved).expect("valid complex IoCache snapshot");
        if cmd_name == "get_bal" && cmd_args == vec![Value::Int(999)] {
            c_journal.push_error(cmd_name, cmd_args, "simulated failure");
        } else {
            c_journal.push(cmd_name, cmd_args, reply);
        }
    }

    let c_done = f_complex.step_cached(&c_args, &c_journal, &mut c_cache, &limits);
    assert_eq!(c_done.result.unwrap(), StepResult::Done(Value::Int(302)));
}

#[test]
fn given_update_and_update_or_with_io_await_callbacks_when_suspended_then_iocache_round_trips_and_resumes(
) {
    let dialect = Dialect::new().command(CommandSig::new(
        "get_bal",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);

    let f = declare_with(
        &dialect,
        "update_snap",
        r#"(fn ^(io _) [seed]
             (let [burn (fold (fn [x acc] (+ acc x))
                              0
                              '(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20))
                   m0 {"a" (+ seed burn) "b" 10}
                   m1 (update m0 "missing" (fn [v] (+ v (! (get_bal 999)))))
                   m2 (update m1 "a" (fn [v] (+ v (! (get_bal 10)))))
                   m3 (update_or m2 "c" 5 (fn [v] (+ v (! (get_bal 20)))))
                   m4 (update_or m3 "b" 99 (fn [v] (+ v (io/await (get_bal 30)))))]
               (+ (get_or m4 "a" 0)
                  (+ (get_or m4 "b" 0)
                     (get_or m4 "c" 0)))))"#,
    )
    .unwrap();

    let args = [Value::Int(5)];
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    for (idx, (uid, bal)) in [(10, 100), (20, 200), (30, 300)].into_iter().enumerate() {
        let step_out = f.step_cached(&args, &journal, &mut cache, &limits);
        assert_eq!(
            step_out.result.unwrap(),
            StepResult::Command {
                index: idx,
                command: Command {
                    name: "get_bal".to_string(),
                    args: vec![Value::Int(uid)],
                },
            }
        );
        let saved_cache = cache.to_text();
        assert!(
            saved_cache.contains("\"update_map\""),
            "expected update_map frame in IoCache snapshot: {saved_cache}"
        );
        cache = IoCache::from_text(&saved_cache).expect("valid mid-update IoCache snapshot");
        journal.push("get_bal", vec![Value::Int(uid)], Value::Int(bal));
    }

    let expected = Value::Int((5 + 210 + 100) + (10 + 300) + (5 + 200));
    let resumed_done = f.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        resumed_done.result.unwrap(),
        StepResult::Done(expected.clone())
    );

    let cold_replay = f.step(&args, &journal, &limits);
    assert_eq!(cold_replay.result.unwrap(), StepResult::Done(expected));
    assert!(
        resumed_done.fuel_used * 3 < cold_replay.fuel_used,
        "expected O(1) cached resume fuel ({}) to be < 1/3 of cold replay fuel ({})",
        resumed_done.fuel_used,
        cold_replay.fuel_used
    );
}

#[cfg(feature = "pipe")]
#[test]
fn pipe_step_and_snapshot_handles_apply_func_step_func_terminals_journal_replay_and_cache_snapshots(
) {
    use crate::{declare, CompiledFn, Limits, PipeHead, PipeStage, PipeTerminal, PipeVal};

    let dialect = Dialect::new()
        .command(CommandSig::new(
            "fetch_score",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "emit_audit",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Bool),
        ))
        .pipe_source(CommandSig::new(
            "stream_ids",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        ));

    // 1. Artifact round-trip of a function using Dialect::pipe_source (`Op::LoadPipeSource` + `:pipe_sources`),
    // plus CompiledFn::apply_func and CompiledFn::step_func on captured closures.
    let f = declare_with(
        &dialect,
        "stream_pipeline",
        r#"(fn ^(io _) [^text topic ^int factor ^int floor]
             (let [src (stream_ids topic)
                   iter_p (pipe/iterate 1 (fn [x] (+ x factor)))
                   unfold_p (pipe/unfold 0 (fn [s] (if (< s 3) (some [(* s factor) (+ s 1)]) nil)))
                   merged (pipe/merge (cons src (cons (pipe/take iter_p 3) (cons unfold_p (cons (pipe/empty) (cons (pipe/once 99) '()))))))
                   filtered (pipe/filter merged (fn [x] (>= x floor)))
                   mapped (pipe/map filtered (fn [x] (* x factor)))
                   evaled (pipe/eval_map mapped (fn ^(io _) [x] (+ (! (fetch_score x)) factor)))
                   scanned (pipe/scan evaled 0 (fn [acc x] (+ acc x)))
                   timed (pipe/delay_by (pipe/timeout (pipe/debounce (pipe/throttle scanned 5) 10) 100) 1)
                   count_res (! (pipe/for_each timed (fn ^(io _) [v] (! (emit_audit v)))))
                   [sum cnt] (! (pipe/fold (pipe/from_list '(10 20 30))
                                           [0 0]
                                           (fn [acc x] (let [[s c] acc] [(+ s (* x factor)) (+ c 1)]))))]
               (+ count_res (+ sum cnt))))"#,
    )
    .expect("declare stream_pipeline");

    let artifact_text = f.to_artifact_text();
    assert!(artifact_text.contains(":pipe_sources"));
    assert!(artifact_text.contains("\"load_pipe_source\""));
    let f = CompiledFn::from_artifact_text(&artifact_text).expect("restore pipe artifact");
    assert_eq!(f.signature().to_string(), "(text, int, int) -> (io int)");

    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let args = [Value::text("orders"), Value::Int(2), Value::Int(5)];
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    // First step yields PipeTerminal::ForEach
    let step0 = f.step_cached(&args, &journal, &mut cache, &limits);
    let StepResult::Pipe {
        index: 0,
        terminal: term0,
    } = step0.result.expect("step0 ok")
    else {
        panic!("expected StepResult::Pipe at index 0");
    };

    // Inspect the PipeTerminal & PipeVal tree and invoke captured closures via apply_func and step_func!
    let PipeTerminal::ForEach { pipe, action } = &term0 else {
        panic!("expected PipeTerminal::ForEach");
    };
    // Test step_func on the captured `^(io _)` action closure: `(fn ^(io _) [v] (! (emit_audit v)))`
    let mut sub_journal = Journal::new();
    let sub_step0 = f.step_func(action, &[Value::Int(42)], &sub_journal, &limits);
    assert_eq!(
        sub_step0.result.unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "emit_audit".to_string(),
                args: vec![Value::Int(42)],
            },
        }
    );
    sub_journal.push("emit_audit", vec![Value::Int(42)], Value::Bool(true));
    let sub_step1 = f.step_func(action, &[Value::Int(42)], &sub_journal, &limits);
    assert_eq!(
        sub_step1.result.unwrap(),
        StepResult::Done(Value::Bool(true))
    );

    // Walk the stages `Filter -> Map -> EvalMap -> Scan -> Throttle -> Debounce -> Timeout -> DelayBy` to test apply_func & step_func
    let stages: Vec<&PipeStage> = pipe.stages().collect();
    let [filter, map, eval_map, scan, timed @ ..] = stages.as_slice() else {
        panic!("expected at least 4 stages, got {stages:?}");
    };
    assert_eq!(
        timed,
        [
            &PipeStage::Throttle { ms: 5 },
            &PipeStage::Debounce { ms: 10 },
            &PipeStage::Timeout { ms: 100 },
            &PipeStage::DelayBy { ms: 1 },
        ]
    );
    let PipeStage::Filter(filter_fn) = filter else {
        panic!("expected Filter");
    };
    let PipeStage::Map(map_fn) = map else {
        panic!("expected Map");
    };
    let PipeStage::EvalMap(eval_fn) = eval_map else {
        panic!("expected EvalMap");
    };
    let PipeStage::Scan {
        init: scan_init,
        step: scan_step,
    } = scan
    else {
        panic!("expected Scan");
    };
    assert_eq!(*scan_init, Value::Int(0));
    let scan_out = f.apply_func(
        scan_step,
        &[Value::Int(10), Value::Int(7)],
        &Limits::unbounded(DEFAULT_FUEL),
    );
    assert_eq!(scan_out.result.unwrap(), Value::Int(17));

    // Test step_func on `eval_map` closure which captured `factor = 2`
    let mut eval_journal = Journal::new();
    let eval_s0 = f.step_func(eval_fn, &[Value::Int(15)], &eval_journal, &limits);
    assert_eq!(
        eval_s0.result.unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "fetch_score".to_string(),
                args: vec![Value::Int(15)],
            },
        }
    );
    eval_journal.push("fetch_score", vec![Value::Int(15)], Value::Int(100));
    let eval_s1 = f.step_func(eval_fn, &[Value::Int(15)], &eval_journal, &limits);
    assert_eq!(eval_s1.result.unwrap(), StepResult::Done(Value::Int(102)));

    // Test apply_func on `map` closure which captured `factor = 2`: `(* x factor)`
    let map_out = f.apply_func(map_fn, &[Value::Int(21)], &Limits::unbounded(DEFAULT_FUEL));
    assert_eq!(map_out.result.unwrap(), Value::Int(42));

    // Test apply_func on `filter` closure which captured `floor = 5`: `(>= x floor)`
    assert_eq!(
        f.apply_func(
            filter_fn,
            &[Value::Int(4)],
            &Limits::unbounded(DEFAULT_FUEL)
        )
        .result
        .unwrap(),
        Value::Bool(false)
    );
    assert_eq!(
        f.apply_func(
            filter_fn,
            &[Value::Int(5)],
            &Limits::unbounded(DEFAULT_FUEL)
        )
        .result
        .unwrap(),
        Value::Bool(true)
    );
    let PipeHead::Merge(branches) = pipe.head() else {
        panic!("expected Merge");
    };
    assert_eq!(branches.len(), 5);
    assert_eq!(
        branches[0].as_ref(),
        &PipeVal::new(PipeHead::Source {
            name: Arc::from("stream_ids"),
            args: vec![Value::text("orders")],
        })
    );

    // 2. Round-trip IoCache::to_text / from_text while suspended at PipeTerminal::ForEach
    // (including local variables on the suspended VM frame holding PipeVal!)
    let saved_cache0 = cache.to_text();
    let mut restored_cache = IoCache::from_text(&saved_cache0).expect("valid pipe IoCache");

    // Re-stepping without a new journal entry returns the cached StepResult::Pipe in O(1)
    let cached_repeat = f.step_cached(&args, &journal, &mut restored_cache, &limits);
    assert_eq!(cached_repeat.fuel_used, 0);
    assert_eq!(
        cached_repeat.result.unwrap(),
        StepResult::Pipe {
            index: 0,
            terminal: term0.clone(),
        }
    );

    // Record terminal result in Journal using to_journal_command() and verify Journal text round-trip
    let jcmd0 = term0.to_journal_command();
    assert_eq!(jcmd0.name, "pipe/for_each");
    journal.push(jcmd0.name.clone(), jcmd0.args.clone(), Value::Int(4));
    let journal_text = journal.to_text();
    journal = Journal::from_text(&journal_text).expect("journal with pipe entry parses");

    // Resume from restored_cache to reach second terminal (PipeTerminal::Fold with tuple accumulator)
    let step1 = f.step_cached(&args, &journal, &mut restored_cache, &limits);
    let StepResult::Pipe {
        index: 1,
        terminal: term1,
    } = step1.result.expect("step1 ok")
    else {
        panic!("expected StepResult::Pipe at index 1");
    };
    let PipeTerminal::Fold {
        init: fold_init,
        step: fold_step,
        ..
    } = &term1
    else {
        panic!("expected PipeTerminal::Fold");
    };
    assert_eq!(*fold_init, Value::tuple(vec![Value::Int(0), Value::Int(0)]));
    // Test apply_func on tuple-destructuring fold closure: `(fn [[s c] x] [(+ s (* x factor)) (+ c 1)])`
    let fold_elem_out = f.apply_func(
        fold_step,
        &[
            Value::tuple(vec![Value::Int(20), Value::Int(1)]),
            Value::Int(20),
        ],
        &Limits::unbounded(DEFAULT_FUEL),
    );
    assert_eq!(
        fold_elem_out.result.unwrap(),
        Value::tuple(vec![Value::Int(60), Value::Int(2)])
    );

    // Round-trip IoCache at second pipe terminal
    let saved_cache1 = restored_cache.to_text();
    let mut restored_cache1 = IoCache::from_text(&saved_cache1).expect("valid pipe IoCache 1");

    // Verify ResultType check on replay: wrong result shape for tuple fold fails with CallError::ResultType
    let jcmd1 = term1.to_journal_command();
    assert_eq!(jcmd1.name, "pipe/fold");
    let mut bad_type_journal = journal.clone();
    bad_type_journal.push(jcmd1.name.clone(), jcmd1.args.clone(), Value::Int(999));
    assert_eq!(
        f.step(&args, &bad_type_journal, &limits).result,
        Err(CallError::ResultType {
            index: 1,
            command: "pipe/fold".to_string(),
        })
    );

    // Push valid tuple result `[120 3]` and complete in O(1)
    journal.push(
        jcmd1.name,
        jcmd1.args,
        Value::tuple(vec![Value::Int(120), Value::Int(3)]),
    );
    let step2 = f.step_cached(&args, &journal, &mut restored_cache1, &limits);
    assert_eq!(step2.result.unwrap(), StepResult::Done(Value::Int(127)));

    // Cold O(1) journal replay via f.step verifies both terminal descriptors and returns 127 without re-running streams
    let cold = f.step(&args, &journal, &limits);
    assert_eq!(cold.result.unwrap(), StepResult::Done(Value::Int(127)));

    // If arguments (and thus captured `factor` in closures) diverge from the journal, replay returns CallError::Journal
    let diverged_args = [Value::text("orders"), Value::Int(3), Value::Int(5)];
    assert!(matches!(
        f.step(&diverged_args, &journal, &limits).result,
        Err(CallError::Journal { index: 0, .. })
    ));

    // 3. Verify remaining PipeVal stages (filter_map, flat_map, drop, take_while, chunks, chunks_timeout, zip, enumerate)
    // and terminals (collect, first, count) + step_batch yielding BatchStepResult::Pipes
    let f_batch = declare(
        "batch_pipes",
        r#"(fn ^(io _) [^int n]
             (let [p1 (pipe/from_list '(1 2 3 4))
                   p2 (pipe/filter_map p1 (fn [x] (if (> x 1) (some (* x 10)) nil)))
                   p3 (pipe/flat_map p2 (fn [x] (pipe/once x)))
                   p4 (pipe/take_while (pipe/drop p3 1) (fn [x] (< x 100)))
                   p5 (pipe/chunks_timeout (pipe/chunks p4 2) 1 50)
                   p6 (pipe/enumerate (pipe/zip p1 p4))
                   pair (! (io/both (pipe/count p5) (pipe/count p6)))
                   items (! (pipe/collect p4))
                   first_opt (! (pipe/first p4))]
               (+ (fold + 0 pair)
                  (+ (fold + 0 items)
                     (match first_opt nil 0 (some v) (+ v n))))))"#,
    )
    .expect("declare batch_pipes");

    let mut b_journal = Journal::new();
    let b0 = f_batch.step_batch(&[Value::Int(5)], &b_journal, &limits);
    let BatchStepResult::Pipes(pipes) = b0.result.expect("batch step 0") else {
        panic!("expected BatchStepResult::Pipes");
    };
    assert_eq!(pipes.len(), 2);
    assert_eq!(pipes[0].index, 0);
    assert_eq!(pipes[1].index, 1);
    let cmd_p0 = pipes[0].terminal.to_journal_command();
    let cmd_p1 = pipes[1].terminal.to_journal_command();
    assert_eq!(cmd_p0.name, "pipe/count");
    assert_eq!(cmd_p1.name, "pipe/count");
    b_journal.push(cmd_p0.name, cmd_p0.args, Value::Int(1));
    b_journal.push(cmd_p1.name, cmd_p1.args, Value::Int(2));

    let b1 = f_batch.step_batch(&[Value::Int(5)], &b_journal, &limits);
    let BatchStepResult::Pipes(pipes1) = b1.result.expect("batch step 1") else {
        panic!("expected BatchStepResult::Pipes for collect");
    };
    assert_eq!(pipes1.len(), 1);
    assert_eq!(pipes1[0].index, 2);
    let cmd_p2 = pipes1[0].terminal.to_journal_command();
    assert_eq!(cmd_p2.name, "pipe/collect");
    b_journal.push(
        cmd_p2.name,
        cmd_p2.args,
        Value::list(vec![Value::Int(30), Value::Int(40)]),
    );

    let b2 = f_batch.step_batch(&[Value::Int(5)], &b_journal, &limits);
    let BatchStepResult::Pipes(pipes2) = b2.result.expect("batch step 2") else {
        panic!("expected BatchStepResult::Pipes for first");
    };
    assert_eq!(pipes2.len(), 1);
    assert_eq!(pipes2[0].index, 3);
    let cmd_p3 = pipes2[0].terminal.to_journal_command();
    assert_eq!(cmd_p3.name, "pipe/first");
    b_journal.push(cmd_p3.name, cmd_p3.args, Value::some(Value::Int(30)));

    let b3 = f_batch.step_batch(&[Value::Int(5)], &b_journal, &limits);
    assert_eq!(
        b3.result.expect("batch done"),
        BatchStepResult::Done(Value::Int(108))
    );

    // Also test IoCache snapshot when a `Value::Pipe` is live in a VM frame across a regular command await!
    let f_live_pipe = declare_with(
        &dialect,
        "live_pipe_in_frame",
        r#"(fn ^(io _) [^text topic]
             (let [p (pipe/map (stream_ids topic) (fn [x] (+ x 1)))
                   score (! (fetch_score 10))
                   items (! (pipe/collect (pipe/take p score)))]
               (fold + 0 items)))"#,
    )
    .unwrap();
    let mut lp_journal = Journal::new();
    let mut lp_cache = IoCache::new();
    let lp0 = f_live_pipe.step_cached(&[Value::text("ev")], &lp_journal, &mut lp_cache, &limits);
    assert!(matches!(
        lp0.result,
        Ok(StepResult::Command { index: 0, .. })
    ));
    // Snapshot contains `p` (a `Value::Pipe` whose `PipeVal` is a `Source` head plus one `Map` stage) in VM frame locals!
    let lp_cache_text = lp_cache.to_text();
    assert!(lp_cache_text
        .contains("(pipe [\"pipes\" [[\"chain\" [\"source\" \"stream_ids\" [\"ev\"]] [[\"map\""));
    let mut lp_cache =
        IoCache::from_text(&lp_cache_text).expect("round-trip Value::Pipe in locals");
    lp_journal.push("fetch_score", vec![Value::Int(10)], Value::Int(2));
    let lp1 = f_live_pipe.step_cached(&[Value::text("ev")], &lp_journal, &mut lp_cache, &limits);
    let StepResult::Pipe {
        index: 1,
        terminal: lp_term,
    } = lp1
        .result
        .expect("expected StepResult::Pipe after resuming frame with Value::Pipe")
    else {
        panic!("expected StepResult::Pipe after resuming frame with Value::Pipe");
    };
    let lp_cmd = lp_term.to_journal_command();
    lp_journal.push(
        lp_cmd.name,
        lp_cmd.args,
        Value::list(vec![Value::Int(11), Value::Int(12)]),
    );
    let lp2 = f_live_pipe.step_cached(&[Value::text("ev")], &lp_journal, &mut lp_cache, &limits);
    assert_eq!(lp2.result.unwrap(), StepResult::Done(Value::Int(23)));
}

fn arb_scalar() -> impl Strategy<Value = Value> {
    prop_oneof![
        any::<i64>().prop_map(Value::Int),
        (-1e9f64..1e9f64)
            .prop_filter("finite", |x| x.is_finite())
            .prop_map(Value::Float),
        any::<bool>().prop_map(Value::Bool),
        Just(Value::Unit),
        "[a-zA-Z0-9 _\\-\"\\\\\n\t]{0,16}".prop_map(|s| Value::text(&s)),
    ]
}

fn arb_journal_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        arb_scalar(),
        Just(Value::nil()),
        arb_scalar().prop_map(Value::some),
    ];
    leaf.prop_recursive(2, 16, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::list),
            prop::collection::vec(inner.clone(), 2..4).prop_map(Value::tuple),
            prop::collection::btree_map(
                prop_oneof![
                    any::<i64>().prop_map(Key::Int),
                    any::<bool>().prop_map(Key::Bool),
                    "[a-z]{1,6}".prop_map(|s| Key::Text(Arc::from(s))),
                ],
                inner,
                0..4,
            )
            .prop_map(Value::map),
        ]
    })
}

proptest! {
    #[test]
    fn journal_step_is_deterministic(status in 100i64..600, url in "[a-z]{1,12}") {
        let dialect = post_dialect();
        let f = declare_with(
            &dialect,
            "notify",
            r#"(fn ^(io _) [url]
                 (io/then (post url "hi")
                          (fn [status] (io/done (= status 200)))))"#,
        )
        .unwrap();
        let mut journal = Journal::new();
        journal.push(
            "post",
            vec![Value::text(&url), Value::text("hi")],
            Value::Int(status),
        );
        let args = [Value::text(&url)];
        let limits = ChainLimits::unbounded(DEFAULT_FUEL);
        let a = f.step(&args, &journal, &limits);
        let b = f.step(&args, &journal, &limits);
        prop_assert_eq!(a.result, b.result);
        prop_assert_eq!(a.fuel_used, b.fuel_used);
    }

    #[test]
    fn journal_corpus_round_trips_all_value_shapes(
        entries in prop::collection::vec(
            ("[a-z_]{1,8}", prop::collection::vec(arb_journal_value(), 0..3), arb_journal_value()),
            0..4,
        )
    ) {
        let mut journal = Journal::new();
        for (cmd, args, res) in entries {
            journal.push(cmd, args, res);
        }
        let text = journal.to_text();
        let decoded = Journal::from_text(&text).expect("serialized journal must parse");
        prop_assert_eq!(journal, decoded);
    }
}

#[cfg(feature = "pipe")]
const COUNT_ARGS: [Value; 1] = [Value::Int(1)];

#[cfg(feature = "pipe")]
fn suspended_counting(pipe: crate::PipeVal) -> (crate::CompiledFn, IoCache, crate::PipeTerminal) {
    let f = declare_with(
        &Dialect::new(),
        "count",
        "(fn ^(io _) [n] (! (pipe/count (pipe/take (pipe/from_list '(1 2 3)) n))))",
    )
    .expect("declares");
    let mut cache = IoCache::new();
    let step = f.step_cached(
        &COUNT_ARGS,
        &Journal::new(),
        &mut cache,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    assert!(matches!(step.result, Ok(StepResult::Pipe { index: 0, .. })));
    let terminal = crate::PipeTerminal::Count(Arc::new(pipe));
    let snapshot = cache.snapshot.as_mut().expect("suspended");
    let cmd = terminal.to_journal_command();
    snapshot.pending_name = Arc::from(cmd.name);
    snapshot.pending_args = cmd.args;
    snapshot.pending_pipe = Some(terminal.clone());
    (f, cache, terminal)
}

#[cfg(feature = "pipe")]
fn resumed_from_saved_journal_and_cache(
    f: &crate::CompiledFn,
    args: &[Value],
    cache: &IoCache,
    terminal: &crate::PipeTerminal,
    result: Value,
) -> (Result<StepResult, CallError>, Result<StepResult, CallError>) {
    let mut restored = IoCache::from_text(&cache.to_text()).expect("snapshot restores");
    let pending = restored
        .snapshot
        .as_ref()
        .and_then(|s| s.pending_pipe.as_ref())
        .map(crate::PipeTerminal::to_journal_command);
    let cmd = terminal.to_journal_command();
    assert_eq!(pending.as_ref(), Some(&cmd));
    let mut journal = Journal::new();
    journal.push(cmd.name, cmd.args, result);
    let restored_journal = Journal::from_text(&journal.to_text()).expect("journal restores");
    assert_eq!(restored_journal, journal);
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let from_cache = f.step_cached(args, &restored_journal, &mut restored, &limits);
    let from_journal = f.step(args, &restored_journal, &limits);
    (from_cache.result, from_journal.result)
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_300_stage_pipe_when_snapshotted_mid_run_then_it_resumes_from_the_journal_and_the_cache()
{
    let f = declare_with(
        &Dialect::new(),
        "zipped",
        "(fn ^(io _) [s] (let [grow (fn [p] (fold (fn [c q] (pipe/map q (fn [x] (+ x 1)))) p (chars s)))] (! (pipe/count (pipe/zip (grow (pipe/from_list '(0 1))) (grow (pipe/from_list '(10 20))))))))",
    )
    .expect("declares");
    let args = [Value::text(&"a".repeat(150))];
    let mut cache = IoCache::new();
    let step = f.step_cached(
        &args,
        &Journal::new(),
        &mut cache,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    let Ok(StepResult::Pipe { terminal, .. }) = step.result else {
        panic!("expected a pipe terminal, got {:?}", step.result);
    };
    let crate::PipeTerminal::Count(pipe) = &terminal else {
        panic!("expected pipe/count");
    };
    let crate::PipeHead::Zip(a, b) = pipe.head() else {
        panic!("expected a zip head");
    };
    assert_eq!(a.stage_count() + b.stage_count(), 300);
    let (from_cache, from_journal) =
        resumed_from_saved_journal_and_cache(&f, &args, &cache, &terminal, Value::Int(2));
    assert_eq!(from_cache, Ok(StepResult::Done(Value::Int(2))));
    assert_eq!(from_journal, Ok(StepResult::Done(Value::Int(2))));
}

#[cfg(feature = "pipe")]
fn reverse_func() -> crate::value::Func {
    crate::value::Func(crate::value::Callable::Builtin(
        crate::builtins::Builtin::Reverse,
    ))
}

#[cfg(feature = "pipe")]
fn from_list_123() -> crate::PipeVal {
    crate::PipeVal::new(crate::PipeHead::FromList(crate::ListVal::new(vec![
        Value::Int(1),
        Value::Int(2),
        Value::Int(3),
    ])))
}

#[cfg(feature = "pipe")]
fn linear_plan_of_300_stages() -> String {
    (0..300)
        .map(|n| match n {
            75 | 150 | 225 => 'k',
            200 => 'd',
            n if n % 3 == 0 => 'f',
            _ => 'm',
        })
        .collect()
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_300_stage_pipe_when_snapshotted_as_one_linear_run_then_it_resumes_from_the_journal_and_the_cache(
) {
    use crate::PipeStage;
    let f = declare_with(
        &Dialect::new(),
        "linear",
        r"(fn ^(io _) [s] (! (pipe/count (fold (fn [c q] (if (= c \k) (pipe/take q 100) (if (= c \d) (pipe/drop q 0) (if (= c \f) (pipe/filter q (fn [x] (> x -1))) (pipe/map q (fn [x] (+ x 1))))))) (pipe/from_list '(0 1)) (chars s)))))",
    )
    .expect("declares");
    let args = [Value::text(&linear_plan_of_300_stages())];
    let mut cache = IoCache::new();
    let step = f.step_cached(
        &args,
        &Journal::new(),
        &mut cache,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    let Ok(StepResult::Pipe { terminal, .. }) = step.result else {
        panic!("expected a pipe terminal, got {:?}", step.result);
    };
    let crate::PipeTerminal::Count(pipe) = &terminal else {
        panic!("expected pipe/count");
    };
    assert!(matches!(pipe.head(), crate::PipeHead::FromList(_)));
    assert_eq!(pipe.stage_count(), 300);
    let splitters = pipe
        .stages()
        .filter(|s| matches!(s, PipeStage::Take(100) | PipeStage::Drop(0)))
        .count();
    assert_eq!(splitters, 4);
    assert!(
        pipe.expanded_operators() < 16,
        "expanded_operators {} is not well under 16",
        pipe.expanded_operators()
    );
    let (from_cache, from_journal) =
        resumed_from_saved_journal_and_cache(&f, &args, &cache, &terminal, Value::Int(2));
    assert_eq!(from_cache, Ok(StepResult::Done(Value::Int(2))));
    assert_eq!(from_journal, Ok(StepResult::Done(Value::Int(2))));
}

#[cfg(feature = "pipe")]
fn take_stages_snapshot(stages: i64) -> (IoCache, crate::PipeTerminal, String, String) {
    let pipe = (0..stages).fold(from_list_123(), |p, n| p.append(crate::PipeStage::Take(n)));
    let (_, cache, terminal) = suspended_counting(pipe);
    let head = "[\"from_list\" [1 2 3]]".to_string();
    let nested = (0..stages).fold(head.clone(), |inner, n| format!("[\"take\" {inner} {n}]"));
    let flat_stages: Vec<String> = (0..stages).map(|n| format!("[\"take\" {n}]")).collect();
    let flat = format!(
        "[\"pipes\" [[\"chain\" {head} [{}]]] 0]",
        flat_stages.join(" ")
    );
    (cache, terminal, nested, flat)
}

#[cfg(feature = "pipe")]
#[test]
fn given_adr009_nested_encoding_when_decoded_then_flat() {
    let (cache, terminal, nested, flat) = take_stages_snapshot(10);
    let flat_text = cache.to_text();
    assert!(flat_text.contains(&flat), "expected {flat} in {flat_text}");
    let nested_text = flat_text.replace(&flat, &nested);
    let decoded = IoCache::from_text(&nested_text).expect("nested form decodes");
    let pending = decoded
        .snapshot
        .as_ref()
        .and_then(|s| s.pending_pipe.clone());
    assert_eq!(pending, Some(terminal));
    assert_eq!(decoded.to_text(), flat_text);
}

#[cfg(feature = "pipe")]
#[test]
fn given_adr009_nested_encoding_deeper_than_the_nesting_cap_when_decoded_then_it_is_too_deep() {
    let (cache, _, nested, flat) = take_stages_snapshot(150);
    let nested_text = cache.to_text().replace(&flat, &nested);
    assert_eq!(
        IoCache::from_text(&nested_text).err(),
        Some(crate::ArtifactError::TooDeep)
    );
}

#[cfg(feature = "pipe")]
fn take_pipe(stages: usize) -> crate::PipeVal {
    (0..stages as i64).fold(from_list_123(), |p, n| p.append(crate::PipeStage::Take(n)))
}

#[cfg(feature = "pipe")]
fn snapshot_text_pending(terminal_pipe: crate::PipeVal) -> String {
    let (_, cache, _) = suspended_counting(terminal_pipe);
    cache.to_text()
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_snapshot_pending_300_take_stages_when_decoded_then_it_restores() {
    let pipe = take_pipe(300);
    assert_eq!(pipe.expanded_operators(), 301);
    let text = snapshot_text_pending(pipe.clone());
    let restored = IoCache::from_text(&text).expect("300 take stages decode");
    let pending = restored.snapshot.and_then(|s| s.pending_pipe);
    assert_eq!(pending, Some(crate::PipeTerminal::Count(Arc::new(pipe))));
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_snapshot_pending_a_10000_stage_map_pipe_when_decoded_then_the_fused_run_is_within_the_cap(
) {
    let pipe = (0..10_000).fold(from_list_123(), |p, _| {
        p.append(crate::PipeStage::Map(reverse_func()))
    });
    assert_eq!(pipe.expanded_operators(), 2);
    let text = snapshot_text_pending(pipe.clone());
    let limits = crate::SourceLimits {
        max_bytes: text.len(),
        ..crate::SourceLimits::default()
    };
    let restored = IoCache::from_text_with(&text, limits).expect("a fused map run decodes");
    let pending = restored.snapshot.and_then(|s| s.pending_pipe);
    assert_eq!(pending, Some(crate::PipeTerminal::Count(Arc::new(pipe))));
}

#[cfg(feature = "pipe")]
#[test]
fn given_stricter_source_limits_max_pipe_operators_when_decoded_then_pipe_past_cap_is_refused() {
    let pipe4 = take_pipe(3);
    let pipe5 = take_pipe(4);
    assert_eq!(pipe4.expanded_operators(), 4);
    assert_eq!(pipe5.expanded_operators(), 5);
    let limits = crate::SourceLimits {
        max_pipe_operators: 4,
        ..crate::SourceLimits::default()
    };
    let text4 = snapshot_text_pending(pipe4.clone());
    let restored = IoCache::from_text_with(&text4, limits).expect("4 operators decode");
    assert_eq!(
        restored.snapshot.and_then(|s| s.pending_pipe),
        Some(crate::PipeTerminal::Count(Arc::new(pipe4)))
    );

    let text5 = snapshot_text_pending(pipe5);
    let err = IoCache::from_text_with(&text5, limits).expect_err("5 operators refused");
    assert!(
        matches!(&err, crate::ArtifactError::InvalidFormat(msg) if msg.contains("at most 4 operators")),
        "expected operator cap error, got {err:?}"
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_looser_source_limits_max_pipe_operators_when_decoded_then_pipe_above_default_is_allowed() {
    let pipe = merge_of_one_shared_input_nested(14);
    assert!(pipe.expanded_operators() > crate::DEFAULT_MAX_PIPE_OPERATORS);
    let text = snapshot_text_pending(pipe.clone());
    let default_err = IoCache::from_text(&text).expect_err("default cap refuses");
    assert!(
        matches!(&default_err, crate::ArtifactError::InvalidFormat(msg) if msg.contains(&operator_cap_message())),
        "expected default operator cap, got {default_err:?}"
    );
    let looser = crate::SourceLimits {
        max_pipe_operators: pipe.expanded_operators(),
        ..crate::SourceLimits::default()
    };
    let restored = IoCache::from_text_with(&text, looser).expect("looser cap decodes");
    assert_eq!(
        restored.snapshot.and_then(|s| s.pending_pipe),
        Some(crate::PipeTerminal::Count(Arc::new(pipe)))
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_stages_on_both_sides_of_merge_and_zip_when_round_tripped_then_each_run_is_one_node_naming_earlier_inputs(
) {
    use crate::{PipeHead, PipeStage, PipeVal};
    let left = from_list_123()
        .append(PipeStage::Take(1))
        .append(PipeStage::Map(reverse_func()));
    let right = PipeVal::new(PipeHead::Once(Value::Int(2))).append(PipeStage::Drop(0));
    let merged = PipeVal::new(PipeHead::Merge(vec![Arc::new(left), Arc::new(right)]))
        .append(PipeStage::Chunks(2))
        .append(PipeStage::Enumerate);
    let other = PipeVal::new(PipeHead::Empty).append(PipeStage::Throttle { ms: 5 });
    let pipe = PipeVal::new(PipeHead::Zip(Arc::new(merged), Arc::new(other)))
        .append(PipeStage::Take(5))
        .append(PipeStage::Filter(reverse_func()));
    let (f, cache, terminal) = suspended_counting(pipe);
    let text = cache.to_text();
    for run in [
        "[\"pipes\" [[\"chain\" [\"from_list\" [1 2 3]] [[\"take\" 1] [\"map\" ",
        "[\"chain\" [\"once\" 2] [[\"drop\" 0]]] [\"chain\" [\"merge\" [0 1]] [[\"chunks\" 2] [\"enumerate\"]]] [\"chain\" [\"empty\"] [[\"throttle\" 5]]] [\"chain\" [\"zip\" 2 3] [[\"take\" 5] [\"filter\" ",
        "]]]] 4]",
    ] {
        assert!(text.contains(run), "expected {run} in {text}");
    }
    let journal_pipe = terminal.to_journal_command().args[0].clone();
    let Value::Tuple(table) = &journal_pipe else {
        panic!("expected a tuple, got {journal_pipe:?}");
    };
    assert_eq!(table[0], Value::text("pipes"));
    assert_eq!(table[2], Value::Int(4));
    let Value::List(nodes) = &table[1] else {
        panic!("expected a node list, got {:?}", table[1]);
    };
    let Some(Value::Tuple(root)) = nodes.as_slice().get(4) else {
        panic!("expected five nodes, got {nodes:?}");
    };
    assert_eq!(root[0], Value::text("chain"));
    assert_eq!(
        root[1],
        Value::tuple(vec![Value::text("zip"), Value::Int(2), Value::Int(3)])
    );
    assert!(matches!(&root[2], Value::List(l) if l.as_slice().len() == 2));
    let (from_cache, _) =
        resumed_from_saved_journal_and_cache(&f, &COUNT_ARGS, &cache, &terminal, Value::Int(3));
    assert_eq!(from_cache, Ok(StepResult::Done(Value::Int(3))));
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_snapshot_pending_nested_merge_and_zip_over_fused_runs_when_decoded_then_depth_is_unchanged(
) {
    use crate::{PipeHead, PipeStage, PipeVal};
    let map = || PipeStage::Map(reverse_func());
    let prefix = from_list_123().append(PipeStage::Take(1)).append(map());
    let left = Arc::new(prefix.append(map()).append(PipeStage::Drop(0)));
    let right = prefix.append(PipeStage::Chunks(2));
    let merged = PipeVal::new(PipeHead::Merge(vec![
        Arc::clone(&left),
        Arc::new(right),
        Arc::clone(&left),
    ]))
    .append(map())
    .append(PipeStage::Enumerate);
    let pipe = PipeVal::new(PipeHead::Zip(Arc::new(merged), left))
        .append(PipeStage::Take(5))
        .append(map())
        .append(PipeStage::Filter(reverse_func()));
    let expected_operators = pipe.expanded_operators();
    let text = snapshot_text_pending(pipe.clone());
    let restored = IoCache::from_text(&text).expect("decodes");
    let Some(crate::PipeTerminal::Count(decoded)) = restored.snapshot.and_then(|s| s.pending_pipe)
    else {
        panic!("expected a pending pipe/count");
    };
    assert_eq!(*decoded, pipe);
    assert_eq!(decoded.expanded_operators(), expected_operators);
    let PipeHead::Zip(decoded_merge, decoded_left) = decoded.head() else {
        panic!("expected a zip head");
    };
    assert_eq!(decoded_left.expanded_operators(), 4);
    assert!(decoded_merge.expanded_operators() > decoded_left.expanded_operators());
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_10000_stage_map_pipe_when_built_stepped_encoded_decoded_and_dropped_on_a_2_mib_thread_then_nothing_refuses_or_overflows(
) {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let f = declare_with(
                &Dialect::new(),
                "mapped",
                "(fn ^(io _) [s] (let [p (fold (fn [c p] (pipe/map p (fn [x] (+ x 1)))) (pipe/from_list '(0)) (chars s))] (! (pipe/count p))))",
            )
            .expect("declares");
            let args = [Value::text(&"a".repeat(10_000))];
            let mut cache = IoCache::new();
            let limits = ChainLimits::unbounded(10_000_000);
            let step = f.step_cached(&args, &Journal::new(), &mut cache, &limits);
            let Ok(StepResult::Pipe { terminal, .. }) = step.result else {
                panic!("expected a pending pipe, got {:?}", step.result);
            };
            let crate::PipeTerminal::Count(pipe) = &terminal else {
                panic!("expected pipe/count, got {terminal:?}");
            };
            assert_eq!(pipe.stage_count(), 10_000);
            assert_eq!(pipe.expanded_operators(), 2);
            let sized = |text: &str| crate::SourceLimits {
                max_bytes: text.len(),
                ..crate::SourceLimits::default()
            };
            let snapshot_text = cache.to_text();
            let restored = IoCache::from_text_with(&snapshot_text, sized(&snapshot_text))
                .expect("the snapshot decodes");
            let Some(crate::PipeTerminal::Count(decoded)) =
                restored.snapshot.as_ref().and_then(|s| s.pending_pipe.clone())
            else {
                panic!("expected a pending pipe/count after decoding");
            };
            assert_eq!(&decoded, pipe);
            assert_eq!(decoded.expanded_operators(), 2);
            let cmd = terminal.to_journal_command();
            let Value::Tuple(table) = &cmd.args[0] else {
                panic!("expected a pipe node table, got {:?}", cmd.args[0]);
            };
            assert_eq!(table[0], Value::text("pipes"));
            assert_eq!(table[2], Value::Int(0));
            let Value::List(nodes) = &table[1] else {
                panic!("expected a node list, got {:?}", table[1]);
            };
            let [Value::Tuple(chain)] = nodes.as_slice() else {
                panic!("expected one chain node, got {nodes:?}");
            };
            assert_eq!(chain[0], Value::text("chain"));
            assert!(matches!(&chain[2], Value::List(l) if l.as_slice().len() == 10_000));
            let mut journal = Journal::new();
            journal.push(cmd.name, cmd.args, Value::Int(1));
            let journal_text = journal.to_text();
            let decoded_journal = Journal::from_text_with(&journal_text, sized(&journal_text))
                .expect("the journal decodes");
            assert_eq!(decoded_journal, journal);
            drop((f, cache, restored, decoded, terminal, journal, decoded_journal));
        })
        .expect("spawns")
        .join()
        .expect("no refusal or stack overflow on a 2 MiB thread");
}

#[cfg(feature = "pipe")]
fn suspended_on_combinators_nested_by_fold(
    init: &str,
    combinator: &str,
    levels: usize,
) -> (crate::CompiledFn, [Value; 1], IoCache, crate::PipeTerminal) {
    let f = declare_with(
        &Dialect::new(),
        "nested",
        &format!(
            "(fn ^(io _) [s] (! (pipe/count (fold (fn [c q] {combinator}) {init} (chars s)))))"
        ),
    )
    .expect("declares");
    let args = [Value::text(&"a".repeat(levels))];
    let mut cache = IoCache::new();
    let step = f.step_cached(
        &args,
        &Journal::new(),
        &mut cache,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    let Ok(StepResult::Pipe { terminal, .. }) = step.result else {
        panic!("the builtins refuse {levels} levels: {:?}", step.result);
    };
    (f, args, cache, terminal)
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_of_200_nested_merges_when_snapshotted_mid_run_then_it_resumes_from_the_journal_and_the_cache(
) {
    let (f, args, cache, terminal) = suspended_on_combinators_nested_by_fold(
        "(pipe/from_list '(0 1))",
        "(pipe/merge (cons q '()))",
        200,
    );
    let crate::PipeTerminal::Count(pipe) = &terminal else {
        panic!("expected pipe/count");
    };
    assert_eq!(pipe.expanded_operators(), 201);
    let (from_cache, from_journal) =
        resumed_from_saved_journal_and_cache(&f, &args, &cache, &terminal, Value::Int(2));
    assert_eq!(from_cache, Ok(StepResult::Done(Value::Int(2))));
    assert_eq!(from_journal, Ok(StepResult::Done(Value::Int(2))));
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_of_200_nested_zips_projected_by_fst_when_snapshotted_mid_run_then_it_resumes_from_the_journal_and_the_cache(
) {
    let (f, args, cache, terminal) = suspended_on_combinators_nested_by_fold(
        "(pipe/take (pipe/from_list '(0 1)) 2)",
        "(pipe/map (pipe/zip q (pipe/once 0)) fst)",
        200,
    );
    let crate::PipeTerminal::Count(pipe) = &terminal else {
        panic!("expected pipe/count");
    };
    assert_eq!(pipe.expanded_operators(), 2 + 200 * 3);
    let (from_cache, from_journal) =
        resumed_from_saved_journal_and_cache(&f, &args, &cache, &terminal, Value::Int(1));
    assert_eq!(from_cache, Ok(StepResult::Done(Value::Int(1))));
    assert_eq!(from_journal, Ok(StepResult::Done(Value::Int(1))));
}

#[cfg(feature = "pipe")]
fn suspended_summing_shifted() -> (crate::CompiledFn, [Value; 1], IoCache, crate::PipeTerminal) {
    let f = declare_with(
        &Dialect::new(),
        "summed",
        "(fn ^(io _) [n] (! (pipe/fold (pipe/map (pipe/from_list '(1 2 3)) (fn [x] (+ x n))) 0 (fn [acc x] (+ acc x)))))",
    )
    .expect("declares");
    let args = [Value::Int(10)];
    let mut cache = IoCache::new();
    let step = f.step_cached(
        &args,
        &Journal::new(),
        &mut cache,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    let Ok(StepResult::Pipe { terminal, .. }) = step.result else {
        panic!("expected a pending pipe, got {:?}", step.result);
    };
    (f, args, cache, terminal)
}

#[cfg(feature = "pipe")]
fn assert_pending_command_rebuilt(restored: &IoCache, terminal: &crate::PipeTerminal) {
    let snapshot = restored.snapshot.as_ref().expect("suspended");
    let cmd = terminal.to_journal_command();
    assert_eq!(&*snapshot.pending_name, cmd.name.as_str());
    assert_eq!(snapshot.pending_args, cmd.args);
    let decoded = snapshot
        .pending_pipe
        .as_ref()
        .map(crate::PipeTerminal::to_journal_command);
    assert_eq!(decoded, Some(cmd));
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_snapshot_pending_on_a_pipe_terminal_when_written_then_the_pipe_table_appears_once_and_it_resumes_and_replays_as_before(
) {
    let (f, args, cache, terminal) = suspended_summing_shifted();
    let snapshot = cache.to_text();
    assert_eq!(
        snapshot.matches("pipes").count(),
        1,
        "expected one pipe table in {snapshot}"
    );
    let restored = IoCache::from_text(&snapshot).expect("snapshot restores");
    assert_pending_command_rebuilt(&restored, &terminal);
    let (from_cache, from_journal) =
        resumed_from_saved_journal_and_cache(&f, &args, &cache, &terminal, Value::Int(36));
    assert_eq!(from_cache, Ok(StepResult::Done(Value::Int(36))));
    assert_eq!(from_journal, Ok(StepResult::Done(Value::Int(36))));
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_snapshot_pending_on_a_pipe_terminal_that_still_carries_its_command_when_decoded_then_the_command_is_rebuilt_from_the_pipe(
) {
    let (_, _, cache, terminal) = suspended_summing_shifted();
    let stale = cache.to_text().replacen(
        " :pending_pipe ",
        " :pending_name \"stale\" :pending_args [] :pending_pipe ",
        1,
    );
    let restored = IoCache::from_text(&stale).expect("snapshot restores");
    assert_pending_command_rebuilt(&restored, &terminal);
}

#[cfg(feature = "pipe")]
fn suspended_on_derived_command(
    dialect: &Dialect,
    source: &str,
    args: &[Value],
) -> (crate::CompiledFn, IoCache, crate::PipeTerminal) {
    let f = declare_with(dialect, "derived", source).expect("declares");
    let mut cache = IoCache::new();
    let step = f.step_cached(
        args,
        &Journal::new(),
        &mut cache,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    let Ok(StepResult::Pipe { terminal, .. }) = step.result else {
        panic!("expected a pending pipe, got {:?}", step.result);
    };
    (f, cache, terminal)
}

#[cfg(feature = "pipe")]
fn assert_derived_command_restores_and_resumes(
    dialect: &Dialect,
    source: &str,
    args: &[Value],
    result: Value,
    done: Value,
) -> String {
    let (f, cache, terminal) = suspended_on_derived_command(dialect, source, args);
    let text = cache.to_text();
    let restored = IoCache::from_text(&text).expect("snapshot restores");
    assert_pending_command_rebuilt(&restored, &terminal);
    let (from_cache, from_journal) =
        resumed_from_saved_journal_and_cache(&f, args, &cache, &terminal, result.clone());
    assert_eq!(from_cache, from_journal);
    assert_eq!(from_journal, Ok(StepResult::Done(done)));
    text
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_snapshot_paused_on_collect_over_zip_and_flat_map_with_a_closure_capturing_a_pipe_when_decoded_then_its_command_is_rebuilt_and_it_resumes_as_replay(
) {
    let pair = |a, b| Value::tuple(vec![Value::Int(a), Value::Int(b)]);
    assert_derived_command_restores_and_resumes(
        &Dialect::new(),
        "(fn ^(io _) [n] (let [q (pipe/from_list '(7 8 9))] (fold (fn [t acc] (let [[a b] t] (+ acc (* a b)))) 0 (! (pipe/collect (pipe/zip (pipe/from_list '(1 2 3)) (pipe/flat_map (pipe/from_list (cons 1 (cons n '()))) (fn [x] (pipe/take q x)))))))))",
        &[Value::Int(2)],
        Value::list(vec![pair(1, 7), pair(2, 7), pair(3, 8)]),
        Value::Int(45),
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_snapshot_paused_on_first_over_a_merge_of_take_and_drop_of_one_shared_prefix_when_decoded_then_its_command_is_rebuilt_and_it_resumes_as_replay(
) {
    let text = assert_derived_command_restores_and_resumes(
        &Dialect::new(),
        "(fn ^(io _) [n] (let [p (pipe/map (pipe/from_list '(1 2 3)) (fn [x] (+ x n)))] (! (pipe/first (pipe/merge (cons (pipe/take p 1) (cons (pipe/drop p 1) '())))))))",
        &[Value::Int(10)],
        Value::some(Value::Int(11)),
        Value::some(Value::Int(11)),
    );
    assert!(
        text.contains("\"extend\""),
        "expected the shared prefix extended in {text}"
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_snapshot_paused_on_for_each_over_a_merge_of_a_host_source_and_iterate_with_scan_and_an_action_capturing_an_io_value_when_decoded_then_its_command_is_rebuilt_and_it_resumes_as_replay(
) {
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "emit_audit",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Bool),
        ))
        .pipe_source(CommandSig::new(
            "stream_ids",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        ));
    assert_derived_command_restores_and_resumes(
        &dialect,
        "(fn ^(io _) [^text topic] (let [audit (emit_audit 0) merged (pipe/merge (cons (stream_ids topic) (cons (pipe/take (pipe/iterate 1 (fn [x] (+ x 1))) 3) '()))) scanned (pipe/scan merged 0 (fn [acc x] (+ acc x)))] (! (pipe/for_each scanned (fn ^(io _) [v] (! audit))))))",
        &[Value::text("orders")],
        Value::Int(5),
        Value::Int(5),
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_snapshot_paused_on_fold_over_unfold_with_a_captured_negative_zero_when_decoded_then_its_command_is_rebuilt_and_it_resumes_as_replay(
) {
    let text = assert_derived_command_restores_and_resumes(
        &Dialect::new(),
        "(fn ^(io _) [n] (let [z -0.0] (! (pipe/fold (pipe/unfold 0 (fn [s] (if (< s n) (some [z (+ s 1)]) nil))) z (fn [acc x] (+ acc x))))))",
        &[Value::Int(2)],
        Value::Float(-0.0),
        Value::Float(-0.0),
    );
    let restored = IoCache::from_text(&text).expect("snapshot restores");
    assert_eq!(restored.to_text(), text);
}

#[cfg(not(feature = "pipe"))]
fn snapshot_text_with_pending(pending: &str) -> String {
    let f = declare_with(
        &post_dialect(),
        "notify",
        r#"(fn ^(io _) [url] (post url "hi"))"#,
    )
    .expect("declares");
    let mut cache = IoCache::new();
    let step = f.step_cached(
        &[Value::text("https://example.test")],
        &Journal::new(),
        &mut cache,
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    assert!(matches!(step.result, Ok(StepResult::Command { .. })));
    let text = cache.to_text();
    let start = text.find(" :pending_name ").expect("pending command");
    let end = text.find(" :conts ").expect("conts");
    format!("{}{pending}{}", &text[..start], &text[end..])
}

#[cfg(not(feature = "pipe"))]
#[test]
fn given_an_io_only_build_when_a_snapshot_paused_on_a_pipe_terminal_is_decoded_then_the_error_names_the_pipe_feature(
) {
    let text = snapshot_text_with_pending(
        r#" :pending_pipe ["count" ["pipes" [["chain" ["from_list" [1 2 3]] []]] 0]]"#,
    );
    let err = IoCache::from_text(&text).expect_err("an io-only build cannot restore a pipe");
    assert_eq!(
        err,
        crate::ArtifactError::InvalidFormat(
            "snapshot is paused on a pipe terminal; enable the `pipe` feature to restore it"
                .to_string()
        )
    );
}

#[cfg(not(feature = "pipe"))]
#[test]
fn given_an_io_only_build_when_a_snapshot_with_a_nil_pending_pipe_is_decoded_then_its_command_restores(
) {
    let text = snapshot_text_with_pending(
        r#" :pending_name "post" :pending_args ["https://example.test" "hi"] :pending_pipe nil"#,
    );
    let restored = IoCache::from_text(&text).expect("snapshot restores");
    let snapshot = restored.snapshot.expect("suspended");
    assert_eq!(&*snapshot.pending_name, "post");
    assert_eq!(
        snapshot.pending_args,
        vec![Value::text("https://example.test"), Value::text("hi")]
    );
}

#[cfg(feature = "pipe")]
fn merge_of_one_shared_input_nested(levels: usize) -> crate::PipeVal {
    (0..levels).fold(from_list_123(), |input, _| {
        let shared = Arc::new(input);
        crate::PipeVal::new(crate::PipeHead::Merge(vec![Arc::clone(&shared), shared]))
    })
}

#[cfg(feature = "pipe")]
fn snapshot_and_journal_text(pipe: crate::PipeVal) -> (String, String) {
    let (_, cache, terminal) = suspended_counting(pipe);
    let cmd = terminal.to_journal_command();
    let mut journal = Journal::new();
    journal.push(cmd.name, cmd.args, Value::Int(3));
    (cache.to_text(), journal.to_text())
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_merge_of_one_shared_input_nested_40_deep_when_encoded_then_the_text_is_linear_in_node_count_and_at_8_levels_decodes_shared(
) {
    const BYTES_PER_NODE: usize = 32;
    let (snapshot_base, journal_base) = snapshot_and_journal_text(from_list_123());
    for levels in [4, 8, 16, 40] {
        let (snapshot, journal) =
            snapshot_and_journal_text(merge_of_one_shared_input_nested(levels));
        for (what, text, base) in [
            ("snapshot", &snapshot, &snapshot_base),
            ("journal", &journal, &journal_base),
        ] {
            let bound = base.len() + levels * BYTES_PER_NODE;
            assert!(
                text.len() <= bound,
                "{what} text of {levels} levels is {} bytes, over the linear bound {bound}",
                text.len()
            );
        }
    }
    let pipe = merge_of_one_shared_input_nested(8);
    assert_eq!(pipe.expanded_operators(), (1usize << 9) - 1);
    let restored = IoCache::from_text(&snapshot_text_pending(pipe)).expect("decodes");
    let Some(crate::PipeTerminal::Count(decoded)) = restored.snapshot.and_then(|s| s.pending_pipe)
    else {
        panic!("expected a pending pipe/count");
    };
    assert_eq!(decoded.expanded_operators(), (1usize << 9) - 1);
    assert_merges_of_one_shared_input(&decoded, 8);
}

#[cfg(feature = "pipe")]
fn self_merges_nested_by_fold(levels: usize) -> Result<crate::PipeTerminal, crate::CallError> {
    let f = declare_with(
        &Dialect::new(),
        "self_merge",
        "(fn ^(io _) [s] (! (pipe/count (fold (fn [c q] (pipe/merge (cons q (cons q '())))) (pipe/from_list '(1 2 3)) (chars s)))))",
    )
    .expect("declares");
    let step = f.step(
        &[Value::text(&"a".repeat(levels))],
        &Journal::new(),
        &ChainLimits::unbounded(DEFAULT_FUEL),
    );
    match step.result? {
        StepResult::Pipe { terminal, .. } => Ok(terminal),
        other => panic!("expected a pipe terminal, got {other:?}"),
    }
}

#[cfg(feature = "pipe")]
fn operator_cap_message() -> String {
    format!("at most {} operators", crate::DEFAULT_MAX_PIPE_OPERATORS)
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_self_merge_nested_past_the_operator_cap_when_built_by_a_fold_then_the_builtin_refuses_it(
) {
    assert!(
        self_merges_nested_by_fold(8).is_ok(),
        "8 levels are under the cap"
    );
    let err = self_merges_nested_by_fold(40).expect_err("40 levels pass the operator cap");
    assert!(
        format!("{err:?}").contains(&operator_cap_message()),
        "expected the operator cap, got {err:?}"
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_self_merge_nested_past_the_operator_cap_when_its_table_is_decoded_then_it_is_refused() {
    let text = snapshot_text_pending(merge_of_one_shared_input_nested(40));
    let err = IoCache::from_text(&text).expect_err("decoding refuses the pipe");
    assert!(
        matches!(&err, crate::ArtifactError::InvalidFormat(msg) if msg.contains(&operator_cap_message())),
        "expected the operator cap, got {err:?}"
    );
}

#[cfg(feature = "pipe")]
const INSTANT: std::time::Duration = std::time::Duration::from_millis(100);

#[cfg(feature = "pipe")]
fn within_an_instant<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(f()));
    answer
        .recv_timeout(INSTANT)
        .unwrap_or_else(|_| panic!("{what} did not return within {INSTANT:?}"))
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_self_merge_nested_past_the_operator_cap_when_heap_bytes_is_read_then_it_returns_at_once()
{
    let pipe = Value::Pipe(crate::Pipe(Arc::new(merge_of_one_shared_input_nested(40))));
    let bytes = within_an_instant("heap_bytes", move || pipe.heap_bytes());
    assert!(bytes > 0);
}

#[cfg(feature = "pipe")]
#[test]
fn given_self_merges_built_apart_when_compared_then_equality_is_structural_and_at_once() {
    let leaf_124 = || {
        crate::PipeVal::new(crate::PipeHead::FromList(crate::ListVal::new(vec![
            Value::Int(1),
            Value::Int(2),
            Value::Int(4),
        ])))
    };
    for levels in [24, 40] {
        let (a, b) = (
            merge_of_one_shared_input_nested(levels),
            merge_of_one_shared_input_nested(levels),
        );
        let other = (0..levels).fold(leaf_124(), |input, _| {
            let shared = Arc::new(input);
            crate::PipeVal::new(crate::PipeHead::Merge(vec![Arc::clone(&shared), shared]))
        });
        let (same, differs) = within_an_instant("equality", move || (a == b, a == other));
        assert!(same, "{levels} levels built apart are equal");
        assert!(!differs, "{levels} levels over a different leaf differ");
    }
}

#[cfg(feature = "pipe")]
#[test]
fn given_1000_pipes_built_apart_that_each_extend_one_10000_stage_prefix_by_one_stage_when_encoded_then_the_work_follows_the_output(
) {
    use crate::value::{Callable, Func};
    let map = crate::PipeStage::Map(Func(Callable::Builtin(crate::builtins::Builtin::Reverse)));
    let prefix = (0..10_000).fold(from_list_123(), |p, _| p.append(map.clone()));
    let alone = snapshot_text_pending(prefix.append(crate::PipeStage::Enumerate));
    let merged = crate::PipeVal::new(crate::PipeHead::Merge(
        (0..1_000)
            .map(|_| Arc::new(prefix.append(crate::PipeStage::Enumerate)))
            .collect(),
    ));
    let start = std::time::Instant::now();
    let text = snapshot_text_pending(merged);
    let took = start.elapsed();
    assert!(
        took < std::time::Duration::from_millis(500),
        "encoding took {took:?}"
    );
    assert!(
        text.len() < alone.len() + 16 * 1_000,
        "{} bytes against {} for one pipe",
        text.len(),
        alone.len()
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_self_merge_when_debug_formatted_then_the_output_does_not_expand_shared_inputs() {
    let text = format!("{:?}", merge_of_one_shared_input_nested(12));
    assert!(text.len() < 1_000, "debug output is {} bytes", text.len());
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_self_merge_nested_70_deep_when_counted_then_operators_and_heap_bytes_saturate() {
    let pipe = merge_of_one_shared_input_nested(70);
    assert_eq!(pipe.expanded_operators(), usize::MAX);
    assert_eq!(
        Value::Pipe(crate::Pipe(Arc::new(pipe))).heap_bytes(),
        usize::MAX
    );
    assert_eq!(
        merge_of_one_shared_input_nested(8).expanded_operators(),
        (1 << 9) - 1
    );
}

#[cfg(feature = "pipe")]
fn assert_merges_of_one_shared_input(pipe: &crate::PipeVal, levels: usize) {
    let mut current = pipe;
    for level in 0..levels {
        let crate::PipeHead::Merge(inputs) = current.head() else {
            panic!("expected a merge at level {level}");
        };
        let [a, b] = inputs.as_slice() else {
            panic!("expected two inputs at level {level}");
        };
        assert!(Arc::ptr_eq(a, b), "inputs at level {level} are not shared");
        current = a;
    }
    assert_eq!(current, &from_list_123());
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_snapshot_holding_shared_merges_in_a_list_and_a_closure_env_when_round_tripped_then_each_decodes_shared(
) {
    use crate::value::{Callable, Func};
    let pipe = || Value::Pipe(crate::Pipe(Arc::new(merge_of_one_shared_input_nested(3))));
    let closure = Value::Func(Func(Callable::Closure {
        chunk_id: 0,
        captures: Arc::new(vec![Value::Int(7), pipe()]),
    }));
    let args = vec![Value::list(vec![Value::Int(1), pipe()]), closure];
    let (_, mut cache, _) = suspended_counting(from_list_123());
    cache.snapshot.as_mut().expect("suspended").args = args;
    let restored = IoCache::from_text(&cache.to_text()).expect("decodes");
    let restored_args = restored.snapshot.expect("suspended").args;
    let [Value::List(list), Value::Func(Func(Callable::Closure {
        chunk_id: 0,
        captures,
    }))] = restored_args.as_slice()
    else {
        panic!("expected a list and a closure, got {restored_args:?}");
    };
    let ([Value::Int(1), in_list], [Value::Int(7), in_env]) =
        (list.as_slice(), captures.as_slice())
    else {
        panic!("expected the list and the env to keep their shape");
    };
    for held in [in_list, in_env] {
        let Value::Pipe(crate::Pipe(decoded)) = held else {
            panic!("expected a pipe, got {held:?}");
        };
        assert_merges_of_one_shared_input(decoded, 3);
    }
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_tree_of_chain_forms_when_decoded_then_it_restores_the_pipe() {
    use crate::{PipeHead, PipeStage, PipeVal};
    let left = from_list_123().append(PipeStage::Take(1));
    let right = PipeVal::new(PipeHead::Once(Value::Int(2)));
    let pipe = PipeVal::new(PipeHead::Merge(vec![Arc::new(left), Arc::new(right)]))
        .append(PipeStage::Drop(0));
    let text = snapshot_text_pending(pipe.clone());
    let table = "[\"pipes\" [[\"chain\" [\"from_list\" [1 2 3]] [[\"take\" 1]]] [\"once\" 2] [\"chain\" [\"merge\" [0 1]] [[\"drop\" 0]]]] 2]";
    let tree = "[\"chain\" [\"merge\" [[\"chain\" [\"from_list\" [1 2 3]] [[\"take\" 1]]] [\"once\" 2]]] [[\"drop\" 0]]]";
    assert!(text.contains(table), "expected {table} in {text}");
    let restored = IoCache::from_text(&text.replace(table, tree)).expect("the tree form decodes");
    let pending = restored.snapshot.and_then(|s| s.pending_pipe);
    assert_eq!(pending, Some(crate::PipeTerminal::Count(Arc::new(pipe))));
}

#[cfg(feature = "pipe")]
fn decode_with_pipe_table(table: &str) -> Result<IoCache, crate::ArtifactError> {
    let (cache, _, _, flat) = take_stages_snapshot(1);
    let text = cache.to_text();
    assert!(text.contains(&flat), "expected {flat} in {text}");
    IoCache::from_text(&text.replace(&flat, table))
}

#[cfg(feature = "pipe")]
fn assert_invalid_format_naming(decoded: Result<IoCache, crate::ArtifactError>, needle: &str) {
    let err = decoded.expect_err("decoding refuses the table");
    assert!(
        matches!(&err, crate::ArtifactError::InvalidFormat(msg) if msg.contains(needle)),
        "expected an error naming {needle:?}, got {err:?}"
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_table_whose_input_is_missing_later_or_itself_when_decoded_then_it_is_refused() {
    for table in [
        "[\"pipes\" [[\"merge\" [1]] [\"from_list\" [1 2 3]]] 0]",
        "[\"pipes\" [[\"from_list\" [1 2 3]] [\"zip\" 0 1]] 1]",
        "[\"pipes\" [[\"merge\" [5]]] 0]",
        "[\"pipes\" [[\"from_list\" [1 2 3]] [\"merge\" [-1]]] 1]",
    ] {
        assert_invalid_format_naming(decode_with_pipe_table(table), "is not an earlier node");
    }
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_table_whose_root_is_not_a_node_when_decoded_then_it_is_refused() {
    for table in [
        "[\"pipes\" [[\"from_list\" [1 2 3]]] 1]",
        "[\"pipes\" [] 0]",
        "[\"pipes\" [[\"from_list\" [1 2 3]]] -1]",
    ] {
        assert_invalid_format_naming(decode_with_pipe_table(table), "is not a node");
    }
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_table_extend_node_with_no_stages_when_decoded_then_it_is_refused_as_non_canonical()
{
    for table in [
        "[\"pipes\" [[\"from_list\" [1 2 3]] [\"extend\" 0 []]] 1]",
        "[\"pipes\" [[\"from_list\" [1 2 3]] [\"extend\" 0 []] [\"merge\" [0 1]]] 2]",
    ] {
        assert_invalid_format_naming(decode_with_pipe_table(table), "pipe extend with no stages");
    }
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_table_node_with_a_nested_input_when_decoded_then_it_is_refused() {
    let table = "[\"pipes\" [[\"merge\" [[\"from_list\" [1 2 3]]]]] 0]";
    assert_invalid_format_naming(decode_with_pipe_table(table), "must be a node index");
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_merge_of_one_pipe_bound_twice_across_a_restored_snapshot_when_replayed_from_the_journal_then_the_recorded_pipe_matches(
) {
    let dialect = Dialect::new().command(CommandSig::new(
        "fetch_score",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let f = declare_with(
        &dialect,
        "shared_across_await",
        "(fn ^(io _) [n] (let [p (pipe/from_list '(1 2 3)) q p score (! (fetch_score n)) c (! (pipe/count (pipe/merge (cons p (cons q '())))))] (+ score c)))",
    )
    .expect("declares");
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let args = [Value::Int(1)];
    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let awaiting = f.step_cached(&args, &journal, &mut cache, &limits);
    assert!(matches!(
        awaiting.result,
        Ok(StepResult::Command { index: 0, .. })
    ));
    let mut restored = IoCache::from_text(&cache.to_text()).expect("snapshot restores");
    journal.push("fetch_score", vec![Value::Int(1)], Value::Int(10));
    let pending = f.step_cached(&args, &journal, &mut restored, &limits);
    let Ok(StepResult::Pipe { terminal, .. }) = pending.result else {
        panic!("expected a pending pipe, got {:?}", pending.result);
    };
    let cmd = terminal.to_journal_command();
    journal.push(cmd.name, cmd.args, Value::Int(6));
    let journal = Journal::from_text(&journal.to_text()).expect("journal restores");
    let replayed = f.step(&args, &journal, &limits);
    assert_eq!(replayed.result, Ok(StepResult::Done(Value::Int(16))));
}

#[cfg(feature = "pipe")]
#[test]
fn given_equal_inputs_in_separate_arcs_when_encoded_then_snapshot_and_journal_match_one_shared_input(
) {
    use crate::{PipeHead, PipeStage, PipeVal};
    let input = || from_list_123().append(PipeStage::Take(2));
    let separate = PipeVal::new(PipeHead::Merge(vec![Arc::new(input()), Arc::new(input())]));
    let shared_input = Arc::new(input());
    let shared = PipeVal::new(PipeHead::Merge(vec![
        Arc::clone(&shared_input),
        shared_input,
    ]));
    let (separate_snapshot, separate_journal) = snapshot_and_journal_text(separate);
    let (shared_snapshot, shared_journal) = snapshot_and_journal_text(shared);
    assert_eq!(separate_snapshot, shared_snapshot);
    assert_eq!(separate_journal, shared_journal);
    assert!(
        shared_snapshot.contains("[\"merge\" [0 0]]"),
        "expected one input node in {shared_snapshot}"
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_table_of_thousands_of_chained_merges_when_decoded_on_a_2_mib_thread_then_it_decodes_and_drops_without_overflow(
) {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let merges: Vec<String> = (0..5_000).map(|i| format!("[\"merge\" [{i}]]")).collect();
            let table = format!(
                "[\"pipes\" [[\"from_list\" [1 2 3]] {}] 5000]",
                merges.join(" ")
            );
            let (cache, _, _, flat) = take_stages_snapshot(1);
            let text = cache.to_text().replace(&flat, &table);
            let limits = crate::SourceLimits {
                max_bytes: text.len(),
                ..crate::SourceLimits::default()
            };
            let restored = IoCache::from_text_with(&text, limits).expect("5000 merges decode");
            let Some(crate::PipeTerminal::Count(pipe)) =
                restored.snapshot.and_then(|s| s.pending_pipe)
            else {
                panic!("expected pending pipe/count");
            };
            assert_eq!(pipe.expanded_operators(), 5_001);
            drop(pipe);
        })
        .expect("spawns")
        .join()
        .expect("no stack overflow on a 2 MiB thread");
}

#[cfg(feature = "pipe")]
fn reverse_map() -> crate::PipeStage {
    use crate::value::{Callable, Func};
    crate::PipeStage::Map(Func(Callable::Builtin(crate::builtins::Builtin::Reverse)))
}

#[cfg(feature = "pipe")]
fn merge_of_take_extensions(prefix: &crate::PipeVal, extensions: i64) -> crate::PipeVal {
    crate::PipeVal::new(crate::PipeHead::Merge(
        (0..extensions)
            .map(|n| Arc::new(prefix.append(crate::PipeStage::Take(n))))
            .collect(),
    ))
}

#[cfg(feature = "pipe")]
fn sized_to(text: &str) -> crate::SourceLimits {
    crate::SourceLimits {
        max_bytes: text.len(),
        ..crate::SourceLimits::default()
    }
}

#[cfg(feature = "pipe")]
fn pending_count_pipe(cache: IoCache) -> Arc<crate::PipeVal> {
    let Some(crate::PipeTerminal::Count(pipe)) = cache.snapshot.and_then(|s| s.pending_pipe) else {
        panic!("expected a pending pipe/count");
    };
    pipe
}

#[cfg(feature = "pipe")]
#[test]
fn given_pipes_that_extend_one_long_prefix_by_one_distinct_stage_when_encoded_then_the_text_is_linear_and_decodes_with_the_prefix_shared(
) {
    const EXTENSIONS: i64 = 1_000;
    const BYTES_PER_EXTENSION: usize = 48;
    let prefix = (0..10_000).fold(from_list_123(), |p, _| p.append(reverse_map()));
    let merged = merge_of_take_extensions(&prefix, EXTENSIONS);
    let one = prefix.append(crate::PipeStage::Take(0));
    let extensions = usize::try_from(EXTENSIONS).expect("fits");
    let snapshot = snapshot_text_pending(merged.clone());
    let snapshot_bound =
        snapshot_text_pending(one.clone()).len() + extensions * BYTES_PER_EXTENSION;
    assert!(
        snapshot.len() <= snapshot_bound,
        "snapshot text is {} bytes, over the linear bound {snapshot_bound}",
        snapshot.len()
    );
    let (_, journal) = snapshot_and_journal_text(merged.clone());
    let (_, journal_one) = snapshot_and_journal_text(one);
    let journal_bound = journal_one.len() + extensions * BYTES_PER_EXTENSION;
    assert!(
        journal.len() <= journal_bound,
        "journal text is {} bytes, over the linear bound {journal_bound}",
        journal.len()
    );
    let decoded = pending_count_pipe(
        IoCache::from_text_with(&snapshot, sized_to(&snapshot)).expect("the snapshot decodes"),
    );
    assert_eq!(*decoded, merged);
    let crate::PipeHead::Merge(inputs) = decoded.head() else {
        panic!("expected a merge");
    };
    let prefix_end = |pipe: &crate::PipeVal| pipe.stage_prefixes().nth(1).map(|(id, _)| id);
    let first = prefix_end(&inputs[0]).expect("the prefix has stages");
    assert!(
        inputs.iter().all(|input| prefix_end(input) == Some(first)),
        "every decoded extension shares one prefix allocation"
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_two_pipes_that_extend_one_prefix_when_encoded_then_the_prefix_is_its_own_node_and_each_extends_it(
) {
    use crate::PipeStage::Take;
    let prefix = from_list_123().append(Take(0)).append(Take(1));
    let merged = crate::PipeVal::new(crate::PipeHead::Merge(vec![
        Arc::new(prefix.append(Take(2))),
        Arc::new(prefix.append(Take(3))),
    ]));
    let table = "[\"pipes\" [[\"chain\" [\"from_list\" [1 2 3]] [[\"take\" 0] [\"take\" 1]]] [\"extend\" 0 [[\"take\" 2]]] [\"extend\" 0 [[\"take\" 3]]] [\"merge\" [1 2]]] 3]";
    let (snapshot, _) = snapshot_and_journal_text(merged.clone());
    assert!(snapshot.contains(table), "expected {table} in {snapshot}");
    let (_, _, terminal) = suspended_counting(merged);
    let cmd = terminal.to_journal_command();
    let Value::Tuple(journal_table) = &cmd.args[0] else {
        panic!("expected a pipe node table, got {:?}", cmd.args[0]);
    };
    let Value::List(nodes) = &journal_table[1] else {
        panic!("expected a node list, got {:?}", journal_table[1]);
    };
    let extend = Value::tuple(vec![
        Value::text("extend"),
        Value::Int(0),
        Value::list(vec![Value::tuple(vec![Value::text("take"), Value::Int(2)])]),
    ]);
    assert_eq!(nodes.as_slice().get(1), Some(&extend));
}

#[cfg(feature = "pipe")]
fn takes(base: crate::PipeVal, from: i64, to: i64) -> crate::PipeVal {
    (from..to).fold(base, |p, n| p.append(crate::PipeStage::Take(n)))
}

#[cfg(feature = "pipe")]
fn merge_of(inputs: Vec<crate::PipeVal>) -> crate::PipeVal {
    crate::PipeVal::new(crate::PipeHead::Merge(
        inputs.into_iter().map(Arc::new).collect(),
    ))
}

#[cfg(feature = "pipe")]
fn zip_of(a: crate::PipeVal, b: crate::PipeVal) -> crate::PipeVal {
    crate::PipeVal::new(crate::PipeHead::Zip(Arc::new(a), Arc::new(b)))
}

#[cfg(feature = "pipe")]
fn branching_extensions_sharing_every_prefix() -> crate::PipeVal {
    let prefix = takes(from_list_123(), 0, 30);
    let a = prefix.append(crate::PipeStage::Take(100));
    let shared_101 = prefix.append(crate::PipeStage::Take(101));
    let b = takes(shared_101.clone(), 102, 103);
    let c = takes(shared_101, 103, 104);
    let zipped = zip_of(a.clone(), b.clone());
    let once = crate::PipeVal::new(crate::PipeHead::Once(Value::Int(1)));
    merge_of(vec![
        a,
        b,
        c,
        prefix,
        takes(once, 0, 1),
        takes(zipped.clone(), 5, 6),
        takes(zipped, 6, 7),
    ])
}

#[cfg(feature = "pipe")]
fn branching_extensions_built_apart_in_reverse() -> crate::PipeVal {
    let prefix = || takes(from_list_123(), 0, 30);
    let zipped = || {
        let b = takes(prefix().append(crate::PipeStage::Take(101)), 102, 103);
        let a = prefix().append(crate::PipeStage::Take(100));
        zip_of(a, b)
    };
    let g = takes(zipped(), 6, 7);
    let f = takes(zipped(), 5, 6);
    let e = takes(
        crate::PipeVal::new(crate::PipeHead::Once(Value::Int(1))),
        0,
        1,
    );
    let d = prefix();
    let c = takes(prefix().append(crate::PipeStage::Take(101)), 103, 104);
    let b = takes(prefix().append(crate::PipeStage::Take(101)), 102, 103);
    let a = prefix().append(crate::PipeStage::Take(100));
    merge_of(vec![a, b, c, d, e, f, g])
}

#[cfg(feature = "pipe")]
#[test]
fn given_pipes_extending_shared_prefixes_when_built_with_different_sharing_or_order_then_the_encoding_is_the_same_and_round_trips(
) {
    let shared = branching_extensions_sharing_every_prefix();
    let apart = branching_extensions_built_apart_in_reverse();
    assert_eq!(shared, apart);
    let (shared_snapshot, shared_journal) = snapshot_and_journal_text(shared.clone());
    let (apart_snapshot, apart_journal) = snapshot_and_journal_text(apart);
    assert_eq!(shared_snapshot, apart_snapshot);
    assert_eq!(shared_journal, apart_journal);
    assert!(
        shared_snapshot.contains("[\"extend\" "),
        "expected extend nodes in {shared_snapshot}"
    );
    let decoded = pending_count_pipe(IoCache::from_text(&shared_snapshot).expect("decodes"));
    assert_eq!(*decoded, shared);
    let (redecoded_snapshot, _) = snapshot_and_journal_text((*decoded).clone());
    assert_eq!(redecoded_snapshot, shared_snapshot);
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_table_whose_extend_base_is_missing_later_itself_or_not_an_index_when_decoded_then_it_is_refused(
) {
    for table in [
        "[\"pipes\" [[\"extend\" 0 [[\"take\" 1]]]] 0]",
        "[\"pipes\" [[\"extend\" 1 [[\"take\" 1]]] [\"from_list\" [1 2 3]]] 0]",
        "[\"pipes\" [[\"from_list\" [1 2 3]] [\"extend\" 5 [[\"take\" 1]]]] 1]",
        "[\"pipes\" [[\"from_list\" [1 2 3]] [\"extend\" -1 [[\"take\" 1]]]] 1]",
    ] {
        assert_invalid_format_naming(decode_with_pipe_table(table), "is not an earlier node");
    }
    let nested =
        "[\"pipes\" [[\"from_list\" [1 2 3]] [\"extend\" [\"from_list\" [1 2 3]] [[\"take\" 1]]]] 1]";
    assert_invalid_format_naming(decode_with_pipe_table(nested), "must be a node index");
    let no_stages = "[\"pipes\" [[\"from_list\" [1 2 3]] [\"extend\" 0]] 1]";
    assert_invalid_format_naming(decode_with_pipe_table(no_stages), "invalid pipe extend");
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_table_whose_extend_node_passes_the_operator_cap_when_decoded_then_it_is_refused_even_off_the_root(
) {
    let base = "[\"chain\" [\"from_list\" [1 2 3]] [[\"take\" 0] [\"take\" 1] [\"take\" 2]]]";
    let at_cap_alone = format!("[\"pipes\" [{base}] 0]");
    let past = format!("[\"pipes\" [{base} [\"extend\" 0 [[\"take\" 3]]]] 0]");
    let limits = crate::SourceLimits {
        max_pipe_operators: 4,
        ..crate::SourceLimits::default()
    };
    let template = snapshot_text_pending(from_list_123());
    let marker = "[\"pipes\" [[\"from_list\" [1 2 3]]] 0]";
    assert!(template.contains(marker));
    let at_cap_text = template.replace(marker, &at_cap_alone);
    assert!(
        IoCache::from_text_with(&at_cap_text, limits).is_ok(),
        "the base is at the cap"
    );
    let past_text = template.replace(marker, &past);
    let err = IoCache::from_text_with(&past_text, limits).expect_err("off-root extend refused");
    assert!(
        matches!(&err, crate::ArtifactError::InvalidFormat(msg) if msg.contains("at most 4 operators")),
        "expected operator cap error, got {err:?}"
    );
}

#[cfg(feature = "pipe")]
fn pipe_stage_spec(stage: &crate::PipeStage) -> (usize, &'static str, usize) {
    use crate::PipeStage;
    match stage {
        PipeStage::Map(_) => (0, "map", 1),
        PipeStage::Filter(_) => (1, "filter", 1),
        PipeStage::FilterMap(_) => (2, "filter_map", 1),
        PipeStage::FlatMap(_) => (3, "flat_map", 1),
        PipeStage::Scan { .. } => (4, "scan", 2),
        PipeStage::Take(_) => (5, "take", 1),
        PipeStage::Drop(_) => (6, "drop", 1),
        PipeStage::TakeWhile(_) => (7, "take_while", 1),
        PipeStage::Chunks(_) => (8, "chunks", 1),
        PipeStage::Enumerate => (9, "enumerate", 0),
        PipeStage::EvalMap(_) => (10, "eval_map", 1),
        PipeStage::ChunksTimeout { .. } => (11, "chunks_timeout", 2),
        PipeStage::Throttle { .. } => (12, "throttle", 1),
        PipeStage::Debounce { .. } => (13, "debounce", 1),
        PipeStage::Timeout { .. } => (14, "timeout", 1),
        PipeStage::DelayBy { .. } => (15, "delay_by", 1),
    }
}

#[cfg(feature = "pipe")]
fn single_stage_journal_items(pipe: crate::PipeVal) -> Vec<Value> {
    let cmd = crate::PipeTerminal::Count(Arc::new(pipe)).to_journal_command();
    let Value::Tuple(table) = &cmd.args[0] else {
        panic!("expected pipes tuple, got {:?}", cmd.args[0]);
    };
    let Value::List(nodes) = &table[1] else {
        panic!("expected node list, got {:?}", table[1]);
    };
    let Value::Tuple(chain) = &nodes.as_slice()[0] else {
        panic!("expected chain tuple, got {:?}", nodes.as_slice()[0]);
    };
    let Value::List(stages) = &chain[2] else {
        panic!("expected stage list, got {:?}", chain[2]);
    };
    let Value::Tuple(items) = &stages.as_slice()[0] else {
        panic!("expected stage tuple, got {:?}", stages.as_slice()[0]);
    };
    items.to_vec()
}

#[cfg(feature = "pipe")]
fn assert_pipe_stage_codecs(
    stage: &crate::PipeStage,
    expected_tag: &str,
    expected_args: usize,
    expected_artifact: &str,
    expected_journal: &str,
) {
    let pipe = crate::PipeVal::new(crate::PipeHead::Empty).append(stage.clone());
    let (snapshot_text, journal_text) = snapshot_and_journal_text(pipe.clone());

    let expected_pending = format!(
        ":pending_pipe [\"count\" [\"pipes\" [[\"chain\" [\"empty\"] [{expected_artifact}]]] 0]]"
    );
    assert!(
        snapshot_text.contains(&expected_pending),
        "expected {expected_pending} in {snapshot_text}"
    );

    let decoded = pending_count_pipe(IoCache::from_text(&snapshot_text).expect("snapshot decodes"));
    assert_eq!(*decoded, pipe);
    assert_eq!(decoded.stages().collect::<Vec<_>>(), vec![stage]);

    let expected_journal_text = format!(
        "{{:version 2 :entries [{{:command \"pipe/count\" :args [(tuple \"pipes\" [(tuple \"chain\" (tuple \"empty\" nil) [{expected_journal}])] 0)] :result 3}}]}}"
    );
    assert_eq!(journal_text, expected_journal_text);
    Journal::from_text(&journal_text).expect("journal parses");

    let items = single_stage_journal_items(pipe);
    assert_eq!(items[0], Value::text(expected_tag));
    let expected_journal_args = if expected_args == 0 { 1 } else { expected_args };
    assert_eq!(items.len() - 1, expected_journal_args);
    if expected_args == 0 {
        assert_eq!(items[1], Value::nil());
    }
}

#[cfg(feature = "pipe")]
#[test]
fn given_every_pipe_stage_when_encoded_then_it_decodes_to_the_same_stage() {
    use crate::PipeStage;
    const STAGE_COUNT: usize = 16;
    let cases = [
        (
            PipeStage::Map(reverse_func()),
            r#"["map" ["builtin" "reverse"]]"#,
            r#"(tuple "map" (tuple "builtin" "reverse"))"#,
        ),
        (
            PipeStage::Filter(reverse_func()),
            r#"["filter" ["builtin" "reverse"]]"#,
            r#"(tuple "filter" (tuple "builtin" "reverse"))"#,
        ),
        (
            PipeStage::FilterMap(reverse_func()),
            r#"["filter_map" ["builtin" "reverse"]]"#,
            r#"(tuple "filter_map" (tuple "builtin" "reverse"))"#,
        ),
        (
            PipeStage::FlatMap(reverse_func()),
            r#"["flat_map" ["builtin" "reverse"]]"#,
            r#"(tuple "flat_map" (tuple "builtin" "reverse"))"#,
        ),
        (
            PipeStage::Scan {
                init: Value::Int(42),
                step: reverse_func(),
            },
            r#"["scan" 42 ["builtin" "reverse"]]"#,
            r#"(tuple "scan" 42 (tuple "builtin" "reverse"))"#,
        ),
        (PipeStage::Take(5), r#"["take" 5]"#, r#"(tuple "take" 5)"#),
        (PipeStage::Drop(2), r#"["drop" 2]"#, r#"(tuple "drop" 2)"#),
        (
            PipeStage::TakeWhile(reverse_func()),
            r#"["take_while" ["builtin" "reverse"]]"#,
            r#"(tuple "take_while" (tuple "builtin" "reverse"))"#,
        ),
        (
            PipeStage::Chunks(3),
            r#"["chunks" 3]"#,
            r#"(tuple "chunks" 3)"#,
        ),
        (
            PipeStage::Enumerate,
            r#"["enumerate"]"#,
            r#"(tuple "enumerate" nil)"#,
        ),
        (
            PipeStage::EvalMap(reverse_func()),
            r#"["eval_map" ["builtin" "reverse"]]"#,
            r#"(tuple "eval_map" (tuple "builtin" "reverse"))"#,
        ),
        (
            PipeStage::ChunksTimeout {
                size: 4,
                timeout_ms: 250,
            },
            r#"["chunks_timeout" 4 250]"#,
            r#"(tuple "chunks_timeout" 4 250)"#,
        ),
        (
            PipeStage::Throttle { ms: 10 },
            r#"["throttle" 10]"#,
            r#"(tuple "throttle" 10)"#,
        ),
        (
            PipeStage::Debounce { ms: 20 },
            r#"["debounce" 20]"#,
            r#"(tuple "debounce" 20)"#,
        ),
        (
            PipeStage::Timeout { ms: 300 },
            r#"["timeout" 300]"#,
            r#"(tuple "timeout" 300)"#,
        ),
        (
            PipeStage::DelayBy { ms: 15 },
            r#"["delay_by" 15]"#,
            r#"(tuple "delay_by" 15)"#,
        ),
    ];

    let mut seen = [false; STAGE_COUNT];
    for (stage, expected_artifact, expected_journal) in &cases {
        let (index, expected_tag, expected_args) = pipe_stage_spec(stage);
        assert!(!seen[index], "duplicate PipeStage case for {expected_tag}");
        seen[index] = true;
        assert_pipe_stage_codecs(
            stage,
            expected_tag,
            expected_args,
            expected_artifact,
            expected_journal,
        );
    }
    assert!(seen.iter().all(|&covered| covered));
}

#[cfg(feature = "pipe")]
#[test]
fn given_pipe_stage_when_reading_args_then_returns_typed_arguments_in_encoding_order() {
    use crate::value::StageArg;
    use crate::PipeStage;

    let func = reverse_func();
    let init = Value::Int(42);

    assert_eq!(PipeStage::Enumerate.args().as_slice(), &[]);
    assert_eq!(
        PipeStage::Map(func.clone()).args().as_slice(),
        &[StageArg::Func(&func)]
    );
    assert_eq!(
        PipeStage::Filter(func.clone()).args().as_slice(),
        &[StageArg::Func(&func)]
    );
    assert_eq!(
        PipeStage::FilterMap(func.clone()).args().as_slice(),
        &[StageArg::Func(&func)]
    );
    assert_eq!(
        PipeStage::FlatMap(func.clone()).args().as_slice(),
        &[StageArg::Func(&func)]
    );
    assert_eq!(
        PipeStage::TakeWhile(func.clone()).args().as_slice(),
        &[StageArg::Func(&func)]
    );
    assert_eq!(
        PipeStage::EvalMap(func.clone()).args().as_slice(),
        &[StageArg::Func(&func)]
    );
    assert_eq!(
        PipeStage::Scan {
            init: init.clone(),
            step: func.clone(),
        }
        .args()
        .as_slice(),
        &[StageArg::Value(&init), StageArg::Func(&func)]
    );
    assert_eq!(PipeStage::Take(5).args().as_slice(), &[StageArg::Int(5)]);
    assert_eq!(PipeStage::Drop(2).args().as_slice(), &[StageArg::Int(2)]);
    assert_eq!(PipeStage::Chunks(3).args().as_slice(), &[StageArg::Int(3)]);
    assert_eq!(
        PipeStage::ChunksTimeout {
            size: 4,
            timeout_ms: 250,
        }
        .args()
        .as_slice(),
        &[StageArg::Int(4), StageArg::Int(250)]
    );
    assert_eq!(
        PipeStage::Throttle { ms: 10 }.args().as_slice(),
        &[StageArg::Int(10)]
    );
    assert_eq!(
        PipeStage::Debounce { ms: 20 }.args().as_slice(),
        &[StageArg::Int(20)]
    );
    assert_eq!(
        PipeStage::Timeout { ms: 300 }.args().as_slice(),
        &[StageArg::Int(300)]
    );
    assert_eq!(
        PipeStage::DelayBy { ms: 15 }.args().as_slice(),
        &[StageArg::Int(15)]
    );
}

#[cfg(feature = "pipe")]
enum TestStageArg {
    Func(crate::value::Func),
    Value(Value),
    Int(i64),
}

#[cfg(feature = "pipe")]
#[derive(Debug, PartialEq, Eq)]
enum TestStageDecodeError {
    Missing,
    WrongKind(&'static str),
    Trailing,
}

#[cfg(feature = "pipe")]
struct TestStageArgReader {
    args: Vec<TestStageArg>,
    pos: usize,
    finished: bool,
}

#[cfg(feature = "pipe")]
impl TestStageArgReader {
    fn new(args: Vec<TestStageArg>) -> Self {
        Self {
            args,
            pos: 0,
            finished: false,
        }
    }

    fn next_arg(&mut self) -> Result<&TestStageArg, TestStageDecodeError> {
        let arg = self
            .args
            .get(self.pos)
            .ok_or(TestStageDecodeError::Missing)?;
        self.pos += 1;
        Ok(arg)
    }
}

#[cfg(feature = "pipe")]
impl crate::value::StageArgReader for TestStageArgReader {
    type Error = TestStageDecodeError;

    fn next_func(&mut self) -> Result<crate::value::Func, Self::Error> {
        match self.next_arg()? {
            TestStageArg::Func(f) => Ok(f.clone()),
            _ => Err(TestStageDecodeError::WrongKind("func")),
        }
    }

    fn next_value(&mut self) -> Result<Value, Self::Error> {
        match self.next_arg()? {
            TestStageArg::Value(v) => Ok(v.clone()),
            _ => Err(TestStageDecodeError::WrongKind("value")),
        }
    }

    fn next_int(&mut self) -> Result<i64, Self::Error> {
        match self.next_arg()? {
            TestStageArg::Int(n) => Ok(*n),
            _ => Err(TestStageDecodeError::WrongKind("int")),
        }
    }

    fn finish(&mut self) -> Result<(), Self::Error> {
        self.finished = true;
        if self.pos < self.args.len() {
            return Err(TestStageDecodeError::Trailing);
        }
        Ok(())
    }
}

#[cfg(feature = "pipe")]
#[test]
fn given_unknown_stage_tag_when_decoding_then_returns_none_without_pulling() {
    let mut reader = TestStageArgReader::new(vec![TestStageArg::Int(1)]);
    assert_eq!(
        crate::PipeStage::decode("not_a_stage", &mut reader),
        Ok(None)
    );
    assert_eq!(reader.pos, 0);
    assert!(!reader.finished);
}

#[cfg(feature = "pipe")]
#[test]
fn given_missing_stage_argument_when_decoding_then_returns_reader_error() {
    let mut empty = TestStageArgReader::new(vec![]);
    assert_eq!(
        crate::PipeStage::decode("take", &mut empty),
        Err(TestStageDecodeError::Missing)
    );

    let mut partial_scan = TestStageArgReader::new(vec![TestStageArg::Value(Value::Int(0))]);
    assert_eq!(
        crate::PipeStage::decode("scan", &mut partial_scan),
        Err(TestStageDecodeError::Missing)
    );

    let mut partial_chunks_timeout = TestStageArgReader::new(vec![TestStageArg::Int(4)]);
    assert_eq!(
        crate::PipeStage::decode("chunks_timeout", &mut partial_chunks_timeout),
        Err(TestStageDecodeError::Missing)
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_mistyped_stage_argument_when_decoding_then_returns_reader_error() {
    let mut wrong_take = TestStageArgReader::new(vec![TestStageArg::Func(reverse_func())]);
    assert_eq!(
        crate::PipeStage::decode("take", &mut wrong_take),
        Err(TestStageDecodeError::WrongKind("int"))
    );

    let mut wrong_map = TestStageArgReader::new(vec![TestStageArg::Int(5)]);
    assert_eq!(
        crate::PipeStage::decode("map", &mut wrong_map),
        Err(TestStageDecodeError::WrongKind("func"))
    );

    let mut wrong_scan_init = TestStageArgReader::new(vec![
        TestStageArg::Int(1),
        TestStageArg::Func(reverse_func()),
    ]);
    assert_eq!(
        crate::PipeStage::decode("scan", &mut wrong_scan_init),
        Err(TestStageDecodeError::WrongKind("value"))
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_trailing_stage_argument_when_decoding_then_finish_rejects_it() {
    let mut extra_enum = TestStageArgReader::new(vec![TestStageArg::Int(1)]);
    assert_eq!(
        crate::PipeStage::decode("enumerate", &mut extra_enum),
        Err(TestStageDecodeError::Trailing)
    );
    assert!(extra_enum.finished);

    let mut extra_take = TestStageArgReader::new(vec![TestStageArg::Int(5), TestStageArg::Int(6)]);
    assert_eq!(
        crate::PipeStage::decode("take", &mut extra_take),
        Err(TestStageDecodeError::Trailing)
    );
    assert!(extra_take.finished);
}

#[cfg(feature = "pipe")]
#[test]
fn given_malformed_artifact_pipe_stage_when_decoding_then_it_is_rejected() {
    let base = snapshot_text_pending(
        crate::PipeVal::new(crate::PipeHead::Empty).append(crate::PipeStage::Enumerate),
    );
    for bad_stage in [
        r#"["not_a_stage"]"#,
        r#"["take"]"#,
        r#"["take" "oops"]"#,
        r#"["enumerate" 1]"#,
        r#"["take" 5 6]"#,
    ] {
        let malformed = base.replace(r#"["enumerate"]"#, bad_stage);
        assert_ne!(malformed, base);
        let err = IoCache::from_text(&malformed).unwrap_err();
        assert!(
            matches!(err, crate::ArtifactError::InvalidFormat(_)),
            "expected InvalidFormat for {bad_stage}, got {err:?}"
        );
    }
}

#[test]
fn given_loop_with_await_and_tuple_bindings_when_snapshotted_mid_loop_then_resume_and_cold_replay_match(
) {
    let dialect = Dialect::new().command(CommandSig::new(
        "fetch",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let src = "(fn ^(io _) [start count]
                 (loop [[i remaining] [start count]
                        acc 0]
                   (if (<= remaining 0)
                     (+ (* i 10000) acc)
                     (let [v (if (= (% remaining 2) 0)
                               (! (fetch i))
                               (io/await (fetch i)))]
                       (recur [(+ i 1) (- remaining 1)] (+ acc v))))))";
    let compiled = declare_with(&dialect, "loop_fetch", src).unwrap();
    assert_eq!(compiled.signature().to_string(), "(int, int) -> (io int)");

    let artifact_text = compiled.to_artifact_text();
    let f = crate::CompiledFn::from_artifact_text(&artifact_text).unwrap();

    let args = [Value::Int(10), Value::Int(4)];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let mut saw_fuel_saving = false;

    for (expected_idx, (arg_i, response)) in [(10, 100), (11, 200), (12, 300), (13, 400)]
        .into_iter()
        .enumerate()
    {
        let cached = f.step_cached(&args, &journal, &mut cache, &limits);
        let uncached = f.step(&args, &journal, &limits);
        assert_eq!(cached.result, uncached.result);
        assert_eq!(
            cached.result.unwrap(),
            StepResult::Command {
                index: expected_idx,
                command: Command {
                    name: "fetch".to_string(),
                    args: vec![Value::Int(arg_i)],
                },
            }
        );
        if expected_idx >= 2 && cached.fuel_used < uncached.fuel_used {
            saw_fuel_saving = true;
        }

        let snap_text = cache.to_text();
        cache = IoCache::from_text(&snap_text).expect("mid-loop cache snapshot parses");
        journal.push("fetch", vec![Value::Int(arg_i)], Value::Int(response));
    }

    assert!(
        saw_fuel_saving,
        "resuming mid-loop from IoCache snapshot should consume less fuel than cold replay"
    );

    let f_resumed = crate::CompiledFn::from_artifact_text(&artifact_text).unwrap();
    let cached_done = f_resumed.step_cached(&args, &journal, &mut cache, &limits);
    let expected = StepResult::Done(Value::Int(141_000));
    assert_eq!(cached_done.result.unwrap(), expected);

    let journal_text = journal.to_text();
    let decoded_journal = Journal::from_text(&journal_text).expect("journal round-trips");
    let cold_done = f_resumed.step(&args, &decoded_journal, &limits);
    assert_eq!(cold_done.result.unwrap(), expected);
    assert!(
        cached_done.fuel_used < cold_done.fuel_used,
        "cached final step fuel {} must be less than cold replay fuel {}",
        cached_done.fuel_used,
        cold_done.fuel_used
    );
}

#[test]
fn given_io_fn_with_fn_targeted_recur_and_await_when_snapshotted_mid_recursion_then_wrap_io_done_runs_once(
) {
    let dialect = Dialect::new().command(CommandSig::new(
        "fetch",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let src = "(fn ^(io _) [n acc]
                 (if (<= n 0)
                   acc
                   (let [v (if (= (% n 2) 0)
                             (! (fetch n))
                             (io/await (fetch n)))]
                     (recur (- n 1) (+ acc v)))))";
    let compiled = declare_with(&dialect, "recur_fetch", src).unwrap();
    assert_eq!(compiled.signature().to_string(), "(int, int) -> (io int)");

    let artifact_text = compiled.to_artifact_text();
    assert_eq!(
        artifact_text.matches("wrap_io_done").count(),
        1,
        "fn-targeted recur chunk should contain exactly one WrapIoDone opcode: {artifact_text}"
    );
    let f = crate::CompiledFn::from_artifact_text(&artifact_text).unwrap();

    let args = [Value::Int(4), Value::Int(5)];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let mut saw_fuel_saving = false;

    for (expected_idx, (arg_n, response)) in
        [(4, 40), (3, 30), (2, 20), (1, 10)].into_iter().enumerate()
    {
        let cached = f.step_cached(&args, &journal, &mut cache, &limits);
        let uncached = f.step(&args, &journal, &limits);
        assert_eq!(cached.result, uncached.result);
        assert_eq!(
            cached.result.unwrap(),
            StepResult::Command {
                index: expected_idx,
                command: Command {
                    name: "fetch".to_string(),
                    args: vec![Value::Int(arg_n)],
                },
            }
        );
        if expected_idx >= 2 && cached.fuel_used < uncached.fuel_used {
            saw_fuel_saving = true;
        }

        let snap_text = cache.to_text();
        cache = IoCache::from_text(&snap_text).expect("mid-recur cache snapshot parses");
        journal.push("fetch", vec![Value::Int(arg_n)], Value::Int(response));
    }

    assert!(
        saw_fuel_saving,
        "resuming mid-recursion from IoCache snapshot should consume less fuel than cold replay"
    );

    let f_resumed = crate::CompiledFn::from_artifact_text(&artifact_text).unwrap();
    let cached_done = f_resumed.step_cached(&args, &journal, &mut cache, &limits);
    let expected = StepResult::Done(Value::Int(105));
    assert_eq!(cached_done.result.unwrap(), expected);

    let cold_done = f_resumed.step(&args, &journal, &limits);
    assert_eq!(cold_done.result.unwrap(), expected);
    assert!(
        cached_done.fuel_used < cold_done.fuel_used,
        "cached final step fuel {} must be less than cold replay fuel {}",
        cached_done.fuel_used,
        cold_done.fuel_used
    );
}

#[test]
fn given_nested_capturing_io_fn_with_recur_when_awaited_across_snapshots_then_captures_and_wrap_io_done_hold(
) {
    let dialect = Dialect::new().command(CommandSig::new(
        "fetch",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let src = "(fn ^(io _) [n base]
                 (let [worker (fn ^(io _) [k acc]
                                (if (<= k 0)
                                  (+ acc base)
                                  (recur (- k 1) (+ acc (! (fetch k))))))]
                   (! (worker n 0))))";
    let compiled = declare_with(&dialect, "nested_recur_fetch", src).unwrap();
    assert_eq!(compiled.signature().to_string(), "(int, int) -> (io int)");

    let artifact_text = compiled.to_artifact_text();
    let f = crate::CompiledFn::from_artifact_text(&artifact_text).unwrap();

    let args = [Value::Int(3), Value::Int(7)];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    for (expected_idx, (arg_k, response)) in [(3, 30), (2, 20), (1, 10)].into_iter().enumerate() {
        let step = f.step_cached(&args, &journal, &mut cache, &limits);
        assert_eq!(
            step.result.unwrap(),
            StepResult::Command {
                index: expected_idx,
                command: Command {
                    name: "fetch".to_string(),
                    args: vec![Value::Int(arg_k)],
                },
            }
        );
        let snap = cache.to_text();
        cache = IoCache::from_text(&snap).expect("nested recur snapshot parses");
        journal.push("fetch", vec![Value::Int(arg_k)], Value::Int(response));
    }

    let expected = StepResult::Done(Value::Int(67));
    assert_eq!(
        f.step_cached(&args, &journal, &mut cache, &limits)
            .result
            .unwrap(),
        expected
    );
    assert_eq!(f.step(&args, &journal, &limits).result.unwrap(), expected);
}

#[test]
fn given_loop_with_await_io_catch_when_command_fails_mid_loop_then_catch_recovers_and_continues_after_snapshot(
) {
    let dialect = Dialect::new().command(CommandSig::new(
        "fetch",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let src = "(fn ^(io _) [n]
                 (loop [i n acc 0]
                   (if (<= i 0)
                     acc
                     (let [v (! (io/catch (fetch i) (fn [err] (io/done -1))))]
                       (recur (- i 1) (+ acc v))))))";
    let f = declare_with(&dialect, "catch_loop", src).unwrap();
    assert_eq!(f.signature().to_string(), "(int) -> (io int)");

    let args = [Value::Int(3)];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    let s0 = f.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        s0.result.unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "fetch".to_string(),
                args: vec![Value::Int(3)],
            },
        }
    );
    cache = IoCache::from_text(&cache.to_text()).expect("snapshot after step 0 parses");
    journal.push("fetch", vec![Value::Int(3)], Value::Int(30));

    let s1 = f.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        s1.result.unwrap(),
        StepResult::Command {
            index: 1,
            command: Command {
                name: "fetch".to_string(),
                args: vec![Value::Int(2)],
            },
        }
    );
    cache = IoCache::from_text(&cache.to_text()).expect("snapshot after step 1 parses");
    journal.push_error("fetch", vec![Value::Int(2)], "boom");

    let s2 = f.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        s2.result.unwrap(),
        StepResult::Command {
            index: 2,
            command: Command {
                name: "fetch".to_string(),
                args: vec![Value::Int(1)],
            },
        }
    );
    cache = IoCache::from_text(&cache.to_text()).expect("snapshot after step 2 parses");
    journal.push("fetch", vec![Value::Int(1)], Value::Int(10));

    let expected = StepResult::Done(Value::Int(39));
    assert_eq!(
        f.step_cached(&args, &journal, &mut cache, &limits)
            .result
            .unwrap(),
        expected
    );
    assert_eq!(f.step(&args, &journal, &limits).result.unwrap(), expected);
}

#[test]
fn given_partial_on_host_io_command_and_io_fn_when_stepped_then_commands_execute() {
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "charge",
            vec![
                CommandType::Scalar(BoundaryType::Text),
                CommandType::Scalar(BoundaryType::Int),
            ],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "record",
            vec![
                CommandType::Scalar(BoundaryType::Text),
                CommandType::Scalar(BoundaryType::Int),
                CommandType::Scalar(BoundaryType::Int),
            ],
            CommandType::Scalar(BoundaryType::Int),
        ));
    let src = r#"(fn ^(io _) [^text acct ^int amount]
                   (let [charge_acct (partial charge acct)
                         record_acct (partial record acct 1)
                         io_add (fn ^(io _) [a b] (+ (! (charge a b)) 10))
                         io_add_acct (partial io_add acct)
                         first (! (charge_acct amount))
                         second (! (record_acct first))]
                     (! (io_add_acct second))))"#;
    let compiled = declare_with(&dialect, "io_partial", src).unwrap();
    assert_eq!(compiled.signature().to_string(), "(text, int) -> (io int)");

    let artifact_text = compiled.to_artifact_text();
    let f = crate::CompiledFn::from_artifact_text(&artifact_text).unwrap();
    assert_eq!(f.signature(), compiled.signature());

    let args = [Value::text("acct-1"), Value::Int(5)];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();

    let s0 = f.step(&args, &journal, &limits).result.unwrap();
    assert_eq!(
        s0,
        StepResult::Command {
            index: 0,
            command: Command {
                name: "charge".to_string(),
                args: vec![Value::text("acct-1"), Value::Int(5)],
            },
        }
    );
    journal.push(
        "charge",
        vec![Value::text("acct-1"), Value::Int(5)],
        Value::Int(50),
    );

    let s1 = f.step(&args, &journal, &limits).result.unwrap();
    assert_eq!(
        s1,
        StepResult::Command {
            index: 1,
            command: Command {
                name: "record".to_string(),
                args: vec![Value::text("acct-1"), Value::Int(1), Value::Int(50)],
            },
        }
    );
    journal.push(
        "record",
        vec![Value::text("acct-1"), Value::Int(1), Value::Int(50)],
        Value::Int(51),
    );

    let s2 = f.step(&args, &journal, &limits).result.unwrap();
    assert_eq!(
        s2,
        StepResult::Command {
            index: 2,
            command: Command {
                name: "charge".to_string(),
                args: vec![Value::text("acct-1"), Value::Int(51)],
            },
        }
    );
    journal.push(
        "charge",
        vec![Value::text("acct-1"), Value::Int(51)],
        Value::Int(100),
    );

    let done = f.step(&args, &journal, &limits).result.unwrap();
    assert_eq!(done, StepResult::Done(Value::Int(110)));
}

#[test]
fn given_partial_with_await_in_bound_args_when_cached_and_resumed_then_eager_eval_and_closure_snapshot_work(
) {
    let dialect = Dialect::new().command(CommandSig::new(
        "fetch",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let src = r#"(fn ^(io _) [^text k1 ^text k2 ^text k3]
                   (let [pack3 (fn [a b c] (+ (* a 100) (+ (* b 10) c)))
                         bound (partial pack3 (! (fetch k1)) (io/await (fetch k2)))
                         third (! (fetch k3))]
                     (+ (bound 1) (bound third))))"#;
    let f = declare_with(&dialect, "partial_await_cache", src).unwrap();
    assert_eq!(f.signature().to_string(), "(text, text, text) -> (io int)");

    let args = [Value::text("a"), Value::text("b"), Value::text("c")];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    for (idx, (key, reply)) in [("a", 2), ("b", 3), ("c", 4)].into_iter().enumerate() {
        let step = f.step_cached(&args, &journal, &mut cache, &limits);
        assert_eq!(
            step.result.unwrap(),
            StepResult::Command {
                index: idx,
                command: Command {
                    name: "fetch".to_string(),
                    args: vec![Value::text(key)],
                },
            }
        );
        cache = IoCache::from_text(&cache.to_text()).expect("partial IoCache snapshot parses");
        journal.push("fetch", vec![Value::text(key)], Value::Int(reply));
    }

    let expected = StepResult::Done(Value::Int(231 + 234));
    assert_eq!(
        f.step_cached(&args, &journal, &mut cache, &limits)
            .result
            .unwrap(),
        expected
    );
    assert_eq!(f.step(&args, &journal, &limits).result.unwrap(), expected);
}

#[cfg(feature = "pipe")]
#[test]
fn given_partial_in_pipe_map_filter_eval_map_when_inspected_then_callbacks_work() {
    use crate::{Limits, PipeStage, PipeTerminal};

    let dialect = Dialect::new()
        .command(CommandSig::new(
            "fetch_score",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "charge_item",
            vec![
                CommandType::Scalar(BoundaryType::Text),
                CommandType::Scalar(BoundaryType::Int),
            ],
            CommandType::Scalar(BoundaryType::Int),
        ));
    let src = r#"(fn ^(io _) [^int floor ^int factor ^text currency]
                   (let [scaled_fetch (fn ^(io _) [mult x] (* (! (fetch_score x)) mult))
                         p1 (pipe/filter (pipe/from_list '(1 5 10)) (partial <= floor))
                         p2 (pipe/map p1 (partial * factor))
                         p3 (pipe/eval_map p2 (partial scaled_fetch factor))
                         c1 (! (pipe/count p3))
                         p4 (pipe/eval_map (pipe/once c1) (partial charge_item currency))]
                     (! (pipe/count p4))))"#;
    let f = declare_with(&dialect, "pipe_partial", src).unwrap();
    assert_eq!(f.signature().to_string(), "(int, int, text) -> (io int)");

    let args = [Value::Int(5), Value::Int(2), Value::text("usd")];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let pure_limits = Limits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    let step0 = f
        .step_cached(&args, &journal, &mut cache, &limits)
        .result
        .unwrap();
    let StepResult::Pipe {
        index: 0,
        terminal: term0,
    } = step0
    else {
        panic!("expected StepResult::Pipe at index 0");
    };
    let PipeTerminal::Count(pipe0) = &term0 else {
        panic!("expected PipeTerminal::Count at index 0");
    };

    let stages0: Vec<&PipeStage> = pipe0.stages().collect();
    let [PipeStage::Filter(filter_fn), PipeStage::Map(map_fn), PipeStage::EvalMap(eval_fn)] =
        stages0.as_slice()
    else {
        panic!("expected [Filter, Map, EvalMap], got {stages0:?}");
    };
    assert_eq!(
        f.apply_func(filter_fn, &[Value::Int(3)], &pure_limits)
            .result
            .unwrap(),
        Value::Bool(false)
    );
    assert_eq!(
        f.apply_func(filter_fn, &[Value::Int(7)], &pure_limits)
            .result
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        f.apply_func(map_fn, &[Value::Int(7)], &pure_limits)
            .result
            .unwrap(),
        Value::Int(14)
    );

    let mut eval_journal = Journal::new();
    assert_eq!(
        f.step_func(eval_fn, &[Value::Int(7)], &eval_journal, &limits)
            .result
            .unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "fetch_score".to_string(),
                args: vec![Value::Int(7)],
            },
        }
    );
    eval_journal.push("fetch_score", vec![Value::Int(7)], Value::Int(11));
    assert_eq!(
        f.step_func(eval_fn, &[Value::Int(7)], &eval_journal, &limits)
            .result
            .unwrap(),
        StepResult::Done(Value::Int(22))
    );

    cache = IoCache::from_text(&cache.to_text()).expect("pipe partial IoCache snapshot parses");
    let cmd0 = term0.to_journal_command();
    journal.push(cmd0.name, cmd0.args, Value::Int(2));

    let step1 = f
        .step_cached(&args, &journal, &mut cache, &limits)
        .result
        .unwrap();
    let StepResult::Pipe {
        index: 1,
        terminal: term1,
    } = step1
    else {
        panic!("expected StepResult::Pipe at index 1");
    };
    let PipeTerminal::Count(pipe1) = &term1 else {
        panic!("expected PipeTerminal::Count at index 1");
    };
    let stages1: Vec<&PipeStage> = pipe1.stages().collect();
    let [PipeStage::EvalMap(cmd_eval_fn)] = stages1.as_slice() else {
        panic!("expected [EvalMap], got {stages1:?}");
    };

    let mut cmd_journal = Journal::new();
    assert_eq!(
        f.step_func(cmd_eval_fn, &[Value::Int(2)], &cmd_journal, &limits)
            .result
            .unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "charge_item".to_string(),
                args: vec![Value::text("usd"), Value::Int(2)],
            },
        }
    );
    cmd_journal.push(
        "charge_item",
        vec![Value::text("usd"), Value::Int(2)],
        Value::Int(200),
    );
    assert_eq!(
        f.step_func(cmd_eval_fn, &[Value::Int(2)], &cmd_journal, &limits)
            .result
            .unwrap(),
        StepResult::Done(Value::Int(200))
    );

    let cmd1 = term1.to_journal_command();
    journal.push(cmd1.name, cmd1.args, Value::Int(1));
    let expected = StepResult::Done(Value::Int(1));
    assert_eq!(
        f.step_cached(&args, &journal, &mut cache, &limits)
            .result
            .unwrap(),
        expected
    );
    assert_eq!(f.step(&args, &journal, &limits).result.unwrap(), expected);
}

#[test]
fn record_command_type_io_round_trips_journal_cache_and_rejects_mismatches() {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    let req_ty = CommandType::record(BTreeMap::from([
        ("id".to_string(), CommandType::Scalar(BoundaryType::Int)),
        ("name".to_string(), CommandType::Scalar(BoundaryType::Text)),
    ]));
    let item_ty = CommandType::record(BTreeMap::from([
        ("qty".to_string(), CommandType::Scalar(BoundaryType::Int)),
        ("tag".to_string(), CommandType::Scalar(BoundaryType::Text)),
    ]));
    let resp_ty = CommandType::record(BTreeMap::from([
        ("ok".to_string(), CommandType::Scalar(BoundaryType::Bool)),
        ("items".to_string(), CommandType::list(item_ty)),
        ("bonus".to_string(), CommandType::Option(BoundaryType::Int)),
    ]));

    let dialect = Dialect::new()
        .command(CommandSig::new("submit_order", vec![req_ty], resp_ty))
        .command(CommandSig::new(
            "audit_tag",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        ));

    let f = declare_with(
        &dialect,
        "record_order_flow",
        r#"(fn ^(io _) [id name]
             (let [{:keys [ok items bonus]} (! (submit_order {:id id :name name}))]
               (if ok
                 (match items
                   '() 0
                   (cons {:keys [qty tag]} _)
                     (+ qty (+ (! (audit_tag tag))
                               (match bonus nil 0 (some b) b))))
                 -1)))"#,
    )
    .unwrap();
    assert_eq!(f.signature().to_string(), "(int, text) -> (io int)");

    let art_text = f.to_artifact_text();
    let f = crate::CompiledFn::from_artifact_text(&art_text)
        .expect("record command sig artifact round-trips");

    let args = [Value::Int(7), Value::text("ada")];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    let expected_req = Value::record(BTreeMap::from([
        (Arc::from("id"), Value::Int(7)),
        (Arc::from("name"), Value::text("ada")),
    ]));

    let s0 = f.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        s0.result.unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "submit_order".to_string(),
                args: vec![expected_req.clone()],
            },
        }
    );

    let cache0_text = cache.to_text();
    let mut cache = IoCache::from_text(&cache0_text).expect("cache round-trip with record arg");

    let mut bad_field_ty_journal = Journal::new();
    bad_field_ty_journal.push(
        "submit_order",
        vec![expected_req.clone()],
        Value::record(BTreeMap::from([
            (Arc::from("ok"), Value::text("not-a-bool")),
            (Arc::from("items"), Value::list(vec![])),
            (Arc::from("bonus"), Value::nil()),
        ])),
    );
    assert_eq!(
        f.step(&args, &bad_field_ty_journal, &limits).result,
        Err(CallError::ResultType {
            index: 0,
            command: "submit_order".to_string(),
        })
    );

    let mut missing_field_journal = Journal::new();
    missing_field_journal.push(
        "submit_order",
        vec![expected_req.clone()],
        Value::record(BTreeMap::from([
            (Arc::from("ok"), Value::Bool(true)),
            (Arc::from("items"), Value::list(vec![])),
        ])),
    );
    assert_eq!(
        f.step(&args, &missing_field_journal, &limits).result,
        Err(CallError::ResultType {
            index: 0,
            command: "submit_order".to_string(),
        })
    );

    let mut extra_field_journal = Journal::new();
    extra_field_journal.push(
        "submit_order",
        vec![expected_req.clone()],
        Value::record(BTreeMap::from([
            (Arc::from("ok"), Value::Bool(true)),
            (Arc::from("items"), Value::list(vec![])),
            (Arc::from("bonus"), Value::nil()),
            (Arc::from("unexpected"), Value::Int(1)),
        ])),
    );
    assert_eq!(
        f.step(&args, &extra_field_journal, &limits).result,
        Err(CallError::ResultType {
            index: 0,
            command: "submit_order".to_string(),
        })
    );

    let mut map_instead_of_record_journal = Journal::new();
    map_instead_of_record_journal.push(
        "submit_order",
        vec![expected_req.clone()],
        Value::Map(imbl::OrdMap::new()),
    );
    assert_eq!(
        f.step(&args, &map_instead_of_record_journal, &limits)
            .result,
        Err(CallError::ResultType {
            index: 0,
            command: "submit_order".to_string(),
        })
    );

    let valid_resp = Value::record(BTreeMap::from([
        (Arc::from("ok"), Value::Bool(true)),
        (
            Arc::from("items"),
            Value::list(vec![Value::record(BTreeMap::from([
                (Arc::from("qty"), Value::Int(4)),
                (Arc::from("tag"), Value::text("priority")),
            ]))]),
        ),
        (Arc::from("bonus"), Value::some(Value::Int(6))),
    ]));
    journal.push("submit_order", vec![expected_req], valid_resp);

    let s1 = f.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        s1.result.unwrap(),
        StepResult::Command {
            index: 1,
            command: Command {
                name: "audit_tag".to_string(),
                args: vec![Value::text("priority")],
            },
        }
    );

    journal.push("audit_tag", vec![Value::text("priority")], Value::Int(10));

    let journal_text = journal.to_text();
    let replayed_journal =
        Journal::from_text(&journal_text).expect("journal with Value::Record round-trips");
    assert_eq!(replayed_journal, journal);

    let done_cached = f.step_cached(&args, &replayed_journal, &mut cache, &limits);
    assert_eq!(
        done_cached.result.unwrap(),
        StepResult::Done(Value::Int(20))
    );
    let done_replay = f.step(&args, &replayed_journal, &limits);
    assert_eq!(
        done_replay.result.unwrap(),
        StepResult::Done(Value::Int(20))
    );
}

#[test]
fn update_record_with_io_await_round_trips_io_cache_and_journal() {
    let dialect = Dialect::new().command(CommandSig::new(
        "fetch_bonus",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));

    let f = declare_with(
        &dialect,
        "update_record_io",
        r#"(fn ^(io _) [^int base ^text who]
             (let [user {:name who :score base}
                   updated (update user :score (fn [s] (+ s (! (fetch_bonus s)))))]
               (if (= (:name updated) who) (:score updated) -1)))"#,
    )
    .unwrap();
    assert_eq!(f.signature().to_string(), "(int, text) -> (io int)");

    let args = [Value::Int(10), Value::text("ada")];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    let s0 = f.step_cached(&args, &journal, &mut cache, &limits);
    assert_eq!(
        s0.result.unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "fetch_bonus".to_string(),
                args: vec![Value::Int(10)],
            },
        }
    );

    let cache_text = cache.to_text();
    assert!(
        cache_text.contains("update_record"),
        "expected update_record frame in IoCache snapshot, got: {cache_text}"
    );
    let mut restored_cache =
        IoCache::from_text(&cache_text).expect("IoCache with UpdateRecord frame round-trips");

    journal.push("fetch_bonus", vec![Value::Int(10)], Value::Int(5));
    let journal_text = journal.to_text();
    let replayed_journal = Journal::from_text(&journal_text).expect("journal round-trips");

    let done_cached = f.step_cached(&args, &replayed_journal, &mut restored_cache, &limits);
    assert_eq!(
        done_cached.result.unwrap(),
        StepResult::Done(Value::Int(15))
    );
    let done_replay = f.step(&args, &replayed_journal, &limits);
    assert_eq!(
        done_replay.result.unwrap(),
        StepResult::Done(Value::Int(15))
    );
}

#[cfg(feature = "pipe")]
#[test]
fn pipe_records_with_command_type_record_source_accessors_destructuring_and_sink() {
    use crate::{CompiledFn, Limits, PipeHead, PipeStage, PipeTerminal};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    let event_ty = CommandType::record(BTreeMap::from([
        ("amount".to_string(), CommandType::Scalar(BoundaryType::Int)),
        ("ok".to_string(), CommandType::Scalar(BoundaryType::Bool)),
        ("tag".to_string(), CommandType::Scalar(BoundaryType::Text)),
    ]));
    let summary_ty = CommandType::record(BTreeMap::from([
        ("label".to_string(), CommandType::Scalar(BoundaryType::Text)),
        ("total".to_string(), CommandType::Scalar(BoundaryType::Int)),
    ]));

    let dialect = Dialect::new()
        .pipe_source(CommandSig::new(
            "stream_events",
            vec![CommandType::Scalar(BoundaryType::Text)],
            event_ty,
        ))
        .command(CommandSig::new(
            "record_sink",
            vec![summary_ty],
            CommandType::Scalar(BoundaryType::Bool),
        ));

    let f = declare_with(
        &dialect,
        "pipe_record_blueprint",
        r#"(fn ^(io _) [^text topic ^int scale]
             (let [src (stream_events topic)
                   valid (pipe/filter src :ok)
                   summarized (pipe/map valid (fn [{:keys [amount tag]}]
                                                {:label tag :total (* amount scale)}))
                   sent (! (pipe/for_each summarized (fn ^(io _) [s] (! (record_sink s)))))
                   totals (! (pipe/fold (pipe/map summarized :total) 0 (fn [acc x] (+ acc x))))]
               (+ sent totals)))"#,
    )
    .expect("declare pipe_record_blueprint");
    assert_eq!(f.signature().to_string(), "(text, int) -> (io int)");

    let artifact_text = f.to_artifact_text();
    let f =
        CompiledFn::from_artifact_text(&artifact_text).expect("pipe record artifact round-trips");

    let args = [Value::text("orders"), Value::Int(3)];
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    let step0 = f.step_cached(&args, &journal, &mut cache, &limits);
    let StepResult::Pipe {
        index: 0,
        terminal: term0,
    } = step0.result.expect("step0 ok")
    else {
        panic!("expected StepResult::Pipe at index 0");
    };

    let PipeTerminal::ForEach { pipe, action } = &term0 else {
        panic!("expected PipeTerminal::ForEach");
    };
    let PipeHead::Source { name, args: sargs } = pipe.head() else {
        panic!("expected PipeHead::Source");
    };
    assert_eq!(name.as_ref(), "stream_events");
    assert_eq!(sargs.as_slice(), &[Value::text("orders")]);

    let stages: Vec<&PipeStage> = pipe.stages().collect();
    let [PipeStage::Filter(filter_fn), PipeStage::Map(map_fn)] = stages.as_slice() else {
        panic!("expected [Filter, Map], got {stages:?}");
    };

    let ev_ok = Value::record(BTreeMap::from([
        (Arc::from("amount"), Value::Int(4)),
        (Arc::from("ok"), Value::Bool(true)),
        (Arc::from("tag"), Value::text("rush")),
    ]));
    let ev_bad = Value::record(BTreeMap::from([
        (Arc::from("amount"), Value::Int(9)),
        (Arc::from("ok"), Value::Bool(false)),
        (Arc::from("tag"), Value::text("drop")),
    ]));
    let eval_limits = Limits::unbounded(DEFAULT_FUEL);
    assert_eq!(
        f.apply_func(filter_fn, std::slice::from_ref(&ev_ok), &eval_limits)
            .result
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        f.apply_func(filter_fn, &[ev_bad], &eval_limits)
            .result
            .unwrap(),
        Value::Bool(false)
    );

    let mapped = f.apply_func(map_fn, &[ev_ok], &eval_limits).result.unwrap();
    let expected_summary = Value::record(BTreeMap::from([
        (Arc::from("label"), Value::text("rush")),
        (Arc::from("total"), Value::Int(12)),
    ]));
    assert_eq!(mapped, expected_summary);

    let mut sink_journal = Journal::new();
    assert_eq!(
        f.step_func(
            action,
            std::slice::from_ref(&mapped),
            &sink_journal,
            &limits
        )
        .result
        .unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "record_sink".to_string(),
                args: vec![expected_summary.clone()],
            },
        }
    );
    sink_journal.push(
        "record_sink",
        vec![expected_summary.clone()],
        Value::Bool(true),
    );
    assert_eq!(
        f.step_func(action, &[mapped], &sink_journal, &limits)
            .result
            .unwrap(),
        StepResult::Done(Value::Bool(true))
    );

    let cmd0 = term0.to_journal_command();
    journal.push(cmd0.name, cmd0.args, Value::Int(1));

    let step1 = f.step_cached(&args, &journal, &mut cache, &limits);
    let StepResult::Pipe {
        index: 1,
        terminal: term1,
    } = step1.result.expect("step1 ok")
    else {
        panic!("expected StepResult::Pipe at index 1");
    };
    let PipeTerminal::Fold {
        pipe: fold_pipe, ..
    } = &term1
    else {
        panic!("expected PipeTerminal::Fold");
    };
    let fold_stages: Vec<&PipeStage> = fold_pipe.stages().collect();
    let [PipeStage::Filter(_), PipeStage::Map(_), PipeStage::Map(total_accessor)] =
        fold_stages.as_slice()
    else {
        panic!("expected [Filter, Map, Map(:total)], got {fold_stages:?}");
    };
    assert_eq!(
        f.apply_func(total_accessor, &[expected_summary], &eval_limits)
            .result
            .unwrap(),
        Value::Int(12)
    );

    let cmd1 = term1.to_journal_command();
    journal.push(cmd1.name, cmd1.args, Value::Int(12));
    assert_eq!(
        f.step_cached(&args, &journal, &mut cache, &limits)
            .result
            .unwrap(),
        StepResult::Done(Value::Int(13))
    );
}

#[test]
fn given_unit_command_when_invoked_direct_style_then_returns_io_unit_and_round_trips() {
    assert_eq!(CommandType::unit(), CommandType::Scalar(BoundaryType::Unit));
    assert!(CommandType::unit().matches_value(&Value::Unit));
    assert!(!CommandType::unit().matches_value(&Value::Int(0)));

    let dialect = Dialect::new().command(CommandSig::new(
        "log/info",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::unit(),
    ));

    let f = declare_with(
        &dialect,
        "log_once",
        "(fn ^(io _) [msg] (! (log/info msg)))",
    )
    .expect("direct-style log/info returning (io unit) should compile");
    assert_eq!(f.signature().to_string(), "(text) -> (io unit)");
    assert!(f.signature().ret_io);
    assert_eq!(f.signature().ret, BoundaryType::Unit);

    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let step0 = f.step(&[Value::text("hi")], &journal, &limits);
    assert_eq!(
        step0.result.expect("step0 command"),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "log/info".to_string(),
                args: vec![Value::text("hi")],
            },
        }
    );

    journal.push("log/info", vec![Value::text("hi")], Value::Unit);
    let journal_text = journal.to_text();
    let decoded_journal = Journal::from_text(&journal_text).expect("journal round-trip");
    let step1 = f.step(&[Value::text("hi")], &decoded_journal, &limits);
    assert_eq!(
        step1.result.expect("step1 done"),
        StepResult::Done(Value::Unit)
    );

    let restored = crate::CompiledFn::from_artifact_text(&f.to_artifact_text())
        .expect("io unit artifact round-trip");
    assert_eq!(restored.signature(), f.signature());
    assert_eq!(
        restored
            .step(&[Value::text("hi")], &decoded_journal, &limits)
            .result
            .expect("restored step done"),
        StepResult::Done(Value::Unit)
    );

    let f_multi = declare_with(
        &dialect,
        "log_twice",
        "(fn ^(io _) [a b] (let [_ (! (log/info a))] (! (log/info b))))",
    )
    .expect("multi-step direct-style returning (io unit) should compile");
    assert_eq!(f_multi.signature().to_string(), "(text, text) -> (io unit)");
    let mut cache = IoCache::new();
    let mut j2 = Journal::new();
    let s0 = f_multi.step_cached(
        &[Value::text("one"), Value::text("two")],
        &j2,
        &mut cache,
        &limits,
    );
    assert!(matches!(
        s0.result,
        Ok(StepResult::Command { index: 0, .. })
    ));
    j2.push("log/info", vec![Value::text("one")], Value::Unit);
    let s1 = f_multi.step_cached(
        &[Value::text("one"), Value::text("two")],
        &j2,
        &mut cache,
        &limits,
    );
    assert!(matches!(
        s1.result,
        Ok(StepResult::Command { index: 1, .. })
    ));
    let snap = cache.to_text();
    let mut restored_cache =
        IoCache::from_text(&snap).expect("cache snapshot with unit round-trip");
    j2.push("log/info", vec![Value::text("two")], Value::Unit);
    let s2 = f_multi.step_cached(
        &[Value::text("one"), Value::text("two")],
        &j2,
        &mut restored_cache,
        &limits,
    );
    assert_eq!(
        s2.result.expect("multi done"),
        StepResult::Done(Value::Unit)
    );
}

#[test]
fn given_any_record_command_when_called_with_varied_shapes_and_nested_values_then_steps_and_round_trips(
) {
    let dialect = Dialect::new().command(CommandSig::new(
        "db/insert",
        vec![
            CommandType::Scalar(BoundaryType::Text),
            CommandType::any_record(),
        ],
        CommandType::unit(),
    ));

    let src = r#"(fn ^(io _) [^int id]
        (let [tags '("a" "b")
              _ (! (db/insert "audit" {:entity id
                                       :msg "ok"
                                       :tags tags
                                       :opt (some 7)
                                       :m {"k" 2}
                                       :s #{"x"}
                                       :t [1 true]
                                       :nested {:k 9}}))]
          (! (db/insert "other" {:flag true :u unit}))))"#;
    let f = declare_with(&dialect, "insert_two", src)
        .expect("any_record command should accept different shapes and nested boundary values");
    assert_eq!(f.signature().to_string(), "(int) -> (io unit)");

    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();

    let s0 = f
        .step_cached(&[Value::Int(42)], &journal, &mut cache, &limits)
        .result
        .expect("step 0 command");
    let expected_rec0 = Value::record(BTreeMap::from([
        (Arc::from("entity"), Value::Int(42)),
        (Arc::from("msg"), Value::text("ok")),
        (
            Arc::from("tags"),
            Value::list(vec![Value::text("a"), Value::text("b")]),
        ),
        (Arc::from("opt"), Value::some(Value::Int(7))),
        (
            Arc::from("m"),
            Value::map(BTreeMap::from([(Key::Text(Arc::from("k")), Value::Int(2))])),
        ),
        (Arc::from("s"), Value::set(vec![Key::Text(Arc::from("x"))])),
        (
            Arc::from("t"),
            Value::tuple(vec![Value::Int(1), Value::Bool(true)]),
        ),
        (
            Arc::from("nested"),
            Value::record(BTreeMap::from([(Arc::from("k"), Value::Int(9))])),
        ),
    ]));
    assert_eq!(
        s0,
        StepResult::Command {
            index: 0,
            command: Command {
                name: "db/insert".to_string(),
                args: vec![Value::text("audit"), expected_rec0.clone()],
            },
        }
    );
    journal.push(
        "db/insert",
        vec![Value::text("audit"), expected_rec0],
        Value::Unit,
    );

    let cache_text = cache.to_text();
    let mut restored_cache = IoCache::from_text(&cache_text).expect("cache round-trip");
    let journal_text = journal.to_text();
    let mut restored_journal = Journal::from_text(&journal_text).expect("journal round-trip");

    let s1 = f
        .step_cached(
            &[Value::Int(42)],
            &restored_journal,
            &mut restored_cache,
            &limits,
        )
        .result
        .expect("step 1 command");
    let expected_rec1 = Value::record(BTreeMap::from([
        (Arc::from("flag"), Value::Bool(true)),
        (Arc::from("u"), Value::Unit),
    ]));
    assert_eq!(
        s1,
        StepResult::Command {
            index: 1,
            command: Command {
                name: "db/insert".to_string(),
                args: vec![Value::text("other"), expected_rec1.clone()],
            },
        }
    );
    restored_journal.push(
        "db/insert",
        vec![Value::text("other"), expected_rec1],
        Value::Unit,
    );
    let final_journal =
        Journal::from_text(&restored_journal.to_text()).expect("final journal round-trip");
    let s2 = f
        .step_cached(
            &[Value::Int(42)],
            &final_journal,
            &mut restored_cache,
            &limits,
        )
        .result
        .expect("step 2 done");
    assert_eq!(s2, StepResult::Done(Value::Unit));

    let artifact_text = f.to_artifact_text();
    assert!(artifact_text.contains("[\"open_record\" []]"));
    let restored_fn =
        crate::CompiledFn::from_artifact_text(&artifact_text).expect("artifact round-trip");
    assert_eq!(restored_fn.program.commands, f.program.commands);
    assert_eq!(
        restored_fn
            .step(&[Value::Int(42)], &final_journal, &limits)
            .result
            .expect("restored fn replay"),
        StepResult::Done(Value::Unit)
    );
}

#[test]
fn given_partially_typed_open_record_command_when_fields_match_or_mismatch_then_enforces_required_fields(
) {
    let req = BTreeMap::from([
        ("entity".to_string(), CommandType::Scalar(BoundaryType::Int)),
        (
            "meta".to_string(),
            CommandType::open_record(BTreeMap::from([(
                "source".to_string(),
                CommandType::Scalar(BoundaryType::Text),
            )])),
        ),
    ]);
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "db/write",
            vec![CommandType::open_record(req.clone())],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            "db/closed",
            vec![CommandType::record(BTreeMap::from([(
                "id".to_string(),
                CommandType::Scalar(BoundaryType::Int),
            )]))],
            CommandType::unit(),
        ));

    let ok_src = r#"(fn ^(io _) [id]
        (let [_ (! (db/write {:entity id :meta {:source "hook" :ver 2} :extra true}))]
          (! (db/closed {:id id}))))"#;
    let f = declare_with(&dialect, "write_ok", ok_src)
        .expect("partially typed open record should accept required fields plus extras");
    let artifact_text = f.to_artifact_text();
    assert!(artifact_text.contains("\"open_record\""));
    assert!(artifact_text.contains("\"record\""));
    let restored = crate::CompiledFn::from_artifact_text(&artifact_text)
        .expect("partial open_record round-trip");
    assert_eq!(restored.program.commands, f.program.commands);
    assert_eq!(
        restored.program.commands[0].params[0],
        CommandType::OpenRecord(req)
    );
    assert!(matches!(
        restored.program.commands[1].params[0],
        CommandType::Record(_)
    ));

    let missing_req = declare_with(
        &dialect,
        "missing_req",
        r#"(fn ^(io _) [] (! (db/write {:meta {:source "hook"}})))"#,
    );
    assert!(
        missing_req.is_err(),
        "missing required field :entity must fail"
    );

    let wrong_ty = declare_with(
        &dialect,
        "wrong_ty",
        r#"(fn ^(io _) [] (! (db/write {:entity "bad" :meta {:source "hook"}})))"#,
    );
    assert!(wrong_ty.is_err(), "wrong type for :entity must fail");

    let missing_nested = declare_with(
        &dialect,
        "missing_nested",
        r#"(fn ^(io _) [] (! (db/write {:entity 1 :meta {:ver 2}})))"#,
    );
    assert!(
        missing_nested.is_err(),
        "missing required nested field :source must fail"
    );
}

#[test]
fn given_open_record_command_when_invalid_args_passed_then_rejected_at_compile_time() {
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "db/insert",
            vec![
                CommandType::Scalar(BoundaryType::Text),
                CommandType::any_record(),
            ],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            "log/ping",
            vec![],
            CommandType::Scalar(BoundaryType::Int),
        ));

    assert!(
        declare_with(
            &dialect,
            "non_record",
            r#"(fn ^(io _) [] (! (db/insert "t" 42)))"#
        )
        .is_err(),
        "non-record argument must fail"
    );
    assert!(
        declare_with(
            &dialect,
            "with_closure",
            r#"(fn ^(io _) [] (! (db/insert "t" {:a 1 :f (fn [x] (+ x 1))})))"#
        )
        .is_err(),
        "record containing closure must fail"
    );
    assert!(
        declare_with(
            &dialect,
            "with_io_handle",
            r#"(fn ^(io _) [] (! (db/insert "t" {:a 1 :eff (log/ping)})))"#
        )
        .is_err(),
        "record containing io handle must fail"
    );
    assert!(
        declare_with(
            &dialect,
            "with_char",
            r#"(fn ^(io _) [] (! (db/insert "t" {:a 1 :c \a})))"#
        )
        .is_err(),
        "record containing char must fail"
    );
    assert!(
        declare_with(
            &dialect,
            "with_unresolved_nil",
            r#"(fn ^(io _) [] (! (db/insert "t" {:note nil})))"#
        )
        .is_err(),
        "record containing bare nil (unresolved Type::Var) must fail"
    );
    let unresolved_list = declare_with(
        &dialect,
        "with_unresolved_list",
        r#"(fn ^(io _) [] (let [xs '()] (! (db/insert "t" {:items xs}))))"#,
    );
    assert!(
        unresolved_list
            .as_ref()
            .is_err_and(|d| d.message.contains("unresolved type variable")),
        "record containing bare '() (unresolved Type::Var) must fail with unresolved type variable: {:?}",
        unresolved_list
    );
    assert!(
        declare_with(
            &dialect,
            "with_unresolved_param",
            r#"(fn ^(io _) [ev] (! (db/insert "t" ev)))"#
        )
        .is_err(),
        "unconstrained open-record parameter must fail"
    );

    let ok_concrete_nil = declare_with(
        &dialect,
        "concrete_nil",
        r#"(fn ^(io _) [flag] (! (db/insert "t" {:note (if flag (some 1) nil)})))"#,
    );
    assert!(
        ok_concrete_nil.is_ok(),
        "option with concrete element type should pass: {:?}",
        ok_concrete_nil.err()
    );

    let ok_num_default = declare_with(
        &dialect,
        "num_default",
        r#"(fn ^(io _) [x y] (! (db/insert "t" {:sum (+ x y)})))"#,
    );
    assert!(
        ok_num_default.is_ok(),
        "numeric defaulting inside open record should pass: {:?}",
        ok_num_default.err()
    );

    let ok_forwarded_open_param = declare_with(
        &dialect,
        "forward_open_param",
        r#"(fn ^(io _) [ev] (let [_ (str (:email ev) "!")] (! (db/insert "t" ev))))"#,
    );
    assert!(
        ok_forwarded_open_param.is_ok(),
        "open-record parameter with concrete accessed field should pass: {:?}",
        ok_forwarded_open_param.err()
    );
}

#[test]
fn given_open_record_command_type_when_matching_runtime_values_then_enforces_non_empty_and_boundary_values(
) {
    let any = CommandType::any_record();
    assert!(!any.matches_value(&Value::record(BTreeMap::new())));
    assert!(!any.matches_value(&Value::Int(1)));
    assert!(any.matches_value(&Value::record(BTreeMap::from([
        (Arc::from("a"), Value::Int(1)),
        (Arc::from("b"), Value::list(vec![Value::text("x")])),
    ]))));
    assert!(!any.matches_value(&Value::record(BTreeMap::from([(
        Arc::from("c"),
        Value::Char('x'),
    )]))));
    assert!(!any.matches_value(&Value::record(BTreeMap::from([(
        Arc::from("io"),
        Value::Io(crate::value::Io(Arc::new(crate::value::IoVal::Done(
            Value::Int(1),
        )))),
    )]))));

    let partial = CommandType::open_record(BTreeMap::from([(
        "id".to_string(),
        CommandType::Scalar(BoundaryType::Int),
    )]));
    assert!(!partial.matches_value(&Value::record(BTreeMap::new())));
    assert!(!partial.matches_value(&Value::record(BTreeMap::from([(
        Arc::from("other"),
        Value::Int(1),
    )]))));
    assert!(!partial.matches_value(&Value::record(BTreeMap::from([(
        Arc::from("id"),
        Value::text("wrong"),
    )]))));
    assert!(partial.matches_value(&Value::record(BTreeMap::from([
        (Arc::from("id"), Value::Int(5)),
        (Arc::from("extra"), Value::Unit),
    ]))));
    assert!(!partial.matches_value(&Value::record(BTreeMap::from([
        (Arc::from("id"), Value::Int(5)),
        (Arc::from("bad"), Value::Char('z')),
    ]))));
}

#[test]
fn given_invalid_command_sig_when_declaring_then_emits_diagnostic() {
    let open_boundary =
        BoundaryType::open_record(BTreeMap::from([("id".to_string(), BoundaryType::Int)]));

    let invalid_cases = vec![
        CommandSig::new("ret_open", vec![], CommandType::any_record()),
        CommandSig::new(
            "ret_list_open",
            vec![],
            CommandType::list(CommandType::any_record()),
        ),
        CommandSig::new(
            "ret_tuple_open",
            vec![],
            CommandType::tuple(vec![
                CommandType::Scalar(BoundaryType::Int),
                CommandType::any_record(),
            ]),
        ),
        CommandSig::new(
            "ret_map_open",
            vec![],
            CommandType::map(KeyType::Text, CommandType::any_record()),
        ),
        CommandSig::new(
            "ret_record_open",
            vec![],
            CommandType::record(BTreeMap::from([(
                "inner".to_string(),
                CommandType::any_record(),
            )])),
        ),
        CommandSig::new(
            "param_scalar_open",
            vec![CommandType::Scalar(open_boundary.clone())],
            CommandType::unit(),
        ),
        CommandSig::new(
            "param_option_open",
            vec![CommandType::Option(open_boundary.clone())],
            CommandType::unit(),
        ),
        CommandSig::new(
            "param_nested_scalar_open",
            vec![CommandType::list(CommandType::Scalar(
                open_boundary.clone(),
            ))],
            CommandType::unit(),
        ),
        CommandSig::new(
            "ret_scalar_open",
            vec![],
            CommandType::Scalar(open_boundary.clone()),
        ),
        CommandSig::new(
            "ret_option_open",
            vec![],
            CommandType::Option(open_boundary),
        ),
    ];

    for sig in invalid_cases {
        let name = sig.name.clone();
        let dialect = Dialect::new().command(sig);
        let res = declare_with(&dialect, "noop", "(fn [x] (+ x 1))");
        assert!(
            res.is_err(),
            "invalid command sig `{name}` must emit Diagnostic at declare time"
        );
    }

    let valid_dialect = Dialect::new().command(CommandSig::new(
        "db/insert",
        vec![CommandType::any_record()],
        CommandType::unit(),
    ));
    let f = declare_with(
        &valid_dialect,
        "f",
        r#"(fn ^(io _) [] (! (db/insert {:a 1})))"#,
    )
    .expect("valid open_record command");
    let bad_ret_artifact = f
        .to_artifact_text()
        .replace(":ret [\"scalar\" \"unit\"]", ":ret [\"open_record\" []]");
    assert!(
        crate::CompiledFn::from_artifact_text(&bad_ret_artifact).is_err(),
        "artifact decoder must reject open_record in command :ret"
    );
    let bad_scalar_artifact = f.to_artifact_text().replace(
        ":params [[\"open_record\" []]]",
        ":params [[\"scalar\" [\"open_record\" [[\"id\" \"int\"]]]]]",
    );
    assert!(
        crate::CompiledFn::from_artifact_text(&bad_scalar_artifact).is_err(),
        "artifact decoder must reject BoundaryType::OpenRecord inside CommandType::Scalar"
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_open_record_pipe_source_when_declared_then_accepts_params_and_rejects_ret_and_pipe_field()
{
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "db/insert",
            vec![CommandType::any_record()],
            CommandType::unit(),
        ))
        .pipe_source(CommandSig::new(
            "events/query",
            vec![CommandType::any_record()],
            CommandType::Scalar(BoundaryType::Int),
        ));

    let src = r#"(fn ^(io _) []
        (let [n (! (pipe/count (events/query {:table "users" :limit 10})))]
          (let [m (! (pipe/count (events/query {:active true})))]
            (+ n m))))"#;
    let f = declare_with(&dialect, "query_both", src)
        .expect("pipe_source with any_record param should accept varied shapes");
    let artifact_text = f.to_artifact_text();
    let restored = crate::CompiledFn::from_artifact_text(&artifact_text)
        .expect("pipe_source artifact round-trip");
    assert_eq!(restored.program.pipe_sources, f.program.pipe_sources);

    let with_pipe_field = declare_with(
        &dialect,
        "with_pipe_field",
        r#"(fn ^(io _) [] (! (db/insert {:p (events/query {:table "x"})})))"#,
    );
    assert!(
        with_pipe_field.is_err(),
        "record containing pipe handle must fail"
    );

    let bad_ret_pipe = Dialect::new().pipe_source(CommandSig::new(
        "bad/src",
        vec![],
        CommandType::any_record(),
    ));
    assert!(
        declare_with(&bad_ret_pipe, "noop", "(fn [x] (+ x 1))").is_err(),
        "pipe_source returning OpenRecord must emit Diagnostic"
    );

    let bad_nested_ret_pipe = Dialect::new().pipe_source(CommandSig::new(
        "bad/src_list",
        vec![],
        CommandType::list(CommandType::any_record()),
    ));
    assert!(
        declare_with(&bad_nested_ret_pipe, "noop", "(fn [x] (+ x 1))").is_err(),
        "pipe_source returning List(OpenRecord) must emit Diagnostic"
    );

    let open_boundary =
        BoundaryType::open_record(BTreeMap::from([("id".to_string(), BoundaryType::Int)]));
    let bad_param_pipe = Dialect::new().pipe_source(CommandSig::new(
        "bad/src_param",
        vec![CommandType::Option(open_boundary)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    assert!(
        declare_with(&bad_param_pipe, "noop", "(fn [x] (+ x 1))").is_err(),
        "pipe_source with BoundaryType::OpenRecord inside Option must emit Diagnostic"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_module_with_open_record_command_when_helper_called_then_checks_each_call_site() {
    let dialect = Dialect::new().command(CommandSig::new(
        "db/insert",
        vec![CommandType::any_record()],
        CommandType::unit(),
    ));

    let ok_mod = crate::declare_module(
        &dialect,
        "ok_mod",
        r#"
        (def log-it (fn ^(io _) [r] (! (db/insert r))))
        (def main (fn ^(io _) []
          (let [_ (! (log-it {:a 1}))]
            (! (log-it {:b "ok" :nested {:x true}})))))
        "#,
    );
    assert!(
        ok_mod.is_ok(),
        "polymorphic module helper forwarding to any_record should pass: {:?}",
        ok_mod.err()
    );

    let bad_mod = crate::declare_module(
        &dialect,
        "bad_mod",
        r#"
        (def log-it (fn ^(io _) [r] (! (db/insert r))))
        (def main (fn ^(io _) []
          (! (log-it {:a 1 :f (fn [x] (+ x 1))}))))
        "#,
    );
    assert!(
        bad_mod.is_err(),
        "module helper called with closure field must fail"
    );

    let invalid_dialect = Dialect::new().command(CommandSig::new(
        "bad/ret",
        vec![],
        CommandType::any_record(),
    ));
    assert!(
        crate::declare_module(&invalid_dialect, "bad_sig", "(def f (fn [x] (+ x 1)))").is_err(),
        "declare_module must reject invalid CommandSig"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_module_open_record_command_with_polymorphic_and_unresolved_field_then_rejected() {
    let dialect = Dialect::new().command(CommandSig::new(
        "db/insert",
        vec![
            CommandType::Scalar(BoundaryType::Text),
            CommandType::any_record(),
        ],
        CommandType::unit(),
    ));

    let num_and_nil = crate::declare_module(
        &dialect,
        "num_and_nil",
        r#"(def f (fn ^(io _) [x y] (! (db/insert "t" {:sum (+ x y) :note nil}))))"#,
    );
    assert!(
        num_and_nil.is_err(),
        "declare_module must reject unresolved :note nil alongside polymorphic numeric params"
    );

    let open_rec_and_nil = crate::declare_module(
        &dialect,
        "open_rec_and_nil",
        r#"(def f (fn ^(io _) [ev] (let [_ (str (:email ev) "!")] (! (db/insert "t" {:ev ev :note nil})))))"#,
    );
    assert!(
        open_rec_and_nil.is_err(),
        "declare_module must reject unresolved :note nil alongside open-record param"
    );

    let ok_num_mod = crate::declare_module(
        &dialect,
        "ok_num_mod",
        r#"(def f (fn ^(io _) [x y] (! (db/insert "t" {:sum (+ x y)}))))"#,
    )
    .expect("polymorphic numeric param without unresolved field should compile in module");
    assert!(
        ok_num_mod.get("f").is_some(),
        "defaulted numeric function should be exported"
    );

    let let_capture_ok = declare_with(
        &dialect,
        "let_capture_ok",
        r#"(fn ^(io _) [^int x] (let [g (fn ^(io _) [y] (! (db/insert "t" {:x x :y y})))] (! (g 1))))"#,
    );
    assert!(
        let_capture_ok.is_ok(),
        "let-generalized helper capturing outer env var should pass: {:?}",
        let_capture_ok.err()
    );

    let let_escaping_nil = declare_with(
        &dialect,
        "let_escaping_nil",
        r#"(fn ^(io _) [^int x] (let [g (fn ^(io _) [y] (! (db/insert "t" {:x x :y y :note nil})))] (! (g 1))))"#,
    );
    assert!(
        let_escaping_nil.is_err(),
        "let-generalized helper with unresolved :note nil must fail"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_io_commands_and_open_record_with_defdata_variants_when_stepped_then_journal_and_iocache_round_trip(
) {
    let event_variants = BTreeMap::from([
        ("Pending".to_string(), None),
        (
            "Signup".to_string(),
            Some(BoundaryType::Record(BTreeMap::from([(
                "email".to_string(),
                BoundaryType::Text,
            )]))),
        ),
        ("Deleted".to_string(), Some(BoundaryType::Int)),
    ]);
    let outcome_variants = BTreeMap::from([
        ("Ok".to_string(), None),
        ("Err".to_string(), Some(BoundaryType::Text)),
    ]);

    let dialect = Dialect::new()
        .command(CommandSig::new(
            "events/dispatch",
            vec![CommandType::enum_type("Event", event_variants.clone())],
            CommandType::enum_type("Outcome", outcome_variants.clone()),
        ))
        .command(CommandSig::new(
            "audit/record",
            vec![CommandType::open_record(BTreeMap::from([(
                "seq".to_string(),
                CommandType::Scalar(BoundaryType::Int),
            )]))],
            CommandType::unit(),
        ));

    let source = r#"
(defdata Event
  Pending
  (Signup {:email text})
  (Deleted int))

(defdata Outcome
  Ok
  (Err text))

(def process_event (fn ^(io text) [^Event ev]
  (let [_ (! (audit/record {:seq 1 :event ev}))
        out (! (events/dispatch ev))]
    (match out
      Outcome/Ok "dispatched"
      (Outcome/Err reason) (str "failed:" reason)))))
"#;

    let module = crate::declare_module(&dialect, "event_io", source)
        .unwrap_or_else(|d| panic!("{}", d.render("event_io", source)));
    let func = module.get("process_event").expect("process_event exported");
    assert_eq!(func.signature().to_string(), "(Event) -> (io text)");

    let artifact_text = func.to_artifact_text();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let signup_ev = Value::variant(
        "Event",
        "Signup",
        Some(Value::record(BTreeMap::from([(
            std::sync::Arc::from("email"),
            Value::text("ada@klisp.dev"),
        )]))),
    );
    let args = [signup_ev.clone()];

    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let mut active =
        crate::CompiledFn::from_artifact_text(&artifact_text).expect("artifact restore");
    let mut seen_commands = Vec::new();

    let final_val = loop {
        match active
            .step_cached(&args, &journal, &mut cache, &limits)
            .result
        {
            Ok(StepResult::Done(v)) => break v,
            Ok(StepResult::Command { command, .. }) => {
                seen_commands.push(command.name.clone());
                match command.name.as_str() {
                    "audit/record" => {
                        assert_eq!(
                            command.args,
                            vec![Value::record(BTreeMap::from([
                                (std::sync::Arc::from("event"), signup_ev.clone()),
                                (std::sync::Arc::from("seq"), Value::Int(1)),
                            ]))]
                        );
                        journal.push(command.name, command.args, Value::Unit);
                    }
                    "events/dispatch" => {
                        assert_eq!(command.args, vec![signup_ev.clone()]);
                        journal.push(
                            command.name,
                            command.args,
                            Value::variant("Outcome", "Err", Some(Value::text("rate-limited"))),
                        );
                    }
                    other => panic!("unexpected command: {other}"),
                }

                journal = Journal::from_text(&journal.to_text()).expect("journal EDN round-trip");
                cache = IoCache::from_text(&cache.to_text()).expect("IoCache round-trip");
                active = crate::CompiledFn::from_artifact_text(&artifact_text)
                    .expect("artifact restore");
            }
            other => panic!("unexpected step result: {other:?}"),
        }
    };

    assert_eq!(seen_commands, vec!["audit/record", "events/dispatch"]);
    assert_eq!(final_val, Value::text("failed:rate-limited"));

    // Full replay from deserialized Journal without IoCache must match.
    let replayed = active.step(&args, &journal, &limits).result.unwrap();
    assert_eq!(
        replayed,
        StepResult::Done(Value::text("failed:rate-limited"))
    );
}

#[cfg(all(feature = "modules", feature = "pipe"))]
#[test]
fn given_pipe_source_with_command_type_enum_when_compiled_and_stepped_then_variants_flow_through_pipe(
) {
    let filter_variants =
        BTreeMap::from([("All".to_string(), None), ("OnlyErrors".to_string(), None)]);
    let event_variants = BTreeMap::from([
        ("Pending".to_string(), None),
        ("Error".to_string(), Some(BoundaryType::Text)),
    ]);

    let dialect = Dialect::new().pipe_source(CommandSig::new(
        "stream/events",
        vec![CommandType::enum_type("Filter", filter_variants)],
        CommandType::enum_type("Event", event_variants),
    ));

    let source = r#"
(defdata Filter All OnlyErrors)
(defdata Event Pending (Error text))

(def collect_labels (fn ^(io (list text)) [^Filter flt]
  (pipe/collect
    (pipe/map
      (stream/events flt)
      (fn [ev]
        (match ev
          Event/Pending "pending"
          (Event/Error msg) (str "err:" msg)))))))
"#;

    let module = crate::declare_module(&dialect, "pipe_adt", source)
        .unwrap_or_else(|d| panic!("{}", d.render("pipe_adt", source)));
    let func = module
        .get("collect_labels")
        .expect("collect_labels exported");
    assert_eq!(func.signature().to_string(), "(Filter) -> (io (list text))");

    let restored = crate::CompiledFn::from_artifact_text(&func.to_artifact_text())
        .expect("pipe enum artifact round-trip");
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let apply_limits = crate::Limits::unbounded(DEFAULT_FUEL);
    let flt = Value::variant("Filter", "OnlyErrors", None);

    for f in [func, &restored] {
        match f
            .step(std::slice::from_ref(&flt), &Journal::new(), &limits)
            .result
        {
            Ok(StepResult::Pipe {
                terminal: crate::PipeTerminal::Collect(pipe),
                ..
            }) => {
                assert!(pipe.reads_host_source());
                let stages: Vec<&crate::PipeStage> = pipe.stages().collect();
                assert_eq!(stages.len(), 1);
                let crate::PipeStage::Map(mapper) = stages[0] else {
                    panic!("expected PipeStage::Map, got {:?}", stages[0]);
                };
                let pending_out = f
                    .apply_func(
                        mapper,
                        &[Value::variant("Event", "Pending", None)],
                        &apply_limits,
                    )
                    .result
                    .unwrap();
                assert_eq!(pending_out, Value::text("pending"));
                let err_out = f
                    .apply_func(
                        mapper,
                        &[Value::variant("Event", "Error", Some(Value::text("boom")))],
                        &apply_limits,
                    )
                    .result
                    .unwrap();
                assert_eq!(err_out, Value::text("err:boom"));
            }
            other => panic!("expected StepResult::Pipe(Collect), got {other:?}"),
        }
    }
}

#[test]
fn given_command_type_any_when_called_with_char_and_polymorphic_empties_then_steps_and_round_trips()
{
    let record_ty = CommandType::record(BTreeMap::from([
        ("label".to_string(), CommandType::Scalar(BoundaryType::Text)),
        ("actual".to_string(), CommandType::Any),
    ]));
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "inspect",
            vec![CommandType::Any],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            "inspect/rec",
            vec![record_ty],
            CommandType::unit(),
        ));

    let src = r#"(fn ^(io _) []
      (let [_ (! (inspect \a))
            _ (! (inspect (chars "ab")))
            _ (! (inspect {\a 1}))
            _ (! (inspect #{\a \b}))
            _ (! (inspect nil))
            _ (! (inspect '()))
            _ (! (inspect {}))
            _ (! (inspect #{}))
            _ (! (inspect/rec {:label "nil" :actual (car '())}))]
        unit))"#;

    let f = declare_with(&dialect, "any_cmd", src)
        .unwrap_or_else(|d| panic!("{}", d.render("any_cmd", src)));
    let restored = crate::CompiledFn::from_artifact_text(&f.to_artifact_text())
        .expect("CommandType::Any artifact round-trip");

    let expected = [
        ("inspect", vec![Value::Char('a')]),
        (
            "inspect",
            vec![Value::list(vec![Value::Char('a'), Value::Char('b')])],
        ),
        (
            "inspect",
            vec![Value::map([(Key::Char('a'), Value::Int(1))])],
        ),
        (
            "inspect",
            vec![Value::set([Key::Char('a'), Key::Char('b')])],
        ),
        ("inspect", vec![Value::nil()]),
        ("inspect", vec![Value::list(vec![])]),
        ("inspect", vec![Value::map([])]),
        ("inspect", vec![Value::set([])]),
        (
            "inspect/rec",
            vec![Value::record(BTreeMap::from([
                (Arc::from("actual"), Value::nil()),
                (Arc::from("label"), Value::text("nil")),
            ]))],
        ),
    ];

    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    for func in [&f, &restored] {
        let mut journal = Journal::new();
        for (idx, (name, args)) in expected.iter().enumerate() {
            let step = func.step(&[], &journal, &limits);
            let StepResult::Command { index, command } = step.result.unwrap() else {
                panic!("expected command at step {idx}");
            };
            assert_eq!(index, idx);
            assert_eq!(command.name, *name);
            assert_eq!(command.args, *args);
            journal.push(command.name, command.args, Value::Unit);
            journal = Journal::from_text(&journal.to_text()).expect("journal round-trip");
        }
        let done = func.step(&[], &journal, &limits);
        assert_eq!(done.result.unwrap(), StepResult::Done(Value::Unit));
    }
}

#[test]
fn given_command_type_any_when_passed_function_or_io_handle_then_declare_refuses() {
    let dialect = Dialect::new().command(CommandSig::new(
        "inspect",
        vec![CommandType::Any],
        CommandType::unit(),
    ));

    let fn_err = declare_with(
        &dialect,
        "bad_fn",
        "(fn ^(io _) [] (! (inspect (fn [x] (+ x 1)))))",
    )
    .unwrap_err();
    assert!(
        fn_err.message.contains("function"),
        "expected function rejection, got: {}",
        fn_err.message
    );

    let nested_fn_err = declare_with(
        &dialect,
        "bad_nested_fn",
        "(fn ^(io _) [] (! (inspect {:f (fn [x] (+ x 1))})))",
    )
    .unwrap_err();
    assert!(
        nested_fn_err.message.contains("function"),
        "expected nested function rejection, got: {}",
        nested_fn_err.message
    );

    let io_err = declare_with(
        &dialect,
        "bad_io",
        "(fn ^(io _) [] (! (inspect (io/done 1))))",
    )
    .unwrap_err();
    assert!(
        io_err.message.contains("`io`"),
        "expected io handle rejection, got: {}",
        io_err.message
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_command_type_any_when_passed_pipe_handle_then_declare_refuses() {
    let dialect = Dialect::new().command(CommandSig::new(
        "inspect",
        vec![CommandType::Any],
        CommandType::unit(),
    ));

    let pipe_err = declare_with(
        &dialect,
        "bad_pipe",
        "(fn ^(io _) [] (! (inspect (pipe/from_list '(1 2)))))",
    )
    .unwrap_err();
    assert!(
        pipe_err.message.contains("`pipe`"),
        "expected pipe handle rejection, got: {}",
        pipe_err.message
    );
}

#[test]
fn given_command_type_any_in_return_position_then_validate_and_artifact_decode_refuse() {
    let ret_cases = [
        ("direct", CommandType::Any),
        ("list", CommandType::list(CommandType::Any)),
        (
            "tuple",
            CommandType::tuple(vec![
                CommandType::Scalar(BoundaryType::Int),
                CommandType::Any,
            ]),
        ),
        ("map", CommandType::map(KeyType::Text, CommandType::Any)),
        (
            "record",
            CommandType::record(BTreeMap::from([("v".to_string(), CommandType::Any)])),
        ),
    ];

    for (label, ret) in ret_cases {
        let dialect = Dialect::new().command(CommandSig::new("bad_ret", vec![], ret));
        let err = declare_with(&dialect, "f", "(fn ^(io _) [] (! (bad_ret)))").unwrap_err();
        assert!(
            err.message.contains("CommandType::Any"),
            "case `{label}` expected CommandType::Any error, got: {}",
            err.message
        );
    }

    let ok_dialect = Dialect::new().command(CommandSig::new(
        "ping",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::unit(),
    ));
    let f = declare_with(&ok_dialect, "f", "(fn ^(io _) [] (! (ping 1)))").unwrap();
    let tampered = f
        .to_artifact_text()
        .replace(r#"["scalar" "unit"]"#, r#"["any"]"#);
    assert!(
        crate::CompiledFn::from_artifact_text(&tampered).is_err(),
        "artifact decoder must reject CommandType::Any in return position"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_polymorphic_module_helper_forwarding_to_command_type_any_then_values_pass_and_handles_fail(
) {
    let dialect = Dialect::new().command(CommandSig::new(
        "inspect",
        vec![CommandType::Any],
        CommandType::unit(),
    ));

    let ok_src = r#"
(def send (fn ^(io _) [x] (! (inspect x))))
(def run (fn ^(io _) [] (let [_ (! (send \a)) _ (! (send nil))] unit)))
"#;
    crate::declare_module(&dialect, "m_ok", ok_src)
        .unwrap_or_else(|d| panic!("{}", d.render("m_ok", ok_src)));

    let bad_src = r#"
(def send (fn ^(io _) [x] (! (inspect x))))
(def run (fn ^(io _) [] (! (send (fn [n] (+ n 1))))))
"#;
    let err = crate::declare_module(&dialect, "m_bad", bad_src).unwrap_err();
    assert!(
        err.message.contains("function"),
        "expected function rejection through polymorphic helper, got: {}",
        err.message
    );
}

#[test]
fn given_command_type_any_when_matching_values_then_accepts_chars_and_rejects_handles() {
    let any = CommandType::Any;
    assert!(any.matches_value(&Value::Int(1)));
    assert!(any.matches_value(&Value::Char('z')));
    assert!(any.matches_value(&Value::nil()));
    assert!(any.matches_value(&Value::list(vec![Value::Char('a')])));
    assert!(any.matches_value(&Value::map([(Key::Char('k'), Value::Char('v'))])));
    assert!(any.matches_value(&Value::set([Key::Char('s')])));
    assert!(any.matches_value(&Value::record(BTreeMap::from([(
        Arc::from("c"),
        Value::Char('c'),
    )]))));
    assert!(!any.matches_value(&Value::record(BTreeMap::new())));

    let io_val = Value::Io(crate::value::Io(Arc::new(crate::value::IoVal::Done(
        Value::Int(1),
    ))));
    assert!(!any.matches_value(&io_val));
}

#[test]
fn given_host_record_with_whitespace_or_bracket_keys_when_journal_round_trips_then_keys_survive() {
    let rec = Value::record(BTreeMap::from([
        (Arc::from("normal"), Value::Int(1)),
        (Arc::from("has space"), Value::Int(2)),
        (Arc::from("br[0]"), Value::Int(3)),
        (Arc::from("q\"uote\\"), Value::Int(4)),
    ]));
    let mut journal = Journal::new();
    journal.push("log", vec![rec.clone()], Value::Unit);
    let text = journal.to_text();
    let restored = Journal::from_text(&text)
        .unwrap_or_else(|e| panic!("journal failed to round-trip `{text}`: {e:?}"));
    assert_eq!(restored.entries()[0].args[0], rec);
}

#[test]
fn given_direct_style_io_helper_with_await_fail_when_passed_to_io_catch_then_direct_call_escapes_and_deferred_call_is_caught(
) {
    let dialect = Dialect::new();
    let direct = declare_with(
        &dialect,
        "direct_escape",
        r#"(fn ^(io int) []
             (let [d1 (fn ^(io int) [] (! (io/fail "deep")))]
               (! (io/catch (d1) (fn [_] (io/done 99))))))"#,
    )
    .unwrap();
    let escaped = direct
        .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
        .result;
    assert_eq!(escaped, Err(CallError::IoError("deep".to_string())));

    let deferred = declare_with(
        &dialect,
        "deferred_catch",
        r#"(fn ^(io int) []
             (let [d1 (fn ^(io int) [] (! (io/fail "deep")))]
               (! (io/catch (io/then (io/done unit) (fn [_] (d1)))
                            (fn [_] (io/done 99))))))"#,
    )
    .unwrap();
    let caught = deferred
        .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
        .result;
    assert_eq!(caught, Ok(StepResult::Done(Value::Int(99))));
}

#[test]
fn given_10000_commands_when_stepped_with_cache_then_replay_stays_linear_and_diverged_clone_invalidates_cache(
) {
    let dialect = Dialect::new().command(CommandSig::new(
        "tick",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let f = declare_with(
        &dialect,
        "many_ticks",
        r#"(fn ^(io int) [^int n]
             (loop [i 0 acc 0]
               (if (>= i n)
                 acc
                 (recur (+ i 1) (+ acc (! (tick i)))))))"#,
    )
    .unwrap();
    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let limits = ChainLimits {
        limits: crate::Limits::unbounded(5_000_000),
        max_steps: 20_000,
        fuel_spent: 0,
    };
    let n = 10_000i64;
    let mut count = 0usize;
    loop {
        match f
            .step_cached(&[Value::Int(n)], &journal, &mut cache, &limits)
            .result
        {
            Ok(StepResult::Command { command, .. }) => {
                count += 1;
                journal.push(command.name, command.args, Value::Int(1));
            }
            Ok(StepResult::Done(val)) => {
                assert_eq!(val, Value::Int(n));
                break;
            }
            other => panic!("unexpected step at {count}: {other:?}"),
        }
    }
    assert_eq!(count, n as usize);

    let mut j1 = Journal::new();
    let mut c1 = IoCache::new();
    let s0 = f
        .step_cached(&[Value::Int(2)], &j1, &mut c1, &limits)
        .result;
    assert!(matches!(s0, Ok(StepResult::Command { index: 0, .. })));
    j1.push("tick", vec![Value::Int(0)], Value::Int(10));
    let s1 = f
        .step_cached(&[Value::Int(2)], &j1, &mut c1, &limits)
        .result;
    assert!(matches!(s1, Ok(StepResult::Command { index: 1, .. })));

    let mut diverged = Journal::new();
    diverged.push("tick", vec![Value::Int(0)], Value::Int(99));
    diverged.push("tick", vec![Value::Int(1)], Value::Int(1));
    let res = f
        .step_cached(&[Value::Int(2)], &diverged, &mut c1, &limits)
        .result;
    assert_eq!(res, Ok(StepResult::Done(Value::Int(100))));
}

#[test]
fn given_v1_io_cache_snapshot_when_resumed_on_v2_artifact_then_matching_digest_resumes_and_escaped_literal_mismatch_replays(
) {
    let dialect = post_dialect();
    let f = declare_with(
        &dialect,
        "format_reply",
        r#"(fn ^(io _) [url]
             (io/then (post url "ping")
                      (fn [status]
                        (io/done (if (= status 200) "ok\ndone" "err\nfail")))))"#,
    )
    .unwrap();
    let artifact_text = f.to_artifact_text();
    assert!(artifact_text.starts_with("{:version 3 "));

    let args = [Value::text("https://example.test")];
    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);

    let s0 = f.step_cached(&args, &journal, &mut cache, &limits);
    assert!(matches!(
        s0.result,
        Ok(StepResult::Command { index: 0, .. })
    ));

    let v2_snap = cache.to_text();
    assert!(v2_snap.starts_with("{:version 2 "));
    assert_eq!(
        IoCache::from_text(&v2_snap.replacen("{:version 2 ", "{:version 1 ", 1)).unwrap_err(),
        crate::ArtifactError::UnsupportedVersion(1)
    );

    journal.push(
        "post",
        vec![Value::text("https://example.test"), Value::text("ping")],
        Value::Int(200),
    );

    let mut restored_matching = IoCache::from_text(&v2_snap).expect("v2 IoCache snapshot loads");
    let resumed = f.step_cached(&args, &journal, &mut restored_matching, &limits);
    let cold = f.step(&args, &journal, &limits);
    assert_eq!(
        resumed.result,
        Ok(StepResult::Done(Value::text("ok\ndone")))
    );
    assert_eq!(resumed.result, cold.result);
    assert!(
        resumed.fuel_used < cold.fuel_used,
        "matching v1 snapshot fuel {} must be less than cold replay fuel {}",
        resumed.fuel_used,
        cold.fuel_used
    );

    let pre_decode_f = declare_with(
        &dialect,
        "format_reply",
        r#"(fn ^(io _) [url]
             (io/then (post url "ping")
                      (fn [status]
                        (io/done (if (= status 200) "ok\\ndone" "err\\nfail")))))"#,
    )
    .unwrap();
    let mut stale_cache = IoCache::new();
    let stale_s0 = pre_decode_f.step_cached(&args, &Journal::new(), &mut stale_cache, &limits);
    assert!(matches!(
        stale_s0.result,
        Ok(StepResult::Command { index: 0, .. })
    ));
    let stale_v2_snap = stale_cache.to_text();
    assert!(stale_v2_snap.starts_with("{:version 2 "));

    let mut restored_stale =
        IoCache::from_text(&stale_v2_snap).expect("v2 IoCache snapshot with old digest loads");
    let replayed = f.step_cached(&args, &journal, &mut restored_stale, &limits);
    assert_eq!(
        replayed.result,
        Ok(StepResult::Done(Value::text("ok\ndone")))
    );
}
