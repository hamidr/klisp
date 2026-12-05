use std::sync::{Arc, Mutex, PoisonError};

use klisp::{CompiledFn, Dialect, PipeTerminal, Value};
use klisp_lazyflow::{Pipe, PipeError, PipeLimits, PipeRegistry, run_terminal};

use crate::script::Answer;
use crate::stubs::{Stub, StubFrame, stub_for};

type Problem = Arc<Mutex<Option<String>>>;

pub(crate) fn run_pipe(
    function: &Arc<CompiledFn>,
    terminal: &PipeTerminal,
    dialect: &Dialect,
    stubs: &[StubFrame],
) -> Result<Answer, String> {
    let problem = Problem::default();
    let registry = Arc::new(registry(dialect, stubs, &problem));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("cannot start the pipe runtime: {error}"))?;
    let outcome = runtime.block_on(run_terminal(
        Arc::clone(function),
        terminal,
        registry,
        &PipeLimits::new(),
    ));
    if let Some(message) = problem
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    {
        return Err(message);
    }
    Ok(match outcome {
        Ok(value) => Answer::Value(value),
        Err(error) => Answer::Fail(error.to_string()),
    })
}

fn registry(dialect: &Dialect, stubs: &[StubFrame], problem: &Problem) -> PipeRegistry {
    let mut registry = PipeRegistry::new();
    for sig in dialect.commands() {
        let answer = answerer(
            stub_for(stubs, &sig.name).cloned(),
            format!(
                "no runner answers the command `{}` inside a pipe; only stubs answer there",
                sig.name
            ),
            problem,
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
        );
        registry.register_source(sig.name.clone(), move |args: &[Value]| {
            match answer(args).map_err(PipeError::from)? {
                Value::List(items) => Ok(Pipe::from_iter(items.as_slice().to_vec())),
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
) -> impl Fn(&[Value]) -> Result<Value, String> + Send + Sync + 'static {
    let problem = Arc::clone(problem);
    move |args| {
        let answer = match &stub {
            Some(stub) => stub.answer(args),
            None => Err(unanswered.clone()),
        };
        match answer {
            Ok(Answer::Value(value)) => Ok(value),
            Ok(Answer::Fail(reason)) => Err(reason),
            Err(message) => {
                problem
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_or_insert_with(|| message.clone());
                Err(message)
            }
        }
    }
}
