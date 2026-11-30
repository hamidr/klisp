use crate::ast::Pos;
use crate::budget::Limits;
use crate::eval::{CallFrame, Machine, Program, Stop, VmStep};
use crate::journal::JournalError;
use crate::signature::BoundaryType;
use crate::types::Type;
use crate::value::{Func, IoVal, Key, Value};
use crate::CallError;
use std::sync::Arc;

/// Default cap on the number of IO commands a single chain may issue.
pub const DEFAULT_MAX_STEPS: usize = 16;

/// Boundary scalar types allowed as map keys in command signatures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyType {
    Int,
    Bool,
    Text,
}

impl KeyType {
    pub(crate) fn to_type(self) -> Type {
        match self {
            KeyType::Int => Type::Int,
            KeyType::Bool => Type::Bool,
            KeyType::Text => Type::Text,
        }
    }

    pub(crate) fn matches_key(self, key: &Key) -> bool {
        matches!(
            (self, key),
            (KeyType::Int, Key::Int(_))
                | (KeyType::Bool, Key::Bool(_))
                | (KeyType::Text, Key::Text(_))
        )
    }
}

/// Types permitted across the host IO command boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandType {
    Scalar(BoundaryType),
    Option(BoundaryType),
    List(Box<CommandType>),
    Map(KeyType, Box<CommandType>),
    Tuple(Vec<CommandType>),
}

impl CommandType {
    pub fn list(elem: CommandType) -> Self {
        CommandType::List(Box::new(elem))
    }

    pub fn map(key: KeyType, val: CommandType) -> Self {
        CommandType::Map(key, Box::new(val))
    }

    pub fn tuple(items: Vec<CommandType>) -> Self {
        CommandType::Tuple(items)
    }

    pub(crate) fn to_type(&self) -> Type {
        match self {
            CommandType::Scalar(b) => boundary_to_type(*b),
            CommandType::Option(b) => Type::Option(Box::new(boundary_to_type(*b))),
            CommandType::List(e) => Type::List(Box::new(e.to_type())),
            CommandType::Map(k, v) => Type::Map(Box::new(k.to_type()), Box::new(v.to_type())),
            CommandType::Tuple(ts) => Type::Tuple(ts.iter().map(CommandType::to_type).collect()),
        }
    }

    pub fn matches_value(&self, v: &Value) -> bool {
        match (self, v) {
            (CommandType::Scalar(b), val) => matches_scalar(*b, val),
            (CommandType::Option(_), Value::Option(None)) => true,
            (CommandType::Option(b), Value::Option(Some(inner))) => matches_scalar(*b, inner),
            (CommandType::List(elem), Value::List(l)) => {
                l.as_slice().iter().all(|item| elem.matches_value(item))
            }
            (CommandType::Map(kty, vty), Value::Map(m)) => m
                .iter()
                .all(|(k, val)| kty.matches_key(k) && vty.matches_value(val)),
            (CommandType::Tuple(tys), Value::Tuple(vals)) => {
                tys.len() >= 2
                    && tys.len() == vals.len()
                    && tys
                        .iter()
                        .zip(vals.iter())
                        .all(|(t, val)| t.matches_value(val))
            }
            _ => false,
        }
    }
}

fn boundary_to_type(b: BoundaryType) -> Type {
    match b {
        BoundaryType::Int => Type::Int,
        BoundaryType::Float => Type::Float,
        BoundaryType::Bool => Type::Bool,
        BoundaryType::Text => Type::Text,
    }
}

fn matches_scalar(b: BoundaryType, v: &Value) -> bool {
    matches!(
        (b, v),
        (BoundaryType::Int, Value::Int(_))
            | (BoundaryType::Float, Value::Float(_))
            | (BoundaryType::Bool, Value::Bool(_))
            | (BoundaryType::Text, Value::Text(_))
    )
}

/// Typed signature of a host-registered IO command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSig {
    pub name: String,
    pub params: Vec<CommandType>,
    pub ret: CommandType,
}

impl CommandSig {
    pub fn new(name: impl Into<String>, params: Vec<CommandType>, ret: CommandType) -> Self {
        CommandSig {
            name: name.into(),
            params,
            ret,
        }
    }
}

/// An inert IO command emitted by [`crate::CompiledFn::step`] for the host to execute.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub name: String,
    pub args: Vec<Value>,
}

/// One recorded command invocation and its host-supplied result or error.
#[derive(Clone, Debug, PartialEq)]
pub struct JournalEntry {
    pub command: String,
    pub args: Vec<Value>,
    pub result: Value,
    pub error: Option<String>,
}

/// Ordered log of completed IO commands used to replay and resume a function.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Journal {
    entries: Vec<JournalEntry>,
}

impl Journal {
    /// Creates an empty journal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a completed command and its result to the journal.
    pub fn push(&mut self, command: impl Into<String>, args: Vec<Value>, result: Value) {
        self.entries.push(JournalEntry {
            command: command.into(),
            args,
            result,
            error: None,
        });
    }

    /// Appends a failed command and its error message to the journal.
    pub fn push_error(
        &mut self,
        command: impl Into<String>,
        args: Vec<Value>,
        error: impl Into<String>,
    ) {
        self.entries.push(JournalEntry {
            command: command.into(),
            args,
            result: Value::nil(),
            error: Some(error.into()),
        });
    }

    /// Returns all recorded entries in execution order.
    pub fn entries(&self) -> &[JournalEntry] {
        &self.entries
    }

    /// Returns the number of recorded entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no entries have been recorded.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Serializes the journal as versioned klisp data text.
    pub fn to_text(&self) -> String {
        crate::journal::to_text(self)
    }

    /// Parses a journal previously produced by [`Journal::to_text`].
    pub fn from_text(text: &str) -> Result<Self, JournalError> {
        crate::journal::from_text(text)
    }

    /// Parses a journal previously produced by [`Journal::to_text`] under custom [`crate::SourceLimits`].
    pub fn from_text_with(
        text: &str,
        limits: crate::syntax::SourceLimits,
    ) -> Result<Self, JournalError> {
        crate::journal::from_text_with(text, limits)
    }
}

/// Fuel, memory, cancellation, and step limits shared across an IO chain.
#[derive(Clone, Copy)]
pub struct ChainLimits<'a> {
    pub limits: Limits<'a>,
    pub max_steps: usize,
    pub fuel_spent: u64,
}

impl ChainLimits<'static> {
    pub fn unbounded(fuel: u64) -> Self {
        ChainLimits {
            limits: Limits::unbounded(fuel),
            max_steps: DEFAULT_MAX_STEPS,
            fuel_spent: 0,
        }
    }
}

impl<'a> ChainLimits<'a> {
    pub fn new(limits: Limits<'a>) -> Self {
        ChainLimits {
            limits,
            max_steps: DEFAULT_MAX_STEPS,
            fuel_spent: 0,
        }
    }

    pub fn with_max_steps(mut self, max_steps: usize) -> Self {
        self.max_steps = max_steps;
        self
    }

    pub fn with_fuel_spent(mut self, fuel_spent: u64) -> Self {
        self.fuel_spent = fuel_spent;
        self
    }
}

/// Outcome of a single [`crate::CompiledFn::step`] call.
#[derive(Clone, Debug, PartialEq)]
pub enum StepResult {
    Done(Value),
    Command { index: usize, command: Command },
}

/// An IO command paired with its journal step index in a batch frontier.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexedCommand {
    pub index: usize,
    pub command: Command,
}

/// Outcome of a [`crate::CompiledFn::step_batch`] call.
#[derive(Clone, Debug, PartialEq)]
pub enum BatchStepResult {
    Done(Value),
    Commands(Vec<IndexedCommand>),
}

/// Result and fuel consumed by one [`crate::CompiledFn::step_batch`] call.
#[derive(Debug)]
pub struct BatchStepOutcome {
    pub result: Result<BatchStepResult, CallError>,
    pub fuel_used: u64,
}

/// Result and fuel consumed by one [`crate::CompiledFn::step`] call.
#[derive(Debug)]
pub struct StepOutcome {
    pub result: Result<StepResult, CallError>,
    pub fuel_used: u64,
}

#[derive(Clone, Debug)]
pub(crate) enum ContFrame {
    Then(Func),
    Map(Func),
    Catch(Func),
    All {
        done: Vec<Value>,
        remaining: Vec<Arc<IoVal>>,
    },
    ResumeVm {
        frames: Vec<CallFrame>,
        stack: Vec<Value>,
        wrap_done: bool,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct CachedSnapshot {
    pub(crate) chunks_digest: i64,
    pub(crate) args: Vec<Value>,
    pub(crate) journal: Journal,
    pub(crate) conts: Vec<ContFrame>,
    pub(crate) pending_name: Arc<str>,
    pub(crate) pending_args: Vec<Value>,
}

/// In-memory continuation cache for [`crate::CompiledFn::step_cached`].
///
/// Holds the suspended continuation stack at the last emitted IO command so
/// the next step resumes in O(1) when the journal has grown by one matching
/// entry, falling back to full replay otherwise.
#[derive(Clone, Debug, Default)]
pub struct IoCache {
    pub(crate) snapshot: Option<CachedSnapshot>,
}

impl IoCache {
    /// Creates an empty continuation cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Serializes the continuation cache snapshot to versioned EDN text.
    pub fn to_text(&self) -> String {
        crate::artifact::cache_to_text(self)
    }

    /// Restores a continuation cache snapshot previously serialized by [`IoCache::to_text`].
    pub fn from_text(text: &str) -> Result<Self, crate::ArtifactError> {
        crate::artifact::cache_from_text(text, crate::syntax::SourceLimits::default())
    }
}

pub(crate) fn drive_step(
    program: &Program,
    args: Vec<Value>,
    ret_optional: bool,
    ret_io: bool,
    journal: &Journal,
    limits: &ChainLimits<'_>,
) -> StepOutcome {
    let mut cache = IoCache::new();
    drive_step_cached(
        program,
        args,
        ret_optional,
        ret_io,
        journal,
        &mut cache,
        limits,
    )
}

pub(crate) fn drive_step_cached(
    program: &Program,
    args: Vec<Value>,
    ret_optional: bool,
    ret_io: bool,
    journal: &Journal,
    cache: &mut IoCache,
    limits: &ChainLimits<'_>,
) -> StepOutcome {
    let start = limits.fuel_spent;
    let mut m = Machine::with_used(program, &limits.limits, start);
    if ret_io {
        if let Some(resumed) = try_resume_cache(
            &mut m,
            program,
            &args,
            ret_optional,
            journal,
            cache,
            limits.max_steps,
        ) {
            let fuel_used = m.used.saturating_sub(start);
            m.release_all();
            return StepOutcome {
                result: resumed,
                fuel_used,
            };
        }
    }
    cache.snapshot = None;
    let result = if !ret_io {
        match m.call_top(args.clone()) {
            Ok(val) => finish_pure(val, ret_optional, journal),
            Err(stop) => Err(map_stop(stop)),
        }
    } else {
        match m.call_top_step(args.clone()) {
            Ok(VmStep::Done(Value::Io(io))) => drive_io(
                &mut m,
                program,
                &args,
                io.0,
                Vec::new(),
                0,
                ret_optional,
                journal,
                cache,
                limits.max_steps,
            ),
            Ok(VmStep::Done(_)) => Err(CallError::Body {
                reason: "IO function did not return an io value".to_string(),
                pos: Pos::default(),
            }),
            Ok(VmStep::Await {
                io, frames, stack, ..
            }) => drive_io(
                &mut m,
                program,
                &args,
                io,
                vec![ContFrame::ResumeVm {
                    frames,
                    stack,
                    wrap_done: false,
                }],
                0,
                ret_optional,
                journal,
                cache,
                limits.max_steps,
            ),
            Err(stop) => Err(map_stop(stop)),
        }
    };
    let fuel_used = m.used.saturating_sub(start);
    m.release_all();
    StepOutcome { result, fuel_used }
}

pub(crate) fn drive_step_batch(
    program: &Program,
    args: Vec<Value>,
    ret_optional: bool,
    ret_io: bool,
    journal: &Journal,
    limits: &ChainLimits<'_>,
) -> BatchStepOutcome {
    let start = limits.fuel_spent;
    let mut m = Machine::with_used(program, &limits.limits, start);
    let result = if !ret_io {
        match m.call_top(args) {
            Ok(val) => finish_pure(val, ret_optional, journal).map(|r| match r {
                StepResult::Done(v) => BatchStepResult::Done(v),
                StepResult::Command { index, command } => {
                    BatchStepResult::Commands(vec![IndexedCommand { index, command }])
                }
            }),
            Err(stop) => Err(map_stop(stop)),
        }
    } else {
        let mut cmd_index = 0usize;
        let mut batch = Vec::new();
        let top_step = m.call_top_step(args);
        match resolve_vm_step_batch(
            &mut m,
            program,
            top_step,
            false,
            "IO function did not return an io value",
            journal,
            &mut cmd_index,
            &mut batch,
            limits.max_steps,
        ) {
            Ok(IoVal::Done(v)) => {
                if cmd_index < journal.len() {
                    Err(CallError::Journal {
                        index: cmd_index,
                        reason: "journal has extra entries after function completed".to_string(),
                    })
                } else {
                    Ok(BatchStepResult::Done(wrap_optional(v, ret_optional)))
                }
            }
            Ok(IoVal::Fail(msg)) => Err(CallError::IoError(msg.to_string())),
            Ok(_) => Ok(BatchStepResult::Commands(batch)),
            Err(e) => Err(e),
        }
    };
    let fuel_used = m.used.saturating_sub(start);
    m.release_all();
    BatchStepOutcome { result, fuel_used }
}

#[allow(clippy::too_many_arguments)]
fn resolve_vm_step_batch(
    m: &mut Machine<'_, '_>,
    program: &Program,
    mut step_res: Result<VmStep, Stop>,
    wrap_done: bool,
    not_io_reason: &str,
    journal: &Journal,
    cmd_index: &mut usize,
    batch: &mut Vec<IndexedCommand>,
    max_steps: usize,
) -> Result<IoVal, CallError> {
    loop {
        match step_res.map_err(map_stop)? {
            VmStep::Done(val) => {
                if wrap_done {
                    return Ok(IoVal::Done(val));
                }
                let Value::Io(next_io) = val else {
                    return Err(CallError::Body {
                        reason: not_io_reason.to_string(),
                        pos: Pos::default(),
                    });
                };
                return reduce_batch(m, program, next_io.0, journal, cmd_index, batch, max_steps);
            }
            VmStep::Await {
                io, frames, stack, ..
            } => match reduce_batch(m, program, io, journal, cmd_index, batch, max_steps)? {
                IoVal::Done(v) => {
                    step_res = m.resume_frames_step(frames, stack, v);
                }
                IoVal::Fail(s) => {
                    m.release_suspended_frames(&frames);
                    return Ok(IoVal::Fail(s));
                }
                other => {
                    m.release_suspended_frames(&frames);
                    return Ok(other);
                }
            },
        }
    }
}

fn reduce_batch(
    m: &mut Machine<'_, '_>,
    program: &Program,
    cur: Arc<IoVal>,
    journal: &Journal,
    cmd_index: &mut usize,
    batch: &mut Vec<IndexedCommand>,
    max_steps: usize,
) -> Result<IoVal, CallError> {
    match cur.as_ref() {
        IoVal::Done(v) => Ok(IoVal::Done(v.clone())),
        IoVal::Fail(s) => Ok(IoVal::Fail(s.clone())),
        IoVal::Command { name, args } => {
            let idx = *cmd_index;
            if idx >= max_steps {
                return Err(CallError::Steps);
            }
            *cmd_index += 1;
            let Some(entry) = journal.entries().get(idx) else {
                batch.push(IndexedCommand {
                    index: idx,
                    command: Command {
                        name: name.to_string(),
                        args: args.clone(),
                    },
                });
                return Ok(IoVal::Command {
                    name: name.clone(),
                    args: args.clone(),
                });
            };
            replay_entry(m, program, idx, name, args, entry)
        }
        IoVal::Then(inner, k) => {
            m.spend(1).map_err(map_stop)?;
            match reduce_batch(
                m,
                program,
                inner.clone(),
                journal,
                cmd_index,
                batch,
                max_steps,
            )? {
                IoVal::Done(v) => {
                    m.spend(1).map_err(map_stop)?;
                    let step_res = m.apply_step(&Value::Func(k.clone()), vec![v], Pos::default());
                    resolve_vm_step_batch(
                        m,
                        program,
                        step_res,
                        false,
                        "io/then continuation did not return an io value",
                        journal,
                        cmd_index,
                        batch,
                        max_steps,
                    )
                }
                IoVal::Fail(s) => Ok(IoVal::Fail(s)),
                other => Ok(IoVal::Then(Arc::new(other), k.clone())),
            }
        }
        IoVal::Map(inner, f) => {
            m.spend(1).map_err(map_stop)?;
            match reduce_batch(
                m,
                program,
                inner.clone(),
                journal,
                cmd_index,
                batch,
                max_steps,
            )? {
                IoVal::Done(v) => {
                    m.spend(1).map_err(map_stop)?;
                    let step_res = m.apply_step(&Value::Func(f.clone()), vec![v], Pos::default());
                    resolve_vm_step_batch(
                        m, program, step_res, true, "", journal, cmd_index, batch, max_steps,
                    )
                }
                IoVal::Fail(s) => Ok(IoVal::Fail(s)),
                other => Ok(IoVal::Map(Arc::new(other), f.clone())),
            }
        }
        IoVal::Catch(inner, h) => {
            m.spend(1).map_err(map_stop)?;
            match reduce_batch(
                m,
                program,
                inner.clone(),
                journal,
                cmd_index,
                batch,
                max_steps,
            )? {
                IoVal::Done(v) => Ok(IoVal::Done(v)),
                IoVal::Fail(s) => {
                    m.spend(1).map_err(map_stop)?;
                    let step_res = m.apply_step(
                        &Value::Func(h.clone()),
                        vec![Value::Text(s)],
                        Pos::default(),
                    );
                    resolve_vm_step_batch(
                        m,
                        program,
                        step_res,
                        false,
                        "io/catch handler did not return an io value",
                        journal,
                        cmd_index,
                        batch,
                        max_steps,
                    )
                }
                other => Ok(IoVal::Catch(Arc::new(other), h.clone())),
            }
        }
        IoVal::All(items) => {
            m.spend(1).map_err(map_stop)?;
            let mut done_vals = Vec::with_capacity(items.len());
            let mut pending_items = Vec::new();
            for item in items {
                match reduce_batch(
                    m,
                    program,
                    item.clone(),
                    journal,
                    cmd_index,
                    batch,
                    max_steps,
                )? {
                    IoVal::Done(v) => {
                        if pending_items.is_empty() {
                            done_vals.push(v);
                        } else {
                            pending_items.push(Arc::new(IoVal::Done(v)));
                        }
                    }
                    IoVal::Fail(s) => return Ok(IoVal::Fail(s)),
                    other => {
                        if pending_items.is_empty() {
                            for dv in done_vals.drain(..) {
                                pending_items.push(Arc::new(IoVal::Done(dv)));
                            }
                        }
                        pending_items.push(Arc::new(other));
                    }
                }
            }
            if pending_items.is_empty() {
                Ok(IoVal::Done(Value::list(done_vals)))
            } else {
                Ok(IoVal::All(pending_items))
            }
        }
    }
}

fn try_resume_cache(
    m: &mut Machine<'_, '_>,
    program: &Program,
    args: &[Value],
    ret_optional: bool,
    journal: &Journal,
    cache: &mut IoCache,
    max_steps: usize,
) -> Option<Result<StepResult, CallError>> {
    let snap = cache.snapshot.take()?;
    let prev_len = snap.journal.len();
    if snap.chunks_digest != program.chunks_digest
        || snap.args != args
        || journal.len() < prev_len
        || journal.entries()[..prev_len] != snap.journal.entries()[..]
    {
        return None;
    }
    let Some(entry) = journal.entries().get(prev_len) else {
        let command = Command {
            name: snap.pending_name.to_string(),
            args: snap.pending_args.clone(),
        };
        cache.snapshot = Some(snap);
        return Some(Ok(StepResult::Command {
            index: prev_len,
            command,
        }));
    };
    for c in &snap.conts {
        if let ContFrame::ResumeVm { frames, .. } = c {
            if let Err(stop) = m.charge_suspended_frames(frames) {
                return Some(Err(map_stop(stop)));
            }
        }
    }
    let next_io = match replay_entry(
        m,
        program,
        prev_len,
        &snap.pending_name,
        &snap.pending_args,
        entry,
    ) {
        Ok(io_val) => io_val,
        Err(e) => return Some(Err(e)),
    };
    Some(drive_io(
        m,
        program,
        args,
        Arc::new(next_io),
        snap.conts,
        prev_len + 1,
        ret_optional,
        journal,
        cache,
        max_steps,
    ))
}

fn finish_pure(val: Value, ret_optional: bool, journal: &Journal) -> Result<StepResult, CallError> {
    if !journal.is_empty() {
        return Err(CallError::Journal {
            index: 0,
            reason: "pure function received non-empty journal".to_string(),
        });
    }
    Ok(StepResult::Done(wrap_optional(val, ret_optional)))
}

fn wrap_optional(v: Value, ret_optional: bool) -> Value {
    if ret_optional && !matches!(v, Value::Option(_)) {
        Value::some(v)
    } else {
        v
    }
}

fn map_stop(stop: Stop) -> CallError {
    match stop {
        Stop::Fuel => CallError::Fuel,
        Stop::Cancelled => CallError::Cancelled,
        Stop::Memory => CallError::Memory,
        Stop::Body(reason, pos) => CallError::Body { reason, pos },
    }
}

fn step_to_io(
    step: Result<VmStep, Stop>,
    conts: &mut Vec<ContFrame>,
    wrap_done: bool,
    not_io_reason: &str,
) -> Result<Arc<IoVal>, CallError> {
    match step.map_err(map_stop)? {
        VmStep::Done(val) => {
            if wrap_done {
                return Ok(Arc::new(IoVal::Done(val)));
            }
            let Value::Io(next_io) = val else {
                return Err(CallError::Body {
                    reason: not_io_reason.to_string(),
                    pos: Pos::default(),
                });
            };
            Ok(next_io.0)
        }
        VmStep::Await {
            io, frames, stack, ..
        } => {
            conts.push(ContFrame::ResumeVm {
                frames,
                stack,
                wrap_done,
            });
            Ok(io)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drive_io(
    m: &mut Machine<'_, '_>,
    program: &Program,
    args: &[Value],
    mut cur: Arc<IoVal>,
    mut conts: Vec<ContFrame>,
    mut cmd_index: usize,
    ret_optional: bool,
    journal: &Journal,
    cache: &mut IoCache,
    max_steps: usize,
) -> Result<StepResult, CallError> {
    loop {
        match cur.as_ref() {
            IoVal::Then(inner, k) => {
                m.spend(1).map_err(map_stop)?;
                conts.push(ContFrame::Then(k.clone()));
                cur = inner.clone();
            }
            IoVal::Map(inner, f) => {
                m.spend(1).map_err(map_stop)?;
                conts.push(ContFrame::Map(f.clone()));
                cur = inner.clone();
            }
            IoVal::Catch(inner, h) => {
                m.spend(1).map_err(map_stop)?;
                conts.push(ContFrame::Catch(h.clone()));
                cur = inner.clone();
            }
            IoVal::Fail(err_msg) => {
                let mut handler = None;
                while let Some(frame) = conts.pop() {
                    match frame {
                        ContFrame::Catch(h) => {
                            handler = Some(h);
                            break;
                        }
                        ContFrame::ResumeVm { frames, .. } => {
                            m.release_suspended_frames(&frames);
                        }
                        _ => {}
                    }
                }
                let Some(h) = handler else {
                    return Err(CallError::IoError(err_msg.to_string()));
                };
                m.spend(1).map_err(map_stop)?;
                let step = m.apply_step(
                    &Value::Func(h),
                    vec![Value::Text(err_msg.clone())],
                    Pos::default(),
                );
                cur = step_to_io(
                    step,
                    &mut conts,
                    false,
                    "io/catch handler did not return an io value",
                )?;
            }
            IoVal::All(items) => {
                m.spend(1).map_err(map_stop)?;
                if items.is_empty() {
                    cur = Arc::new(IoVal::Done(Value::list(Vec::new())));
                } else {
                    let mut rem: Vec<Arc<IoVal>> = items[1..].iter().rev().cloned().collect();
                    let first = items[0].clone();
                    conts.push(ContFrame::All {
                        done: Vec::with_capacity(items.len()),
                        remaining: std::mem::take(&mut rem),
                    });
                    cur = first;
                }
            }
            IoVal::Done(v) => {
                let Some(frame) = conts.pop() else {
                    if cmd_index < journal.len() {
                        return Err(CallError::Journal {
                            index: cmd_index,
                            reason: "journal has extra entries after function completed"
                                .to_string(),
                        });
                    }
                    return Ok(StepResult::Done(wrap_optional(v.clone(), ret_optional)));
                };
                match frame {
                    ContFrame::Then(k) => {
                        m.spend(1).map_err(map_stop)?;
                        let step = m.apply_step(&Value::Func(k), vec![v.clone()], Pos::default());
                        cur = step_to_io(
                            step,
                            &mut conts,
                            false,
                            "io/then continuation did not return an io value",
                        )?;
                    }
                    ContFrame::Map(f) => {
                        m.spend(1).map_err(map_stop)?;
                        let step = m.apply_step(&Value::Func(f), vec![v.clone()], Pos::default());
                        cur = step_to_io(step, &mut conts, true, "")?;
                    }
                    ContFrame::Catch(_) => {
                        cur = Arc::new(IoVal::Done(v.clone()));
                    }
                    ContFrame::All {
                        mut done,
                        mut remaining,
                    } => {
                        done.push(v.clone());
                        if let Some(next_io) = remaining.pop() {
                            conts.push(ContFrame::All { done, remaining });
                            cur = next_io;
                        } else {
                            cur = Arc::new(IoVal::Done(Value::list(done)));
                        }
                    }
                    ContFrame::ResumeVm {
                        frames,
                        stack,
                        wrap_done,
                    } => {
                        let step = m.resume_frames_step(frames, stack, v.clone());
                        cur = step_to_io(
                            step,
                            &mut conts,
                            wrap_done,
                            "IO function did not return an io value",
                        )?;
                    }
                }
            }
            IoVal::Command {
                name,
                args: cmd_args,
            } => {
                if cmd_index >= max_steps {
                    return Err(CallError::Steps);
                }
                let Some(entry) = journal.entries().get(cmd_index) else {
                    cache.snapshot = Some(CachedSnapshot {
                        chunks_digest: program.chunks_digest,
                        args: args.to_vec(),
                        journal: journal.clone(),
                        conts,
                        pending_name: name.clone(),
                        pending_args: cmd_args.clone(),
                    });
                    return Ok(StepResult::Command {
                        index: cmd_index,
                        command: Command {
                            name: name.to_string(),
                            args: cmd_args.clone(),
                        },
                    });
                };
                let next_io = replay_entry(m, program, cmd_index, name, cmd_args, entry)?;
                cmd_index += 1;
                cur = Arc::new(next_io);
            }
        }
    }
}

fn replay_entry(
    m: &mut Machine<'_, '_>,
    program: &Program,
    index: usize,
    name: &Arc<str>,
    args: &[Value],
    entry: &JournalEntry,
) -> Result<IoVal, CallError> {
    if entry.command != name.as_ref() {
        return Err(CallError::Journal {
            index,
            reason: format!(
                "expected command `{name}`, journal recorded `{}`",
                entry.command
            ),
        });
    }
    if entry.args != args {
        return Err(CallError::Journal {
            index,
            reason: format!("command `{name}` arguments diverged from journal"),
        });
    }
    let Some(sig) = program.commands.iter().find(|c| c.name == name.as_ref()) else {
        return Err(CallError::Journal {
            index,
            reason: format!("command `{name}` is not registered"),
        });
    };
    if let Some(err_msg) = &entry.error {
        m.alloc(err_msg.len()).map_err(map_stop)?;
        return Ok(IoVal::Fail(Arc::from(err_msg.as_str())));
    }
    if !sig.ret.matches_value(&entry.result) {
        return Err(CallError::ResultType {
            index,
            command: entry.command.clone(),
        });
    }
    m.alloc(entry.result.heap_bytes()).map_err(map_stop)?;
    Ok(IoVal::Done(entry.result.clone()))
}
