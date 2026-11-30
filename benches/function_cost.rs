//! Per-call cost of compiled functions, and parse plus typecheck of a
//! 20-line declaration. Local-only, gated on `KLISP_RUN_BENCH=1`; the binary
//! returns immediately otherwise.
//!
//! Run with:
//!   KLISP_RUN_BENCH=1 cargo bench --bench function_cost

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
    compile.finish();
}

criterion_group!(benches, bench_function_cost);
criterion_main!(benches);
