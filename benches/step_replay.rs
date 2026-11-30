use criterion::{criterion_group, criterion_main, Criterion};
use klisp::{
    declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, Journal, StepResult,
    Value, DEFAULT_FUEL,
};
use std::hint::black_box;

const CHAIN_SRC: &str = "(fn ^(io _) [n]
  (if (<= n 0)
    (io/done 0)
    (io/then (step_cmd n)
             (fn [v] (chain (- v 1))))))";

fn run_chain(n: i64) -> u64 {
    let dialect = Dialect::new().command(CommandSig::new(
        "step_cmd",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let f = declare_with(&dialect, "chain", CHAIN_SRC).unwrap();
    let mut journal = Journal::new();
    let mut fuel_spent = 0u64;
    loop {
        let limits = ChainLimits::unbounded(DEFAULT_FUEL).with_fuel_spent(fuel_spent);
        let out = f.step(&[Value::Int(n)], &journal, &limits);
        fuel_spent += out.fuel_used;
        match out.result.unwrap() {
            StepResult::Done(v) => {
                assert_eq!(v, Value::Int(0));
                return fuel_spent;
            }
            StepResult::Command { command, .. } => {
                let next = command.args[0].clone();
                journal.push(command.name, command.args, next);
            }
            #[cfg(feature = "pipe")]
            StepResult::Pipe { .. } => unreachable!(),
        }
    }
}

fn bench_step_replay(c: &mut Criterion) {
    if std::env::var("KLISP_RUN_BENCH").is_err() {
        eprintln!("step_replay: skipping (set KLISP_RUN_BENCH=1)");
        return;
    }
    let fuel16 = run_chain(16);
    assert!(
        fuel16 <= DEFAULT_FUEL,
        "16-command chain spent {fuel16} > {DEFAULT_FUEL}"
    );
    let mut group = c.benchmark_group("step_replay");
    for n in [1i64, 4, 16] {
        group.bench_function(format!("chain_{n}"), |b| b.iter(|| run_chain(black_box(n))));
    }
    group.finish();
}

criterion_group!(benches, bench_step_replay);
criterion_main!(benches);
