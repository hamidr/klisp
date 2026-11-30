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
