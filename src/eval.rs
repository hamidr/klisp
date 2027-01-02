use crate::ast::Pos;
use crate::budget::{Limits, CANCEL_POLL_STEPS};
use crate::builtins::{builtin_args_need_forcing, first_lazy_strict_arg, Builtin};
use crate::bytecode::{compile_functions, Chunk, ChunkSet, Op, PatRule, PatRuleNode};
use crate::ir::{IrArena, LambdaId};
use crate::traverse::{Event, Traversal};
use crate::typer::{EffectfulLambdas, ExprDynSchemas, RecoverPatTypes};
use crate::value::{
    Callable, Captures, Func, Key, LazyState, LazyVal, ListVal, Pipe, PipeHead, PipeStage, PipeVal,
    RecordVal, Value,
};
use imbl::{OrdMap, OrdSet};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;

fn empty_captures() -> Captures {
    Captures::empty()
}

struct VmScratch {
    frames: Vec<CallFrame>,
    stack: Vec<Value>,
    locals: Vec<Value>,
}

impl VmScratch {
    fn new() -> Self {
        VmScratch {
            frames: Vec::new(),
            stack: Vec::new(),
            locals: Vec::new(),
        }
    }
}

thread_local! {
    static VM_SCRATCH: RefCell<VmScratch> = RefCell::new(VmScratch::new());
}

const MAX_SCRATCH_CAP: usize = 64;
const MAX_LOCALS_POOL: usize = 32;

pub(crate) struct ScratchGuard {
    frames: Vec<CallFrame>,
    stack: Vec<Value>,
    locals: Vec<Value>,
}

impl ScratchGuard {
    pub(crate) fn take() -> Self {
        VM_SCRATCH
            .try_with(|cell| {
                if let Ok(mut s) = cell.try_borrow_mut() {
                    ScratchGuard {
                        frames: std::mem::take(&mut s.frames),
                        stack: std::mem::take(&mut s.stack),
                        locals: std::mem::take(&mut s.locals),
                    }
                } else {
                    ScratchGuard {
                        frames: Vec::new(),
                        stack: Vec::new(),
                        locals: Vec::new(),
                    }
                }
            })
            .unwrap_or_else(|_| ScratchGuard {
                frames: Vec::new(),
                stack: Vec::new(),
                locals: Vec::new(),
            })
    }

    pub(crate) fn clear(&mut self) {
        self.frames.clear();
        self.stack.clear();
        self.locals.clear();
    }
}

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        self.frames.clear();
        self.stack.clear();
        self.locals.clear();
        if self.frames.capacity() > MAX_SCRATCH_CAP {
            self.frames = Vec::new();
        }
        if self.stack.capacity() > MAX_SCRATCH_CAP {
            self.stack = Vec::new();
        }
        if self.locals.capacity() > MAX_SCRATCH_CAP {
            self.locals = Vec::new();
        }
        let _ = VM_SCRATCH.try_with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                if s.frames.capacity() < self.frames.capacity() {
                    s.frames = std::mem::take(&mut self.frames);
                }
                if s.stack.capacity() < self.stack.capacity() {
                    s.stack = std::mem::take(&mut self.stack);
                }
                if s.locals.capacity() < self.locals.capacity() {
                    s.locals = std::mem::take(&mut self.locals);
                }
            }
        });
    }
}

#[derive(Debug)]
pub(crate) enum Stop {
    Fuel,
    Cancelled,
    Memory,
    Failed(Value),
    Body(String, Pos, Option<Arc<str>>),
}

pub(crate) fn body_error<T>(msg: impl Into<String>, pos: Pos) -> Result<T, Stop> {
    Err(Stop::Body(msg.into(), pos, None))
}

pub(crate) struct Program {
    pub(crate) name: Arc<str>,
    pub(crate) commands: Arc<Vec<crate::io::CommandSig>>,
    pub(crate) specialized_commands: Arc<Vec<String>>,
    pub(crate) pipe_sources: Arc<Vec<crate::io::CommandSig>>,
    pub(crate) host_pure_fns: Arc<Vec<crate::io::CommandSig>>,
    pub(crate) host_pure_handlers: Arc<Vec<Arc<dyn crate::host_pure::HostPureFn>>>,
    pub(crate) opaque_types: Arc<Vec<crate::OpaqueTypeSpec>>,
    pub(crate) dyn_schemas: Arc<Vec<crate::decode::DynSchema>>,
    pub(crate) opaque_codecs: Arc<Vec<String>>,
    pub(crate) opaque_codec_handlers: Arc<Vec<Arc<dyn crate::decode::HostDynCodec>>>,
    pub(crate) externs: Arc<Vec<(String, crate::Signature)>>,
    pub(crate) chunks: Arc<ChunkSet>,
    pub(crate) chunks_digest: std::sync::atomic::AtomicI64,
    pub(crate) entry_chunk: u32,
}

impl std::fmt::Debug for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Program")
            .field("name", &self.name)
            .field("commands", &self.commands)
            .field("specialized_commands", &self.specialized_commands)
            .field("pipe_sources", &self.pipe_sources)
            .field("host_pure_fns", &self.host_pure_fns)
            .field("host_pure_handlers_len", &self.host_pure_handlers.len())
            .field("opaque_types", &self.opaque_types)
            .field("dyn_schemas", &self.dyn_schemas)
            .field("opaque_codecs", &self.opaque_codecs)
            .field(
                "opaque_codec_handlers_len",
                &self.opaque_codec_handlers.len(),
            )
            .field("externs_len", &self.externs.len())
            .field("chunks", &self.chunks)
            .field("chunks_digest", &self.chunks_digest)
            .field("entry_chunk", &self.entry_chunk)
            .finish()
    }
}

impl Program {
    pub(crate) fn chunks_digest(&self) -> i64 {
        let cached = self
            .chunks_digest
            .load(std::sync::atomic::Ordering::Relaxed);
        if cached >= 0 {
            return cached;
        }
        let d = crate::artifact::chunks_digest(&self.chunks);
        self.chunks_digest
            .store(d, std::sync::atomic::Ordering::Relaxed);
        d
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_single(
        name: Arc<str>,
        ir: &IrArena,
        root: LambdaId,
        recover_pat_types: &RecoverPatTypes,
        effectful_lambdas: &EffectfulLambdas,
        expr_dyn_schemas: &ExprDynSchemas,
        commands: impl Into<Arc<Vec<crate::io::CommandSig>>>,
        specialized_commands: impl Into<Arc<Vec<String>>>,
        pipe_sources: impl Into<Arc<Vec<crate::io::CommandSig>>>,
        host_pure_fns: impl Into<Arc<Vec<crate::io::CommandSig>>>,
        host_pure_handlers: impl Into<Arc<Vec<Arc<dyn crate::host_pure::HostPureFn>>>>,
        externs: impl Into<Arc<Vec<(String, crate::Signature)>>>,
    ) -> Result<Self, crate::Diagnostic> {
        let commands = commands.into();
        let specialized_commands = specialized_commands.into();
        let pipe_sources = pipe_sources.into();
        let host_pure_fns = host_pure_fns.into();
        let host_pure_handlers = host_pure_handlers.into();
        let externs = externs.into();
        let defs = [(Arc::clone(&name), root)];
        let chunks = compile_functions(
            ir,
            &defs,
            recover_pat_types,
            effectful_lambdas,
            expr_dyn_schemas,
            &commands,
            &specialized_commands,
            &pipe_sources,
            &host_pure_fns,
            &externs,
        )?;
        Ok(Program {
            name,
            commands,
            specialized_commands,
            pipe_sources,
            host_pure_fns,
            host_pure_handlers,
            opaque_types: Arc::new(Vec::new()),
            dyn_schemas: Arc::new(Vec::new()),
            opaque_codecs: Arc::new(Vec::new()),
            opaque_codec_handlers: Arc::new(Vec::new()),
            externs,
            chunks: Arc::new(ChunkSet::new(chunks)),
            chunks_digest: std::sync::atomic::AtomicI64::new(-1),
            entry_chunk: 0,
        })
    }

    pub(crate) fn from_bytecode(
        name: Arc<str>,
        chunks: Arc<ChunkSet>,
        entry_chunk: u32,
        commands: impl Into<Arc<Vec<crate::io::CommandSig>>>,
        pipe_sources: impl Into<Arc<Vec<crate::io::CommandSig>>>,
    ) -> Self {
        Program {
            name,
            commands: commands.into(),
            specialized_commands: Arc::new(Vec::new()),
            pipe_sources: pipe_sources.into(),
            host_pure_fns: Arc::new(Vec::new()),
            host_pure_handlers: Arc::new(Vec::new()),
            opaque_types: Arc::new(Vec::new()),
            dyn_schemas: Arc::new(Vec::new()),
            opaque_codecs: Arc::new(Vec::new()),
            opaque_codec_handlers: Arc::new(Vec::new()),
            externs: Arc::new(Vec::new()),
            chunks,
            chunks_digest: std::sync::atomic::AtomicI64::new(-1),
            entry_chunk,
        }
    }

    pub(crate) fn with_host_pure(
        mut self,
        host_pure_fns: impl Into<Arc<Vec<crate::io::CommandSig>>>,
        host_pure_handlers: impl Into<Arc<Vec<Arc<dyn crate::host_pure::HostPureFn>>>>,
    ) -> Self {
        self.host_pure_fns = host_pure_fns.into();
        self.host_pure_handlers = host_pure_handlers.into();
        self
    }

    pub(crate) fn with_specialized_commands(
        mut self,
        specialized_commands: impl Into<Arc<Vec<String>>>,
    ) -> Self {
        self.specialized_commands = specialized_commands.into();
        self
    }

    pub(crate) fn with_opaque_types(
        mut self,
        opaque_types: impl Into<Arc<Vec<crate::OpaqueTypeSpec>>>,
    ) -> Self {
        self.opaque_types = opaque_types.into();
        self
    }

    pub(crate) fn with_dyn_codecs(
        mut self,
        dyn_schemas: impl Into<Arc<Vec<crate::decode::DynSchema>>>,
        opaque_codecs: impl Into<Arc<Vec<String>>>,
        opaque_codec_handlers: impl Into<Arc<Vec<Arc<dyn crate::decode::HostDynCodec>>>>,
    ) -> Self {
        self.dyn_schemas = dyn_schemas.into();
        self.opaque_codecs = opaque_codecs.into();
        self.opaque_codec_handlers = opaque_codec_handlers.into();
        self
    }

    pub(crate) fn with_externs(
        mut self,
        externs: impl Into<Arc<Vec<(String, crate::Signature)>>>,
    ) -> Self {
        self.externs = externs.into();
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FinallyPending {
    Return(Value),
    Fail(Value),
    TryNil,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum HandlerFrame {
    Recover {
        handler_pc: usize,
        stack_len: usize,
    },
    Finally {
        cleanup_pc: usize,
        stack_len: usize,
    },
    FinallyRunning {
        pending: FinallyPending,
        stack_len: usize,
    },
    With {
        handlers: Vec<(Arc<str>, Value)>,
    },
}

#[derive(Debug)]
pub(crate) struct ActiveThunk {
    pub(crate) lazy: LazyVal,
    pub(crate) active: bool,
}

impl ActiveThunk {
    pub(crate) fn new(lazy: LazyVal) -> Self {
        Self { lazy, active: true }
    }

    pub(crate) fn finish(&mut self, value: Value) {
        self.active = false;
        let mut guard = self.lazy.0.lock().unwrap_or_else(|e| e.into_inner());
        *guard = LazyState::Evaluated(value);
    }

    pub(crate) fn rollback(&mut self) {
        if self.active {
            self.active = false;
            let mut guard = self.lazy.0.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*guard, LazyState::Evaluating(_)) {
                if let LazyState::Evaluating(func) =
                    std::mem::replace(&mut *guard, LazyState::Evaluated(Value::Unit))
                {
                    *guard = LazyState::Unevaluated(func);
                }
            }
        }
    }
}

impl Clone for ActiveThunk {
    fn clone(&self) -> Self {
        Self {
            lazy: self.lazy.clone(),
            active: false,
        }
    }
}

impl PartialEq for ActiveThunk {
    fn eq(&self, other: &Self) -> bool {
        self.lazy == other.lazy && self.active == other.active
    }
}

impl Drop for ActiveThunk {
    fn drop(&mut self) {
        self.rollback();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ForceTarget {
    Push,
    ReplaceSlot(usize),
    Discard,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EqPending {
    None,
    Left(Value),
    Right(Value),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PipeRebuild {
    FromList(usize),
    Once,
    Iterate(Func),
    Unfold(Func),
    Source { name: Arc<str>, argc: usize },
    Merge(usize),
    Zip,
    StageScan(Func),
    StagePassthrough(PipeStage),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DeepTask {
    Visit(Value),
    BuildList(usize),
    BuildTuple(usize),
    BuildMap(Vec<Key>),
    BuildRecord(Vec<Arc<str>>),
    BuildOptionSome,
    BuildResultOk,
    BuildResultErr,
    BuildVariant { enum_name: Arc<str>, tag: Arc<str> },
    BuildPipe { steps: Vec<PipeRebuild> },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct HandlerStack(Option<Box<Vec<HandlerFrame>>>);

impl HandlerStack {
    #[inline]
    pub(crate) const fn new() -> Self {
        HandlerStack(None)
    }

    pub(crate) fn from_vec(v: Vec<HandlerFrame>) -> Self {
        if v.is_empty() {
            HandlerStack(None)
        } else {
            HandlerStack(Some(Box::new(v)))
        }
    }

    #[inline]
    pub(crate) fn push(&mut self, frame: HandlerFrame) {
        self.0
            .get_or_insert_with(|| Box::new(Vec::new()))
            .push(frame);
    }

    #[inline]
    pub(crate) fn pop(&mut self) -> Option<HandlerFrame> {
        self.0.as_mut().and_then(|v| v.pop())
    }

    #[inline]
    pub(crate) fn as_slice(&self) -> &[HandlerFrame] {
        self.0.as_deref().map_or(&[], Vec::as_slice)
    }
}

impl std::ops::Deref for HandlerStack {
    type Target = [HandlerFrame];

    #[inline]
    fn deref(&self) -> &[HandlerFrame] {
        self.as_slice()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MapLoopFrame {
    pub(crate) func: Value,
    pub(crate) items: crate::value::ListVal,
    pub(crate) index: usize,
    pub(crate) out: Vec<Value>,
    pub(crate) pos: Pos,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FilterLoopFrame {
    pub(crate) func: Value,
    pub(crate) items: crate::value::ListVal,
    pub(crate) index: usize,
    pub(crate) out: Vec<Value>,
    pub(crate) pending: Option<Value>,
    pub(crate) pos: Pos,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FoldLoopFrame {
    pub(crate) func: Value,
    pub(crate) items: crate::value::ListVal,
    pub(crate) index: usize,
    pub(crate) pos: Pos,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UpdateMapFrame {
    pub(crate) map: OrdMap<Key, Value>,
    pub(crate) key: Key,
    pub(crate) pending: Option<(Value, Value)>,
    pub(crate) pos: Pos,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UpdateRecordFrame {
    pub(crate) record: RecordVal,
    pub(crate) field: Arc<str>,
    pub(crate) pending: Option<(Value, Value)>,
    pub(crate) pos: Pos,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EqLoopFrame {
    pub(crate) negate: bool,
    pub(crate) top_level: bool,
    pub(crate) pairs: Vec<(Value, Value)>,
    pub(crate) pending: EqPending,
    pub(crate) pos: Pos,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DeepForceFrame {
    pub(crate) tasks: Vec<DeepTask>,
    pub(crate) outputs: Vec<Value>,
    pub(crate) target: ForceTarget,
    pub(crate) pos: Pos,
    pub(crate) waiting_force: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CallFrame {
    Bytecode {
        chunk_id: u32,
        pc: usize,
        locals: Vec<Value>,
        stack_base: usize,
        handlers: HandlerStack,
    },
    MapLoop(Box<MapLoopFrame>),
    FilterLoop(Box<FilterLoopFrame>),
    FoldLoop(Box<FoldLoopFrame>),
    UpdateMap(Box<UpdateMapFrame>),
    UpdateRecord(Box<UpdateRecordFrame>),
    ForceThunk {
        thunk: ActiveThunk,
        target: ForceTarget,
        pos: Pos,
    },
    EqLoop(Box<EqLoopFrame>),
    DeepForce(Box<DeepForceFrame>),
    PendingInlineCall {
        callee: Value,
        args_start: usize,
        pos: Pos,
    },
    WithScope {
        resume_frame: usize,
        resume_handler_len: usize,
    },
}

const _: () = assert!(std::mem::size_of::<CallFrame>() <= 64);

impl CallFrame {
    pub(crate) fn charged_values(&self) -> usize {
        match self {
            CallFrame::Bytecode { locals, .. } => locals.len(),
            CallFrame::MapLoop(f) => f.items.len(),
            CallFrame::FilterLoop(f) => f.out.len(),
            CallFrame::FoldLoop(_)
            | CallFrame::UpdateMap(_)
            | CallFrame::UpdateRecord(_)
            | CallFrame::ForceThunk { .. }
            | CallFrame::EqLoop(_)
            | CallFrame::DeepForce(_)
            | CallFrame::PendingInlineCall { .. }
            | CallFrame::WithScope { .. } => 0,
        }
    }
}

#[inline]
pub(crate) fn contains_lazy(val: &Value) -> bool {
    match val {
        Value::Int(_)
        | Value::Float(_)
        | Value::Bool(_)
        | Value::Text(_)
        | Value::Char(_)
        | Value::Unit
        | Value::Set(_)
        | Value::Option(None)
        | Value::Dyn(_)
        | Value::Func(_) => false,
        Value::Lazy(_) => true,
        _ => contains_lazy_compound(val),
    }
}

#[cold]
#[inline(never)]
fn contains_lazy_compound(val: &Value) -> bool {
    let mut walk: Traversal<&Value, Infallible> = Traversal::new();
    let mut pipes: Vec<&PipeVal> = Vec::new();
    walk.enter(val);
    loop {
        if let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(v) => v,
                Event::Exit(never) => match never {},
            };
            match cur {
                Value::Lazy(_) => return true,
                Value::List(l) => walk.enter_all(l.as_slice().iter()),
                Value::Tuple(t) => walk.enter_all(t.iter()),
                Value::Map(m) => walk.enter_all(m.values()),
                Value::Record(r) => walk.enter_all(r.values()),
                Value::Option(Some(inner)) => walk.enter(inner),
                Value::Result(Ok(inner) | Err(inner)) => walk.enter(inner),
                Value::Variant(v) => {
                    if let Some(p) = &v.payload {
                        walk.enter(p);
                    }
                }
                Value::Pipe(p) => pipes.push(&p.0),
                _ => {}
            }
            continue;
        }
        let Some(pipe) = pipes.pop() else {
            return false;
        };
        match pipe.head() {
            PipeHead::FromList(l) => walk.enter_all(l.as_slice().iter()),
            PipeHead::Once(v)
            | PipeHead::Iterate { init: v, .. }
            | PipeHead::Unfold { seed: v, .. } => walk.enter(v),
            PipeHead::Source { args, .. } => walk.enter_all(args.iter()),
            PipeHead::Merge(ps) => {
                for p in ps {
                    pipes.push(p);
                }
            }
            PipeHead::Zip(a, b) => {
                pipes.push(a);
                pipes.push(b);
            }
            PipeHead::Empty => {}
        }
        for stage in pipe.stages() {
            if let PipeStage::Scan { init, .. } = stage {
                walk.enter(init);
            }
        }
    }
}

#[cold]
#[inline(never)]
fn unwrap_or_start_lazy(lazy: &LazyVal, pos: Pos) -> Result<Result<Value, Func>, Stop> {
    let mut guard = lazy.0.lock().unwrap_or_else(|e| e.into_inner());
    match &*guard {
        LazyState::Evaluated(v) => Ok(Ok(v.clone())),
        LazyState::Evaluating(_) => body_error("cyclic lazy evaluation", pos),
        LazyState::Unevaluated(func) => {
            let f = func.clone();
            *guard = LazyState::Evaluating(f.clone());
            Ok(Err(f))
        }
    }
}

fn pipe_contains_lazy(pipe: &PipeVal) -> bool {
    contains_lazy_compound(&Value::Pipe(Pipe(Arc::new(pipe.clone()))))
}

#[derive(Clone, Debug)]
pub(crate) enum PendingIo {
    Command { name: Arc<str>, args: Vec<Value> },
    Pipe(crate::value::PipeTerminal),
}

#[derive(Debug)]
pub(crate) enum VmStep {
    Done(Value),
    Suspend {
        pending: PendingIo,
        frames: Vec<CallFrame>,
        stack: Vec<Value>,
    },
}

fn check_func_effects<'a>(
    program: &Program,
    func: &'a Func,
    walk: &mut Traversal<&'a Value, Infallible>,
) -> bool {
    match &func.0 {
        Callable::Command(_) => true,
        Callable::PipeSource(_) => false,
        Callable::Builtin(b) => b.is_pipe_terminal(),
        Callable::Closure { chunk_id, captures } => {
            if program
                .chunks
                .get(*chunk_id as usize)
                .is_some_and(|c| c.has_effects)
            {
                return true;
            }
            for v in captures.iter() {
                walk.enter(v);
            }
            false
        }
    }
}

pub(crate) fn func_has_effects(program: &Program, func: &Func) -> bool {
    match &func.0 {
        Callable::Command(_) => true,
        Callable::PipeSource(_) => false,
        Callable::Builtin(b) => b.is_pipe_terminal(),
        Callable::Closure { chunk_id, captures } => {
            if program
                .chunks
                .get(*chunk_id as usize)
                .is_some_and(|c| c.has_effects)
            {
                return true;
            }
            captures
                .iter()
                .any(|v| value_has_effectful_func(program, v))
        }
    }
}

fn value_has_effectful_func(program: &Program, val: &Value) -> bool {
    let mut walk: Traversal<&Value, Infallible> = Traversal::new();
    walk.enter(val);
    while let Some(event) = walk.next() {
        let current = match event {
            Event::Enter(v) => v,
            Event::Exit(never) => match never {},
        };
        match current {
            Value::Func(f) => {
                if check_func_effects(program, f, &mut walk) {
                    return true;
                }
            }
            Value::List(l) => {
                for v in l.as_slice() {
                    walk.enter(v);
                }
            }
            Value::Tuple(items) => {
                for v in items.iter() {
                    walk.enter(v);
                }
            }
            Value::Map(m) => {
                for v in m.values() {
                    walk.enter(v);
                }
            }
            Value::Record(r) => {
                for v in r.values() {
                    walk.enter(v);
                }
            }
            Value::Option(Some(v)) => walk.enter(v),
            Value::Result(Ok(v) | Err(v)) => walk.enter(v),
            Value::Variant(v) => {
                if let Some(p) = v.payload.as_ref() {
                    walk.enter(p);
                }
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
thread_local! {
    static BUILTIN_ARG_FORCING_ENTRIES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Number of times this thread entered the builtin argument forcing path.
#[cfg(test)]
pub(crate) fn builtin_arg_forcing_entries() -> u64 {
    BUILTIN_ARG_FORCING_ENTRIES.with(std::cell::Cell::get)
}

#[cfg(test)]
thread_local! {
    static BOUNDARY_LAZY_SCANS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static BATCH_FAST_PATH_BAILOUTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static STEP_ONE_FRAME_ENTRIES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Number of times this thread scanned a value for lazy cells at a host boundary.
#[cfg(test)]
pub(crate) fn boundary_lazy_scans() -> u64 {
    BOUNDARY_LAZY_SCANS.with(std::cell::Cell::get)
}

/// Number of times this thread fell back from `call_top_batch_row` to the general VM.
#[cfg(test)]
pub(crate) fn batch_fast_path_bailouts() -> u64 {
    BATCH_FAST_PATH_BAILOUTS.with(std::cell::Cell::get)
}

/// Number of times this thread entered `Machine::step_one_frame`.
#[cfg(test)]
pub(crate) fn step_one_frame_entries() -> u64 {
    STEP_ONE_FRAME_ENTRIES.with(std::cell::Cell::get)
}

#[inline]
fn scan_boundary_value(val: &Value) -> bool {
    #[cfg(test)]
    BOUNDARY_LAZY_SCANS.with(|n| n.set(n.get() + 1));
    contains_lazy(val)
}

pub(crate) struct Machine<'p, 'l> {
    program: &'p Program,
    may_create_lazy: bool,
    pub(crate) has_budget: bool,
    pub(crate) has_cancel: bool,
    limits: &'l Limits<'l>,
    pub(crate) used: u64,
    charged: usize,
    depth: usize,
    locals_pool: Option<Box<Vec<Vec<Value>>>>,
}

pub(crate) fn wrap_optional(v: Value, ret_optional: bool) -> Value {
    if ret_optional && !matches!(v, Value::Option(_)) {
        Value::some(v)
    } else {
        v
    }
}

pub(crate) fn map_stop(stop: Stop) -> crate::CallError {
    match stop {
        Stop::Fuel => crate::CallError::Fuel,
        Stop::Cancelled => crate::CallError::Cancelled,
        Stop::Memory => crate::CallError::Memory,
        Stop::Failed(val) => crate::CallError::Failed(val),
        Stop::Body(reason, pos, source) => crate::CallError::Body {
            reason,
            pos,
            source: source.map(|s| s.to_string()),
        },
    }
}

pub(crate) fn eval_pure(
    program: &Program,
    args: &[Value],
    ret_optional: bool,
    limits: &Limits<'_>,
) -> crate::CallOutcome {
    let mut m = Machine::with_used(program, limits, 0);
    let mut scratch = ScratchGuard::take();
    let result = match m.call_top_batch_row(args, &mut scratch) {
        Ok(val) => Ok(wrap_optional(val, ret_optional)),
        Err(stop) => Err(map_stop(stop)),
    };
    let fuel_used = m.used;
    m.release_all();
    crate::CallOutcome { result, fuel_used }
}

pub(crate) fn eval_pure_batch<R: AsRef<[Value]>>(
    program: &Program,
    rows: &[R],
    ret_optional: bool,
    limits: &Limits<'_>,
    mut check_args: impl FnMut(&[Value]) -> Result<(), crate::CallError>,
) -> crate::BatchCallOutcome {
    if rows.is_empty() {
        return crate::BatchCallOutcome {
            result: Ok(Vec::new()),
            total_fuel_used: 0,
        };
    }
    let mut out = Vec::with_capacity(rows.len());
    let mut total_fuel_used = 0u64;
    let mut m = Machine::with_used(program, limits, 0);
    let mut scratch = ScratchGuard::take();
    let chunk_id = program.entry_chunk;
    let entry_chunk = program.chunks.get(chunk_id as usize);
    let max_depth_ok = limits.max_depth > 0;
    for (row, args_ref) in rows.iter().enumerate() {
        if m.has_cancel && (limits.cancel)() {
            m.reset_for_next_row();
            scratch.clear();
            return crate::BatchCallOutcome {
                result: Err(crate::BatchRowError {
                    row,
                    error: crate::CallError::Cancelled,
                }),
                total_fuel_used,
            };
        }
        let args = args_ref.as_ref();
        if let Err(error) = check_args(args) {
            m.reset_for_next_row();
            scratch.clear();
            return crate::BatchCallOutcome {
                result: Err(crate::BatchRowError { row, error }),
                total_fuel_used,
            };
        }
        let row_res = match entry_chunk {
            Some(chunk) if max_depth_ok && usize::from(chunk.params_count) == args.len() => {
                m.call_entry_chunk_batch(chunk_id, chunk, args, &mut scratch)
            }
            _ => m.call_top_batch_row(args, &mut scratch),
        };
        total_fuel_used = total_fuel_used.saturating_add(m.used);
        m.reset_for_next_row();
        match row_res {
            Ok(val) => out.push(wrap_optional(val, ret_optional)),
            Err(stop) => {
                return crate::BatchCallOutcome {
                    result: Err(crate::BatchRowError {
                        row,
                        error: map_stop(stop),
                    }),
                    total_fuel_used,
                };
            }
        }
    }
    crate::BatchCallOutcome {
        result: Ok(out),
        total_fuel_used,
    }
}

pub(crate) fn eval_pure_batch_all<R: AsRef<[Value]>>(
    program: &Program,
    rows: &[R],
    ret_optional: bool,
    limits: &Limits<'_>,
    mut check_args: impl FnMut(&[Value]) -> Result<(), crate::CallError>,
) -> Vec<crate::CallOutcome> {
    if rows.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(rows.len());
    let mut m = Machine::with_used(program, limits, 0);
    let mut scratch = ScratchGuard::take();
    let chunk_id = program.entry_chunk;
    let entry_chunk = program.chunks.get(chunk_id as usize);
    let max_depth_ok = limits.max_depth > 0;
    for args_ref in rows {
        if m.has_cancel && (limits.cancel)() {
            out.push(crate::CallOutcome {
                result: Err(crate::CallError::Cancelled),
                fuel_used: 0,
            });
            continue;
        }
        let args = args_ref.as_ref();
        if let Err(error) = check_args(args) {
            out.push(crate::CallOutcome {
                result: Err(error),
                fuel_used: 0,
            });
            continue;
        }
        let row_res = match entry_chunk {
            Some(chunk) if max_depth_ok && usize::from(chunk.params_count) == args.len() => {
                m.call_entry_chunk_batch(chunk_id, chunk, args, &mut scratch)
            }
            _ => m.call_top_batch_row(args, &mut scratch),
        };
        let fuel_used = m.used;
        m.reset_for_next_row();
        let result = match row_res {
            Ok(val) => Ok(wrap_optional(val, ret_optional)),
            Err(stop) => Err(map_stop(stop)),
        };
        out.push(crate::CallOutcome { result, fuel_used });
    }
    out
}

#[cfg(test)]
pub(crate) fn run(program: &Program, args: Vec<Value>, fuel: u64) -> (Result<Value, Stop>, u64) {
    run_with(program, args, &Limits::unbounded(fuel))
}

#[cfg(test)]
pub(crate) fn run_with(
    program: &Program,
    args: Vec<Value>,
    limits: &Limits<'_>,
) -> (Result<Value, Stop>, u64) {
    let mut m = Machine::with_used(program, limits, 0);
    let result = m.call_top(args);
    m.release_all();
    (result, m.used)
}

impl<'p, 'l> Machine<'p, 'l> {
    pub(crate) fn with_used(program: &'p Program, limits: &'l Limits<'l>, used: u64) -> Self {
        Machine {
            program,
            may_create_lazy: program.chunks.may_create_lazy(),
            has_budget: !limits.budget.is_unlimited(),
            has_cancel: !crate::budget::is_never_cancelled(limits.cancel),
            limits,
            used,
            charged: 0,
            depth: 0,
            locals_pool: None,
        }
    }

    #[inline]
    fn take_spare_locals(&mut self) -> Vec<Value> {
        self.locals_pool
            .as_mut()
            .and_then(|pool| pool.pop())
            .unwrap_or_default()
    }

    #[inline]
    fn recycle_locals(&mut self, mut locals: Vec<Value>) {
        if locals.capacity() > 0 && locals.capacity() <= MAX_SCRATCH_CAP {
            let pool = self.locals_pool.get_or_insert_with(|| Box::new(Vec::new()));
            if pool.len() < MAX_LOCALS_POOL {
                locals.clear();
                pool.push(locals);
            }
        }
    }

    fn return_locals_to_scratch(&mut self, scratch: &mut ScratchGuard) {
        if let Some(buf) = self.locals_pool.as_mut().and_then(|pool| pool.pop()) {
            if buf.capacity() > scratch.locals.capacity() {
                scratch.locals = buf;
            }
        }
    }

    /// Whether `val` must be deep-forced before it reaches the host; never scans in a program that cannot create lazy values.
    #[inline]
    fn boundary_has_lazy(&self, val: &Value) -> bool {
        self.may_create_lazy && scan_boundary_value(val)
    }

    /// Offset of the first value in `vals` that must be deep-forced before it reaches the host; never scans in a program that cannot create lazy values.
    #[inline]
    fn first_boundary_lazy(&self, vals: &[Value]) -> Option<usize> {
        if !self.may_create_lazy {
            return None;
        }
        vals.iter().position(scan_boundary_value)
    }

    pub(crate) fn release_all(&mut self) {
        if self.charged != 0 {
            self.limits.budget.release(self.charged);
            self.charged = 0;
        }
    }

    #[inline]
    pub(crate) fn reset_for_next_row(&mut self) {
        self.release_all();
        self.used = 0;
        self.depth = 0;
        if let Some(pool) = &mut self.locals_pool {
            pool.clear();
        }
    }

    pub(crate) fn pipe_stage(&self, stage: crate::value::PipeVal, pos: Pos) -> Result<Value, Stop> {
        if let Err(msg) = stage.check_operator_limit(self.limits.max_pipe_operators) {
            return body_error(msg, pos);
        }
        Ok(Value::Pipe(crate::value::Pipe(Arc::new(stage))))
    }

    pub(crate) fn call_top<I>(&mut self, args: I) -> Result<Value, Stop>
    where
        I: IntoIterator<Item = Value>,
        I::IntoIter: ExactSizeIterator,
    {
        let mut scratch = ScratchGuard::take();
        self.run_closure_in_scratch(
            self.program.entry_chunk,
            &[],
            args.into_iter(),
            Pos::default(),
            &mut scratch,
        )
    }

    pub(crate) fn call_top_batch_row(
        &mut self,
        args: &[Value],
        scratch: &mut ScratchGuard,
    ) -> Result<Value, Stop> {
        if self.depth >= self.limits.max_depth {
            return body_error("recursion too deep", Pos::default());
        }
        let chunk_id = self.program.entry_chunk;
        let Some(chunk) = self.program.chunks.get(chunk_id as usize) else {
            return body_error("invalid bytecode chunk id", Pos::default());
        };
        if usize::from(chunk.params_count) != args.len() {
            return body_error(
                format!(
                    "expected {} arguments, found {}",
                    chunk.params_count,
                    args.len()
                ),
                Pos::default(),
            );
        }
        self.call_entry_chunk_batch(chunk_id, chunk, args, scratch)
    }

    #[inline]
    fn call_entry_chunk_batch(
        &mut self,
        chunk_id: u32,
        chunk: &Chunk,
        args: &[Value],
        scratch: &mut ScratchGuard,
    ) -> Result<Value, Stop> {
        let total = usize::from(chunk.locals_count).max(args.len());
        self.alloc_values(total)?;

        let locals = &mut scratch.locals;
        if locals.len() == total {
            for (slot, arg) in locals.iter_mut().zip(args.iter()) {
                *slot = arg.clone();
            }
            for slot in &mut locals[args.len()..] {
                *slot = Value::nil();
            }
        } else {
            locals.clear();
            if locals.capacity() < total {
                locals.reserve(total - locals.capacity());
            }
            locals.extend_from_slice(args);
            locals.resize(total, Value::nil());
        }

        let stack = &mut scratch.stack;
        stack.clear();
        let mut pc = 0usize;
        let code = &chunk.code;
        let positions = &chunk.positions;
        let pools = &chunk.pools;

        loop {
            self.spend(1)?;
            let op = code[pc];
            match op {
                Op::LoadInt(n) => {
                    pc += 1;
                    stack.push(Value::Int(n));
                }
                Op::LoadFloat(x) => {
                    pc += 1;
                    stack.push(Value::Float(x));
                }
                Op::LoadBool(b) => {
                    pc += 1;
                    stack.push(Value::Bool(b));
                }
                Op::LoadChar(c) => {
                    pc += 1;
                    stack.push(Value::Char(c));
                }
                Op::LoadText(idx) => {
                    pc += 1;
                    stack.push(Value::Text(Arc::clone(&pools.strings[idx as usize])));
                }
                Op::LoadUnit => {
                    pc += 1;
                    stack.push(Value::Unit);
                }
                Op::LoadNil => {
                    pc += 1;
                    stack.push(Value::nil());
                }
                Op::LoadConst(idx) => {
                    pc += 1;
                    stack.push(pools.consts[idx as usize].clone());
                }
                Op::LoadLocal(slot) => {
                    pc += 1;
                    stack.push(locals[usize::from(slot)].clone());
                }
                Op::MoveLocal(slot) => {
                    pc += 1;
                    let v = std::mem::replace(&mut locals[usize::from(slot)], Value::nil());
                    stack.push(v);
                }
                Op::StoreLocal(slot) => {
                    pc += 1;
                    let v = stack.pop().expect("operand on stack");
                    locals[usize::from(slot)] = v;
                }
                Op::MakeRecord(idx) => {
                    let fields = &pools.field_lists[idx as usize];
                    let count = fields.len();
                    if self.has_budget {
                        if let Err(stop) = self.alloc_record(count, fields.key_bytes) {
                            stack.clear();
                            return Err(Self::attach_chunk_source(chunk, stop));
                        }
                    }
                    let split = stack.len() - count;
                    let rec = if fields.is_sorted {
                        RecordVal::from_sorted_parts(
                            Arc::clone(&fields.keys),
                            stack.drain(split..).collect(),
                        )
                    } else {
                        RecordVal::from_pairs(
                            fields.keys.iter().cloned().zip(stack.drain(split..)),
                        )
                    };
                    stack.push(Value::Record(rec));
                    pc += 1;
                }
                Op::MakeList(n) => {
                    let count = usize::from(n);
                    if self.has_budget {
                        if let Err(stop) = self.alloc_values(count) {
                            stack.clear();
                            return Err(Self::attach_chunk_source(chunk, stop));
                        }
                    }
                    let split = stack.len() - count;
                    let items = stack.split_off(split);
                    stack.push(Value::list(items));
                    pc += 1;
                }
                Op::MakeTuple(n) => {
                    let count = usize::from(n);
                    if self.has_budget {
                        if let Err(stop) = self.alloc_values(count) {
                            stack.clear();
                            return Err(Self::attach_chunk_source(chunk, stop));
                        }
                    }
                    let split = stack.len() - count;
                    let tup = Value::tuple_from_iter(stack.drain(split..));
                    stack.push(tup);
                    pc += 1;
                }
                Op::GetField(idx) => {
                    let field = &pools.strings[idx as usize];
                    if let Some(Value::Record(rec)) = stack.last() {
                        if let Some(val) = rec.get_arc(field) {
                            let val = val.clone();
                            *stack.last_mut().expect("record on stack") = val;
                            pc += 1;
                            continue;
                        }
                    }
                    self.used -= 1;
                    return self.finish_batch_row_in_vm(chunk_id, pc, scratch);
                }
                Op::Jump(target) => {
                    pc = target as usize;
                }
                Op::JumpIfFalse(target) => {
                    if let Some(Value::Bool(b)) = stack.last() {
                        let b = *b;
                        stack.pop();
                        pc = if b { pc + 1 } else { target as usize };
                    } else {
                        self.used -= 1;
                        return self.finish_batch_row_in_vm(chunk_id, pc, scratch);
                    }
                }
                Op::TryMatch { rule, fail_target } => {
                    let scrut = stack.pop().expect("scrutinee on stack");
                    match match_rule_lazy(
                        &pools.pat_rules[rule as usize],
                        &scrut,
                        locals,
                        positions[pc],
                    ) {
                        Ok(MatchOutcome::Matched) => {
                            pc += 1;
                        }
                        Ok(MatchOutcome::Failed) => {
                            pc = fail_target as usize;
                        }
                        Ok(MatchOutcome::NeedForce(_)) => {
                            stack.push(scrut);
                            self.used -= 1;
                            return self.finish_batch_row_in_vm(chunk_id, pc, scratch);
                        }
                        Err(stop) => {
                            stack.clear();
                            return Err(Self::attach_chunk_source(chunk, stop));
                        }
                    }
                }
                Op::CallBuiltin(b, argc) => {
                    let count = usize::from(argc);
                    let split = stack.len() - count;
                    let fast = if b == Builtin::Cons {
                        self.try_builtin_cons_on_stack(&mut stack[split..], positions[pc])
                    } else {
                        self.try_builtin_slice(b, &stack[split..], positions[pc])
                    };
                    if let Some(res) = fast {
                        match res {
                            Ok(val) => {
                                if count > 0 {
                                    stack[split] = val;
                                    stack.truncate(split + 1);
                                } else {
                                    stack.push(val);
                                }
                                pc += 1;
                            }
                            Err(stop) => {
                                stack.clear();
                                return Err(Self::attach_chunk_source(chunk, stop));
                            }
                        }
                    } else {
                        self.used -= 1;
                        return self.finish_batch_row_in_vm(chunk_id, pc, scratch);
                    }
                }
                Op::TailCallBuiltin(b, argc) if !self.may_create_lazy => {
                    let count = usize::from(argc);
                    let split = stack.len() - count;
                    let fast = if b == Builtin::Cons {
                        self.try_builtin_cons_on_stack(&mut stack[split..], positions[pc])
                    } else {
                        self.try_builtin_slice(b, &stack[split..], positions[pc])
                    };
                    if let Some(res) = fast {
                        stack.clear();
                        return res.map_err(|stop| Self::attach_chunk_source(chunk, stop));
                    }
                    self.used -= 1;
                    return self.finish_batch_row_in_vm(chunk_id, pc, scratch);
                }
                Op::CallHostPure(idx, argc) if !self.may_create_lazy => {
                    let count = usize::from(argc);
                    let split = stack.len() - count;
                    match self.call_host_pure(usize::from(idx), &stack[split..], positions[pc]) {
                        Ok(val) => {
                            if count > 0 {
                                stack[split] = val;
                                stack.truncate(split + 1);
                            } else {
                                stack.push(val);
                            }
                            pc += 1;
                        }
                        Err(stop) => {
                            stack.clear();
                            return Err(Self::attach_chunk_source(chunk, stop));
                        }
                    }
                }
                Op::TailCallHostPure(idx, argc) if !self.may_create_lazy => {
                    let count = usize::from(argc);
                    let split = stack.len() - count;
                    let res = self.call_host_pure(usize::from(idx), &stack[split..], positions[pc]);
                    stack.clear();
                    return res.map_err(|stop| Self::attach_chunk_source(chunk, stop));
                }
                Op::Return if !self.may_create_lazy => {
                    let res = stack.pop().expect("return value on stack");
                    stack.clear();
                    return Ok(res);
                }
                _ => {
                    self.used -= 1;
                    return self.finish_batch_row_in_vm(chunk_id, pc, scratch);
                }
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn attach_chunk_source(chunk: &Chunk, stop: Stop) -> Stop {
        match stop {
            Stop::Body(reason, pos, None) => Stop::Body(reason, pos, chunk.source.clone()),
            other => other,
        }
    }

    #[cold]
    #[inline(never)]
    fn finish_batch_row_in_vm(
        &mut self,
        chunk_id: u32,
        pc: usize,
        scratch: &mut ScratchGuard,
    ) -> Result<Value, Stop> {
        #[cfg(test)]
        BATCH_FAST_PATH_BAILOUTS.with(|n| n.set(n.get() + 1));
        let locals = std::mem::take(&mut scratch.locals);
        let base_depth = self.depth;
        self.depth += 1;
        scratch.frames.push(CallFrame::Bytecode {
            chunk_id,
            pc,
            locals,
            stack_base: 0,
            handlers: HandlerStack::new(),
        });
        let res = self
            .exec_frames(&mut scratch.frames, &mut scratch.stack, base_depth)
            .map_err(|stop| self.attach_source(&scratch.frames, stop));
        for f in scratch.frames.drain(..) {
            self.release_frame_owned(f);
        }
        scratch.stack.clear();
        self.return_locals_to_scratch(scratch);
        self.depth = base_depth;
        res
    }

    pub(crate) fn call_top_step(&mut self, args: Vec<Value>) -> Result<VmStep, Stop> {
        let f = Value::Func(Func(Callable::Closure {
            chunk_id: self.program.entry_chunk,
            captures: empty_captures(),
        }));
        self.apply_step(&f, args, Pos::default())
    }

    pub(crate) fn apply_step(
        &mut self,
        f: &Value,
        args: Vec<Value>,
        pos: Pos,
    ) -> Result<VmStep, Stop> {
        match f {
            Value::Func(Func(Callable::Builtin(b))) => {
                let mut frames = Vec::new();
                let mut stack = Vec::new();
                if let Some(step) =
                    self.invoke_builtin_in_vm(*b, args, pos, &mut frames, &mut stack, 0, true)?
                {
                    return Ok(step);
                }
                self.run_frames_step(frames, stack, 0)
            }
            Value::Func(Func(Callable::Command(ref name))) => {
                self.alloc_values(args.len() + 1)?;
                Ok(VmStep::Suspend {
                    pending: PendingIo::Command {
                        name: Arc::clone(name),
                        args,
                    },
                    frames: Vec::new(),
                    stack: Vec::new(),
                })
            }
            Value::Func(Func(Callable::PipeSource(ref name))) => {
                self.alloc_values(args.len() + 1)?;
                let pipe = self.pipe_stage(
                    crate::value::PipeVal::new(crate::value::PipeHead::Source {
                        name: name.clone(),
                        args,
                    }),
                    pos,
                )?;
                Ok(VmStep::Done(pipe))
            }
            Value::Func(Func(Callable::Closure { chunk_id, captures })) => {
                if self.depth >= self.limits.max_depth {
                    return body_error("recursion too deep", pos);
                }
                let first_frame = self.make_frame(*chunk_id, captures, args, pos)?;
                self.run_frames_step(vec![first_frame], Vec::new(), self.depth)
            }
            _ => body_error("not a function", pos),
        }
    }

    pub(crate) fn resume_frames_step(
        &mut self,
        frames: Vec<CallFrame>,
        mut stack: Vec<Value>,
        resumed_val: Value,
    ) -> Result<VmStep, Stop> {
        if frames.is_empty() {
            return Ok(VmStep::Done(resumed_val));
        }
        stack.push(resumed_val);
        self.run_frames_step(frames, stack, 0)
    }

    pub(crate) fn resume_frames_fail(
        &mut self,
        mut frames: Vec<CallFrame>,
        mut stack: Vec<Value>,
        fail_val: Value,
    ) -> Result<VmStep, Stop> {
        self.unwind_fail(fail_val, &mut frames, &mut stack, 0)?;
        self.run_frames_step(frames, stack, 0)
    }

    pub(crate) fn charge_suspended_frames(&mut self, frames: &[CallFrame]) -> Result<(), Stop> {
        let mut total_values = 0usize;
        for f in frames {
            total_values = total_values.saturating_add(f.charged_values());
        }
        self.alloc_values(total_values)
    }

    pub(crate) fn release_suspended_frames(&mut self, frames: &[CallFrame]) {
        for f in frames {
            self.release_frame(f);
        }
    }

    #[inline]
    pub(crate) fn spend(&mut self, n: u64) -> Result<(), Stop> {
        if !self.has_cancel {
            self.used = self.used.saturating_add(n);
            if self.used > self.limits.fuel {
                self.used = self.limits.fuel;
                return Err(Stop::Fuel);
            }
            return Ok(());
        }
        let before = self.used / CANCEL_POLL_STEPS;
        self.used = self.used.saturating_add(n);
        if self.used > self.limits.fuel {
            self.used = self.limits.fuel;
            return Err(Stop::Fuel);
        }
        if self.used / CANCEL_POLL_STEPS != before && (self.limits.cancel)() {
            return Err(Stop::Cancelled);
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn alloc(&mut self, bytes: usize) -> Result<(), Stop> {
        if !self.has_budget {
            return Ok(());
        }
        self.limits.budget.charge(bytes).map_err(|_| Stop::Memory)?;
        self.charged += bytes;
        Ok(())
    }

    pub(crate) fn alloc_values(&mut self, count: usize) -> Result<(), Stop> {
        self.alloc(count.saturating_mul(std::mem::size_of::<Value>()))
    }

    fn call_host_pure(&mut self, idx: usize, args: &[Value], pos: Pos) -> Result<Value, Stop> {
        let Some(sig) = self.program.host_pure_fns.get(idx) else {
            return body_error("unbound host pure function index", pos);
        };
        let Some(handler) = self.program.host_pure_handlers.get(idx) else {
            return body_error(
                format!("host pure function `{}` has no bound handler", sig.name),
                pos,
            );
        };
        let remaining_before = self.limits.fuel.saturating_sub(self.used);
        let mut remaining = remaining_before;
        let (res, fuel_exhausted) = {
            let mut ctx = crate::host_pure::HostCallContext::new(
                &mut remaining,
                self.limits.budget,
                self.limits.cancel,
            );
            let res = handler.call(args, &mut ctx);
            (res, ctx.fuel_exhausted())
        };
        let host_spent = remaining_before.saturating_sub(remaining);
        self.used = self.used.saturating_add(host_spent).min(self.limits.fuel);
        if fuel_exhausted {
            return Err(Stop::Fuel);
        }
        if self.has_cancel && (self.limits.cancel)() {
            return Err(Stop::Cancelled);
        }
        let val = match res {
            Ok(v) => v,
            Err(err) => match err.kind() {
                crate::host_pure::HostPureErrorKind::Fuel => return Err(Stop::Fuel),
                crate::host_pure::HostPureErrorKind::Memory => return Err(Stop::Memory),
                crate::host_pure::HostPureErrorKind::Body => {
                    return body_error(err.message(), pos);
                }
            },
        };
        if !sig.ret.matches_value(&val) {
            return body_error(
                format!(
                    "host pure function `{}` returned value of unexpected type `{}` (expected {})",
                    sig.name,
                    val.type_name(),
                    sig.ret
                ),
                pos,
            );
        }
        let bytes = val.heap_bytes();
        if bytes > 0 {
            self.alloc(bytes)?;
        }
        Ok(val)
    }

    fn alloc_record(&mut self, fields_len: usize, key_bytes: usize) -> Result<(), Stop> {
        let bytes = fields_len
            .saturating_mul(2)
            .saturating_mul(std::mem::size_of::<Value>())
            .saturating_add(key_bytes);
        self.alloc(bytes)
    }

    fn alloc_variant(&mut self, enum_name: &str, tag: &str, has_payload: bool) -> Result<(), Stop> {
        let base = enum_name.len().saturating_add(tag.len());
        let bytes = if has_payload {
            base.saturating_add(std::mem::size_of::<Value>())
        } else {
            base
        };
        self.alloc(bytes)
    }

    fn insert_updated_record(
        &mut self,
        mut record: RecordVal,
        field: Arc<str>,
        val: Value,
    ) -> Result<Value, Stop> {
        if record.is_unique() {
            self.spend(1)?;
        } else {
            let key_bytes: usize = record.keys().map(|k| k.len()).sum();
            self.spend(record.len() as u64)?;
            self.alloc_record(record.len(), key_bytes)?;
        }
        record.set_field(&field, val);
        Ok(Value::Record(record))
    }

    pub(crate) fn apply(&mut self, f: &Value, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        match f {
            Value::Func(Func(Callable::Builtin(b))) => {
                let mut scratch = ScratchGuard::take();
                let base_depth = self.depth;
                let res = match self.push_call(
                    Value::Func(Func(Callable::Builtin(*b))),
                    args,
                    pos,
                    &mut scratch.frames,
                    &mut scratch.stack,
                    base_depth,
                    true,
                    false,
                ) {
                    Ok(Some(v)) => Ok(v),
                    Ok(None) => self
                        .exec_frames(&mut scratch.frames, &mut scratch.stack, base_depth)
                        .map_err(|stop| self.attach_source(&scratch.frames, stop)),
                    Err(stop) => Err(self.attach_source(&scratch.frames, stop)),
                };
                for f in scratch.frames.drain(..) {
                    self.release_frame_owned(f);
                }
                self.return_locals_to_scratch(&mut scratch);
                self.depth = base_depth;
                res
            }
            Value::Func(Func(Callable::Command(_))) => {
                body_error("IO command requires step driver", pos)
            }
            Value::Func(Func(Callable::PipeSource(ref name))) => {
                self.alloc_values(args.len() + 1)?;
                self.pipe_stage(
                    crate::value::PipeVal::new(crate::value::PipeHead::Source {
                        name: name.clone(),
                        args,
                    }),
                    pos,
                )
            }
            Value::Func(Func(Callable::Closure { chunk_id, captures })) => {
                self.run_closure(*chunk_id, captures, args, pos)
            }
            _ => body_error("not a function", pos),
        }
    }

    fn make_frame(
        &mut self,
        chunk_id: u32,
        captures: &[Value],
        args: Vec<Value>,
        pos: Pos,
    ) -> Result<CallFrame, Stop> {
        let locals = self.take_spare_locals();
        self.make_frame_reusing(chunk_id, captures, args.into_iter(), pos, locals)
    }

    fn make_frame_reusing(
        &mut self,
        chunk_id: u32,
        captures: &[Value],
        args: impl ExactSizeIterator<Item = Value>,
        pos: Pos,
        mut locals: Vec<Value>,
    ) -> Result<CallFrame, Stop> {
        let Some(chunk) = self.program.chunks.get(chunk_id as usize) else {
            return body_error("invalid bytecode chunk id", pos);
        };
        if usize::from(chunk.params_count) != args.len() {
            return body_error(
                format!(
                    "expected {} arguments, found {}",
                    chunk.params_count,
                    args.len()
                ),
                pos,
            );
        }
        let total = usize::from(chunk.locals_count).max(captures.len() + args.len());
        self.alloc_values(total)?;
        locals.clear();
        if locals.capacity() < total {
            locals.reserve(total - locals.capacity());
        }
        locals.extend_from_slice(captures);
        locals.extend(args);
        locals.resize(total, Value::nil());
        Ok(CallFrame::Bytecode {
            chunk_id,
            pc: 0,
            locals,
            stack_base: 0,
            handlers: HandlerStack::new(),
        })
    }

    fn unwind_fail(
        &mut self,
        fail_val: Value,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
    ) -> Result<(), Stop> {
        while let Some(frame) = frames.last_mut() {
            if let CallFrame::Bytecode { pc, handlers, .. } = frame {
                while let Some(handler) = handlers.pop() {
                    match handler {
                        HandlerFrame::Recover {
                            handler_pc,
                            stack_len,
                        } => {
                            stack.truncate(stack_len);
                            stack.push(fail_val);
                            *pc = handler_pc;
                            self.depth = base_depth + frames.len();
                            return Ok(());
                        }
                        HandlerFrame::Finally {
                            cleanup_pc,
                            stack_len,
                        } => {
                            stack.truncate(stack_len);
                            handlers.push(HandlerFrame::FinallyRunning {
                                pending: FinallyPending::Fail(fail_val),
                                stack_len,
                            });
                            *pc = cleanup_pc;
                            self.depth = base_depth + frames.len();
                            return Ok(());
                        }
                        HandlerFrame::FinallyRunning { .. } | HandlerFrame::With { .. } => {}
                    }
                }
            }
            self.recycle_top_frame(frames);
        }
        self.depth = base_depth;
        Err(Stop::Failed(fail_val))
    }

    fn unwind_try_nil(
        &mut self,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
    ) -> Result<Option<VmStep>, Stop> {
        if let Some(CallFrame::Bytecode {
            pc,
            handlers,
            stack_base,
            ..
        }) = frames.last_mut()
        {
            while let Some(handler) = handlers.pop() {
                match handler {
                    HandlerFrame::Recover { .. }
                    | HandlerFrame::FinallyRunning { .. }
                    | HandlerFrame::With { .. } => {}
                    HandlerFrame::Finally {
                        cleanup_pc,
                        stack_len,
                    } => {
                        stack.truncate(stack_len);
                        handlers.push(HandlerFrame::FinallyRunning {
                            pending: FinallyPending::TryNil,
                            stack_len,
                        });
                        *pc = cleanup_pc;
                        return Ok(None);
                    }
                }
            }
            let base = *stack_base;
            stack.truncate(base);
        }
        self.recycle_top_frame(frames);
        self.depth = base_depth + frames.len();
        if frames.is_empty() {
            return Ok(Some(VmStep::Done(Value::nil())));
        }
        stack.push(Value::nil());
        Ok(None)
    }

    fn release_frame(&mut self, frame: &CallFrame) {
        if !self.has_budget {
            return;
        }
        if let CallFrame::Bytecode { locals, .. } = frame {
            let bytes = locals.len().saturating_mul(std::mem::size_of::<Value>());
            self.limits.budget.release(bytes);
            self.charged = self.charged.saturating_sub(bytes);
        }
    }

    fn release_frame_owned(&mut self, frame: CallFrame) {
        if let CallFrame::Bytecode { locals, .. } = frame {
            if self.has_budget {
                let bytes = locals.len().saturating_mul(std::mem::size_of::<Value>());
                self.limits.budget.release(bytes);
                self.charged = self.charged.saturating_sub(bytes);
            }
            self.recycle_locals(locals);
        }
    }

    fn drop_top_frame(&mut self, frames: &mut Vec<CallFrame>) {
        if let Some(popped) = frames.pop() {
            self.release_frame(&popped);
        }
    }

    fn recycle_top_frame(&mut self, frames: &mut Vec<CallFrame>) {
        if let Some(popped) = frames.pop() {
            self.release_frame_owned(popped);
        }
    }

    fn run_closure(
        &mut self,
        chunk_id: u32,
        captures: &[Value],
        args: Vec<Value>,
        pos: Pos,
    ) -> Result<Value, Stop> {
        self.run_closure_iter(chunk_id, captures, args.into_iter(), pos)
    }

    fn run_closure_iter(
        &mut self,
        chunk_id: u32,
        captures: &[Value],
        args: impl ExactSizeIterator<Item = Value>,
        pos: Pos,
    ) -> Result<Value, Stop> {
        let mut scratch = ScratchGuard::take();
        self.run_closure_in_scratch(chunk_id, captures, args, pos, &mut scratch)
    }

    fn run_closure_in_scratch(
        &mut self,
        chunk_id: u32,
        captures: &[Value],
        args: impl ExactSizeIterator<Item = Value>,
        pos: Pos,
        scratch: &mut ScratchGuard,
    ) -> Result<Value, Stop> {
        if self.depth >= self.limits.max_depth {
            return body_error("recursion too deep", pos);
        }
        let locals = if let Some(buf) = self.locals_pool.as_mut().and_then(|pool| pool.pop()) {
            if buf.capacity() >= scratch.locals.capacity() {
                buf
            } else {
                if let Some(pool) = &mut self.locals_pool {
                    pool.push(buf);
                }
                std::mem::take(&mut scratch.locals)
            }
        } else {
            std::mem::take(&mut scratch.locals)
        };
        let first_frame = self.make_frame_reusing(chunk_id, captures, args, pos, locals)?;
        let base_depth = self.depth;
        self.depth += 1;
        scratch.frames.push(first_frame);
        let res = self
            .exec_frames(&mut scratch.frames, &mut scratch.stack, base_depth)
            .map_err(|stop| self.attach_source(&scratch.frames, stop));
        for f in scratch.frames.drain(..) {
            self.release_frame_owned(f);
        }
        scratch.stack.clear();
        self.return_locals_to_scratch(scratch);
        self.depth = base_depth;
        res
    }

    fn attach_source(&self, frames: &[CallFrame], stop: Stop) -> Stop {
        match stop {
            Stop::Body(reason, pos, None) => {
                let source = frames.iter().rev().find_map(|frame| match frame {
                    CallFrame::Bytecode { chunk_id, .. } => self
                        .program
                        .chunks
                        .get(*chunk_id as usize)
                        .and_then(|chunk| chunk.source.clone()),
                    _ => None,
                });
                Stop::Body(reason, pos, source)
            }
            other => other,
        }
    }

    fn run_frames_step(
        &mut self,
        mut frames: Vec<CallFrame>,
        mut stack: Vec<Value>,
        base_depth: usize,
    ) -> Result<VmStep, Stop> {
        self.depth = base_depth + frames.len();
        let res = self.exec_frames_step(&mut frames, &mut stack, base_depth);
        match res {
            Ok(VmStep::Done(val)) => {
                for f in &frames {
                    self.release_frame(f);
                }
                self.depth = base_depth;
                Ok(VmStep::Done(val))
            }
            Ok(VmStep::Suspend {
                pending,
                frames: suspended_frames,
                stack: suspended_stack,
            }) => {
                self.depth = base_depth;
                Ok(VmStep::Suspend {
                    pending,
                    frames: suspended_frames,
                    stack: suspended_stack,
                })
            }
            Err(stop) => {
                let stop = self.attach_source(&frames, stop);
                for f in &frames {
                    self.release_frame(f);
                }
                self.depth = base_depth;
                Err(stop)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_call(
        &mut self,
        callee: Value,
        args: Vec<Value>,
        pos: Pos,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
        is_tail: bool,
        _can_await: bool,
    ) -> Result<Option<Value>, Stop> {
        match callee {
            Value::Func(Func(Callable::Builtin(b))) => match b {
                Builtin::Map => {
                    if !matches!(args.as_slice(), [_, Value::List(_)]) {
                        return body_error("arguments are not a function and a list", pos);
                    }
                    let mut iter = args.into_iter();
                    let (Some(f), Some(l)) = (iter.next(), iter.next().and_then(Value::into_list))
                    else {
                        unreachable!();
                    };
                    if is_tail {
                        self.drop_top_frame(frames);
                    }
                    let len = l.len();
                    self.alloc_values(len)?;
                    frames.push(CallFrame::MapLoop(Box::new(MapLoopFrame {
                        func: f,
                        items: l,
                        index: 0,
                        out: Vec::with_capacity(len),
                        pos,
                    })));
                    self.depth = base_depth + frames.len();
                    Ok(None)
                }
                Builtin::Filter => {
                    if !matches!(args.as_slice(), [_, Value::List(_)]) {
                        return body_error("arguments are not a function and a list", pos);
                    }
                    let mut iter = args.into_iter();
                    let (Some(f), Some(l)) = (iter.next(), iter.next().and_then(Value::into_list))
                    else {
                        unreachable!();
                    };
                    if is_tail {
                        self.drop_top_frame(frames);
                    }
                    frames.push(CallFrame::FilterLoop(Box::new(FilterLoopFrame {
                        func: f,
                        items: l,
                        index: 0,
                        out: Vec::new(),
                        pending: None,
                        pos,
                    })));
                    self.depth = base_depth + frames.len();
                    Ok(None)
                }
                Builtin::Fold => {
                    if !matches!(args.as_slice(), [_, _, Value::List(_)]) {
                        return body_error("arguments are not a function, a seed and a list", pos);
                    }
                    let mut iter = args.into_iter();
                    let (Some(f), Some(init), Some(l)) = (
                        iter.next(),
                        iter.next(),
                        iter.next().and_then(Value::into_list),
                    ) else {
                        unreachable!();
                    };
                    if is_tail {
                        self.drop_top_frame(frames);
                    }
                    stack.push(init);
                    frames.push(CallFrame::FoldLoop(Box::new(FoldLoopFrame {
                        func: f,
                        items: l,
                        index: 0,
                        pos,
                    })));
                    self.depth = base_depth + frames.len();
                    Ok(None)
                }
                Builtin::Update => {
                    if !matches!(args.as_slice(), [Value::Map(_), _, _]) {
                        return body_error("arguments are not a map, a key and a function", pos);
                    }
                    let mut iter = args.into_iter();
                    let (Some(m), Some(key_val), Some(f)) = (
                        iter.next().and_then(Value::into_map),
                        iter.next(),
                        iter.next(),
                    ) else {
                        unreachable!();
                    };
                    let Some(key) = key_val.key() else {
                        return body_error("map key is not a scalar", pos);
                    };
                    let Some(current) = m.get(&key).cloned() else {
                        let res = Value::Map(m);
                        if is_tail {
                            self.drop_top_frame(frames);
                            self.depth = base_depth + frames.len();
                            if frames.is_empty() {
                                return Ok(Some(res));
                            }
                        }
                        stack.push(res);
                        return Ok(None);
                    };
                    if is_tail {
                        self.drop_top_frame(frames);
                    }
                    frames.push(CallFrame::UpdateMap(Box::new(UpdateMapFrame {
                        map: m,
                        key,
                        pending: Some((f, current)),
                        pos,
                    })));
                    self.depth = base_depth + frames.len();
                    Ok(None)
                }
                Builtin::UpdateOr => {
                    if !matches!(args.as_slice(), [Value::Map(_), _, _, _]) {
                        return body_error(
                            "arguments are not a map, a key, a default and a function",
                            pos,
                        );
                    }
                    let mut iter = args.into_iter();
                    let (Some(m), Some(key_val), Some(default), Some(f)) = (
                        iter.next().and_then(Value::into_map),
                        iter.next(),
                        iter.next(),
                        iter.next(),
                    ) else {
                        unreachable!();
                    };
                    let Some(key) = key_val.key() else {
                        return body_error("map key is not a scalar", pos);
                    };
                    let current = m.get(&key).cloned().unwrap_or(default);
                    if is_tail {
                        self.drop_top_frame(frames);
                    }
                    frames.push(CallFrame::UpdateMap(Box::new(UpdateMapFrame {
                        map: m,
                        key,
                        pending: Some((f, current)),
                        pos,
                    })));
                    self.depth = base_depth + frames.len();
                    Ok(None)
                }
                Builtin::Eq | Builtin::Ne => {
                    if args.len() != 2 {
                        return body_error("expected 2 arguments", pos);
                    }
                    let mut iter = args.into_iter();
                    let (Some(a), Some(b_val)) = (iter.next(), iter.next()) else {
                        unreachable!();
                    };
                    if is_tail {
                        self.drop_top_frame(frames);
                    }
                    frames.push(CallFrame::EqLoop(Box::new(EqLoopFrame {
                        negate: b == Builtin::Ne,
                        top_level: true,
                        pairs: vec![(a, b_val)],
                        pending: EqPending::None,
                        pos,
                    })));
                    self.depth = base_depth + frames.len();
                    Ok(None)
                }
                _ => {
                    if is_tail {
                        self.drop_top_frame(frames);
                        self.depth = base_depth + frames.len();
                    }
                    let res = self.builtin(b, args, pos)?;
                    if is_tail && frames.is_empty() {
                        return Ok(Some(res));
                    }
                    stack.push(res);
                    Ok(None)
                }
            },
            Value::Func(Func(Callable::Command(_))) => {
                body_error("IO command requires step driver", pos)
            }
            Value::Func(Func(Callable::PipeSource(ref name))) => {
                self.alloc_values(args.len() + 1)?;
                let res = self.pipe_stage(
                    crate::value::PipeVal::new(crate::value::PipeHead::Source {
                        name: Arc::clone(name),
                        args,
                    }),
                    pos,
                )?;
                if is_tail {
                    self.drop_top_frame(frames);
                    self.depth = base_depth + frames.len();
                    if frames.is_empty() {
                        return Ok(Some(res));
                    }
                }
                stack.push(res);
                Ok(None)
            }
            Value::Func(Func(Callable::Closure {
                chunk_id,
                ref captures,
            })) => {
                if is_tail {
                    let (reused, inherited_base) = match frames.pop() {
                        Some(old) => {
                            self.release_frame(&old);
                            match old {
                                CallFrame::Bytecode {
                                    locals, stack_base, ..
                                } => (locals, stack_base),
                                _ => (Vec::new(), stack.len()),
                            }
                        }
                        None => (Vec::new(), stack.len()),
                    };
                    let mut new_frame =
                        self.make_frame_reusing(chunk_id, captures, args.into_iter(), pos, reused)?;
                    if let CallFrame::Bytecode { stack_base, .. } = &mut new_frame {
                        *stack_base = inherited_base;
                    }
                    frames.push(new_frame);
                    self.depth = base_depth + frames.len();
                    Ok(None)
                } else {
                    if base_depth + frames.len() >= self.limits.max_depth {
                        return body_error("recursion too deep", pos);
                    }
                    let mut new_frame = self.make_frame(chunk_id, captures, args, pos)?;
                    if let CallFrame::Bytecode { stack_base, .. } = &mut new_frame {
                        *stack_base = stack.len();
                    }
                    frames.push(new_frame);
                    self.depth = base_depth + frames.len();
                    Ok(None)
                }
            }
            _ => body_error("not a function", pos),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_call_inline<const N: usize>(
        &mut self,
        callee: Value,
        args: [Value; N],
        pos: Pos,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
        can_await: bool,
    ) -> Result<Option<VmStep>, Stop> {
        match callee {
            Value::Func(Func(Callable::Builtin(b))) => {
                if let Some(res) = self.try_builtin_slice(b, &args, pos) {
                    stack.push(res?);
                    return Ok(None);
                }
                let args_start = stack.len();
                stack.extend(args);
                frames.push(CallFrame::PendingInlineCall {
                    callee: Value::Func(Func(Callable::Builtin(b))),
                    args_start,
                    pos,
                });
                self.depth = base_depth + frames.len();
                Ok(None)
            }
            Value::Func(Func(Callable::Closure {
                chunk_id,
                ref captures,
            })) => {
                if base_depth + frames.len() >= self.limits.max_depth {
                    return body_error("recursion too deep", pos);
                }
                let locals = self.take_spare_locals();
                let mut new_frame =
                    self.make_frame_reusing(chunk_id, captures, args.into_iter(), pos, locals)?;
                if let CallFrame::Bytecode { stack_base, .. } = &mut new_frame {
                    *stack_base = stack.len();
                }
                frames.push(new_frame);
                self.depth = base_depth + frames.len();
                Ok(None)
            }
            Value::Func(Func(Callable::Command(ref name))) => self.dispatch_command(
                Arc::clone(name),
                args.into_iter().collect(),
                pos,
                frames,
                stack,
                base_depth,
                false,
                can_await,
            ),
            other => {
                if let Some(res) = self.push_call(
                    other,
                    args.into_iter().collect(),
                    pos,
                    frames,
                    stack,
                    base_depth,
                    false,
                    can_await,
                )? {
                    return Ok(Some(VmStep::Done(res)));
                }
                Ok(None)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_command(
        &mut self,
        mut name: Arc<str>,
        args: Vec<Value>,
        pos: Pos,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
        mut is_tail: bool,
        can_await: bool,
    ) -> Result<Option<VmStep>, Stop> {
        loop {
            if let Some((handler, resume_frame, resume_handler_len)) =
                lookup_with_handler(frames, &name)
            {
                if base_depth + frames.len() >= self.limits.max_depth {
                    return body_error("recursion too deep", pos);
                }
                if is_tail {
                    self.recycle_top_frame(frames);
                    is_tail = false;
                }
                frames.push(CallFrame::WithScope {
                    resume_frame,
                    resume_handler_len,
                });
                self.depth = base_depth + frames.len();
                match handler {
                    Value::Func(Func(Callable::Command(ref next_name))) => {
                        name = Arc::clone(next_name);
                        continue;
                    }
                    Value::Func(Func(Callable::Builtin(b))) if can_await => {
                        return self
                            .invoke_builtin_in_vm(b, args, pos, frames, stack, base_depth, false);
                    }
                    other => {
                        if let Some(res) = self.push_call(
                            other, args, pos, frames, stack, base_depth, false, can_await,
                        )? {
                            return Ok(Some(VmStep::Done(res)));
                        }
                        return Ok(None);
                    }
                }
            }
            if !can_await {
                return body_error("IO command requires step driver", pos);
            }
            if let Some(i) = self.first_boundary_lazy(&args) {
                if is_tail {
                    self.drop_top_frame(frames);
                }
                let args_start = stack.len();
                stack.extend(args);
                frames.push(CallFrame::PendingInlineCall {
                    callee: Value::Func(Func(Callable::Command(name))),
                    args_start,
                    pos,
                });
                let i = args_start + i;
                let val = stack[i].clone();
                self.start_deep_force(val, ForceTarget::ReplaceSlot(i), pos, frames, base_depth);
                return Ok(None);
            }
            self.alloc_values(args.len() + 1)?;
            if is_tail {
                self.drop_top_frame(frames);
                self.depth = base_depth + frames.len();
            }
            return Ok(Some(VmStep::Suspend {
                pending: PendingIo::Command { name, args },
                frames: std::mem::take(frames),
                stack: std::mem::take(stack),
            }));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn invoke_builtin_in_vm(
        &mut self,
        b: Builtin,
        args: Vec<Value>,
        pos: Pos,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
        is_tail: bool,
    ) -> Result<Option<VmStep>, Stop> {
        if b.is_pipe_terminal() {
            let terminal = self.build_pipe_terminal(b, args, pos)?;
            if is_tail {
                self.drop_top_frame(frames);
                self.depth = base_depth + frames.len();
            }
            return Ok(Some(VmStep::Suspend {
                pending: PendingIo::Pipe(terminal),
                frames: std::mem::take(frames),
                stack: std::mem::take(stack),
            }));
        }
        if let Some(res) = self.push_call(
            Value::Func(Func(Callable::Builtin(b))),
            args,
            pos,
            frames,
            stack,
            base_depth,
            is_tail,
            true,
        )? {
            return Ok(Some(VmStep::Done(res)));
        }
        Ok(None)
    }

    fn exec_frames(
        &mut self,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
    ) -> Result<Value, Stop> {
        let chunks = &self.program.chunks[..];
        while !frames.is_empty() {
            match self.step_one_frame(chunks, frames, stack, base_depth, false) {
                Ok(Some(VmStep::Done(v))) => {
                    if self.boundary_has_lazy(&v) {
                        self.start_deep_force(
                            v,
                            ForceTarget::Push,
                            Pos::default(),
                            frames,
                            base_depth,
                        );
                        continue;
                    }
                    return Ok(v);
                }
                Ok(Some(VmStep::Suspend { .. })) => {
                    unreachable!("pure exec_frames cannot suspend on IO")
                }
                Ok(None) => {}
                Err(Stop::Failed(v)) if self.boundary_has_lazy(&v) => {
                    frames.clear();
                    stack.clear();
                    self.start_deep_force(v, ForceTarget::Push, Pos::default(), frames, base_depth);
                    let forced = self.exec_frames_inner(chunks, frames, stack, base_depth)?;
                    return Err(Stop::Failed(forced));
                }
                Err(e) => return Err(e),
            }
        }
        body_error("empty call frame stack", Pos::default())
    }

    fn exec_frames_inner(
        &mut self,
        chunks: &[Chunk],
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
    ) -> Result<Value, Stop> {
        while !frames.is_empty() {
            if let Some(VmStep::Done(v)) =
                self.step_one_frame(chunks, frames, stack, base_depth, false)?
            {
                return Ok(v);
            }
        }
        body_error("empty call frame stack", Pos::default())
    }

    fn exec_frames_step(
        &mut self,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
    ) -> Result<VmStep, Stop> {
        let chunks = &self.program.chunks[..];
        while !frames.is_empty() {
            match self.step_one_frame(chunks, frames, stack, base_depth, true) {
                Ok(Some(VmStep::Done(v))) => {
                    if self.boundary_has_lazy(&v) {
                        self.start_deep_force(
                            v,
                            ForceTarget::Push,
                            Pos::default(),
                            frames,
                            base_depth,
                        );
                        continue;
                    }
                    return Ok(VmStep::Done(v));
                }
                Ok(Some(step)) => return Ok(step),
                Ok(None) => {}
                Err(Stop::Failed(v)) if self.boundary_has_lazy(&v) => {
                    frames.clear();
                    stack.clear();
                    self.start_deep_force(v, ForceTarget::Push, Pos::default(), frames, base_depth);
                    let forced = self.exec_frames_inner(chunks, frames, stack, base_depth)?;
                    return Err(Stop::Failed(forced));
                }
                Err(e) => return Err(e),
            }
        }
        body_error("empty call frame stack", Pos::default())
    }

    #[cold]
    #[inline(never)]
    fn start_force(
        &mut self,
        lazy: LazyVal,
        target: ForceTarget,
        pos: Pos,
        frames: &mut Vec<CallFrame>,
        stack: &[Value],
        base_depth: usize,
    ) -> Result<Option<Value>, Stop> {
        match unwrap_or_start_lazy(&lazy, pos)? {
            Ok(resolved) => Ok(Some(resolved)),
            Err(Func(Callable::Closure { chunk_id, captures })) => {
                if base_depth + frames.len() >= self.limits.max_depth {
                    let mut rollback = ActiveThunk::new(lazy);
                    rollback.rollback();
                    return body_error("recursion too deep", pos);
                }
                let thunk = ActiveThunk::new(lazy);
                let locals = self.take_spare_locals();
                let mut new_frame =
                    self.make_frame_reusing(chunk_id, &captures, std::iter::empty(), pos, locals)?;
                if let CallFrame::Bytecode { stack_base, .. } = &mut new_frame {
                    *stack_base = stack.len();
                }
                frames.push(CallFrame::ForceThunk { thunk, target, pos });
                frames.push(new_frame);
                self.depth = base_depth + frames.len();
                Ok(None)
            }
            Err(_) => {
                let mut rollback = ActiveThunk::new(lazy);
                rollback.rollback();
                body_error("lazy thunk is not a closure", pos)
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn start_deep_force(
        &mut self,
        val: Value,
        target: ForceTarget,
        pos: Pos,
        frames: &mut Vec<CallFrame>,
        base_depth: usize,
    ) {
        frames.push(CallFrame::DeepForce(Box::new(DeepForceFrame {
            tasks: vec![DeepTask::Visit(val)],
            outputs: Vec::new(),
            target,
            pos,
            waiting_force: false,
        })));
        self.depth = base_depth + frames.len();
    }

    fn deliver_target(
        &mut self,
        val: Value,
        target: ForceTarget,
        frames: &mut [CallFrame],
        stack: &mut Vec<Value>,
        base_depth: usize,
    ) -> Option<VmStep> {
        self.depth = base_depth + frames.len();
        match target {
            ForceTarget::Push => {
                if frames.is_empty() {
                    Some(VmStep::Done(val))
                } else {
                    stack.push(val);
                    None
                }
            }
            ForceTarget::ReplaceSlot(idx) => {
                stack[idx] = val;
                None
            }
            ForceTarget::Discard => None,
        }
    }

    #[cold]
    #[inline(never)]
    fn step_force_thunk(
        &mut self,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
    ) -> Result<Option<VmStep>, Stop> {
        let mut val = stack.pop().expect("thunk result on stack");
        let pos = match frames.last() {
            Some(CallFrame::ForceThunk { pos, .. }) => *pos,
            _ => unreachable!("ForceThunk at top of frames"),
        };
        while let Value::Lazy(ref inner) = val {
            let inner = inner.clone();
            match self.start_force(inner, ForceTarget::Push, pos, frames, stack, base_depth)? {
                Some(resolved) => val = resolved,
                None => return Ok(None),
            }
        }
        let Some(CallFrame::ForceThunk {
            mut thunk, target, ..
        }) = frames.pop()
        else {
            unreachable!("ForceThunk at top of frames");
        };
        thunk.finish(val.clone());
        Ok(self.deliver_target(val, target, frames, stack, base_depth))
    }

    #[cold]
    #[inline(never)]
    fn step_eq_loop(
        &mut self,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
    ) -> Result<Option<VmStep>, Stop> {
        let pos = match frames.last_mut() {
            Some(CallFrame::EqLoop(frame)) => {
                match std::mem::replace(&mut frame.pending, EqPending::None) {
                    EqPending::None => {}
                    EqPending::Left(right) => {
                        let left = stack.pop().expect("forced left eq operand");
                        frame.pairs.push((left, right));
                    }
                    EqPending::Right(left) => {
                        let right = stack.pop().expect("forced right eq operand");
                        frame.pairs.push((left, right));
                    }
                }
                frame.pos
            }
            _ => unreachable!("EqLoop at top of frames"),
        };

        let mut equal = true;
        loop {
            let next_pair = match frames.last_mut() {
                Some(CallFrame::EqLoop(frame)) => frame.pairs.pop(),
                _ => unreachable!("EqLoop at top of frames"),
            };
            let Some((mut a, mut b)) = next_pair else {
                break;
            };
            self.spend(1)?;
            if let Value::Lazy(ref lazy) = a {
                let lazy = lazy.clone();
                match self.start_force(lazy, ForceTarget::Push, pos, frames, stack, base_depth)? {
                    Some(resolved) => a = resolved,
                    None => {
                        let len = frames.len();
                        if let Some(CallFrame::EqLoop(frame)) = frames.get_mut(len - 3) {
                            frame.pending = EqPending::Left(b);
                        }
                        return Ok(None);
                    }
                }
            }
            if let Value::Lazy(ref lazy) = b {
                let lazy = lazy.clone();
                match self.start_force(lazy, ForceTarget::Push, pos, frames, stack, base_depth)? {
                    Some(resolved) => b = resolved,
                    None => {
                        let len = frames.len();
                        if let Some(CallFrame::EqLoop(frame)) = frames.get_mut(len - 3) {
                            frame.pending = EqPending::Right(a);
                        }
                        return Ok(None);
                    }
                }
            }
            let Some(CallFrame::EqLoop(frame)) = frames.last_mut() else {
                unreachable!("EqLoop at top of frames");
            };
            let top_level = &mut frame.top_level;
            let pairs = &mut frame.pairs;
            if *top_level {
                *top_level = false;
                match (&a, &b) {
                    (Value::Option(Some(x)), other) if !matches!(other, Value::Option(_)) => {
                        pairs.push((Value::clone(x), b));
                        continue;
                    }
                    (other, Value::Option(Some(y))) if !matches!(other, Value::Option(_)) => {
                        pairs.push((a, Value::clone(y)));
                        continue;
                    }
                    (Value::Option(None), other) if !matches!(other, Value::Option(_)) => {
                        equal = false;
                        break;
                    }
                    (other, Value::Option(None)) if !matches!(other, Value::Option(_)) => {
                        equal = false;
                        break;
                    }
                    _ => {}
                }
            }
            match (&a, &b) {
                (Value::Int(x), Value::Int(y)) => {
                    if x != y {
                        equal = false;
                        break;
                    }
                }
                (Value::Float(x), Value::Float(y)) => {
                    if x != y {
                        equal = false;
                        break;
                    }
                }
                (Value::Bool(x), Value::Bool(y)) => {
                    if x != y {
                        equal = false;
                        break;
                    }
                }
                (Value::Char(x), Value::Char(y)) => {
                    if x != y {
                        equal = false;
                        break;
                    }
                }
                (Value::Text(x), Value::Text(y)) => {
                    if x != y {
                        equal = false;
                        break;
                    }
                }
                (Value::Bytes(x), Value::Bytes(y)) => {
                    if x != y {
                        equal = false;
                        break;
                    }
                }
                (Value::Opaque(x), Value::Opaque(y)) => {
                    if x != y {
                        equal = false;
                        break;
                    }
                }
                (Value::Dyn(x), Value::Dyn(y)) => {
                    if x != y {
                        equal = false;
                        break;
                    }
                }
                (Value::Unit, Value::Unit) | (Value::Option(None), Value::Option(None)) => {}
                (Value::Set(x), Value::Set(y)) => {
                    if x != y {
                        equal = false;
                        break;
                    }
                }
                (Value::List(x), Value::List(y)) => {
                    if x.len() != y.len() {
                        equal = false;
                        break;
                    }
                    for (ex, ey) in x.as_slice().iter().zip(y.as_slice().iter()).rev() {
                        pairs.push((ex.clone(), ey.clone()));
                    }
                }
                (Value::Tuple(x), Value::Tuple(y)) => {
                    if x.len() != y.len() {
                        equal = false;
                        break;
                    }
                    for (ex, ey) in x.iter().zip(y.iter()).rev() {
                        pairs.push((ex.clone(), ey.clone()));
                    }
                }
                (Value::Map(x), Value::Map(y)) => {
                    if x.ptr_eq(y) {
                        continue;
                    }
                    if x.len() != y.len() {
                        equal = false;
                        break;
                    }
                    let mut matched = true;
                    let mut staged = Vec::with_capacity(x.len());
                    for ((kx, vx), (ky, vy)) in x.iter().zip(y.iter()) {
                        if kx != ky {
                            matched = false;
                            break;
                        }
                        staged.push((vx.clone(), vy.clone()));
                    }
                    if !matched {
                        equal = false;
                        break;
                    }
                    for pair in staged.into_iter().rev() {
                        pairs.push(pair);
                    }
                }
                (Value::Record(x), Value::Record(y)) => {
                    if x.len() != y.len() {
                        equal = false;
                        break;
                    }
                    let mut matched = true;
                    let mut staged = Vec::with_capacity(x.len());
                    for ((kx, vx), (ky, vy)) in x.iter().zip(y.iter()) {
                        if kx != ky {
                            matched = false;
                            break;
                        }
                        staged.push((vx.clone(), vy.clone()));
                    }
                    if !matched {
                        equal = false;
                        break;
                    }
                    for pair in staged.into_iter().rev() {
                        pairs.push(pair);
                    }
                }
                (Value::Option(Some(x)), Value::Option(Some(y))) => {
                    pairs.push((Value::clone(x), Value::clone(y)));
                }
                (Value::Result(Ok(x)), Value::Result(Ok(y)))
                | (Value::Result(Err(x)), Value::Result(Err(y))) => {
                    pairs.push(((**x).clone(), (**y).clone()));
                }
                (Value::Variant(x), Value::Variant(y)) => {
                    if x.enum_name != y.enum_name || x.tag != y.tag {
                        equal = false;
                        break;
                    }
                    match (&x.payload, &y.payload) {
                        (None, None) => {}
                        (Some(px), Some(py)) => pairs.push((px.clone(), py.clone())),
                        _ => {
                            equal = false;
                            break;
                        }
                    }
                }
                _ => {
                    equal = false;
                    break;
                }
            }
        }

        let Some(CallFrame::EqLoop(frame)) = frames.pop() else {
            unreachable!("EqLoop at top of frames");
        };
        let res = Value::Bool(if frame.negate { !equal } else { equal });
        Ok(self.deliver_target(res, ForceTarget::Push, frames, stack, base_depth))
    }

    #[cold]
    #[inline(never)]
    fn step_deep_force(
        &mut self,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
    ) -> Result<Option<VmStep>, Stop> {
        let pos = match frames.last_mut() {
            Some(CallFrame::DeepForce(frame)) => {
                if frame.waiting_force {
                    frame.waiting_force = false;
                    let forced = stack.pop().expect("forced value for DeepForce");
                    frame.tasks.push(DeepTask::Visit(forced));
                }
                frame.pos
            }
            _ => unreachable!("DeepForce at top of frames"),
        };

        loop {
            let next_task = match frames.last_mut() {
                Some(CallFrame::DeepForce(frame)) => frame.tasks.pop(),
                _ => unreachable!("DeepForce at top of frames"),
            };
            let Some(task) = next_task else {
                break;
            };
            self.spend(1)?;
            match task {
                DeepTask::Visit(val) => match &val {
                    Value::Lazy(lazy) => {
                        let lazy = lazy.clone();
                        match self.start_force(
                            lazy,
                            ForceTarget::Push,
                            pos,
                            frames,
                            stack,
                            base_depth,
                        )? {
                            Some(resolved) => {
                                if let Some(CallFrame::DeepForce(frame)) = frames.last_mut() {
                                    frame.tasks.push(DeepTask::Visit(resolved));
                                }
                            }
                            None => {
                                let len = frames.len();
                                if let Some(CallFrame::DeepForce(frame)) = frames.get_mut(len - 3) {
                                    frame.waiting_force = true;
                                }
                                return Ok(None);
                            }
                        }
                    }
                    Value::List(l) if l.as_slice().iter().any(contains_lazy) => {
                        let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                            unreachable!();
                        };
                        let tasks = &mut frame.tasks;
                        tasks.push(DeepTask::BuildList(l.len()));
                        for item in l.as_slice().iter().rev() {
                            tasks.push(DeepTask::Visit(item.clone()));
                        }
                    }
                    Value::Tuple(t) if t.iter().any(contains_lazy) => {
                        let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                            unreachable!();
                        };
                        let tasks = &mut frame.tasks;
                        tasks.push(DeepTask::BuildTuple(t.len()));
                        for item in t.iter().rev() {
                            tasks.push(DeepTask::Visit(item.clone()));
                        }
                    }
                    Value::Map(m) if m.values().any(contains_lazy) => {
                        let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                            unreachable!();
                        };
                        let tasks = &mut frame.tasks;
                        let mut keys = Vec::with_capacity(m.len());
                        let mut vals = Vec::with_capacity(m.len());
                        for (k, v) in m.iter() {
                            keys.push(k.clone());
                            vals.push(v.clone());
                        }
                        tasks.push(DeepTask::BuildMap(keys));
                        for v in vals.into_iter().rev() {
                            tasks.push(DeepTask::Visit(v));
                        }
                    }
                    Value::Record(r) if r.values().any(contains_lazy) => {
                        let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                            unreachable!();
                        };
                        let tasks = &mut frame.tasks;
                        let mut names = Vec::with_capacity(r.len());
                        let mut vals = Vec::with_capacity(r.len());
                        for (k, v) in r.iter() {
                            names.push(Arc::clone(k));
                            vals.push(v.clone());
                        }
                        tasks.push(DeepTask::BuildRecord(names));
                        for v in vals.into_iter().rev() {
                            tasks.push(DeepTask::Visit(v));
                        }
                    }
                    Value::Option(Some(inner)) if contains_lazy(inner) => {
                        let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                            unreachable!();
                        };
                        let tasks = &mut frame.tasks;
                        tasks.push(DeepTask::BuildOptionSome);
                        tasks.push(DeepTask::Visit(Value::clone(inner)));
                    }
                    Value::Result(Ok(inner)) if contains_lazy(inner) => {
                        let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                            unreachable!();
                        };
                        let tasks = &mut frame.tasks;
                        tasks.push(DeepTask::BuildResultOk);
                        tasks.push(DeepTask::Visit((**inner).clone()));
                    }
                    Value::Result(Err(inner)) if contains_lazy(inner) => {
                        let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                            unreachable!();
                        };
                        let tasks = &mut frame.tasks;
                        tasks.push(DeepTask::BuildResultErr);
                        tasks.push(DeepTask::Visit((**inner).clone()));
                    }
                    Value::Variant(v) if v.payload.as_ref().is_some_and(contains_lazy) => {
                        let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                            unreachable!();
                        };
                        let tasks = &mut frame.tasks;
                        tasks.push(DeepTask::BuildVariant {
                            enum_name: Arc::clone(&v.enum_name),
                            tag: Arc::clone(&v.tag),
                        });
                        if let Some(p) = &v.payload {
                            tasks.push(DeepTask::Visit(p.clone()));
                        }
                    }
                    Value::Pipe(p) if pipe_contains_lazy(&p.0) => {
                        let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                            unreachable!();
                        };
                        let tasks = &mut frame.tasks;
                        let mut steps = Vec::new();
                        let mut to_visit = Vec::new();
                        match p.0.head() {
                            PipeHead::FromList(l) => {
                                steps.push(PipeRebuild::FromList(l.len()));
                                for item in l.as_slice() {
                                    to_visit.push(item.clone());
                                }
                            }
                            PipeHead::Once(v) => {
                                steps.push(PipeRebuild::Once);
                                to_visit.push(v.clone());
                            }
                            PipeHead::Iterate { init, step } => {
                                steps.push(PipeRebuild::Iterate(step.clone()));
                                to_visit.push(init.clone());
                            }
                            PipeHead::Unfold { seed, step } => {
                                steps.push(PipeRebuild::Unfold(step.clone()));
                                to_visit.push(seed.clone());
                            }
                            PipeHead::Source { name, args } => {
                                steps.push(PipeRebuild::Source {
                                    name: Arc::clone(name),
                                    argc: args.len(),
                                });
                                for a in args {
                                    to_visit.push(a.clone());
                                }
                            }
                            PipeHead::Merge(ps) => {
                                steps.push(PipeRebuild::Merge(ps.len()));
                                for sub in ps {
                                    to_visit.push(Value::Pipe(Pipe(Arc::clone(sub))));
                                }
                            }
                            PipeHead::Zip(a, b) => {
                                steps.push(PipeRebuild::Zip);
                                to_visit.push(Value::Pipe(Pipe(Arc::clone(a))));
                                to_visit.push(Value::Pipe(Pipe(Arc::clone(b))));
                            }
                            PipeHead::Empty => {}
                        }
                        for stage in p.0.stages() {
                            match stage {
                                PipeStage::Scan { init, step } => {
                                    steps.push(PipeRebuild::StageScan(step.clone()));
                                    to_visit.push(init.clone());
                                }
                                other => steps.push(PipeRebuild::StagePassthrough(other.clone())),
                            }
                        }
                        tasks.push(DeepTask::BuildPipe { steps });
                        for v in to_visit.into_iter().rev() {
                            tasks.push(DeepTask::Visit(v));
                        }
                    }
                    _ => {
                        let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                            unreachable!();
                        };
                        let outputs = &mut frame.outputs;
                        outputs.push(val);
                    }
                },
                DeepTask::BuildList(n) => {
                    let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                        unreachable!();
                    };
                    let outputs = &mut frame.outputs;
                    let items = outputs.split_off(outputs.len() - n);
                    outputs.push(Value::list(items));
                }
                DeepTask::BuildTuple(n) => {
                    let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                        unreachable!();
                    };
                    let outputs = &mut frame.outputs;
                    let items = outputs.split_off(outputs.len() - n);
                    outputs.push(Value::tuple(items));
                }
                DeepTask::BuildMap(keys) => {
                    let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                        unreachable!();
                    };
                    let outputs = &mut frame.outputs;
                    let vals = outputs.split_off(outputs.len() - keys.len());
                    outputs.push(Value::map(keys.into_iter().zip(vals)));
                }
                DeepTask::BuildRecord(names) => {
                    let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                        unreachable!();
                    };
                    let outputs = &mut frame.outputs;
                    let vals = outputs.split_off(outputs.len() - names.len());
                    let mut fields = BTreeMap::new();
                    for (name, val) in names.into_iter().zip(vals) {
                        fields.insert(name, val);
                    }
                    outputs.push(Value::record(fields));
                }
                DeepTask::BuildOptionSome => {
                    let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                        unreachable!();
                    };
                    let outputs = &mut frame.outputs;
                    let v = outputs.pop().expect("DeepForce option child");
                    outputs.push(Value::some(v));
                }
                DeepTask::BuildResultOk => {
                    let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                        unreachable!();
                    };
                    let outputs = &mut frame.outputs;
                    let v = outputs.pop().expect("DeepForce result ok child");
                    outputs.push(Value::ok(v));
                }
                DeepTask::BuildResultErr => {
                    let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                        unreachable!();
                    };
                    let outputs = &mut frame.outputs;
                    let v = outputs.pop().expect("DeepForce result err child");
                    outputs.push(Value::err(v));
                }
                DeepTask::BuildVariant { enum_name, tag } => {
                    let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                        unreachable!();
                    };
                    let outputs = &mut frame.outputs;
                    let p = outputs.pop().expect("DeepForce variant payload");
                    outputs.push(Value::variant(enum_name, tag, Some(p)));
                }
                DeepTask::BuildPipe { steps } => {
                    let Some(CallFrame::DeepForce(frame)) = frames.last_mut() else {
                        unreachable!();
                    };
                    let outputs = &mut frame.outputs;
                    let mut needed = 0usize;
                    for s in &steps {
                        needed += match s {
                            PipeRebuild::FromList(n)
                            | PipeRebuild::Source { argc: n, .. }
                            | PipeRebuild::Merge(n) => *n,
                            PipeRebuild::Once
                            | PipeRebuild::Iterate(_)
                            | PipeRebuild::Unfold(_)
                            | PipeRebuild::StageScan(_) => 1,
                            PipeRebuild::Zip => 2,
                            PipeRebuild::StagePassthrough(_) => 0,
                        };
                    }
                    let mut vals = outputs.split_off(outputs.len() - needed).into_iter();
                    let mut steps_iter = steps.into_iter();
                    let head = match steps_iter.next() {
                        Some(PipeRebuild::FromList(n)) => {
                            PipeHead::FromList(ListVal::new(vals.by_ref().take(n).collect()))
                        }
                        Some(PipeRebuild::Once) => PipeHead::Once(vals.next().expect("once val")),
                        Some(PipeRebuild::Iterate(step)) => PipeHead::Iterate {
                            init: vals.next().expect("iterate init"),
                            step,
                        },
                        Some(PipeRebuild::Unfold(step)) => PipeHead::Unfold {
                            seed: vals.next().expect("unfold seed"),
                            step,
                        },
                        Some(PipeRebuild::Source { name, argc }) => PipeHead::Source {
                            name,
                            args: vals.by_ref().take(argc).collect(),
                        },
                        Some(PipeRebuild::Merge(n)) => {
                            let mut ps = Vec::with_capacity(n);
                            for v in vals.by_ref().take(n) {
                                let Value::Pipe(ref p) = v else {
                                    unreachable!("merged pipe");
                                };
                                ps.push(Arc::clone(&p.0));
                            }
                            PipeHead::Merge(ps)
                        }
                        Some(PipeRebuild::Zip) => {
                            let va = vals.next().expect("zip a");
                            let Value::Pipe(ref a) = va else {
                                unreachable!("zip a");
                            };
                            let vb = vals.next().expect("zip b");
                            let Value::Pipe(ref b) = vb else {
                                unreachable!("zip b");
                            };
                            PipeHead::Zip(Arc::clone(&a.0), Arc::clone(&b.0))
                        }
                        Some(PipeRebuild::StageScan(step)) => {
                            let mut pipe_val = PipeVal::new(PipeHead::Empty);
                            pipe_val = pipe_val.append(PipeStage::Scan {
                                init: vals.next().expect("scan init"),
                                step,
                            });
                            for s in steps_iter {
                                pipe_val = match s {
                                    PipeRebuild::StageScan(st) => {
                                        pipe_val.append(PipeStage::Scan {
                                            init: vals.next().expect("scan init"),
                                            step: st,
                                        })
                                    }
                                    PipeRebuild::StagePassthrough(st) => pipe_val.append(st),
                                    _ => unreachable!(),
                                };
                            }
                            outputs.push(Value::Pipe(Pipe(Arc::new(pipe_val))));
                            continue;
                        }
                        Some(PipeRebuild::StagePassthrough(st)) => {
                            let mut pipe_val = PipeVal::new(PipeHead::Empty).append(st);
                            for s in steps_iter {
                                pipe_val = match s {
                                    PipeRebuild::StageScan(st) => {
                                        pipe_val.append(PipeStage::Scan {
                                            init: vals.next().expect("scan init"),
                                            step: st,
                                        })
                                    }
                                    PipeRebuild::StagePassthrough(st) => pipe_val.append(st),
                                    _ => unreachable!(),
                                };
                            }
                            outputs.push(Value::Pipe(Pipe(Arc::new(pipe_val))));
                            continue;
                        }
                        None => PipeHead::Empty,
                    };
                    let mut pipe_val = PipeVal::new(head);
                    for s in steps_iter {
                        pipe_val = match s {
                            PipeRebuild::StageScan(step) => pipe_val.append(PipeStage::Scan {
                                init: vals.next().expect("scan init"),
                                step,
                            }),
                            PipeRebuild::StagePassthrough(st) => pipe_val.append(st),
                            _ => unreachable!(),
                        };
                    }
                    outputs.push(Value::Pipe(Pipe(Arc::new(pipe_val))));
                }
            }
        }

        let Some(CallFrame::DeepForce(mut frame)) = frames.pop() else {
            unreachable!("DeepForce at top of frames");
        };
        let res = frame.outputs.pop().expect("DeepForce root output");
        Ok(self.deliver_target(res, frame.target, frames, stack, base_depth))
    }

    #[cold]
    #[inline(never)]
    fn step_pending_inline_call(
        &mut self,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
        can_await: bool,
    ) -> Result<Option<VmStep>, Stop> {
        let (callee, args_start, pos) = match frames.last() {
            Some(CallFrame::PendingInlineCall {
                callee,
                args_start,
                pos,
            }) => (callee.clone(), *args_start, *pos),
            _ => unreachable!("PendingInlineCall at top of frames"),
        };
        match callee {
            Value::Func(Func(Callable::Builtin(b))) => {
                if self.may_create_lazy
                    && builtin_args_need_forcing(b, &stack[args_start..])
                    && self.force_builtin_args_on_stack(
                        b, args_start, pos, frames, stack, base_depth,
                    )?
                {
                    return Ok(None);
                }
                frames.pop();
                self.depth = base_depth + frames.len();
                if let Some(res) = self.try_builtin_slice(b, &stack[args_start..], pos) {
                    let res = res?;
                    stack.truncate(args_start);
                    if frames.is_empty() {
                        return Ok(Some(VmStep::Done(res)));
                    }
                    stack.push(res);
                    return Ok(None);
                }
                let args = stack.split_off(args_start);
                if can_await {
                    return self
                        .invoke_builtin_in_vm(b, args, pos, frames, stack, base_depth, false);
                }
                if let Some(res) = self.push_call(
                    Value::Func(Func(Callable::Builtin(b))),
                    args,
                    pos,
                    frames,
                    stack,
                    base_depth,
                    false,
                    can_await,
                )? {
                    return Ok(Some(VmStep::Done(res)));
                }
                Ok(None)
            }
            Value::Func(Func(Callable::Command(ref name))) => {
                if let Some(i) = self.first_boundary_lazy(&stack[args_start..]) {
                    let i = args_start + i;
                    let val = stack[i].clone();
                    self.start_deep_force(
                        val,
                        ForceTarget::ReplaceSlot(i),
                        pos,
                        frames,
                        base_depth,
                    );
                    return Ok(None);
                }
                let name = Arc::clone(name);
                frames.pop();
                self.depth = base_depth + frames.len();
                let args = stack.split_off(args_start);
                self.alloc_values(args.len() + 1)?;
                Ok(Some(VmStep::Suspend {
                    pending: PendingIo::Command { name, args },
                    frames: std::mem::take(frames),
                    stack: std::mem::take(stack),
                }))
            }
            _ => unreachable!("PendingInlineCall only holds Builtin or Command"),
        }
    }

    #[cold]
    #[inline(never)]
    fn force_builtin_args_on_stack(
        &mut self,
        b: Builtin,
        split: usize,
        pos: Pos,
        frames: &mut Vec<CallFrame>,
        stack: &mut [Value],
        base_depth: usize,
    ) -> Result<bool, Stop> {
        #[cfg(test)]
        BUILTIN_ARG_FORCING_ENTRIES.with(|n| n.set(n.get() + 1));
        if b.is_pipe_terminal() {
            if let Some(i) = (split..stack.len()).find(|&i| contains_lazy(&stack[i])) {
                let val = stack[i].clone();
                self.start_deep_force(val, ForceTarget::ReplaceSlot(i), pos, frames, base_depth);
                return Ok(true);
            }
        }
        while let Some(offset) = first_lazy_strict_arg(b, &stack[split..]) {
            let idx = split + offset;
            let Value::Lazy(ref lazy) = stack[idx] else {
                unreachable!();
            };
            let lazy = lazy.clone();
            match self.start_force(
                lazy,
                ForceTarget::ReplaceSlot(idx),
                pos,
                frames,
                stack,
                base_depth,
            )? {
                Some(resolved) => stack[idx] = resolved,
                None => return Ok(true),
            }
        }
        match b {
            Builtin::Str | Builtin::SetFromList | Builtin::BytesFromList | Builtin::PipeMerge => {
                if let Some(Value::List(l)) = stack.get(split) {
                    if l.as_slice().iter().any(|v| matches!(v, Value::Lazy(_))) {
                        let val = stack[split].clone();
                        self.start_deep_force(
                            val,
                            ForceTarget::ReplaceSlot(split),
                            pos,
                            frames,
                            base_depth,
                        );
                        return Ok(true);
                    }
                }
            }
            Builtin::FromEntries => {
                if let Some(Value::List(ref l)) = stack.get(split).cloned() {
                    for item in l.as_slice() {
                        let entry = match item {
                            Value::Lazy(lazy) => {
                                match self.start_force(
                                    lazy.clone(),
                                    ForceTarget::Discard,
                                    pos,
                                    frames,
                                    stack,
                                    base_depth,
                                )? {
                                    Some(resolved) => resolved,
                                    None => return Ok(true),
                                }
                            }
                            other => other.clone(),
                        };
                        if let Value::Tuple(ref pair) = entry {
                            if let Some(Value::Lazy(k_lazy)) = pair.first() {
                                if self
                                    .start_force(
                                        k_lazy.clone(),
                                        ForceTarget::Discard,
                                        pos,
                                        frames,
                                        stack,
                                        base_depth,
                                    )?
                                    .is_none()
                                {
                                    return Ok(true);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(false)
    }

    fn step_one_frame(
        &mut self,
        chunks: &[Chunk],
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
        can_await: bool,
    ) -> Result<Option<VmStep>, Stop> {
        #[cfg(test)]
        STEP_ONE_FRAME_ENTRIES.with(|n| n.set(n.get() + 1));
        match frames.last_mut().expect("non-empty frames") {
            CallFrame::ForceThunk { .. } => self.step_force_thunk(frames, stack, base_depth),
            CallFrame::EqLoop(_) => self.step_eq_loop(frames, stack, base_depth),
            CallFrame::DeepForce(_) => self.step_deep_force(frames, stack, base_depth),
            CallFrame::PendingInlineCall { .. } => {
                self.step_pending_inline_call(frames, stack, base_depth, can_await)
            }
            CallFrame::WithScope { .. } => {
                frames.pop();
                self.depth = base_depth + frames.len();
                if frames.is_empty() {
                    let res = stack.pop().expect("with handler result on stack");
                    return Ok(Some(VmStep::Done(res)));
                }
                Ok(None)
            }
            CallFrame::MapLoop(frame) => {
                let MapLoopFrame {
                    func,
                    items,
                    index,
                    out,
                    pos,
                } = frame.as_mut();
                if *index > 0 {
                    let mapped = stack.pop().expect("map callback result on stack");
                    out.push(mapped);
                }
                if *index < items.len() {
                    let item = items.as_slice()[*index].clone();
                    let callee = func.clone();
                    let call_pos = *pos;
                    *index += 1;
                    self.spend(1)?;
                    return self.push_call_inline(
                        callee,
                        [item],
                        call_pos,
                        frames,
                        stack,
                        base_depth,
                        can_await,
                    );
                }
                let finished = Value::list(std::mem::take(out));
                frames.pop();
                self.depth = base_depth + frames.len();
                if frames.is_empty() {
                    return Ok(Some(VmStep::Done(finished)));
                }
                stack.push(finished);
                Ok(None)
            }
            CallFrame::FilterLoop(frame) => {
                if let Some(prev_item) = frame.pending.take() {
                    let pred_val = stack.pop().expect("filter callback result on stack");
                    let call_pos = frame.pos;
                    let mut resolved = pred_val;
                    if let Value::Lazy(ref lazy) = resolved {
                        let lazy = lazy.clone();
                        match self.start_force(
                            lazy,
                            ForceTarget::Push,
                            call_pos,
                            frames,
                            stack,
                            base_depth,
                        )? {
                            Some(v) => resolved = v,
                            None => {
                                let len = frames.len();
                                if let Some(CallFrame::FilterLoop(frame)) = frames.get_mut(len - 3)
                                {
                                    frame.pending = Some(prev_item);
                                }
                                return Ok(None);
                            }
                        }
                    }
                    match resolved {
                        Value::Bool(true) => {
                            self.alloc_values(1)?;
                            if let Some(CallFrame::FilterLoop(frame)) = frames.last_mut() {
                                frame.out.push(prev_item);
                            }
                        }
                        Value::Bool(false) => {}
                        _ => return body_error("filter function did not return a bool", call_pos),
                    }
                }
                let Some(CallFrame::FilterLoop(frame)) = frames.last_mut() else {
                    unreachable!("FilterLoop at top of frames");
                };
                let FilterLoopFrame {
                    func,
                    items,
                    index,
                    out,
                    pending,
                    pos,
                } = frame.as_mut();
                if *index < items.len() {
                    let item = items.as_slice()[*index].clone();
                    let callee = func.clone();
                    let call_pos = *pos;
                    *pending = Some(item.clone());
                    *index += 1;
                    self.spend(1)?;
                    return self.push_call_inline(
                        callee,
                        [item],
                        call_pos,
                        frames,
                        stack,
                        base_depth,
                        can_await,
                    );
                }
                let finished = Value::list(std::mem::take(out));
                frames.pop();
                self.depth = base_depth + frames.len();
                if frames.is_empty() {
                    return Ok(Some(VmStep::Done(finished)));
                }
                stack.push(finished);
                Ok(None)
            }
            CallFrame::FoldLoop(frame) => {
                let FoldLoopFrame {
                    func,
                    items,
                    index,
                    pos,
                } = frame.as_mut();
                if *index < items.len() {
                    let acc = stack.pop().expect("fold accumulator on stack");
                    let item = items.as_slice()[*index].clone();
                    let callee = func.clone();
                    let call_pos = *pos;
                    *index += 1;
                    self.spend(1)?;
                    return self.push_call_inline(
                        callee,
                        [item, acc],
                        call_pos,
                        frames,
                        stack,
                        base_depth,
                        can_await,
                    );
                }
                let finished = stack.pop().expect("final fold accumulator on stack");
                frames.pop();
                self.depth = base_depth + frames.len();
                if frames.is_empty() {
                    return Ok(Some(VmStep::Done(finished)));
                }
                stack.push(finished);
                Ok(None)
            }
            CallFrame::UpdateMap(frame) => {
                if let Some((mut callee, arg)) = frame.pending.take() {
                    let call_pos = frame.pos;
                    if let Value::Lazy(ref lazy) = callee {
                        let lazy = lazy.clone();
                        match self.start_force(
                            lazy.clone(),
                            ForceTarget::Discard,
                            call_pos,
                            frames,
                            stack,
                            base_depth,
                        )? {
                            Some(v) => callee = v,
                            None => {
                                let len = frames.len();
                                if let Some(CallFrame::UpdateMap(frame)) = frames.get_mut(len - 3) {
                                    frame.pending = Some((Value::Lazy(lazy), arg));
                                }
                                return Ok(None);
                            }
                        }
                    }
                    self.spend(1)?;
                    return self.push_call_inline(
                        callee,
                        [arg],
                        call_pos,
                        frames,
                        stack,
                        base_depth,
                        can_await,
                    );
                }
                let updated_val = stack.pop().expect("update callback result on stack");
                let Some(CallFrame::UpdateMap(frame)) = frames.pop() else {
                    unreachable!("UpdateMap at top of frames");
                };
                self.depth = base_depth + frames.len();
                let finished = self.insert_updated_map(frame.map, frame.key, updated_val)?;
                if frames.is_empty() {
                    return Ok(Some(VmStep::Done(finished)));
                }
                stack.push(finished);
                Ok(None)
            }
            CallFrame::UpdateRecord(frame) => {
                if let Some((mut callee, arg)) = frame.pending.take() {
                    let call_pos = frame.pos;
                    if let Value::Lazy(ref lazy) = callee {
                        let lazy = lazy.clone();
                        match self.start_force(
                            lazy.clone(),
                            ForceTarget::Discard,
                            call_pos,
                            frames,
                            stack,
                            base_depth,
                        )? {
                            Some(v) => callee = v,
                            None => {
                                let len = frames.len();
                                if let Some(CallFrame::UpdateRecord(frame)) =
                                    frames.get_mut(len - 3)
                                {
                                    frame.pending = Some((Value::Lazy(lazy), arg));
                                }
                                return Ok(None);
                            }
                        }
                    }
                    self.spend(1)?;
                    return self.push_call_inline(
                        callee,
                        [arg],
                        call_pos,
                        frames,
                        stack,
                        base_depth,
                        can_await,
                    );
                }
                let updated_val = stack.pop().expect("update callback result on stack");
                let Some(CallFrame::UpdateRecord(frame)) = frames.pop() else {
                    unreachable!("UpdateRecord at top of frames");
                };
                self.depth = base_depth + frames.len();
                let finished =
                    self.insert_updated_record(frame.record, frame.field, updated_val)?;
                if frames.is_empty() {
                    return Ok(Some(VmStep::Done(finished)));
                }
                stack.push(finished);
                Ok(None)
            }
            CallFrame::Bytecode { .. } => 'bytecode: loop {
                let Some(CallFrame::Bytecode {
                    chunk_id,
                    pc: frame_pc,
                    locals,
                    handlers,
                    ..
                }) = frames.last_mut()
                else {
                    return Ok(None);
                };
                let chunk = &chunks[*chunk_id as usize];
                let pools = &chunk.pools;
                loop {
                    self.spend(1)?;
                    let pc = *frame_pc;
                    let op = chunk.code[pc];
                    let pos = chunk.positions[pc];
                    *frame_pc += 1;

                    match op {
                        Op::LoadInt(n) => stack.push(Value::Int(n)),
                        Op::LoadFloat(x) => stack.push(Value::Float(x)),
                        Op::LoadBool(b) => stack.push(Value::Bool(b)),
                        Op::LoadChar(c) => stack.push(Value::Char(c)),
                        Op::LoadText(idx) => {
                            stack.push(Value::Text(Arc::clone(&pools.strings[idx as usize])))
                        }
                        Op::LoadUnit => stack.push(Value::Unit),
                        Op::LoadNil => stack.push(Value::nil()),
                        Op::LoadConst(idx) => stack.push(pools.consts[idx as usize].clone()),
                        Op::LoadLocal(slot) => {
                            stack.push(locals[usize::from(slot)].clone());
                        }
                        Op::MoveLocal(slot) => {
                            let v = std::mem::replace(&mut locals[usize::from(slot)], Value::nil());
                            stack.push(v);
                        }
                        Op::StoreLocal(slot) => {
                            let v = stack.pop().expect("operand on stack");
                            locals[usize::from(slot)] = v;
                        }
                        Op::LoadGlobal(gid) => {
                            stack.push(Value::Func(Func(Callable::Closure {
                                chunk_id: gid,
                                captures: empty_captures(),
                            })));
                        }
                        Op::LoadExtern(idx) => {
                            let reason = match self.program.externs.get(idx as usize) {
                                Some((name, _)) => format!("unlinked extern `{name}`"),
                                None => format!("unlinked extern #{idx}"),
                            };
                            return Err(Stop::Body(reason, pos, chunk.source.clone()));
                        }
                        Op::LoadBuiltin(b) => {
                            stack.push(Value::Func(Func(Callable::Builtin(b))));
                        }
                        Op::LoadCommand(idx) => {
                            let name = &pools.strings[idx as usize];
                            stack.push(Value::Func(Func(Callable::Command(Arc::clone(name)))));
                        }
                        Op::LoadPipeSource(idx) => {
                            let name = &pools.strings[idx as usize];
                            stack.push(Value::Func(Func(Callable::PipeSource(Arc::clone(name)))));
                        }
                        Op::MakeClosure(idx) => {
                            let desc = &pools.closures[idx as usize];
                            if desc.capture_slots.is_empty() {
                                stack.push(Value::Func(Func(Callable::Closure {
                                    chunk_id: desc.chunk_id,
                                    captures: Captures::empty(),
                                })));
                            } else {
                                self.alloc_values(desc.capture_slots.len())?;
                                let caps = Captures::from_iter_nonempty(
                                    desc.capture_slots.iter().enumerate().map(|(i, &s)| {
                                        if desc.move_captures.get(i).copied().unwrap_or(false) {
                                            std::mem::replace(
                                                &mut locals[usize::from(s)],
                                                Value::nil(),
                                            )
                                        } else {
                                            locals[usize::from(s)].clone()
                                        }
                                    }),
                                );
                                stack.push(Value::Func(Func(Callable::Closure {
                                    chunk_id: desc.chunk_id,
                                    captures: caps,
                                })));
                            }
                        }
                        Op::MakeLazy(idx) => {
                            let desc = &pools.closures[idx as usize];
                            self.alloc_values(desc.capture_slots.len().saturating_add(1))?;
                            let caps = if desc.capture_slots.is_empty() {
                                Captures::empty()
                            } else {
                                Captures::from_iter_nonempty(
                                    desc.capture_slots.iter().enumerate().map(|(i, &s)| {
                                        if desc.move_captures.get(i).copied().unwrap_or(false) {
                                            std::mem::replace(
                                                &mut locals[usize::from(s)],
                                                Value::nil(),
                                            )
                                        } else {
                                            locals[usize::from(s)].clone()
                                        }
                                    }),
                                )
                            };
                            stack.push(Value::Lazy(LazyVal::new(Func(Callable::Closure {
                                chunk_id: desc.chunk_id,
                                captures: caps,
                            }))));
                        }
                        Op::MakeList(n) => {
                            let count = usize::from(n);
                            self.alloc_values(count)?;
                            let split = stack.len() - count;
                            let vals = stack.split_off(split);
                            stack.push(Value::list(vals));
                        }
                        Op::MakeTuple(n) => {
                            let count = usize::from(n);
                            self.alloc_values(count)?;
                            let split = stack.len() - count;
                            let tup = Value::tuple_from_iter(stack.drain(split..));
                            stack.push(tup);
                        }
                        Op::MakeSet(n) => {
                            let count = usize::from(n);
                            let split = stack.len() - count;
                            for i in split..stack.len() {
                                if let Value::Lazy(lazy) = &stack[i] {
                                    let lazy = lazy.clone();
                                    *frame_pc -= 1;
                                    match self.start_force(
                                        lazy,
                                        ForceTarget::ReplaceSlot(i),
                                        pos,
                                        frames,
                                        stack,
                                        base_depth,
                                    )? {
                                        Some(v) => {
                                            stack[i] = v;
                                            return Ok(None);
                                        }
                                        None => return Ok(None),
                                    }
                                }
                            }
                            self.alloc_values(count)?;
                            let mut set = OrdSet::new();
                            for item in stack.drain(split..) {
                                let Some(key) = item.key() else {
                                    return body_error("set member is not a scalar", pos);
                                };
                                set.insert(key);
                            }
                            stack.push(Value::Set(set));
                        }
                        Op::MakeMap(n) => {
                            let count = usize::from(n);
                            let split = stack.len() - count * 2;
                            for i in (split..stack.len()).step_by(2) {
                                if let Value::Lazy(lazy) = &stack[i] {
                                    let lazy = lazy.clone();
                                    *frame_pc -= 1;
                                    match self.start_force(
                                        lazy,
                                        ForceTarget::ReplaceSlot(i),
                                        pos,
                                        frames,
                                        stack,
                                        base_depth,
                                    )? {
                                        Some(v) => {
                                            stack[i] = v;
                                            return Ok(None);
                                        }
                                        None => return Ok(None),
                                    }
                                }
                            }
                            self.alloc_values(count * 2)?;
                            let mut map = OrdMap::new();
                            {
                                let mut it = stack.drain(split..);
                                while let (Some(k), Some(v)) = (it.next(), it.next()) {
                                    let Some(key) = k.key() else {
                                        return body_error("map key is not a scalar", pos);
                                    };
                                    map.insert(key, v);
                                }
                            }
                            stack.push(Value::Map(map));
                        }
                        Op::MakeRecord(idx) => {
                            let fields = &pools.field_lists[idx as usize];
                            let count = fields.len();
                            self.alloc_record(count, fields.key_bytes)?;
                            let split = stack.len() - count;
                            let rec = if fields.is_sorted {
                                RecordVal::from_sorted_parts(
                                    Arc::clone(&fields.keys),
                                    stack.drain(split..).collect(),
                                )
                            } else {
                                RecordVal::from_pairs(
                                    fields.keys.iter().cloned().zip(stack.drain(split..)),
                                )
                            };
                            stack.push(Value::Record(rec));
                        }
                        Op::MakeVariant(idx) => {
                            let desc = &pools.variants[idx as usize];
                            self.alloc_variant(&desc.enum_name, &desc.tag, desc.has_payload)?;
                            let payload = if desc.has_payload {
                                Some(stack.pop().expect("variant payload on stack"))
                            } else {
                                None
                            };
                            stack.push(Value::variant_with_ordinal(
                                Arc::clone(&desc.enum_name),
                                Arc::clone(&desc.tag),
                                desc.ordinal,
                                payload,
                            ));
                        }
                        Op::GetField(idx) => {
                            let field = &pools.strings[idx as usize];
                            let rec_val = stack.pop().expect("record on stack");
                            let Value::Record(rec) = &rec_val else {
                                if let Value::Lazy(ref lazy) = rec_val {
                                    let lazy = lazy.clone();
                                    *frame_pc -= 1;
                                    match self.start_force(
                                        lazy,
                                        ForceTarget::Push,
                                        pos,
                                        frames,
                                        stack,
                                        base_depth,
                                    )? {
                                        Some(v) => {
                                            stack.push(v);
                                            return Ok(None);
                                        }
                                        None => return Ok(None),
                                    }
                                }
                                return body_error("value is not a record", pos);
                            };
                            let Some(val) = rec.get_arc(field) else {
                                return body_error(format!("record has no field :{field}"), pos);
                            };
                            stack.push(val.clone());
                        }
                        Op::SetFields(idx) => {
                            let keys = &pools.field_lists[idx as usize];
                            let count = keys.len();
                            let split = stack.len() - count;
                            let rec_idx = split - 1;
                            if let Value::Lazy(lazy) = &stack[rec_idx] {
                                let lazy = lazy.clone();
                                *frame_pc -= 1;
                                match self.start_force(
                                    lazy,
                                    ForceTarget::ReplaceSlot(rec_idx),
                                    pos,
                                    frames,
                                    stack,
                                    base_depth,
                                )? {
                                    Some(v) => {
                                        stack[rec_idx] = v;
                                        return Ok(None);
                                    }
                                    None => return Ok(None),
                                }
                            }
                            let rec_val =
                                std::mem::replace(&mut stack[rec_idx], Value::Bool(false));
                            let Some(mut rec) = rec_val.into_record() else {
                                stack.truncate(rec_idx);
                                return body_error("value is not a record", pos);
                            };
                            for k in keys.iter() {
                                if !rec.contains_key(k) {
                                    stack.truncate(rec_idx);
                                    return body_error(format!("record has no field :{k}"), pos);
                                }
                            }
                            if rec.is_unique() {
                                self.spend(keys.len() as u64)?;
                            } else {
                                let key_bytes: usize = rec.keys().map(|k| k.len()).sum();
                                self.spend(rec.len() as u64)?;
                                self.alloc_record(rec.len(), key_bytes)?;
                            }
                            for (k, v) in keys.iter().zip(stack.drain(split..)) {
                                rec.set_field(k, v);
                            }
                            stack[rec_idx] = Value::Record(rec);
                        }
                        Op::UpdateField(idx) => {
                            let field = &pools.strings[idx as usize];
                            let rec_idx = stack.len() - 2;
                            if let Value::Lazy(lazy) = &stack[rec_idx] {
                                let lazy = lazy.clone();
                                *frame_pc -= 1;
                                match self.start_force(
                                    lazy,
                                    ForceTarget::ReplaceSlot(rec_idx),
                                    pos,
                                    frames,
                                    stack,
                                    base_depth,
                                )? {
                                    Some(v) => {
                                        stack[rec_idx] = v;
                                        return Ok(None);
                                    }
                                    None => return Ok(None),
                                }
                            }
                            let callee = stack.pop().expect("update function on stack");
                            let rec_val = stack.pop().expect("record on stack");
                            let Some(rec) = rec_val.into_record() else {
                                return body_error("value is not a record", pos);
                            };
                            let Some(current) = rec.get(field).cloned() else {
                                return body_error(format!("record has no field :{field}"), pos);
                            };
                            frames.push(CallFrame::UpdateRecord(Box::new(UpdateRecordFrame {
                                record: rec,
                                field: Arc::clone(field),
                                pending: Some((callee, current)),
                                pos,
                            })));
                            self.depth = base_depth + frames.len();
                            return Ok(None);
                        }
                        Op::JumpIfFalse(target) => {
                            let cond = stack.pop().expect("condition on stack");
                            let Value::Bool(b) = cond else {
                                if let Value::Lazy(ref lazy) = cond {
                                    let lazy = lazy.clone();
                                    *frame_pc -= 1;
                                    match self.start_force(
                                        lazy,
                                        ForceTarget::Push,
                                        pos,
                                        frames,
                                        stack,
                                        base_depth,
                                    )? {
                                        Some(v) => {
                                            stack.push(v);
                                            return Ok(None);
                                        }
                                        None => return Ok(None),
                                    }
                                }
                                return body_error("condition is not a bool", pos);
                            };
                            if !b {
                                *frame_pc = target as usize;
                            }
                        }
                        Op::Jump(target) => {
                            *frame_pc = target as usize;
                        }
                        Op::TryMatch { rule, fail_target } => {
                            let scrut = stack.pop().expect("scrutinee on stack");
                            match match_rule_lazy(
                                &pools.pat_rules[rule as usize],
                                &scrut,
                                locals,
                                pos,
                            )? {
                                MatchOutcome::Matched => {}
                                MatchOutcome::Failed => {
                                    *frame_pc = fail_target as usize;
                                }
                                MatchOutcome::NeedForce(lazy) => {
                                    stack.push(scrut);
                                    *frame_pc -= 1;
                                    let _ = self.start_force(
                                        lazy,
                                        ForceTarget::Discard,
                                        pos,
                                        frames,
                                        stack,
                                        base_depth,
                                    )?;
                                    return Ok(None);
                                }
                            }
                        }
                        Op::NoMatch => {
                            return body_error("no match arm applies", pos);
                        }
                        Op::Fail => {
                            let val = stack.pop().expect("fail value on stack");
                            self.alloc(value_bytes(&val))?;
                            self.unwind_fail(val, frames, stack, base_depth)?;
                            return Ok(None);
                        }
                        Op::PushRecover(target) => {
                            handlers.push(HandlerFrame::Recover {
                                handler_pc: target as usize,
                                stack_len: stack.len(),
                            });
                        }
                        Op::PopRecover => {
                            let popped = handlers.pop();
                            debug_assert!(matches!(popped, Some(HandlerFrame::Recover { .. })));
                        }
                        Op::PushFinally(target) => {
                            handlers.push(HandlerFrame::Finally {
                                cleanup_pc: target as usize,
                                stack_len: stack.len(),
                            });
                        }
                        Op::PopFinallyNormal => {
                            let val = stack.pop().expect("finally normal result on stack");
                            let popped = handlers.pop();
                            let stack_len = match popped {
                                Some(HandlerFrame::Finally { stack_len, .. }) => stack_len,
                                _ => stack.len(),
                            };
                            handlers.push(HandlerFrame::FinallyRunning {
                                pending: FinallyPending::Return(val),
                                stack_len,
                            });
                        }
                        Op::EndFinally => {
                            let _ = stack.pop();
                            let popped = handlers.pop();
                            match popped {
                                Some(HandlerFrame::FinallyRunning {
                                    pending: FinallyPending::Return(val),
                                    ..
                                }) => {
                                    stack.push(val);
                                }
                                Some(HandlerFrame::FinallyRunning {
                                    pending: FinallyPending::Fail(err_val),
                                    ..
                                }) => {
                                    self.unwind_fail(err_val, frames, stack, base_depth)?;
                                    return Ok(None);
                                }
                                Some(HandlerFrame::FinallyRunning {
                                    pending: FinallyPending::TryNil,
                                    ..
                                }) => {
                                    return self.unwind_try_nil(frames, stack, base_depth);
                                }
                                _ => {}
                            }
                        }
                        Op::PushWith(idx) => {
                            let op_names = &pools.field_lists[idx as usize];
                            let count = op_names.len();
                            let split = stack.len() - count;
                            let mut entries = Vec::with_capacity(count);
                            for (op_name, handler_val) in op_names.iter().zip(stack.drain(split..))
                            {
                                entries.push((Arc::clone(op_name), handler_val));
                            }
                            handlers.push(HandlerFrame::With { handlers: entries });
                        }
                        Op::PopWith => {
                            let popped = handlers.pop();
                            debug_assert!(matches!(popped, Some(HandlerFrame::With { .. })));
                        }
                        Op::TryOption => {
                            let val = stack.pop().expect("option value on stack");
                            match &val {
                                Value::Option(Some(inner)) => {
                                    stack.push(Value::clone(inner));
                                }
                                Value::Option(None) => {
                                    return self.unwind_try_nil(frames, stack, base_depth);
                                }
                                Value::Lazy(lazy) => {
                                    let lazy = lazy.clone();
                                    *frame_pc -= 1;
                                    match self.start_force(
                                        lazy,
                                        ForceTarget::Push,
                                        pos,
                                        frames,
                                        stack,
                                        base_depth,
                                    )? {
                                        Some(v) => {
                                            stack.push(v);
                                            return Ok(None);
                                        }
                                        None => return Ok(None),
                                    }
                                }
                                _ => {
                                    return body_error("? expects an option value", pos);
                                }
                            }
                        }
                        Op::Decode(schema_idx) => {
                            let schema_idx = schema_idx as usize;
                            let val = stack.pop().expect("dyn value on stack");
                            match &val {
                                Value::Dyn(dyn_val) => {
                                    let schemas = Arc::clone(&self.program.dyn_schemas);
                                    let opaque_codecs = Arc::clone(&self.program.opaque_codecs);
                                    let handlers = Arc::clone(&self.program.opaque_codec_handlers);
                                    let Some(schema) = schemas.get(schema_idx) else {
                                        return body_error("decode schema index out of range", pos);
                                    };
                                    let decoded = crate::decode::decode_dyn(
                                        schema,
                                        dyn_val,
                                        &opaque_codecs,
                                        &handlers,
                                        |bytes| self.alloc(bytes),
                                    )?;
                                    stack.push(decoded);
                                }
                                Value::Lazy(lazy) => {
                                    let lazy = lazy.clone();
                                    *frame_pc -= 1;
                                    match self.start_force(
                                        lazy,
                                        ForceTarget::Push,
                                        pos,
                                        frames,
                                        stack,
                                        base_depth,
                                    )? {
                                        Some(v) => {
                                            stack.push(v);
                                            return Ok(None);
                                        }
                                        None => return Ok(None),
                                    }
                                }
                                _ => {
                                    return body_error("decode expects a dyn value", pos);
                                }
                            }
                        }
                        Op::Encode(schema_idx) => {
                            let schema_idx = schema_idx as usize;
                            let slot_idx = stack.len() - 1;
                            if self.program.chunks.may_create_lazy()
                                && contains_lazy(&stack[slot_idx])
                            {
                                *frame_pc -= 1;
                                let val = stack[slot_idx].clone();
                                self.start_deep_force(
                                    val,
                                    ForceTarget::ReplaceSlot(slot_idx),
                                    pos,
                                    frames,
                                    base_depth,
                                );
                                return Ok(None);
                            }
                            let val = stack.pop().expect("value on stack for encode");
                            let schemas = Arc::clone(&self.program.dyn_schemas);
                            let opaque_codecs = Arc::clone(&self.program.opaque_codecs);
                            let handlers = Arc::clone(&self.program.opaque_codec_handlers);
                            let Some(schema) = schemas.get(schema_idx) else {
                                return body_error("encode schema index out of range", pos);
                            };
                            let encoded = crate::decode::encode_dyn(
                                schema,
                                &val,
                                &opaque_codecs,
                                &handlers,
                                pos,
                                |bytes| self.alloc(bytes),
                            )?;
                            stack.push(encoded);
                        }
                        Op::CallBuiltin(b, argc) | Op::TailCallBuiltin(b, argc) => {
                            let is_tail = matches!(op, Op::TailCallBuiltin(_, _));
                            let count = usize::from(argc);
                            let split = stack.len() - count;
                            let fast = if b == Builtin::Cons {
                                self.try_builtin_cons_on_stack(&mut stack[split..], pos)
                            } else {
                                self.try_builtin_slice(b, &stack[split..], pos)
                            };
                            if let Some(res) = fast {
                                let res = res?;
                                if is_tail {
                                    stack.truncate(split);
                                    self.recycle_top_frame(frames);
                                    self.depth = base_depth + frames.len();
                                    if frames.is_empty() {
                                        return Ok(Some(VmStep::Done(res)));
                                    }
                                    stack.push(res);
                                    continue 'bytecode;
                                }
                                if count > 0 {
                                    stack[split] = res;
                                    stack.truncate(split + 1);
                                } else {
                                    stack.push(res);
                                }
                                continue;
                            }
                            let caller_idx = frames.len() - 1;
                            if self.may_create_lazy
                                && builtin_args_need_forcing(b, &stack[split..])
                                && self.force_builtin_args_on_stack(
                                    b, split, pos, frames, stack, base_depth,
                                )?
                            {
                                if let Some(CallFrame::Bytecode { pc: caller_pc, .. }) =
                                    frames.get_mut(caller_idx)
                                {
                                    *caller_pc -= 1;
                                }
                                return Ok(None);
                            }
                            if let Some(res) = self.try_builtin_slice(b, &stack[split..], pos) {
                                let res = res?;
                                if is_tail {
                                    stack.truncate(split);
                                    self.recycle_top_frame(frames);
                                    self.depth = base_depth + frames.len();
                                    if frames.is_empty() {
                                        return Ok(Some(VmStep::Done(res)));
                                    }
                                    stack.push(res);
                                    continue 'bytecode;
                                }
                                if count > 0 {
                                    stack[split] = res;
                                    stack.truncate(split + 1);
                                } else {
                                    stack.push(res);
                                }
                                return Ok(None);
                            }
                            let args = stack.split_off(split);
                            if can_await {
                                return self.invoke_builtin_in_vm(
                                    b, args, pos, frames, stack, base_depth, is_tail,
                                );
                            }
                            if let Some(res) = self.push_call(
                                Value::Func(Func(Callable::Builtin(b))),
                                args,
                                pos,
                                frames,
                                stack,
                                base_depth,
                                is_tail,
                                can_await,
                            )? {
                                return Ok(Some(VmStep::Done(res)));
                            }
                            return Ok(None);
                        }
                        Op::CallHostPure(idx, argc) | Op::TailCallHostPure(idx, argc) => {
                            let is_tail = matches!(op, Op::TailCallHostPure(_, _));
                            let idx = usize::from(idx);
                            let count = usize::from(argc);
                            let split = stack.len() - count;
                            if let Some(i) = self.first_boundary_lazy(&stack[split..]) {
                                let i = split + i;
                                *frame_pc -= 1;
                                let val = stack[i].clone();
                                self.start_deep_force(
                                    val,
                                    ForceTarget::ReplaceSlot(i),
                                    pos,
                                    frames,
                                    base_depth,
                                );
                                return Ok(None);
                            }
                            let res = self.call_host_pure(idx, &stack[split..], pos)?;
                            if is_tail {
                                stack.truncate(split);
                                self.recycle_top_frame(frames);
                                self.depth = base_depth + frames.len();
                                if frames.is_empty() {
                                    return Ok(Some(VmStep::Done(res)));
                                }
                                stack.push(res);
                                continue 'bytecode;
                            }
                            if count > 0 {
                                stack[split] = res;
                                stack.truncate(split + 1);
                            } else {
                                stack.push(res);
                            }
                        }
                        Op::CallGlobal(cid, argc) | Op::TailCallGlobal(cid, argc) => {
                            let is_tail = matches!(op, Op::TailCallGlobal(_, _));
                            let count = usize::from(argc);
                            let split = stack.len() - count;
                            let (reused, inherited_base) = if is_tail {
                                match frames.pop() {
                                    Some(old) => {
                                        self.release_frame(&old);
                                        match old {
                                            CallFrame::Bytecode {
                                                locals, stack_base, ..
                                            } => (locals, stack_base),
                                            _ => (Vec::new(), split),
                                        }
                                    }
                                    None => (Vec::new(), split),
                                }
                            } else {
                                if base_depth + frames.len() >= self.limits.max_depth {
                                    return body_error("recursion too deep", pos);
                                }
                                (self.take_spare_locals(), split)
                            };
                            let mut new_frame = self.make_frame_reusing(
                                cid,
                                &[],
                                stack.drain(split..),
                                pos,
                                reused,
                            )?;
                            if let CallFrame::Bytecode { stack_base, .. } = &mut new_frame {
                                *stack_base = inherited_base;
                            }
                            frames.push(new_frame);
                            self.depth = base_depth + frames.len();
                            continue 'bytecode;
                        }
                        Op::Call(argc) | Op::TailCall(argc) => {
                            let is_tail = matches!(op, Op::TailCall(_));
                            let count = usize::from(argc);
                            let split = stack.len() - count;
                            if let Value::Lazy(lazy) = &stack[split - 1] {
                                let lazy = lazy.clone();
                                *frame_pc -= 1;
                                match self.start_force(
                                    lazy,
                                    ForceTarget::ReplaceSlot(split - 1),
                                    pos,
                                    frames,
                                    stack,
                                    base_depth,
                                )? {
                                    Some(v) => {
                                        stack[split - 1] = v;
                                        return Ok(None);
                                    }
                                    None => return Ok(None),
                                }
                            }
                            if let Value::Func(Func(Callable::Builtin(b))) = &stack[split - 1] {
                                let b = *b;
                                if let Some(res) = self.try_builtin_slice(b, &stack[split..], pos) {
                                    let res = res?;
                                    stack.truncate(split - 1);
                                    if is_tail {
                                        self.drop_top_frame(frames);
                                        self.depth = base_depth + frames.len();
                                        if frames.is_empty() {
                                            return Ok(Some(VmStep::Done(res)));
                                        }
                                        stack.push(res);
                                        return Ok(None);
                                    }
                                    stack.push(res);
                                    continue;
                                }
                                let caller_idx = frames.len() - 1;
                                if self.may_create_lazy
                                    && builtin_args_need_forcing(b, &stack[split..])
                                    && self.force_builtin_args_on_stack(
                                        b, split, pos, frames, stack, base_depth,
                                    )?
                                {
                                    if let Some(CallFrame::Bytecode { pc: caller_pc, .. }) =
                                        frames.get_mut(caller_idx)
                                    {
                                        *caller_pc -= 1;
                                    }
                                    return Ok(None);
                                }
                                if let Some(res) = self.try_builtin_slice(b, &stack[split..], pos) {
                                    let res = res?;
                                    stack.truncate(split - 1);
                                    if is_tail {
                                        self.drop_top_frame(frames);
                                        self.depth = base_depth + frames.len();
                                        if frames.is_empty() {
                                            return Ok(Some(VmStep::Done(res)));
                                        }
                                        stack.push(res);
                                        return Ok(None);
                                    }
                                    stack.push(res);
                                    return Ok(None);
                                }
                            }
                            if let Value::Func(Func(Callable::Closure {
                                chunk_id: cid,
                                captures,
                            })) = &stack[split - 1]
                            {
                                let cid = *cid;
                                let captures = captures.clone();
                                let (reused, inherited_base) = if is_tail {
                                    match frames.pop() {
                                        Some(old) => {
                                            self.release_frame(&old);
                                            match old {
                                                CallFrame::Bytecode {
                                                    locals, stack_base, ..
                                                } => (locals, stack_base),
                                                _ => (Vec::new(), split - 1),
                                            }
                                        }
                                        None => (Vec::new(), split - 1),
                                    }
                                } else {
                                    if base_depth + frames.len() >= self.limits.max_depth {
                                        return body_error("recursion too deep", pos);
                                    }
                                    (self.take_spare_locals(), split - 1)
                                };
                                let mut new_frame = self.make_frame_reusing(
                                    cid,
                                    &captures,
                                    stack.drain(split..),
                                    pos,
                                    reused,
                                )?;
                                if let CallFrame::Bytecode { stack_base, .. } = &mut new_frame {
                                    *stack_base = inherited_base;
                                }
                                stack.pop();
                                frames.push(new_frame);
                                self.depth = base_depth + frames.len();
                                continue 'bytecode;
                            }
                            let args = stack.split_off(split);
                            let callee = stack.pop().expect("callee on stack");
                            if let Value::Func(Func(Callable::Command(ref name))) = callee {
                                return self.dispatch_command(
                                    Arc::clone(name),
                                    args,
                                    pos,
                                    frames,
                                    stack,
                                    base_depth,
                                    is_tail,
                                    can_await,
                                );
                            }
                            if can_await {
                                if let Value::Func(Func(Callable::Builtin(b))) = &callee {
                                    return self.invoke_builtin_in_vm(
                                        *b, args, pos, frames, stack, base_depth, is_tail,
                                    );
                                }
                            }
                            if let Some(res) = self.push_call(
                                callee, args, pos, frames, stack, base_depth, is_tail, can_await,
                            )? {
                                return Ok(Some(VmStep::Done(res)));
                            }
                            return Ok(None);
                        }
                        Op::Return => {
                            let res = stack.pop().expect("return value on stack");
                            self.recycle_top_frame(frames);
                            self.depth = base_depth + frames.len();
                            if frames.is_empty() {
                                return Ok(Some(VmStep::Done(res)));
                            }
                            stack.push(res);
                            continue 'bytecode;
                        }
                    }
                }
            }
        }
    }
}

fn lookup_with_handler(frames: &[CallFrame], op: &str) -> Option<(Value, usize, usize)> {
    let mut fi = frames.len();
    let mut max_handlers: Option<usize> = None;
    while fi > 0 {
        fi -= 1;
        match &frames[fi] {
            CallFrame::Bytecode { handlers, .. } => {
                let limit = max_handlers.take().unwrap_or(handlers.len());
                for hi in (0..limit).rev() {
                    if let HandlerFrame::With { handlers: entries } = &handlers[hi] {
                        for (name, handler) in entries.iter().rev() {
                            if name.as_ref() == op {
                                return Some((handler.clone(), fi, hi));
                            }
                        }
                    }
                }
            }
            CallFrame::WithScope {
                resume_frame,
                resume_handler_len,
            } => {
                if *resume_handler_len == 0 {
                    fi = *resume_frame;
                    max_handlers = None;
                } else {
                    fi = *resume_frame + 1;
                    max_handlers = Some(*resume_handler_len);
                }
            }
            _ => {}
        }
    }
    None
}

enum MatchValue<'a> {
    Borrowed(&'a Value),
    Owned(Value),
}

impl MatchValue<'_> {
    fn as_value(&self) -> &Value {
        match self {
            MatchValue::Borrowed(v) => v,
            MatchValue::Owned(v) => v,
        }
    }

    fn into_value(self) -> Value {
        match self {
            MatchValue::Borrowed(v) => v.clone(),
            MatchValue::Owned(v) => v,
        }
    }
}

enum MatchTask<'a> {
    Check(u32, MatchValue<'a>),
    Fail,
}

fn schedule_record_fields<'a>(
    fields: &[(Arc<str>, u32)],
    scrut: MatchValue<'a>,
    walk: &mut Traversal<MatchTask<'a>, Infallible>,
) -> bool {
    let Value::Record(rec) = scrut.as_value() else {
        return false;
    };
    let missing_at = fields.iter().position(|(k, _)| !rec.contains_key(k));
    if missing_at == Some(0) {
        return false;
    }
    let present = match missing_at {
        Some(idx) => {
            walk.enter(MatchTask::Fail);
            &fields[..idx]
        }
        None => fields,
    };
    match &scrut {
        MatchValue::Borrowed(Value::Record(rec)) => {
            walk.enter_all(
                present
                    .iter()
                    .map(|(k, r)| MatchTask::Check(*r, MatchValue::Borrowed(&rec[k]))),
            );
        }
        MatchValue::Owned(Value::Record(rec)) => {
            walk.enter_all(
                present
                    .iter()
                    .map(|(k, r)| MatchTask::Check(*r, MatchValue::Owned(rec[k].clone()))),
            );
        }
        _ => unreachable!(),
    }
    true
}

enum MatchOutcome {
    Matched,
    Failed,
    NeedForce(LazyVal),
}

fn match_step<'a>(
    rule: &PatRule,
    node_idx: u32,
    scrut: MatchValue<'a>,
    locals: &mut [Value],
    walk: &mut Traversal<MatchTask<'a>, Infallible>,
    pos: Pos,
) -> Result<MatchOutcome, Stop> {
    match (&rule.nodes[node_idx as usize], scrut.as_value()) {
        (PatRuleNode::Wild, _) => Ok(MatchOutcome::Matched),
        (PatRuleNode::Var(slot), _) => {
            locals[usize::from(*slot)] = scrut.into_value();
            Ok(MatchOutcome::Matched)
        }
        (PatRuleNode::As(slot, inner), _) => {
            locals[usize::from(*slot)] = scrut.as_value().clone();
            walk.enter(MatchTask::Check(*inner, scrut));
            Ok(MatchOutcome::Matched)
        }
        (_, Value::Lazy(lazy)) => {
            let guard = lazy.0.lock().unwrap_or_else(|e| e.into_inner());
            match &*guard {
                LazyState::Evaluated(v) => {
                    walk.enter(MatchTask::Check(node_idx, MatchValue::Owned(v.clone())));
                    Ok(MatchOutcome::Matched)
                }
                LazyState::Evaluating(_) => body_error("cyclic lazy evaluation", pos),
                LazyState::Unevaluated(_) => Ok(MatchOutcome::NeedForce(lazy.clone())),
            }
        }
        (PatRuleNode::Int(a), Value::Int(b)) => Ok(if a == b {
            MatchOutcome::Matched
        } else {
            MatchOutcome::Failed
        }),
        (PatRuleNode::Bool(a), Value::Bool(b)) => Ok(if a == b {
            MatchOutcome::Matched
        } else {
            MatchOutcome::Failed
        }),
        (PatRuleNode::Char(a), Value::Char(b)) => Ok(if a == b {
            MatchOutcome::Matched
        } else {
            MatchOutcome::Failed
        }),
        (PatRuleNode::Text(a), Value::Text(b)) => Ok(if a == b {
            MatchOutcome::Matched
        } else {
            MatchOutcome::Failed
        }),
        (PatRuleNode::Unit, Value::Unit) => Ok(MatchOutcome::Matched),
        (PatRuleNode::Nil, Value::Option(None)) => Ok(MatchOutcome::Matched),
        (PatRuleNode::Some(inner), Value::Option(Some(_))) => {
            let next = match &scrut {
                MatchValue::Borrowed(Value::Option(Some(x))) => MatchValue::Borrowed(x),
                MatchValue::Owned(Value::Option(Some(x))) => MatchValue::Owned((**x).clone()),
                _ => unreachable!(),
            };
            walk.enter(MatchTask::Check(*inner, next));
            Ok(MatchOutcome::Matched)
        }
        (PatRuleNode::Some(_), Value::Option(None)) => Ok(MatchOutcome::Failed),
        (PatRuleNode::Some(inner), _) => {
            walk.enter(MatchTask::Check(*inner, scrut));
            Ok(MatchOutcome::Matched)
        }
        (PatRuleNode::Ok(inner), Value::Result(Ok(_))) => {
            let next = match &scrut {
                MatchValue::Borrowed(Value::Result(Ok(x))) => MatchValue::Borrowed(x),
                MatchValue::Owned(Value::Result(Ok(x))) => MatchValue::Owned((**x).clone()),
                _ => unreachable!(),
            };
            walk.enter(MatchTask::Check(*inner, next));
            Ok(MatchOutcome::Matched)
        }
        (PatRuleNode::Ok(_), _) => Ok(MatchOutcome::Failed),
        (PatRuleNode::Err(inner), Value::Result(Err(_))) => {
            let next = match &scrut {
                MatchValue::Borrowed(Value::Result(Err(x))) => MatchValue::Borrowed(x),
                MatchValue::Owned(Value::Result(Err(x))) => MatchValue::Owned((**x).clone()),
                _ => unreachable!(),
            };
            walk.enter(MatchTask::Check(*inner, next));
            Ok(MatchOutcome::Matched)
        }
        (PatRuleNode::Err(_), _) => Ok(MatchOutcome::Failed),
        (PatRuleNode::EmptyList, Value::List(l)) => Ok(if l.is_empty() {
            MatchOutcome::Matched
        } else {
            MatchOutcome::Failed
        }),
        (PatRuleNode::Cons(head, tail), Value::List(_)) => match &scrut {
            MatchValue::Borrowed(Value::List(l)) => match l.head() {
                Some(first) => {
                    walk.enter(MatchTask::Check(
                        *tail,
                        MatchValue::Owned(Value::List(l.tail())),
                    ));
                    walk.enter(MatchTask::Check(*head, MatchValue::Borrowed(first)));
                    Ok(MatchOutcome::Matched)
                }
                None => Ok(MatchOutcome::Failed),
            },
            MatchValue::Owned(Value::List(l)) => match l.head() {
                Some(first) => {
                    let first_owned = first.clone();
                    let tail_owned = Value::List(l.tail());
                    walk.enter(MatchTask::Check(*tail, MatchValue::Owned(tail_owned)));
                    walk.enter(MatchTask::Check(*head, MatchValue::Owned(first_owned)));
                    Ok(MatchOutcome::Matched)
                }
                None => Ok(MatchOutcome::Failed),
            },
            _ => unreachable!(),
        },
        (PatRuleNode::Tuple(rules), Value::Tuple(items)) => {
            if rules.len() != items.len() {
                return Ok(MatchOutcome::Failed);
            }
            match &scrut {
                MatchValue::Borrowed(Value::Tuple(items)) => {
                    walk.enter_all(
                        rules
                            .iter()
                            .zip(items.iter())
                            .map(|(&r, item)| MatchTask::Check(r, MatchValue::Borrowed(item))),
                    );
                }
                MatchValue::Owned(Value::Tuple(items)) => {
                    walk.enter_all(
                        rules
                            .iter()
                            .zip(items.iter())
                            .map(|(&r, item)| MatchTask::Check(r, MatchValue::Owned(item.clone()))),
                    );
                }
                _ => unreachable!(),
            }
            Ok(MatchOutcome::Matched)
        }
        (PatRuleNode::Record(fields), Value::Record(_)) => {
            Ok(if schedule_record_fields(fields, scrut, walk) {
                MatchOutcome::Matched
            } else {
                MatchOutcome::Failed
            })
        }
        (
            PatRuleNode::Variant {
                enum_name: pat_enum,
                tag: pat_tag,
                payload: pat_payload,
            },
            Value::Variant(variant),
        ) => {
            if (!Arc::ptr_eq(pat_enum, &variant.enum_name) && pat_enum != &variant.enum_name)
                || (!Arc::ptr_eq(pat_tag, &variant.tag) && pat_tag != &variant.tag)
            {
                return Ok(MatchOutcome::Failed);
            }
            match (pat_payload, &variant.payload) {
                (None, None) => Ok(MatchOutcome::Matched),
                (Some(inner), Some(_)) => {
                    let next = match &scrut {
                        MatchValue::Borrowed(Value::Variant(v)) => {
                            MatchValue::Borrowed(v.payload.as_ref().expect("checked Some"))
                        }
                        MatchValue::Owned(Value::Variant(v)) => {
                            MatchValue::Owned(v.payload.as_ref().expect("checked Some").clone())
                        }
                        _ => unreachable!(),
                    };
                    walk.enter(MatchTask::Check(*inner, next));
                    Ok(MatchOutcome::Matched)
                }
                _ => Ok(MatchOutcome::Failed),
            }
        }
        (PatRuleNode::TypeCheck(bt, inner), val) => {
            if !bt.matches_value(val) {
                return Ok(MatchOutcome::Failed);
            }
            walk.enter(MatchTask::Check(*inner, scrut));
            Ok(MatchOutcome::Matched)
        }
        _ => Ok(MatchOutcome::Failed),
    }
}

fn match_rule_lazy(
    rule: &PatRule,
    v: &Value,
    locals: &mut [Value],
    pos: Pos,
) -> Result<MatchOutcome, Stop> {
    let mut node_idx = rule.root;
    let mut scrut = MatchValue::Borrowed(v);
    loop {
        match (&rule.nodes[node_idx as usize], scrut.as_value()) {
            (PatRuleNode::Wild, _) => return Ok(MatchOutcome::Matched),
            (PatRuleNode::Var(slot), _) => {
                locals[usize::from(*slot)] = scrut.into_value();
                return Ok(MatchOutcome::Matched);
            }
            (PatRuleNode::As(slot, inner), _) => {
                locals[usize::from(*slot)] = scrut.as_value().clone();
                node_idx = *inner;
                continue;
            }
            (_, Value::Lazy(lazy)) => {
                let next = {
                    let guard = lazy.0.lock().unwrap_or_else(|e| e.into_inner());
                    match &*guard {
                        LazyState::Evaluated(inner) => MatchValue::Owned(inner.clone()),
                        LazyState::Evaluating(_) => {
                            return body_error("cyclic lazy evaluation", pos);
                        }
                        LazyState::Unevaluated(_) => {
                            return Ok(MatchOutcome::NeedForce(lazy.clone()));
                        }
                    }
                };
                scrut = next;
                continue;
            }
            (PatRuleNode::Int(a), Value::Int(b)) => {
                return Ok(if a == b {
                    MatchOutcome::Matched
                } else {
                    MatchOutcome::Failed
                });
            }
            (PatRuleNode::Bool(a), Value::Bool(b)) => {
                return Ok(if a == b {
                    MatchOutcome::Matched
                } else {
                    MatchOutcome::Failed
                });
            }
            (PatRuleNode::Char(a), Value::Char(b)) => {
                return Ok(if a == b {
                    MatchOutcome::Matched
                } else {
                    MatchOutcome::Failed
                });
            }
            (PatRuleNode::Text(a), Value::Text(b)) => {
                return Ok(if a == b {
                    MatchOutcome::Matched
                } else {
                    MatchOutcome::Failed
                });
            }
            (PatRuleNode::Unit, Value::Unit) | (PatRuleNode::Nil, Value::Option(None)) => {
                return Ok(MatchOutcome::Matched);
            }
            (PatRuleNode::EmptyList, Value::List(l)) => {
                return Ok(if l.is_empty() {
                    MatchOutcome::Matched
                } else {
                    MatchOutcome::Failed
                });
            }
            (PatRuleNode::Some(inner), Value::Option(Some(_))) => {
                let next = match &scrut {
                    MatchValue::Borrowed(Value::Option(Some(x))) => MatchValue::Borrowed(x),
                    MatchValue::Owned(Value::Option(Some(x))) => MatchValue::Owned((**x).clone()),
                    _ => unreachable!(),
                };
                scrut = next;
                node_idx = *inner;
                continue;
            }
            (PatRuleNode::Some(_), Value::Option(None)) => return Ok(MatchOutcome::Failed),
            (PatRuleNode::Some(inner), _) => {
                node_idx = *inner;
                continue;
            }
            (PatRuleNode::Ok(inner), Value::Result(Ok(_))) => {
                let next = match &scrut {
                    MatchValue::Borrowed(Value::Result(Ok(x))) => MatchValue::Borrowed(x),
                    MatchValue::Owned(Value::Result(Ok(x))) => MatchValue::Owned((**x).clone()),
                    _ => unreachable!(),
                };
                scrut = next;
                node_idx = *inner;
                continue;
            }
            (PatRuleNode::Ok(_), _) => return Ok(MatchOutcome::Failed),
            (PatRuleNode::Err(inner), Value::Result(Err(_))) => {
                let next = match &scrut {
                    MatchValue::Borrowed(Value::Result(Err(x))) => MatchValue::Borrowed(x),
                    MatchValue::Owned(Value::Result(Err(x))) => MatchValue::Owned((**x).clone()),
                    _ => unreachable!(),
                };
                scrut = next;
                node_idx = *inner;
                continue;
            }
            (PatRuleNode::Err(_), _) => return Ok(MatchOutcome::Failed),
            (
                PatRuleNode::Variant {
                    enum_name: pat_enum,
                    tag: pat_tag,
                    payload: pat_payload,
                },
                Value::Variant(variant),
            ) => {
                if (!Arc::ptr_eq(pat_enum, &variant.enum_name) && pat_enum != &variant.enum_name)
                    || (!Arc::ptr_eq(pat_tag, &variant.tag) && pat_tag != &variant.tag)
                {
                    return Ok(MatchOutcome::Failed);
                }
                match (pat_payload, &variant.payload) {
                    (None, None) => return Ok(MatchOutcome::Matched),
                    (Some(inner), Some(_)) => {
                        let next = match &scrut {
                            MatchValue::Borrowed(Value::Variant(v)) => {
                                MatchValue::Borrowed(v.payload.as_ref().expect("checked Some"))
                            }
                            MatchValue::Owned(Value::Variant(v)) => {
                                MatchValue::Owned(v.payload.as_ref().expect("checked Some").clone())
                            }
                            _ => unreachable!(),
                        };
                        scrut = next;
                        node_idx = *inner;
                        continue;
                    }
                    _ => return Ok(MatchOutcome::Failed),
                }
            }
            (PatRuleNode::TypeCheck(bt, inner), val) => {
                if !bt.matches_value(val) {
                    return Ok(MatchOutcome::Failed);
                }
                node_idx = *inner;
                continue;
            }
            (
                PatRuleNode::Cons(_, _) | PatRuleNode::Tuple(_) | PatRuleNode::Record(_),
                _,
            ) => break,
            _ => return Ok(MatchOutcome::Failed),
        }
    }

    let mut walk: Traversal<MatchTask<'_>, Infallible> = Traversal::new();
    match match_step(rule, node_idx, scrut, locals, &mut walk, pos)? {
        MatchOutcome::Matched => {}
        other => return Ok(other),
    }
    while let Some(event) = walk.next() {
        let task = match event {
            Event::Enter(t) => t,
            Event::Exit(never) => match never {},
        };
        match task {
            MatchTask::Fail => return Ok(MatchOutcome::Failed),
            MatchTask::Check(r, scrut) => {
                match match_step(rule, r, scrut, locals, &mut walk, pos)? {
                    MatchOutcome::Matched => {}
                    other => return Ok(other),
                }
            }
        }
    }
    Ok(MatchOutcome::Matched)
}

#[cfg(test)]
fn match_rule(rule: &PatRule, v: &Value, locals: &mut [Value]) -> bool {
    matches!(
        match_rule_lazy(rule, v, locals, Pos::default()),
        Ok(MatchOutcome::Matched)
    )
}

fn key_bytes(k: &Key) -> usize {
    let base = std::mem::size_of::<Key>();
    match k {
        Key::Text(s) => base.saturating_add(s.len()),
        Key::Opaque(o) => base.saturating_add(o.heap_bytes()),
        Key::Variant(_) => base.saturating_add(k.heap_bytes()),
        _ => base,
    }
}

fn value_own_bytes<'a>(v: &'a Value, walk: &mut Traversal<&'a Value, Infallible>) -> usize {
    let base = std::mem::size_of::<Value>();
    match v {
        Value::Text(s) => base.saturating_add(s.len()),
        Value::Opaque(o) => base.saturating_add(o.heap_bytes()),
        Value::Dyn(d) => base
            .saturating_add(std::mem::size_of::<crate::dyn_val::DynVal>())
            .saturating_add(d.heap_bytes()),
        Value::Option(Some(inner)) => {
            walk.enter(inner);
            base
        }
        Value::Result(Ok(inner) | Err(inner)) => {
            walk.enter(inner);
            base
        }
        Value::List(l) => {
            for item in l.as_slice() {
                walk.enter(item);
            }
            base
        }
        Value::Tuple(items) => {
            for item in items.iter() {
                walk.enter(item);
            }
            base
        }
        Value::Map(m) => {
            let mut acc = base;
            for (k, val) in m.iter() {
                acc = acc.saturating_add(key_bytes(k));
                walk.enter(val);
            }
            acc
        }
        Value::Set(s) => s
            .iter()
            .fold(base, |acc, k| acc.saturating_add(key_bytes(k))),
        Value::Record(r) => {
            let mut acc = base;
            for (k, val) in r.iter() {
                acc = acc.saturating_add(k.len());
                walk.enter(val);
            }
            acc
        }
        Value::Variant(var) => {
            let b = base
                .saturating_add(var.enum_name.len())
                .saturating_add(var.tag.len());
            if let Some(p) = var.payload.as_ref() {
                walk.enter(p);
            }
            b
        }
        _ => base,
    }
}

fn value_bytes(v: &Value) -> usize {
    let mut walk: Traversal<&Value, Infallible> = Traversal::new();
    let mut total = value_own_bytes(v, &mut walk);
    while let Some(event) = walk.next() {
        let val = match event {
            Event::Enter(val) => val,
            Event::Exit(never) => match never {},
        };
        total = total.saturating_add(value_own_bytes(val, &mut walk));
    }
    total
}

#[cfg(test)]
mod record_vm_tests {
    use super::*;
    use crate::budget::{Budget, BudgetExceeded};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CapBudget {
        limit: usize,
        used: AtomicUsize,
    }

    impl CapBudget {
        fn new(limit: usize) -> Self {
            Self {
                limit,
                used: AtomicUsize::new(0),
            }
        }
    }

    impl Budget for CapBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            let prev = self.used.fetch_add(bytes, Ordering::SeqCst);
            if prev.saturating_add(bytes) > self.limit {
                self.used.fetch_sub(bytes, Ordering::SeqCst);
                return Err(BudgetExceeded);
            }
            Ok(())
        }

        fn release(&self, bytes: usize) {
            self.used.fetch_sub(bytes, Ordering::SeqCst);
        }
    }

    fn make_chunk_with(
        params_count: u16,
        locals_count: u16,
        build: impl FnOnce(&mut crate::bytecode::ChunkPools) -> Vec<Op>,
    ) -> Chunk {
        let mut pools = crate::bytecode::ChunkPools::default();
        let code = build(&mut pools);
        let positions = vec![Pos::default(); code.len()];
        Chunk {
            params_count,
            locals_count,
            code,
            positions,
            pools,
            source: None,
            has_effects: false,
        }
    }

    fn make_chunk(params_count: u16, locals_count: u16, code: Vec<Op>) -> Chunk {
        make_chunk_with(params_count, locals_count, |_| code)
    }

    fn make_program(chunks: Vec<Chunk>) -> Program {
        Program::from_bytecode(
            Arc::from("test"),
            Arc::new(ChunkSet::new(chunks)),
            0,
            Vec::new(),
            Vec::new(),
        )
    }

    #[test]
    fn given_make_record_and_get_field_ops_when_run_then_returns_field_value() {
        let prog = make_program(vec![make_chunk_with(0, 0, |p| {
            vec![
                Op::LoadText(p.add_string(Arc::from("ada"))),
                Op::LoadInt(30),
                Op::MakeRecord(p.add_field_list(vec![Arc::from("name"), Arc::from("age")])),
                Op::GetField(p.add_string(Arc::from("age"))),
                Op::Return,
            ]
        })]);
        let (res, _) = run(&prog, vec![], 1000);
        assert_eq!(res.unwrap(), Value::Int(30));
    }

    #[test]
    fn given_set_fields_op_when_run_then_returns_updated_record_preserving_other_fields() {
        let prog = make_program(vec![make_chunk_with(0, 0, |p| {
            vec![
                Op::LoadText(p.add_string(Arc::from("ada"))),
                Op::LoadInt(30),
                Op::MakeRecord(p.add_field_list(vec![Arc::from("name"), Arc::from("age")])),
                Op::LoadInt(31),
                Op::SetFields(p.add_field_list(vec![Arc::from("age")])),
                Op::Return,
            ]
        })]);
        let (res, _) = run(&prog, vec![], 1000);
        let mut expected = BTreeMap::new();
        expected.insert(Arc::from("age"), Value::Int(31));
        expected.insert(Arc::from("name"), Value::text("ada"));
        assert_eq!(res.unwrap(), Value::record(expected));
    }

    #[test]
    fn given_set_fields_op_with_unknown_field_when_run_then_returns_body_error() {
        let prog = make_program(vec![make_chunk_with(0, 0, |p| {
            vec![
                Op::LoadInt(30),
                Op::MakeRecord(p.add_field_list(vec![Arc::from("age")])),
                Op::LoadInt(31),
                Op::SetFields(p.add_field_list(vec![Arc::from("nmae")])),
                Op::Return,
            ]
        })]);
        let (res, _) = run(&prog, vec![], 1000);
        assert!(matches!(res, Err(Stop::Body(msg, _, _)) if msg.contains("nmae")));
    }

    #[test]
    fn given_update_field_op_when_run_then_calls_fn_via_update_record_frame_and_updates_field() {
        let inc_chunk = make_chunk(
            1,
            1,
            vec![
                Op::LoadBuiltin(Builtin::Add),
                Op::LoadLocal(0),
                Op::LoadInt(1),
                Op::Call(2),
                Op::Return,
            ],
        );
        let entry_chunk = make_chunk_with(0, 0, |p| {
            vec![
                Op::LoadText(p.add_string(Arc::from("ada"))),
                Op::LoadInt(30),
                Op::MakeRecord(p.add_field_list(vec![Arc::from("name"), Arc::from("age")])),
                Op::LoadGlobal(1),
                Op::UpdateField(p.add_string(Arc::from("age"))),
                Op::Return,
            ]
        });
        let prog = make_program(vec![entry_chunk, inc_chunk]);
        let (res, _) = run(&prog, vec![], 1000);
        let mut expected = BTreeMap::new();
        expected.insert(Arc::from("age"), Value::Int(31));
        expected.insert(Arc::from("name"), Value::text("ada"));
        assert_eq!(res.unwrap(), Value::record(expected));
    }

    #[test]
    fn given_pat_rule_record_when_matched_against_superset_record_then_binds_and_matches() {
        let prog = make_program(vec![make_chunk_with(0, 1, |p| {
            vec![
                Op::LoadText(p.add_string(Arc::from("ada"))),
                Op::LoadInt(30),
                Op::MakeRecord(p.add_field_list(vec![Arc::from("name"), Arc::from("age")])),
                Op::TryMatch {
                    rule: p.add_pat_rule(PatRule {
                        nodes: vec![
                            PatRuleNode::Var(0),
                            PatRuleNode::Record(vec![(Arc::from("age"), 0)]),
                        ],
                        root: 1,
                    }),
                    fail_target: 6,
                },
                Op::LoadLocal(0),
                Op::Return,
                Op::NoMatch,
            ]
        })]);
        let (res, _) = run(&prog, vec![], 1000);
        assert_eq!(res.unwrap(), Value::Int(30));
    }

    #[test]
    fn given_record_ops_under_tight_budget_when_run_then_budget_exceeded_stops_execution() {
        let prog = make_program(vec![make_chunk_with(0, 0, |p| {
            vec![
                Op::LoadInt(1),
                Op::LoadInt(2),
                Op::MakeRecord(p.add_field_list(vec![Arc::from("a"), Arc::from("b")])),
                Op::Return,
            ]
        })]);
        let budget = CapBudget::new(1);
        let limits = Limits::unbounded(1000).with_budget(&budget);
        let (res, _) = run_with(&prog, vec![], &limits);
        assert!(matches!(res, Err(Stop::Memory)));
    }

    #[test]
    fn given_update_field_with_io_command_callback_when_stepped_and_resumed_then_suspends_update_record_frame_and_completes(
    ) {
        let cb_chunk = make_chunk_with(1, 1, |p| {
            vec![
                Op::LoadCommand(p.add_string(Arc::from("bump"))),
                Op::LoadLocal(0),
                Op::Call(1),
                Op::Return,
            ]
        });
        let entry_chunk = make_chunk_with(0, 0, |p| {
            vec![
                Op::LoadText(p.add_string(Arc::from("ada"))),
                Op::LoadInt(30),
                Op::MakeRecord(p.add_field_list(vec![Arc::from("name"), Arc::from("age")])),
                Op::LoadGlobal(1),
                Op::UpdateField(p.add_string(Arc::from("age"))),
                Op::Return,
            ]
        });
        let prog = make_program(vec![entry_chunk, cb_chunk]);
        let limits = Limits::unbounded(1000);
        let mut m = Machine::with_used(&prog, &limits, 0);
        let step = m.call_top_step(vec![]).unwrap();
        let VmStep::Suspend {
            pending,
            frames,
            stack,
        } = step
        else {
            panic!("expected VmStep::Suspend");
        };
        assert!(matches!(
            pending,
            PendingIo::Command { name, args } if name.as_ref() == "bump" && args == [Value::Int(30)]
        ));
        assert!(frames
            .iter()
            .any(|f| matches!(f, CallFrame::UpdateRecord(frame) if frame.pending.is_none() && frame.field.as_ref() == "age")));

        let resumed = m.resume_frames_step(frames, stack, Value::Int(31)).unwrap();
        m.release_all();
        let VmStep::Done(val) = resumed else {
            panic!("expected VmStep::Done");
        };
        let mut expected = BTreeMap::new();
        expected.insert(Arc::from("age"), Value::Int(31));
        expected.insert(Arc::from("name"), Value::text("ada"));
        assert_eq!(val, Value::record(expected));
    }

    #[test]
    fn given_make_variant_unit_and_payload_ops_when_run_then_produces_variant_values() {
        use crate::bytecode::VariantDesc;
        let unit_prog = make_program(vec![make_chunk_with(0, 0, |p| {
            vec![
                Op::MakeVariant(p.add_variant(VariantDesc {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Pending"),
                    ordinal: 0,
                    has_payload: false,
                })),
                Op::Return,
            ]
        })]);
        let (res, _) = run(&unit_prog, vec![], 1000);
        assert_eq!(res.unwrap(), Value::variant("Event", "Pending", None));

        let payload_prog = make_program(vec![make_chunk_with(0, 0, |p| {
            vec![
                Op::LoadText(p.add_string(Arc::from("a@example.test"))),
                Op::MakeRecord(p.add_field_list(vec![Arc::from("email")])),
                Op::MakeVariant(p.add_variant(VariantDesc {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Signup"),
                    ordinal: 1,
                    has_payload: true,
                })),
                Op::Return,
            ]
        })]);
        let (res, _) = run(&payload_prog, vec![], 1000);
        let mut fields = BTreeMap::new();
        fields.insert(Arc::from("email"), Value::text("a@example.test"));
        assert_eq!(
            res.unwrap(),
            Value::variant("Event", "Signup", Some(Value::record(fields)))
        );
    }

    #[test]
    fn given_make_variant_under_tight_budget_when_run_then_budget_exceeded_stops_execution() {
        use crate::bytecode::VariantDesc;
        let unit_prog = make_program(vec![make_chunk_with(0, 0, |p| {
            vec![
                Op::MakeVariant(p.add_variant(VariantDesc {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Pending"),
                    ordinal: 0,
                    has_payload: false,
                })),
                Op::Return,
            ]
        })]);
        let budget = CapBudget::new(1);
        let limits = Limits::unbounded(1000).with_budget(&budget);
        let (res, _) = run_with(&unit_prog, vec![], &limits);
        assert!(matches!(res, Err(Stop::Memory)));

        let payload_prog = make_program(vec![make_chunk_with(0, 0, |p| {
            vec![
                Op::LoadInt(7),
                Op::MakeVariant(p.add_variant(VariantDesc {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Id"),
                    ordinal: 1,
                    has_payload: true,
                })),
                Op::Return,
            ]
        })]);
        let budget2 = CapBudget::new(4);
        let limits2 = Limits::unbounded(1000).with_budget(&budget2);
        let (res2, _) = run_with(&payload_prog, vec![], &limits2);
        assert!(matches!(res2, Err(Stop::Memory)));
    }

    #[test]
    fn given_pat_rule_variant_when_matched_then_checks_enum_tag_and_nested_payload_binding() {
        let prog = make_program(vec![make_chunk_with(1, 2, |p| {
            vec![
                Op::LoadLocal(0),
                Op::TryMatch {
                    rule: p.add_pat_rule(PatRule::leaf(PatRuleNode::Variant {
                        enum_name: Arc::from("Event"),
                        tag: Arc::from("Pending"),
                        payload: None,
                    })),
                    fail_target: 4,
                },
                Op::LoadText(p.add_string(Arc::from("waiting"))),
                Op::Return,
                Op::LoadLocal(0),
                Op::TryMatch {
                    rule: p.add_pat_rule(PatRule {
                        nodes: vec![
                            PatRuleNode::Var(1),
                            PatRuleNode::Record(vec![(Arc::from("email"), 0)]),
                            PatRuleNode::Variant {
                                enum_name: Arc::from("Event"),
                                tag: Arc::from("Signup"),
                                payload: Some(1),
                            },
                        ],
                        root: 2,
                    }),
                    fail_target: 8,
                },
                Op::LoadLocal(1),
                Op::Return,
                Op::LoadText(p.add_string(Arc::from("other"))),
                Op::Return,
            ]
        })]);

        let (r1, _) = run(&prog, vec![Value::variant("Event", "Pending", None)], 1000);
        assert_eq!(r1.unwrap(), Value::text("waiting"));

        let mut fields = BTreeMap::new();
        fields.insert(Arc::from("email"), Value::text("ada@example.test"));
        let (r2, _) = run(
            &prog,
            vec![Value::variant(
                "Event",
                "Signup",
                Some(Value::record(fields)),
            )],
            1000,
        );
        assert_eq!(r2.unwrap(), Value::text("ada@example.test"));

        // Mismatch on enum_name
        let (r3, _) = run(&prog, vec![Value::variant("Other", "Pending", None)], 1000);
        assert_eq!(r3.unwrap(), Value::text("other"));

        // Mismatch on tag
        let (r4, _) = run(&prog, vec![Value::variant("Event", "Closed", None)], 1000);
        assert_eq!(r4.unwrap(), Value::text("other"));

        // Mismatch on payload presence (unit pattern vs payload value, payload pattern vs unit value)
        let (r5, _) = run(
            &prog,
            vec![Value::variant("Event", "Pending", Some(Value::Int(1)))],
            1000,
        );
        assert_eq!(r5.unwrap(), Value::text("other"));

        let (r6, _) = run(&prog, vec![Value::variant("Event", "Signup", None)], 1000);
        assert_eq!(r6.unwrap(), Value::text("other"));
    }
}

#[cfg(test)]
mod runtime_walk_tests {
    use super::*;
    use crate::signature::BoundaryType;

    const DEEP_LEVELS: usize = 100_000;
    const SMALL_STACK_BYTES: usize = 256 * 1024;

    fn run_on_small_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
        std::thread::Builder::new()
            .stack_size(SMALL_STACK_BYTES)
            .spawn(f)
            .expect("spawns 256 KiB thread")
            .join()
            .expect("thread completes without stack overflow")
    }

    fn build_deep_pattern_and_value(
        depth: usize,
        leaf_node: PatRuleNode,
        leaf_val: Value,
    ) -> (PatRule, Value) {
        let mut rule = PatRule::leaf(leaf_node);
        let mut val = leaf_val;
        let field: Arc<str> = Arc::from("f");
        let enum_name: Arc<str> = Arc::from("E");
        let tag: Arc<str> = Arc::from("T");
        for i in 0..depth {
            let prev = rule.root;
            match i % 4 {
                0 => {
                    rule.root = rule.push(PatRuleNode::Some(prev));
                    val = Value::Option(Some(Arc::new(val)));
                }
                1 => {
                    rule.root = rule.push(PatRuleNode::Tuple(vec![prev]));
                    val = Value::tuple(vec![val]);
                }
                2 => {
                    rule.root = rule.push(PatRuleNode::Record(vec![(Arc::clone(&field), prev)]));
                    let mut rec = BTreeMap::new();
                    rec.insert(Arc::clone(&field), val);
                    val = Value::record(rec);
                }
                _ => {
                    rule.root = rule.push(PatRuleNode::Variant {
                        enum_name: Arc::clone(&enum_name),
                        tag: Arc::clone(&tag),
                        payload: Some(prev),
                    });
                    val = Value::variant(Arc::clone(&enum_name), Arc::clone(&tag), Some(val));
                }
            }
        }
        (rule, val)
    }

    #[test]
    fn given_100k_deep_type_check_pattern_when_matched_on_256_kib_thread_then_it_matches_and_mismatches(
    ) {
        run_on_small_stack(|| {
            let mut rule = PatRule::leaf(PatRuleNode::Var(0));
            for _ in 0..DEEP_LEVELS {
                let prev = rule.root;
                rule.root = rule.push(PatRuleNode::TypeCheck(BoundaryType::Int, prev));
            }
            let mut locals = vec![Value::Unit];
            let matched = match_rule(&rule, &Value::Int(7), &mut locals);
            let mismatched = match_rule(&rule, &Value::Bool(true), &mut locals);
            drop(rule);
            assert!(matched);
            assert!(!mismatched);
            assert_eq!(locals[0], Value::Int(7));
        });
    }

    #[test]
    fn given_100k_deep_nested_pattern_when_matched_on_256_kib_thread_then_it_matches_and_binds() {
        run_on_small_stack(|| {
            let (rule, val) =
                build_deep_pattern_and_value(DEEP_LEVELS, PatRuleNode::Var(0), Value::Int(42));
            let mut locals = vec![Value::Unit];
            let matched = match_rule(&rule, &val, &mut locals);
            drop(rule);
            assert!(matched);
            assert_eq!(locals[0], Value::Int(42));
        });
    }

    #[test]
    fn given_100k_deep_nested_pattern_when_leaf_mismatches_on_256_kib_thread_then_it_returns_false()
    {
        run_on_small_stack(|| {
            let (rule, val) =
                build_deep_pattern_and_value(DEEP_LEVELS, PatRuleNode::Int(42), Value::Int(99));
            let mut locals = vec![Value::Unit];
            let matched = match_rule(&rule, &val, &mut locals);
            drop(rule);
            assert!(!matched);
        });
    }

    #[test]
    fn given_100k_deep_cons_pattern_when_matched_and_mismatched_on_256_kib_thread_then_it_succeeds()
    {
        run_on_small_stack(|| {
            let items: Vec<Value> = (0..DEEP_LEVELS).map(|i| Value::Int(i as i64)).collect();
            let list_val = Value::list(items);

            let mut rule_match = PatRule::leaf(PatRuleNode::Var(1));
            for _ in 0..DEEP_LEVELS {
                let h = rule_match.push(PatRuleNode::Var(0));
                let prev = rule_match.root;
                rule_match.root = rule_match.push(PatRuleNode::Cons(h, prev));
            }
            let mut locals = vec![Value::Unit, Value::Unit];
            let matched = match_rule(&rule_match, &list_val, &mut locals);
            drop(rule_match);
            assert!(matched);
            assert_eq!(locals[0], Value::Int((DEEP_LEVELS - 1) as i64));
            assert_eq!(locals[1], Value::list(vec![]));

            let mut rule_miss = PatRule::leaf(PatRuleNode::Int(0));
            for _ in 0..DEEP_LEVELS {
                let h = rule_miss.push(PatRuleNode::Wild);
                let prev = rule_miss.root;
                rule_miss.root = rule_miss.push(PatRuleNode::Cons(h, prev));
            }
            let mut locals_miss = vec![Value::Unit];
            let matched_miss = match_rule(&rule_miss, &list_val, &mut locals_miss);
            drop(rule_miss);
            assert!(!matched_miss);
        });
    }

    #[test]
    fn given_pattern_with_multiple_bindings_when_later_subpattern_fails_then_binding_order_and_short_circuit_match(
    ) {
        let mut rec = BTreeMap::new();
        rec.insert(Arc::from("a"), Value::Int(1));
        rec.insert(Arc::from("b"), Value::Int(2));
        let val = Value::record(rec);

        let rule = PatRule {
            nodes: vec![
                PatRuleNode::Var(0),
                PatRuleNode::Wild,
                PatRuleNode::Var(1),
                PatRuleNode::Record(vec![
                    (Arc::from("a"), 0),
                    (Arc::from("missing"), 1),
                    (Arc::from("b"), 2),
                ]),
            ],
            root: 3,
        };
        let mut locals = vec![Value::Unit, Value::Unit];
        assert!(!match_rule(&rule, &val, &mut locals));
        assert_eq!(locals[0], Value::Int(1));
        assert_eq!(locals[1], Value::Unit);

        let tuple_val = Value::tuple(vec![
            Value::Int(10),
            Value::Int(20),
            Value::Int(30),
        ]);
        let tuple_rule = PatRule {
            nodes: vec![
                PatRuleNode::Var(0),
                PatRuleNode::Int(999),
                PatRuleNode::Var(1),
                PatRuleNode::Tuple(vec![0, 1, 2]),
            ],
            root: 3,
        };
        let mut tuple_locals = vec![Value::Unit, Value::Unit];
        assert!(!match_rule(&tuple_rule, &tuple_val, &mut tuple_locals));
        assert_eq!(tuple_locals[0], Value::Int(10));
        assert_eq!(tuple_locals[1], Value::Unit);

        let overwrite_rule = PatRule {
            nodes: vec![
                PatRuleNode::Var(0),
                PatRuleNode::Var(0),
                PatRuleNode::Var(0),
                PatRuleNode::Tuple(vec![0, 1, 2]),
            ],
            root: 3,
        };
        let mut overwrite_locals = vec![Value::Unit];
        assert!(match_rule(
            &overwrite_rule,
            &tuple_val,
            &mut overwrite_locals
        ));
        assert_eq!(overwrite_locals[0], Value::Int(30));
    }

    #[test]
    fn given_100k_deep_value_when_value_bytes_runs_on_256_kib_thread_then_exact_byte_count_matches()
    {
        run_on_small_stack(|| {
            let base = std::mem::size_of::<Value>();
            let key_base = std::mem::size_of::<Key>();
            let mut val = Value::text("leaf");
            let mut expected = base + "leaf".len();
            let field: Arc<str> = Arc::from("fld");
            let enum_name: Arc<str> = Arc::from("En");
            let tag: Arc<str> = Arc::from("Tg");
            let map_key = Key::Text(Arc::from("mk"));

            for i in 0..DEEP_LEVELS {
                match i % 6 {
                    0 => {
                        val = Value::Option(Some(Arc::new(val)));
                        expected += base;
                    }
                    1 => {
                        val = Value::list(vec![val]);
                        expected += base;
                    }
                    2 => {
                        val = Value::tuple(vec![val]);
                        expected += base;
                    }
                    3 => {
                        let mut m = imbl::OrdMap::new();
                        m.insert(map_key.clone(), val);
                        val = Value::Map(m);
                        expected += base + key_base + "mk".len();
                    }
                    4 => {
                        let mut r = BTreeMap::new();
                        r.insert(Arc::clone(&field), val);
                        val = Value::record(r);
                        expected += base + field.len();
                    }
                    _ => {
                        val = Value::variant(Arc::clone(&enum_name), Arc::clone(&tag), Some(val));
                        expected += base + enum_name.len() + tag.len();
                    }
                }
            }

            assert_eq!(value_bytes(&val), expected);
        });
    }

    #[test]
    fn given_100k_deep_value_when_value_has_effectful_func_runs_on_256_kib_thread_then_it_detects_effects(
    ) {
        run_on_small_stack(|| {
            let prog = Program::from_bytecode(
                Arc::from("test"),
                Arc::new(ChunkSet::new(vec![
                    Chunk {
                        params_count: 0,
                        locals_count: 0,
                        code: vec![],
                        positions: vec![],
                        pools: crate::bytecode::ChunkPools::default(),
                        source: None,
                        has_effects: false,
                    },
                    Chunk {
                        params_count: 0,
                        locals_count: 0,
                        code: vec![],
                        positions: vec![],
                        pools: crate::bytecode::ChunkPools::default(),
                        source: None,
                        has_effects: true,
                    },
                ])),
                0,
                Vec::new(),
                Vec::new(),
            );

            let wrap_containers = |mut val: Value| -> Value {
                let field: Arc<str> = Arc::from("f");
                let enum_name: Arc<str> = Arc::from("E");
                let tag: Arc<str> = Arc::from("T");
                for i in 0..DEEP_LEVELS {
                    val = match i % 6 {
                        0 => Value::Option(Some(Arc::new(val))),
                        1 => Value::list(vec![val]),
                        2 => Value::tuple(vec![val]),
                        3 => {
                            let mut m = imbl::OrdMap::new();
                            m.insert(Key::Int(1), val);
                            Value::Map(m)
                        }
                        4 => {
                            let mut r = BTreeMap::new();
                            r.insert(Arc::clone(&field), val);
                            Value::record(r)
                        }
                        _ => Value::variant(Arc::clone(&enum_name), Arc::clone(&tag), Some(val)),
                    };
                }
                val
            };

            let pure_leaf = Value::Func(Func(Callable::Closure {
                chunk_id: 0,
                captures: Captures::empty(),
            }));
            let effectful_leaf = Value::Func(Func(Callable::Closure {
                chunk_id: 1,
                captures: Captures::empty(),
            }));

            let deep_pure = wrap_containers(pure_leaf);
            assert!(!value_has_effectful_func(&prog, &deep_pure));
            drop(deep_pure);

            let deep_effectful = wrap_containers(effectful_leaf);
            assert!(value_has_effectful_func(&prog, &deep_effectful));
            drop(deep_effectful);

            let mut pure_closure = Func(Callable::Closure {
                chunk_id: 0,
                captures: Captures::empty(),
            });
            for _ in 0..DEEP_LEVELS {
                pure_closure = Func(Callable::Closure {
                    chunk_id: 0,
                    captures: Captures::new(vec![Value::Func(pure_closure)]),
                });
            }
            assert!(!func_has_effects(&prog, &pure_closure));
            drop(pure_closure);

            let mut effectful_closure = Func(Callable::Command(Arc::from("cmd")));
            for _ in 0..DEEP_LEVELS {
                effectful_closure = Func(Callable::Closure {
                    chunk_id: 0,
                    captures: Captures::new(vec![Value::Func(effectful_closure)]),
                });
            }
            assert!(func_has_effects(&prog, &effectful_closure));
            drop(effectful_closure);
        });
    }

    #[test]
    fn given_apply_on_higher_order_builtins_when_invoked_then_runs_on_vm_frames_with_fail_and_depth_limits(
    ) {
        let inc_chunk = Chunk {
            params_count: 1,
            locals_count: 1,
            code: vec![
                Op::LoadLocal(0),
                Op::LoadInt(1),
                Op::CallBuiltin(Builtin::Add, 2),
                Op::Return,
            ],
            positions: vec![Pos::default(); 4],
            pools: crate::bytecode::ChunkPools::default(),
            source: None,
            has_effects: false,
        };
        let is_even_chunk = Chunk {
            params_count: 1,
            locals_count: 1,
            code: vec![
                Op::LoadLocal(0),
                Op::LoadInt(2),
                Op::CallBuiltin(Builtin::Rem, 2),
                Op::LoadInt(0),
                Op::CallBuiltin(Builtin::Eq, 2),
                Op::Return,
            ],
            positions: vec![Pos::default(); 6],
            pools: crate::bytecode::ChunkPools::default(),
            source: None,
            has_effects: false,
        };
        let add2_chunk = Chunk {
            params_count: 2,
            locals_count: 2,
            code: vec![
                Op::LoadLocal(0),
                Op::LoadLocal(1),
                Op::CallBuiltin(Builtin::Add, 2),
                Op::Return,
            ],
            positions: vec![Pos::default(); 4],
            pools: crate::bytecode::ChunkPools::default(),
            source: None,
            has_effects: false,
        };
        let fail_chunk = Chunk {
            params_count: 1,
            locals_count: 1,
            code: vec![Op::LoadLocal(0), Op::Fail],
            positions: vec![Pos::default(); 2],
            pools: crate::bytecode::ChunkPools::default(),
            source: None,
            has_effects: false,
        };
        let prog = Program::from_bytecode(
            Arc::from("ho_apply"),
            Arc::new(ChunkSet::new(vec![
                inc_chunk,
                is_even_chunk,
                add2_chunk,
                fail_chunk,
            ])),
            0,
            Vec::new(),
            Vec::new(),
        );
        let limits = Limits::unbounded(10_000);
        let inc = Value::Func(Func(Callable::Closure {
            chunk_id: 0,
            captures: empty_captures(),
        }));
        let is_even = Value::Func(Func(Callable::Closure {
            chunk_id: 1,
            captures: empty_captures(),
        }));
        let add2 = Value::Func(Func(Callable::Closure {
            chunk_id: 2,
            captures: empty_captures(),
        }));
        let fail_fn = Value::Func(Func(Callable::Closure {
            chunk_id: 3,
            captures: empty_captures(),
        }));

        let mut m = Machine::with_used(&prog, &limits, 0);
        let list = Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]);
        let mapped = m
            .apply(
                &Value::Func(Func(Callable::Builtin(Builtin::Map))),
                vec![inc.clone(), list.clone()],
                Pos::default(),
            )
            .unwrap();
        assert_eq!(
            mapped,
            Value::list(vec![Value::Int(2), Value::Int(3), Value::Int(4)])
        );

        let filtered = m
            .apply(
                &Value::Func(Func(Callable::Builtin(Builtin::Filter))),
                vec![is_even, list.clone()],
                Pos::default(),
            )
            .unwrap();
        assert_eq!(filtered, Value::list(vec![Value::Int(2)]));

        let folded = m
            .apply(
                &Value::Func(Func(Callable::Builtin(Builtin::Fold))),
                vec![add2, Value::Int(10), list.clone()],
                Pos::default(),
            )
            .unwrap();
        assert_eq!(folded, Value::Int(16));

        let mut map = OrdMap::new();
        map.insert(Key::Text(Arc::from("a")), Value::Int(5));
        let updated = m
            .apply(
                &Value::Func(Func(Callable::Builtin(Builtin::Update))),
                vec![Value::Map(map.clone()), Value::text("a"), inc.clone()],
                Pos::default(),
            )
            .unwrap();
        let mut expected_map = OrdMap::new();
        expected_map.insert(Key::Text(Arc::from("a")), Value::Int(6));
        assert_eq!(updated, Value::Map(expected_map));

        let unchanged = m
            .apply(
                &Value::Func(Func(Callable::Builtin(Builtin::Update))),
                vec![Value::Map(map.clone()), Value::text("missing"), inc.clone()],
                Pos::default(),
            )
            .unwrap();
        assert_eq!(unchanged, Value::Map(map.clone()));

        let updated_or = m
            .apply(
                &Value::Func(Func(Callable::Builtin(Builtin::UpdateOr))),
                vec![
                    Value::Map(map.clone()),
                    Value::text("b"),
                    Value::Int(10),
                    inc.clone(),
                ],
                Pos::default(),
            )
            .unwrap();
        let mut expected_or = map;
        expected_or.insert(Key::Text(Arc::from("b")), Value::Int(11));
        assert_eq!(updated_or, Value::Map(expected_or));

        let failed = m.apply(
            &Value::Func(Func(Callable::Builtin(Builtin::Map))),
            vec![fail_fn, list.clone()],
            Pos::default(),
        );
        assert!(matches!(failed, Err(Stop::Failed(Value::Int(1)))));
        m.release_all();

        let tight = Limits::unbounded(10_000).with_max_depth(1);
        let mut m2 = Machine::with_used(&prog, &tight, 0);
        let too_deep = m2.apply(
            &Value::Func(Func(Callable::Builtin(Builtin::Map))),
            vec![inc, list],
            Pos::default(),
        );
        assert!(matches!(
            too_deep,
            Err(Stop::Body(msg, _, _)) if msg.contains("recursion too deep")
        ));
        m2.release_all();
    }

    #[test]
    fn given_deeply_nested_higher_order_builtins_when_run_on_256_kib_thread_then_no_stack_overflow()
    {
        run_on_small_stack(|| {
            const NESTING: i64 = 500;
            let mut pools = crate::bytecode::ChunkPools::default();
            let k_idx = pools.add_string(Arc::from("k"));
            let chunk0 = Chunk {
                params_count: 1,
                locals_count: 1,
                code: vec![
                    Op::LoadLocal(0),
                    Op::LoadInt(0),
                    Op::CallBuiltin(Builtin::Le, 2),
                    Op::JumpIfFalse(6),
                    Op::LoadInt(1),
                    Op::Return,
                    Op::LoadText(k_idx),
                    Op::LoadLocal(0),
                    Op::LoadInt(1),
                    Op::CallBuiltin(Builtin::Sub, 2),
                    Op::MakeMap(1),
                    Op::LoadText(k_idx),
                    Op::LoadGlobal(0),
                    Op::CallBuiltin(Builtin::Update, 3),
                    Op::LoadText(k_idx),
                    Op::LoadInt(0),
                    Op::CallBuiltin(Builtin::GetOr, 3),
                    Op::LoadInt(1),
                    Op::CallBuiltin(Builtin::Add, 2),
                    Op::Return,
                ],
                positions: vec![Pos::default(); 20],
                pools,
                source: None,
                has_effects: false,
            };
            let prog = Program::from_bytecode(
                Arc::from("deep_ho"),
                Arc::new(ChunkSet::new(vec![chunk0])),
                0,
                Vec::new(),
                Vec::new(),
            );
            let limits = Limits::unbounded(10_000_000).with_max_depth(5_000);
            let mut m = Machine::with_used(&prog, &limits, 0);
            let mut init_map = OrdMap::new();
            init_map.insert(Key::Text(Arc::from("k")), Value::Int(NESTING));
            let res = m
                .apply(
                    &Value::Func(Func(Callable::Builtin(Builtin::Update))),
                    vec![
                        Value::Map(init_map),
                        Value::text("k"),
                        Value::Func(Func(Callable::Closure {
                            chunk_id: 0,
                            captures: empty_captures(),
                        })),
                    ],
                    Pos::default(),
                )
                .unwrap();
            m.release_all();
            let mut expected = OrdMap::new();
            expected.insert(Key::Text(Arc::from("k")), Value::Int(NESTING + 1));
            assert_eq!(res, Value::Map(expected));
        });
    }

    #[test]
    fn given_call_frame_when_sized_then_fits_in_one_cache_line() {
        assert!(
            std::mem::size_of::<CallFrame>() <= 64,
            "CallFrame is {} bytes, expected <= 64",
            std::mem::size_of::<CallFrame>()
        );
    }
}
