use crate::ast::{Lambda, Pos};
use crate::budget::{Limits, CANCEL_POLL_STEPS};
use crate::bytecode::{compile_functions, Chunk, Op, PatRule};
use crate::value::{Callable, Func, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Debug)]
pub(crate) enum Stop {
    Fuel,
    Cancelled,
    Memory,
    Body(String, Pos),
}

pub(crate) fn body_error<T>(msg: impl Into<String>, pos: Pos) -> Result<T, Stop> {
    Err(Stop::Body(msg.into(), pos))
}

#[derive(Debug)]
pub(crate) struct Program {
    pub(crate) name: Arc<str>,
    #[cfg(feature = "io")]
    pub(crate) commands: Vec<crate::io::CommandSig>,
    pub(crate) chunks: Arc<Vec<Chunk>>,
    #[cfg(feature = "io")]
    pub(crate) chunks_digest: i64,
    pub(crate) entry_chunk: u32,
}

impl Program {
    pub(crate) fn new_single(
        name: Arc<str>,
        lambda: &Lambda,
        #[cfg(feature = "io")] commands: Vec<crate::io::CommandSig>,
    ) -> Self {
        let defs = [(Arc::clone(&name), Arc::new(lambda.clone()))];
        let chunks = compile_functions(
            &defs,
            #[cfg(feature = "io")]
            &commands,
        );
        #[cfg(feature = "io")]
        let chunks_digest = crate::artifact::chunks_digest(&chunks);
        Program {
            name,
            #[cfg(feature = "io")]
            commands,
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
        #[cfg(feature = "io")] commands: Vec<crate::io::CommandSig>,
    ) -> Self {
        #[cfg(feature = "io")]
        let chunks_digest = crate::artifact::chunks_digest(&chunks);
        Program {
            name,
            #[cfg(feature = "io")]
            commands,
            chunks,
            #[cfg(feature = "io")]
            chunks_digest,
            entry_chunk,
        }
    }
}

struct CallFrame {
    chunk_id: u32,
    pc: usize,
    locals: Vec<Value>,
}

pub(crate) struct Machine<'p, 'l> {
    program: &'p Program,
    limits: &'l Limits<'l>,
    pub(crate) used: u64,
    charged: usize,
    depth: usize,
}

#[cfg(test)]
pub(crate) fn run(program: &Program, args: Vec<Value>, fuel: u64) -> (Result<Value, Stop>, u64) {
    run_with(program, args, &Limits::unbounded(fuel))
}

#[cfg(any(test, not(feature = "io")))]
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
            limits,
            used,
            charged: 0,
            depth: 0,
        }
    }

    pub(crate) fn release_all(&mut self) {
        self.limits.budget.release(self.charged);
        self.charged = 0;
    }

    pub(crate) fn call_top(&mut self, args: Vec<Value>) -> Result<Value, Stop> {
        let f = Value::Func(Func(Callable::Closure {
            chunk_id: self.program.entry_chunk,
            captures: Arc::new(Vec::new()),
        }));
        self.apply(&f, args, Pos::default())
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

    pub(crate) fn apply(&mut self, f: &Value, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        match f {
            Value::Func(Func(Callable::Builtin(b))) => self.builtin(*b, args, pos),
            #[cfg(feature = "io")]
            Value::Func(Func(Callable::Command(name))) => {
                self.alloc_values(args.len() + 1)?;
                Ok(Value::Io(crate::value::Io(Arc::new(
                    crate::value::IoVal::Command {
                        name: name.clone(),
                        args,
                    },
                ))))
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
        let mut locals = Vec::with_capacity(total);
        locals.extend_from_slice(captures);
        locals.extend(args);
        locals.resize(total, Value::nil());
        Ok(CallFrame {
            chunk_id,
            pc: 0,
            locals,
        })
    }

    fn release_frame(&mut self, frame: &CallFrame) {
        let bytes = frame
            .locals
            .len()
            .saturating_mul(std::mem::size_of::<Value>());
        self.limits.budget.release(bytes);
        self.charged = self.charged.saturating_sub(bytes);
    }

    fn run_closure(
        &mut self,
        chunk_id: u32,
        captures: &[Value],
        args: Vec<Value>,
        pos: Pos,
    ) -> Result<Value, Stop> {
        if self.depth >= self.limits.max_depth {
            return body_error("recursion too deep", pos);
        }
        let first_frame = self.make_frame(chunk_id, captures, args, pos)?;
        let base_depth = self.depth;
        self.depth += 1;
        let mut frames = vec![first_frame];
        let mut stack: Vec<Value> = Vec::new();
        let res = self.exec_frames(&mut frames, &mut stack, base_depth);
        for f in &frames {
            self.release_frame(f);
        }
        self.depth = base_depth;
        res
    }

    fn exec_frames(
        &mut self,
        frames: &mut Vec<CallFrame>,
        stack: &mut Vec<Value>,
        base_depth: usize,
    ) -> Result<Value, Stop> {
        let chunks = Arc::clone(&self.program.chunks);
        while let Some(frame) = frames.last_mut() {
            self.spend(1)?;
            let chunk = &chunks[frame.chunk_id as usize];
            let pc = frame.pc;
            let op = &chunk.code[pc];
            let pos = chunk.positions[pc];
            frame.pc += 1;

            match op {
                Op::LoadInt(n) => stack.push(Value::Int(*n)),
                Op::LoadFloat(x) => stack.push(Value::Float(*x)),
                Op::LoadBool(b) => stack.push(Value::Bool(*b)),
                Op::LoadChar(c) => stack.push(Value::Char(*c)),
                Op::LoadText(s) => stack.push(Value::Text(Arc::clone(s))),
                Op::LoadNil => stack.push(Value::nil()),
                Op::LoadLocal(slot) => {
                    stack.push(frame.locals[usize::from(*slot)].clone());
                }
                Op::StoreLocal(slot) => {
                    let v = stack.pop().expect("operand on stack");
                    frame.locals[usize::from(*slot)] = v;
                }
                Op::LoadGlobal(gid) => {
                    stack.push(Value::Func(Func(Callable::Closure {
                        chunk_id: *gid,
                        captures: Arc::new(Vec::new()),
                    })));
                }
                Op::LoadBuiltin(b) => {
                    stack.push(Value::Func(Func(Callable::Builtin(*b))));
                }
                #[cfg(feature = "io")]
                Op::LoadCommand(name) => {
                    stack.push(Value::Func(Func(Callable::Command(Arc::clone(name)))));
                }
                Op::MakeClosure {
                    chunk_id,
                    capture_slots,
                } => {
                    let mut caps = Vec::with_capacity(capture_slots.len());
                    for s in capture_slots {
                        caps.push(frame.locals[usize::from(*s)].clone());
                    }
                    stack.push(Value::Func(Func(Callable::Closure {
                        chunk_id: *chunk_id,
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
                    let vals = stack.split_off(split);
                    let mut set = BTreeSet::new();
                    for item in vals {
                        let Some(key) = item.key() else {
                            return body_error("set member is not a scalar", pos);
                        };
                        set.insert(key);
                    }
                    stack.push(Value::Set(Arc::new(set)));
                }
                Op::MakeMap(n) => {
                    let count = usize::from(*n);
                    self.alloc_values(count * 2)?;
                    let split = stack.len() - count * 2;
                    let items = stack.split_off(split);
                    let mut map = BTreeMap::new();
                    for pair in items.chunks(2) {
                        let Some(key) = pair[0].key() else {
                            return body_error("map key is not a scalar", pos);
                        };
                        map.insert(key, pair[1].clone());
                    }
                    stack.push(Value::Map(Arc::new(map)));
                }
                Op::JumpIfFalse(target) => {
                    let cond = stack.pop().expect("condition on stack");
                    let Value::Bool(b) = cond else {
                        return body_error("condition is not a bool", pos);
                    };
                    if !b {
                        frame.pc = *target as usize;
                    }
                }
                Op::Jump(target) => {
                    frame.pc = *target as usize;
                }
                Op::TryMatch { rule, fail_target } => {
                    let scrut = stack.pop().expect("scrutinee on stack");
                    if !match_rule(rule, &scrut, &mut frame.locals) {
                        frame.pc = *fail_target as usize;
                    }
                }
                Op::NoMatch => {
                    return body_error("no match arm applies", pos);
                }
                Op::Call(argc) => {
                    let count = usize::from(*argc);
                    let split = stack.len() - count;
                    let args = stack.split_off(split);
                    let callee = stack.pop().expect("callee on stack");
                    match callee {
                        Value::Func(Func(Callable::Builtin(b))) => {
                            let res = self.builtin(b, args, pos)?;
                            stack.push(res);
                        }
                        #[cfg(feature = "io")]
                        Value::Func(Func(Callable::Command(name))) => {
                            self.alloc_values(args.len() + 1)?;
                            stack.push(Value::Io(crate::value::Io(Arc::new(
                                crate::value::IoVal::Command { name, args },
                            ))));
                        }
                        Value::Func(Func(Callable::Closure { chunk_id, captures })) => {
                            if base_depth + frames.len() >= self.limits.max_depth {
                                return body_error("recursion too deep", pos);
                            }
                            let new_frame = self.make_frame(chunk_id, &captures, args, pos)?;
                            frames.push(new_frame);
                            self.depth = base_depth + frames.len();
                        }
                        _ => return body_error("not a function", pos),
                    }
                }
                Op::TailCall(argc) => {
                    let count = usize::from(*argc);
                    let split = stack.len() - count;
                    let args = stack.split_off(split);
                    let callee = stack.pop().expect("callee on stack");
                    match callee {
                        Value::Func(Func(Callable::Builtin(b))) => {
                            let res = self.builtin(b, args, pos)?;
                            if let Some(popped) = frames.pop() {
                                self.release_frame(&popped);
                            }
                            self.depth = base_depth + frames.len();
                            if frames.is_empty() {
                                return Ok(res);
                            }
                            stack.push(res);
                        }
                        #[cfg(feature = "io")]
                        Value::Func(Func(Callable::Command(name))) => {
                            self.alloc_values(args.len() + 1)?;
                            let res = Value::Io(crate::value::Io(Arc::new(
                                crate::value::IoVal::Command { name, args },
                            )));
                            if let Some(popped) = frames.pop() {
                                self.release_frame(&popped);
                            }
                            self.depth = base_depth + frames.len();
                            if frames.is_empty() {
                                return Ok(res);
                            }
                            stack.push(res);
                        }
                        Value::Func(Func(Callable::Closure { chunk_id, captures })) => {
                            let new_frame = self.make_frame(chunk_id, &captures, args, pos)?;
                            let old = std::mem::replace(
                                frames.last_mut().expect("active frame"),
                                new_frame,
                            );
                            self.release_frame(&old);
                        }
                        _ => return body_error("not a function", pos),
                    }
                }
                Op::Return => {
                    let res = stack.pop().expect("return value on stack");
                    if let Some(popped) = frames.pop() {
                        self.release_frame(&popped);
                    }
                    self.depth = base_depth + frames.len();
                    if frames.is_empty() {
                        return Ok(res);
                    }
                    stack.push(res);
                }
            }
        }
        body_error("empty call frame stack", Pos::default())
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
        _ => false,
    }
}
