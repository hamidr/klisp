//! `klisp-lazyflow` bridge crate lowering [`klisp::PipeVal`] and [`klisp::PipeTerminal`]
//! blueprints into [`Pipe<Value>`](Pipe) streams and executing them on Tokio.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use klisp::{
    BatchStepOutcome, BatchStepResult, Budget, BudgetExceeded, CallError, ChainLimits, CompiledFn,
    DEFAULT_FUEL, DEFAULT_MAX_DEPTH, DEFAULT_MAX_PIPE_OPERATORS, DEFAULT_MAX_STEPS, Func,
    FusableStage, IndexedCommand, IndexedPipe, Journal, Limits, PipeHead, PipeStage, PipeTerminal,
    PipeVal, StagePrefixId, StepResult, Unlimited, Value,
};
pub use lazyflow::prelude::{CancelToken, Pipe, PipeError, PullOperator};
use lazyflow::prelude::{MemoryBudget, MemoryContext, MemoryExceeded};
use lazyflow::pull::ChunkFut;

type SourceFactory = dyn Fn(&[Value]) -> Result<Pipe<Value>, PipeError> + Send + Sync;
type CommandFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;
type CommandHandler = dyn Fn(Vec<Value>) -> CommandFuture + Send + Sync;

/// Fuel, element count, memory, step, and cancellation limits for executing a
/// klisp [`PipeVal`] or [`PipeTerminal`] on [`lazyflow`].
#[derive(Clone)]
pub struct PipeLimits {
    /// Maximum VM steps permitted for a single per-element closure invocation.
    pub per_element_fuel: u64,
    /// Maximum cumulative VM steps permitted across all elements of a stream terminal.
    pub max_total_fuel: u64,
    /// Maximum number of stream elements permitted across a stream terminal.
    pub max_elements: usize,
    /// Optional pipe-wide heap memory cap in bytes.
    pub max_memory_bytes: Option<usize>,
    /// Optional shared host memory budget enforced across lazyflow operators and VM calls.
    pub budget: Option<Arc<dyn Budget + Send + Sync>>,
    /// Maximum non-tail recursion stack depth for per-element closure invocations.
    pub max_depth: usize,
    /// Maximum expanded operator count for pipes lowered or built during stream execution.
    pub max_pipe_operators: usize,
    /// Maximum number of IO steps permitted inside a single effectful stage or `pipe/for-each` element closure.
    pub max_steps_per_element: usize,
    /// Cooperative cancellation token shared with the underlying [`Pipe`].
    pub cancel: CancelToken,
}

impl std::fmt::Debug for PipeLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipeLimits")
            .field("per_element_fuel", &self.per_element_fuel)
            .field("max_total_fuel", &self.max_total_fuel)
            .field("max_elements", &self.max_elements)
            .field("max_memory_bytes", &self.max_memory_bytes)
            .field("has_budget", &self.budget.is_some())
            .field("max_depth", &self.max_depth)
            .field("max_pipe_operators", &self.max_pipe_operators)
            .field("max_steps_per_element", &self.max_steps_per_element)
            .field("is_cancelled", &self.cancel.is_cancelled())
            .finish()
    }
}

impl Default for PipeLimits {
    fn default() -> Self {
        Self {
            per_element_fuel: DEFAULT_FUEL,
            max_total_fuel: DEFAULT_FUEL.saturating_mul(16),
            max_elements: 100_000,
            max_memory_bytes: None,
            budget: None,
            max_depth: DEFAULT_MAX_DEPTH,
            max_pipe_operators: DEFAULT_MAX_PIPE_OPERATORS,
            max_steps_per_element: DEFAULT_MAX_STEPS,
            cancel: CancelToken::new(),
        }
    }
}

impl PipeLimits {
    /// Creates a new [`PipeLimits`] with default bounds and a fresh [`CancelToken`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the per-element VM fuel cap.
    pub fn with_per_element_fuel(mut self, fuel: u64) -> Self {
        self.per_element_fuel = fuel;
        self
    }

    /// Sets the cumulative VM fuel cap across the entire stream execution.
    pub fn with_max_total_fuel(mut self, fuel: u64) -> Self {
        self.max_total_fuel = fuel;
        self
    }

    /// Sets the maximum number of elements emitted/processed by the stream.
    pub fn with_max_elements(mut self, max_elements: usize) -> Self {
        self.max_elements = max_elements;
        self
    }

    /// Sets an optional pipe-wide heap memory cap in bytes, clearing any shared [`Budget`].
    pub fn with_max_memory_bytes(mut self, max_bytes: usize) -> Self {
        self.max_memory_bytes = Some(max_bytes);
        self.budget = None;
        self
    }

    /// Attaches a shared host [`Budget`], clearing any `max_memory_bytes` cap.
    pub fn with_budget(mut self, budget: Arc<dyn Budget + Send + Sync>) -> Self {
        self.budget = Some(budget);
        self.max_memory_bytes = None;
        self
    }

    /// Sets the maximum non-tail recursion stack depth for per-element evaluations.
    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Sets the maximum expanded operator count for pipes lowered or built during stream execution.
    pub fn with_max_pipe_operators(mut self, max_pipe_operators: usize) -> Self {
        self.max_pipe_operators = max_pipe_operators;
        self
    }

    /// Sets the maximum number of IO steps per element in effectful pipe stages and `pipe/for-each`.
    pub fn with_max_steps_per_element(mut self, max_steps: usize) -> Self {
        self.max_steps_per_element = max_steps;
        self
    }

    /// Attaches an external [`CancelToken`] to the stream execution.
    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = cancel;
        self
    }
}

/// Host registry mapping `Dialect::pipe_source` names to [`Pipe<Value>`](Pipe)
/// factories and `Dialect::command` names to async command handlers.
#[derive(Default)]
pub struct PipeRegistry {
    sources: HashMap<String, Arc<SourceFactory>>,
    commands: HashMap<String, Arc<CommandHandler>>,
}

impl std::fmt::Debug for PipeRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipeRegistry")
            .field("sources", &self.sources.keys().collect::<Vec<_>>())
            .field("commands", &self.commands.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl PipeRegistry {
    /// Creates an empty [`PipeRegistry`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a host stream source factory corresponding to a `Dialect::pipe_source` declaration.
    pub fn register_source<F>(&mut self, name: impl Into<String>, factory: F) -> &mut Self
    where
        F: Fn(&[Value]) -> Result<Pipe<Value>, PipeError> + Send + Sync + 'static,
    {
        self.sources.insert(name.into(), Arc::new(factory));
        self
    }

    /// Builder-style registration of a host stream source factory.
    pub fn with_source<F>(mut self, name: impl Into<String>, factory: F) -> Self
    where
        F: Fn(&[Value]) -> Result<Pipe<Value>, PipeError> + Send + Sync + 'static,
    {
        self.register_source(name, factory);
        self
    }

    /// Registers an async host IO command handler corresponding to a `Dialect::command` declaration.
    pub fn register_command<F, Fut>(&mut self, name: impl Into<String>, handler: F) -> &mut Self
    where
        F: Fn(Vec<Value>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, String>> + Send + 'static,
    {
        self.commands
            .insert(name.into(), Arc::new(move |args| Box::pin(handler(args))));
        self
    }

    /// Builder-style registration of an async host IO command handler.
    pub fn with_command<F, Fut>(mut self, name: impl Into<String>, handler: F) -> Self
    where
        F: Fn(Vec<Value>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, String>> + Send + 'static,
    {
        self.register_command(name, handler);
        self
    }
}

struct ByteCapBudget {
    max: usize,
    used: AtomicUsize,
}

impl ByteCapBudget {
    fn new(max: usize) -> Self {
        Self {
            max,
            used: AtomicUsize::new(0),
        }
    }
}

impl Budget for ByteCapBudget {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        let mut cur = self.used.load(Ordering::Relaxed);
        loop {
            let next = cur.checked_add(bytes).ok_or(BudgetExceeded)?;
            if next > self.max {
                return Err(BudgetExceeded);
            }
            match self
                .used
                .compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return Ok(()),
                Err(actual) => cur = actual,
            }
        }
    }

    fn release(&self, bytes: usize) {
        self.used.fetch_sub(bytes, Ordering::Relaxed);
    }
}

struct KlispMemoryBudget(Arc<dyn Budget + Send + Sync>);

impl MemoryBudget for KlispMemoryBudget {
    fn charge(&self, bytes: usize) -> Result<(), MemoryExceeded> {
        self.0
            .charge(bytes)
            .map_err(|BudgetExceeded| MemoryExceeded)
    }

    fn release(&self, bytes: usize) {
        self.0.release(bytes);
    }
}

fn memory_context(budget: Arc<dyn Budget + Send + Sync>) -> Arc<MemoryContext> {
    Arc::new(
        MemoryContext::new(Arc::new(KlispMemoryBudget(budget)))
            .with_sizer::<Value>(|v| v.heap_bytes())
            .with_vec_sizer::<Value>()
            .with_pair_sizer::<Value, Value>(),
    )
}

pub(crate) struct BudgetGuard {
    budget: Option<Arc<dyn Budget + Send + Sync>>,
    charged: usize,
}

impl BudgetGuard {
    pub(crate) fn new(budget: Option<Arc<dyn Budget + Send + Sync>>) -> Self {
        Self { budget, charged: 0 }
    }

    pub(crate) fn charge(&mut self, bytes: usize, cancel: &CancelToken) -> Result<(), PipeError> {
        if bytes == 0 {
            return Ok(());
        }
        let Some(budget) = &self.budget else {
            return Ok(());
        };
        let Some(next) = self.charged.checked_add(bytes) else {
            cancel.cancel();
            return Err(PipeError::MemoryExceeded);
        };
        match budget.charge(bytes) {
            Ok(()) => {
                self.charged = next;
                Ok(())
            }
            Err(BudgetExceeded) => {
                cancel.cancel();
                Err(PipeError::MemoryExceeded)
            }
        }
    }

    pub(crate) fn set_bytes(
        &mut self,
        target: usize,
        cancel: &CancelToken,
    ) -> Result<(), PipeError> {
        if self.budget.is_none() {
            return Ok(());
        }
        if target > self.charged {
            self.charge(target - self.charged, cancel)
        } else if target < self.charged {
            let delta = self.charged - target;
            if let Some(budget) = &self.budget {
                budget.release(delta);
            }
            self.charged = target;
            Ok(())
        } else {
            Ok(())
        }
    }
}

impl Drop for BudgetGuard {
    fn drop(&mut self) {
        if self.charged > 0 {
            if let Some(budget) = &self.budget {
                budget.release(self.charged);
            }
            self.charged = 0;
        }
    }
}

fn values_heap_bytes(values: &[Value]) -> usize {
    values
        .iter()
        .fold(0usize, |acc, v| acc.saturating_add(v.heap_bytes()))
}

struct ScanState {
    acc: Value,
    guard: BudgetGuard,
    init_charged: bool,
}

impl ScanState {
    fn new(acc: Value, budget: Option<Arc<dyn Budget + Send + Sync>>) -> Self {
        Self {
            acc,
            guard: BudgetGuard::new(budget),
            init_charged: false,
        }
    }

    fn ensure_init_charged(&mut self, cancel: &CancelToken) -> Result<(), PipeError> {
        if !self.init_charged {
            self.guard.set_bytes(self.acc.heap_bytes(), cancel)?;
            self.init_charged = true;
        }
        Ok(())
    }
}

impl Clone for ScanState {
    fn clone(&self) -> Self {
        Self::new(self.acc.clone(), self.guard.budget.clone())
    }
}

/// Typed klisp `fail` payload carried directly inside [`PipeError::Custom`].
#[derive(Debug, Clone)]
pub struct StageFailureError(pub Value);

impl std::fmt::Display for StageFailureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "pipe stage failed: {}", self.0)
    }
}

impl std::error::Error for StageFailureError {}

/// Shared atomic fuel, element, and memory budget state across all stages of a single stream execution.
#[derive(Default)]
pub struct StreamBudgetState {
    total_fuel: AtomicU64,
    total_elements: AtomicUsize,
    budget: OnceLock<Option<Arc<dyn Budget + Send + Sync>>>,
}

impl std::fmt::Debug for StreamBudgetState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamBudgetState")
            .field("total_fuel", &self.total_fuel())
            .field("total_elements", &self.total_elements())
            .field(
                "has_budget",
                &self.budget.get().is_some_and(Option::is_some),
            )
            .finish()
    }
}

impl StreamBudgetState {
    /// Creates a new zeroed budget state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the total VM fuel spent across the stream execution so far.
    pub fn total_fuel(&self) -> u64 {
        self.total_fuel.load(Ordering::Relaxed)
    }

    /// Returns the total elements produced across source stages so far.
    pub fn total_elements(&self) -> usize {
        self.total_elements.load(Ordering::Relaxed)
    }

    fn resolved_budget(&self, limits: &PipeLimits) -> Option<Arc<dyn Budget + Send + Sync>> {
        self.budget
            .get_or_init(|| {
                if let Some(budget) = &limits.budget {
                    Some(Arc::clone(budget))
                } else {
                    limits
                        .max_memory_bytes
                        .map(|n| Arc::new(ByteCapBudget::new(n)) as Arc<dyn Budget + Send + Sync>)
                }
            })
            .clone()
    }

    fn check_cancel(&self, limits: &PipeLimits) -> Result<(), PipeError> {
        if limits.cancel.is_cancelled() {
            return Err(PipeError::from("pipe cancelled"));
        }
        Ok(())
    }

    fn charge_element(&self, limits: &PipeLimits) -> Result<(), PipeError> {
        self.check_cancel(limits)?;
        let prev = self.total_elements.fetch_add(1, Ordering::Relaxed);
        if prev + 1 > limits.max_elements {
            limits.cancel.cancel();
            return Err(PipeError::from("pipe budget exceeded: max_elements"));
        }
        Ok(())
    }

    fn charge_fuel(&self, fuel_used: u64, limits: &PipeLimits) -> Result<(), PipeError> {
        let prev = self.total_fuel.fetch_add(fuel_used, Ordering::Relaxed);
        if prev.saturating_add(fuel_used) > limits.max_total_fuel {
            limits.cancel.cancel();
            return Err(PipeError::from("pipe budget exceeded: max_total_fuel"));
        }
        Ok(())
    }
}

fn call_error_to_pipe_error(err: CallError, limits: &PipeLimits) -> PipeError {
    match err {
        CallError::Fuel => {
            limits.cancel.cancel();
            PipeError::from("pipe budget exceeded: per-element fuel exceeded")
        }
        CallError::Cancelled => {
            limits.cancel.cancel();
            PipeError::from("pipe cancelled")
        }
        CallError::Memory => {
            limits.cancel.cancel();
            PipeError::MemoryExceeded
        }
        CallError::Steps => {
            limits.cancel.cancel();
            PipeError::from("pipe budget exceeded: max_steps_per_element exceeded")
        }
        CallError::Failed(val) => PipeError::custom(StageFailureError(val)),
        CallError::Body { reason, pos, .. } => PipeError::from(format!(
            "pipe body error at {}:{}: {reason}",
            pos.line, pos.col
        )),
        other => PipeError::from(format!("pipe call error: {other:?}")),
    }
}

fn eval_pure_func(
    compiled: &CompiledFn,
    func: &Func,
    args: &[Value],
    limits: &PipeLimits,
    state: &StreamBudgetState,
) -> Result<Value, PipeError> {
    if state.total_fuel() > limits.max_total_fuel {
        limits.cancel.cancel();
        return Err(PipeError::from("pipe budget exceeded: max_total_fuel"));
    }
    state.check_cancel(limits)?;
    let cancel_token = limits.cancel.clone();
    let cancel_fn = move || cancel_token.is_cancelled();
    let unlimited = Unlimited;
    let shared_budget = state.resolved_budget(limits);
    let budget_ref: &dyn Budget = match shared_budget.as_deref() {
        Some(b) => b,
        None => &unlimited,
    };
    let elem_limits = Limits {
        fuel: limits.per_element_fuel,
        max_depth: limits.max_depth,
        max_pipe_operators: limits.max_pipe_operators,
        cancel: &cancel_fn,
        budget: budget_ref,
    };
    let outcome = compiled.apply_func(func, args, &elem_limits);
    state.charge_fuel(outcome.fuel_used, limits)?;
    match outcome.result {
        Ok(val) => Ok(val),
        Err(err) => Err(call_error_to_pipe_error(err, limits)),
    }
}

fn eval_io_func<'a>(
    compiled: Arc<CompiledFn>,
    func: Func,
    args: Vec<Value>,
    registry: Arc<PipeRegistry>,
    limits: PipeLimits,
    state: Arc<StreamBudgetState>,
) -> Pin<Box<dyn Future<Output = Result<Value, PipeError>> + Send + 'a>> {
    Box::pin(async move {
        let mut sub_journal = Journal::new();
        let mut elem_fuel_spent = 0u64;
        let shared_budget = state.resolved_budget(&limits);
        let mut journal_guard = BudgetGuard::new(shared_budget.clone());
        loop {
            if state.total_fuel() > limits.max_total_fuel {
                limits.cancel.cancel();
                return Err(PipeError::from("pipe budget exceeded: max_total_fuel"));
            }
            state.check_cancel(&limits)?;
            let step_outcome = {
                let cancel_token = limits.cancel.clone();
                let cancel_fn = move || cancel_token.is_cancelled();
                let unlimited = Unlimited;
                let budget_ref: &dyn Budget = match shared_budget.as_deref() {
                    Some(b) => b,
                    None => &unlimited,
                };
                let elem_limits = Limits {
                    fuel: limits.per_element_fuel,
                    max_depth: limits.max_depth,
                    max_pipe_operators: limits.max_pipe_operators,
                    cancel: &cancel_fn,
                    budget: budget_ref,
                };
                let chain_limits = ChainLimits::new(elem_limits)
                    .with_max_steps(limits.max_steps_per_element)
                    .with_fuel_spent(elem_fuel_spent);
                compiled.step_func(&func, &args, &sub_journal, &chain_limits)
            };
            elem_fuel_spent = elem_fuel_spent.saturating_add(step_outcome.fuel_used);
            state.charge_fuel(step_outcome.fuel_used, &limits)?;
            match step_outcome.result {
                Ok(StepResult::Done(val)) => return Ok(val),
                Ok(StepResult::Command { command, .. }) => {
                    let Some(handler) = registry.commands.get(&command.name) else {
                        return Err(PipeError::from(format!(
                            "unregistered command `{}` in pipe stage",
                            command.name
                        )));
                    };
                    let fut = (handler)(command.args.clone());
                    let args_bytes = values_heap_bytes(&command.args);
                    match fut.await {
                        Ok(res) => {
                            journal_guard.charge(
                                args_bytes.saturating_add(res.heap_bytes()),
                                &limits.cancel,
                            )?;
                            sub_journal.push(command.name, command.args, res);
                        }
                        Err(err) => {
                            journal_guard
                                .charge(args_bytes.saturating_add(err.len()), &limits.cancel)?;
                            sub_journal.push_error(command.name, command.args, err);
                        }
                    }
                }
                Ok(StepResult::Pipe { terminal, .. }) => {
                    let jcmd = terminal.to_journal_command();
                    let mut join_set = tokio::task::JoinSet::new();
                    let compiled = Arc::clone(&compiled);
                    let registry = Arc::clone(&registry);
                    let nested_limits = limits.clone();
                    let nested_state = Arc::clone(&state);
                    join_set.spawn(async move {
                        run_terminal_with_state(
                            compiled,
                            &terminal,
                            registry,
                            &nested_limits,
                            nested_state,
                        )
                        .await
                    });
                    let outcome = match join_set.join_next().await {
                        Some(Ok(res)) => res,
                        Some(Err(join_err)) => Err(PipeError::from(format!(
                            "nested pipe terminal task failed: {join_err}"
                        ))),
                        None => Err(PipeError::from(
                            "nested pipe terminal task ended without a result",
                        )),
                    };
                    let args_bytes = values_heap_bytes(&jcmd.args);
                    match outcome {
                        Ok(res) => {
                            journal_guard.charge(
                                args_bytes.saturating_add(res.heap_bytes()),
                                &limits.cancel,
                            )?;
                            sub_journal.push(jcmd.name, jcmd.args, res);
                        }
                        Err(err) => match err.downcast::<StageFailureError>() {
                            Ok(StageFailureError(fail_val)) => {
                                journal_guard.charge(
                                    args_bytes.saturating_add(fail_val.heap_bytes()),
                                    &limits.cancel,
                                )?;
                                sub_journal.push_failed(jcmd.name, jcmd.args, fail_val);
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                journal_guard
                                    .charge(args_bytes.saturating_add(msg.len()), &limits.cancel)?;
                                sub_journal.push_error(jcmd.name, jcmd.args, msg);
                            }
                        },
                    }
                }
                Err(err) => return Err(call_error_to_pipe_error(err, &limits)),
                Ok(other) => {
                    return Err(PipeError::from(format!(
                        "unexpected klisp step result: {other:?}"
                    )));
                }
            }
        }
    })
}

const PULL_CHUNK_SIZE: usize = 64;

struct IteratePull {
    compiled: Arc<CompiledFn>,
    registry: Arc<PipeRegistry>,
    current: Option<Value>,
    step: Func,
    effectful: bool,
    limits: PipeLimits,
    state: Arc<StreamBudgetState>,
}

impl PullOperator<Value> for IteratePull {
    fn next_chunk(&mut self) -> ChunkFut<'_, Value> {
        Box::pin(async move {
            self.state.check_cancel(&self.limits)?;
            let Some(mut cur) = self.current.take() else {
                return Ok(None);
            };
            if self.effectful {
                self.state.charge_element(&self.limits)?;
                let out = cur.clone();
                let next = eval_io_func(
                    Arc::clone(&self.compiled),
                    self.step.clone(),
                    vec![cur],
                    Arc::clone(&self.registry),
                    self.limits.clone(),
                    Arc::clone(&self.state),
                )
                .await?;
                self.current = Some(next);
                return Ok(Some(vec![out]));
            }
            let mut chunk = Vec::with_capacity(PULL_CHUNK_SIZE);
            for idx in 0..PULL_CHUNK_SIZE {
                self.state.charge_element(&self.limits)?;
                chunk.push(cur.clone());
                let next = eval_pure_func(
                    &self.compiled,
                    &self.step,
                    std::slice::from_ref(&cur),
                    &self.limits,
                    &self.state,
                )?;
                cur = next;
                if idx + 1 >= self.limits.max_elements {
                    break;
                }
            }
            self.current = Some(cur);
            Ok(Some(chunk))
        })
    }
}

struct UnfoldPull {
    compiled: Arc<CompiledFn>,
    registry: Arc<PipeRegistry>,
    seed: Option<Value>,
    step: Func,
    effectful: bool,
    limits: PipeLimits,
    state: Arc<StreamBudgetState>,
}

impl PullOperator<Value> for UnfoldPull {
    fn next_chunk(&mut self) -> ChunkFut<'_, Value> {
        Box::pin(async move {
            self.state.check_cancel(&self.limits)?;
            let Some(mut cur_seed) = self.seed.take() else {
                return Ok(None);
            };
            let chunk_cap = if self.effectful { 1 } else { PULL_CHUNK_SIZE };
            let mut chunk = Vec::with_capacity(chunk_cap);
            let mut ended = false;
            for _ in 0..chunk_cap {
                let out = if self.effectful {
                    eval_io_func(
                        Arc::clone(&self.compiled),
                        self.step.clone(),
                        vec![cur_seed.clone()],
                        Arc::clone(&self.registry),
                        self.limits.clone(),
                        Arc::clone(&self.state),
                    )
                    .await?
                } else {
                    eval_pure_func(
                        &self.compiled,
                        &self.step,
                        std::slice::from_ref(&cur_seed),
                        &self.limits,
                        &self.state,
                    )?
                };
                match &out {
                    Value::Option(None) => {
                        ended = true;
                        break;
                    }
                    Value::Option(Some(pair)) => {
                        let Value::Tuple(items) = pair.as_ref() else {
                            return Err(PipeError::from(
                                "pipe/unfold step must return (option (tuple 'a 's))",
                            ));
                        };
                        if items.len() != 2 {
                            return Err(PipeError::from(
                                "pipe/unfold step must return a 2-element tuple",
                            ));
                        }
                        self.state.charge_element(&self.limits)?;
                        chunk.push(items[0].clone());
                        cur_seed = items[1].clone();
                    }
                    _ => {
                        return Err(PipeError::from(
                            "pipe/unfold step must return (option (tuple 'a 's))",
                        ));
                    }
                }
            }
            if !ended {
                self.seed = Some(cur_seed);
            }
            if chunk.is_empty() {
                Ok(None)
            } else {
                Ok(Some(chunk))
            }
        })
    }
}

struct EmptyPull {
    limits: PipeLimits,
    state: Arc<StreamBudgetState>,
}

impl PullOperator<Value> for EmptyPull {
    fn next_chunk(&mut self) -> ChunkFut<'_, Value> {
        Box::pin(async move {
            self.state.check_cancel(&self.limits)?;
            Ok(None)
        })
    }
}

/// Compiles a [`PipeVal`] blueprint into a [`Pipe<Value>`](Pipe) using a fresh [`StreamBudgetState`].
pub fn compile_pipe(
    compiled: Arc<CompiledFn>,
    pipe_val: &PipeVal,
    registry: Arc<PipeRegistry>,
    limits: &PipeLimits,
) -> Result<Pipe<Value>, PipeError> {
    let state = Arc::new(StreamBudgetState::new());
    compile_pipe_with_state(compiled, pipe_val, registry, limits, state)
}

fn attach_element_budget(
    pipe: Pipe<Value>,
    limits: &PipeLimits,
    state: &Arc<StreamBudgetState>,
) -> Pipe<Value> {
    let lim = limits.clone();
    let st = Arc::clone(state);
    pipe.try_map(move |v| {
        st.charge_element(&lim)?;
        Ok(v)
    })
}

/// Compiles a [`PipeVal`] blueprint into a [`Pipe<Value>`](Pipe) sharing `state` for cumulative budgets.
pub fn compile_pipe_with_state(
    compiled: Arc<CompiledFn>,
    pipe_val: &PipeVal,
    registry: Arc<PipeRegistry>,
    limits: &PipeLimits,
    state: Arc<StreamBudgetState>,
) -> Result<Pipe<Value>, PipeError> {
    pipe_val
        .check_operator_limit(limits.max_pipe_operators)
        .map_err(PipeError::from)?;
    let budget = state.resolved_budget(limits);
    let pipe = Lowering::new(compiled, registry, limits, state).pipe(pipe_val)?;
    Ok(match budget {
        Some(budget) => pipe.with_memory_budget(memory_context(budget)),
        None => pipe,
    })
}

struct Lowering<'a> {
    compiled: Arc<CompiledFn>,
    registry: Arc<PipeRegistry>,
    limits: &'a PipeLimits,
    state: Arc<StreamBudgetState>,
    lowered_inputs: HashMap<*const PipeVal, Pipe<Value>>,
    plans: PrefixPlans<'a>,
}

impl<'a> Lowering<'a> {
    fn new(
        compiled: Arc<CompiledFn>,
        registry: Arc<PipeRegistry>,
        limits: &'a PipeLimits,
        state: Arc<StreamBudgetState>,
    ) -> Lowering<'a> {
        Lowering {
            compiled,
            registry,
            limits,
            state,
            lowered_inputs: HashMap::new(),
            plans: PrefixPlans::default(),
        }
    }

    fn pipe(&mut self, pipe_val: &'a PipeVal) -> Result<Pipe<Value>, PipeError> {
        self.run_work(vec![LowerTask::Enter {
            pipe_val,
            memoize: false,
        }])
    }

    fn apply_stages(&mut self, mut pipe: Pipe<Value>, pipe_val: &'a PipeVal) -> Pipe<Value> {
        for op in self.plans.plan(pipe_val, &self.compiled).iter() {
            pipe = match op {
                LoweredOp::Fused(run) => lower_fused_run(
                    pipe,
                    Arc::clone(run),
                    &self.compiled,
                    self.limits,
                    &self.state,
                ),
                LoweredOp::Single(stage) => lower_stage(
                    pipe,
                    stage,
                    &self.compiled,
                    &self.registry,
                    self.limits,
                    &self.state,
                ),
            };
        }
        pipe
    }

    fn finish_node(
        &mut self,
        head_pipe: Pipe<Value>,
        pipe_val: Option<&'a PipeVal>,
        memoize: bool,
    ) -> Pipe<Value> {
        let Some(pipe_val) = pipe_val else {
            return head_pipe;
        };
        let lowered = self.apply_stages(head_pipe, pipe_val);
        if memoize {
            self.lowered_inputs
                .insert(pipe_val as *const PipeVal, lowered.clone());
        }
        lowered
    }

    fn push_head(
        &mut self,
        head: &'a PipeHead,
        pipe_val: Option<&'a PipeVal>,
        memoize: bool,
        work: &mut Vec<LowerTask<'a>>,
        results: &mut Vec<Pipe<Value>>,
    ) -> Result<(), PipeError> {
        match head {
            PipeHead::Merge(pipes) => {
                work.push(LowerTask::FinishMerge {
                    pipe_val,
                    count: pipes.len(),
                    memoize,
                });
                for p in pipes.iter().rev() {
                    work.push(LowerTask::Enter {
                        pipe_val: p,
                        memoize: !p.reads_host_source(),
                    });
                }
            }
            PipeHead::Zip(a, b) => {
                work.push(LowerTask::FinishZip { pipe_val, memoize });
                work.push(LowerTask::Enter {
                    pipe_val: b,
                    memoize: !b.reads_host_source(),
                });
                work.push(LowerTask::Enter {
                    pipe_val: a,
                    memoize: !a.reads_host_source(),
                });
            }
            leaf => {
                let head_pipe = self.leaf_head(leaf)?;
                results.push(self.finish_node(head_pipe, pipe_val, memoize));
            }
        }
        Ok(())
    }

    fn run_work(&mut self, mut work: Vec<LowerTask<'a>>) -> Result<Pipe<Value>, PipeError> {
        let mut results: Vec<Pipe<Value>> = Vec::new();
        while let Some(task) = work.pop() {
            match task {
                LowerTask::Enter { pipe_val, memoize } => {
                    if memoize {
                        let key = pipe_val as *const PipeVal;
                        if let Some(lowered) = self.lowered_inputs.get(&key) {
                            results.push(lowered.clone());
                            continue;
                        }
                    }
                    self.push_head(
                        pipe_val.head(),
                        Some(pipe_val),
                        memoize,
                        &mut work,
                        &mut results,
                    )?;
                }
                #[cfg(test)]
                LowerTask::EnterHead(head) => {
                    self.push_head(head, None, false, &mut work, &mut results)?;
                }
                LowerTask::FinishMerge {
                    pipe_val,
                    count,
                    memoize,
                } => {
                    let start = results.len() - count;
                    let compiled_pipes: Vec<Pipe<Value>> = results.drain(start..).collect();
                    let head_pipe = Pipe::merge(compiled_pipes);
                    results.push(self.finish_node(head_pipe, pipe_val, memoize));
                }
                LowerTask::FinishZip { pipe_val, memoize } => {
                    let right = results.pop().expect("zip right input");
                    let left = results.pop().expect("zip left input");
                    let head_pipe = left.zip(right).map(|(x, y)| Value::tuple(vec![x, y]));
                    results.push(self.finish_node(head_pipe, pipe_val, memoize));
                }
            }
        }
        Ok(results.pop().expect("lowered pipe result"))
    }
}

enum LowerTask<'a> {
    Enter {
        pipe_val: &'a PipeVal,
        memoize: bool,
    },
    #[cfg(test)]
    EnterHead(&'a PipeHead),
    FinishMerge {
        pipe_val: Option<&'a PipeVal>,
        count: usize,
        memoize: bool,
    },
    FinishZip {
        pipe_val: Option<&'a PipeVal>,
        memoize: bool,
    },
}

enum FusedStep {
    Map(Func),
    Filter(Func),
    FilterMap(Func),
}

impl From<FusableStage<'_>> for FusedStep {
    fn from(stage: FusableStage<'_>) -> FusedStep {
        match stage {
            FusableStage::Map(func) => FusedStep::Map(func.clone()),
            FusableStage::Filter(func) => FusedStep::Filter(func.clone()),
            FusableStage::FilterMap(func) => FusedStep::FilterMap(func.clone()),
        }
    }
}

impl FusedStep {
    fn apply(
        &self,
        elem: Value,
        compiled: &CompiledFn,
        limits: &PipeLimits,
        state: &StreamBudgetState,
    ) -> Result<Option<Value>, PipeError> {
        match self {
            FusedStep::Map(func) => {
                eval_pure_func(compiled, func, &[elem], limits, state).map(Some)
            }
            FusedStep::Filter(func) => {
                match eval_pure_func(compiled, func, std::slice::from_ref(&elem), limits, state)? {
                    Value::Bool(true) => Ok(Some(elem)),
                    Value::Bool(false) => Ok(None),
                    _ => Err(PipeError::from("pipe/filter predicate must return bool")),
                }
            }
            FusedStep::FilterMap(func) => {
                match &eval_pure_func(compiled, func, &[elem], limits, state)? {
                    Value::Option(Some(v)) => Ok(Some(Value::clone(v))),
                    Value::Option(None) => Ok(None),
                    _ => Err(PipeError::from(
                        "pipe/filter-map closure must return (option T)",
                    )),
                }
            }
        }
    }
}

/// The first `len` steps of a shared array of fused steps.
struct FusedSegment {
    steps: Arc<[FusedStep]>,
    len: usize,
}

impl FusedSegment {
    fn steps(&self) -> &[FusedStep] {
        &self.steps[..self.len]
    }
}

/// A fused run as a persistent list of segments, last segment first. A pipe
/// that continues a planned run links to it as `earlier` instead of copying
/// its segments, so each extension costs O(1) and planned runs share tails.
struct FusedRun {
    last: FusedSegment,
    earlier: Option<Arc<FusedRun>>,
}

impl FusedRun {
    fn new(last: FusedSegment, earlier: Option<Arc<FusedRun>>) -> Arc<FusedRun> {
        Arc::new(FusedRun { last, earlier })
    }

    fn segments(&self) -> Vec<&FusedSegment> {
        let mut segments: Vec<&FusedSegment> =
            std::iter::successors(Some(self), |run| run.earlier.as_deref())
                .map(|run| &run.last)
                .collect();
        segments.reverse();
        segments
    }
}

impl Drop for FusedRun {
    fn drop(&mut self) {
        let mut earlier = self.earlier.take();
        while let Some(run) = earlier {
            earlier = Arc::into_inner(run).and_then(|mut run| run.earlier.take());
        }
    }
}

#[derive(Clone)]
enum LoweredOp<'a> {
    Fused(Arc<FusedRun>),
    Single(&'a PipeStage),
}

type Plan<'a> = Arc<[LoweredOp<'a>]>;

/// Lowering plans per shared stage prefix ([`klisp::StagePrefixId`]), kept
/// for one compile. Planning a pipe walks back only to the nearest prefix
/// already planned and plans the stages after it, so a prefix shared by many
/// pipes, Arc-shared or each with its own last stages, is planned once.
#[derive(Default)]
struct PrefixPlans<'a> {
    planned: HashMap<StagePrefixId, Plan<'a>>,
    marks: HashMap<StagePrefixId, PlanMark>,
    passes: Vec<Plan<'a>>,
}

impl<'a> PrefixPlans<'a> {
    fn plan(&mut self, pipe_val: &'a PipeVal, compiled: &CompiledFn) -> Plan<'a> {
        let mut unplanned = Vec::new();
        let mut base = None;
        for (id, stage) in pipe_val.stage_prefixes() {
            base = self.planned_at(id);
            if base.is_some() {
                break;
            }
            unplanned.push((id, stage));
        }
        let base = base.unwrap_or_else(|| Arc::from(Vec::new()));
        if unplanned.is_empty() {
            return base;
        }
        let pass = self.passes.len();
        self.marks.reserve(unplanned.len());
        let (plan, marks) = extend_plan(&base, unplanned.into_iter().rev(), compiled);
        for (id, op, steps) in marks {
            self.marks.insert(id, PlanMark { pass, op, steps });
        }
        self.passes.push(Arc::clone(&plan));
        plan
    }

    fn planned_at(&mut self, id: StagePrefixId) -> Option<Plan<'a>> {
        if let Some(plan) = self.planned.get(&id) {
            return Some(Arc::clone(plan));
        }
        let mark = self.marks.get(&id)?;
        let plan = mark.prefix_plan(&self.passes[mark.pass]);
        self.planned.insert(id, Arc::clone(&plan));
        Some(plan)
    }
}

/// Where a planned stage sits in the plan of the pass that planned it: the
/// op that applies it and, for a fused op, how many steps of the op's last
/// segment run up to and including it.
#[derive(Clone, Copy)]
struct PlanMark {
    pass: usize,
    op: usize,
    steps: usize,
}

impl PlanMark {
    fn prefix_plan<'a>(&self, plan: &Plan<'a>) -> Plan<'a> {
        let cut = match &plan[self.op] {
            LoweredOp::Fused(run) if run.last.len != self.steps => {
                Some(LoweredOp::Fused(FusedRun::new(
                    FusedSegment {
                        steps: Arc::clone(&run.last.steps),
                        len: self.steps,
                    },
                    run.earlier.clone(),
                )))
            }
            _ => None,
        };
        if cut.is_none() && self.op + 1 == plan.len() {
            return Arc::clone(plan);
        }
        let last = cut.unwrap_or_else(|| plan[self.op].clone());
        plan[..self.op].iter().cloned().chain([last]).collect()
    }
}

/// `base` followed by `stages`, each maximal run of fusable stages one fused
/// op; a run that continues `base`'s last fused op keeps its segments. Also
/// returns each stage's place in the new plan.
fn extend_plan<'a>(
    base: &[LoweredOp<'a>],
    stages: impl Iterator<Item = (StagePrefixId, &'a PipeStage)>,
    compiled: &CompiledFn,
) -> (Plan<'a>, Vec<(StagePrefixId, usize, usize)>) {
    let mut ops = base.to_vec();
    let mut run = OpenRun::default();
    let mut marks = Vec::new();
    for (id, stage) in stages {
        let pure_fusable = stage.fusable().filter(|step| {
            let func = match step {
                FusableStage::Map(f) | FusableStage::Filter(f) | FusableStage::FilterMap(f) => f,
            };
            !compiled.func_has_effects(func)
        });
        match pure_fusable {
            Some(step) => {
                if run.steps.is_empty() {
                    run.continue_from(&mut ops);
                }
                run.steps.push(FusedStep::from(step));
                marks.push((id, ops.len(), run.steps.len()));
            }
            None => {
                run.close_into(&mut ops);
                ops.push(LoweredOp::Single(stage));
                marks.push((id, ops.len() - 1, 0));
            }
        }
    }
    run.close_into(&mut ops);
    (ops.into(), marks)
}

#[derive(Default)]
struct OpenRun {
    inherited: Option<Arc<FusedRun>>,
    steps: Vec<FusedStep>,
}

impl OpenRun {
    fn continue_from(&mut self, ops: &mut Vec<LoweredOp<'_>>) {
        if let Some(LoweredOp::Fused(run)) = ops.last() {
            self.inherited = Some(Arc::clone(run));
            ops.pop();
        }
    }

    fn close_into(&mut self, ops: &mut Vec<LoweredOp<'_>>) {
        if self.steps.is_empty() {
            return;
        }
        let steps: Arc<[FusedStep]> = std::mem::take(&mut self.steps).into();
        let last = FusedSegment {
            len: steps.len(),
            steps,
        };
        ops.push(LoweredOp::Fused(FusedRun::new(last, self.inherited.take())));
    }
}

fn single_step_run(step: FusedStep) -> Arc<FusedRun> {
    FusedRun::new(
        FusedSegment {
            steps: Arc::new([step]),
            len: 1,
        },
        None,
    )
}

fn apply_fused_run(
    run: &FusedRun,
    elem: Value,
    compiled: &CompiledFn,
    limits: &PipeLimits,
    state: &StreamBudgetState,
) -> Result<Option<Value>, PipeError> {
    match run.earlier {
        None => apply_fused_steps(run.last.steps(), elem, compiled, limits, state),
        Some(_) => apply_fused_steps(
            run.segments().into_iter().flat_map(FusedSegment::steps),
            elem,
            compiled,
            limits,
            state,
        ),
    }
}

fn apply_fused_steps<'s>(
    steps: impl IntoIterator<Item = &'s FusedStep>,
    elem: Value,
    compiled: &CompiledFn,
    limits: &PipeLimits,
    state: &StreamBudgetState,
) -> Result<Option<Value>, PipeError> {
    let mut cur = elem;
    for step in steps {
        match step.apply(cur, compiled, limits, state)? {
            Some(next) => cur = next,
            None => return Ok(None),
        }
    }
    Ok(Some(cur))
}

fn lower_fused_run(
    up: Pipe<Value>,
    run: Arc<FusedRun>,
    compiled: &Arc<CompiledFn>,
    limits: &PipeLimits,
    state: &Arc<StreamBudgetState>,
) -> Pipe<Value> {
    let compiled = Arc::clone(compiled);
    let lim = limits.clone();
    let st = Arc::clone(state);
    counted_fused_operator(
        up.try_filter_map(move |elem| apply_fused_run(&run, elem, &compiled, &lim, &st)),
    )
}

#[cfg(test)]
thread_local! {
    static FUSED_RUN_OPERATORS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn counted_fused_operator<B: Send + 'static>(pipe: Pipe<B>) -> Pipe<B> {
    #[cfg(test)]
    FUSED_RUN_OPERATORS.with(|count| count.set(count.get() + 1));
    pipe
}

impl<'a> Lowering<'a> {
    #[cfg(test)]
    fn head(&mut self, head: &'a PipeHead) -> Result<Pipe<Value>, PipeError> {
        self.run_work(vec![LowerTask::EnterHead(head)])
    }

    fn leaf_head(&self, head: &PipeHead) -> Result<Pipe<Value>, PipeError> {
        let compiled = Arc::clone(&self.compiled);
        let registry = Arc::clone(&self.registry);
        let limits = self.limits;
        let state = Arc::clone(&self.state);
        match head {
            PipeHead::FromList(list) => {
                let items = list.as_slice().to_vec();
                Ok(attach_element_budget(
                    Pipe::from_iter(items),
                    limits,
                    &state,
                ))
            }
            PipeHead::Empty => {
                let lim = limits.clone();
                let st = Arc::clone(&state);
                Ok(Pipe::from_pull(move || {
                    let lim = lim.clone();
                    let st = Arc::clone(&st);
                    Box::new(EmptyPull {
                        limits: lim,
                        state: st,
                    })
                }))
            }
            PipeHead::Once(val) => Ok(attach_element_budget(
                Pipe::once(val.clone()),
                limits,
                &state,
            )),
            PipeHead::Iterate { init, step } => {
                let init = init.clone();
                let effectful = compiled.func_has_effects(step);
                let step = step.clone();
                let lim = limits.clone();
                let st = Arc::clone(&state);
                let reg = Arc::clone(&registry);
                Ok(Pipe::from_pull(move || {
                    Box::new(IteratePull {
                        compiled: Arc::clone(&compiled),
                        registry: Arc::clone(&reg),
                        current: Some(init.clone()),
                        step: step.clone(),
                        effectful,
                        limits: lim.clone(),
                        state: Arc::clone(&st),
                    })
                }))
            }
            PipeHead::Unfold { seed, step } => {
                let seed = seed.clone();
                let effectful = compiled.func_has_effects(step);
                let step = step.clone();
                let lim = limits.clone();
                let st = Arc::clone(&state);
                let reg = Arc::clone(&registry);
                Ok(Pipe::from_pull(move || {
                    Box::new(UnfoldPull {
                        compiled: Arc::clone(&compiled),
                        registry: Arc::clone(&reg),
                        seed: Some(seed.clone()),
                        step: step.clone(),
                        effectful,
                        limits: lim.clone(),
                        state: Arc::clone(&st),
                    })
                }))
            }
            PipeHead::Source { name, args } => {
                let Some(factory) = registry.sources.get(name.as_ref()) else {
                    return Err(PipeError::from(format!(
                        "unregistered pipe source `{name}`"
                    )));
                };
                let pipe = (factory)(args)?;
                Ok(attach_element_budget(pipe, limits, &state))
            }
            PipeHead::Merge(_) | PipeHead::Zip(..) => {
                unreachable!("Lowering::head lowers merge and zip heads")
            }
        }
    }
}

fn lower_stage(
    up: Pipe<Value>,
    stage: &PipeStage,
    compiled: &Arc<CompiledFn>,
    registry: &Arc<PipeRegistry>,
    limits: &PipeLimits,
    state: &Arc<StreamBudgetState>,
) -> Pipe<Value> {
    let compiled = Arc::clone(compiled);
    let lim = limits.clone();
    let st = Arc::clone(state);
    match stage {
        PipeStage::Map(func) => {
            if compiled.func_has_effects(func) {
                let func = func.clone();
                let registry = Arc::clone(registry);
                up.eval_map(move |elem| {
                    eval_io_func(
                        Arc::clone(&compiled),
                        func.clone(),
                        vec![elem],
                        Arc::clone(&registry),
                        lim.clone(),
                        Arc::clone(&st),
                    )
                })
            } else {
                let step = FusedStep::from(FusableStage::Map(func));
                lower_fused_run(up, single_step_run(step), &compiled, &lim, &st)
            }
        }
        PipeStage::Filter(func) => {
            if compiled.func_has_effects(func) {
                let func = func.clone();
                let registry = Arc::clone(registry);
                up.eval_filter_map(move |elem| {
                    let compiled = Arc::clone(&compiled);
                    let func = func.clone();
                    let registry = Arc::clone(&registry);
                    let lim = lim.clone();
                    let st = Arc::clone(&st);
                    async move {
                        match eval_io_func(compiled, func, vec![elem.clone()], registry, lim, st)
                            .await?
                        {
                            Value::Bool(true) => Ok(Some(elem)),
                            Value::Bool(false) => Ok(None),
                            _ => Err(PipeError::from("pipe/filter predicate must return bool")),
                        }
                    }
                })
            } else {
                let step = FusedStep::from(FusableStage::Filter(func));
                lower_fused_run(up, single_step_run(step), &compiled, &lim, &st)
            }
        }
        PipeStage::FilterMap(func) => {
            if compiled.func_has_effects(func) {
                let func = func.clone();
                let registry = Arc::clone(registry);
                up.eval_filter_map(move |elem| {
                    let compiled = Arc::clone(&compiled);
                    let func = func.clone();
                    let registry = Arc::clone(&registry);
                    let lim = lim.clone();
                    let st = Arc::clone(&st);
                    async move {
                        match &eval_io_func(compiled, func, vec![elem], registry, lim, st).await? {
                            Value::Option(Some(v)) => Ok(Some(Value::clone(v))),
                            Value::Option(None) => Ok(None),
                            _ => Err(PipeError::from(
                                "pipe/filter-map closure must return (option T)",
                            )),
                        }
                    }
                })
            } else {
                let step = FusedStep::from(FusableStage::FilterMap(func));
                lower_fused_run(up, single_step_run(step), &compiled, &lim, &st)
            }
        }
        PipeStage::FlatMap(func) => {
            let func = func.clone();
            let registry = Arc::clone(registry);
            if compiled.func_has_effects(&func) {
                up.eval_flat_map(move |elem| {
                    let compiled = Arc::clone(&compiled);
                    let func = func.clone();
                    let registry = Arc::clone(&registry);
                    let lim = lim.clone();
                    let st = Arc::clone(&st);
                    async move {
                        let val = eval_io_func(
                            Arc::clone(&compiled),
                            func,
                            vec![elem],
                            Arc::clone(&registry),
                            lim.clone(),
                            Arc::clone(&st),
                        )
                        .await?;
                        let Value::Pipe(inner_pipe) = &val else {
                            return Err(PipeError::from(
                                "pipe/flat-map closure must return (pipe T)",
                            ));
                        };
                        compile_pipe_with_state(compiled, &inner_pipe.0, registry, &lim, st)
                    }
                })
            } else {
                up.try_map(move |elem| {
                    let val = eval_pure_func(&compiled, &func, &[elem], &lim, &st)?;
                    let Value::Pipe(inner_pipe) = &val else {
                        return Err(PipeError::from(
                            "pipe/flat-map closure must return (pipe T)",
                        ));
                    };
                    compile_pipe_with_state(
                        Arc::clone(&compiled),
                        &inner_pipe.0,
                        Arc::clone(&registry),
                        &lim,
                        Arc::clone(&st),
                    )
                })
                .flatten()
            }
        }
        PipeStage::Scan { init, step } => {
            let init = ScanState::new(init.clone(), st.resolved_budget(&lim));
            let step = step.clone();
            if compiled.func_has_effects(&step) {
                let registry = Arc::clone(registry);
                up.eval_scan(init, move |mut scan_state, elem| {
                    let compiled = Arc::clone(&compiled);
                    let step = step.clone();
                    let registry = Arc::clone(&registry);
                    let lim = lim.clone();
                    let st = Arc::clone(&st);
                    async move {
                        scan_state.ensure_init_charged(&lim.cancel)?;
                        let next = eval_io_func(
                            compiled,
                            step,
                            vec![scan_state.acc.clone(), elem],
                            registry,
                            lim.clone(),
                            st,
                        )
                        .await?;
                        scan_state.guard.set_bytes(next.heap_bytes(), &lim.cancel)?;
                        scan_state.acc = next.clone();
                        Ok((scan_state, next))
                    }
                })
            } else {
                up.try_scan(init, move |scan_state, elem| {
                    scan_state.ensure_init_charged(&lim.cancel)?;
                    let next = eval_pure_func(
                        &compiled,
                        &step,
                        &[scan_state.acc.clone(), elem],
                        &lim,
                        &st,
                    )?;
                    scan_state.guard.set_bytes(next.heap_bytes(), &lim.cancel)?;
                    scan_state.acc = next.clone();
                    Ok(next)
                })
            }
        }
        PipeStage::Take(n) => up.take((*n).max(0) as usize),
        PipeStage::Drop(n) => up.skip((*n).max(0) as usize),
        PipeStage::TakeWhile(func) => {
            let func = func.clone();
            if compiled.func_has_effects(&func) {
                let registry = Arc::clone(registry);
                up.eval_take_while(move |elem| {
                    let compiled = Arc::clone(&compiled);
                    let func = func.clone();
                    let registry = Arc::clone(&registry);
                    let lim = lim.clone();
                    let st = Arc::clone(&st);
                    let elem = elem.clone();
                    async move {
                        match eval_io_func(compiled, func, vec![elem], registry, lim, st).await? {
                            Value::Bool(keep) => Ok(keep),
                            _ => Err(PipeError::from(
                                "pipe/take-while predicate must return bool",
                            )),
                        }
                    }
                })
            } else {
                up.try_take_while(move |elem| {
                    match eval_pure_func(&compiled, &func, std::slice::from_ref(elem), &lim, &st)? {
                        Value::Bool(keep) => Ok(keep),
                        _ => Err(PipeError::from(
                            "pipe/take-while predicate must return bool",
                        )),
                    }
                })
            }
        }
        PipeStage::Chunks(n) => up.chunks((*n).max(1) as usize).map(Value::list),
        PipeStage::Enumerate => up
            .enumerate()
            .map(|(i, x)| Value::tuple(vec![Value::Int(i as i64), x])),
        PipeStage::ChunksTimeout { size, timeout_ms } => up
            .chunks_timeout(
                (*size).max(1) as usize,
                Duration::from_millis((*timeout_ms).max(0) as u64),
            )
            .map(Value::list),
        PipeStage::Throttle { ms } => up.throttle(Duration::from_millis((*ms).max(0) as u64)),
        PipeStage::Debounce { ms } => up.debounce(Duration::from_millis((*ms).max(0) as u64)),
        PipeStage::Timeout { ms } => up.timeout(Duration::from_millis((*ms).max(0) as u64)),
        PipeStage::DelayBy { ms } => up.delay_by(Duration::from_millis((*ms).max(0) as u64)),
    }
}

/// Failure outcome of [`run_terminal_checked`], preserving typed klisp `fail` values.
#[derive(Debug)]
pub enum TerminalError {
    /// A pipe stage raised a typed klisp `fail` value.
    Failed(Value),
    /// The stream failed with a runtime or host [`PipeError`].
    Pipe(PipeError),
}

/// Executes a [`PipeTerminal`] (`Fold`, `Collect`, `First`, `Count`, `ForEach`) to completion,
/// preserving typed stage failures in [`TerminalError::Failed`].
pub async fn run_terminal_checked(
    compiled: Arc<CompiledFn>,
    terminal: &PipeTerminal,
    registry: Arc<PipeRegistry>,
    limits: &PipeLimits,
) -> Result<Value, TerminalError> {
    let state = Arc::new(StreamBudgetState::new());
    match run_terminal_with_state(compiled, terminal, registry, limits, state).await {
        Ok(val) => Ok(val),
        Err(err) => match err.downcast::<StageFailureError>() {
            Ok(StageFailureError(fail_val)) => Err(TerminalError::Failed(fail_val)),
            Err(err) => Err(TerminalError::Pipe(err)),
        },
    }
}

/// Executes a [`PipeTerminal`] (`Fold`, `Collect`, `First`, `Count`, `ForEach`) to completion.
pub async fn run_terminal(
    compiled: Arc<CompiledFn>,
    terminal: &PipeTerminal,
    registry: Arc<PipeRegistry>,
    limits: &PipeLimits,
) -> Result<Value, PipeError> {
    let state = Arc::new(StreamBudgetState::new());
    run_terminal_with_state(compiled, terminal, registry, limits, state).await
}

async fn run_terminal_with_state(
    compiled: Arc<CompiledFn>,
    terminal: &PipeTerminal,
    registry: Arc<PipeRegistry>,
    limits: &PipeLimits,
    state: Arc<StreamBudgetState>,
) -> Result<Value, PipeError> {
    state.check_cancel(limits)?;
    match terminal {
        PipeTerminal::Collect(pipe_val) => {
            let pipe = compile_pipe_with_state(compiled, pipe_val, registry, limits, state)?;
            let items = pipe.collect().await?;
            Ok(Value::list(items))
        }
        PipeTerminal::First(pipe_val) => {
            let pipe = compile_pipe_with_state(compiled, pipe_val, registry, limits, state)?;
            let first = pipe.first().await?;
            Ok(match first {
                Some(v) => Value::some(v),
                None => Value::nil(),
            })
        }
        PipeTerminal::Count(pipe_val) => {
            let pipe = compile_pipe_with_state(compiled, pipe_val, registry, limits, state)?;
            let n = pipe.count().await?;
            Ok(Value::Int(n as i64))
        }
        PipeTerminal::Fold { pipe, init, step } => {
            let up = compile_pipe_with_state(
                Arc::clone(&compiled),
                pipe,
                Arc::clone(&registry),
                limits,
                Arc::clone(&state),
            )?;
            let init = init.clone();
            let step = step.clone();
            let lim = limits.clone();
            let st = Arc::clone(&state);
            let mut guard = BudgetGuard::new(st.resolved_budget(&lim));
            guard.set_bytes(init.heap_bytes(), &lim.cancel)?;
            if compiled.func_has_effects(&step) {
                let (acc, _guard) = up
                    .eval_fold((init, guard), move |(acc, mut guard), item| {
                        let compiled = Arc::clone(&compiled);
                        let step = step.clone();
                        let registry = Arc::clone(&registry);
                        let lim = lim.clone();
                        let st = Arc::clone(&st);
                        async move {
                            let next = eval_io_func(
                                compiled,
                                step,
                                vec![acc, item],
                                registry,
                                lim.clone(),
                                st,
                            )
                            .await?;
                            guard.set_bytes(next.heap_bytes(), &lim.cancel)?;
                            Ok((next, guard))
                        }
                    })
                    .await?;
                Ok(acc)
            } else {
                up.try_fold_chunks(Ok(init), move |acc_res, chunk| {
                    let mut acc = match acc_res {
                        Ok(a) => a,
                        Err(e) => return std::ops::ControlFlow::Break(Err(e)),
                    };
                    for item in chunk {
                        match eval_pure_func(&compiled, &step, &[acc, item], &lim, &st) {
                            Ok(next) => {
                                if let Err(e) = guard.set_bytes(next.heap_bytes(), &lim.cancel) {
                                    return std::ops::ControlFlow::Break(Err(e));
                                }
                                acc = next;
                            }
                            Err(e) => return std::ops::ControlFlow::Break(Err(e)),
                        }
                    }
                    std::ops::ControlFlow::Continue(Ok(acc))
                })
                .await?
            }
        }
        PipeTerminal::ForEach { pipe, action } => {
            let up = compile_pipe_with_state(
                Arc::clone(&compiled),
                pipe,
                Arc::clone(&registry),
                limits,
                Arc::clone(&state),
            )?;
            let action = action.clone();
            let lim = limits.clone();
            let st = Arc::clone(&state);
            let count = Arc::new(AtomicUsize::new(0));
            let count_clone = Arc::clone(&count);
            let effectful = compiled.func_has_effects(&action);
            up.eval_for_each(move |elem| {
                let compiled = Arc::clone(&compiled);
                let action = action.clone();
                let registry = Arc::clone(&registry);
                let lim = lim.clone();
                let st = Arc::clone(&st);
                let count_clone = Arc::clone(&count_clone);
                async move {
                    if effectful {
                        eval_io_func(compiled, action, vec![elem], registry, lim, st).await?;
                    } else {
                        eval_pure_func(&compiled, &action, &[elem], &lim, &st)?;
                    }
                    count_clone.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                }
            })
            .await?;
            Ok(Value::Int(count.load(Ordering::Relaxed) as i64))
        }
    }
}

/// Error returned by [`drive_fn`] when driving a [`CompiledFn`] to completion fails.
#[derive(Debug)]
pub enum DriveError {
    /// The klisp VM or journal replay returned a [`CallError`].
    Call(CallError),
    /// A stream terminal failed with a [`PipeError`] that was not caught by `recover`.
    Pipe(PipeError),
    /// A host command or stream source was not registered in [`PipeRegistry`].
    Unregistered(String),
}

impl std::fmt::Display for DriveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DriveError::Call(e) => write!(f, "klisp call error: {e:?}"),
            DriveError::Pipe(e) => write!(f, "pipe error: {e}"),
            DriveError::Unregistered(name) => write!(f, "unregistered command or source: {name}"),
        }
    }
}

impl std::error::Error for DriveError {}

/// Policy for handling host pipe terminal infrastructure errors ([`PipeError`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PipeErrorPolicy {
    /// Record [`PipeError`] as a string command error in the journal (matches [`drive_fn`]).
    #[default]
    JournalError,
    /// Abort driving immediately and return `Err(DriveError::Pipe(err))`.
    FailFast,
}

/// Configuration for [`drive_pipe_io`].
#[derive(Clone, Debug)]
pub struct DriveOptions {
    /// VM fuel budget per `step_batch` invocation.
    pub step_fuel: u64,
    /// Maximum number of IO steps permitted across the call.
    pub max_steps: usize,
    /// How to handle infrastructure [`PipeError`]s returned by pipe terminals.
    pub pipe_error_policy: PipeErrorPolicy,
}

impl Default for DriveOptions {
    fn default() -> Self {
        Self {
            step_fuel: DEFAULT_FUEL,
            max_steps: DEFAULT_MAX_STEPS,
            pipe_error_policy: PipeErrorPolicy::default(),
        }
    }
}

async fn execute_batch_commands(
    cmds: Vec<IndexedCommand>,
    journal: &mut Journal,
    registry: &PipeRegistry,
) -> Result<(), DriveError> {
    let mut futs = Vec::with_capacity(cmds.len());
    for item in cmds {
        let Some(handler) = registry.commands.get(&item.command.name) else {
            return Err(DriveError::Unregistered(item.command.name));
        };
        let fut = (handler)(item.command.args.clone());
        futs.push((item.command, fut));
    }
    for (cmd, fut) in futs {
        match fut.await {
            Ok(res) => journal.push(cmd.name, cmd.args, res),
            Err(err) => journal.push_error(cmd.name, cmd.args, err),
        }
    }
    Ok(())
}

async fn execute_batch_pipes(
    pipes: Vec<IndexedPipe>,
    compiled: &Arc<CompiledFn>,
    journal: &mut Journal,
    registry: &Arc<PipeRegistry>,
    pipe_limits: &PipeLimits,
    policy: PipeErrorPolicy,
) -> Result<(), DriveError> {
    let mut join_set = tokio::task::JoinSet::new();
    for (pos, item) in pipes.into_iter().enumerate() {
        let compiled_c = Arc::clone(compiled);
        let registry_c = Arc::clone(registry);
        let limits_c = pipe_limits.clone();
        join_set.spawn(async move {
            let jcmd = item.terminal.to_journal_command();
            let res = run_terminal_checked(compiled_c, &item.terminal, registry_c, &limits_c).await;
            (pos, jcmd, res)
        });
    }
    let mut results = Vec::with_capacity(join_set.len());
    while let Some(joined) = join_set.join_next().await {
        let (pos, jcmd, res) =
            joined.map_err(|e| DriveError::Pipe(PipeError::Panicked(e.to_string())))?;
        results.push((pos, jcmd, res));
    }
    results.sort_by_key(|(pos, _, _)| *pos);
    for (_, jcmd, res) in results {
        match res {
            Ok(val) => journal.push(jcmd.name, jcmd.args, val),
            Err(TerminalError::Failed(val)) => {
                journal.push_failed(jcmd.name, jcmd.args, val);
            }
            Err(TerminalError::Pipe(err)) => match policy {
                PipeErrorPolicy::JournalError => {
                    journal.push_error(jcmd.name, jcmd.args, err.to_string());
                }
                PipeErrorPolicy::FailFast => return Err(DriveError::Pipe(err)),
            },
        }
    }
    Ok(())
}

fn step_batch_with_pipe_limits(
    compiled: &CompiledFn,
    args: &[Value],
    journal: &mut Journal,
    pipe_limits: &PipeLimits,
    options: &DriveOptions,
    fuel_spent: u64,
) -> BatchStepOutcome {
    let cancel = || pipe_limits.cancel.is_cancelled();
    let budget: &dyn Budget = pipe_limits
        .budget
        .as_deref()
        .map_or(&Unlimited as &dyn Budget, |b| b as &dyn Budget);
    let limits = Limits::unbounded(options.step_fuel)
        .with_max_depth(pipe_limits.max_depth)
        .with_max_pipe_operators(pipe_limits.max_pipe_operators)
        .with_cancel(&cancel)
        .with_budget(budget);
    let chain_limits = ChainLimits::new(limits)
        .with_max_steps(options.max_steps)
        .with_fuel_spent(fuel_spent);
    compiled.step_batch(args, journal, &chain_limits)
}

/// Drives an `io`-effect [`CompiledFn`] to completion against `journal` and `registry`,
/// executing frontier IO commands and [`PipeTerminal`]s and recording completed outcomes in `journal`.
pub async fn drive_fn(
    compiled: Arc<CompiledFn>,
    args: &[Value],
    journal: &mut Journal,
    registry: Arc<PipeRegistry>,
    chain_limits: &ChainLimits<'_>,
    pipe_limits: &PipeLimits,
) -> Result<Value, DriveError> {
    let mut fuel_spent = chain_limits.fuel_spent;
    loop {
        let cur_limits = chain_limits.with_fuel_spent(fuel_spent);
        let outcome = compiled.step_batch(args, journal, &cur_limits);
        fuel_spent = fuel_spent.saturating_add(outcome.fuel_used);
        match outcome.result.map_err(DriveError::Call)? {
            BatchStepResult::Done(val) => return Ok(val),
            BatchStepResult::Commands(cmds) => {
                execute_batch_commands(cmds, journal, &registry).await?;
            }
            BatchStepResult::Pipes(pipes) => {
                execute_batch_pipes(
                    pipes,
                    &compiled,
                    journal,
                    &registry,
                    pipe_limits,
                    PipeErrorPolicy::JournalError,
                )
                .await?;
            }
            other => {
                return Err(DriveError::Pipe(PipeError::from(format!(
                    "unexpected klisp batch step result: {other:?}"
                ))));
            }
        }
    }
}

/// `Send`-safe driver that executes a pipe-IO [`CompiledFn`] to completion using
/// [`PipeLimits`] for cancellation, memory budget, depth, and fuel accounting.
///
/// Builds per-iteration [`Limits`] and [`ChainLimits`] locally without holding
/// non-`Send` references across `.await` points. Rejects unregistered host
/// commands with [`DriveError::Unregistered`].
pub async fn drive_pipe_io(
    compiled: Arc<CompiledFn>,
    args: &[Value],
    registry: Arc<PipeRegistry>,
    pipe_limits: &PipeLimits,
    options: &DriveOptions,
) -> Result<Value, DriveError> {
    let mut journal = Journal::new();
    let mut fuel_spent = 0u64;
    loop {
        if pipe_limits.cancel.is_cancelled() {
            return Err(DriveError::Call(CallError::Cancelled));
        }
        let outcome = step_batch_with_pipe_limits(
            &compiled,
            args,
            &mut journal,
            pipe_limits,
            options,
            fuel_spent,
        );
        fuel_spent = fuel_spent.saturating_add(outcome.fuel_used);
        match outcome.result.map_err(DriveError::Call)? {
            BatchStepResult::Done(val) => return Ok(val),
            BatchStepResult::Commands(cmds) => {
                execute_batch_commands(cmds, &mut journal, &registry).await?;
            }
            BatchStepResult::Pipes(pipes) => {
                execute_batch_pipes(
                    pipes,
                    &compiled,
                    &mut journal,
                    &registry,
                    pipe_limits,
                    options.pipe_error_policy,
                )
                .await?;
            }
            other => {
                return Err(DriveError::Pipe(PipeError::from(format!(
                    "unexpected klisp batch step result: {other:?}"
                ))));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use klisp::{
        BoundaryType, CommandSig, CommandType, Dialect, Journal, Value, declare, declare_with,
    };

    #[tokio::test]
    async fn iterate_and_unfold_lower_through_pure_and_time_operators() {
        let f = declare(
            "stream_ops",
            r#"(fn [^int factor]
                 (let [iter_p (pipe/iterate 1 (fn [x] (+ x 1)))
                       evens (pipe/filter iter_p (fn [x] (= (% x 2) 0)))
                       mapped (pipe/map evens (fn [x] (* x factor)))
                       fmap (pipe/filter-map mapped (fn [x] (if (> x 20) (some (+ x 1)) nil)))
                       flat (pipe/flat-map fmap (fn [x] (pipe/from-list (cons x (cons (+ x 100) [])))))
                       taken (pipe/take (pipe/drop flat 1) 4)
                       scanned (pipe/scan taken 0 (fn [acc x] (+ acc x)))
                       unfold_p (pipe/unfold (tuple 0 1) (fn [st]
                                  (let [(tuple a b) st]
                                    (if (> a 20) nil (some (tuple a (tuple b (+ a b))))))))
                       zipped (pipe/enumerate (pipe/zip scanned unfold_p))
                       chunked (pipe/chunks-timeout (pipe/chunks zipped 2) 2 50)
                       batches (pipe/collect chunked)]
                   (fold (fn [outer acc1]
                           (+ acc1
                              (fold (fn [inner acc2]
                                      (+ acc2
                                         (fold (fn [elem acc3]
                                                 (let [(tuple idx (tuple s u)) elem]
                                                   (+ acc3 (+ idx (+ s u)))))
                                               0
                                               inner)))
                                    0
                                    outer)))
                         0
                         batches)))"#,
        )
        .expect("valid stream_ops");

        let compiled = Arc::new(f);
        let mut journal = Journal::new();
        let registry = Arc::new(PipeRegistry::new());
        let chain_limits = ChainLimits::unbounded(DEFAULT_FUEL);
        let pipe_limits = PipeLimits::default();

        let out = drive_fn(
            compiled,
            &[Value::Int(10)],
            &mut journal,
            registry,
            &chain_limits,
            &pipe_limits,
        )
        .await
        .expect("drive_fn succeeds");

        assert_eq!(journal.len(), 1);
        assert_eq!(journal.entries()[0].command, "pipe/collect");
        assert_eq!(out, Value::Int(1160));
    }

    #[tokio::test]
    async fn host_pipe_source_eval_map_and_for_each_execute_async_commands() {
        let dialect = Dialect::new()
            .pipe_source(CommandSig::new(
                "events",
                vec![CommandType::Scalar(BoundaryType::Text)],
                CommandType::Scalar(BoundaryType::Int),
            ))
            .command(CommandSig::new(
                "enrich",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ))
            .command(CommandSig::new(
                "record_sink",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Bool),
            ));

        let f = declare_with(
            &dialect,
            "process_events",
            r#"(fn [^text topic ^int bonus]
                 (let [src (events topic)
                       enriched (pipe/map src (fn [x] (+ (enrich x) bonus)))
                       bounded (pipe/take-while enriched (fn [x] (< x 50)))]
                   (pipe/for-each bounded (fn [v] (record_sink v)))))"#,
        )
        .expect("valid process_events");

        let recorded = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded_clone = Arc::clone(&recorded);

        let registry = Arc::new(
            PipeRegistry::new()
                .with_source("events", |args| {
                    assert_eq!(args, &[Value::text("orders")]);
                    Ok(Pipe::from_iter(vec![
                        Value::Int(1),
                        Value::Int(2),
                        Value::Int(3),
                        Value::Int(10),
                    ]))
                })
                .with_command("enrich", |args| async move {
                    let Value::Int(n) = args[0] else {
                        return Err("expected int".into());
                    };
                    Ok(Value::Int(n * 10))
                })
                .with_command("record_sink", move |args| {
                    let recorded_clone = Arc::clone(&recorded_clone);
                    async move {
                        let Value::Int(n) = args[0] else {
                            return Err("expected int".into());
                        };
                        recorded_clone.lock().unwrap().push(n);
                        Ok(Value::Bool(true))
                    }
                }),
        );

        let mut journal = Journal::new();
        let res = drive_fn(
            Arc::new(f),
            &[Value::text("orders"), Value::Int(5)],
            &mut journal,
            registry,
            &ChainLimits::unbounded(DEFAULT_FUEL),
            &PipeLimits::default(),
        )
        .await
        .expect("process_events succeeds");

        assert_eq!(res, Value::Int(3));
        assert_eq!(*recorded.lock().unwrap(), vec![15, 25, 35]);
        assert_eq!(journal.len(), 1);
        assert_eq!(journal.entries()[0].command, "pipe/for-each");
    }

    #[tokio::test]
    async fn fan_out_in_io_both_records_two_journal_entries_and_replays_in_o1() {
        let dialect = Dialect::new().pipe_source(CommandSig::new(
            "numbers",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ));

        let f = declare_with(
            &dialect,
            "fan_out_pipe",
            r#"(fn [^int n]
                 (let [p (pipe/map (numbers n) (fn [x] (* x 2)))]
                   (+ (pipe/fold p 0 +) (pipe/count p))))"#,
        )
        .expect("valid fan_out_pipe");

        let source_runs = Arc::new(AtomicUsize::new(0));
        let source_runs_clone = Arc::clone(&source_runs);
        let registry = Arc::new(PipeRegistry::new().with_source("numbers", move |args| {
            source_runs_clone.fetch_add(1, Ordering::SeqCst);
            let Value::Int(n) = args[0] else {
                return Err(PipeError::from("expected int"));
            };
            Ok(Pipe::from_iter((1..=n).map(Value::Int).collect::<Vec<_>>()))
        }));

        let compiled = Arc::new(f);
        let mut journal = Journal::new();
        let chain_limits = ChainLimits::unbounded(DEFAULT_FUEL);
        let pipe_limits = PipeLimits::default();

        let res = drive_fn(
            Arc::clone(&compiled),
            &[Value::Int(5)],
            &mut journal,
            Arc::clone(&registry),
            &chain_limits,
            &pipe_limits,
        )
        .await
        .expect("fan_out_pipe succeeds");

        // sum of (2, 4, 6, 8, 10) = 30; count = 5; 30 + 5 = 35
        assert_eq!(res, Value::Int(35));
        assert_eq!(journal.len(), 2);
        assert_eq!(journal.entries()[0].command, "pipe/fold");
        assert_eq!(journal.entries()[1].command, "pipe/count");
        assert_eq!(source_runs.load(Ordering::SeqCst), 2);

        // Replaying with populated journal resolves in O(1) without invoking the source again!
        let replay_res = drive_fn(
            Arc::clone(&compiled),
            &[Value::Int(5)],
            &mut journal,
            Arc::clone(&registry),
            &chain_limits,
            &pipe_limits,
        )
        .await
        .expect("replay succeeds");
        assert_eq!(replay_res, Value::Int(35));
        assert_eq!(source_runs.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn pipe_limits_enforce_max_elements_fuel_and_cancel_token_on_runaway_streams() {
        let f = declare(
            "runaway_iterate",
            r#"(fn [^int start]
                 (let [inf (pipe/iterate start (fn [x] (+ x 1)))]
                   (pipe/count inf)))"#,
        )
        .expect("valid runaway_iterate");
        let compiled = Arc::new(f);
        let registry = Arc::new(PipeRegistry::new());

        let step = compiled.step(
            &[Value::Int(0)],
            &Journal::new(),
            &ChainLimits::unbounded(DEFAULT_FUEL),
        );
        let StepResult::Pipe { terminal, .. } = step.result.unwrap() else {
            panic!("expected PipeTerminal");
        };

        // 1. max_elements limit aborts runaway stream
        let elem_limits = PipeLimits::default().with_max_elements(25);
        let err = run_terminal(
            Arc::clone(&compiled),
            &terminal,
            Arc::clone(&registry),
            &elem_limits,
        )
        .await
        .expect_err("expected max_elements error");
        assert!(
            err.to_string().contains("max_elements"),
            "unexpected error: {err}"
        );

        // 2. max_total_fuel limit aborts runaway stream
        let fuel_limits = PipeLimits::default()
            .with_max_elements(1_000_000)
            .with_max_total_fuel(50);
        let err = run_terminal(
            Arc::clone(&compiled),
            &terminal,
            Arc::clone(&registry),
            &fuel_limits,
        )
        .await
        .expect_err("expected max_total_fuel error");
        assert!(
            err.to_string().contains("max_total_fuel"),
            "unexpected error: {err}"
        );

        // 3. per_element_fuel limit aborts expensive per-element closure
        let expensive_f = declare(
            "expensive_elem",
            r#"(fn []
                 (let [xs [1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20]
                       p (pipe/map (pipe/once 1)
                                   (fn [x] (fold (fn [a b] (+ a b)) x xs)))]
                   (fold + 0 (pipe/collect p))))"#,
        )
        .expect("valid expensive_elem");
        let exp_compiled = Arc::new(expensive_f);
        let StepResult::Pipe {
            terminal: exp_term, ..
        } = exp_compiled
            .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap()
        else {
            panic!("expected PipeTerminal");
        };
        let per_elem_limits = PipeLimits::default().with_per_element_fuel(5);
        let err = run_terminal(
            Arc::clone(&exp_compiled),
            &exp_term,
            Arc::clone(&registry),
            &per_elem_limits,
        )
        .await
        .expect_err("expected per_element_fuel error");
        assert!(
            err.to_string().contains("per-element fuel"),
            "unexpected error: {err}"
        );

        // 4. CancelToken aborts runaway stream
        let token = CancelToken::new();
        token.cancel();
        let cancel_limits = PipeLimits::default().with_cancel(token);
        let err = run_terminal(
            Arc::clone(&compiled),
            &terminal,
            Arc::clone(&registry),
            &cancel_limits,
        )
        .await
        .expect_err("expected cancel error");
        assert!(
            err.to_string().contains("cancelled"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn merge_first_tuple_fold_time_operators_and_catch_recovery_work_end_to_end() {
        let f = declare(
            "merge_time_and_tuple_fold",
            r#"(fn [^int base]
                 (let [p1 (pipe/once base)
                       p2 (pipe/empty)
                       p3 (pipe/from-list (cons (+ base 10) (cons (+ base 20) [])))
                       merged (pipe/merge (cons p1 (cons p2 (cons p3 []))))
                       timed (pipe/delay-by (pipe/timeout (pipe/debounce (pipe/throttle merged 1) 1) 200) 1)
                       first_val (match (pipe/first merged) nil 0 (some v) v)
                       (tuple sum cnt) (pipe/fold timed
                                               (tuple 0 0)
                                               (fn [acc x]
                                                 (let [(tuple s c) acc]
                                                   (tuple (+ s x) (+ c 1)))))]
                   (+ first_val (+ sum cnt))))"#,
        )
        .expect("valid merge_time_and_tuple_fold");

        let mut journal = Journal::new();
        let out = drive_fn(
            Arc::new(f),
            &[Value::Int(5)],
            &mut journal,
            Arc::new(PipeRegistry::new()),
            &ChainLimits::unbounded(DEFAULT_FUEL),
            &PipeLimits::default(),
        )
        .await
        .expect("merge_time_and_tuple_fold succeeds");

        assert_eq!(journal.len(), 2);
        assert_eq!(journal.entries()[0].command, "pipe/first");
        assert_eq!(journal.entries()[1].command, "pipe/fold");
        if let Value::Int(v) = out {
            assert!(v > 0);
        } else {
            panic!("expected int result");
        }
    }

    fn collected_pipe(src: &str) -> (Arc<CompiledFn>, Arc<PipeVal>) {
        let compiled = Arc::new(declare("fused", src).expect("valid fused source"));
        let step = compiled.step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL));
        let Ok(StepResult::Pipe {
            terminal: PipeTerminal::Collect(pipe),
            ..
        }) = step.result
        else {
            panic!("expected a pipe/collect terminal");
        };
        (compiled, pipe)
    }

    fn plan_shape(pipe: &PipeVal, compiled: &CompiledFn) -> Vec<Option<usize>> {
        PrefixPlans::default()
            .plan(pipe, compiled)
            .iter()
            .map(|op| match op {
                LoweredOp::Fused(run) => {
                    Some(run.segments().iter().map(|segment| segment.len).sum())
                }
                LoweredOp::Single(_) => None,
            })
            .collect()
    }

    fn fused_runs<'p>(plan: &'p [LoweredOp<'_>]) -> Vec<&'p Arc<FusedRun>> {
        plan.iter()
            .filter_map(|op| match op {
                LoweredOp::Fused(run) => Some(run),
                LoweredOp::Single(_) => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn extensions_of_one_fused_prefix_share_its_planned_steps_and_each_yields_its_own_elements()
     {
        let (compiled, pipe) = collected_pipe(
            r#"(fn []
                 (let [base (pipe/map (pipe/from-list [1 2 3 4]) (fn [x] (+ x 1)))
                       evens (pipe/filter base (fn [x] (= (% x 2) 0)))
                       tens (pipe/take (pipe/map base (fn [x] (* x 10))) 3)
                       more (pipe/map tens (fn [x] (+ x 1)))]
                   (fold (fn [t n] (+ n 1)) 0
                         (pipe/collect (pipe/zip evens (pipe/zip tens more))))))"#,
        );
        let PipeHead::Zip(evens, rest) = pipe.head() else {
            panic!("expected a zip");
        };
        let PipeHead::Zip(tens, more) = rest.head() else {
            panic!("expected a zip");
        };
        let mut plans = PrefixPlans::default();
        let (evens_plan, tens_plan, more_plan) = (
            plans.plan(evens, &compiled),
            plans.plan(tens, &compiled),
            plans.plan(more, &compiled),
        );
        let (evens_runs, tens_runs, more_runs) = (
            fused_runs(&evens_plan),
            fused_runs(&tens_plan),
            fused_runs(&more_plan),
        );
        let ([evens_run], [tens_run], [more_head, more_tail]) = (
            evens_runs.as_slice(),
            tens_runs.as_slice(),
            more_runs.as_slice(),
        ) else {
            panic!("expected one, one and two fused runs");
        };
        let (evens_segments, tens_segments) = (evens_run.segments(), tens_run.segments());
        assert_eq!(
            evens_segments.len(),
            1,
            "evens plans base and filter as one segment"
        );
        assert_eq!(
            tens_segments.len(),
            2,
            "tens continues base's run with a segment"
        );
        assert!(Arc::ptr_eq(
            &evens_segments[0].steps,
            &tens_segments[0].steps
        ));
        assert_eq!(tens_segments[0].len, 1, "tens reuses only base's step");
        assert!(
            Arc::ptr_eq(tens_run, more_head),
            "more holds tens' run itself"
        );
        assert_eq!(more_tail.segments().len(), 1);
        let out = collect_with(
            compiled,
            pipe,
            &PipeLimits::default(),
            Arc::new(StreamBudgetState::new()),
        )
        .await
        .expect("the zip collects");
        let pair = |a: Value, b: Value| Value::tuple(vec![a, b]);
        assert_eq!(
            out,
            Value::list(vec![
                pair(Value::Int(2), pair(Value::Int(20), Value::Int(21))),
                pair(Value::Int(4), pair(Value::Int(30), Value::Int(31))),
            ])
        );
    }

    #[tokio::test]
    async fn pipes_each_one_map_past_the_previous_hold_its_planned_run_as_their_tail_and_each_yields_its_own_elements()
     {
        let (compiled, pipe) = collected_pipe(
            r#"(fn []
                 (let [a (pipe/map (pipe/once 1) (fn [x] (+ x 1)))
                       b (pipe/map a (fn [x] (* x 10)))
                       c (pipe/filter-map b (fn [x] (some (- x 3))))]
                   (fold + 0 (pipe/collect (pipe/merge (cons a (cons b (cons c []))))))))"#,
        );
        let PipeHead::Merge(inputs) = pipe.head() else {
            panic!("expected a merge");
        };
        let mut plans = PrefixPlans::default();
        let planned: Vec<_> = inputs
            .iter()
            .map(|input| plans.plan(input, &compiled))
            .collect();
        let runs: Vec<&Arc<FusedRun>> = planned.iter().flat_map(|plan| fused_runs(plan)).collect();
        let [a, b, c] = runs.as_slice() else {
            panic!("expected one fused run per pipe");
        };
        assert!(a.earlier.is_none());
        assert!(Arc::ptr_eq(b.earlier.as_ref().expect("b continues a"), a));
        assert!(Arc::ptr_eq(c.earlier.as_ref().expect("c continues b"), b));
        assert_eq!(c.segments().len(), 3);
        let out = collect_with(
            compiled,
            pipe,
            &PipeLimits::default(),
            Arc::new(StreamBudgetState::new()),
        )
        .await
        .expect("the merge collects");
        let Value::List(list) = &out else {
            panic!("the merge collects a list, got {out:?}");
        };
        let mut out = list.as_slice().to_vec();
        out.sort_by(|x, y| x.compare(y).expect("ints compare"));
        assert_eq!(out, [2, 17, 20].map(Value::Int));
    }

    async fn collect_with(
        compiled: Arc<CompiledFn>,
        pipe: Arc<PipeVal>,
        limits: &PipeLimits,
        state: Arc<StreamBudgetState>,
    ) -> Result<Value, PipeError> {
        run_terminal_with_state(
            compiled,
            &PipeTerminal::Collect(pipe),
            Arc::new(PipeRegistry::new()),
            limits,
            state,
        )
        .await
    }

    fn ints(items: impl IntoIterator<Item = i64>) -> Value {
        Value::list(items.into_iter().map(Value::Int).collect())
    }

    #[tokio::test]
    async fn fused_run_of_map_filter_and_filter_map_yields_the_unfused_elements() {
        let (compiled, pipe) = collected_pipe(
            r#"(fn []
                 (let [tripled (pipe/map (pipe/from-list [1 2 3 4 5 6]) (fn [x] (* x 3)))
                       evens (pipe/filter tripled (fn [x] (= (% x 2) 0)))
                       big (pipe/filter-map evens (fn [x] (if (> x 6) (some (+ x 1)) nil)))
                       scaled (pipe/map big (fn [x] (* x 10)))]
                   (fold + 0 (pipe/collect scaled))))"#,
        );

        assert_eq!(plan_shape(&pipe, &compiled), vec![Some(4)]);
        let out = collect_with(
            compiled,
            pipe,
            &PipeLimits::default(),
            Arc::new(StreamBudgetState::new()),
        )
        .await
        .expect("fused run collects");
        assert_eq!(out, ints([130, 190]));
    }

    async fn collect_each_stage_lowered_alone(
        compiled: Arc<CompiledFn>,
        pipe: &PipeVal,
    ) -> Result<Value, PipeError> {
        let registry = Arc::new(PipeRegistry::new());
        let limits = PipeLimits::default();
        let state = Arc::new(StreamBudgetState::new());
        let mut lowered = Lowering::new(
            Arc::clone(&compiled),
            Arc::clone(&registry),
            &limits,
            Arc::clone(&state),
        )
        .head(pipe.head())?;
        for stage in pipe.stages() {
            lowered = lower_stage(lowered, stage, &compiled, &registry, &limits, &state);
        }
        Ok(Value::list(lowered.collect().await?))
    }

    #[tokio::test]
    async fn a_lone_map_filter_or_filter_map_lowers_as_a_one_step_fused_run() {
        let cases = [
            (
                "(pipe/map (pipe/from-list [1 2 3]) (fn [x] (* x 10)))",
                ints([10, 20, 30]),
            ),
            (
                "(pipe/filter (pipe/from-list [1 2 3]) (fn [x] (> x 1)))",
                ints([2, 3]),
            ),
            (
                "(pipe/filter-map (pipe/from-list [1 2 3]) (fn [x] (if (> x 2) (some (* x 7)) nil)))",
                ints([21]),
            ),
        ];
        for (stage_src, expected) in cases {
            let (compiled, pipe) =
                collected_pipe(&format!("(fn [] (fold + 0 (pipe/collect {stage_src})))"));
            let stage = pipe.stages().next().expect("one stage");
            assert!(
                matches!(
                    (stage, stage.fusable()),
                    (PipeStage::Map(_), Some(FusableStage::Map(_)))
                        | (PipeStage::Filter(_), Some(FusableStage::Filter(_)))
                        | (PipeStage::FilterMap(_), Some(FusableStage::FilterMap(_)))
                ),
                "{stage_src} is fusable as its own kind"
            );
            assert_eq!(
                plan_shape(&pipe, &compiled),
                vec![Some(1)],
                "{stage_src} plans one run"
            );
            let fused = collect_with(
                Arc::clone(&compiled),
                Arc::clone(&pipe),
                &PipeLimits::default(),
                Arc::new(StreamBudgetState::new()),
            )
            .await
            .expect("fused run collects");
            assert_eq!(fused, expected, "{stage_src} through the fused plan");
            let alone = collect_each_stage_lowered_alone(compiled, &pipe)
                .await
                .expect("stage lowered alone collects");
            assert_eq!(alone, expected, "{stage_src} through lower_stage");
        }
    }

    #[tokio::test]
    async fn fused_run_is_split_by_scan_and_take_into_two_fused_operators() {
        let (compiled, pipe) = collected_pipe(
            r#"(fn []
                 (let [front (pipe/filter (pipe/map (pipe/from-list [1 2 3 4]) (fn [x] (+ x 1)))
                                          (fn [x] (> x 2)))
                       sums (pipe/take (pipe/scan front 0 (fn [acc x] (+ acc x))) 2)
                       back (pipe/filter-map (pipe/map sums (fn [x] (* x 2)))
                                             (fn [x] (some (+ x 1))))]
                   (fold + 0 (pipe/collect back))))"#,
        );

        assert_eq!(
            plan_shape(&pipe, &compiled),
            vec![Some(2), None, None, Some(2)]
        );
        assert_eq!(
            pipe.expanded_operators(),
            1 + plan_shape(&pipe, &compiled).len()
        );
        let out = collect_with(
            compiled,
            pipe,
            &PipeLimits::default(),
            Arc::new(StreamBudgetState::new()),
        )
        .await
        .expect("split runs collect");
        assert_eq!(out, ints([7, 15]));
    }

    #[tokio::test]
    async fn fused_run_charges_per_element_fuel_per_stage_as_unfused_stages_did() {
        let (one_compiled, one_map) = collected_pipe(
            r#"(fn []
                 (fold + 0 (pipe/collect (pipe/map (pipe/once 1) (fn [x] (+ x 1))))))"#,
        );
        let one_state = Arc::new(StreamBudgetState::new());
        collect_with(
            one_compiled,
            one_map,
            &PipeLimits::default(),
            Arc::clone(&one_state),
        )
        .await
        .expect("one map collects");
        let stage_fuel = one_state.total_fuel();
        assert!(stage_fuel > 0);

        let (compiled, four_maps) = collected_pipe(
            r#"(fn []
                 (let [inc (fn [x] (+ x 1))]
                   (fold + 0 (pipe/collect (pipe/map (pipe/map (pipe/map (pipe/map (pipe/once 1) inc) inc) inc) inc)))))"#,
        );
        assert_eq!(plan_shape(&four_maps, &compiled), vec![Some(4)]);

        let fits = PipeLimits::default().with_per_element_fuel(stage_fuel);
        let state = Arc::new(StreamBudgetState::new());
        let out = collect_with(
            Arc::clone(&compiled),
            Arc::clone(&four_maps),
            &fits,
            Arc::clone(&state),
        )
        .await
        .expect("each stage fits the per-element fuel");
        assert_eq!(out, ints([5]));
        assert_eq!(state.total_fuel(), stage_fuel * 4);

        let short = PipeLimits::default().with_per_element_fuel(stage_fuel - 1);
        let err = collect_with(
            compiled,
            four_maps,
            &short,
            Arc::new(StreamBudgetState::new()),
        )
        .await
        .expect_err("a stage over the per-element fuel fails");
        assert!(
            err.to_string().contains("per-element fuel"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn fused_run_of_10000_map_and_filter_stages_is_one_operator_on_a_2_mib_thread() {
        let worker = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let (compiled, seed) = collected_pipe(
                    r#"(fn []
                         (fold + 0 (pipe/collect (pipe/filter (pipe/map (pipe/from-list [0 1 2 3 4 5 6 7 8 9])
                                                                 (fn [x] (+ x 1)))
                                                       (fn [x] (< x 5005))))))"#,
                );
                let pair: Vec<PipeStage> = seed.stages().cloned().collect();
                let pipe = (0..5_000).fold(PipeVal::new(seed.head().clone()), |pipe, _| {
                    pair.iter().fold(pipe, |pipe, stage| pipe.append(stage.clone()))
                });
                assert_eq!(pipe.stage_count(), 10_000);
                assert_eq!(plan_shape(&pipe, &compiled), vec![Some(10_000)]);
                assert_eq!(
                    pipe.expanded_operators(),
                    1 + plan_shape(&pipe, &compiled).len()
                );

                let runtime = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .expect("current-thread runtime");
                FUSED_RUN_OPERATORS.with(|count| count.set(0));
                let out = runtime
                    .block_on(collect_with(
                        compiled,
                        Arc::new(pipe),
                        &PipeLimits::default(),
                        Arc::new(StreamBudgetState::new()),
                    ))
                    .expect("10,000-stage pipe collects");
                assert_eq!(FUSED_RUN_OPERATORS.with(std::cell::Cell::get), 1);
                assert_eq!(out, ints(5_000..5_005));
            })
            .expect("spawn 2 MiB thread");
        worker
            .join()
            .expect("fused run completes on a 2 MiB thread");
    }

    const STAGE_NAMES: [&str; 15] = [
        "map",
        "filter",
        "filter_map",
        "flat_map",
        "scan",
        "take",
        "drop",
        "take_while",
        "chunks",
        "enumerate",
        "chunks_timeout",
        "throttle",
        "debounce",
        "timeout",
        "delay_by",
    ];

    #[derive(Clone, Copy)]
    struct StageSpec {
        kind: usize,
        arg: i64,
    }

    impl std::fmt::Debug for StageSpec {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(STAGE_NAMES[self.kind])
        }
    }

    impl StageSpec {
        fn stage(self, func: &Func) -> PipeStage {
            let (f, n) = (func.clone(), self.arg);
            match self.kind {
                0 => PipeStage::Map(f),
                1 => PipeStage::Filter(f),
                2 => PipeStage::FilterMap(f),
                3 => PipeStage::FlatMap(f),
                4 => PipeStage::Scan {
                    init: Value::Int(n),
                    step: f,
                },
                5 => PipeStage::Take(n),
                6 => PipeStage::Drop(n),
                7 => PipeStage::TakeWhile(f),
                8 => PipeStage::Chunks(n),
                9 => PipeStage::Enumerate,
                10 => PipeStage::ChunksTimeout {
                    size: n,
                    timeout_ms: n,
                },
                11 => PipeStage::Throttle { ms: n },
                12 => PipeStage::Debounce { ms: n },
                13 => PipeStage::Timeout { ms: n },
                _ => PipeStage::DelayBy { ms: n },
            }
        }
    }

    #[derive(Debug)]
    struct SharedPrefixCase {
        from_list: bool,
        prefix: Vec<StageSpec>,
        left: Vec<StageSpec>,
        right: Vec<StageSpec>,
        right_is_left: bool,
        zip: bool,
        tail: Vec<StageSpec>,
        plan_order: Vec<usize>,
    }

    fn arb_stages(max_len: usize) -> impl proptest::strategy::Strategy<Value = Vec<StageSpec>> {
        use proptest::prelude::*;
        let kind = prop_oneof![0..3usize, 3..STAGE_NAMES.len()];
        prop::collection::vec(
            (kind, 0..4i64).prop_map(|(kind, arg)| StageSpec { kind, arg }),
            0..max_len,
        )
    }

    fn arb_shared_prefix_case() -> impl proptest::strategy::Strategy<Value = SharedPrefixCase> {
        use proptest::prelude::*;
        (
            any::<bool>(),
            arb_stages(64),
            arb_stages(32),
            arb_stages(32),
            any::<bool>(),
            any::<bool>(),
            arb_stages(16),
            Just(vec![0usize, 1, 2]).prop_shuffle(),
        )
            .prop_map(
                |(from_list, prefix, left, right, right_is_left, zip, tail, plan_order)| {
                    SharedPrefixCase {
                        from_list,
                        prefix,
                        left,
                        right,
                        right_is_left,
                        zip,
                        tail,
                        plan_order,
                    }
                },
            )
    }

    fn extended(pipe: &PipeVal, specs: &[StageSpec], func: &Func) -> PipeVal {
        specs
            .iter()
            .fold(pipe.clone(), |pipe, spec| pipe.append(spec.stage(func)))
    }

    #[derive(Debug, PartialEq)]
    enum GroupedOp {
        Fused(Vec<&'static str>),
        Single(*const PipeStage),
    }

    fn spec_fused_name(stage: &PipeStage) -> Option<&'static str> {
        match stage {
            PipeStage::Map(_) => Some("map"),
            PipeStage::Filter(_) => Some("filter"),
            PipeStage::FilterMap(_) => Some("filter_map"),
            PipeStage::FlatMap(_)
            | PipeStage::Scan { .. }
            | PipeStage::Take(_)
            | PipeStage::Drop(_)
            | PipeStage::TakeWhile(_)
            | PipeStage::Chunks(_)
            | PipeStage::Enumerate
            | PipeStage::ChunksTimeout { .. }
            | PipeStage::Throttle { .. }
            | PipeStage::Debounce { .. }
            | PipeStage::Timeout { .. }
            | PipeStage::DelayBy { .. } => None,
        }
    }

    fn spec_grouping(pipe: &PipeVal) -> Vec<GroupedOp> {
        let mut ops = Vec::new();
        for stage in pipe.stages() {
            match (spec_fused_name(stage), ops.last_mut()) {
                (Some(name), Some(GroupedOp::Fused(names))) => names.push(name),
                (Some(name), _) => ops.push(GroupedOp::Fused(vec![name])),
                (None, _) => ops.push(GroupedOp::Single(stage)),
            }
        }
        ops
    }

    fn bridge_grouping(plan: &[LoweredOp<'_>]) -> Vec<GroupedOp> {
        plan.iter()
            .map(|op| match op {
                LoweredOp::Fused(run) => GroupedOp::Fused(
                    run.segments()
                        .iter()
                        .flat_map(|segment| segment.steps())
                        .map(|step| match step {
                            FusedStep::Map(_) => "map",
                            FusedStep::Filter(_) => "filter",
                            FusedStep::FilterMap(_) => "filter_map",
                        })
                        .collect(),
                ),
                LoweredOp::Single(stage) => GroupedOp::Single(*stage),
            })
            .collect()
    }

    fn lowered_inputs(head: &PipeHead) -> Vec<&Arc<PipeVal>> {
        match head {
            PipeHead::Merge(pipes) => pipes.iter().collect(),
            PipeHead::Zip(a, b) => vec![a, b],
            _ => Vec::new(),
        }
    }

    fn bridge_operators<'a>(
        plans: &mut PrefixPlans<'a>,
        pipe: &'a PipeVal,
        compiled: &CompiledFn,
    ) -> usize {
        let input_operators: usize = lowered_inputs(pipe.head())
            .into_iter()
            .map(|input| bridge_operators(plans, input, compiled))
            .sum();
        1 + input_operators + plans.plan(pipe, compiled).len()
    }

    fn check_shared_prefix_case(
        case: &SharedPrefixCase,
        func: &Func,
        compiled: &CompiledFn,
    ) -> Result<(), proptest::test_runner::TestCaseError> {
        use proptest::prop_assert_eq;
        let head = if case.from_list {
            PipeHead::FromList(klisp::ListVal::new(vec![Value::Int(1)]))
        } else {
            PipeHead::Once(Value::Int(1))
        };
        let prefix = extended(&PipeVal::new(head), &case.prefix, func);
        let left = Arc::new(extended(&prefix, &case.left, func));
        let right = if case.right_is_left {
            Arc::clone(&left)
        } else {
            Arc::new(extended(&prefix, &case.right, func))
        };
        let combinator = if case.zip {
            PipeHead::Zip(Arc::clone(&left), Arc::clone(&right))
        } else {
            PipeHead::Merge(vec![Arc::clone(&left), Arc::clone(&right)])
        };
        let combined = extended(&PipeVal::new(combinator), &case.tail, func);
        let linear: [&PipeVal; 3] = [&prefix, &left, &right];
        let mut plans = PrefixPlans::default();
        for &index in &case.plan_order {
            let pipe = linear[index];
            let plan = plans.plan(pipe, compiled);
            prop_assert_eq!(pipe.expanded_operators(), 1 + plan.len());
            prop_assert_eq!(bridge_grouping(&plan), spec_grouping(pipe));
        }
        prop_assert_eq!(
            bridge_grouping(&plans.plan(&combined, compiled)),
            spec_grouping(&combined)
        );
        prop_assert_eq!(
            combined.expanded_operators(),
            bridge_operators(&mut plans, &combined, compiled)
        );
        Ok(())
    }

    #[test]
    fn expanded_operators_counts_the_operators_the_bridge_plans_for_any_stage_chain() {
        use proptest::test_runner::{Config, TestRunner};
        let (compiled, sample) = collected_pipe(
            r#"(fn []
                 (fold + 0 (pipe/collect (pipe/map (pipe/once 1) (fn [x] x)))))"#,
        );
        let Some(PipeStage::Map(func)) = sample.stages().next() else {
            panic!("expected a map stage");
        };
        let mut runner = TestRunner::new(Config {
            cases: 256,
            failure_persistence: None,
            ..Config::default()
        });
        if let Err(failure) = runner.run(&arb_shared_prefix_case(), |case| {
            check_shared_prefix_case(&case, func, &compiled)
        }) {
            panic!("{failure}");
        }
    }

    fn dummy_compiled_fn() -> Arc<CompiledFn> {
        let (compiled, _) = collected_pipe("(fn [] (fold + 0 (pipe/collect (pipe/once 0))))");
        compiled
    }

    #[test]
    fn given_1000_deep_merge_pipe_when_lowered_and_collected_on_256k_stack_then_it_completes_without_overflow()
     {
        let compiled = dummy_compiled_fn();
        std::thread::Builder::new()
            .name("lower-deep-merge".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut pipe = PipeVal::new(PipeHead::Once(Value::Int(0)));
                for i in 1..=1000 {
                    let leaf = Arc::new(PipeVal::new(PipeHead::Once(Value::Int(i))));
                    pipe = PipeVal::new(PipeHead::Merge(vec![Arc::new(pipe), leaf]));
                }
                let lowered = compile_pipe(
                    compiled,
                    &pipe,
                    Arc::new(PipeRegistry::new()),
                    &PipeLimits::default(),
                )
                .expect("lower deep merge");
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("runtime");
                let items = rt.block_on(lowered.collect()).expect("collect deep merge");
                assert_eq!(items.len(), 1001);
            })
            .expect("spawn 256 KiB thread")
            .join()
            .expect("thread completed without panic");
    }

    #[test]
    fn given_1000_deep_zip_pipe_when_lowered_and_collected_on_256k_stack_then_it_completes_without_overflow()
     {
        let (compiled, sample) =
            collected_pipe("(fn [] (fold + 0 (pipe/collect (pipe/map (pipe/once 1) (fn [x] 0)))))");
        let Some(PipeStage::Map(project)) = sample.stages().next().cloned() else {
            panic!("expected map stage");
        };
        std::thread::Builder::new()
            .name("lower-deep-zip".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut pipe = PipeVal::new(PipeHead::Once(Value::Int(0)));
                for i in 1..=1000 {
                    let leaf = Arc::new(PipeVal::new(PipeHead::Once(Value::Int(i))));
                    let zipped = PipeVal::new(PipeHead::Zip(Arc::new(pipe), leaf));
                    pipe = zipped.append(PipeStage::Map(project.clone()));
                }
                let lowered = compile_pipe(
                    compiled,
                    &pipe,
                    Arc::new(PipeRegistry::new()),
                    &PipeLimits::default(),
                )
                .expect("lower deep zip");
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("runtime");
                let items = rt.block_on(lowered.collect()).expect("collect deep zip");
                assert_eq!(items, vec![Value::Int(0)]);
            })
            .expect("spawn 256 KiB thread")
            .join()
            .expect("thread completed without panic");
    }

    #[tokio::test]
    async fn given_an_outer_eval_map_running_a_nested_pipe_terminal_when_dropped_mid_await_then_the_nested_task_is_aborted()
     {
        struct SignalOnDrop(Option<tokio::sync::oneshot::Sender<()>>);
        impl Drop for SignalOnDrop {
            fn drop(&mut self) {
                if let Some(tx) = self.0.take() {
                    let _ = tx.send(());
                }
            }
        }

        let dialect = Dialect::new().command(CommandSig::new(
            "wait_forever",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ));
        let f = declare_with(
            &dialect,
            "nested_wait",
            r#"(fn []
                 (fold + 0 (pipe/collect
                   (pipe/map (pipe/once 1)
                     (fn [x]
                       (fold + 0 (pipe/collect
                         (pipe/map (pipe/once x)
                           (fn [y] (wait_forever y))))))))))"#,
        )
        .expect("valid nested_wait");

        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        let started_slot = Arc::new(std::sync::Mutex::new(Some(started_tx)));
        let dropped_slot = Arc::new(std::sync::Mutex::new(Some(dropped_tx)));
        let registry = Arc::new(PipeRegistry::new().with_command("wait_forever", move |_| {
            let started_slot = Arc::clone(&started_slot);
            let dropped_slot = Arc::clone(&dropped_slot);
            async move {
                let _guard = SignalOnDrop(dropped_slot.lock().unwrap().take());
                if let Some(tx) = started_slot.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                std::future::pending::<Result<Value, String>>().await
            }
        }));

        let mut journal = Journal::new();
        let chain_limits = ChainLimits::unbounded(DEFAULT_FUEL);
        let pipe_limits = PipeLimits::default();
        let mut outer = Box::pin(drive_fn(
            Arc::new(f),
            &[],
            &mut journal,
            registry,
            &chain_limits,
            &pipe_limits,
        ));

        tokio::select! {
            _ = &mut outer => panic!("outer future should stay pending"),
            res = started_rx => res.expect("nested command started"),
        }
        drop(outer);

        tokio::time::timeout(Duration::from_millis(200), dropped_rx)
            .await
            .expect("dropping outer future must abort the spawned nested terminal")
            .expect("drop guard fired");
    }

    #[tokio::test]
    async fn given_stricter_pipe_limits_max_pipe_operators_when_lowering_then_pipe_past_cap_is_refused()
     {
        let compiled = Arc::new(declare("noop", "(fn [^int x] x)").expect("declares"));
        let registry = Arc::new(PipeRegistry::new());
        let pipe4 = (0..3).fold(PipeVal::new(PipeHead::Once(Value::Int(7))), |p, _| {
            p.append(PipeStage::Take(1))
        });
        let pipe5 = pipe4.append(PipeStage::Take(1));
        assert_eq!(pipe4.expanded_operators(), 4);
        assert_eq!(pipe5.expanded_operators(), 5);

        let limits = PipeLimits::default().with_max_pipe_operators(4);
        let ok = compile_pipe(
            Arc::clone(&compiled),
            &pipe4,
            Arc::clone(&registry),
            &limits,
        )
        .expect("4 operators allowed")
        .collect()
        .await
        .expect("collects");
        assert_eq!(ok, vec![Value::Int(7)]);

        let err = compile_pipe(
            Arc::clone(&compiled),
            &pipe5,
            Arc::clone(&registry),
            &limits,
        )
        .err()
        .expect("5 operators refused");
        assert!(
            err.to_string().contains("at most 4 operators"),
            "unexpected error: {err}"
        );

        let term_err = run_terminal(
            compiled,
            &PipeTerminal::Count(Arc::new(pipe5)),
            registry,
            &limits,
        )
        .await
        .expect_err("terminal refuses 5 operators");
        assert!(
            term_err.to_string().contains("at most 4 operators"),
            "unexpected terminal error: {term_err}"
        );
    }

    #[tokio::test]
    async fn given_looser_pipe_limits_max_pipe_operators_when_lowering_then_pipe_above_default_is_allowed()
     {
        let compiled = Arc::new(declare("noop", "(fn [^int x] x)").expect("declares"));
        let registry = Arc::new(PipeRegistry::new());
        let over_default = (0..14).fold(PipeVal::new(PipeHead::Empty), |p, _| {
            let shared = Arc::new(p);
            PipeVal::new(PipeHead::Merge(vec![Arc::clone(&shared), shared]))
        });
        assert!(over_default.expanded_operators() > DEFAULT_MAX_PIPE_OPERATORS);

        let default_err = compile_pipe(
            Arc::clone(&compiled),
            &over_default,
            Arc::clone(&registry),
            &PipeLimits::default(),
        )
        .err()
        .expect("default cap refuses");
        assert!(
            default_err
                .to_string()
                .contains(&format!("at most {DEFAULT_MAX_PIPE_OPERATORS} operators")),
            "unexpected error: {default_err}"
        );

        let looser =
            PipeLimits::default().with_max_pipe_operators(over_default.expanded_operators());
        let out = compile_pipe(compiled, &over_default, registry, &looser)
            .expect("looser cap allows")
            .collect()
            .await
            .expect("collects");
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn given_effectful_stages_when_driven_then_they_run_sequentially_and_pure_stages_still_fuse()
     {
        let dialect = Dialect::new()
            .with_standard_prelude()
            .command(CommandSig::new(
                "keep?",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Bool),
            ))
            .command(CommandSig::new(
                "scale",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ));

        let compiled = Arc::new(
            declare_with(
                &dialect,
                "effectful_pipe",
                r#"(fn []
                     (let [p (-> (pipe/from-list [1 2 3 4])
                                 (pipe/map (fn [x] (+ x 1)))
                                 (pipe/filter (fn [x] (> x 1)))
                                 (pipe/filter (fn [x] (keep? x)))
                                 (pipe/map (fn [x] (scale x))))]
                       (pipe/fold p 0 (fn [acc x] (+ acc (scale x))))))"#,
            )
            .expect("effectful_pipe declares"),
        );

        let StepResult::Pipe {
            terminal: PipeTerminal::Fold { pipe, .. },
            ..
        } = compiled
            .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
            .result
            .expect("steps to fold")
        else {
            panic!("expected Fold terminal");
        };
        assert_eq!(plan_shape(&pipe, &compiled), vec![Some(2), None, None]);

        let registry = Arc::new(
            PipeRegistry::new()
                .with_command("keep?", |args| async move {
                    let Value::Int(n) = args[0] else {
                        return Err("expected int".into());
                    };
                    Ok(Value::Bool(n % 2 == 0))
                })
                .with_command("scale", |args| async move {
                    let Value::Int(n) = args[0] else {
                        return Err("expected int".into());
                    };
                    Ok(Value::Int(n * 10))
                }),
        );

        let mut journal = Journal::new();
        let out = drive_fn(
            compiled,
            &[],
            &mut journal,
            registry,
            &ChainLimits::unbounded(DEFAULT_FUEL),
            &PipeLimits::default(),
        )
        .await
        .expect("effectful_pipe succeeds");
        assert_eq!(out, Value::Int(600));
        assert_eq!(journal.len(), 1);
    }

    #[tokio::test]
    async fn given_stage_defdata_failure_when_driven_then_journal_records_failed_value_and_recover_catches_it()
     {
        let dialect = Dialect::new();
        let module = klisp::declare_module(
            &dialect,
            "stage_fail",
            r#"
            (defdata StageErr (BadItem int))
            (def run
              (fn []
                (recover
                  (fold + 0
                    (pipe/collect
                      (pipe/map (pipe/from-list [1 2 3])
                        (fn [x]
                          (if (= x 2)
                            (fail (StageErr/BadItem x))
                            (* x 10))))))
                  (StageErr/BadItem n) (+ 100 n))))
            "#,
        )
        .expect("stage_fail module declares");
        let run = Arc::new(module.into_functions().remove("run").expect("run fn"));

        let mut journal = Journal::new();
        let registry = Arc::new(PipeRegistry::new());
        let out = drive_fn(
            Arc::clone(&run),
            &[],
            &mut journal,
            Arc::clone(&registry),
            &ChainLimits::unbounded(DEFAULT_FUEL),
            &PipeLimits::default(),
        )
        .await
        .expect("recover catches stage defdata failure");
        assert_eq!(out, Value::Int(102));
        assert_eq!(journal.len(), 1);
        assert!(journal.entries()[0].failed.is_some());

        let replayed_journal = Journal::from_text(&journal.to_text()).expect("journal round-trips");
        let replayed = run
            .step(
                &[],
                &replayed_journal,
                &ChainLimits::unbounded(DEFAULT_FUEL),
            )
            .result
            .expect("replays from journal");
        assert_eq!(replayed, StepResult::Done(Value::Int(102)));
    }

    #[tokio::test]
    async fn given_stage_defdata_failure_when_run_terminal_then_pipe_error_downcasts_to_stage_failure_error()
     {
        let dialect = Dialect::new();
        let module = klisp::declare_module(
            &dialect,
            "stage_fail_downcast",
            r#"
            (defdata StageErr (BadItem int))
            (def run
              (fn []
                (pipe/collect
                  (pipe/map (pipe/from-list [1 2 3])
                    (fn [x]
                      (if (= x 2)
                        (fail (StageErr/BadItem x))
                        x))))))
            "#,
        )
        .expect("stage_fail_downcast module declares");
        let run = Arc::new(module.into_functions().remove("run").expect("run fn"));

        let StepResult::Pipe { terminal, .. } = run
            .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
            .result
            .expect("steps to terminal")
        else {
            panic!("expected Pipe terminal");
        };

        let err = run_terminal(
            run,
            &terminal,
            Arc::new(PipeRegistry::new()),
            &PipeLimits::default(),
        )
        .await
        .expect_err("failing stage returns PipeError");

        let borrowed = err
            .downcast_ref::<StageFailureError>()
            .expect("PipeError carries StageFailureError");
        assert_eq!(borrowed.0.to_string(), "(StageErr/BadItem 2)");

        let StageFailureError(val) = err
            .downcast::<StageFailureError>()
            .expect("PipeError downcasts to owned StageFailureError");
        assert_eq!(val.to_string(), "(StageErr/BadItem 2)");
    }

    #[tokio::test]
    async fn given_concurrent_merge_with_nested_pipe_failures_when_driven_then_each_branch_recovers_its_own_defdata_payload()
     {
        let dialect = Dialect::new()
            .with_standard_prelude()
            .command(CommandSig::new(
                "pause",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ));
        let module = klisp::declare_module(
            &dialect,
            "merge_nested_fail",
            r#"
            (defdata BranchErr (Left int) (Right int))
            (def fail_left
              (fn [^int n]
                (let [_ (pause n)]
                  (recover
                    (pipe/count
                      (pipe/map (pipe/from-list [1])
                        (fn [_] (fail (BranchErr/Left n)))))
                    (BranchErr/Left k) (+ 1000 k)
                    (BranchErr/Right k) (+ 9000 k)))))
            (def fail_right
              (fn [^int n]
                (let [_ (pause n)]
                  (recover
                    (pipe/count
                      (pipe/map (pipe/from-list [1])
                        (fn [_] (fail (BranchErr/Right n)))))
                    (BranchErr/Left k) (+ 9000 k)
                    (BranchErr/Right k) (+ 2000 k)))))
            (def run
              (fn []
                (let [left (pipe/map (pipe/from-list [1 2 3]) fail_left)
                      right (pipe/map (pipe/from-list [4 5 6]) fail_right)]
                  (pipe/collect (pipe/merge (cons left (cons right [])))))))
            "#,
        )
        .expect("merge_nested_fail module declares");
        let run = Arc::new(module.into_functions().remove("run").expect("run fn"));

        let registry = Arc::new(
            PipeRegistry::new().with_command("pause", |args| async move {
                let Value::Int(n) = args[0] else {
                    return Err("expected int".into());
                };
                tokio::task::yield_now().await;
                Ok(Value::Int(n))
            }),
        );

        let mut journal = Journal::new();
        let out = drive_fn(
            run,
            &[],
            &mut journal,
            registry,
            &ChainLimits::unbounded(DEFAULT_FUEL),
            &PipeLimits::default(),
        )
        .await
        .expect("merged branches recover their own failures");

        let Value::List(items) = &out else {
            panic!("expected list, got {out:?}");
        };
        let mut ints: Vec<i64> = items
            .as_slice()
            .iter()
            .map(|v| match v {
                Value::Int(n) => *n,
                other => panic!("expected int, got {other:?}"),
            })
            .collect();
        ints.sort();
        assert_eq!(ints, vec![1001, 1002, 1003, 2004, 2005, 2006]);
    }

    struct TrackingBudget {
        cap: usize,
        used: AtomicUsize,
        peak: AtomicUsize,
    }

    impl TrackingBudget {
        fn new(cap: usize) -> Arc<Self> {
            Arc::new(Self {
                cap,
                used: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
            })
        }

        fn used(&self) -> usize {
            self.used.load(Ordering::Relaxed)
        }

        fn peak(&self) -> usize {
            self.peak.load(Ordering::Relaxed)
        }
    }

    impl Budget for TrackingBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            let mut cur = self.used.load(Ordering::Relaxed);
            loop {
                let next = cur.checked_add(bytes).ok_or(BudgetExceeded)?;
                if next > self.cap {
                    return Err(BudgetExceeded);
                }
                match self.used.compare_exchange_weak(
                    cur,
                    next,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        self.peak.fetch_max(next, Ordering::Relaxed);
                        return Ok(());
                    }
                    Err(actual) => cur = actual,
                }
            }
        }

        fn release(&self, bytes: usize) {
            self.used.fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    #[test]
    fn given_pipe_limits_when_with_budget_and_with_max_memory_bytes_chained_then_last_call_wins() {
        let budget = TrackingBudget::new(1024);
        let with_budget = PipeLimits::new()
            .with_max_memory_bytes(512)
            .with_budget(Arc::clone(&budget) as Arc<dyn Budget + Send + Sync>);
        assert!(with_budget.budget.is_some());
        assert_eq!(with_budget.max_memory_bytes, None);

        let with_bytes = with_budget.with_max_memory_bytes(256);
        assert!(with_bytes.budget.is_none());
        assert_eq!(with_bytes.max_memory_bytes, Some(256));
    }

    #[tokio::test]
    async fn given_vm_memory_exhaustion_when_running_terminal_then_returns_memory_exceeded_and_cancels()
     {
        let f = Arc::new(
            declare(
                "vm_oom",
                r#"(fn []
                     (let [big (fn [x]
                                 (let [s "0123456789abcdef0123456789abcdef"]
                                   (str s (str s (str s s)))))]
                       (pipe/collect (pipe/map (pipe/from-list [1 2 3]) big))))"#,
            )
            .expect("vm_oom declares"),
        );
        let StepResult::Pipe { terminal, .. } = f
            .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
            .result
            .expect("steps to terminal")
        else {
            panic!("expected Pipe terminal");
        };

        let budget = TrackingBudget::new(64);
        let limits =
            PipeLimits::new().with_budget(Arc::clone(&budget) as Arc<dyn Budget + Send + Sync>);
        let err = run_terminal(f, &terminal, Arc::new(PipeRegistry::new()), &limits)
            .await
            .expect_err("tight budget must fail");
        assert!(
            matches!(err, PipeError::MemoryExceeded),
            "expected PipeError::MemoryExceeded, got {err:?}"
        );
        assert!(limits.cancel.is_cancelled());
        assert_eq!(budget.used(), 0);
    }

    #[tokio::test]
    async fn given_shared_budget_when_chunks_and_collect_run_then_operators_and_vm_share_cap() {
        let f = Arc::new(
            declare(
                "chunks_collect_budget",
                r#"(fn []
                     (let [mk (fn [_] "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")]
                       (pipe/collect
                         (pipe/chunks
                           (pipe/map (pipe/from-list [1 2 3 4 5 6 7 8]) mk)
                           4))))"#,
            )
            .expect("chunks_collect_budget declares"),
        );
        let StepResult::Pipe { terminal, .. } = f
            .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
            .result
            .expect("steps to terminal")
        else {
            panic!("expected Pipe terminal");
        };

        let generous = TrackingBudget::new(1024 * 1024);
        let limits =
            PipeLimits::new().with_budget(Arc::clone(&generous) as Arc<dyn Budget + Send + Sync>);
        let val = run_terminal(
            Arc::clone(&f),
            &terminal,
            Arc::new(PipeRegistry::new()),
            &limits,
        )
        .await
        .expect("generous budget succeeds");
        assert!(matches!(val, Value::List(_)));
        assert!(generous.peak() > 0, "expected budget to be charged");
        assert_eq!(generous.used(), 0, "all bytes must be released");

        let tight = TrackingBudget::new(generous.peak() / 2);
        let tight_limits =
            PipeLimits::new().with_budget(Arc::clone(&tight) as Arc<dyn Budget + Send + Sync>);
        let err = run_terminal(f, &terminal, Arc::new(PipeRegistry::new()), &tight_limits)
            .await
            .expect_err("half-peak budget must fail");
        assert!(
            matches!(err, PipeError::MemoryExceeded),
            "expected PipeError::MemoryExceeded, got {err:?}"
        );
        assert_eq!(tight.used(), 0, "all bytes must be released on error");
    }

    #[tokio::test]
    async fn given_with_max_memory_bytes_when_collect_exceeds_pipe_wide_cap_then_returns_memory_exceeded()
     {
        let f = Arc::new(
            declare(
                "max_mem_pipe_wide",
                r#"(fn []
                     (let [mk (fn [_] "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")]
                       (pipe/collect
                         (pipe/map (pipe/from-list [1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16]) mk))))"#,
            )
            .expect("max_mem_pipe_wide declares"),
        );
        let StepResult::Pipe { terminal, .. } = f
            .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
            .result
            .expect("steps to terminal")
        else {
            panic!("expected Pipe terminal");
        };

        let limits = PipeLimits::new().with_max_memory_bytes(256);
        let err = run_terminal(f, &terminal, Arc::new(PipeRegistry::new()), &limits)
            .await
            .expect_err("pipe-wide cap must fail during collect");
        assert!(
            matches!(err, PipeError::MemoryExceeded),
            "expected PipeError::MemoryExceeded, got {err:?}"
        );
    }

    fn string_items_registry(count: usize, bytes_each: usize) -> Arc<PipeRegistry> {
        let payload = "a".repeat(bytes_each);
        Arc::new(
            PipeRegistry::new()
                .with_source("items", move |_| {
                    let items = vec![Value::text(&payload); count];
                    Ok(Pipe::from_iter(items))
                })
                .with_command("noop", |_| async move { Ok(Value::Int(0)) })
                .with_command("blob", move |_| async move {
                    Ok(Value::text(&"b".repeat(bytes_each)))
                }),
        )
    }

    fn step_to_terminal(name: &str, src: &str) -> (Arc<CompiledFn>, PipeTerminal) {
        let dialect = Dialect::new()
            .pipe_source(CommandSig::new(
                "items",
                vec![],
                CommandType::Scalar(BoundaryType::Text),
            ))
            .command(CommandSig::new(
                "noop",
                vec![],
                CommandType::Scalar(BoundaryType::Int),
            ))
            .command(CommandSig::new(
                "blob",
                vec![],
                CommandType::Scalar(BoundaryType::Text),
            ));
        let f = Arc::new(declare_with(&dialect, name, src).expect("test program declares"));
        let StepResult::Pipe { terminal, .. } = f
            .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
            .result
            .expect("steps to terminal")
        else {
            panic!("expected Pipe terminal");
        };
        (f, terminal)
    }

    #[tokio::test]
    async fn given_fold_pure_accumulator_when_growing_past_budget_then_returns_memory_exceeded_and_releases()
     {
        let (f, terminal) = step_to_terminal(
            "fold_pure_budget",
            r#"(fn []
                 (pipe/fold (items) [] (fn [acc x] (cons x acc))))"#,
        );
        let registry = string_items_registry(12, 64);

        let generous = TrackingBudget::new(1024 * 1024);
        let limits =
            PipeLimits::new().with_budget(Arc::clone(&generous) as Arc<dyn Budget + Send + Sync>);
        let val = run_terminal(Arc::clone(&f), &terminal, Arc::clone(&registry), &limits)
            .await
            .expect("generous budget succeeds");
        assert!(matches!(val, Value::List(_)));
        assert!(
            generous.peak() >= 12 * 64,
            "expected fold accumulator peak >= 768, got {}",
            generous.peak()
        );
        assert_eq!(
            generous.used(),
            0,
            "all bytes must be released on completion"
        );

        let tight = TrackingBudget::new(384);
        let tight_limits =
            PipeLimits::new().with_budget(Arc::clone(&tight) as Arc<dyn Budget + Send + Sync>);
        let err = run_terminal(f, &terminal, registry, &tight_limits)
            .await
            .expect_err("tight budget must fail fold");
        assert!(
            matches!(err, PipeError::MemoryExceeded),
            "expected PipeError::MemoryExceeded, got {err:?}"
        );
        assert!(tight_limits.cancel.is_cancelled());
        assert_eq!(tight.used(), 0, "all bytes must be released on error");
    }

    #[tokio::test]
    async fn given_fold_effectful_accumulator_when_growing_past_budget_then_returns_memory_exceeded_and_releases()
     {
        let (f, terminal) = step_to_terminal(
            "fold_io_budget",
            r#"(fn []
                 (pipe/fold (items) []
                   (fn [acc x] (let [_ (noop)] (cons x acc)))))"#,
        );
        let registry = string_items_registry(12, 64);

        let generous = TrackingBudget::new(1024 * 1024);
        let limits =
            PipeLimits::new().with_budget(Arc::clone(&generous) as Arc<dyn Budget + Send + Sync>);
        let val = run_terminal(Arc::clone(&f), &terminal, Arc::clone(&registry), &limits)
            .await
            .expect("generous budget succeeds");
        assert!(matches!(val, Value::List(_)));
        assert!(
            generous.peak() >= 12 * 64,
            "expected effectful fold accumulator peak >= 768, got {}",
            generous.peak()
        );
        assert_eq!(
            generous.used(),
            0,
            "all bytes must be released on completion"
        );

        let tight = TrackingBudget::new(384);
        let tight_limits =
            PipeLimits::new().with_budget(Arc::clone(&tight) as Arc<dyn Budget + Send + Sync>);
        let err = run_terminal(f, &terminal, registry, &tight_limits)
            .await
            .expect_err("tight budget must fail effectful fold");
        assert!(
            matches!(err, PipeError::MemoryExceeded),
            "expected PipeError::MemoryExceeded, got {err:?}"
        );
        assert!(tight_limits.cancel.is_cancelled());
        assert_eq!(tight.used(), 0, "all bytes must be released on error");
    }

    #[tokio::test]
    async fn given_scan_pure_and_effectful_when_growing_past_budget_or_early_take_then_enforces_cap_and_releases()
     {
        let cases = [
            (
                "scan_pure_full",
                r#"(fn []
                     (pipe/count
                       (pipe/scan (items) [] (fn [acc x] (cons x acc)))))"#,
                "scan_pure_take",
                r#"(fn []
                     (pipe/count
                       (pipe/take
                         (pipe/scan (items) [] (fn [acc x] (cons x acc)))
                         3)))"#,
            ),
            (
                "scan_io_full",
                r#"(fn []
                     (pipe/count
                       (pipe/scan (items) []
                         (fn [acc x] (let [_ (noop)] (cons x acc))))))"#,
                "scan_io_take",
                r#"(fn []
                     (pipe/count
                       (pipe/take
                         (pipe/scan (items) []
                           (fn [acc x] (let [_ (noop)] (cons x acc))))
                         3)))"#,
            ),
        ];

        let registry = string_items_registry(12, 64);

        for (full_name, full_src, take_name, take_src) in cases {
            let (f_full, term_full) = step_to_terminal(full_name, full_src);
            let generous = TrackingBudget::new(1024 * 1024);
            let limits = PipeLimits::new()
                .with_budget(Arc::clone(&generous) as Arc<dyn Budget + Send + Sync>);
            let val = run_terminal(
                Arc::clone(&f_full),
                &term_full,
                Arc::clone(&registry),
                &limits,
            )
            .await
            .expect("generous scan succeeds");
            assert_eq!(val, Value::Int(12), "{full_name}");
            assert!(
                generous.peak() >= 12 * 64,
                "{full_name}: expected peak >= 768, got {}",
                generous.peak()
            );
            assert_eq!(generous.used(), 0, "{full_name}: released on completion");

            let tight = TrackingBudget::new(384);
            let tight_limits =
                PipeLimits::new().with_budget(Arc::clone(&tight) as Arc<dyn Budget + Send + Sync>);
            let err = run_terminal(f_full, &term_full, Arc::clone(&registry), &tight_limits)
                .await
                .expect_err("tight budget must fail scan");
            assert!(
                matches!(err, PipeError::MemoryExceeded),
                "{full_name}: expected PipeError::MemoryExceeded, got {err:?}"
            );
            assert!(tight_limits.cancel.is_cancelled(), "{full_name}");
            assert_eq!(tight.used(), 0, "{full_name}: released on error");

            let (f_take, term_take) = step_to_terminal(take_name, take_src);
            let early = TrackingBudget::new(1024 * 1024);
            let early_limits =
                PipeLimits::new().with_budget(Arc::clone(&early) as Arc<dyn Budget + Send + Sync>);
            let val = run_terminal(f_take, &term_take, Arc::clone(&registry), &early_limits)
                .await
                .expect("early take scan succeeds");
            assert_eq!(val, Value::Int(3), "{take_name}");
            assert!(
                early.peak() >= 3 * 64,
                "{take_name}: expected peak >= 192, got {}",
                early.peak()
            );
            assert_eq!(early.used(), 0, "{take_name}: released on early take drop");
        }
    }

    #[tokio::test]
    async fn given_eval_io_func_sub_journal_when_entries_exceed_budget_then_returns_memory_exceeded_and_releases()
     {
        let (f, terminal) = step_to_terminal(
            "io_sub_journal_budget",
            r#"(fn []
                 (pipe/count
                   (pipe/map (pipe/from-list [1])
                     (fn [_]
                       (let [_ (blob) _ (blob) _ (blob) _ (blob)
                             _ (blob) _ (blob) _ (blob) _ (blob)]
                         1)))))"#,
        );

        let generous = TrackingBudget::new(1024 * 1024);
        let observed_during_await = Arc::new(AtomicUsize::new(0));
        let obs_clone = Arc::clone(&observed_during_await);
        let gen_clone = Arc::clone(&generous);
        let registry = Arc::new(PipeRegistry::new().with_command("blob", move |_| {
            let obs_clone = Arc::clone(&obs_clone);
            let gen_clone = Arc::clone(&gen_clone);
            async move {
                obs_clone.fetch_max(gen_clone.used(), Ordering::Relaxed);
                Ok(Value::text(&"b".repeat(128)))
            }
        }));
        let limits =
            PipeLimits::new().with_budget(Arc::clone(&generous) as Arc<dyn Budget + Send + Sync>);
        let val = run_terminal(Arc::clone(&f), &terminal, registry, &limits)
            .await
            .expect("generous budget succeeds");
        assert_eq!(val, Value::Int(1));
        assert!(
            observed_during_await.load(Ordering::Relaxed) >= 7 * 128,
            "expected live sub_journal charge >= 896 during handler await, got {}",
            observed_during_await.load(Ordering::Relaxed)
        );
        assert_eq!(
            generous.used(),
            0,
            "all bytes must be released on completion"
        );

        let tight = TrackingBudget::new(512);
        let tight_registry = string_items_registry(1, 128);
        let tight_limits =
            PipeLimits::new().with_budget(Arc::clone(&tight) as Arc<dyn Budget + Send + Sync>);
        let err = run_terminal(f, &terminal, tight_registry, &tight_limits)
            .await
            .expect_err("tight budget must fail sub_journal growth");
        assert!(
            matches!(err, PipeError::MemoryExceeded),
            "expected PipeError::MemoryExceeded, got {err:?}"
        );
        assert!(tight_limits.cancel.is_cancelled());
        assert_eq!(tight.used(), 0, "all bytes must be released on error");
    }

    #[test]
    fn given_budget_guard_when_charging_shrinking_overshooting_and_dropping_then_tracks_exact_bytes()
     {
        let budget = TrackingBudget::new(100);
        let cancel = CancelToken::new();
        {
            let mut guard =
                BudgetGuard::new(Some(Arc::clone(&budget) as Arc<dyn Budget + Send + Sync>));
            guard.charge(0, &cancel).expect("zero charge is a no-op");
            assert_eq!(budget.used(), 0);

            guard.charge(40, &cancel).expect("charge 40");
            assert_eq!(budget.used(), 40);

            guard.set_bytes(70, &cancel).expect("grow to 70");
            assert_eq!(budget.used(), 70);

            guard.set_bytes(70, &cancel).expect("same target is no-op");
            assert_eq!(budget.used(), 70);

            guard.set_bytes(25, &cancel).expect("shrink to 25");
            assert_eq!(budget.used(), 25);

            let err = guard
                .set_bytes(120, &cancel)
                .expect_err("overshoot must fail");
            assert!(matches!(err, PipeError::MemoryExceeded));
            assert!(cancel.is_cancelled());
            assert_eq!(budget.used(), 25, "prior charge remains live until drop");
        }
        assert_eq!(budget.used(), 0, "drop must release all remaining bytes");

        let mut none_guard = BudgetGuard::new(None);
        let none_cancel = CancelToken::new();
        none_guard.charge(1000, &none_cancel).expect("none charge");
        none_guard
            .set_bytes(500, &none_cancel)
            .expect("none set_bytes");
        assert!(!none_cancel.is_cancelled());
    }

    #[tokio::test]
    async fn given_eval_io_func_when_command_errors_or_future_drops_then_sub_journal_releases_bytes()
     {
        let dialect = Dialect::new().command(CommandSig::new(
            "fail_cmd",
            vec![],
            CommandType::Scalar(BoundaryType::Text),
        ));
        let f = Arc::new(
            declare_with(
                &dialect,
                "io_sub_journal_err",
                r#"(fn []
                     (pipe/count
                       (pipe/map (pipe/from-list [1])
                         (fn [_] (let [_ (fail_cmd)] 1)))))"#,
            )
            .expect("declares"),
        );
        let StepResult::Pipe { terminal, .. } = f
            .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
            .result
            .expect("steps to terminal")
        else {
            panic!("expected Pipe terminal");
        };

        let tight = TrackingBudget::new(64);
        let registry = Arc::new(
            PipeRegistry::new().with_command("fail_cmd", |_| async move { Err("e".repeat(128)) }),
        );
        let limits =
            PipeLimits::new().with_budget(Arc::clone(&tight) as Arc<dyn Budget + Send + Sync>);
        let err = run_terminal(f, &terminal, registry, &limits)
            .await
            .expect_err("oversized error string in sub_journal must fail");
        assert!(
            matches!(err, PipeError::MemoryExceeded),
            "expected PipeError::MemoryExceeded, got {err:?}"
        );
        assert!(limits.cancel.is_cancelled());
        assert_eq!(tight.used(), 0, "all bytes must be released on error");
    }
}

#[cfg(test)]
mod shared_budget {
    use super::*;
    use klisp::{
        BoundaryType, CommandSig, CommandType, Dialect, Journal, Value, declare, declare_with,
    };
    use std::sync::atomic::AtomicBool;

    struct TrackingBudget {
        cap: usize,
        used: AtomicUsize,
        peak: AtomicUsize,
        charges: AtomicUsize,
    }

    impl TrackingBudget {
        fn new(cap: usize) -> Arc<Self> {
            Arc::new(Self {
                cap,
                used: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                charges: AtomicUsize::new(0),
            })
        }

        fn used(&self) -> usize {
            self.used.load(Ordering::SeqCst)
        }

        fn peak(&self) -> usize {
            self.peak.load(Ordering::SeqCst)
        }

        fn charges(&self) -> usize {
            self.charges.load(Ordering::SeqCst)
        }
    }

    impl Budget for TrackingBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            self.charges.fetch_add(1, Ordering::SeqCst);
            let mut cur = self.used.load(Ordering::SeqCst);
            loop {
                let next = cur.checked_add(bytes).ok_or(BudgetExceeded)?;
                if next > self.cap {
                    return Err(BudgetExceeded);
                }
                match self
                    .used
                    .compare_exchange_weak(cur, next, Ordering::SeqCst, Ordering::SeqCst)
                {
                    Ok(_) => {
                        self.peak.fetch_max(next, Ordering::SeqCst);
                        return Ok(());
                    }
                    Err(actual) => cur = actual,
                }
            }
        }

        fn release(&self, bytes: usize) {
            self.used.fetch_sub(bytes, Ordering::SeqCst);
        }
    }

    struct SingleItemPull {
        items: std::collections::VecDeque<Value>,
    }

    impl PullOperator<Value> for SingleItemPull {
        fn next_chunk(&mut self) -> ChunkFut<'_, Value> {
            Box::pin(async move {
                tokio::task::yield_now().await;
                Ok(self.items.pop_front().map(|v| vec![v]))
            })
        }
    }

    fn test_dialect() -> Dialect {
        Dialect::new()
            .pipe_source(CommandSig::new(
                "items",
                vec![],
                CommandType::Scalar(BoundaryType::Text),
            ))
            .pipe_source(CommandSig::new(
                "slow_items",
                vec![],
                CommandType::Scalar(BoundaryType::Text),
            ))
            .command(CommandSig::new(
                "noop",
                vec![],
                CommandType::Scalar(BoundaryType::Int),
            ))
            .command(CommandSig::new(
                "blob",
                vec![],
                CommandType::Scalar(BoundaryType::Text),
            ))
            .command(CommandSig::new(
                "hang",
                vec![],
                CommandType::Scalar(BoundaryType::Text),
            ))
    }

    fn step_to_terminal(name: &str, src: &str) -> (Arc<CompiledFn>, PipeTerminal) {
        let f = Arc::new(declare_with(&test_dialect(), name, src).expect("test program declares"));
        let StepResult::Pipe { terminal, .. } = f
            .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
            .result
            .expect("steps to terminal")
        else {
            panic!("expected Pipe terminal");
        };
        (f, terminal)
    }

    fn items_registry(count: usize, bytes_each: usize) -> Arc<PipeRegistry> {
        let payload = "x".repeat(bytes_each);
        let slow_payload = "y".repeat(bytes_each);
        Arc::new(
            PipeRegistry::new()
                .with_source("items", move |_| {
                    Ok(Pipe::from_iter(vec![Value::text(&payload); count]))
                })
                .with_source("slow_items", move |_| {
                    let items =
                        std::collections::VecDeque::from(vec![Value::text(&slow_payload); count]);
                    Ok(Pipe::from_pull(move || {
                        Box::new(SingleItemPull {
                            items: items.clone(),
                        })
                    }))
                })
                .with_command("noop", |_| async move { Ok(Value::Int(0)) })
                .with_command("blob", move |_| async move {
                    Ok(Value::text(&"b".repeat(bytes_each)))
                }),
        )
    }

    fn limits_with(budget: &Arc<TrackingBudget>) -> PipeLimits {
        PipeLimits::new().with_budget(Arc::clone(budget) as Arc<dyn Budget + Send + Sync>)
    }

    #[test]
    fn budget_guard_overflow_preserves_charge_release_symmetry() {
        let budget = TrackingBudget::new(usize::MAX);
        let cancel = CancelToken::new();
        {
            let mut guard =
                BudgetGuard::new(Some(Arc::clone(&budget) as Arc<dyn Budget + Send + Sync>));
            guard.charge(64, &cancel).expect("initial charge succeeds");
            let charges_before = budget.charges();
            assert_eq!(budget.used(), 64);

            let err = guard
                .charge(usize::MAX, &cancel)
                .expect_err("overflowing charge must fail before touching host budget");
            assert!(matches!(err, PipeError::MemoryExceeded));
            assert!(cancel.is_cancelled());
            assert_eq!(
                budget.charges(),
                charges_before,
                "host budget must not be charged on overflow"
            );
            assert_eq!(budget.used(), 64);
        }
        assert_eq!(budget.used(), 0, "drop must release prior 64 bytes");
    }

    #[tokio::test]
    async fn vm_per_element_allocations_enforce_shared_budget_and_release() {
        let f = Arc::new(
            declare(
                "vm_per_elem",
                r#"(fn []
                     (let [mk (fn [_]
                                (let [s "0123456789abcdef0123456789abcdef"]
                                  (str s (str s (str s (str s s))))))]
                       (pipe/count (pipe/map (pipe/from-list [1 2 3 4]) mk))))"#,
            )
            .expect("declares"),
        );
        let StepResult::Pipe { terminal, .. } = f
            .step(&[], &Journal::new(), &ChainLimits::unbounded(DEFAULT_FUEL))
            .result
            .expect("steps to terminal")
        else {
            panic!("expected Pipe terminal");
        };

        let generous = TrackingBudget::new(1024 * 1024);
        let val = run_terminal(
            Arc::clone(&f),
            &terminal,
            Arc::new(PipeRegistry::new()),
            &limits_with(&generous),
        )
        .await
        .expect("generous budget succeeds");
        assert_eq!(val, Value::Int(4));
        assert!(generous.peak() > 0, "VM allocation must charge budget");
        assert_eq!(generous.used(), 0, "all bytes released on completion");

        let tight = TrackingBudget::new(64);
        let tight_limits = limits_with(&tight);
        let err = run_terminal(f, &terminal, Arc::new(PipeRegistry::new()), &tight_limits)
            .await
            .expect_err("tight budget must fail VM allocation");
        assert!(matches!(err, PipeError::MemoryExceeded));
        assert!(tight_limits.cancel.is_cancelled());
        assert_eq!(tight.used(), 0, "all bytes released on error");
    }

    #[tokio::test]
    async fn chunks_operator_enforces_shared_budget_and_releases() {
        let (f, terminal) = step_to_terminal(
            "chunks_budget",
            r#"(fn [] (pipe/count (pipe/chunks (items) 8)))"#,
        );
        let registry = items_registry(16, 128);

        let generous = TrackingBudget::new(1024 * 1024);
        let val = run_terminal(
            Arc::clone(&f),
            &terminal,
            Arc::clone(&registry),
            &limits_with(&generous),
        )
        .await
        .expect("generous chunks succeeds");
        assert_eq!(val, Value::Int(2));
        assert!(
            generous.peak() >= 8 * 128,
            "chunks must charge buffered items, got peak {}",
            generous.peak()
        );
        assert_eq!(generous.used(), 0);

        let tight = TrackingBudget::new(4 * 128);
        let err = run_terminal(f, &terminal, registry, &limits_with(&tight))
            .await
            .expect_err("tight budget must fail chunks");
        assert!(matches!(err, PipeError::MemoryExceeded));
        assert_eq!(tight.used(), 0);
    }

    #[tokio::test]
    async fn chunks_timeout_operator_enforces_shared_budget_and_releases() {
        let (f, terminal) = step_to_terminal(
            "chunks_timeout_budget",
            r#"(fn [] (pipe/count (pipe/chunks-timeout (items) 8 5000)))"#,
        );
        let registry = items_registry(16, 128);

        let generous = TrackingBudget::new(1024 * 1024);
        let val = run_terminal(
            Arc::clone(&f),
            &terminal,
            Arc::clone(&registry),
            &limits_with(&generous),
        )
        .await
        .expect("generous chunks_timeout succeeds");
        assert_eq!(val, Value::Int(2));
        assert!(
            generous.peak() >= 8 * 128,
            "chunks_timeout must charge buffered items, got peak {}",
            generous.peak()
        );
        assert_eq!(generous.used(), 0);

        let tight = TrackingBudget::new(4 * 128);
        let err = run_terminal(f, &terminal, registry, &limits_with(&tight))
            .await
            .expect_err("tight budget must fail chunks_timeout");
        assert!(matches!(err, PipeError::MemoryExceeded));
        assert_eq!(tight.used(), 0);
    }

    #[tokio::test]
    async fn zip_operator_enforces_shared_budget_and_releases() {
        let (f, terminal) = step_to_terminal(
            "zip_budget",
            r#"(fn [] (pipe/count (pipe/zip (items) (slow_items))))"#,
        );
        let registry = items_registry(16, 128);

        let generous = TrackingBudget::new(1024 * 1024);
        let val = run_terminal(
            Arc::clone(&f),
            &terminal,
            Arc::clone(&registry),
            &limits_with(&generous),
        )
        .await
        .expect("generous zip succeeds");
        assert_eq!(val, Value::Int(16));
        assert!(
            generous.peak() >= 8 * 128,
            "zip must charge buffered unmatched items, got peak {}",
            generous.peak()
        );
        assert_eq!(generous.used(), 0);

        let tight = TrackingBudget::new(generous.peak() / 2);
        let err = run_terminal(f, &terminal, registry, &limits_with(&tight))
            .await
            .expect_err("tight budget must fail zip");
        assert!(matches!(err, PipeError::MemoryExceeded));
        assert_eq!(tight.used(), 0);
    }

    #[tokio::test]
    async fn flat_map_operator_enforces_shared_budget_and_releases() {
        let (f, terminal) = step_to_terminal(
            "flat_map_budget",
            r#"(fn []
                 (pipe/count
                   (pipe/flat-map (items)
                     (fn [x]
                       (pipe/chunks
                         (pipe/from-list (cons x (cons x (cons x (cons x (cons x (cons x [])))))))
                         6)))))"#,
        );
        let registry = items_registry(4, 128);

        let generous = TrackingBudget::new(1024 * 1024);
        let val = run_terminal(
            Arc::clone(&f),
            &terminal,
            Arc::clone(&registry),
            &limits_with(&generous),
        )
        .await
        .expect("generous flat_map succeeds");
        assert_eq!(val, Value::Int(4));
        assert!(
            generous.peak() >= 6 * 128,
            "flat_map inner pipe must charge shared budget, got peak {}",
            generous.peak()
        );
        assert_eq!(generous.used(), 0);

        let tight = TrackingBudget::new(3 * 128);
        let err = run_terminal(f, &terminal, registry, &limits_with(&tight))
            .await
            .expect_err("tight budget must fail flat_map");
        assert!(matches!(err, PipeError::MemoryExceeded));
        assert_eq!(tight.used(), 0);
    }

    #[tokio::test]
    async fn merge_operator_enforces_shared_budget_and_releases() {
        let (f, terminal) = step_to_terminal(
            "merge_budget",
            r#"(fn []
                 (pipe/count
                   (pipe/merge
                     (cons (items) (cons (items) (cons (items) (cons (items) [])))))))"#,
        );
        let registry = items_registry(16, 128);

        let generous = TrackingBudget::new(1024 * 1024);
        let val = run_terminal(
            Arc::clone(&f),
            &terminal,
            Arc::clone(&registry),
            &limits_with(&generous),
        )
        .await
        .expect("generous merge succeeds");
        assert_eq!(val, Value::Int(64));
        assert!(
            generous.peak() > 0,
            "merge must charge buffered chunks, got peak {}",
            generous.peak()
        );
        assert_eq!(generous.used(), 0);

        let tight = TrackingBudget::new(generous.peak() / 2);
        let err = run_terminal(f, &terminal, registry, &limits_with(&tight))
            .await
            .expect_err("tight budget must fail merge");
        assert!(matches!(err, PipeError::MemoryExceeded));
        assert_eq!(tight.used(), 0);
    }

    #[tokio::test]
    async fn collect_terminal_enforces_shared_budget_and_releases() {
        let (f, terminal) = step_to_terminal("collect_budget", r#"(fn [] (pipe/collect (items)))"#);
        let registry = items_registry(16, 128);

        let generous = TrackingBudget::new(1024 * 1024);
        let val = run_terminal(
            Arc::clone(&f),
            &terminal,
            Arc::clone(&registry),
            &limits_with(&generous),
        )
        .await
        .expect("generous collect succeeds");
        assert!(matches!(val, Value::List(_)));
        assert!(
            generous.peak() >= 16 * 128,
            "collect must charge collected items, got peak {}",
            generous.peak()
        );
        assert_eq!(generous.used(), 0);

        let tight = TrackingBudget::new(8 * 128);
        let err = run_terminal(f, &terminal, registry, &limits_with(&tight))
            .await
            .expect_err("tight budget must fail collect");
        assert!(matches!(err, PipeError::MemoryExceeded));
        assert_eq!(tight.used(), 0);
    }

    #[tokio::test]
    async fn fold_and_scan_enforce_shared_budget_and_release() {
        let cases = [
            (
                "fold_pure",
                r#"(fn [] (pipe/fold (items) [] (fn [acc x] (cons x acc))))"#,
            ),
            (
                "fold_io",
                r#"(fn [] (pipe/fold (items) [] (fn [acc x] (let [_ (noop)] (cons x acc)))))"#,
            ),
            (
                "scan_pure",
                r#"(fn [] (pipe/count (pipe/scan (items) [] (fn [acc x] (cons x acc)))))"#,
            ),
            (
                "scan_io",
                r#"(fn [] (pipe/count (pipe/scan (items) [] (fn [acc x] (let [_ (noop)] (cons x acc))))))"#,
            ),
        ];
        let registry = items_registry(10, 64);

        for (name, src) in cases {
            let (f, terminal) = step_to_terminal(name, src);
            let generous = TrackingBudget::new(1024 * 1024);
            run_terminal(
                Arc::clone(&f),
                &terminal,
                Arc::clone(&registry),
                &limits_with(&generous),
            )
            .await
            .unwrap_or_else(|e| panic!("{name}: generous budget failed: {e}"));
            assert!(
                generous.peak() >= 10 * 64,
                "{name}: expected peak >= 640, got {}",
                generous.peak()
            );
            assert_eq!(generous.used(), 0, "{name}: released on completion");

            let tight = TrackingBudget::new(320);
            let tight_limits = limits_with(&tight);
            let err = run_terminal(f, &terminal, Arc::clone(&registry), &tight_limits)
                .await
                .unwrap_err();
            assert!(
                matches!(err, PipeError::MemoryExceeded),
                "{name}: expected MemoryExceeded, got {err:?}"
            );
            assert!(tight_limits.cancel.is_cancelled(), "{name}");
            assert_eq!(tight.used(), 0, "{name}: released on error");
        }
    }

    #[tokio::test]
    async fn eval_io_func_sub_journal_releases_on_completion_error_cancel_and_mid_await_drop() {
        let (f, terminal) = step_to_terminal(
            "io_sub_journal_lifecycle",
            r#"(fn []
                 (pipe/count
                   (pipe/map (pipe/from-list [1])
                     (fn [_]
                       (let [_ (blob) _ (blob) _ (blob) _ (hang)]
                         1)))))"#,
        );

        let complete_budget = TrackingBudget::new(1024 * 1024);
        let complete_registry = Arc::new(
            PipeRegistry::new()
                .with_command("blob", |_| async move { Ok(Value::text(&"b".repeat(128))) })
                .with_command("hang", |_| async move { Ok(Value::text("ok")) }),
        );
        let val = run_terminal(
            Arc::clone(&f),
            &terminal,
            complete_registry,
            &limits_with(&complete_budget),
        )
        .await
        .expect("generous budget completes normally");
        assert_eq!(val, Value::Int(1));
        assert!(
            complete_budget.peak() >= 3 * 128,
            "expected peak >= 384 during sub_journal completion, got {}",
            complete_budget.peak()
        );
        assert_eq!(
            complete_budget.used(),
            0,
            "normal completion must release all sub_journal bytes"
        );

        let drop_budget = TrackingBudget::new(1024 * 1024);
        let entered_hang = Arc::new(tokio::sync::Notify::new());
        let entered_clone = Arc::clone(&entered_hang);
        let drop_registry = Arc::new(
            PipeRegistry::new()
                .with_command("blob", |_| async move { Ok(Value::text(&"b".repeat(128))) })
                .with_command("hang", move |_| {
                    let entered = Arc::clone(&entered_clone);
                    async move {
                        entered.notify_one();
                        std::future::pending::<Result<Value, String>>().await
                    }
                }),
        );
        {
            let limits = limits_with(&drop_budget);
            let fut = run_terminal(Arc::clone(&f), &terminal, drop_registry, &limits);
            tokio::pin!(fut);
            tokio::select! {
                _ = &mut fut => panic!("hang command should not complete"),
                _ = entered_hang.notified() => {
                    assert!(
                        drop_budget.used() >= 3 * 128,
                        "expected >= 384 live sub_journal bytes while awaiting, got {}",
                        drop_budget.used()
                    );
                }
            }
        }
        assert_eq!(
            drop_budget.used(),
            0,
            "dropping eval_io_func future mid-await must release all sub_journal bytes"
        );

        let cancel_budget = TrackingBudget::new(1024 * 1024);
        let cancel_token = CancelToken::new();
        let cancel_trigger = cancel_token.clone();
        let cancel_registry = Arc::new(
            PipeRegistry::new()
                .with_command("blob", |_| async move { Ok(Value::text(&"b".repeat(128))) })
                .with_command("hang", move |_| {
                    let token = cancel_trigger.clone();
                    async move {
                        token.cancel();
                        Ok(Value::text("cancelled"))
                    }
                }),
        );
        let cancel_limits = limits_with(&cancel_budget).with_cancel(cancel_token);
        let err = run_terminal(Arc::clone(&f), &terminal, cancel_registry, &cancel_limits)
            .await
            .expect_err("cancelled stream must fail");
        assert!(!matches!(err, PipeError::MemoryExceeded));
        assert_eq!(
            cancel_budget.used(),
            0,
            "external cancellation must release all sub_journal bytes"
        );

        let tight_budget = TrackingBudget::new(256);
        let tight_registry = Arc::new(
            PipeRegistry::new()
                .with_command("blob", |_| async move { Ok(Value::text(&"b".repeat(128))) })
                .with_command("hang", |_| async move { Ok(Value::text("ok")) }),
        );
        let tight_limits = limits_with(&tight_budget);
        let err = run_terminal(f, &terminal, tight_registry, &tight_limits)
            .await
            .expect_err("tight budget must fail sub_journal growth");
        assert!(matches!(err, PipeError::MemoryExceeded));
        assert!(tight_limits.cancel.is_cancelled());
        assert_eq!(tight_budget.used(), 0);
    }

    #[tokio::test]
    async fn early_take_drop_and_stage_failure_release_all_bytes() {
        let (f_take, term_take) = step_to_terminal(
            "early_take_chunks_scan",
            r#"(fn []
                 (pipe/count
                   (pipe/take
                     (pipe/chunks
                       (pipe/scan (items) [] (fn [acc x] (cons x acc)))
                       2)
                     2)))"#,
        );
        let registry = items_registry(16, 128);
        let budget = TrackingBudget::new(1024 * 1024);
        let val = run_terminal(
            f_take,
            &term_take,
            Arc::clone(&registry),
            &limits_with(&budget),
        )
        .await
        .expect("early take succeeds");
        assert_eq!(val, Value::Int(2));
        assert!(budget.peak() > 0);
        assert_eq!(budget.used(), 0, "early take drop must release all bytes");

        let (f_fail, term_fail) = step_to_terminal(
            "stage_fail_fold",
            r#"(fn []
                 (pipe/fold (pipe/enumerate (items)) []
                   (fn [acc pair]
                     (let [(tuple idx x) pair]
                       (if (> idx 3)
                         (fail "boom")
                         (cons x acc))))))"#,
        );
        let fail_budget = TrackingBudget::new(1024 * 1024);
        let err = run_terminal_checked(f_fail, &term_fail, registry, &limits_with(&fail_budget))
            .await
            .expect_err("stage failure must propagate");
        assert!(matches!(err, TerminalError::Failed(Value::Text(_))));
        assert!(fail_budget.peak() > 0);
        assert_eq!(
            fail_budget.used(),
            0,
            "stage failure must release all accumulator bytes"
        );
    }

    fn arrive_once(gate: &tokio::sync::watch::Sender<usize>, arrived: &AtomicBool) {
        if !arrived.swap(true, Ordering::SeqCst) {
            gate.send_modify(|n| *n += 1);
        }
    }

    fn gated_items_registry(
        gate: tokio::sync::watch::Sender<usize>,
        arrived: Arc<AtomicBool>,
        parties: usize,
    ) -> Arc<PipeRegistry> {
        let calls = Arc::new(AtomicUsize::new(0));
        Arc::new(
            PipeRegistry::new()
                .with_source("items", move |_| {
                    Ok(Pipe::from_iter(vec![Value::text(&"z".repeat(128)); 8]))
                })
                .with_command("noop", move |_| {
                    let call = calls.fetch_add(1, Ordering::SeqCst);
                    let gate = gate.clone();
                    let arrived = Arc::clone(&arrived);
                    async move {
                        if call == 1 {
                            arrive_once(&gate, &arrived);
                            let mut rx = gate.subscribe();
                            let _ = rx.wait_for(|n| *n >= parties).await.map(|_| ());
                        }
                        Ok(Value::Int(0))
                    }
                }),
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_pipes_sharing_atomic_budget_never_exceed_cap_and_return_to_zero() {
        const PIPES: usize = 8;
        let (f, terminal) = step_to_terminal(
            "concurrent_pipe",
            r#"(fn []
                 (pipe/fold (items) []
                   (fn [acc x] (let [_ (noop)] (cons x acc)))))"#,
        );
        let registry = items_registry(8, 128);

        let probe = TrackingBudget::new(1024 * 1024);
        run_terminal(
            Arc::clone(&f),
            &terminal,
            Arc::clone(&registry),
            &limits_with(&probe),
        )
        .await
        .expect("probe succeeds");
        let single_peak = probe.peak();
        assert!(single_peak >= 8 * 128);
        assert_eq!(probe.used(), 0);

        let generous_cap = single_peak * 16;
        let shared = TrackingBudget::new(generous_cap);
        let barrier = Arc::new(tokio::sync::Barrier::new(PIPES));
        let mut join_set = tokio::task::JoinSet::new();
        for _ in 0..PIPES {
            let f = Arc::clone(&f);
            let terminal = terminal.clone();
            let registry = Arc::clone(&registry);
            let shared = Arc::clone(&shared);
            let barrier = Arc::clone(&barrier);
            join_set.spawn(async move {
                barrier.wait().await;
                run_terminal(f, &terminal, registry, &limits_with(&shared)).await
            });
        }
        while let Some(res) = join_set.join_next().await {
            res.expect("task did not panic")
                .expect("generous concurrent pipe succeeds");
        }
        assert!(shared.peak() > 0);
        assert!(shared.peak() <= generous_cap);
        assert_eq!(shared.used(), 0);

        let tight_cap = single_peak.saturating_add(128);
        let contended = TrackingBudget::new(tight_cap);
        let (gate, _) = tokio::sync::watch::channel(0usize);
        let mut join_set = tokio::task::JoinSet::new();
        for _ in 0..PIPES {
            let arrived = Arc::new(AtomicBool::new(false));
            let registry = gated_items_registry(gate.clone(), Arc::clone(&arrived), PIPES);
            let f = Arc::clone(&f);
            let terminal = terminal.clone();
            let contended = Arc::clone(&contended);
            let gate = gate.clone();
            join_set.spawn(async move {
                let res = run_terminal(f, &terminal, registry, &limits_with(&contended)).await;
                arrive_once(&gate, &arrived);
                res
            });
        }
        let mut oom_count = 0usize;
        while let Some(res) = join_set.join_next().await {
            match res.expect("task did not panic") {
                Ok(_) => {}
                Err(PipeError::MemoryExceeded) => oom_count += 1,
                Err(other) => panic!("unexpected error under contention: {other:?}"),
            }
        }
        assert!(
            oom_count > 0,
            "expected at least one pipe to hit MemoryExceeded under tight shared cap"
        );
        assert!(
            contended.peak() <= tight_cap,
            "peak {} exceeded cap {}",
            contended.peak(),
            tight_cap
        );
        assert_eq!(contended.used(), 0, "all bytes must return to 0");
    }

    #[tokio::test]
    async fn with_max_memory_bytes_enforces_pipe_wide_cap_and_precedence() {
        let budget = TrackingBudget::new(1024 * 1024);

        let a = PipeLimits::new()
            .with_max_memory_bytes(128)
            .with_budget(Arc::clone(&budget) as Arc<dyn Budget + Send + Sync>);
        assert!(a.budget.is_some());
        assert_eq!(a.max_memory_bytes, None);

        let b = a.with_max_memory_bytes(256);
        assert!(b.budget.is_none());
        assert_eq!(b.max_memory_bytes, Some(256));

        let both = PipeLimits {
            max_memory_bytes: Some(16),
            budget: Some(Arc::clone(&budget) as Arc<dyn Budget + Send + Sync>),
            ..PipeLimits::new()
        };
        let (f, terminal) =
            step_to_terminal("precedence_collect", r#"(fn [] (pipe/collect (items)))"#);
        let registry = items_registry(8, 128);
        let val = run_terminal(Arc::clone(&f), &terminal, Arc::clone(&registry), &both)
            .await
            .expect("budget takes precedence over tiny max_memory_bytes");
        assert!(matches!(val, Value::List(_)));
        assert!(budget.peak() >= 8 * 128);
        assert_eq!(budget.used(), 0);

        let cap_limits = PipeLimits::new().with_max_memory_bytes(512);
        let err = run_terminal(f, &terminal, registry, &cap_limits)
            .await
            .expect_err("pipe-wide max_memory_bytes cap must fail collect");
        assert!(matches!(err, PipeError::MemoryExceeded));
    }

    #[tokio::test]
    async fn given_pipe_io_fn_when_driven_with_drive_pipe_io_then_future_is_send_and_returns_result()
     {
        fn assert_send<F: Future + Send>(_: F) {}

        let dialect = Dialect::new().pipe_source(CommandSig::new(
            "items",
            vec![],
            CommandType::Scalar(BoundaryType::Text),
        ));
        let f = Arc::new(
            declare_with(&dialect, "count_items", "(fn [] (pipe/count (items)))")
                .expect("declare count_items"),
        );
        let registry = items_registry(5, 16);
        let limits = PipeLimits::new();
        let options = DriveOptions::default();

        {
            let fut = drive_pipe_io(
                Arc::clone(&f),
                &[],
                Arc::clone(&registry),
                &limits,
                &options,
            );
            assert_send(fut);
        }

        let handle =
            tokio::spawn(async move { drive_pipe_io(f, &[], registry, &limits, &options).await });
        let val = handle
            .await
            .expect("spawned task must not panic")
            .expect("drive_pipe_io must succeed");
        assert_eq!(val, Value::Int(5));
    }

    #[tokio::test]
    async fn given_fail_fast_policy_when_pipe_exceeds_memory_budget_then_structured_pipe_error_is_returned()
     {
        let dialect = Dialect::new().pipe_source(CommandSig::new(
            "items",
            vec![],
            CommandType::Scalar(BoundaryType::Text),
        ));
        let f = Arc::new(
            declare_with(&dialect, "collect_items", "(fn [] (pipe/collect (items)))")
                .expect("declare collect_items"),
        );
        let registry = items_registry(8, 128);
        let cap_limits = PipeLimits::new().with_max_memory_bytes(512);

        let fail_fast = DriveOptions {
            pipe_error_policy: PipeErrorPolicy::FailFast,
            ..DriveOptions::default()
        };
        let err = drive_pipe_io(
            Arc::clone(&f),
            &[],
            Arc::clone(&registry),
            &cap_limits,
            &fail_fast,
        )
        .await
        .expect_err("FailFast must abort on MemoryExceeded");
        assert!(
            matches!(err, DriveError::Pipe(PipeError::MemoryExceeded)),
            "expected DriveError::Pipe(PipeError::MemoryExceeded), got {err:?}"
        );

        let journal_err = DriveOptions::default();
        let err = drive_pipe_io(f, &[], registry, &cap_limits, &journal_err)
            .await
            .expect_err("JournalError must fail with Call error");
        assert!(
            matches!(err, DriveError::Call(_)),
            "expected DriveError::Call under JournalError policy, got {err:?}"
        );
    }

    #[tokio::test]
    async fn given_cancelled_token_when_driving_with_drive_pipe_io_then_cancellation_stops_before_step()
     {
        let f = Arc::new(declare("pure_one", "(fn [] 1)").expect("declare"));
        let registry = Arc::new(PipeRegistry::new());
        let limits = PipeLimits::new();
        limits.cancel.cancel();

        let err = drive_pipe_io(f, &[], registry, &limits, &DriveOptions::default())
            .await
            .expect_err("pre-cancelled token must abort driving");
        assert!(
            matches!(err, DriveError::Call(CallError::Cancelled)),
            "expected DriveError::Call(CallError::Cancelled), got {err:?}"
        );
    }

    #[tokio::test]
    async fn given_empty_registry_when_fn_emits_host_command_then_drive_pipe_io_returns_unregistered()
     {
        let dialect = Dialect::new().command(CommandSig::new(
            "host/ping",
            vec![],
            CommandType::Scalar(BoundaryType::Int),
        ));
        let f =
            Arc::new(declare_with(&dialect, "call_ping", "(fn [] (host/ping))").expect("declare"));
        let registry = Arc::new(PipeRegistry::new());
        let err = drive_pipe_io(
            f,
            &[],
            registry,
            &PipeLimits::new(),
            &DriveOptions::default(),
        )
        .await
        .expect_err("empty registry must reject host command");
        assert!(
            matches!(err, DriveError::Unregistered(ref name) if name == "host/ping"),
            "expected DriveError::Unregistered(\"host/ping\"), got {err:?}"
        );
    }

    #[tokio::test]
    async fn given_lazy_values_in_pipe_source_and_stage_when_collected_then_deep_forced_at_pipe_boundary()
     {
        use std::collections::BTreeMap;

        let f = Arc::new(
            declare(
                "lazy_pipe",
                r#"(fn [^int base]
                     (pipe/collect
                       (pipe/map
                         (pipe/from-list ['(+ base 1) '(+ base 2)])
                         (fn [x] {:v '(* x 10) :xs ['(+ x 1)]}))))"#,
            )
            .expect("declares lazy pipe"),
        );
        let StepResult::Pipe { terminal, .. } = f
            .step(
                &[Value::Int(10)],
                &Journal::new(),
                &ChainLimits::unbounded(DEFAULT_FUEL),
            )
            .result
            .expect("steps to terminal")
        else {
            panic!("expected Pipe terminal");
        };
        let val = run_terminal(
            Arc::clone(&f),
            &terminal,
            Arc::new(PipeRegistry::new()),
            &PipeLimits::new(),
        )
        .await
        .expect("pipe collects deep-forced values");
        let expected = Value::list(vec![
            Value::record(BTreeMap::from([
                (Arc::from("v"), Value::Int(110)),
                (Arc::from("xs"), Value::list(vec![Value::Int(12)])),
            ])),
            Value::record(BTreeMap::from([
                (Arc::from("v"), Value::Int(120)),
                (Arc::from("xs"), Value::list(vec![Value::Int(13)])),
            ])),
        ]);
        assert_eq!(val, expected);
    }
}
