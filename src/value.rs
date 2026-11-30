use crate::builtins::Builtin;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

/// Scalar value suitable for use as a map key or set member (`int`, `bool`, `char`, `text`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    Int(i64),
    Bool(bool),
    Char(char),
    Text(Arc<str>),
}

/// An immutable, slice-backed list value supporting `O(1)` [`ListVal::tail`].
#[derive(Clone, Debug)]
pub struct ListVal {
    buf: Arc<Vec<Value>>,
    off: usize,
}

impl ListVal {
    pub fn new(items: Vec<Value>) -> Self {
        ListVal {
            buf: Arc::new(items),
            off: 0,
        }
    }

    pub fn as_slice(&self) -> &[Value] {
        &self.buf[self.off..]
    }

    pub fn len(&self) -> usize {
        self.buf.len() - self.off
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn head(&self) -> Option<&Value> {
        self.as_slice().first()
    }

    pub fn tail(&self) -> ListVal {
        ListVal {
            buf: self.buf.clone(),
            off: (self.off + 1).min(self.buf.len()),
        }
    }
}

impl PartialEq for ListVal {
    fn eq(&self, other: &ListVal) -> bool {
        self.as_slice() == other.as_slice()
    }
}

/// First-class callable function or closure value.
#[derive(Clone, PartialEq)]
pub struct Func(pub(crate) Callable);

impl Drop for Func {
    /// A closure built in a loop can capture the previous one, so captures
    /// nest as deep as the loop ran; dropping them recursively would use one
    /// stack frame per level. Uniquely owned captures are unlinked onto a
    /// heap worklist instead.
    fn drop(&mut self) {
        let Callable::Closure { captures, .. } = &mut self.0 else {
            return;
        };
        let Some(items) = Arc::get_mut(captures) else {
            return;
        };
        if items.is_empty() {
            return;
        }
        let mut pending = std::mem::take(items);
        while let Some(mut value) = pending.pop() {
            detach_owned_children(&mut value, &mut pending);
        }
    }
}

fn detach_owned_children(value: &mut Value, out: &mut Vec<Value>) {
    match value {
        Value::Func(Func(Callable::Closure { captures, .. })) => {
            if let Some(items) = Arc::get_mut(captures) {
                out.append(items);
            }
        }
        Value::List(list) => {
            if let Some(items) = Arc::get_mut(&mut list.buf) {
                out.append(items);
            }
        }
        Value::Tuple(items) => {
            if let Some(items) = Arc::get_mut(items) {
                out.append(items);
            }
        }
        Value::Map(map) => {
            if let Some(map) = Arc::get_mut(map) {
                out.extend(std::mem::take(map).into_values());
            }
        }
        Value::Option(Some(inner)) => {
            if let Some(inner) = Arc::get_mut(inner) {
                out.push(std::mem::replace(inner, Value::Bool(false)));
            }
        }
        _ => {}
    }
}

#[derive(Clone, PartialEq)]
pub(crate) enum Callable {
    Closure {
        chunk_id: u32,
        captures: Arc<Vec<Value>>,
    },
    Builtin(Builtin),
    #[cfg(feature = "io")]
    Command(Arc<str>),
    #[cfg(feature = "pipe")]
    PipeSource(Arc<str>),
}

impl fmt::Debug for Func {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Callable::Closure { .. } => f.write_str("#<fn>"),
            Callable::Builtin(b) => write!(f, "#<builtin {}>", b.name()),
            #[cfg(feature = "io")]
            Callable::Command(name) => write!(f, "#<command {name}>"),
            #[cfg(feature = "pipe")]
            Callable::PipeSource(name) => write!(f, "#<pipe-source {name}>"),
        }
    }
}

/// A pure, inert stream pipeline blueprint value (`(pipe T)`).
#[cfg(feature = "pipe")]
#[derive(Clone, PartialEq)]
pub struct Pipe(pub Arc<PipeVal>);

#[cfg(feature = "pipe")]
impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("#<pipe>")
    }
}

/// Algebraic AST of lazy stream source and operator stages in a [`Pipe`].
#[cfg(feature = "pipe")]
#[derive(Clone, Debug, PartialEq)]
pub enum PipeVal {
    FromList(ListVal),
    Empty,
    Once(Value),
    Iterate {
        init: Value,
        step: Func,
    },
    Unfold {
        seed: Value,
        step: Func,
    },
    Source {
        name: Arc<str>,
        args: Vec<Value>,
    },
    Map(Arc<PipeVal>, Func),
    Filter(Arc<PipeVal>, Func),
    FilterMap(Arc<PipeVal>, Func),
    FlatMap(Arc<PipeVal>, Func),
    Scan {
        upstream: Arc<PipeVal>,
        init: Value,
        step: Func,
    },
    Take(Arc<PipeVal>, i64),
    Drop(Arc<PipeVal>, i64),
    TakeWhile(Arc<PipeVal>, Func),
    Chunks(Arc<PipeVal>, i64),
    Merge(Vec<Arc<PipeVal>>),
    Zip(Arc<PipeVal>, Arc<PipeVal>),
    Enumerate(Arc<PipeVal>),
    EvalMap(Arc<PipeVal>, Func),
    ChunksTimeout {
        upstream: Arc<PipeVal>,
        size: i64,
        timeout_ms: i64,
    },
    Throttle {
        upstream: Arc<PipeVal>,
        ms: i64,
    },
    Debounce {
        upstream: Arc<PipeVal>,
        ms: i64,
    },
    Timeout {
        upstream: Arc<PipeVal>,
        ms: i64,
    },
    DelayBy {
        upstream: Arc<PipeVal>,
        ms: i64,
    },
}

/// Longest upstream chain of stages a pipe may have. Every pass over a pipe,
/// in klisp and in the hosts that run it, follows this chain, so a stage
/// that would make it longer is a body error.
#[cfg(feature = "pipe")]
pub const MAX_PIPE_DEPTH: usize = 256;

#[cfg(feature = "pipe")]
impl PipeVal {
    fn upstreams(&self) -> Vec<&PipeVal> {
        match self {
            PipeVal::FromList(_)
            | PipeVal::Empty
            | PipeVal::Once(_)
            | PipeVal::Iterate { .. }
            | PipeVal::Unfold { .. }
            | PipeVal::Source { .. } => Vec::new(),
            PipeVal::Map(up, _)
            | PipeVal::Filter(up, _)
            | PipeVal::FilterMap(up, _)
            | PipeVal::FlatMap(up, _)
            | PipeVal::Take(up, _)
            | PipeVal::Drop(up, _)
            | PipeVal::TakeWhile(up, _)
            | PipeVal::Chunks(up, _)
            | PipeVal::Enumerate(up)
            | PipeVal::EvalMap(up, _)
            | PipeVal::Scan { upstream: up, .. }
            | PipeVal::ChunksTimeout { upstream: up, .. }
            | PipeVal::Throttle { upstream: up, .. }
            | PipeVal::Debounce { upstream: up, .. }
            | PipeVal::Timeout { upstream: up, .. }
            | PipeVal::DelayBy { upstream: up, .. } => vec![up.as_ref()],
            PipeVal::Merge(ups) => ups.iter().map(Arc::as_ref).collect(),
            PipeVal::Zip(a, b) => vec![a.as_ref(), b.as_ref()],
        }
    }

    /// Number of stages on the longest upstream chain, this stage included.
    pub fn depth(&self) -> usize {
        let mut memo: std::collections::HashMap<*const PipeVal, usize> =
            std::collections::HashMap::new();
        let mut stack: Vec<(&PipeVal, bool)> = vec![(self, false)];
        while let Some((node, children_done)) = stack.pop() {
            let key: *const PipeVal = node;
            if memo.contains_key(&key) {
                continue;
            }
            let ups = node.upstreams();
            if children_done {
                let deepest = ups
                    .iter()
                    .map(|u| memo[&(*u as *const PipeVal)])
                    .max()
                    .unwrap_or(0);
                memo.insert(key, deepest + 1);
            } else {
                stack.push((node, true));
                stack.extend(ups.into_iter().map(|u| (u, false)));
            }
        }
        memo[&(self as *const PipeVal)]
    }
}

/// Stream terminal operation returning `(io R)` and yielded via [`crate::StepResult::Pipe`].
#[cfg(feature = "pipe")]
#[derive(Clone, Debug, PartialEq)]
pub enum PipeTerminal {
    Fold {
        pipe: Arc<PipeVal>,
        init: Value,
        step: Func,
    },
    Collect(Arc<PipeVal>),
    First(Arc<PipeVal>),
    Count(Arc<PipeVal>),
    ForEach {
        pipe: Arc<PipeVal>,
        action: Func,
    },
}

#[cfg(feature = "io")]
#[derive(Clone)]
pub struct Io(pub(crate) Arc<IoVal>);

#[cfg(feature = "io")]
impl fmt::Debug for Io {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("#<io>")
    }
}

#[cfg(feature = "io")]
#[derive(Clone, Debug)]
pub(crate) enum IoVal {
    Done(Value),
    Fail(Arc<str>),
    Command {
        name: Arc<str>,
        args: Vec<Value>,
    },
    Then(Arc<IoVal>, Func),
    Map(Arc<IoVal>, Func),
    Catch(Arc<IoVal>, Func),
    All(Vec<Arc<IoVal>>),
    #[cfg(feature = "pipe")]
    Pipe(PipeTerminal),
}

/// A runtime value passed into, computed by, or returned from a klisp function.
#[derive(Clone, Debug)]
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(Arc<str>),
    Char(char),
    List(ListVal),
    Tuple(Arc<Vec<Value>>),
    Map(Arc<BTreeMap<Key, Value>>),
    Set(Arc<BTreeSet<Key>>),
    Option(Option<Arc<Value>>),
    Func(Func),
    #[cfg(feature = "io")]
    Io(Io),
    #[cfg(feature = "pipe")]
    Pipe(Pipe),
}

impl Value {
    pub fn text(s: &str) -> Value {
        Value::Text(Arc::from(s))
    }

    pub fn list(items: Vec<Value>) -> Value {
        Value::List(ListVal::new(items))
    }

    pub fn tuple(items: Vec<Value>) -> Value {
        Value::Tuple(Arc::new(items))
    }

    pub fn some(v: Value) -> Value {
        Value::Option(Some(Arc::new(v)))
    }

    pub fn nil() -> Value {
        Value::Option(None)
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Bool(_) => "bool",
            Value::Text(_) => "text",
            Value::Char(_) => "char",
            Value::List(_) => "list",
            Value::Tuple(_) => "tuple",
            Value::Map(_) => "map",
            Value::Set(_) => "set",
            Value::Option(_) => "option",
            Value::Func(_) => "function",
            #[cfg(feature = "io")]
            Value::Io(_) => "io",
            #[cfg(feature = "pipe")]
            Value::Pipe(_) => "pipe",
        }
    }

    pub fn key(&self) -> Option<Key> {
        match self {
            Value::Int(n) => Some(Key::Int(*n)),
            Value::Bool(b) => Some(Key::Bool(*b)),
            Value::Char(c) => Some(Key::Char(*c)),
            Value::Text(s) => Some(Key::Text(s.clone())),
            _ => None,
        }
    }

    pub fn compare(&self, other: &Value) -> Option<Ordering> {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
            (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
            (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
            (Value::Char(a), Value::Char(b)) => Some(a.cmp(b)),
            (Value::Text(a), Value::Text(b)) => Some(a.cmp(b)),
            _ => None,
        }
    }

    pub fn heap_bytes(&self) -> usize {
        let word = std::mem::size_of::<Value>();
        match self {
            Value::Text(s) => s.len(),
            Value::List(l) => l.as_slice().iter().map(|v| word + v.heap_bytes()).sum(),
            Value::Tuple(items) => items.iter().map(|v| word + v.heap_bytes()).sum(),
            Value::Map(m) => m.values().map(|v| word * 2 + v.heap_bytes()).sum(),
            Value::Set(s) => s.len() * word,
            Value::Option(Some(v)) => word + v.heap_bytes(),
            #[cfg(feature = "io")]
            Value::Io(io) => io_heap_bytes(&io.0, word),
            #[cfg(feature = "pipe")]
            Value::Pipe(pipe) => pipe_heap_bytes(&pipe.0, word),
            _ => 0,
        }
    }
}

#[cfg(feature = "pipe")]
fn pipe_heap_bytes(pipe: &PipeVal, word: usize) -> usize {
    match pipe {
        PipeVal::FromList(l) => {
            word + l
                .as_slice()
                .iter()
                .map(|v| word + v.heap_bytes())
                .sum::<usize>()
        }
        PipeVal::Empty => word,
        PipeVal::Once(v) => word + v.heap_bytes(),
        PipeVal::Iterate { init, .. } => word * 2 + init.heap_bytes(),
        PipeVal::Unfold { seed, .. } => word * 2 + seed.heap_bytes(),
        PipeVal::Source { name, args } => {
            word + name.len() + args.iter().map(|v| word + v.heap_bytes()).sum::<usize>()
        }
        PipeVal::Map(up, _)
        | PipeVal::Filter(up, _)
        | PipeVal::FilterMap(up, _)
        | PipeVal::FlatMap(up, _)
        | PipeVal::TakeWhile(up, _)
        | PipeVal::EvalMap(up, _) => word * 2 + pipe_heap_bytes(up, word),
        PipeVal::Scan { upstream, init, .. } => {
            word * 3 + init.heap_bytes() + pipe_heap_bytes(upstream, word)
        }
        PipeVal::Take(up, _)
        | PipeVal::Drop(up, _)
        | PipeVal::Chunks(up, _)
        | PipeVal::Enumerate(up)
        | PipeVal::Throttle { upstream: up, .. }
        | PipeVal::Debounce { upstream: up, .. }
        | PipeVal::Timeout { upstream: up, .. }
        | PipeVal::DelayBy { upstream: up, .. } => word * 2 + pipe_heap_bytes(up, word),
        PipeVal::ChunksTimeout { upstream, .. } => word * 3 + pipe_heap_bytes(upstream, word),
        PipeVal::Merge(items) => {
            word + items
                .iter()
                .map(|p| word + pipe_heap_bytes(p, word))
                .sum::<usize>()
        }
        PipeVal::Zip(a, b) => word * 2 + pipe_heap_bytes(a, word) + pipe_heap_bytes(b, word),
    }
}

#[cfg(feature = "pipe")]
fn pipe_terminal_heap_bytes(term: &PipeTerminal, word: usize) -> usize {
    match term {
        PipeTerminal::Fold { pipe, init, .. } => {
            word * 3 + init.heap_bytes() + pipe_heap_bytes(pipe, word)
        }
        PipeTerminal::Collect(p) | PipeTerminal::First(p) | PipeTerminal::Count(p) => {
            word + pipe_heap_bytes(p, word)
        }
        PipeTerminal::ForEach { pipe, .. } => word * 2 + pipe_heap_bytes(pipe, word),
    }
}

#[cfg(feature = "io")]
fn io_heap_bytes(io: &IoVal, word: usize) -> usize {
    match io {
        IoVal::Done(v) => word + v.heap_bytes(),
        IoVal::Fail(s) => word + s.len(),
        IoVal::Command { name, args } => {
            word + name.len() + args.iter().map(|v| word + v.heap_bytes()).sum::<usize>()
        }
        IoVal::Then(inner, _) | IoVal::Map(inner, _) | IoVal::Catch(inner, _) => {
            word * 2 + io_heap_bytes(inner, word)
        }
        IoVal::All(items) => {
            word + items
                .iter()
                .map(|item| word + io_heap_bytes(item, word))
                .sum::<usize>()
        }
        #[cfg(feature = "pipe")]
        IoVal::Pipe(term) => pipe_terminal_heap_bytes(term, word),
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Char(a), Value::Char(b)) => a == b,
            (Value::Text(a), Value::Text(b)) => a == b,
            (Value::List(a), Value::List(b)) => a.as_slice() == b.as_slice(),
            (Value::Tuple(a), Value::Tuple(b)) => a == b,
            (Value::Map(a), Value::Map(b)) => a == b,
            (Value::Set(a), Value::Set(b)) => a == b,
            (Value::Option(a), Value::Option(b)) => a == b,
            _ => false,
        }
    }
}

impl From<i64> for Value {
    fn from(n: i64) -> Value {
        Value::Int(n)
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Value {
        Value::Float(n)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::text(s)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Key::Int(n) => write!(f, "{n}"),
            Key::Bool(b) => write!(f, "{b}"),
            Key::Char(c) => write_char(f, *c),
            Key::Text(s) => write!(f, "{s:?}"),
        }
    }
}

fn write_char(f: &mut fmt::Formatter<'_>, c: char) -> fmt::Result {
    match c {
        ' ' => f.write_str("\\space"),
        '\n' => f.write_str("\\newline"),
        '\t' => f.write_str("\\tab"),
        c => write!(f, "\\{c}"),
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(n) => write!(f, "{n}"),
            Value::Float(x) => {
                if x.fract() == 0.0 && x.abs() < 1e15 {
                    write!(f, "{x:.1}")
                } else {
                    write!(f, "{x}")
                }
            }
            Value::Bool(b) => write!(f, "{b}"),
            Value::Text(s) => write!(f, "{s:?}"),
            Value::Char(c) => write_char(f, *c),
            Value::List(l) => {
                f.write_str("'(")?;
                for (i, v) in l.as_slice().iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{v}")?;
                }
                f.write_str(")")
            }
            Value::Tuple(items) => {
                f.write_str("[")?;
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{v}")?;
                }
                f.write_str("]")
            }
            Value::Map(m) => {
                f.write_str("{")?;
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{k} {v}")?;
                }
                f.write_str("}")
            }
            Value::Set(s) => {
                f.write_str("#{")?;
                for (i, k) in s.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{k}")?;
                }
                f.write_str("}")
            }
            Value::Option(None) => f.write_str("nil"),
            Value::Option(Some(v)) => write!(f, "(some {v})"),
            Value::Func(func) => write!(f, "{func:?}"),
            #[cfg(feature = "io")]
            Value::Io(_) => f.write_str("#<io>"),
            #[cfg(feature = "pipe")]
            Value::Pipe(_) => f.write_str("#<pipe>"),
        }
    }
}
