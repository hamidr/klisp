use crate::ast::{Expr, Kind, Lambda, Pat, PatKind, Pos, E};
use crate::builtins::Builtin;
use crate::signature::BoundaryType;
use crate::syntax::SymbolOrigin;
use crate::typer::{EffectfulLambdas, PartialArities, RecoverPatTypes};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PatRule {
    Wild,
    Var(u16),
    Int(i64),
    Bool(bool),
    Text(Arc<str>),
    Char(char),
    Unit,
    EmptyList,
    Cons(Box<PatRule>, Box<PatRule>),
    Nil,
    Some(Box<PatRule>),
    Tuple(Vec<PatRule>),
    Record(Vec<(Arc<str>, PatRule)>),
    Variant {
        enum_name: Arc<str>,
        tag: Arc<str>,
        payload: Option<Box<PatRule>>,
    },
    TypeCheck(BoundaryType, Box<PatRule>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    LoadInt(i64),
    LoadFloat(f64),
    LoadBool(bool),
    LoadChar(char),
    LoadText(Arc<str>),
    LoadUnit,
    LoadNil,
    LoadConst(crate::value::Value),
    LoadLocal(u16),
    MoveLocal(u16),
    StoreLocal(u16),
    LoadGlobal(u32),
    LoadBuiltin(Builtin),
    #[cfg(feature = "io")]
    LoadCommand(Arc<str>),
    #[cfg(feature = "pipe")]
    LoadPipeSource(Arc<str>),
    MakeClosure {
        chunk_id: u32,
        capture_slots: Vec<u16>,
        move_captures: Vec<bool>,
    },
    MakeList(u16),
    MakeTuple(u16),
    MakeSet(u16),
    MakeMap(u16),
    MakeRecord(Vec<Arc<str>>),
    MakeVariant {
        enum_name: Arc<str>,
        tag: Arc<str>,
        has_payload: bool,
    },
    GetField(Arc<str>),
    SetFields(Vec<Arc<str>>),
    UpdateField(Arc<str>),
    JumpIfFalse(u32),
    Jump(u32),
    TryMatch {
        rule: PatRule,
        fail_target: u32,
    },
    NoMatch,
    Fail,
    PushRecover(u32),
    PopRecover,
    PushFinally(u32),
    PopFinallyNormal,
    EndFinally,
    TryOption,
    Call(u16),
    TailCall(u16),
    CallBuiltin(Builtin, u16),
    TailCallBuiltin(Builtin, u16),
    Return,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Chunk {
    pub(crate) params_count: u16,
    pub(crate) locals_count: u16,
    pub(crate) code: Vec<Op>,
    pub(crate) positions: Vec<Pos>,
    pub(crate) source: Option<Arc<str>>,
    pub(crate) has_effects: bool,
}

pub(crate) fn compile_functions(
    defs: &[(Arc<str>, Arc<Lambda>)],
    partial_arities: &PartialArities,
    recover_pat_types: &RecoverPatTypes,
    effectful_lambdas: &EffectfulLambdas,
    #[cfg(feature = "io")] commands: &[crate::io::CommandSig],
    #[cfg(feature = "pipe")] pipe_sources: &[crate::io::CommandSig],
) -> Vec<Chunk> {
    compile_functions_with_sources(
        defs,
        &[],
        partial_arities,
        recover_pat_types,
        effectful_lambdas,
        #[cfg(feature = "io")]
        commands,
        #[cfg(feature = "pipe")]
        pipe_sources,
    )
}

pub(crate) fn compile_functions_with_sources(
    defs: &[(Arc<str>, Arc<Lambda>)],
    sources: &[Option<Arc<str>>],
    partial_arities: &PartialArities,
    recover_pat_types: &RecoverPatTypes,
    effectful_lambdas: &EffectfulLambdas,
    #[cfg(feature = "io")] commands: &[crate::io::CommandSig],
    #[cfg(feature = "pipe")] pipe_sources: &[crate::io::CommandSig],
) -> Vec<Chunk> {
    let mut globals = BTreeMap::new();
    for (idx, (name, _)) in defs.iter().enumerate() {
        globals.insert(Arc::clone(name), u32::try_from(idx).unwrap_or(u32::MAX));
    }
    #[cfg(feature = "io")]
    let cmd_names: BTreeSet<Arc<str>> = commands
        .iter()
        .map(|c| Arc::from(c.name.as_str()))
        .collect();
    #[cfg(not(feature = "io"))]
    let cmd_names: BTreeSet<Arc<str>> = BTreeSet::new();
    #[cfg(feature = "pipe")]
    let pipe_src_names: BTreeSet<Arc<str>> = pipe_sources
        .iter()
        .map(|c| Arc::from(c.name.as_str()))
        .collect();
    #[cfg(not(feature = "pipe"))]
    let pipe_src_names: BTreeSet<Arc<str>> = BTreeSet::new();

    let mut chunks = vec![
        Chunk {
            params_count: 0,
            locals_count: 0,
            code: Vec::new(),
            positions: Vec::new(),
            source: None,
            has_effects: false,
        };
        defs.len()
    ];

    for (idx, (_, lambda)) in defs.iter().enumerate() {
        let nested_start = chunks.len();
        let mut chunk = compile_lambda(
            lambda,
            &[],
            &globals,
            partial_arities,
            recover_pat_types,
            effectful_lambdas,
            &cmd_names,
            &pipe_src_names,
            &mut chunks,
        );
        let source = sources.get(idx).and_then(Clone::clone);
        chunk.source = source.clone();
        chunks[idx] = chunk;
        for nested in &mut chunks[nested_start..] {
            nested.source = source.clone();
        }
    }
    for chunk in &mut chunks {
        optimize_last_use_moves(chunk);
    }
    chunks
}

fn fold_const_builtin(op: Builtin, args: &[crate::value::Value]) -> Option<crate::value::Value> {
    use crate::value::Value;
    match (op, args) {
        (Builtin::Add, [Value::Int(a), Value::Int(b)]) => a.checked_add(*b).map(Value::Int),
        (Builtin::Sub, [Value::Int(a), Value::Int(b)]) => a.checked_sub(*b).map(Value::Int),
        (Builtin::Mul, [Value::Int(a), Value::Int(b)]) => a.checked_mul(*b).map(Value::Int),
        (Builtin::Div, [Value::Int(a), Value::Int(b)]) => a.checked_div(*b).map(Value::Int),
        (Builtin::Rem, [Value::Int(a), Value::Int(b)]) => a.checked_rem(*b).map(Value::Int),
        (Builtin::Add, [Value::Float(a), Value::Float(b)]) => {
            let r = a + b;
            r.is_finite().then_some(Value::Float(r))
        }
        (Builtin::Sub, [Value::Float(a), Value::Float(b)]) => {
            let r = a - b;
            r.is_finite().then_some(Value::Float(r))
        }
        (Builtin::Mul, [Value::Float(a), Value::Float(b)]) => {
            let r = a * b;
            r.is_finite().then_some(Value::Float(r))
        }
        (Builtin::Div, [Value::Float(a), Value::Float(b)]) if *b != 0.0 => {
            let r = a / b;
            r.is_finite().then_some(Value::Float(r))
        }
        (Builtin::Lt | Builtin::Gt | Builtin::Le | Builtin::Ge, [a, b]) => {
            let ord = a.compare(b)?;
            Some(Value::Bool(match op {
                Builtin::Lt => ord.is_lt(),
                Builtin::Gt => ord.is_gt(),
                Builtin::Le => ord.is_le(),
                _ => ord.is_ge(),
            }))
        }
        (Builtin::Eq, [a, b]) => Some(Value::Bool(a == b)),
        (Builtin::Ne, [a, b]) => Some(Value::Bool(a != b)),
        (Builtin::Not, [Value::Bool(x)]) => Some(Value::Bool(!x)),
        (Builtin::ToFloat, [Value::Int(n)]) => Some(Value::Float(*n as f64)),
        _ => None,
    }
}

fn pat_rule_slots(rule: &PatRule, out: &mut Vec<u16>) {
    match rule {
        PatRule::Var(s) => out.push(*s),
        PatRule::Cons(h, t) => {
            pat_rule_slots(h, out);
            pat_rule_slots(t, out);
        }
        PatRule::Some(inner) => pat_rule_slots(inner, out),
        PatRule::Tuple(elems) => {
            for elem in elems {
                pat_rule_slots(elem, out);
            }
        }
        PatRule::Record(fields) => {
            for (_, sub) in fields {
                pat_rule_slots(sub, out);
            }
        }
        PatRule::Variant { payload, .. } => {
            if let Some(inner) = payload {
                pat_rule_slots(inner, out);
            }
        }
        PatRule::TypeCheck(_, inner) => pat_rule_slots(inner, out),
        PatRule::Wild
        | PatRule::Int(_)
        | PatRule::Bool(_)
        | PatRule::Text(_)
        | PatRule::Char(_)
        | PatRule::EmptyList
        | PatRule::Unit
        | PatRule::Nil => {}
    }
}

fn bit_set(bits: &mut [u64], slot: u16) {
    let idx = usize::from(slot);
    if let Some(word) = bits.get_mut(idx / 64) {
        *word |= 1u64 << (idx % 64);
    }
}

fn bit_clear(bits: &mut [u64], slot: u16) {
    let idx = usize::from(slot);
    if let Some(word) = bits.get_mut(idx / 64) {
        *word &= !(1u64 << (idx % 64));
    }
}

fn bit_contains(bits: &[u64], slot: u16) -> bool {
    let idx = usize::from(slot);
    bits.get(idx / 64)
        .is_some_and(|word| (*word & (1u64 << (idx % 64))) != 0)
}

fn bit_or(dst: &mut [u64], src: &[u64]) {
    for (d, s) in dst.iter_mut().zip(src.iter()) {
        *d |= *s;
    }
}

fn compute_op_live_out(
    op: &Op,
    pc: usize,
    live_in: &[Vec<u64>],
    out: &mut [u64],
    bound: &mut Vec<u16>,
) {
    out.fill(0);
    match op {
        Op::Jump(target) => {
            if let Some(t) = live_in.get(*target as usize) {
                bit_or(out, t);
            }
        }
        Op::JumpIfFalse(target) => {
            if let Some(next) = live_in.get(pc + 1) {
                bit_or(out, next);
            }
            if let Some(t) = live_in.get(*target as usize) {
                bit_or(out, t);
            }
        }
        Op::TryMatch { rule, fail_target } => {
            if let Some(next) = live_in.get(pc + 1) {
                bit_or(out, next);
                bound.clear();
                pat_rule_slots(rule, bound);
                for &s in bound.iter() {
                    bit_clear(out, s);
                }
            }
            if let Some(t) = live_in.get(*fail_target as usize) {
                bit_or(out, t);
            }
        }
        Op::PushRecover(target) | Op::PushFinally(target) => {
            if let Some(next) = live_in.get(pc + 1) {
                bit_or(out, next);
            }
            if let Some(t) = live_in.get(*target as usize) {
                bit_or(out, t);
            }
        }
        Op::Return | Op::NoMatch | Op::Fail | Op::TailCall(_) | Op::TailCallBuiltin(_, _) => {}
        _ => {
            if let Some(next) = live_in.get(pc + 1) {
                bit_or(out, next);
            }
        }
    }
}

fn active_handler_targets(code: &[Op]) -> Option<Vec<Vec<usize>>> {
    if !code
        .iter()
        .any(|op| matches!(op, Op::PushRecover(_) | Op::PushFinally(_)))
    {
        return None;
    }
    let mut active = Vec::new();
    let mut per_pc = Vec::with_capacity(code.len());
    for op in code {
        match op {
            Op::PushRecover(t) | Op::PushFinally(t) => {
                per_pc.push(active.clone());
                active.push(*t as usize);
            }
            Op::PopRecover | Op::PopFinallyNormal => {
                active.pop();
                per_pc.push(active.clone());
            }
            _ => {
                per_pc.push(active.clone());
            }
        }
    }
    Some(per_pc)
}

fn optimize_last_use_moves(chunk: &mut Chunk) {
    let n = chunk.code.len();
    let words = usize::from(chunk.locals_count).div_ceil(64);
    if n == 0 || words == 0 {
        return;
    }
    let handler_targets = active_handler_targets(&chunk.code);
    let mut live_in = vec![vec![0u64; words]; n];
    let mut live_out = vec![vec![0u64; words]; n];
    let mut scratch_out = vec![0u64; words];
    let mut scratch_in = vec![0u64; words];
    let mut bound = Vec::new();

    loop {
        let mut changed = false;
        for pc in (0..n).rev() {
            let op = &chunk.code[pc];
            compute_op_live_out(op, pc, &live_in, &mut scratch_out, &mut bound);
            if let Some(ref targets) = handler_targets {
                for &target in &targets[pc] {
                    if let Some(t) = live_in.get(target) {
                        bit_or(&mut scratch_out, t);
                    }
                }
            }
            live_out[pc].copy_from_slice(&scratch_out);
            scratch_in.copy_from_slice(&scratch_out);
            match op {
                Op::StoreLocal(s) => bit_clear(&mut scratch_in, *s),
                Op::LoadLocal(s) | Op::MoveLocal(s) => bit_set(&mut scratch_in, *s),
                Op::MakeClosure { capture_slots, .. } => {
                    for &s in capture_slots {
                        bit_set(&mut scratch_in, s);
                    }
                }
                _ => {}
            }
            if scratch_in != live_in[pc] {
                live_in[pc].copy_from_slice(&scratch_in);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    for (pc, op) in chunk.code.iter_mut().enumerate() {
        match op {
            Op::LoadLocal(s) => {
                if !bit_contains(&live_out[pc], *s) {
                    *op = Op::MoveLocal(*s);
                }
            }
            Op::MakeClosure {
                capture_slots,
                move_captures,
                ..
            } => {
                move_captures.resize(capture_slots.len(), false);
                for (i, &s) in capture_slots.iter().enumerate() {
                    let later_dup = capture_slots[i + 1..].contains(&s);
                    move_captures[i] = !later_dup && !bit_contains(&live_out[pc], s);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone)]
enum RecurBind {
    Slot(u16),
    Rule(PatRule),
}

#[derive(Clone)]
struct RecurTarget {
    target_ip: u32,
    binds: Vec<RecurBind>,
}

struct Compiler<'a> {
    globals: &'a BTreeMap<Arc<str>, u32>,
    partial_arities: &'a PartialArities,
    recover_pat_types: &'a RecoverPatTypes,
    effectful_lambdas: &'a EffectfulLambdas,
    #[cfg_attr(not(feature = "io"), allow(dead_code))]
    cmd_names: &'a BTreeSet<Arc<str>>,
    #[cfg_attr(not(feature = "pipe"), allow(dead_code))]
    pipe_src_names: &'a BTreeSet<Arc<str>>,
    chunks: &'a mut Vec<Chunk>,
    locals: Vec<(Arc<str>, SymbolOrigin, u16)>,
    next_slot: u16,
    max_slot: u16,
    code: Vec<Op>,
    positions: Vec<Pos>,
    recur_targets: Vec<RecurTarget>,
}

#[allow(clippy::too_many_arguments)]
fn compile_lambda(
    lambda: &Lambda,
    captures: &[(Arc<str>, SymbolOrigin)],
    globals: &BTreeMap<Arc<str>, u32>,
    partial_arities: &PartialArities,
    recover_pat_types: &RecoverPatTypes,
    effectful_lambdas: &EffectfulLambdas,
    #[cfg_attr(not(feature = "io"), allow(unused_variables))] cmd_names: &BTreeSet<Arc<str>>,
    #[cfg_attr(not(feature = "pipe"), allow(unused_variables))] pipe_src_names: &BTreeSet<Arc<str>>,
    chunks: &mut Vec<Chunk>,
) -> Chunk {
    let mut c = Compiler {
        globals,
        partial_arities,
        recover_pat_types,
        effectful_lambdas,
        cmd_names,
        pipe_src_names,
        chunks,
        locals: Vec::new(),
        next_slot: 0,
        max_slot: 0,
        code: Vec::new(),
        positions: Vec::new(),
        recur_targets: Vec::new(),
    };
    for (cap, origin) in captures {
        let slot = c.alloc_slot();
        c.locals.push((Arc::clone(cap), *origin, slot));
    }
    let mut param_binds = Vec::with_capacity(lambda.params.len());
    for p in &lambda.params {
        let slot = c.alloc_slot();
        c.locals.push((Arc::clone(&p.name), p.origin, slot));
        param_binds.push(RecurBind::Slot(slot));
    }
    c.recur_targets.push(RecurTarget {
        target_ip: 0,
        binds: param_binds,
    });
    let params_count = u16::try_from(lambda.params.len()).unwrap_or(u16::MAX);
    c.emit_expr(&lambda.body, true);
    c.recur_targets.pop();
    c.emit(Op::Return, lambda.body.pos);
    let has_effects = effectful_lambdas.contains(&(std::ptr::from_ref(lambda) as usize));
    Chunk {
        params_count,
        locals_count: c.max_slot,
        code: c.code,
        positions: c.positions,
        source: None,
        has_effects,
    }
}

impl Compiler<'_> {
    fn alloc_slot(&mut self) -> u16 {
        let s = self.next_slot;
        self.next_slot = self.next_slot.saturating_add(1);
        if self.next_slot > self.max_slot {
            self.max_slot = self.next_slot;
        }
        s
    }

    fn lookup_local(&self, name: &Arc<str>, origin: SymbolOrigin) -> Option<u16> {
        self.locals
            .iter()
            .rev()
            .find(|(n, o, _)| n == name && *o == origin)
            .map(|(_, _, s)| *s)
    }

    fn resolve_direct_builtin(&self, e: &Expr) -> Option<Builtin> {
        let Kind::Var(name, origin) = &e.kind else {
            return None;
        };
        if self.lookup_local(name, *origin).is_some() {
            return None;
        }
        if *origin != SymbolOrigin::Prelude && self.globals.contains_key(name) {
            return None;
        }
        Builtin::from_name(name)
    }

    fn try_eval_const(&self, e: &Expr) -> Option<crate::value::Value> {
        use crate::value::Value;
        match &e.kind {
            Kind::Int(n) => Some(Value::Int(*n)),
            Kind::Float(x) => Some(Value::Float(*x)),
            Kind::Bool(b) => Some(Value::Bool(*b)),
            Kind::Char(c) => Some(Value::Char(*c)),
            Kind::Text(s) => Some(Value::Text(Arc::clone(s))),
            Kind::Unit => Some(Value::Unit),
            Kind::Nil => Some(Value::nil()),
            Kind::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.try_eval_const(item)?);
                }
                Some(Value::list(out))
            }
            Kind::Tuple(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.try_eval_const(item)?);
                }
                Some(Value::tuple(out))
            }
            Kind::Set(items) => {
                let mut out = imbl::OrdSet::new();
                for item in items {
                    let key = self.try_eval_const(item)?.key()?;
                    out.insert(key);
                }
                Some(Value::Set(out))
            }
            Kind::Map(pairs) => {
                let mut out = imbl::OrdMap::new();
                for (k, v) in pairs {
                    let key = self.try_eval_const(k)?.key()?;
                    let val = self.try_eval_const(v)?;
                    out.insert(key, val);
                }
                Some(Value::Map(out))
            }
            Kind::Record(fields) => {
                let mut out = BTreeMap::new();
                for (name, v) in fields {
                    out.insert(Arc::clone(name), self.try_eval_const(v)?);
                }
                Some(Value::Record(Arc::new(out)))
            }
            Kind::Variant {
                enum_name,
                tag,
                payload,
                ..
            } => {
                let payload_val = match payload {
                    Some(inner) => Some(self.try_eval_const(inner)?),
                    None => None,
                };
                Some(Value::variant(
                    Arc::clone(enum_name),
                    Arc::clone(tag),
                    payload_val,
                ))
            }
            Kind::If(c, t, f) => match self.try_eval_const(c)? {
                Value::Bool(true) => self.try_eval_const(t),
                Value::Bool(false) => self.try_eval_const(f),
                _ => None,
            },
            Kind::Call(items)
                if !self
                    .partial_arities
                    .contains_key(&(std::ptr::from_ref(e) as usize)) =>
            {
                let b = self.resolve_direct_builtin(items.first()?)?;
                let mut args = Vec::with_capacity(items.len().saturating_sub(1));
                for arg in &items[1..] {
                    args.push(self.try_eval_const(arg)?);
                }
                fold_const_builtin(b, &args)
            }
            _ => None,
        }
    }

    fn emit_const_value(&mut self, val: crate::value::Value, pos: Pos) {
        use crate::value::Value;
        match val {
            Value::Int(n) => {
                self.emit(Op::LoadInt(n), pos);
            }
            Value::Float(x) => {
                self.emit(Op::LoadFloat(x), pos);
            }
            Value::Bool(b) => {
                self.emit(Op::LoadBool(b), pos);
            }
            Value::Char(c) => {
                self.emit(Op::LoadChar(c), pos);
            }
            Value::Text(s) => {
                self.emit(Op::LoadText(s), pos);
            }
            Value::Unit => {
                self.emit(Op::LoadUnit, pos);
            }
            Value::Option(None) => {
                self.emit(Op::LoadNil, pos);
            }
            other => {
                self.emit(Op::LoadConst(other), pos);
            }
        }
    }

    fn emit(&mut self, op: Op, pos: Pos) -> usize {
        let idx = self.code.len();
        self.code.push(op);
        self.positions.push(pos);
        idx
    }

    fn current_pc(&self) -> u32 {
        u32::try_from(self.code.len()).unwrap_or(u32::MAX)
    }

    fn patch_jump(&mut self, idx: usize, target: u32) {
        match &mut self.code[idx] {
            Op::Jump(t) | Op::JumpIfFalse(t) | Op::PushRecover(t) | Op::PushFinally(t) => {
                *t = target
            }
            Op::TryMatch { fail_target, .. } => *fail_target = target,
            _ => {}
        }
    }

    fn emit_expr(&mut self, e: &Expr, is_tail: bool) {
        let pos = e.pos;
        match &e.kind {
            Kind::Int(n) => {
                self.emit(Op::LoadInt(*n), pos);
            }
            Kind::Float(x) => {
                self.emit(Op::LoadFloat(*x), pos);
            }
            Kind::Bool(b) => {
                self.emit(Op::LoadBool(*b), pos);
            }
            Kind::Char(ch) => {
                self.emit(Op::LoadChar(*ch), pos);
            }
            Kind::Text(s) => {
                self.emit(Op::LoadText(Arc::clone(s)), pos);
            }
            Kind::Unit => {
                self.emit(Op::LoadUnit, pos);
            }
            Kind::Nil => {
                self.emit(Op::LoadNil, pos);
            }
            Kind::Var(name, origin) => {
                if let Some(slot) = self.lookup_local(name, *origin) {
                    self.emit(Op::LoadLocal(slot), pos);
                    return;
                }
                if *origin != SymbolOrigin::Prelude {
                    if let Some(&gid) = self.globals.get(name) {
                        self.emit(Op::LoadGlobal(gid), pos);
                        return;
                    }
                }
                if let Some(b) = Builtin::from_name(name) {
                    self.emit(Op::LoadBuiltin(b), pos);
                } else {
                    #[cfg(feature = "io")]
                    if self.cmd_names.contains(name) {
                        self.emit(Op::LoadCommand(Arc::clone(name)), pos);
                        return;
                    }
                    #[cfg(feature = "pipe")]
                    if self.pipe_src_names.contains(name) {
                        self.emit(Op::LoadPipeSource(Arc::clone(name)), pos);
                        return;
                    }
                    self.emit(Op::LoadNil, pos);
                }
            }
            Kind::List(items) => {
                if let Some(val) = self.try_eval_const(e) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                for item in items {
                    self.emit_expr(item, false);
                }
                let n = u16::try_from(items.len()).unwrap_or(u16::MAX);
                self.emit(Op::MakeList(n), pos);
            }
            Kind::Set(items) => {
                if let Some(val) = self.try_eval_const(e) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                for item in items {
                    self.emit_expr(item, false);
                }
                let n = u16::try_from(items.len()).unwrap_or(u16::MAX);
                self.emit(Op::MakeSet(n), pos);
            }
            Kind::Map(pairs) => {
                if let Some(val) = self.try_eval_const(e) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                for (k, v) in pairs {
                    self.emit_expr(k, false);
                    self.emit_expr(v, false);
                }
                let n = u16::try_from(pairs.len()).unwrap_or(u16::MAX);
                self.emit(Op::MakeMap(n), pos);
            }
            Kind::Record(fields) => {
                if let Some(val) = self.try_eval_const(e) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                let mut keys = Vec::with_capacity(fields.len());
                for (name, val) in fields {
                    self.emit_expr(val, false);
                    keys.push(Arc::clone(name));
                }
                self.emit(Op::MakeRecord(keys), pos);
            }
            Kind::GetField(rec, field) => {
                self.emit_expr(rec, false);
                self.emit(Op::GetField(Arc::clone(field)), pos);
            }
            Kind::SetFields(rec, updates) => {
                self.emit_expr(rec, false);
                let mut keys = Vec::with_capacity(updates.len());
                for (field, val) in updates {
                    self.emit_expr(val, false);
                    keys.push(Arc::clone(field));
                }
                self.emit(Op::SetFields(keys), pos);
            }
            Kind::UpdateField(rec, field, func) => {
                self.emit_expr(rec, false);
                self.emit_expr(func, false);
                self.emit(Op::UpdateField(Arc::clone(field)), pos);
            }
            Kind::Tuple(items) => {
                if let Some(val) = self.try_eval_const(e) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                for item in items {
                    self.emit_expr(item, false);
                }
                let n = u16::try_from(items.len()).unwrap_or(u16::MAX);
                self.emit(Op::MakeTuple(n), pos);
            }
            Kind::Variant {
                enum_name,
                tag,
                payload,
                ..
            } => {
                if let Some(val) = self.try_eval_const(e) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                if let Some(inner) = payload {
                    self.emit_expr(inner, false);
                }
                self.emit(
                    Op::MakeVariant {
                        enum_name: Arc::clone(enum_name),
                        tag: Arc::clone(tag),
                        has_payload: payload.is_some(),
                    },
                    pos,
                );
            }
            Kind::If(c, t, f) => {
                if let Some(crate::value::Value::Bool(b)) = self.try_eval_const(c) {
                    self.emit_expr(if b { t } else { f }, is_tail);
                    return;
                }
                self.emit_expr(c, false);
                let j_false = self.emit(Op::JumpIfFalse(0), c.pos);
                self.emit_expr(t, is_tail);
                let j_end = self.emit(Op::Jump(0), t.pos);
                let false_pc = self.current_pc();
                self.patch_jump(j_false, false_pc);
                self.emit_expr(f, is_tail);
                let end_pc = self.current_pc();
                self.patch_jump(j_end, end_pc);
            }
            Kind::Cond(clauses, default) => {
                let mut to_end = Vec::with_capacity(clauses.len());
                for (test, result) in clauses {
                    self.emit_expr(test, false);
                    let j_next = self.emit(Op::JumpIfFalse(0), test.pos);
                    self.emit_expr(result, is_tail);
                    to_end.push(self.emit(Op::Jump(0), result.pos));
                    let next_pc = self.current_pc();
                    self.patch_jump(j_next, next_pc);
                }
                self.emit_expr(default, is_tail);
                let end_pc = self.current_pc();
                for j in to_end {
                    self.patch_jump(j, end_pc);
                }
            }
            Kind::Let(binds, body) => {
                let mark_locals = self.locals.len();
                let mark_slot = self.next_slot;
                for (pat, val) in binds {
                    self.emit_expr(val, false);
                    self.emit_irrefutable_bind(pat);
                }
                self.emit_expr(body, is_tail);
                self.locals.truncate(mark_locals);
                self.next_slot = mark_slot;
            }
            Kind::Loop(binds, body) => {
                let mark_locals = self.locals.len();
                let mark_slot = self.next_slot;
                let mut target_binds = Vec::with_capacity(binds.len());
                for (pat, val) in binds {
                    self.emit_expr(val, false);
                    target_binds.push(self.emit_irrefutable_bind(pat));
                }
                let target_ip = self.current_pc();
                self.recur_targets.push(RecurTarget {
                    target_ip,
                    binds: target_binds,
                });
                self.emit_expr(body, is_tail);
                self.recur_targets.pop();
                self.locals.truncate(mark_locals);
                self.next_slot = mark_slot;
            }
            Kind::Recur(args) => {
                for arg in args {
                    self.emit_expr(arg, false);
                }
                if let Some(target) = self.recur_targets.last().cloned() {
                    for bind in target.binds.iter().rev() {
                        match bind {
                            RecurBind::Slot(slot) => {
                                self.emit(Op::StoreLocal(*slot), pos);
                            }
                            RecurBind::Rule(rule) => {
                                self.emit_pat_rebind(rule, pos);
                            }
                        }
                    }
                    self.emit(Op::Jump(target.target_ip), pos);
                }
            }
            Kind::Match(scrutinee, arms) => {
                self.emit_expr(scrutinee, false);
                let scrut_slot = self.alloc_slot();
                self.emit(Op::StoreLocal(scrut_slot), scrutinee.pos);
                let mut end_jumps = Vec::with_capacity(arms.len());
                for (pat, arm_body) in arms {
                    let mark_locals = self.locals.len();
                    let mark_slot = self.next_slot;
                    self.emit(Op::LoadLocal(scrut_slot), pat.pos);
                    let rule = self.compile_pat_rule(pat);
                    let fail_idx = self.emit(
                        Op::TryMatch {
                            rule,
                            fail_target: 0,
                        },
                        pat.pos,
                    );
                    self.emit_expr(arm_body, is_tail);
                    end_jumps.push(self.emit(Op::Jump(0), arm_body.pos));
                    let next_arm_pc = self.current_pc();
                    self.patch_jump(fail_idx, next_arm_pc);
                    self.locals.truncate(mark_locals);
                    self.next_slot = mark_slot;
                }
                self.emit(Op::NoMatch, pos);
                let end_pc = self.current_pc();
                for j in end_jumps {
                    self.patch_jump(j, end_pc);
                }
            }
            Kind::Fail(inner) => {
                self.emit_expr(inner, false);
                self.emit(Op::Fail, pos);
            }
            Kind::Recover(expr, arms) => {
                let push_idx = self.emit(Op::PushRecover(0), pos);
                self.emit_expr(expr, false);
                self.emit(Op::PopRecover, pos);
                let ok_jump = self.emit(Op::Jump(0), pos);

                let handler_pc = self.current_pc();
                self.patch_jump(push_idx, handler_pc);
                let err_slot = self.alloc_slot();
                self.emit(Op::StoreLocal(err_slot), pos);

                let mut end_jumps = Vec::with_capacity(arms.len() + 1);
                end_jumps.push(ok_jump);
                for (pat, arm_body) in arms {
                    let mark_locals = self.locals.len();
                    let mark_slot = self.next_slot;
                    self.emit(Op::LoadLocal(err_slot), pat.pos);
                    let mut rule = self.compile_pat_rule(pat);
                    if let Some(bt) = self
                        .recover_pat_types
                        .get(&(std::ptr::from_ref(pat) as usize))
                    {
                        rule = PatRule::TypeCheck(bt.clone(), Box::new(rule));
                    }
                    let fail_idx = self.emit(
                        Op::TryMatch {
                            rule,
                            fail_target: 0,
                        },
                        pat.pos,
                    );
                    self.emit_expr(arm_body, is_tail);
                    end_jumps.push(self.emit(Op::Jump(0), arm_body.pos));
                    let next_arm_pc = self.current_pc();
                    self.patch_jump(fail_idx, next_arm_pc);
                    self.locals.truncate(mark_locals);
                    self.next_slot = mark_slot;
                }
                self.emit(Op::LoadLocal(err_slot), pos);
                self.emit(Op::Fail, pos);

                let end_pc = self.current_pc();
                for j in end_jumps {
                    self.patch_jump(j, end_pc);
                }
            }
            Kind::Finally(expr, cleanup) => {
                let push_idx = self.emit(Op::PushFinally(0), pos);
                self.emit_expr(expr, false);
                self.emit(Op::PopFinallyNormal, pos);
                let cleanup_pc = self.current_pc();
                self.patch_jump(push_idx, cleanup_pc);
                self.emit_expr(cleanup, false);
                self.emit(Op::EndFinally, pos);
            }
            Kind::Try(inner) => {
                self.emit_expr(inner, false);
                self.emit(Op::TryOption, pos);
            }
            Kind::Call(items) => {
                let call_id = std::ptr::from_ref(e) as usize;
                if let Some(&remaining) = self.partial_arities.get(&call_id) {
                    let has_effects = self.effectful_lambdas.contains(&call_id);
                    self.emit_partial(items, remaining, has_effects, pos);
                } else if let Some(val) = self.try_eval_const(e) {
                    self.emit_const_value(val, pos);
                } else if let Some(b) = items
                    .first()
                    .and_then(|head| self.resolve_direct_builtin(head))
                {
                    for arg in &items[1..] {
                        self.emit_expr(arg, false);
                    }
                    let argc = u16::try_from(items.len().saturating_sub(1)).unwrap_or(u16::MAX);
                    if is_tail {
                        self.emit(Op::TailCallBuiltin(b, argc), pos);
                    } else {
                        self.emit(Op::CallBuiltin(b, argc), pos);
                    }
                } else {
                    for item in items {
                        self.emit_expr(item, false);
                    }
                    let argc = u16::try_from(items.len().saturating_sub(1)).unwrap_or(u16::MAX);
                    if is_tail {
                        self.emit(Op::TailCall(argc), pos);
                    } else {
                        self.emit(Op::Call(argc), pos);
                    }
                }
            }
            Kind::Lambda(def) => {
                let mut free = Vec::new();
                let mut bound: BTreeSet<(Arc<str>, SymbolOrigin)> = def
                    .params
                    .iter()
                    .map(|p| (Arc::clone(&p.name), p.origin))
                    .collect();
                collect_lambda_captures(&def.body, &mut bound, &self.locals, &mut free);
                let mut capture_names = Vec::with_capacity(free.len());
                let mut capture_slots = Vec::with_capacity(free.len());
                for (name, origin, slot) in free {
                    capture_names.push((name, origin));
                    capture_slots.push(slot);
                }
                let child = compile_lambda(
                    def,
                    &capture_names,
                    self.globals,
                    self.partial_arities,
                    self.recover_pat_types,
                    self.effectful_lambdas,
                    self.cmd_names,
                    self.pipe_src_names,
                    self.chunks,
                );
                let chunk_id = u32::try_from(self.chunks.len()).unwrap_or(u32::MAX);
                self.chunks.push(child);
                self.emit(
                    Op::MakeClosure {
                        chunk_id,
                        move_captures: vec![false; capture_slots.len()],
                        capture_slots,
                    },
                    pos,
                );
            }
        }
    }

    fn emit_partial(&mut self, items: &[E], remaining: u16, has_effects: bool, pos: Pos) {
        let mark_slot = self.next_slot;
        let mut capture_slots = Vec::with_capacity(items.len().saturating_sub(1));
        for item in &items[1..] {
            self.emit_expr(item, false);
            let slot = self.alloc_slot();
            self.emit(Op::StoreLocal(slot), item.pos);
            capture_slots.push(slot);
        }
        let bound_count = u16::try_from(items.len().saturating_sub(2)).unwrap_or(u16::MAX);
        let total_args = bound_count.saturating_add(remaining);
        let locals_count = total_args.saturating_add(1);
        let mut code = Vec::with_capacity(usize::from(locals_count) + 2);
        for slot in 0..locals_count {
            code.push(Op::LoadLocal(slot));
        }
        code.push(Op::TailCall(total_args));
        code.push(Op::Return);
        let positions = vec![pos; code.len()];
        let chunk_id = u32::try_from(self.chunks.len()).unwrap_or(u32::MAX);
        self.chunks.push(Chunk {
            params_count: remaining,
            locals_count,
            code,
            positions,
            source: None,
            has_effects,
        });
        let move_captures = vec![false; capture_slots.len()];
        self.emit(
            Op::MakeClosure {
                chunk_id,
                capture_slots,
                move_captures,
            },
            pos,
        );
        self.next_slot = mark_slot;
    }

    fn emit_irrefutable_bind(&mut self, pat: &Pat) -> RecurBind {
        match &pat.kind {
            PatKind::Wild => {
                let s = self.alloc_slot();
                self.emit(Op::StoreLocal(s), pat.pos);
                RecurBind::Slot(s)
            }
            PatKind::Var(name, origin) => {
                let s = self.alloc_slot();
                self.emit(Op::StoreLocal(s), pat.pos);
                self.locals.push((Arc::clone(name), *origin, s));
                RecurBind::Slot(s)
            }
            _ => {
                let rule = self.compile_pat_rule(pat);
                self.emit_pat_rebind(&rule, pat.pos);
                RecurBind::Rule(rule)
            }
        }
    }

    fn emit_pat_rebind(&mut self, rule: &PatRule, pos: Pos) {
        let fail = self.emit(
            Op::TryMatch {
                rule: rule.clone(),
                fail_target: 0,
            },
            pos,
        );
        let ok_jump = self.emit(Op::Jump(0), pos);
        let fail_pc = self.current_pc();
        self.patch_jump(fail, fail_pc);
        self.emit(Op::NoMatch, pos);
        let ok_pc = self.current_pc();
        self.patch_jump(ok_jump, ok_pc);
    }

    fn compile_pat_rule(&mut self, pat: &Pat) -> PatRule {
        match &pat.kind {
            PatKind::Wild => PatRule::Wild,
            PatKind::Var(name, origin) => {
                let slot = self.alloc_slot();
                self.locals.push((Arc::clone(name), *origin, slot));
                PatRule::Var(slot)
            }
            PatKind::Int(n) => PatRule::Int(*n),
            PatKind::Bool(b) => PatRule::Bool(*b),
            PatKind::Text(s) => PatRule::Text(Arc::clone(s)),
            PatKind::Char(c) => PatRule::Char(*c),
            PatKind::EmptyList => PatRule::EmptyList,
            PatKind::Cons(h, t) => {
                let hr = self.compile_pat_rule(h);
                let tr = self.compile_pat_rule(t);
                PatRule::Cons(Box::new(hr), Box::new(tr))
            }
            PatKind::Unit => PatRule::Unit,
            PatKind::Nil => PatRule::Nil,
            PatKind::Some(inner) => PatRule::Some(Box::new(self.compile_pat_rule(inner))),
            PatKind::Tuple(pats) => {
                let mut rules = Vec::with_capacity(pats.len());
                for p in pats {
                    rules.push(self.compile_pat_rule(p));
                }
                PatRule::Tuple(rules)
            }
            PatKind::Record(fields) => {
                let mut rules = Vec::with_capacity(fields.len());
                for (name, p) in fields {
                    rules.push((Arc::clone(name), self.compile_pat_rule(p)));
                }
                PatRule::Record(rules)
            }
            PatKind::Variant {
                enum_name,
                tag,
                payload,
                ..
            } => PatRule::Variant {
                enum_name: Arc::clone(enum_name),
                tag: Arc::clone(tag),
                payload: payload
                    .as_ref()
                    .map(|inner| Box::new(self.compile_pat_rule(inner))),
            },
        }
    }
}

fn collect_lambda_captures(
    e: &Expr,
    bound: &mut BTreeSet<(Arc<str>, SymbolOrigin)>,
    outer_locals: &[(Arc<str>, SymbolOrigin, u16)],
    out: &mut Vec<(Arc<str>, SymbolOrigin, u16)>,
) {
    match &e.kind {
        Kind::Var(name, origin) => {
            let key = (Arc::clone(name), *origin);
            if !bound.contains(&key) && !out.iter().any(|(n, o, _)| n == name && *o == *origin) {
                if let Some((_, _, slot)) = outer_locals
                    .iter()
                    .rev()
                    .find(|(n, o, _)| n == name && *o == *origin)
                {
                    out.push((Arc::clone(name), *origin, *slot));
                }
            }
        }
        Kind::If(c, t, f) => {
            collect_lambda_captures(c, bound, outer_locals, out);
            collect_lambda_captures(t, bound, outer_locals, out);
            collect_lambda_captures(f, bound, outer_locals, out);
        }
        Kind::Cond(clauses, default) => {
            for (test, result) in clauses {
                collect_lambda_captures(test, bound, outer_locals, out);
                collect_lambda_captures(result, bound, outer_locals, out);
            }
            collect_lambda_captures(default, bound, outer_locals, out);
        }
        Kind::Let(binds, body) | Kind::Loop(binds, body) => {
            let mut added = Vec::new();
            for (pat, val) in binds {
                collect_lambda_captures(val, bound, outer_locals, out);
                let mut pvars = Vec::new();
                collect_pat_names(pat, &mut pvars);
                for v in pvars {
                    if bound.insert(v.clone()) {
                        added.push(v);
                    }
                }
            }
            collect_lambda_captures(body, bound, outer_locals, out);
            for v in added {
                bound.remove(&v);
            }
        }
        Kind::Match(scrut, arms) | Kind::Recover(scrut, arms) => {
            collect_lambda_captures(scrut, bound, outer_locals, out);
            for (pat, body) in arms {
                let mut pvars = Vec::new();
                collect_pat_names(pat, &mut pvars);
                let mut added = Vec::new();
                for v in pvars {
                    if bound.insert(v.clone()) {
                        added.push(v);
                    }
                }
                collect_lambda_captures(body, bound, outer_locals, out);
                for v in added {
                    bound.remove(&v);
                }
            }
        }
        Kind::Fail(inner) | Kind::Try(inner) => {
            collect_lambda_captures(inner, bound, outer_locals, out);
        }
        Kind::Finally(expr, cleanup) => {
            collect_lambda_captures(expr, bound, outer_locals, out);
            collect_lambda_captures(cleanup, bound, outer_locals, out);
        }
        Kind::Call(items)
        | Kind::List(items)
        | Kind::Set(items)
        | Kind::Tuple(items)
        | Kind::Recur(items) => {
            for item in items {
                collect_lambda_captures(item, bound, outer_locals, out);
            }
        }
        Kind::Map(pairs) => {
            for (k, v) in pairs {
                collect_lambda_captures(k, bound, outer_locals, out);
                collect_lambda_captures(v, bound, outer_locals, out);
            }
        }
        Kind::Record(fields) => {
            for (_, v) in fields {
                collect_lambda_captures(v, bound, outer_locals, out);
            }
        }
        Kind::GetField(rec, _) => {
            collect_lambda_captures(rec, bound, outer_locals, out);
        }
        Kind::SetFields(rec, updates) => {
            collect_lambda_captures(rec, bound, outer_locals, out);
            for (_, v) in updates {
                collect_lambda_captures(v, bound, outer_locals, out);
            }
        }
        Kind::UpdateField(rec, _, func) => {
            collect_lambda_captures(rec, bound, outer_locals, out);
            collect_lambda_captures(func, bound, outer_locals, out);
        }
        Kind::Variant {
            payload: Some(inner),
            ..
        } => {
            collect_lambda_captures(inner, bound, outer_locals, out);
        }
        Kind::Lambda(def) => {
            let mut added = Vec::new();
            for p in &def.params {
                let key = (Arc::clone(&p.name), p.origin);
                if bound.insert(key.clone()) {
                    added.push(key);
                }
            }
            collect_lambda_captures(&def.body, bound, outer_locals, out);
            for v in added {
                bound.remove(&v);
            }
        }
        _ => {}
    }
}

fn collect_pat_names(pat: &Pat, out: &mut Vec<(Arc<str>, SymbolOrigin)>) {
    match &pat.kind {
        PatKind::Var(name, origin) => out.push((Arc::clone(name), *origin)),
        PatKind::Cons(h, t) => {
            collect_pat_names(h, out);
            collect_pat_names(t, out);
        }
        PatKind::Some(inner) => collect_pat_names(inner, out),
        PatKind::Tuple(pats) => {
            for p in pats {
                collect_pat_names(p, out);
            }
        }
        PatKind::Record(fields) => {
            for (_, p) in fields {
                collect_pat_names(p, out);
            }
        }
        PatKind::Variant {
            payload: Some(inner),
            ..
        } => collect_pat_names(inner, out),
        _ => {}
    }
}

#[cfg(test)]
mod variant_bytecode_tests {
    use super::*;
    use crate::ast::{Hint, Param};
    use crate::eval::{run, Program};
    use crate::value::Value;

    fn pos() -> Pos {
        Pos { line: 1, col: 1 }
    }

    #[test]
    fn given_ast_with_variant_expr_and_pat_when_compiled_and_run_then_emits_variant_ops_and_matches(
    ) {
        let mut variants = BTreeMap::new();
        variants.insert(Arc::from("Pending"), None);
        variants.insert(Arc::from("Num"), Some(Hint::Int));
        let variants = Arc::new(variants);

        let scrut = Arc::new(Expr {
            kind: Kind::Variant {
                enum_name: Arc::from("Event"),
                tag: Arc::from("Num"),
                variants: Arc::clone(&variants),
                payload: Some(Arc::new(Expr {
                    kind: Kind::Var(Arc::from("x"), SymbolOrigin::User),
                    pos: pos(),
                })),
            },
            pos: pos(),
        });
        let match_expr = Arc::new(Expr {
            kind: Kind::Match(
                scrut,
                vec![
                    (
                        Pat {
                            kind: PatKind::Variant {
                                enum_name: Arc::from("Event"),
                                tag: Arc::from("Pending"),
                                variants: Arc::clone(&variants),
                                payload: None,
                            },
                            pos: pos(),
                        },
                        Arc::new(Expr {
                            kind: Kind::Int(0),
                            pos: pos(),
                        }),
                    ),
                    (
                        Pat {
                            kind: PatKind::Variant {
                                enum_name: Arc::from("Event"),
                                tag: Arc::from("Num"),
                                variants: Arc::clone(&variants),
                                payload: Some(Box::new(Pat {
                                    kind: PatKind::Var(Arc::from("n"), SymbolOrigin::User),
                                    pos: pos(),
                                })),
                            },
                            pos: pos(),
                        },
                        Arc::new(Expr {
                            kind: Kind::Var(Arc::from("n"), SymbolOrigin::User),
                            pos: pos(),
                        }),
                    ),
                ],
            ),
            pos: pos(),
        });
        let lambda = Arc::new(Lambda {
            params: vec![Param {
                name: Arc::from("x"),
                origin: SymbolOrigin::User,
                hint: Some(Hint::Int),
                pos: pos(),
            }],
            body: match_expr,
            ret_hint: Some(Hint::Int),
            pos: pos(),
        });
        let partial = PartialArities::new();
        let chunks = compile_functions(
            &[(Arc::from("f"), lambda)],
            &partial,
            &RecoverPatTypes::new(),
            &EffectfulLambdas::new(),
            #[cfg(feature = "io")]
            &[],
            #[cfg(feature = "pipe")]
            &[],
        );
        assert!(chunks[0].code.iter().any(|op| matches!(
            op,
            Op::MakeVariant {
                enum_name,
                tag,
                has_payload: true,
            } if enum_name.as_ref() == "Event" && tag.as_ref() == "Num"
        )));
        assert!(chunks[0].code.iter().any(|op| matches!(
            op,
            Op::TryMatch {
                rule: PatRule::Variant {
                    enum_name,
                    tag,
                    payload: Some(_),
                },
                ..
            } if enum_name.as_ref() == "Event" && tag.as_ref() == "Num"
        )));

        let prog = Program::from_bytecode(
            Arc::from("f"),
            Arc::new(chunks),
            0,
            #[cfg(feature = "io")]
            Vec::new(),
            #[cfg(feature = "pipe")]
            Vec::new(),
        );
        let (res, _) = run(&prog, vec![Value::Int(42)], 1000);
        assert_eq!(res.unwrap(), Value::Int(42));
    }
}
