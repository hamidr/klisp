//! Per-call cost of compiled functions, VM hot loops (dispatch, calls,
//! record reads), and parse plus typecheck of declarations (a 20-line
//! function, a long `let` chain, and with `macros` the standard prelude).
//! Local-only, gated on `KLISP_RUN_BENCH=1`; the binary returns immediately
//! otherwise.
//!
//! Run with:
//!   KLISP_RUN_BENCH=1 cargo bench --bench function_cost
//!   KLISP_RUN_BENCH=1 cargo bench --bench function_cost --features macros

use criterion::{criterion_group, criterion_main, Criterion};
use klisp::{declare, Limits, Value};
use std::hint::black_box;

const TIER: &str = r#"(fn [score]
  (cond (>= score 90) "gold"
        (>= score 50) "silver"
        :else         "bronze"))"#;

const ADULT: &str = "(fn ^bool [age] (>= age 18))";

const BMI: &str = "(fn [kg cm] (let [m (/ cm 100.0)] (/ kg (* m m))))";

const TWENTY_LINES: &str = r#"(fn [score age name]
  (let [band  (cond (>= score 90) "gold"
                    (>= score 75) "silver"
                    (>= score 50) "bronze"
                    :else         "none")
        adult (>= age 18)
        base  (if adult 10 5)
        bonus (cond (>= score 90) 4
                    (>= score 75) 3
                    (>= score 50) 2
                    :else         0)
        total (+ base bonus)
        label (str band "-" name)
        grade (get_or {90 "A" 80 "B" 70 "C" 60 "D"}
                      (* 10 (/ score 10))
                      "F")
        flag  (contains #{"gold" "silver"} band)]
    (if flag
      (str label ":" grade)
      (if adult (str label "/" grade) grade))))"#;

const FIB: &str = "(fn [n] (if (< n 2) n (+ (fib (- n 1)) (fib (- n 2)))))";

const LOOP_SUM: &str = "(fn [n] (loop [i 0 acc 0] (if (>= i n) acc (recur (+ i 1) (+ acc i)))))";

const CLOSURE_CALLS: &str = "(fn [n]
  (let [inc (fn [x] (+ x 1))]
    (loop [i 0 acc 0] (if (>= i n) acc (recur (+ i 1) (inc acc))))))";

const RECORD_READS: &str = "(fn [n]
  (let [r {:a 1 :b 2 :c 3 :d 4}]
    (loop [i 0 acc 0] (if (>= i n) acc (recur (+ i 1) (+ acc (:c r)))))))";

const LOOP_ITERATIONS: i64 = 10_000;

fn let_chain(len: usize) -> String {
    let mut src = String::from("(fn [x] (let [a0 x");
    for i in 1..len {
        src.push_str(&format!(" a{i} (+ a{} 1)", i - 1));
    }
    src.push_str(&format!("] a{}))", len - 1));
    src
}

fn bench_hot_loops(c: &mut Criterion, limits: &Limits<'_>) {
    let fib = declare("fib", FIB).unwrap();
    let loop_sum = declare("loop_sum", LOOP_SUM).unwrap();
    let closure_calls = declare("closure_calls", CLOSURE_CALLS).unwrap();
    let record_reads = declare("record_reads", RECORD_READS).unwrap();

    let mut group = c.benchmark_group("vm");
    group.bench_function("fib_20_non_tail_calls", |b| {
        b.iter(|| fib.call(black_box(&[Value::Int(20)]), limits))
    });
    group.bench_function("loop_sum_10k_dispatch", |b| {
        b.iter(|| loop_sum.call(black_box(&[Value::Int(LOOP_ITERATIONS)]), limits))
    });
    group.bench_function("closure_calls_10k", |b| {
        b.iter(|| closure_calls.call(black_box(&[Value::Int(LOOP_ITERATIONS)]), limits))
    });
    group.bench_function("record_reads_10k", |b| {
        b.iter(|| record_reads.call(black_box(&[Value::Int(LOOP_ITERATIONS)]), limits))
    });
    group.finish();
}

fn bench_function_cost(c: &mut Criterion) {
    if std::env::var("KLISP_RUN_BENCH").is_err() {
        eprintln!("function_cost: skipping (set KLISP_RUN_BENCH=1)");
        return;
    }
    let limits = Limits::unbounded(1_000_000);
    let tier = declare("tier", TIER).unwrap();
    let adult = declare("adult", ADULT).unwrap();
    let bmi = declare("bmi", BMI).unwrap();

    let mut calls = c.benchmark_group("call");
    calls.bench_function("fn_tier_int_to_text", |b| {
        b.iter(|| tier.call(black_box(&[Value::Int(72)]), &limits))
    });
    calls.bench_function("pred_adult_int_to_bool", |b| {
        b.iter(|| adult.call(black_box(&[Value::Int(31)]), &limits))
    });
    calls.bench_function("fn_bmi_float_arithmetic", |b| {
        b.iter(|| {
            bmi.call(
                black_box(&[Value::Float(82.0), Value::Float(181.0)]),
                &limits,
            )
        })
    });
    calls.finish();

    let mut compile = c.benchmark_group("compile");
    assert_eq!(TWENTY_LINES.lines().count(), 20);
    declare("twenty", TWENTY_LINES).unwrap();
    compile.bench_function("parse_and_typecheck_20_lines", |b| {
        b.iter(|| declare("twenty", black_box(TWENTY_LINES)).unwrap())
    });
    compile.bench_function("parse_and_typecheck_tier", |b| {
        b.iter(|| declare("tier", black_box(TIER)).unwrap())
    });
    for len in [100, 400] {
        let src = let_chain(len);
        declare("chain", &src).unwrap();
        compile.bench_function(format!("let_chain_{len}"), |b| {
            b.iter(|| declare("chain", black_box(&src)).unwrap())
        });
    }
    #[cfg(feature = "macros")]
    {
        let dialect = klisp::Dialect::new().with_standard_prelude();
        klisp::declare_with(&dialect, "adult", ADULT).unwrap();
        compile.bench_function("standard_prelude_adult", |b| {
            b.iter(|| klisp::declare_with(&dialect, "adult", black_box(ADULT)).unwrap())
        });
    }
    compile.finish();

    bench_hot_loops(c, &limits);
}

criterion_group!(benches, bench_function_cost);
criterion_main!(benches);
