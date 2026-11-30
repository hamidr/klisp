use klisp::{declare, CompiledFn, Limits, SourceLimits, Value, DEFAULT_MAX_SOURCE_BYTES};

const HOST_THREAD_STACK: usize = 2 * 1024 * 1024;

fn largest_within_source_cap(build: impl Fn(usize) -> String) -> String {
    let mut n = 1;
    while build(n * 2).len() <= DEFAULT_MAX_SOURCE_BYTES {
        n *= 2;
    }
    let mut step = n / 2;
    while step > 0 {
        if build(n + step).len() <= DEFAULT_MAX_SOURCE_BYTES {
            n += step;
        }
        step /= 2;
    }
    build(n)
}

fn cond_chain(clauses: usize) -> String {
    let mut s = String::from("(fn [x] (cond");
    for i in 0..clauses {
        s.push_str(&format!(" (= x {i}) {i}"));
    }
    s.push_str(" :else -1))");
    s
}

fn and_chain(operands: usize) -> String {
    let mut s = String::from("(fn [x] (and");
    for i in 0..operands {
        s.push_str(&format!(" (> x {i})"));
    }
    s.push_str("))");
    s
}

fn or_chain(operands: usize) -> String {
    let mut s = String::from("(fn [x] (or");
    for i in 0..operands {
        s.push_str(&format!(" (= x {i})"));
    }
    s.push_str("))");
    s
}

fn on_host_stack(source: String, arg: Value, expected: Value) {
    std::thread::Builder::new()
        .stack_size(HOST_THREAD_STACK)
        .spawn(move || {
            let f = declare("chain", &source).expect("declares");
            let artifact = f.to_artifact_text();
            let caps = SourceLimits {
                max_bytes: artifact.len(),
                ..SourceLimits::default()
            };
            let reloaded = CompiledFn::from_artifact_text_with(&artifact, caps).expect("reloads");
            for g in [&f, &reloaded] {
                let out = g.call(std::slice::from_ref(&arg), &Limits::unbounded(10_000_000));
                assert_eq!(out.result.expect("calls"), expected);
            }
        })
        .expect("spawns")
        .join()
        .expect("no stack overflow on a host thread");
}

#[test]
fn given_a_cond_filling_the_source_cap_when_declared_and_called_on_a_host_thread_then_it_answers() {
    let source = largest_within_source_cap(cond_chain);
    on_host_stack(source, Value::Int(-7), Value::Int(-1));
}

#[test]
fn given_an_and_filling_the_source_cap_when_declared_and_called_on_a_host_thread_then_it_answers() {
    let source = largest_within_source_cap(and_chain);
    on_host_stack(source, Value::Int(1_000_000), Value::Bool(true));
}

#[test]
fn given_an_or_filling_the_source_cap_when_declared_and_called_on_a_host_thread_then_it_answers() {
    let source = largest_within_source_cap(or_chain);
    on_host_stack(source, Value::Int(-7), Value::Bool(false));
}
