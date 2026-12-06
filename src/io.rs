#[cfg(feature = "pipe")]
use crate::ast::Pos;
use crate::budget::Limits;
use crate::eval::{CallFrame, Machine, PendingIo, Program, Stop, VmStep};
use crate::journal::JournalError;
use crate::signature::{is_boundary_value, BoundaryType, KeyType};
use crate::types::{Infer, Type};
use crate::value::Value;
#[cfg(feature = "pipe")]
use crate::value::{Callable, Func, PipeHead, PipeNode, PipeTerminal, PipeVal, StageArg};
use crate::CallError;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Default cap on the number of IO commands a single chain may issue.
pub const DEFAULT_MAX_STEPS: usize = 16;

/// Types permitted across the host IO command boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CommandType {
    Scalar(BoundaryType),
    Option(BoundaryType),
    List(Box<CommandType>),
    Map(KeyType, Box<CommandType>),
    Tuple(Vec<CommandType>),
    /// Closed structural record with named fields and typed values.
    Record(BTreeMap<String, CommandType>),
    /// Open structural record with required fields and boundary-valid extra fields (parameter position only).
    ///
    /// Validated at compile/declare time for both IO commands and pipe sources:
    /// rejected anywhere in return position, and `BoundaryType::OpenRecord` is
    /// rejected inside `CommandType::Scalar` or `CommandType::Option`. At each
    /// call site, passed records must be non-empty with concrete boundary-valid
    /// field types (no closures, pipes, IO handles, or unresolved polymorphic
    /// values).
    OpenRecord(BTreeMap<String, CommandType>),
    /// Any serializable runtime value (parameter position only).
    ///
    /// Accepts every boundary value plus `char` (and containers of `char`) and
    /// unresolved polymorphic empty values (`nil`, `'()`, `{}`, `#{}`). Rejects
    /// function values, `io` handles, and `pipe` handles, and is rejected
    /// anywhere in return position.
    Any,
}

impl CommandType {
    /// Builds the `unit` command type (`CommandType::Scalar(BoundaryType::Unit)`).
    ///
    /// Use this as the return type of fire-and-forget host commands so
    /// functions can return `unit` without dummy values.
    pub fn unit() -> Self {
        CommandType::Scalar(BoundaryType::Unit)
    }

    /// Builds a nominal tagged union command type (`CommandType::Scalar(BoundaryType::Enum { .. })`).
    ///
    /// Use this in [`CommandSig`] parameters or return types (and `pipe_source`
    /// signatures) to pass or receive `defdata` enum values across the host IO
    /// boundary with full `Journal` and `IoCache` serialization support.
    ///
    /// # Example
    ///
    /// ```
    /// use klisp::{
    ///     declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, Journal,
    ///     StepResult, Value, DEFAULT_FUEL,
    /// };
    /// use std::collections::BTreeMap;
    ///
    /// let outcome_ty = CommandType::enum_type(
    ///     "Outcome",
    ///     BTreeMap::from([
    ///         ("Ok".to_string(), None),
    ///         ("Err".to_string(), Some(BoundaryType::Text)),
    ///     ]),
    /// );
    /// let dialect = Dialect::new().command(CommandSig::new(
    ///     "submit",
    ///     vec![CommandType::Scalar(BoundaryType::Text)],
    ///     outcome_ty,
    /// ));
    ///
    /// let f = declare_with(&dialect, "run", r#"(fn [msg] (submit msg))"#).unwrap();
    /// assert_eq!(f.signature().to_string(), "(text) -> Outcome ! {io}");
    ///
    /// let args = [Value::text("hello")];
    /// let mut journal = Journal::new();
    /// let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    ///
    /// let step0 = f.step(&args, &journal, &limits);
    /// let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
    ///     panic!("expected submit command");
    /// };
    /// journal.push(command.name, command.args, Value::variant("Outcome", "Ok", None));
    ///
    /// let restored = Journal::from_text(&journal.to_text()).unwrap();
    /// let step1 = f.step(&args, &restored, &limits);
    /// assert_eq!(
    ///     step1.result.unwrap(),
    ///     StepResult::Done(Value::variant("Outcome", "Ok", None))
    /// );
    /// ```
    pub fn enum_type(
        name: impl Into<String>,
        variants: BTreeMap<String, Option<BoundaryType>>,
    ) -> Self {
        CommandType::Scalar(BoundaryType::enum_type(name, variants))
    }

    pub fn list(elem: CommandType) -> Self {
        CommandType::List(Box::new(elem))
    }

    pub fn map(key: KeyType, val: CommandType) -> Self {
        CommandType::Map(key, Box::new(val))
    }

    pub fn tuple(items: Vec<CommandType>) -> Self {
        CommandType::Tuple(items)
    }

    /// Builds a closed structural record command type from field names and types.
    pub fn record(fields: BTreeMap<String, CommandType>) -> Self {
        CommandType::Record(fields)
    }

    /// Builds an open structural record command type from required field names and types.
    pub fn open_record(fields: BTreeMap<String, CommandType>) -> Self {
        CommandType::OpenRecord(fields)
    }

    /// Builds an open structural record command type accepting any non-empty boundary-valid record.
    ///
    /// # Example
    ///
    /// ```
    /// use klisp::{
    ///     declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, Journal,
    ///     StepResult, Value, DEFAULT_FUEL,
    /// };
    /// use std::collections::BTreeMap;
    /// use std::sync::Arc;
    ///
    /// let dialect = Dialect::new().command(CommandSig::new(
    ///     "audit/write",
    ///     vec![
    ///         CommandType::Scalar(BoundaryType::Text),
    ///         CommandType::any_record(),
    ///     ],
    ///     CommandType::unit(),
    /// ));
    ///
    /// let f = declare_with(
    ///     &dialect,
    ///     "record_event",
    ///     r#"(fn [ev]
    ///          (audit/write "signup" {:email (str "" (:email ev)) :ok true}))"#,
    /// )
    /// .unwrap();
    /// assert_eq!(f.signature().to_string(), "({:email text, ...}) -> unit ! {io}");
    ///
    /// let args = [Value::record(BTreeMap::from([
    ///     (Arc::from("email"), Value::text("ada@example.test")),
    ///     (Arc::from("id"), Value::Int(7)),
    /// ]))];
    /// let mut journal = Journal::new();
    /// let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    ///
    /// let step0 = f.step(&args, &journal, &limits);
    /// let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
    ///     panic!("expected audit/write command");
    /// };
    /// journal.push(command.name, command.args, Value::Unit);
    ///
    /// let restored = Journal::from_text(&journal.to_text()).unwrap();
    /// let step1 = f.step(&args, &restored, &limits);
    /// assert_eq!(step1.result.unwrap(), StepResult::Done(Value::Unit));
    /// ```
    pub fn any_record() -> Self {
        CommandType::OpenRecord(BTreeMap::new())
    }

    pub(crate) fn contains_boundary_open_record(&self) -> bool {
        match self {
            CommandType::Scalar(b) | CommandType::Option(b) => b.contains_open_record(),
            CommandType::List(inner) | CommandType::Map(_, inner) => {
                inner.contains_boundary_open_record()
            }
            CommandType::Tuple(items) => {
                items.iter().any(CommandType::contains_boundary_open_record)
            }
            CommandType::Record(fields) | CommandType::OpenRecord(fields) => fields
                .values()
                .any(CommandType::contains_boundary_open_record),
            CommandType::Any => false,
        }
    }

    pub(crate) fn contains_command_open_record(&self) -> bool {
        match self {
            CommandType::Scalar(_) | CommandType::Option(_) | CommandType::Any => false,
            CommandType::List(inner) | CommandType::Map(_, inner) => {
                inner.contains_command_open_record()
            }
            CommandType::Tuple(items) => {
                items.iter().any(CommandType::contains_command_open_record)
            }
            CommandType::Record(fields) => fields
                .values()
                .any(CommandType::contains_command_open_record),
            CommandType::OpenRecord(_) => true,
        }
    }

    pub(crate) fn contains_command_any(&self) -> bool {
        match self {
            CommandType::Scalar(_) | CommandType::Option(_) => false,
            CommandType::List(inner) | CommandType::Map(_, inner) => inner.contains_command_any(),
            CommandType::Tuple(items) => items.iter().any(CommandType::contains_command_any),
            CommandType::Record(fields) | CommandType::OpenRecord(fields) => {
                fields.values().any(CommandType::contains_command_any)
            }
            CommandType::Any => true,
        }
    }

    pub(crate) fn to_param_type(
        &self,
        infer: &mut Infer,
        open_records: &mut Vec<Type>,
        any_values: &mut Vec<Type>,
    ) -> Type {
        match self {
            CommandType::Scalar(b) => b.to_type(),
            CommandType::Option(b) => Type::Option(Box::new(b.to_type())),
            CommandType::List(e) => {
                Type::List(Box::new(e.to_param_type(infer, open_records, any_values)))
            }
            CommandType::Map(k, v) => Type::Map(
                Box::new(k.to_type()),
                Box::new(v.to_param_type(infer, open_records, any_values)),
            ),
            CommandType::Tuple(ts) => Type::Tuple(
                ts.iter()
                    .map(|t| t.to_param_type(infer, open_records, any_values))
                    .collect(),
            ),
            CommandType::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|(k, ty)| {
                        (
                            Arc::from(k.as_str()),
                            ty.to_param_type(infer, open_records, any_values),
                        )
                    })
                    .collect(),
                None,
            ),
            CommandType::OpenRecord(fields) => {
                let req = fields
                    .iter()
                    .map(|(k, ty)| {
                        (
                            Arc::from(k.as_str()),
                            ty.to_param_type(infer, open_records, any_values),
                        )
                    })
                    .collect();
                let ty = Type::Record(req, Some(infer.fresh_var()));
                open_records.push(ty.clone());
                ty
            }
            CommandType::Any => {
                let ty = infer.fresh();
                any_values.push(ty.clone());
                ty
            }
        }
    }

    pub(crate) fn to_type(&self) -> Type {
        match self {
            CommandType::Scalar(b) => b.to_type(),
            CommandType::Option(b) => Type::Option(Box::new(b.to_type())),
            CommandType::List(e) => Type::List(Box::new(e.to_type())),
            CommandType::Map(k, v) => Type::Map(Box::new(k.to_type()), Box::new(v.to_type())),
            CommandType::Tuple(ts) => Type::Tuple(ts.iter().map(CommandType::to_type).collect()),
            CommandType::Record(fields) | CommandType::OpenRecord(fields) => Type::Record(
                fields
                    .iter()
                    .map(|(k, ty)| (Arc::from(k.as_str()), ty.to_type()))
                    .collect(),
                None,
            ),
            CommandType::Any => Type::Unit,
        }
    }

    pub fn matches_value(&self, v: &Value) -> bool {
        match (self, v) {
            (CommandType::Scalar(b), val) => b.matches_value(val),
            (CommandType::Option(_), Value::Option(None)) => true,
            (CommandType::Option(b), Value::Option(Some(inner))) => b.matches_value(inner),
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
            (CommandType::Record(field_tys), Value::Record(rec)) => {
                !field_tys.is_empty()
                    && field_tys.len() == rec.len()
                    && field_tys
                        .iter()
                        .all(|(k, ty)| rec.get(k.as_str()).is_some_and(|val| ty.matches_value(val)))
            }
            (CommandType::OpenRecord(field_tys), Value::Record(rec)) => {
                !rec.is_empty()
                    && field_tys
                        .iter()
                        .all(|(k, ty)| rec.get(k.as_str()).is_some_and(|val| ty.matches_value(val)))
                    && rec
                        .iter()
                        .filter(|(k, _)| !field_tys.contains_key(k.as_ref()))
                        .all(|(_, val)| is_boundary_value(val))
            }
            (CommandType::Any, val) => is_any_command_value(val),
            _ => false,
        }
    }
}

fn is_any_command_value(v: &Value) -> bool {
    match v {
        Value::Int(_)
        | Value::Float(_)
        | Value::Bool(_)
        | Value::Text(_)
        | Value::Char(_)
        | Value::Unit => true,
        Value::Option(None) => true,
        Value::Option(Some(inner)) => is_any_command_value(inner),
        Value::List(list) => list.as_slice().iter().all(is_any_command_value),
        Value::Tuple(vals) => vals.len() >= 2 && vals.iter().all(is_any_command_value),
        Value::Map(map) => map.values().all(is_any_command_value),
        Value::Set(_) => true,
        Value::Record(rec) => !rec.is_empty() && rec.values().all(is_any_command_value),
        Value::Variant(variant) => {
            !variant.enum_name.is_empty()
                && !variant.tag.is_empty()
                && variant.payload.as_ref().is_none_or(is_any_command_value)
        }
        Value::Func(_) => false,
        #[cfg(feature = "pipe")]
        Value::Pipe(_) => false,
    }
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

    pub(crate) fn validate(&self, kind: &str) -> Result<(), String> {
        for (i, param) in self.params.iter().enumerate() {
            if param.contains_boundary_open_record() {
                return Err(format!(
                    "{kind} `{}` parameter {} contains BoundaryType::OpenRecord inside Scalar/Option; use CommandType::OpenRecord instead",
                    self.name, i
                ));
            }
        }
        if self.ret.contains_boundary_open_record() {
            return Err(format!(
                "{kind} `{}` return type contains BoundaryType::OpenRecord inside Scalar/Option; open records are only allowed in parameter position",
                self.name
            ));
        }
        if self.ret.contains_command_open_record() {
            return Err(format!(
                "{kind} `{}` return type contains CommandType::OpenRecord; open records are only allowed in parameter position",
                self.name
            ));
        }
        if self.ret.contains_command_any() {
            return Err(format!(
                "{kind} `{}` return type contains CommandType::Any; CommandType::Any is only allowed in parameter position",
                self.name
            ));
        }
        Ok(())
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
    pub failed: Option<Value>,
}

use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_JOURNAL_LINEAGE: AtomicU64 = AtomicU64::new(1);

fn next_journal_lineage() -> u64 {
    NEXT_JOURNAL_LINEAGE.fetch_add(1, Ordering::Relaxed)
}

/// Ordered log of completed IO commands used to replay and resume a function.
#[derive(Debug)]
pub struct Journal {
    entries: Vec<JournalEntry>,
    lineage: u64,
}

impl Default for Journal {
    fn default() -> Self {
        Journal {
            entries: Vec::new(),
            lineage: next_journal_lineage(),
        }
    }
}

impl Clone for Journal {
    fn clone(&self) -> Self {
        Journal {
            entries: self.entries.clone(),
            lineage: next_journal_lineage(),
        }
    }
}

impl PartialEq for Journal {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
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
            failed: None,
        });
    }

    /// Appends a failed command and its error message to the journal.
    pub fn push_error(
        &mut self,
        command: impl Into<String>,
        args: Vec<Value>,
        error: impl Into<String>,
    ) {
        let msg = error.into();
        self.entries.push(JournalEntry {
            command: command.into(),
            args,
            result: Value::nil(),
            failed: Some(Value::text(msg.as_str())),
            error: Some(msg),
        });
    }

    /// Appends a failed command and its typed failure [`Value`] to the journal.
    pub fn push_failed(&mut self, command: impl Into<String>, args: Vec<Value>, value: Value) {
        let error = match &value {
            Value::Text(s) => Some(s.to_string()),
            _ => None,
        };
        self.entries.push(JournalEntry {
            command: command.into(),
            args,
            result: Value::nil(),
            error,
            failed: Some(value),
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

    pub(crate) fn lineage(&self) -> u64 {
        self.lineage
    }

    pub(crate) fn extend_from_slice(&mut self, slice: &[JournalEntry]) {
        self.entries.extend_from_slice(slice);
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
#[non_exhaustive]
pub enum StepResult {
    Done(Value),
    Command {
        index: usize,
        command: Command,
    },
    #[cfg(feature = "pipe")]
    Pipe {
        index: usize,
        terminal: PipeTerminal,
    },
}

/// An IO command paired with its journal step index in a batch frontier.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexedCommand {
    pub index: usize,
    pub command: Command,
}

/// A stream terminal paired with its journal step index in a batch frontier.
#[cfg(feature = "pipe")]
#[derive(Clone, Debug, PartialEq)]
pub struct IndexedPipe {
    pub index: usize,
    pub terminal: PipeTerminal,
}

/// Outcome of a [`crate::CompiledFn::step_batch`] call.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum BatchStepResult {
    Done(Value),
    Commands(Vec<IndexedCommand>),
    #[cfg(feature = "pipe")]
    Pipes(Vec<IndexedPipe>),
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
pub(crate) struct CachedSnapshot {
    pub(crate) chunks_digest: i64,
    pub(crate) args: Vec<Value>,
    pub(crate) journal: Journal,
    pub(crate) journal_lineage: Option<u64>,
    pub(crate) frames: Vec<CallFrame>,
    pub(crate) stack: Vec<Value>,
    pub(crate) pending_name: Arc<str>,
    pub(crate) pending_args: Vec<Value>,
    #[cfg(feature = "pipe")]
    pub(crate) pending_pipe: Option<PipeTerminal>,
}

/// In-memory continuation cache for [`crate::CompiledFn::step_cached`].
///
/// Holds the suspended VM frame stack at the last emitted IO command so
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

    /// Restores a continuation cache snapshot previously serialized by [`IoCache::to_text`]
    /// under custom [`crate::SourceLimits`].
    pub fn from_text_with(
        text: &str,
        limits: crate::syntax::SourceLimits,
    ) -> Result<Self, crate::ArtifactError> {
        crate::artifact::cache_from_text(text, limits)
    }
}

pub(crate) fn drive_step(
    program: &Program,
    args: Vec<Value>,
    ret_optional: bool,
    has_io: bool,
    journal: &Journal,
    limits: &ChainLimits<'_>,
) -> StepOutcome {
    let mut cache = IoCache::new();
    drive_step_cached(
        program,
        args,
        ret_optional,
        has_io,
        journal,
        &mut cache,
        limits,
    )
}

pub(crate) fn drive_step_cached(
    program: &Program,
    args: Vec<Value>,
    ret_optional: bool,
    has_io: bool,
    journal: &Journal,
    cache: &mut IoCache,
    limits: &ChainLimits<'_>,
) -> StepOutcome {
    let start = limits.fuel_spent;
    let mut m = Machine::with_used(program, &limits.limits, start);
    if has_io {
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
    let result = if !has_io {
        match m.call_top(args) {
            Ok(val) => finish_pure(val, ret_optional, journal),
            Err(stop) => Err(map_stop(stop)),
        }
    } else {
        let initial = m.call_top_step(args.clone());
        drive_vm_steps(
            &mut m,
            program,
            &args,
            initial,
            0,
            ret_optional,
            journal,
            Journal::new(),
            cache,
            limits.max_steps,
        )
    };
    let fuel_used = m.used.saturating_sub(start);
    m.release_all();
    StepOutcome { result, fuel_used }
}

pub(crate) fn drive_step_batch(
    program: &Program,
    args: Vec<Value>,
    ret_optional: bool,
    has_io: bool,
    journal: &Journal,
    limits: &ChainLimits<'_>,
) -> BatchStepOutcome {
    let outcome = drive_step(program, args, ret_optional, has_io, journal, limits);
    let result = outcome.result.map(|r| match r {
        StepResult::Done(v) => BatchStepResult::Done(v),
        StepResult::Command { index, command } => {
            BatchStepResult::Commands(vec![IndexedCommand { index, command }])
        }
        #[cfg(feature = "pipe")]
        StepResult::Pipe { index, terminal } => {
            BatchStepResult::Pipes(vec![IndexedPipe { index, terminal }])
        }
    });
    BatchStepOutcome {
        result,
        fuel_used: outcome.fuel_used,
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
    let prefix_matches = snap.journal_lineage == Some(journal.lineage())
        || journal.entries()[..prev_len] == snap.journal.entries()[..];
    if snap.chunks_digest != program.chunks_digest
        || snap.args != args
        || journal.len() < prev_len
        || !prefix_matches
    {
        return None;
    }
    let Some(entry) = journal.entries().get(prev_len) else {
        #[cfg(feature = "pipe")]
        if let Some(terminal) = snap.pending_pipe.clone() {
            cache.snapshot = Some(snap);
            return Some(Ok(StepResult::Pipe {
                index: prev_len,
                terminal,
            }));
        }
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
    if let Err(stop) = m.charge_suspended_frames(&snap.frames) {
        return Some(Err(map_stop(stop)));
    }
    let replayed = {
        #[cfg(feature = "pipe")]
        if let Some(terminal) = &snap.pending_pipe {
            let jcmd = Command {
                name: snap.pending_name.to_string(),
                args: snap.pending_args.clone(),
            };
            replay_pipe_entry(m, prev_len, terminal, &jcmd, entry)
        } else {
            replay_entry(
                m,
                program,
                prev_len,
                &snap.pending_name,
                &snap.pending_args,
                entry,
            )
        }
        #[cfg(not(feature = "pipe"))]
        replay_entry(
            m,
            program,
            prev_len,
            &snap.pending_name,
            &snap.pending_args,
            entry,
        )
    };
    let next_step = match replayed {
        Ok(Ok(val)) => m.resume_frames_step(snap.frames, snap.stack, val),
        Ok(Err(fail_val)) => m.resume_frames_fail(snap.frames, snap.stack, fail_val),
        Err(e) => {
            m.release_suspended_frames(&snap.frames);
            return Some(Err(e));
        }
    };
    Some(drive_vm_steps(
        m,
        program,
        args,
        next_step,
        prev_len + 1,
        ret_optional,
        journal,
        snap.journal,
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
        Stop::Failed(val) => CallError::Failed(val),
        Stop::Body(reason, pos, source) => CallError::Body {
            reason,
            pos,
            source: source.map(|s| s.to_string()),
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn drive_vm_steps(
    m: &mut Machine<'_, '_>,
    program: &Program,
    args: &[Value],
    mut step_res: Result<VmStep, Stop>,
    mut cmd_index: usize,
    ret_optional: bool,
    journal: &Journal,
    mut snap_journal: Journal,
    cache: &mut IoCache,
    max_steps: usize,
) -> Result<StepResult, CallError> {
    loop {
        match step_res.map_err(map_stop)? {
            VmStep::Done(v) => {
                if cmd_index < journal.len() {
                    return Err(CallError::Journal {
                        index: cmd_index,
                        reason: "journal has extra entries after function completed".to_string(),
                    });
                }
                return Ok(StepResult::Done(wrap_optional(v, ret_optional)));
            }
            VmStep::Suspend {
                pending,
                frames,
                stack,
                ..
            } => {
                if cmd_index >= max_steps {
                    m.release_suspended_frames(&frames);
                    return Err(CallError::Steps);
                }
                match pending {
                    PendingIo::Command {
                        name,
                        args: cmd_args,
                    } => {
                        let Some(entry) = journal.entries().get(cmd_index) else {
                            let have = snap_journal.len();
                            if cmd_index > have {
                                snap_journal.extend_from_slice(&journal.entries()[have..cmd_index]);
                            }
                            cache.snapshot = Some(CachedSnapshot {
                                chunks_digest: program.chunks_digest,
                                args: args.to_vec(),
                                journal: snap_journal,
                                journal_lineage: Some(journal.lineage()),
                                frames,
                                stack,
                                pending_name: Arc::clone(&name),
                                pending_args: cmd_args.clone(),
                                #[cfg(feature = "pipe")]
                                pending_pipe: None,
                            });
                            return Ok(StepResult::Command {
                                index: cmd_index,
                                command: Command {
                                    name: name.to_string(),
                                    args: cmd_args,
                                },
                            });
                        };
                        match replay_entry(m, program, cmd_index, &name, &cmd_args, entry) {
                            Ok(Ok(val)) => {
                                cmd_index += 1;
                                step_res = m.resume_frames_step(frames, stack, val);
                            }
                            Ok(Err(fail_val)) => {
                                cmd_index += 1;
                                step_res = m.resume_frames_fail(frames, stack, fail_val);
                            }
                            Err(e) => {
                                m.release_suspended_frames(&frames);
                                return Err(e);
                            }
                        }
                    }
                    #[cfg(feature = "pipe")]
                    PendingIo::Pipe(terminal) => {
                        let jcmd = terminal.to_journal_command();
                        let Some(entry) = journal.entries().get(cmd_index) else {
                            let have = snap_journal.len();
                            if cmd_index > have {
                                snap_journal.extend_from_slice(&journal.entries()[have..cmd_index]);
                            }
                            cache.snapshot = Some(CachedSnapshot {
                                chunks_digest: program.chunks_digest,
                                args: args.to_vec(),
                                journal: snap_journal,
                                journal_lineage: Some(journal.lineage()),
                                frames,
                                stack,
                                pending_name: Arc::from(jcmd.name.as_str()),
                                pending_args: jcmd.args,
                                pending_pipe: Some(terminal.clone()),
                            });
                            return Ok(StepResult::Pipe {
                                index: cmd_index,
                                terminal,
                            });
                        };
                        match replay_pipe_entry(m, cmd_index, &terminal, &jcmd, entry) {
                            Ok(Ok(val)) => {
                                cmd_index += 1;
                                step_res = m.resume_frames_step(frames, stack, val);
                            }
                            Ok(Err(fail_val)) => {
                                cmd_index += 1;
                                step_res = m.resume_frames_fail(frames, stack, fail_val);
                            }
                            Err(e) => {
                                m.release_suspended_frames(&frames);
                                return Err(e);
                            }
                        }
                    }
                }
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
) -> Result<Result<Value, Value>, CallError> {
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
    if let Some(fail_val) = &entry.failed {
        m.alloc(fail_val.heap_bytes()).map_err(map_stop)?;
        return Ok(Err(fail_val.clone()));
    }
    if let Some(err_msg) = &entry.error {
        m.alloc(err_msg.len()).map_err(map_stop)?;
        return Ok(Err(Value::Text(Arc::from(err_msg.as_str()))));
    }
    if !sig.ret.matches_value(&entry.result) {
        return Err(CallError::ResultType {
            index,
            command: entry.command.clone(),
        });
    }
    m.alloc(entry.result.heap_bytes()).map_err(map_stop)?;
    Ok(Ok(entry.result.clone()))
}

#[cfg(feature = "pipe")]
fn replay_pipe_entry(
    m: &mut Machine<'_, '_>,
    index: usize,
    terminal: &PipeTerminal,
    jcmd: &Command,
    entry: &JournalEntry,
) -> Result<Result<Value, Value>, CallError> {
    if entry.command != jcmd.name {
        return Err(CallError::Journal {
            index,
            reason: format!(
                "expected command `{}`, journal recorded `{}`",
                jcmd.name, entry.command
            ),
        });
    }
    if entry.args != jcmd.args {
        return Err(CallError::Journal {
            index,
            reason: format!("command `{}` arguments diverged from journal", jcmd.name),
        });
    }
    if let Some(fail_val) = &entry.failed {
        m.alloc(fail_val.heap_bytes()).map_err(map_stop)?;
        return Ok(Err(fail_val.clone()));
    }
    if let Some(err_msg) = &entry.error {
        m.alloc(err_msg.len()).map_err(map_stop)?;
        return Ok(Err(Value::Text(Arc::from(err_msg.as_str()))));
    }
    if !terminal.matches_result(&entry.result) {
        return Err(CallError::ResultType {
            index,
            command: entry.command.clone(),
        });
    }
    m.alloc(entry.result.heap_bytes()).map_err(map_stop)?;
    Ok(Ok(entry.result.clone()))
}

#[cfg(feature = "pipe")]
pub(crate) fn drive_step_func(
    program: &Program,
    func: &Func,
    args: Vec<Value>,
    journal: &Journal,
    limits: &ChainLimits<'_>,
) -> StepOutcome {
    let start = limits.fuel_spent;
    let mut m = Machine::with_used(program, &limits.limits, start);
    let mut cache = IoCache::new();
    let initial = m.apply_step(&Value::Func(func.clone()), args.clone(), Pos::default());
    let result = drive_vm_steps(
        &mut m,
        program,
        &args,
        initial,
        0,
        false,
        journal,
        Journal::new(),
        &mut cache,
        limits.max_steps,
    );
    let fuel_used = m.used.saturating_sub(start);
    m.release_all();
    StepOutcome { result, fuel_used }
}

#[cfg(feature = "pipe")]
fn encode_journal_value(v: &Value) -> Value {
    match v {
        Value::Int(_)
        | Value::Float(_)
        | Value::Bool(_)
        | Value::Text(_)
        | Value::Char(_)
        | Value::Unit
        | Value::Set(_) => v.clone(),
        Value::List(l) => Value::list(l.as_slice().iter().map(encode_journal_value).collect()),
        Value::Tuple(items) => Value::tuple(items.iter().map(encode_journal_value).collect()),
        Value::Map(m) => {
            let mut out = imbl::OrdMap::new();
            for (k, val) in m.iter() {
                out.insert(k.clone(), encode_journal_value(val));
            }
            Value::Map(out)
        }
        Value::Record(r) => {
            let mut out = std::collections::BTreeMap::new();
            for (k, val) in r.iter() {
                out.insert(Arc::clone(k), encode_journal_value(val));
            }
            Value::Record(Arc::new(out))
        }
        Value::Option(None) => Value::nil(),
        Value::Option(Some(inner)) => Value::some(encode_journal_value(inner)),
        Value::Variant(variant) => Value::variant(
            Arc::clone(&variant.enum_name),
            Arc::clone(&variant.tag),
            variant.payload.as_ref().map(encode_journal_value),
        ),
        Value::Func(f) => encode_journal_func(f),
        Value::Pipe(p) => encode_journal_pipe(&p.0),
    }
}

#[cfg(feature = "pipe")]
fn encode_journal_func(f: &Func) -> Value {
    match &f.0 {
        Callable::Closure { chunk_id, captures } => Value::tuple(vec![
            Value::text("closure"),
            Value::Int(i64::from(*chunk_id)),
            Value::list(captures.iter().map(encode_journal_value).collect()),
        ]),
        Callable::Builtin(b) => Value::tuple(vec![Value::text("builtin"), Value::text(b.name())]),
        Callable::Command(name) => {
            Value::tuple(vec![Value::text("command"), Value::Text(name.clone())])
        }
        Callable::PipeSource(name) => {
            Value::tuple(vec![Value::text("pipe_source"), Value::Text(name.clone())])
        }
    }
}

#[cfg(feature = "pipe")]
fn encode_journal_pipe(p: &PipeVal) -> Value {
    let nodes = crate::artifact::pipe_node_table(p);
    let root = journal_node_index(nodes.len() - 1);
    let nodes = nodes.iter().map(encode_journal_pipe_node).collect();
    Value::tuple(vec![Value::text("pipes"), Value::list(nodes), root])
}

#[cfg(feature = "pipe")]
fn journal_node_index(index: usize) -> Value {
    Value::Int(i64::try_from(index).unwrap_or(i64::MAX))
}

#[cfg(feature = "pipe")]
fn encode_journal_pipe_node(node: &PipeNode<'_>) -> Value {
    let (tag, from, stages) = match node {
        PipeNode::Chain {
            head,
            inputs,
            stages,
        } if stages.is_empty() => return encode_journal_pipe_head(head, inputs),
        PipeNode::Chain {
            head,
            inputs,
            stages,
        } => ("chain", encode_journal_pipe_head(head, inputs), stages),
        PipeNode::Extend { base, stages } => ("extend", journal_node_index(*base), stages),
    };
    let stages = stages
        .iter()
        .map(|stage| {
            let args = stage.args();
            let args = args.as_slice();
            let mut items = Vec::with_capacity(1 + args.len().max(1));
            items.push(Value::text(stage.tag()));
            if args.is_empty() {
                items.push(Value::nil());
            } else {
                for arg in args {
                    items.push(encode_journal_stage_arg(*arg));
                }
            }
            Value::tuple(items)
        })
        .collect();
    Value::tuple(vec![Value::text(tag), from, Value::list(stages)])
}

#[cfg(feature = "pipe")]
fn encode_journal_pipe_head(head: &PipeHead, inputs: &[usize]) -> Value {
    let input = |index: &usize| journal_node_index(*index);
    match head {
        PipeHead::FromList(l) => Value::tuple(vec![
            Value::text("from_list"),
            Value::list(l.as_slice().iter().map(encode_journal_value).collect()),
        ]),
        PipeHead::Empty => Value::tuple(vec![Value::text("empty"), Value::nil()]),
        PipeHead::Once(v) => Value::tuple(vec![Value::text("once"), encode_journal_value(v)]),
        PipeHead::Iterate { init, step } => Value::tuple(vec![
            Value::text("iterate"),
            encode_journal_value(init),
            encode_journal_func(step),
        ]),
        PipeHead::Unfold { seed, step } => Value::tuple(vec![
            Value::text("unfold"),
            encode_journal_value(seed),
            encode_journal_func(step),
        ]),
        PipeHead::Source { name, args } => Value::tuple(vec![
            Value::text("source"),
            Value::Text(name.clone()),
            Value::list(args.iter().map(encode_journal_value).collect()),
        ]),
        PipeHead::Merge(_) => Value::tuple(vec![
            Value::text("merge"),
            Value::list(inputs.iter().map(input).collect()),
        ]),
        PipeHead::Zip(..) => {
            let mut items = vec![Value::text("zip")];
            items.extend(inputs.iter().map(input));
            Value::tuple(items)
        }
    }
}

#[cfg(feature = "pipe")]
fn encode_journal_stage_arg(arg: StageArg<'_>) -> Value {
    match arg {
        StageArg::Func(f) => encode_journal_func(f),
        StageArg::Value(v) => encode_journal_value(v),
        StageArg::Int(n) => Value::Int(n),
    }
}

#[cfg(feature = "pipe")]
fn is_pure_data_value(v: &Value) -> bool {
    match v {
        Value::Int(_)
        | Value::Float(_)
        | Value::Bool(_)
        | Value::Text(_)
        | Value::Char(_)
        | Value::Unit
        | Value::Set(_)
        | Value::Option(None) => true,
        Value::Option(Some(inner)) => is_pure_data_value(inner),
        Value::List(l) => l.as_slice().iter().all(is_pure_data_value),
        Value::Tuple(items) => items.len() >= 2 && items.iter().all(is_pure_data_value),
        Value::Map(m) => m.values().all(is_pure_data_value),
        Value::Record(r) => !r.is_empty() && r.values().all(is_pure_data_value),
        Value::Variant(variant) => {
            !variant.enum_name.is_empty()
                && !variant.tag.is_empty()
                && variant.payload.as_ref().is_none_or(is_pure_data_value)
        }
        Value::Func(_) | Value::Pipe(_) => false,
    }
}

#[cfg(feature = "pipe")]
fn matches_init_shape(init: &Value, v: &Value) -> bool {
    if !is_pure_data_value(v) {
        return false;
    }
    match (init, v) {
        (Value::Int(_), Value::Int(_))
        | (Value::Float(_), Value::Float(_))
        | (Value::Bool(_), Value::Bool(_))
        | (Value::Text(_), Value::Text(_))
        | (Value::Char(_), Value::Char(_))
        | (Value::Unit, Value::Unit)
        | (Value::List(_), Value::List(_))
        | (Value::Map(_), Value::Map(_))
        | (Value::Set(_), Value::Set(_))
        | (Value::Option(_), Value::Option(_)) => true,
        (Value::Tuple(a), Value::Tuple(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(ia, ib)| matches_init_shape(ia, ib))
        }
        (Value::Record(a), Value::Record(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|((ka, va), (kb, vb))| ka == kb && matches_init_shape(va, vb))
        }
        (Value::Variant(a), Value::Variant(b)) => a.enum_name == b.enum_name,
        _ => false,
    }
}

#[cfg(feature = "pipe")]
impl PipeTerminal {
    /// Converts this stream terminal AST into a deterministic [`Command`]
    /// descriptor suitable for recording and verifying a single terminal entry
    /// in [`Journal`].
    pub fn to_journal_command(&self) -> Command {
        match self {
            PipeTerminal::Fold { pipe, init, step } => Command {
                name: "pipe/fold".to_string(),
                args: vec![
                    encode_journal_pipe(pipe),
                    encode_journal_value(init),
                    encode_journal_func(step),
                ],
            },
            PipeTerminal::Collect(pipe) => Command {
                name: "pipe/collect".to_string(),
                args: vec![encode_journal_pipe(pipe)],
            },
            PipeTerminal::First(pipe) => Command {
                name: "pipe/first".to_string(),
                args: vec![encode_journal_pipe(pipe)],
            },
            PipeTerminal::Count(pipe) => Command {
                name: "pipe/count".to_string(),
                args: vec![encode_journal_pipe(pipe)],
            },
            PipeTerminal::ForEach { pipe, action } => Command {
                name: "pipe/for_each".to_string(),
                args: vec![encode_journal_pipe(pipe), encode_journal_func(action)],
            },
        }
    }

    pub(crate) fn matches_result(&self, result: &Value) -> bool {
        match self {
            PipeTerminal::Fold { init, .. } => matches_init_shape(init, result),
            PipeTerminal::Collect(_) => {
                matches!(result, Value::List(_)) && is_pure_data_value(result)
            }
            PipeTerminal::First(_) => {
                matches!(result, Value::Option(_)) && is_pure_data_value(result)
            }
            PipeTerminal::Count(_) | PipeTerminal::ForEach { .. } => {
                matches!(result, Value::Int(_))
            }
        }
    }
}

#[cfg(test)]
mod command_enum_tests {
    use super::*;

    #[test]
    fn given_command_type_enum_type_when_inspected_and_matched_then_wraps_scalar_boundary_enum() {
        let variants = BTreeMap::from([
            ("Pending".to_string(), None),
            ("Done".to_string(), Some(BoundaryType::Int)),
        ]);
        let cmd_ty = CommandType::enum_type("Status", variants.clone());
        assert_eq!(
            cmd_ty,
            CommandType::Scalar(BoundaryType::Enum {
                name: "Status".to_string(),
                variants,
            })
        );

        let pending = Value::variant("Status", "Pending", None);
        let done = Value::variant("Status", "Done", Some(Value::Int(42)));
        let wrong = Value::variant("Status", "Done", Some(Value::text("no")));

        assert!(cmd_ty.matches_value(&pending));
        assert!(cmd_ty.matches_value(&done));
        assert!(!cmd_ty.matches_value(&wrong));

        let open_cmd = CommandType::open_record(BTreeMap::from([(
            "id".to_string(),
            CommandType::Scalar(BoundaryType::Int),
        )]));
        let rec_ok = Value::record(BTreeMap::from([
            (Arc::from("id"), Value::Int(1)),
            (Arc::from("status"), done),
        ]));
        let rec_bad = Value::record(BTreeMap::from([
            (Arc::from("id"), Value::Int(1)),
            (
                Arc::from("status"),
                Value::variant("Status", "Bad", Some(Value::Char('x'))),
            ),
        ]));
        assert!(open_cmd.matches_value(&rec_ok));
        assert!(!open_cmd.matches_value(&rec_bad));
    }
}
