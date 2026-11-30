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
fn pipe_chain(stages: usize) -> Result<Value, klisp::CallError> {
    on_host_thread(move || {
        let f = declare(
            "stages",
            "(fn ^(io _) [s] (let [p (fold (fn [c p] (pipe/map p (fn [x] (+ x 1)))) (pipe/from_list '(0)) (chars s))] (! (pipe/count p))))",
        )
        .expect("declares");
        let text = "a".repeat(stages);
        f.call(&[Value::text(&text)], &Limits::unbounded(10_000_000))
            .result
    })
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_chained_past_the_stage_cap_when_called_on_a_host_thread_then_it_is_a_body_error() {
    let err = pipe_chain(10_000).expect_err("refused");
    assert!(
        format!("{err:?}").contains("stages"),
        "expected the stage cap, got {err:?}"
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_at_the_stage_cap_when_called_on_a_host_thread_then_it_does_not_overflow() {
    let _ = pipe_chain(klisp::MAX_PIPE_DEPTH - 1);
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
