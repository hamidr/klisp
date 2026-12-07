use crate::ast::{Lambda, Pos};
use crate::budget::{Limits, CANCEL_POLL_STEPS};
use crate::builtins::Builtin;
use crate::bytecode::{compile_functions, Chunk, Op, PatRule};
use crate::typer::{EffectfulLambdas, PartialArities, RecoverPatTypes};
use crate::value::{Callable, Func, Key, Value};
use imbl::{OrdMap, OrdSet};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

fn empty_captures() -> Arc<Vec<Value>> {
    static EMPTY: OnceLock<Arc<Vec<Value>>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(Vec::new())))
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

struct ScratchGuard {
    frames: Vec<CallFrame>,
    stack: Vec<Value>,
    locals: Vec<Value>,
}

impl ScratchGuard {
    fn take() -> Self {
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

#[derive(Debug)]
pub(crate) struct Program {
    pub(crate) name: Arc<str>,
    #[cfg(feature = "io")]
    pub(crate) commands: Arc<Vec<crate::io::CommandSig>>,
    #[cfg(feature = "pipe")]
    pub(crate) pipe_sources: Arc<Vec<crate::io::CommandSig>>,
    pub(crate) chunks: Arc<Vec<Chunk>>,
    #[cfg(feature = "io")]
    pub(crate) chunks_digest: i64,
    pub(crate) entry_chunk: u32,
}

impl Program {
    pub(crate) fn new_single(
        name: Arc<str>,
        lambda: &Arc<Lambda>,
        partial_arities: &PartialArities,
        recover_pat_types: &RecoverPatTypes,
        effectful_lambdas: &EffectfulLambdas,
        #[cfg(feature = "io")] commands: impl Into<Arc<Vec<crate::io::CommandSig>>>,
        #[cfg(feature = "pipe")] pipe_sources: impl Into<Arc<Vec<crate::io::CommandSig>>>,
    ) -> Self {
        #[cfg(feature = "io")]
        let commands = commands.into();
        #[cfg(feature = "pipe")]
        let pipe_sources = pipe_sources.into();
        let defs = [(Arc::clone(&name), Arc::clone(lambda))];
        let chunks = compile_functions(
            &defs,
            partial_arities,
            recover_pat_types,
            effectful_lambdas,
            #[cfg(feature = "io")]
            &commands,
            #[cfg(feature = "pipe")]
            &pipe_sources,
        );
        #[cfg(feature = "io")]
        let chunks_digest = crate::artifact::chunks_digest(&chunks);
        Program {
            name,
            #[cfg(feature = "io")]
            commands,
            #[cfg(feature = "pipe")]
            pipe_sources,
            chunks: Arc::new(chunks),
            #[cfg(feature = "io")]
            chunks_digest,
            entry_chunk: 0,
        }
    }

    pub(crate) fn from_bytecode(
        name: Arc<str>,
        chunks: Arc<Vec<Chunk>>,
        entry_chunk: u32,
        #[cfg(feature = "io")] commands: impl Into<Arc<Vec<crate::io::CommandSig>>>,
        #[cfg(feature = "pipe")] pipe_sources: impl Into<Arc<Vec<crate::io::CommandSig>>>,
    ) -> Self {
        #[cfg(feature = "io")]
        let chunks_digest = crate::artifact::chunks_digest(&chunks);
        Program {
            name,
            #[cfg(feature = "io")]
            commands: commands.into(),
            #[cfg(feature = "pipe")]
            pipe_sources: pipe_sources.into(),
            chunks,
            #[cfg(feature = "io")]
            chunks_digest,
            entry_chunk,
        }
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
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CallFrame {
    Bytecode {
        chunk_id: u32,
        pc: usize,
        locals: Vec<Value>,
        stack_base: usize,
        handlers: Vec<HandlerFrame>,
    },
    MapLoop {
        func: Value,
        items: crate::value::ListVal,
        index: usize,
        out: Vec<Value>,
        pos: Pos,
    },
    FilterLoop {
        func: Value,
        items: crate::value::ListVal,
        index: usize,
        out: Vec<Value>,
        pending: Option<Value>,
        pos: Pos,
    },
    FoldLoop {
        func: Value,
        items: crate::value::ListVal,
        index: usize,
        pos: Pos,
    },
    UpdateMap {
        map: OrdMap<Key, Value>,
        key: Key,
        pending: Option<(Value, Value)>,
        pos: Pos,
    },
    UpdateRecord {
        record: Arc<BTreeMap<Arc<str>, Value>>,
        field: Arc<str>,
        pending: Option<(Value, Value)>,
        pos: Pos,
    },
}

#[cfg(feature = "io")]
impl CallFrame {
    pub(crate) fn charged_values(&self) -> usize {
        match self {
            CallFrame::Bytecode { locals, .. } => locals.len(),
            CallFrame::MapLoop { items, .. } => items.len(),
            CallFrame::FilterLoop { out, .. } => out.len(),
            CallFrame::FoldLoop { .. } => 0,
            CallFrame::UpdateMap { .. } | CallFrame::UpdateRecord { .. } => 0,
        }
    }
}

#[cfg(feature = "io")]
#[derive(Clone, Debug)]
pub(crate) enum PendingIo {
    Command {
        name: Arc<str>,
        args: Vec<Value>,
    },
    #[cfg(feature = "pipe")]
    Pipe(crate::value::PipeTerminal),
}

#[derive(Debug)]
pub(crate) enum VmStep {
    Done(Value),
    #[cfg(feature = "io")]
    Suspend {
        pending: PendingIo,
        frames: Vec<CallFrame>,
        stack: Vec<Value>,
        #[allow(dead_code)]
        pos: Pos,
    },
}

#[cfg(feature = "pipe")]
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

#[cfg(feature = "pipe")]
fn value_has_effectful_func(program: &Program, val: &Value) -> bool {
    match val {
        Value::Func(f) => func_has_effects(program, f),
        Value::List(l) => l
            .as_slice()
            .iter()
            .any(|v| value_has_effectful_func(program, v)),
        Value::Tuple(items) => items.iter().any(|v| value_has_effectful_func(program, v)),
        Value::Map(m) => m.values().any(|v| value_has_effectful_func(program, v)),
        Value::Record(r) => r.values().any(|v| value_has_effectful_func(program, v)),
        Value::Option(Some(v)) => value_has_effectful_func(program, v),
        Value::Variant(v) => v
            .payload
            .as_ref()
            .is_some_and(|p| value_has_effectful_func(program, p)),
        _ => false,
    }
}

pub(crate) struct Machine<'p, 'l> {
    program: &'p Program,
    limits: &'l Limits<'l>,
    pub(crate) used: u64,
    charged: usize,
    depth: usize,
    spare_locals: Vec<Value>,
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

#[cfg(not(feature = "io"))]
pub(crate) fn run_with_slice(
    program: &Program,
    args: &[Value],
    limits: &Limits<'_>,
) -> (Result<Value, Stop>, u64) {
    let mut m = Machine::with_used(program, limits, 0);
    let result = m.call_top_slice(args);
    m.release_all();
    (result, m.used)
}

impl<'p, 'l> Machine<'p, 'l> {
    pub(crate) fn with_used(program: &'p Program, limits: &'l Limits<'l>, used: u64) -> Self {
        Machine {
            program,
            limits,
            used,
            charged: 0,
            depth: 0,
            spare_locals: Vec::new(),
        }
    }

    pub(crate) fn release_all(&mut self) {
        self.limits.budget.release(self.charged);
        self.charged = 0;
    }

    #[cfg(feature = "pipe")]
    pub(crate) fn pipe_stage(&self, stage: crate::value::PipeVal, pos: Pos) -> Result<Value, Stop> {
        if let Err(msg) = stage.check_operator_limit(self.limits.max_pipe_operators) {
            return body_error(msg, pos);
        }
        Ok(Value::Pipe(crate::value::Pipe(Arc::new(stage))))
    }

    #[cfg(any(test, feature = "io"))]
    pub(crate) fn call_top(&mut self, args: Vec<Value>) -> Result<Value, Stop> {
        self.run_closure_iter(
            self.program.entry_chunk,
            &[],
            args.into_iter(),
            Pos::default(),
        )
    }

    #[cfg(not(feature = "io"))]
    pub(crate) fn call_top_slice(&mut self, args: &[Value]) -> Result<Value, Stop> {
        self.run_closure_iter(
            self.program.entry_chunk,
            &[],
            args.iter().cloned(),
            Pos::default(),
        )
    }

    #[cfg(feature = "io")]
    pub(crate) fn call_top_step(&mut self, args: Vec<Value>) -> Result<VmStep, Stop> {
        let f = Value::Func(Func(Callable::Closure {
            chunk_id: self.program.entry_chunk,
            captures: empty_captures(),
        }));
        self.apply_step(&f, args, Pos::default())
    }

    #[cfg(feature = "io")]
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
                    pos,
                })
            }
            #[cfg(feature = "pipe")]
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

    #[cfg(feature = "io")]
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

    #[cfg(feature = "io")]
    pub(crate) fn resume_frames_fail(
        &mut self,
        mut frames: Vec<CallFrame>,
        mut stack: Vec<Value>,
        fail_val: Value,
    ) -> Result<VmStep, Stop> {
        self.unwind_fail(fail_val, &mut frames, &mut stack, 0)?;
        self.run_frames_step(frames, stack, 0)
    }

    #[cfg(feature = "io")]
    pub(crate) fn charge_suspended_frames(&mut self, frames: &[CallFrame]) -> Result<(), Stop> {
        let mut total_values = 0usize;
        for f in frames {
            total_values = total_values.saturating_add(f.charged_values());
        }
        self.alloc_values(total_values)
    }

    #[cfg(feature = "io")]
    pub(crate) fn release_suspended_frames(&mut self, frames: &[CallFrame]) {
        for f in frames {
            self.release_frame(f);
        }
    }

    pub(crate) fn spend(&mut self, n: u64) -> Result<(), Stop> {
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

    pub(crate) fn alloc(&mut self, bytes: usize) -> Result<(), Stop> {
        self.limits.budget.charge(bytes).map_err(|_| Stop::Memory)?;
        self.charged += bytes;
        Ok(())
    }

    pub(crate) fn alloc_values(&mut self, count: usize) -> Result<(), Stop> {
        self.alloc(count.saturating_mul(std::mem::size_of::<Value>()))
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
        mut record: Arc<BTreeMap<Arc<str>, Value>>,
        field: Arc<str>,
        val: Value,
    ) -> Result<Value, Stop> {
        if Arc::strong_count(&record) == 1 {
            self.spend(1)?;
        } else {
            let key_bytes: usize = record.keys().map(|k| k.len()).sum();
            self.spend(record.len() as u64)?;
            self.alloc_record(record.len(), key_bytes)?;
        }
        Arc::make_mut(&mut record).insert(field, val);
        Ok(Value::Record(record))
    }

    pub(crate) fn apply(&mut self, f: &Value, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        match f {
            Value::Func(Func(Callable::Builtin(b))) => self.builtin(*b, args, pos),
            #[cfg(feature = "io")]
            Value::Func(Func(Callable::Command(_))) => {
                body_error("IO command requires step driver", pos)
            }
            #[cfg(feature = "pipe")]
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
        self.make_frame_reusing(chunk_id, captures, args.into_iter(), pos, Vec::new())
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
            handlers: Vec::new(),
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
                        HandlerFrame::FinallyRunning { .. } => {}
                    }
                }
            }
            if let Some(popped) = frames.pop() {
                self.release_frame_owned(popped);
            }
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
                    HandlerFrame::Recover { .. } | HandlerFrame::FinallyRunning { .. } => {}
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
        if let Some(popped) = frames.pop() {
            self.release_frame_owned(popped);
        }
        self.depth = base_depth + frames.len();
        if frames.is_empty() {
            return Ok(Some(VmStep::Done(Value::nil())));
        }
        stack.push(Value::nil());
        Ok(None)
    }

    fn release_frame(&mut self, frame: &CallFrame) {
        if let CallFrame::Bytecode { locals, .. } = frame {
            let bytes = locals.len().saturating_mul(std::mem::size_of::<Value>());
            self.limits.budget.release(bytes);
            self.charged = self.charged.saturating_sub(bytes);
        }
    }

    fn release_frame_owned(&mut self, frame: CallFrame) {
        if let CallFrame::Bytecode { mut locals, .. } = frame {
            let bytes = locals.len().saturating_mul(std::mem::size_of::<Value>());
            self.limits.budget.release(bytes);
            self.charged = self.charged.saturating_sub(bytes);
            if locals.capacity() > self.spare_locals.capacity()
                && locals.capacity() <= MAX_SCRATCH_CAP
            {
                locals.clear();
                self.spare_locals = locals;
            }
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
        if self.depth >= self.limits.max_depth {
            return body_error("recursion too deep", pos);
        }
        let mut scratch = ScratchGuard::take();
        let locals = if self.spare_locals.capacity() >= scratch.locals.capacity() {
            std::mem::take(&mut self.spare_locals)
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
        if self.spare_locals.capacity() > scratch.locals.capacity() {
            scratch.locals = std::mem::take(&mut self.spare_locals);
        }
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

    #[cfg(feature = "io")]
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
                pos,
            }) => {
                self.depth = base_depth;
                Ok(VmStep::Suspend {
                    pending,
                    frames: suspended_frames,
                    stack: suspended_stack,
                    pos,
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
        #[cfg(feature = "io")] _can_await: bool,
    ) -> Result<Option<Value>, Stop> {
        match callee {
            Value::Func(Func(Callable::Builtin(b))) => match b {
                Builtin::Map => {
                    if !matches!(args.as_slice(), [_, Value::List(_)]) {
                        return body_error("arguments are not a function and a list", pos);
                    }
                    let mut iter = args.into_iter();
                    let (Some(f), Some(Value::List(l))) = (iter.next(), iter.next()) else {
                        unreachable!();
                    };
                    if is_tail {
                        if let Some(popped) = frames.pop() {
                            self.release_frame(&popped);
                        }
                    }
                    let len = l.len();
                    self.alloc_values(len)?;
                    frames.push(CallFrame::MapLoop {
                        func: f,
                        items: l,
                        index: 0,
                        out: Vec::with_capacity(len),
                        pos,
                    });
                    self.depth = base_depth + frames.len();
                    Ok(None)
                }
                Builtin::Filter => {
                    if !matches!(args.as_slice(), [_, Value::List(_)]) {
                        return body_error("arguments are not a function and a list", pos);
                    }
                    let mut iter = args.into_iter();
                    let (Some(f), Some(Value::List(l))) = (iter.next(), iter.next()) else {
                        unreachable!();
                    };
                    if is_tail {
                        if let Some(popped) = frames.pop() {
                            self.release_frame(&popped);
                        }
                    }
                    frames.push(CallFrame::FilterLoop {
                        func: f,
                        items: l,
                        index: 0,
                        out: Vec::new(),
                        pending: None,
                        pos,
                    });
                    self.depth = base_depth + frames.len();
                    Ok(None)
                }
                Builtin::Fold => {
                    if !matches!(args.as_slice(), [_, _, Value::List(_)]) {
                        return body_error("arguments are not a function, a seed and a list", pos);
                    }
                    let mut iter = args.into_iter();
                    let (Some(f), Some(init), Some(Value::List(l))) =
                        (iter.next(), iter.next(), iter.next())
                    else {
                        unreachable!();
                    };
                    if is_tail {
                        if let Some(popped) = frames.pop() {
                            self.release_frame(&popped);
                        }
                    }
                    stack.push(init);
                    frames.push(CallFrame::FoldLoop {
                        func: f,
                        items: l,
                        index: 0,
                        pos,
                    });
                    self.depth = base_depth + frames.len();
                    Ok(None)
                }
                Builtin::Update => {
                    if !matches!(args.as_slice(), [Value::Map(_), _, _]) {
                        return body_error("arguments are not a map, a key and a function", pos);
                    }
                    let mut iter = args.into_iter();
                    let (Some(Value::Map(m)), Some(key_val), Some(f)) =
                        (iter.next(), iter.next(), iter.next())
                    else {
                        unreachable!();
                    };
                    let Some(key) = key_val.key() else {
                        return body_error("map key is not a scalar", pos);
                    };
                    let Some(current) = m.get(&key).cloned() else {
                        let res = Value::Map(m);
                        if is_tail {
                            if let Some(popped) = frames.pop() {
                                self.release_frame(&popped);
                            }
                            self.depth = base_depth + frames.len();
                            if frames.is_empty() {
                                return Ok(Some(res));
                            }
                        }
                        stack.push(res);
                        return Ok(None);
                    };
                    if is_tail {
                        if let Some(popped) = frames.pop() {
                            self.release_frame(&popped);
                        }
                    }
                    frames.push(CallFrame::UpdateMap {
                        map: m,
                        key,
                        pending: Some((f, current)),
                        pos,
                    });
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
                    let (Some(Value::Map(m)), Some(key_val), Some(default), Some(f)) =
                        (iter.next(), iter.next(), iter.next(), iter.next())
                    else {
                        unreachable!();
                    };
                    let Some(key) = key_val.key() else {
                        return body_error("map key is not a scalar", pos);
                    };
                    let current = m.get(&key).cloned().unwrap_or(default);
                    if is_tail {
                        if let Some(popped) = frames.pop() {
                            self.release_frame(&popped);
                        }
                    }
                    frames.push(CallFrame::UpdateMap {
                        map: m,
                        key,
                        pending: Some((f, current)),
                        pos,
                    });
                    self.depth = base_depth + frames.len();
                    Ok(None)
                }
                _ => {
                    if is_tail {
                        if let Some(popped) = frames.pop() {
                            self.release_frame(&popped);
                        }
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
            #[cfg(feature = "io")]
            Value::Func(Func(Callable::Command(_))) => {
                body_error("IO command requires step driver", pos)
            }
            #[cfg(feature = "pipe")]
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
                    if let Some(popped) = frames.pop() {
                        self.release_frame(&popped);
                    }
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
        #[cfg(feature = "io")] can_await: bool,
    ) -> Result<Option<VmStep>, Stop> {
        match callee {
            Value::Func(Func(Callable::Builtin(b))) => {
                if let Some(res) = self.try_builtin_slice(b, &args, pos) {
                    stack.push(res?);
                    return Ok(None);
                }
                let args = args.into_iter().collect();
                #[cfg(feature = "io")]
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
                    #[cfg(feature = "io")]
                    can_await,
                )? {
                    return Ok(Some(VmStep::Done(res)));
                }
                Ok(None)
            }
            Value::Func(Func(Callable::Closure {
                chunk_id,
                ref captures,
            })) => {
                if base_depth + frames.len() >= self.limits.max_depth {
                    return body_error("recursion too deep", pos);
                }
                let mut new_frame =
                    self.make_frame_reusing(chunk_id, captures, args.into_iter(), pos, Vec::new())?;
                if let CallFrame::Bytecode { stack_base, .. } = &mut new_frame {
                    *stack_base = stack.len();
                }
                frames.push(new_frame);
                self.depth = base_depth + frames.len();
                Ok(None)
            }
            #[cfg(feature = "io")]
            Value::Func(Func(Callable::Command(ref name))) if can_await => {
                let name = Arc::clone(name);
                self.alloc_values(N + 1)?;
                Ok(Some(VmStep::Suspend {
                    pending: PendingIo::Command {
                        name,
                        args: args.into_iter().collect(),
                    },
                    frames: std::mem::take(frames),
                    stack: std::mem::take(stack),
                    pos,
                }))
            }
            other => {
                if let Some(res) = self.push_call(
                    other,
                    args.into_iter().collect(),
                    pos,
                    frames,
                    stack,
                    base_depth,
                    false,
                    #[cfg(feature = "io")]
                    can_await,
                )? {
                    return Ok(Some(VmStep::Done(res)));
                }
                Ok(None)
            }
        }
    }

    #[cfg(feature = "io")]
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
        #[cfg(feature = "pipe")]
        if b.is_pipe_terminal() {
            let terminal = self.build_pipe_terminal(b, args, pos)?;
            if is_tail {
                if let Some(popped) = frames.pop() {
                    self.release_frame(&popped);
                }
                self.depth = base_depth + frames.len();
            }
            return Ok(Some(VmStep::Suspend {
                pending: PendingIo::Pipe(terminal),
                frames: std::mem::take(frames),
                stack: std::mem::take(stack),
                pos,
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
        let chunks = self.program.chunks.as_slice();
        while !frames.is_empty() {
            if let Some(res) = self.step_one_frame(
                chunks,
                frames,
                stack,
                base_depth,
                #[cfg(feature = "io")]
                false,
            )? {
                match res {
                    VmStep::Done(v) => return Ok(v),
                    #[cfg(feature = "io")]
                    VmStep::Suspend { .. } => {
                        unreachable!("pure exec_frames cannot suspend on IO")
                    }
                }
            }
        }
        body_error("empty call frame stack", Pos::default())
    }

    #[cfg(feature = "io")]
    fn exec_frames_step(
        &mut self,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
    ) -> Result<VmStep, Stop> {
        let chunks = self.program.chunks.as_slice();
        while !frames.is_empty() {
            if let Some(step) = self.step_one_frame(chunks, frames, stack, base_depth, true)? {
                return Ok(step);
            }
        }
        body_error("empty call frame stack", Pos::default())
    }

    fn step_one_frame(
        &mut self,
        chunks: &[Chunk],
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
        #[cfg(feature = "io")] can_await: bool,
    ) -> Result<Option<VmStep>, Stop> {
        match frames.last_mut().expect("non-empty frames") {
            CallFrame::MapLoop {
                func,
                items,
                index,
                out,
                pos,
            } => {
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
                        #[cfg(feature = "io")]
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
            CallFrame::FilterLoop { pending, pos, .. } => {
                if let Some(prev_item) = pending.take() {
                    let pred_val = stack.pop().expect("filter callback result on stack");
                    let call_pos = *pos;
                    match pred_val {
                        Value::Bool(true) => {
                            self.alloc_values(1)?;
                            if let Some(CallFrame::FilterLoop { out, .. }) = frames.last_mut() {
                                out.push(prev_item);
                            }
                        }
                        Value::Bool(false) => {}
                        _ => return body_error("filter function did not return a bool", call_pos),
                    }
                }
                let Some(CallFrame::FilterLoop {
                    func,
                    items,
                    index,
                    out,
                    pending,
                    pos,
                }) = frames.last_mut()
                else {
                    unreachable!("FilterLoop at top of frames");
                };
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
                        #[cfg(feature = "io")]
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
            CallFrame::FoldLoop {
                func,
                items,
                index,
                pos,
            } => {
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
                        #[cfg(feature = "io")]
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
            CallFrame::UpdateMap { pending, pos, .. } => {
                if let Some((callee, arg)) = pending.take() {
                    let call_pos = *pos;
                    self.spend(1)?;
                    return self.push_call_inline(
                        callee,
                        [arg],
                        call_pos,
                        frames,
                        stack,
                        base_depth,
                        #[cfg(feature = "io")]
                        can_await,
                    );
                }
                let updated_val = stack.pop().expect("update callback result on stack");
                let Some(CallFrame::UpdateMap { map, key, .. }) = frames.pop() else {
                    unreachable!("UpdateMap at top of frames");
                };
                self.depth = base_depth + frames.len();
                let finished = self.insert_updated_map(map, key, updated_val)?;
                if frames.is_empty() {
                    return Ok(Some(VmStep::Done(finished)));
                }
                stack.push(finished);
                Ok(None)
            }
            CallFrame::UpdateRecord { pending, pos, .. } => {
                if let Some((callee, arg)) = pending.take() {
                    let call_pos = *pos;
                    self.spend(1)?;
                    return self.push_call_inline(
                        callee,
                        [arg],
                        call_pos,
                        frames,
                        stack,
                        base_depth,
                        #[cfg(feature = "io")]
                        can_await,
                    );
                }
                let updated_val = stack.pop().expect("update callback result on stack");
                let Some(CallFrame::UpdateRecord { record, field, .. }) = frames.pop() else {
                    unreachable!("UpdateRecord at top of frames");
                };
                self.depth = base_depth + frames.len();
                let finished = self.insert_updated_record(record, field, updated_val)?;
                if frames.is_empty() {
                    return Ok(Some(VmStep::Done(finished)));
                }
                stack.push(finished);
                Ok(None)
            }
            CallFrame::Bytecode { .. } => {
                let CallFrame::Bytecode {
                    chunk_id,
                    pc: frame_pc,
                    locals,
                    handlers,
                    ..
                } = frames.last_mut().expect("active bytecode frame")
                else {
                    unreachable!();
                };
                let chunk = &chunks[*chunk_id as usize];
                loop {
                    self.spend(1)?;
                    let pc = *frame_pc;
                    let op = &chunk.code[pc];
                    let pos = chunk.positions[pc];
                    *frame_pc += 1;

                    match op {
                        Op::LoadInt(n) => stack.push(Value::Int(*n)),
                        Op::LoadFloat(x) => stack.push(Value::Float(*x)),
                        Op::LoadBool(b) => stack.push(Value::Bool(*b)),
                        Op::LoadChar(c) => stack.push(Value::Char(*c)),
                        Op::LoadText(s) => stack.push(Value::Text(Arc::clone(s))),
                        Op::LoadUnit => stack.push(Value::Unit),
                        Op::LoadNil => stack.push(Value::nil()),
                        Op::LoadConst(v) => stack.push(v.clone()),
                        Op::LoadLocal(slot) => {
                            stack.push(locals[usize::from(*slot)].clone());
                        }
                        Op::MoveLocal(slot) => {
                            let v =
                                std::mem::replace(&mut locals[usize::from(*slot)], Value::nil());
                            stack.push(v);
                        }
                        Op::StoreLocal(slot) => {
                            let v = stack.pop().expect("operand on stack");
                            locals[usize::from(*slot)] = v;
                        }
                        Op::LoadGlobal(gid) => {
                            stack.push(Value::Func(Func(Callable::Closure {
                                chunk_id: *gid,
                                captures: empty_captures(),
                            })));
                        }
                        Op::LoadBuiltin(b) => {
                            stack.push(Value::Func(Func(Callable::Builtin(*b))));
                        }
                        #[cfg(feature = "io")]
                        Op::LoadCommand(name) => {
                            stack.push(Value::Func(Func(Callable::Command(Arc::clone(name)))));
                        }
                        #[cfg(feature = "pipe")]
                        Op::LoadPipeSource(name) => {
                            stack.push(Value::Func(Func(Callable::PipeSource(Arc::clone(name)))));
                        }
                        Op::MakeClosure {
                            chunk_id: cid,
                            capture_slots,
                            move_captures,
                        } => {
                            self.alloc_values(capture_slots.len())?;
                            let mut caps = Vec::with_capacity(capture_slots.len());
                            for (idx, &s) in capture_slots.iter().enumerate() {
                                let val = if move_captures.get(idx).copied().unwrap_or(false) {
                                    std::mem::replace(&mut locals[usize::from(s)], Value::nil())
                                } else {
                                    locals[usize::from(s)].clone()
                                };
                                caps.push(val);
                            }
                            stack.push(Value::Func(Func(Callable::Closure {
                                chunk_id: *cid,
                                captures: Arc::new(caps),
                            })));
                        }
                        Op::MakeList(n) => {
                            let count = usize::from(*n);
                            self.alloc_values(count)?;
                            let split = stack.len() - count;
                            let vals = stack.split_off(split);
                            stack.push(Value::list(vals));
                        }
                        Op::MakeTuple(n) => {
                            let count = usize::from(*n);
                            self.alloc_values(count)?;
                            let split = stack.len() - count;
                            let vals = stack.split_off(split);
                            stack.push(Value::tuple(vals));
                        }
                        Op::MakeSet(n) => {
                            let count = usize::from(*n);
                            self.alloc_values(count)?;
                            let split = stack.len() - count;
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
                            let count = usize::from(*n);
                            self.alloc_values(count * 2)?;
                            let split = stack.len() - count * 2;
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
                        Op::MakeRecord(keys) => {
                            let count = keys.len();
                            let key_bytes: usize = keys.iter().map(|k| k.len()).sum();
                            self.alloc_record(count, key_bytes)?;
                            let split = stack.len() - count;
                            let mut rec = BTreeMap::new();
                            for (k, v) in keys.iter().zip(stack.drain(split..)) {
                                rec.insert(Arc::clone(k), v);
                            }
                            stack.push(Value::Record(Arc::new(rec)));
                        }
                        Op::MakeVariant {
                            enum_name,
                            tag,
                            has_payload,
                        } => {
                            self.alloc_variant(enum_name, tag, *has_payload)?;
                            let payload = if *has_payload {
                                Some(stack.pop().expect("variant payload on stack"))
                            } else {
                                None
                            };
                            stack.push(Value::variant(
                                Arc::clone(enum_name),
                                Arc::clone(tag),
                                payload,
                            ));
                        }
                        Op::GetField(field) => {
                            let rec_val = stack.pop().expect("record on stack");
                            let Value::Record(rec) = rec_val else {
                                return body_error("value is not a record", pos);
                            };
                            let Some(val) = rec.get(field) else {
                                return body_error(format!("record has no field :{field}"), pos);
                            };
                            stack.push(val.clone());
                        }
                        Op::SetFields(keys) => {
                            let count = keys.len();
                            let split = stack.len() - count;
                            let rec_idx = split - 1;
                            let rec_val =
                                std::mem::replace(&mut stack[rec_idx], Value::Bool(false));
                            let Value::Record(mut rec) = rec_val else {
                                stack.truncate(rec_idx);
                                return body_error("value is not a record", pos);
                            };
                            for k in keys {
                                if !rec.contains_key(k) {
                                    stack.truncate(rec_idx);
                                    return body_error(format!("record has no field :{k}"), pos);
                                }
                            }
                            if Arc::strong_count(&rec) == 1 {
                                self.spend(keys.len() as u64)?;
                            } else {
                                let key_bytes: usize = rec.keys().map(|k| k.len()).sum();
                                self.spend(rec.len() as u64)?;
                                self.alloc_record(rec.len(), key_bytes)?;
                            }
                            let out = Arc::make_mut(&mut rec);
                            for (k, v) in keys.iter().zip(stack.drain(split..)) {
                                out.insert(Arc::clone(k), v);
                            }
                            stack[rec_idx] = Value::Record(rec);
                        }
                        Op::UpdateField(field) => {
                            let callee = stack.pop().expect("update function on stack");
                            let rec_val = stack.pop().expect("record on stack");
                            let Value::Record(rec) = rec_val else {
                                return body_error("value is not a record", pos);
                            };
                            let Some(current) = rec.get(field).cloned() else {
                                return body_error(format!("record has no field :{field}"), pos);
                            };
                            frames.push(CallFrame::UpdateRecord {
                                record: rec,
                                field: Arc::clone(field),
                                pending: Some((callee, current)),
                                pos,
                            });
                            self.depth = base_depth + frames.len();
                            return Ok(None);
                        }
                        Op::JumpIfFalse(target) => {
                            let cond = stack.pop().expect("condition on stack");
                            let Value::Bool(b) = cond else {
                                return body_error("condition is not a bool", pos);
                            };
                            if !b {
                                *frame_pc = *target as usize;
                            }
                        }
                        Op::Jump(target) => {
                            *frame_pc = *target as usize;
                        }
                        Op::TryMatch { rule, fail_target } => {
                            let scrut = stack.pop().expect("scrutinee on stack");
                            if !match_rule(rule, &scrut, locals) {
                                *frame_pc = *fail_target as usize;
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
                                handler_pc: *target as usize,
                                stack_len: stack.len(),
                            });
                        }
                        Op::PopRecover => {
                            let popped = handlers.pop();
                            debug_assert!(matches!(popped, Some(HandlerFrame::Recover { .. })));
                        }
                        Op::PushFinally(target) => {
                            handlers.push(HandlerFrame::Finally {
                                cleanup_pc: *target as usize,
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
                        Op::TryOption => {
                            let val = stack.pop().expect("option value on stack");
                            match val {
                                Value::Option(Some(inner)) => {
                                    stack.push((*inner).clone());
                                }
                                Value::Option(None) => {
                                    return self.unwind_try_nil(frames, stack, base_depth);
                                }
                                _ => {
                                    return body_error("? expects an option value", pos);
                                }
                            }
                        }
                        Op::CallBuiltin(b, argc) | Op::TailCallBuiltin(b, argc) => {
                            let is_tail = matches!(op, Op::TailCallBuiltin(_, _));
                            let b = *b;
                            let count = usize::from(*argc);
                            let split = stack.len() - count;
                            if let Some(res) = self.try_builtin_slice(b, &stack[split..], pos) {
                                let res = res?;
                                if is_tail {
                                    stack.truncate(split);
                                    if let Some(popped) = frames.pop() {
                                        self.release_frame_owned(popped);
                                    }
                                    self.depth = base_depth + frames.len();
                                    if frames.is_empty() {
                                        return Ok(Some(VmStep::Done(res)));
                                    }
                                    stack.push(res);
                                    return Ok(None);
                                }
                                if count > 0 {
                                    stack[split] = res;
                                    stack.truncate(split + 1);
                                } else {
                                    stack.push(res);
                                }
                                continue;
                            }
                            let args = stack.split_off(split);
                            #[cfg(feature = "io")]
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
                                #[cfg(feature = "io")]
                                can_await,
                            )? {
                                return Ok(Some(VmStep::Done(res)));
                            }
                            return Ok(None);
                        }
                        Op::Call(argc) | Op::TailCall(argc) => {
                            let is_tail = matches!(op, Op::TailCall(_));
                            let count = usize::from(*argc);
                            let split = stack.len() - count;
                            if let Value::Func(Func(Callable::Builtin(b))) = &stack[split - 1] {
                                let b = *b;
                                if let Some(res) = self.try_builtin_slice(b, &stack[split..], pos) {
                                    let res = res?;
                                    stack.truncate(split - 1);
                                    if is_tail {
                                        if let Some(popped) = frames.pop() {
                                            self.release_frame(&popped);
                                        }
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
                            }
                            if let Value::Func(Func(Callable::Closure {
                                chunk_id: cid,
                                captures,
                            })) = &stack[split - 1]
                            {
                                let cid = *cid;
                                let captures = Arc::clone(captures);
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
                                    (Vec::new(), split - 1)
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
                                return Ok(None);
                            }
                            let args = stack.split_off(split);
                            let callee = stack.pop().expect("callee on stack");
                            #[cfg(feature = "io")]
                            if can_await {
                                match &callee {
                                    Value::Func(Func(Callable::Builtin(b))) => {
                                        return self.invoke_builtin_in_vm(
                                            *b, args, pos, frames, stack, base_depth, is_tail,
                                        );
                                    }
                                    Value::Func(Func(Callable::Command(name))) => {
                                        let name = Arc::clone(name);
                                        self.alloc_values(args.len() + 1)?;
                                        if is_tail {
                                            if let Some(popped) = frames.pop() {
                                                self.release_frame(&popped);
                                            }
                                            self.depth = base_depth + frames.len();
                                        }
                                        return Ok(Some(VmStep::Suspend {
                                            pending: PendingIo::Command { name, args },
                                            frames: std::mem::take(frames),
                                            stack: std::mem::take(stack),
                                            pos,
                                        }));
                                    }
                                    _ => {}
                                }
                            }
                            if let Some(res) = self.push_call(
                                callee,
                                args,
                                pos,
                                frames,
                                stack,
                                base_depth,
                                is_tail,
                                #[cfg(feature = "io")]
                                can_await,
                            )? {
                                return Ok(Some(VmStep::Done(res)));
                            }
                            return Ok(None);
                        }
                        Op::Return => {
                            let res = stack.pop().expect("return value on stack");
                            if let Some(popped) = frames.pop() {
                                self.release_frame_owned(popped);
                            }
                            self.depth = base_depth + frames.len();
                            if frames.is_empty() {
                                return Ok(Some(VmStep::Done(res)));
                            }
                            stack.push(res);
                            return Ok(None);
                        }
                    }
                }
            }
        }
    }
}

fn match_rule(rule: &PatRule, v: &Value, locals: &mut [Value]) -> bool {
    match (rule, v) {
        (PatRule::Wild, _) => true,
        (PatRule::Var(slot), _) => {
            locals[usize::from(*slot)] = v.clone();
            true
        }
        (PatRule::Int(a), Value::Int(b)) => a == b,
        (PatRule::Bool(a), Value::Bool(b)) => a == b,
        (PatRule::Char(a), Value::Char(b)) => a == b,
        (PatRule::Text(a), Value::Text(b)) => a == b,
        (PatRule::Unit, Value::Unit) => true,
        (PatRule::Nil, Value::Option(None)) => true,
        (PatRule::Some(inner), Value::Option(Some(x))) => match_rule(inner, x, locals),
        (PatRule::Some(_), Value::Option(None)) => false,
        (PatRule::Some(inner), plain) => match_rule(inner, plain, locals),
        (PatRule::EmptyList, Value::List(l)) => l.is_empty(),
        (PatRule::Cons(head, tail), Value::List(l)) => match l.head() {
            Some(first) => {
                match_rule(head, first, locals) && match_rule(tail, &Value::List(l.tail()), locals)
            }
            None => false,
        },
        (PatRule::Tuple(rules), Value::Tuple(items)) => {
            rules.len() == items.len()
                && rules
                    .iter()
                    .zip(items.iter())
                    .all(|(r, item)| match_rule(r, item, locals))
        }
        (PatRule::Record(fields), Value::Record(rec)) => fields
            .iter()
            .all(|(k, r)| rec.get(k).is_some_and(|val| match_rule(r, val, locals))),
        (
            PatRule::Variant {
                enum_name: pat_enum,
                tag: pat_tag,
                payload: pat_payload,
            },
            Value::Variant(variant),
        ) => {
            pat_enum == &variant.enum_name
                && pat_tag == &variant.tag
                && match (pat_payload, &variant.payload) {
                    (None, None) => true,
                    (Some(rule), Some(val)) => match_rule(rule, val, locals),
                    _ => false,
                }
        }
        (PatRule::TypeCheck(bt, inner), val) => {
            bt.matches_value(val) && match_rule(inner, val, locals)
        }
        _ => false,
    }
}

fn key_bytes(k: &Key) -> usize {
    let base = std::mem::size_of::<Key>();
    match k {
        Key::Text(s) => base.saturating_add(s.len()),
        _ => base,
    }
}

fn value_bytes(v: &Value) -> usize {
    let base = std::mem::size_of::<Value>();
    match v {
        Value::Text(s) => base.saturating_add(s.len()),
        Value::Option(Some(inner)) => base.saturating_add(value_bytes(inner)),
        Value::List(l) => l
            .as_slice()
            .iter()
            .fold(base, |acc, item| acc.saturating_add(value_bytes(item))),
        Value::Tuple(items) => items
            .iter()
            .fold(base, |acc, item| acc.saturating_add(value_bytes(item))),
        Value::Map(m) => m.iter().fold(base, |acc, (k, val)| {
            acc.saturating_add(key_bytes(k))
                .saturating_add(value_bytes(val))
        }),
        Value::Set(s) => s
            .iter()
            .fold(base, |acc, k| acc.saturating_add(key_bytes(k))),
        Value::Record(r) => r.iter().fold(base, |acc, (k, val)| {
            acc.saturating_add(k.len()).saturating_add(value_bytes(val))
        }),
        Value::Variant(var) => {
            let b = base
                .saturating_add(var.enum_name.len())
                .saturating_add(var.tag.len());
            var.payload
                .as_ref()
                .map_or(b, |p| b.saturating_add(value_bytes(p)))
        }
        _ => base,
    }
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

    fn make_chunk(params_count: u16, locals_count: u16, code: Vec<Op>) -> Chunk {
        let positions = vec![Pos::default(); code.len()];
        Chunk {
            params_count,
            locals_count,
            code,
            positions,
            source: None,
            has_effects: false,
        }
    }

    fn make_program(chunks: Vec<Chunk>) -> Program {
        Program::from_bytecode(
            Arc::from("test"),
            Arc::new(chunks),
            0,
            #[cfg(feature = "io")]
            Vec::new(),
            #[cfg(feature = "pipe")]
            Vec::new(),
        )
    }

    #[test]
    fn given_make_record_and_get_field_ops_when_run_then_returns_field_value() {
        let prog = make_program(vec![make_chunk(
            0,
            0,
            vec![
                Op::LoadText(Arc::from("ada")),
                Op::LoadInt(30),
                Op::MakeRecord(vec![Arc::from("name"), Arc::from("age")]),
                Op::GetField(Arc::from("age")),
                Op::Return,
            ],
        )]);
        let (res, _) = run(&prog, vec![], 1000);
        assert_eq!(res.unwrap(), Value::Int(30));
    }

    #[test]
    fn given_set_fields_op_when_run_then_returns_updated_record_preserving_other_fields() {
        let prog = make_program(vec![make_chunk(
            0,
            0,
            vec![
                Op::LoadText(Arc::from("ada")),
                Op::LoadInt(30),
                Op::MakeRecord(vec![Arc::from("name"), Arc::from("age")]),
                Op::LoadInt(31),
                Op::SetFields(vec![Arc::from("age")]),
                Op::Return,
            ],
        )]);
        let (res, _) = run(&prog, vec![], 1000);
        let mut expected = BTreeMap::new();
        expected.insert(Arc::from("age"), Value::Int(31));
        expected.insert(Arc::from("name"), Value::text("ada"));
        assert_eq!(res.unwrap(), Value::record(expected));
    }

    #[test]
    fn given_set_fields_op_with_unknown_field_when_run_then_returns_body_error() {
        let prog = make_program(vec![make_chunk(
            0,
            0,
            vec![
                Op::LoadInt(30),
                Op::MakeRecord(vec![Arc::from("age")]),
                Op::LoadInt(31),
                Op::SetFields(vec![Arc::from("nmae")]),
                Op::Return,
            ],
        )]);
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
        let entry_chunk = make_chunk(
            0,
            0,
            vec![
                Op::LoadText(Arc::from("ada")),
                Op::LoadInt(30),
                Op::MakeRecord(vec![Arc::from("name"), Arc::from("age")]),
                Op::LoadGlobal(1),
                Op::UpdateField(Arc::from("age")),
                Op::Return,
            ],
        );
        let prog = make_program(vec![entry_chunk, inc_chunk]);
        let (res, _) = run(&prog, vec![], 1000);
        let mut expected = BTreeMap::new();
        expected.insert(Arc::from("age"), Value::Int(31));
        expected.insert(Arc::from("name"), Value::text("ada"));
        assert_eq!(res.unwrap(), Value::record(expected));
    }

    #[test]
    fn given_pat_rule_record_when_matched_against_superset_record_then_binds_and_matches() {
        let prog = make_program(vec![make_chunk(
            0,
            1,
            vec![
                Op::LoadText(Arc::from("ada")),
                Op::LoadInt(30),
                Op::MakeRecord(vec![Arc::from("name"), Arc::from("age")]),
                Op::TryMatch {
                    rule: PatRule::Record(vec![(Arc::from("age"), PatRule::Var(0))]),
                    fail_target: 6,
                },
                Op::LoadLocal(0),
                Op::Return,
                Op::NoMatch,
            ],
        )]);
        let (res, _) = run(&prog, vec![], 1000);
        assert_eq!(res.unwrap(), Value::Int(30));
    }

    #[test]
    fn given_record_ops_under_tight_budget_when_run_then_budget_exceeded_stops_execution() {
        let prog = make_program(vec![make_chunk(
            0,
            0,
            vec![
                Op::LoadInt(1),
                Op::LoadInt(2),
                Op::MakeRecord(vec![Arc::from("a"), Arc::from("b")]),
                Op::Return,
            ],
        )]);
        let budget = CapBudget::new(1);
        let limits = Limits::unbounded(1000).with_budget(&budget);
        let (res, _) = run_with(&prog, vec![], &limits);
        assert!(matches!(res, Err(Stop::Memory)));
    }

    #[cfg(feature = "io")]
    #[test]
    fn given_update_field_with_io_command_callback_when_stepped_and_resumed_then_suspends_update_record_frame_and_completes(
    ) {
        let cb_chunk = make_chunk(
            1,
            1,
            vec![
                Op::LoadCommand(Arc::from("bump")),
                Op::LoadLocal(0),
                Op::Call(1),
                Op::Return,
            ],
        );
        let entry_chunk = make_chunk(
            0,
            0,
            vec![
                Op::LoadText(Arc::from("ada")),
                Op::LoadInt(30),
                Op::MakeRecord(vec![Arc::from("name"), Arc::from("age")]),
                Op::LoadGlobal(1),
                Op::UpdateField(Arc::from("age")),
                Op::Return,
            ],
        );
        let prog = make_program(vec![entry_chunk, cb_chunk]);
        let limits = Limits::unbounded(1000);
        let mut m = Machine::with_used(&prog, &limits, 0);
        let step = m.call_top_step(vec![]).unwrap();
        let VmStep::Suspend {
            pending,
            frames,
            stack,
            ..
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
            .any(|f| matches!(f, CallFrame::UpdateRecord { field, pending: None, .. } if field.as_ref() == "age")));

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
        let unit_prog = make_program(vec![make_chunk(
            0,
            0,
            vec![
                Op::MakeVariant {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Pending"),
                    has_payload: false,
                },
                Op::Return,
            ],
        )]);
        let (res, _) = run(&unit_prog, vec![], 1000);
        assert_eq!(res.unwrap(), Value::variant("Event", "Pending", None));

        let payload_prog = make_program(vec![make_chunk(
            0,
            0,
            vec![
                Op::LoadText(Arc::from("a@example.test")),
                Op::MakeRecord(vec![Arc::from("email")]),
                Op::MakeVariant {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Signup"),
                    has_payload: true,
                },
                Op::Return,
            ],
        )]);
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
        let unit_prog = make_program(vec![make_chunk(
            0,
            0,
            vec![
                Op::MakeVariant {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Pending"),
                    has_payload: false,
                },
                Op::Return,
            ],
        )]);
        let budget = CapBudget::new(1);
        let limits = Limits::unbounded(1000).with_budget(&budget);
        let (res, _) = run_with(&unit_prog, vec![], &limits);
        assert!(matches!(res, Err(Stop::Memory)));

        let payload_prog = make_program(vec![make_chunk(
            0,
            0,
            vec![
                Op::LoadInt(7),
                Op::MakeVariant {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Id"),
                    has_payload: true,
                },
                Op::Return,
            ],
        )]);
        let budget2 = CapBudget::new(4);
        let limits2 = Limits::unbounded(1000).with_budget(&budget2);
        let (res2, _) = run_with(&payload_prog, vec![], &limits2);
        assert!(matches!(res2, Err(Stop::Memory)));
    }

    #[test]
    fn given_pat_rule_variant_when_matched_then_checks_enum_tag_and_nested_payload_binding() {
        let prog = make_program(vec![make_chunk(
            1,
            2,
            vec![
                Op::LoadLocal(0),
                Op::TryMatch {
                    rule: PatRule::Variant {
                        enum_name: Arc::from("Event"),
                        tag: Arc::from("Pending"),
                        payload: None,
                    },
                    fail_target: 4,
                },
                Op::LoadText(Arc::from("waiting")),
                Op::Return,
                Op::LoadLocal(0),
                Op::TryMatch {
                    rule: PatRule::Variant {
                        enum_name: Arc::from("Event"),
                        tag: Arc::from("Signup"),
                        payload: Some(Box::new(PatRule::Record(vec![(
                            Arc::from("email"),
                            PatRule::Var(1),
                        )]))),
                    },
                    fail_target: 8,
                },
                Op::LoadLocal(1),
                Op::Return,
                Op::LoadText(Arc::from("other")),
                Op::Return,
            ],
        )]);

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
