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
