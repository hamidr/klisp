use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use klisp::{CompiledFn, Dialect, PipeTerminal, Value};
use klisp_lazyflow::{
    Pipe, PipeError, PipeLimits, PipeRegistry, TerminalError, run_terminal_checked,
};

use crate::DEFAULT_MEMORY_BYTES;
use crate::meter::{Grant, Halt, MemoryCap};
use crate::script::Answer;
use crate::stubs::{Stub, StubFrame, stub_for};

type Problem = Arc<Mutex<Option<Halt>>>;

struct StubMeter {
    grant: Grant,
    used: AtomicU64,
    memory: Arc<MemoryCap>,
}

pub(crate) fn run_pipe(
    function: &Arc<CompiledFn>,
    terminal: &PipeTerminal,
    dialect: &Dialect,
    stubs: &[StubFrame],
    grant: Grant,
    memory: Arc<MemoryCap>,
) -> (Result<Answer, Halt>, u64) {
    let meter = Arc::new(StubMeter {
        grant,
        used: AtomicU64::new(0),
        memory,
    });
    let answer = answer_pipe(function, terminal, dialect, stubs, &meter);
    (answer, meter.used.load(Ordering::Relaxed))
}

fn answer_pipe(
    function: &Arc<CompiledFn>,
    terminal: &PipeTerminal,
    dialect: &Dialect,
    stubs: &[StubFrame],
    meter: &Arc<StubMeter>,
) -> Result<Answer, Halt> {
    let problem = Problem::default();
    let registry = Arc::new(registry(dialect, stubs, &problem, meter));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| Halt::Error(format!("cannot start the pipe runtime: {error}")))?;
    let outcome = runtime.block_on(run_terminal_checked(
        Arc::clone(function),
        terminal,
        registry,
        &PipeLimits::new()
            .with_max_memory_bytes(DEFAULT_MEMORY_BYTES)
            .with_max_total_fuel(meter.grant.fuel),
    ));
    if let Some(halt) = problem
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    {
        return Err(halt);
    }
    Ok(match outcome {
        Ok(value) => Answer::Value(value),
        Err(TerminalError::Failed(value)) => Answer::Fail(value),
        Err(TerminalError::Pipe(error)) => Answer::Fail(Value::text(&error.to_string())),
    })
}

fn registry(
    dialect: &Dialect,
    stubs: &[StubFrame],
    problem: &Problem,
    meter: &Arc<StubMeter>,
) -> PipeRegistry {
    let mut registry = PipeRegistry::new();
    for sig in dialect.commands() {
        let answer = answerer(
            stub_for(stubs, &sig.name).cloned(),
            format!(
                "no runner answers the command `{}` inside a pipe; only stubs answer there",
                sig.name
            ),
            problem,
            meter,
        );
        registry.register_command(sig.name.clone(), move |args: Vec<Value>| {
            std::future::ready(answer(&args))
        });
    }
    for sig in dialect.pipe_sources() {
        let answer = answerer(
            stub_for(stubs, &sig.name).cloned(),
            format!("no runner answers the pipe source `{}`", sig.name),
            problem,
            meter,
        );
        registry.register_source(sig.name.clone(), move |args: &[Value]| {
            match answer(args).map_err(PipeError::from)? {
                Value::List(ref items) => Ok(Pipe::from_iter(items.as_slice().to_vec())),
                other => Err(PipeError::from(format!(
                    "a pipe source stub answered {other}, not a list"
                ))),
            }
        });
    }
    registry
}

fn answerer(
    stub: Option<Arc<Stub>>,
    unanswered: String,
    problem: &Problem,
    meter: &Arc<StubMeter>,
) -> impl Fn(&[Value]) -> Result<Value, String> + Send + Sync + 'static {
    let problem = Arc::clone(problem);
    let meter = Arc::clone(meter);
    move |args| {
        let answer = match &stub {
            Some(stub) => {
                let grant = meter.grant.less(meter.used.load(Ordering::Relaxed));
                let (answer, used) = stub.answer(args, grant, &meter.memory);
                meter.used.fetch_add(used, Ordering::Relaxed);
                answer
            }
            None => Err(Halt::Error(unanswered.clone())),
        };
        match answer {
            Ok(Answer::Value(value)) => Ok(value),
            Ok(Answer::Fail(reason)) => Err(reason.to_string()),
            Err(halt) => {
                let message = halt.message();
                problem
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_or_insert(halt);
                Err(message)
            }
        }
    }
}
