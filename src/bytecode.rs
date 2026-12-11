use crate::ast::Pos;
use crate::builtins::Builtin;
use crate::ir::{EnumId, ExprId, ExprNode, IrArena, LambdaId, PatId, PatNode, StrId};
use crate::signature::BoundaryType;
use crate::syntax::SymbolOrigin;
use crate::typer::{EffectfulLambdas, EffectfulPartials, PartialArities, RecoverPatTypes};
use crate::Diagnostic;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PatRuleNode {
    Wild,
    Var(u16),
    Int(i64),
    Bool(bool),
    Text(Arc<str>),
    Char(char),
    Unit,
    EmptyList,
    Cons(u32, u32),
    Nil,
    Some(u32),
    Tuple(Vec<u32>),
    Record(Vec<(Arc<str>, u32)>),
    Variant {
        enum_name: Arc<str>,
        tag: Arc<str>,
        payload: Option<u32>,
    },
    TypeCheck(BoundaryType, u32),
    As(u16, u32),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PatRule {
    pub(crate) nodes: Vec<PatRuleNode>,
    pub(crate) root: u32,
}

impl PatRule {
    #[cfg(test)]
    pub(crate) fn leaf(node: PatRuleNode) -> Self {
        Self {
            nodes: vec![node],
            root: 0,
        }
    }

    pub(crate) fn push(&mut self, node: PatRuleNode) -> u32 {
        let id = u32::try_from(self.nodes.len()).unwrap_or(u32::MAX);
        self.nodes.push(node);
        id
    }

    #[cfg(test)]
    pub(crate) fn root_node(&self) -> &PatRuleNode {
        &self.nodes[self.root as usize]
    }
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
    LoadCommand(Arc<str>),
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
    CallHostPure(u16, u16),
    TailCallHostPure(u16, u16),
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

impl Chunk {
    fn empty() -> Self {
        Self {
            params_count: 0,
            locals_count: 0,
            code: Vec::new(),
            positions: Vec::new(),
            source: None,
            has_effects: false,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_functions(
    ir: &IrArena,
    defs: &[(Arc<str>, LambdaId)],
    partial_arities: &PartialArities,
    recover_pat_types: &RecoverPatTypes,
    effectful_lambdas: &EffectfulLambdas,
    effectful_partials: &EffectfulPartials,
    commands: &[crate::io::CommandSig],
    specialized_commands: &[String],
    pipe_sources: &[crate::io::CommandSig],
    pure_fns: &[crate::io::CommandSig],
) -> Result<Vec<Chunk>, Diagnostic> {
    compile_functions_with_sources(
        ir,
        defs,
        &[],
        partial_arities,
        recover_pat_types,
        effectful_lambdas,
        effectful_partials,
        commands,
        specialized_commands,
        pipe_sources,
        pure_fns,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_functions_with_sources(
    ir: &IrArena,
    defs: &[(Arc<str>, LambdaId)],
    sources: &[Option<Arc<str>>],
    partial_arities: &PartialArities,
    recover_pat_types: &RecoverPatTypes,
    effectful_lambdas: &EffectfulLambdas,
    effectful_partials: &EffectfulPartials,
    commands: &[crate::io::CommandSig],
    specialized_commands: &[String],
    pipe_sources: &[crate::io::CommandSig],
    pure_fns: &[crate::io::CommandSig],
) -> Result<Vec<Chunk>, Diagnostic> {
    let mut globals = BTreeMap::new();
    for (idx, (name, _)) in defs.iter().enumerate() {
        if let Some(sid) = ir.lookup_str(name) {
            globals.insert(sid, u32::try_from(idx).unwrap_or(u32::MAX));
        }
    }
    let mut cmd_names = BTreeSet::new();
    for c in commands {
        if let Some(sid) = ir.lookup_str(&c.name) {
            cmd_names.insert(sid);
        }
    }
    for name in specialized_commands {
        if let Some(sid) = ir.lookup_str(name) {
            cmd_names.insert(sid);
        }
    }
    let mut pipe_src_names = BTreeSet::new();
    for c in pipe_sources {
        if let Some(sid) = ir.lookup_str(&c.name) {
            pipe_src_names.insert(sid);
        }
    }
    if pure_fns.len() > usize::from(u16::MAX) {
        return Err(Diagnostic::new(
            "too many pure host functions registered in dialect",
            Pos::default(),
        ));
    }
    let mut pure_fn_indices = BTreeMap::new();
    for (idx, pf) in pure_fns.iter().enumerate() {
        if let Some(sid) = ir.lookup_str(&pf.name) {
            let fn_idx = u16::try_from(idx).unwrap_or(u16::MAX);
            let arity = u16::try_from(pf.params.len()).map_err(|_| {
                Diagnostic::new(
                    format!("pure host function `{}` has too many parameters", pf.name),
                    Pos::default(),
                )
            })?;
            pure_fn_indices.insert(sid, (fn_idx, arity));
        }
    }

    let mut chunks = vec![Chunk::empty(); defs.len()];
    let mut pending_lambdas = VecDeque::new();
    let mut non_const_gen = Vec::new();
    let mut locals_gen = 1u32;

    for (idx, &(_, lam_id)) in defs.iter().enumerate() {
        let nested_start = chunks.len();
        let source = sources.get(idx).and_then(Clone::clone);
        let with_src = |d: Diagnostic| match source.as_deref() {
            Some(s) => d.with_source(s),
            None => d,
        };
        let mut chunk = compile_lambda(
            ir,
            lam_id,
            &[],
            &globals,
            partial_arities,
            recover_pat_types,
            effectful_lambdas,
            effectful_partials,
            &cmd_names,
            &pipe_src_names,
            &pure_fn_indices,
            &mut chunks,
            &mut pending_lambdas,
            &mut non_const_gen,
            &mut locals_gen,
        )
        .map_err(&with_src)?;
        chunk.source = source.clone();
        chunks[idx] = chunk;
        while let Some(pending) = pending_lambdas.pop_front() {
            let compiled = compile_lambda(
                ir,
                pending.lam_id,
                &pending.captures,
                &globals,
                partial_arities,
                recover_pat_types,
                effectful_lambdas,
                effectful_partials,
                &cmd_names,
                &pipe_src_names,
                &pure_fn_indices,
                &mut chunks,
                &mut pending_lambdas,
                &mut non_const_gen,
                &mut locals_gen,
            )
            .map_err(&with_src)?;
            chunks[pending.chunk_id as usize] = compiled;
        }
        for nested in &mut chunks[nested_start..] {
            nested.source = source.clone();
        }
    }
    for chunk in &mut chunks {
        optimize_last_use_moves(chunk);
    }
    Ok(chunks)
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
    for node in &rule.nodes {
        match node {
            PatRuleNode::Var(s) | PatRuleNode::As(s, _) => out.push(*s),
            _ => {}
        }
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

#[inline]
fn bit_row(buf: &[u64], pc: usize, words: usize) -> Option<&[u64]> {
    let start = pc.checked_mul(words)?;
    let end = start.checked_add(words)?;
    buf.get(start..end)
}

fn compute_op_live_out(
    op: &Op,
    pc: usize,
    live_in: &[u64],
    words: usize,
    out: &mut [u64],
    bound: &mut Vec<u16>,
) {
    out.fill(0);
    match op {
        Op::Jump(target) => {
            if let Some(t) = bit_row(live_in, *target as usize, words) {
                bit_or(out, t);
            }
        }
        Op::JumpIfFalse(target) => {
            if let Some(next) = bit_row(live_in, pc + 1, words) {
                bit_or(out, next);
            }
            if let Some(t) = bit_row(live_in, *target as usize, words) {
                bit_or(out, t);
            }
        }
        Op::TryMatch { rule, fail_target } => {
            if let Some(next) = bit_row(live_in, pc + 1, words) {
                bit_or(out, next);
                bound.clear();
                pat_rule_slots(rule, bound);
                for &s in bound.iter() {
                    bit_clear(out, s);
                }
            }
            if let Some(t) = bit_row(live_in, *fail_target as usize, words) {
                bit_or(out, t);
            }
        }
        Op::PushRecover(target) | Op::PushFinally(target) => {
            if let Some(next) = bit_row(live_in, pc + 1, words) {
                bit_or(out, next);
            }
            if let Some(t) = bit_row(live_in, *target as usize, words) {
                bit_or(out, t);
            }
        }
        Op::Return
        | Op::NoMatch
        | Op::Fail
        | Op::TailCall(_)
        | Op::TailCallBuiltin(_, _)
        | Op::TailCallHostPure(_, _) => {}
        _ => {
            if let Some(next) = bit_row(live_in, pc + 1, words) {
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

fn optimize_last_use_moves_u64(chunk: &mut Chunk) {
    let n = chunk.code.len();
    let handler_targets = active_handler_targets(&chunk.code);
    let mut live_in_buf = [0u64; 64];
    let mut live_out_buf = [0u64; 64];
    let mut live_in_vec = Vec::new();
    let mut live_out_vec = Vec::new();
    let (live_in, live_out): (&mut [u64], &mut [u64]) = if n <= 64 {
        (&mut live_in_buf[..n], &mut live_out_buf[..n])
    } else {
        live_in_vec.resize(n, 0u64);
        live_out_vec.resize(n, 0u64);
        (&mut live_in_vec[..], &mut live_out_vec[..])
    };
    let mut bound = Vec::new();

    loop {
        let mut changed = false;
        for pc in (0..n).rev() {
            let op = &chunk.code[pc];
            let mut out = match op {
                Op::Jump(target) => live_in.get(*target as usize).copied().unwrap_or(0),
                Op::JumpIfFalse(target) | Op::PushRecover(target) | Op::PushFinally(target) => {
                    live_in.get(pc + 1).copied().unwrap_or(0)
                        | live_in.get(*target as usize).copied().unwrap_or(0)
                }
                Op::TryMatch { rule, fail_target } => {
                    let mut next = live_in.get(pc + 1).copied().unwrap_or(0);
                    if next != 0 {
                        bound.clear();
                        pat_rule_slots(rule, &mut bound);
                        for &s in &bound {
                            next &= !(1u64 << (s & 63));
                        }
                    }
                    next | live_in.get(*fail_target as usize).copied().unwrap_or(0)
                }
                Op::Return
                | Op::NoMatch
                | Op::Fail
                | Op::TailCall(_)
                | Op::TailCallBuiltin(_, _)
                | Op::TailCallHostPure(_, _) => 0,
                _ => live_in.get(pc + 1).copied().unwrap_or(0),
            };
            if let Some(ref targets) = handler_targets {
                for &target in &targets[pc] {
                    if let Some(&t) = live_in.get(target) {
                        out |= t;
                    }
                }
            }
            live_out[pc] = out;
            let mut lin = out;
            match op {
                Op::StoreLocal(s) => lin &= !(1u64 << (*s & 63)),
                Op::LoadLocal(s) | Op::MoveLocal(s) => lin |= 1u64 << (*s & 63),
                Op::MakeClosure { capture_slots, .. } => {
                    for &s in capture_slots {
                        lin |= 1u64 << (s & 63);
                    }
                }
                _ => {}
            }
            if lin != live_in[pc] {
                live_in[pc] = lin;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    for (pc, op) in chunk.code.iter_mut().enumerate() {
        let out = live_out[pc];
        match op {
            Op::LoadLocal(s) => {
                if (out & (1u64 << (*s & 63))) == 0 {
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
                    move_captures[i] = !later_dup && (out & (1u64 << (s & 63))) == 0;
                }
            }
            _ => {}
        }
    }
}

fn optimize_last_use_moves(chunk: &mut Chunk) {
    let n = chunk.code.len();
    let words = usize::from(chunk.locals_count).div_ceil(64);
    if n == 0 || words == 0 {
        return;
    }
    if words == 1 {
        optimize_last_use_moves_u64(chunk);
        return;
    }
    let handler_targets = active_handler_targets(&chunk.code);
    let mut live_in = vec![0u64; n * words];
    let mut live_out = vec![0u64; n * words];
    let mut scratch_out = vec![0u64; words];
    let mut scratch_in = vec![0u64; words];
    let mut bound = Vec::new();

    loop {
        let mut changed = false;
        for pc in (0..n).rev() {
            let op = &chunk.code[pc];
            compute_op_live_out(op, pc, &live_in, words, &mut scratch_out, &mut bound);
            if let Some(ref targets) = handler_targets {
                for &target in &targets[pc] {
                    if let Some(t) = bit_row(&live_in, target, words) {
                        bit_or(&mut scratch_out, t);
                    }
                }
            }
            let row_start = pc * words;
            let row_end = row_start + words;
            live_out[row_start..row_end].copy_from_slice(&scratch_out);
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
            if scratch_in.as_slice() != &live_in[row_start..row_end] {
                live_in[row_start..row_end].copy_from_slice(&scratch_in);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    for (pc, op) in chunk.code.iter_mut().enumerate() {
        let out_row = &live_out[pc * words..(pc + 1) * words];
        match op {
            Op::LoadLocal(s) => {
                if !bit_contains(out_row, *s) {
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
                    move_captures[i] = !later_dup && !bit_contains(out_row, s);
                }
            }
            _ => {}
        }
    }
}

struct PendingLambda {
    chunk_id: u32,
    lam_id: LambdaId,
    captures: Vec<(StrId, SymbolOrigin)>,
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

enum EmitTask {
    Expr {
        id: ExprId,
        is_tail: bool,
    },
    EmitOp {
        op: Op,
        pos: Pos,
    },
    IfAfterCond {
        cond_pos: Pos,
        then_br: ExprId,
        else_br: ExprId,
        is_tail: bool,
    },
    IfAfterThen {
        j_false: usize,
        then_pos: Pos,
        else_br: ExprId,
        is_tail: bool,
    },
    PatchJump {
        jump_idx: usize,
    },
    CondNext {
        clauses_start: u32,
        clauses_len: u32,
        idx: u32,
        default: ExprId,
        is_tail: bool,
        to_end: Vec<usize>,
    },
    CondAfterTest {
        clauses_start: u32,
        clauses_len: u32,
        idx: u32,
        result: ExprId,
        default: ExprId,
        is_tail: bool,
        to_end: Vec<usize>,
        test_pos: Pos,
    },
    CondAfterResult {
        clauses_start: u32,
        clauses_len: u32,
        idx: u32,
        j_next: usize,
        result_pos: Pos,
        default: ExprId,
        is_tail: bool,
        to_end: Vec<usize>,
    },
    PatchJumps(Vec<usize>),
    BindIrrefutable(PatId),
    BindLoopPat(PatId),
    PushRecurTarget {
        binds_len: usize,
    },
    PopRecurTarget,
    RestoreScope {
        mark_locals: usize,
        mark_slot: u32,
    },
    FinishRecur {
        pos: Pos,
    },
    MatchAfterScrut {
        scrut_pos: Pos,
        arms_start: u32,
        arms_len: u32,
        is_tail: bool,
        pos: Pos,
    },
    MatchArmNext {
        scrut_slot: u16,
        arms_start: u32,
        arms_len: u32,
        idx: u32,
        is_tail: bool,
        pos: Pos,
        end_jumps: Vec<usize>,
        is_recover: bool,
    },
    MatchArmAfterGuard {
        scrut_slot: u16,
        arms_start: u32,
        arms_len: u32,
        idx: u32,
        fail_idx: usize,
        guard_pos: Pos,
        arm_body: ExprId,
        arm_pos: Pos,
        mark_locals: usize,
        mark_slot: u32,
        is_tail: bool,
        pos: Pos,
        end_jumps: Vec<usize>,
        is_recover: bool,
    },
    MatchArmAfter {
        scrut_slot: u16,
        arms_start: u32,
        arms_len: u32,
        idx: u32,
        fail_idx: usize,
        guard_fail_idx: Option<usize>,
        arm_pos: Pos,
        mark_locals: usize,
        mark_slot: u32,
        is_tail: bool,
        pos: Pos,
        end_jumps: Vec<usize>,
        is_recover: bool,
    },
    RecoverAfterBody {
        push_idx: usize,
        arms_start: u32,
        arms_len: u32,
        is_tail: bool,
        pos: Pos,
    },
    FinallyAfterBody {
        push_idx: usize,
        cleanup: ExprId,
        pos: Pos,
    },
    StorePartialCap {
        pos: Pos,
    },
    FinishPartial {
        mark_slot: u32,
        cap_len: usize,
        remaining: u16,
        has_effects: bool,
        pos: Pos,
    },
}

enum ConstTask {
    Eval(ExprId),
    FinishList {
        id: ExprId,
        len: usize,
    },
    FinishTuple {
        id: ExprId,
        len: usize,
    },
    FinishSet {
        id: ExprId,
        len: usize,
    },
    FinishMap {
        id: ExprId,
        len: usize,
    },
    FinishRecord {
        id: ExprId,
        fields_start: u32,
        fields_len: u32,
    },
    FinishVariant {
        id: ExprId,
        enum_id: EnumId,
        tag: StrId,
    },
    FinishIfCond {
        id: ExprId,
        then_br: ExprId,
        else_br: ExprId,
    },
    FinishIfBranch {
        id: ExprId,
    },
    FinishCall {
        id: ExprId,
        builtin: Builtin,
        argc: usize,
    },
}

impl ConstTask {
    fn expr_id(&self) -> ExprId {
        match *self {
            ConstTask::Eval(id)
            | ConstTask::FinishList { id, .. }
            | ConstTask::FinishTuple { id, .. }
            | ConstTask::FinishSet { id, .. }
            | ConstTask::FinishMap { id, .. }
            | ConstTask::FinishRecord { id, .. }
            | ConstTask::FinishVariant { id, .. }
            | ConstTask::FinishIfCond { id, .. }
            | ConstTask::FinishIfBranch { id }
            | ConstTask::FinishCall { id, .. } => id,
        }
    }
}

enum PatCompileTask {
    Enter(PatId),
    FinishCons,
    FinishSome,
    FinishTuple(usize),
    FinishRecord { fields_start: u32, fields_len: u32 },
    FinishVariant { enum_name: Arc<str>, tag: Arc<str> },
    FinishAs(u16),
}

struct Compiler<'a> {
    ir: &'a IrArena,
    globals: &'a BTreeMap<StrId, u32>,
    partial_arities: &'a PartialArities,
    recover_pat_types: &'a RecoverPatTypes,
    cmd_names: &'a BTreeSet<StrId>,
    pipe_src_names: &'a BTreeSet<StrId>,
    pure_fn_indices: &'a BTreeMap<StrId, (u16, u16)>,
    effectful_partials: &'a EffectfulPartials,
    chunks: &'a mut Vec<Chunk>,
    pending_lambdas: &'a mut VecDeque<PendingLambda>,
    non_const_gen: &'a mut Vec<u32>,
    locals_gen: &'a mut u32,
    locals: Vec<(StrId, SymbolOrigin, u16)>,
    next_slot: u32,
    max_slot: u32,
    slot_overflow: Option<Pos>,
    code: Vec<Op>,
    positions: Vec<Pos>,
    recur_targets: Vec<RecurTarget>,
    loop_binds_stack: Vec<RecurBind>,
    partial_cap_stack: Vec<u16>,
    const_stack: Vec<ConstTask>,
    const_vals: Vec<crate::value::Value>,
}

#[allow(clippy::too_many_arguments)]
fn compile_lambda(
    ir: &IrArena,
    lam_id: LambdaId,
    captures: &[(StrId, SymbolOrigin)],
    globals: &BTreeMap<StrId, u32>,
    partial_arities: &PartialArities,
    recover_pat_types: &RecoverPatTypes,
    effectful_lambdas: &EffectfulLambdas,
    effectful_partials: &EffectfulPartials,
    cmd_names: &BTreeSet<StrId>,
    pipe_src_names: &BTreeSet<StrId>,
    pure_fn_indices: &BTreeMap<StrId, (u16, u16)>,
    chunks: &mut Vec<Chunk>,
    pending_lambdas: &mut VecDeque<PendingLambda>,
    non_const_gen: &mut Vec<u32>,
    locals_gen: &mut u32,
) -> Result<Chunk, Diagnostic> {
    let mut c = Compiler {
        ir,
        globals,
        partial_arities,
        recover_pat_types,
        cmd_names,
        pipe_src_names,
        pure_fn_indices,
        effectful_partials,
        chunks,
        pending_lambdas,
        non_const_gen,
        locals_gen,
        locals: Vec::with_capacity(8),
        next_slot: 0,
        max_slot: 0,
        slot_overflow: None,
        code: Vec::with_capacity(16),
        positions: Vec::with_capacity(16),
        recur_targets: Vec::with_capacity(2),
        loop_binds_stack: Vec::new(),
        partial_cap_stack: Vec::new(),
        const_stack: Vec::new(),
        const_vals: Vec::new(),
    };
    c.bump_locals_gen();
    let lambda = ir.lambda(lam_id);
    for &(cap, origin) in captures {
        let slot = c.alloc_slot(lambda.pos);
        c.push_local(cap, origin, slot);
    }
    let params = ir.param_slice(lambda.params_start, lambda.params_len);
    let mut param_binds = Vec::with_capacity(params.len());
    for p in params {
        let slot = c.alloc_slot(p.pos);
        c.push_local(p.name, p.origin, slot);
        param_binds.push(RecurBind::Slot(slot));
    }
    c.recur_targets.push(RecurTarget {
        target_ip: 0,
        binds: param_binds,
    });
    let params_count = u16::try_from(params.len()).unwrap_or(u16::MAX);
    c.emit_expr(lambda.body, true);
    c.recur_targets.pop();
    if let Some(pos) = c.slot_overflow {
        return Err(Diagnostic::new(
            format!("function exceeds maximum local slots ({})", u16::MAX),
            pos,
        ));
    }
    c.emit(Op::Return, ir.expr_pos(lambda.body));
    let has_effects = effectful_lambdas.contains(&lam_id);
    Ok(Chunk {
        params_count,
        locals_count: u16::try_from(c.max_slot).unwrap_or(u16::MAX),
        code: c.code,
        positions: c.positions,
        source: None,
        has_effects,
    })
}

impl Compiler<'_> {
    fn bump_locals_gen(&mut self) {
        *self.locals_gen = self.locals_gen.wrapping_add(1);
        if *self.locals_gen == 0 {
            self.non_const_gen.fill(0);
            *self.locals_gen = 1;
        }
    }

    fn push_local(&mut self, name: StrId, origin: SymbolOrigin, slot: u16) {
        self.locals.push((name, origin, slot));
        self.bump_locals_gen();
    }

    fn truncate_locals(&mut self, len: usize) {
        if self.locals.len() != len {
            self.locals.truncate(len);
            self.bump_locals_gen();
        }
    }

    fn alloc_slot(&mut self, pos: Pos) -> u16 {
        let s = self.next_slot;
        if s >= u32::from(u16::MAX) {
            self.slot_overflow.get_or_insert(pos);
            return 0;
        }
        self.next_slot = s + 1;
        if self.next_slot > self.max_slot {
            self.max_slot = self.next_slot;
        }
        s as u16
    }

    fn lookup_local(&self, name: StrId, origin: SymbolOrigin) -> Option<u16> {
        self.locals
            .iter()
            .rev()
            .find(|&&(n, o, _)| n == name && o == origin)
            .map(|&(_, _, s)| s)
    }

    fn resolve_direct_builtin(&self, id: ExprId) -> Option<Builtin> {
        let ExprNode::Var(name, origin) = self.ir.expr(id) else {
            return None;
        };
        if self.lookup_local(name, origin).is_some() {
            return None;
        }
        if origin != SymbolOrigin::Prelude && self.globals.contains_key(&name) {
            return None;
        }
        Builtin::from_name(self.ir.str(name))
    }

    fn resolve_direct_pure_fn(&self, id: ExprId) -> Option<u16> {
        let ExprNode::Var(name, origin) = self.ir.expr(id) else {
            return None;
        };
        if self.lookup_local(name, origin).is_some() {
            return None;
        }
        if origin != SymbolOrigin::Prelude && self.globals.contains_key(&name) {
            return None;
        }
        self.pure_fn_indices.get(&name).map(|&(idx, _)| idx)
    }

    fn emit_host_pure_thunk(&mut self, fn_idx: u16, arity: u16, pos: Pos) {
        let mut code = Vec::with_capacity(usize::from(arity) + 2);
        for slot in 0..arity {
            code.push(Op::LoadLocal(slot));
        }
        code.push(Op::TailCallHostPure(fn_idx, arity));
        code.push(Op::Return);
        let positions = vec![pos; code.len()];
        let chunk_id = u32::try_from(self.chunks.len()).unwrap_or(u32::MAX);
        self.chunks.push(Chunk {
            params_count: arity,
            locals_count: arity,
            code,
            positions,
            source: None,
            has_effects: false,
        });
        self.emit(
            Op::MakeClosure {
                chunk_id,
                capture_slots: Vec::new(),
                move_captures: Vec::new(),
            },
            pos,
        );
    }

    fn mark_non_const(&mut self, id: ExprId, stack: &[ConstTask]) {
        if self.non_const_gen.is_empty() {
            self.non_const_gen.resize(self.ir.expr_count(), 0);
        }
        let gen = *self.locals_gen;
        self.non_const_gen[id.0 as usize] = gen;
        for task in stack {
            if !matches!(task, ConstTask::Eval(_)) {
                self.non_const_gen[task.expr_id().0 as usize] = gen;
            }
        }
    }

    fn try_eval_const(&mut self, root: ExprId) -> Option<crate::value::Value> {
        let gen = *self.locals_gen;
        if self.non_const_gen.get(root.0 as usize).copied() == Some(gen) {
            return None;
        }
        let mut stack = std::mem::take(&mut self.const_stack);
        let mut vals = std::mem::take(&mut self.const_vals);
        stack.clear();
        vals.clear();
        stack.push(ConstTask::Eval(root));
        let res = self.eval_const_loop(gen, &mut stack, &mut vals);
        stack.clear();
        vals.clear();
        self.const_stack = stack;
        self.const_vals = vals;
        res
    }

    fn eval_const_loop(
        &mut self,
        gen: u32,
        stack: &mut Vec<ConstTask>,
        vals: &mut Vec<crate::value::Value>,
    ) -> Option<crate::value::Value> {
        use crate::value::Value;

        while let Some(task) = stack.pop() {
            match task {
                ConstTask::Eval(id) => {
                    if self.non_const_gen.get(id.0 as usize).copied() == Some(gen) {
                        self.mark_non_const(id, stack);
                        return None;
                    }
                    match self.ir.expr(id) {
                        ExprNode::Int(n) => vals.push(Value::Int(n)),
                        ExprNode::Float(bits) => vals.push(Value::Float(f64::from_bits(bits))),
                        ExprNode::Bool(b) => vals.push(Value::Bool(b)),
                        ExprNode::Char(c) => vals.push(Value::Char(c)),
                        ExprNode::Text(s) => vals.push(Value::Text(self.ir.str_arc(s))),
                        ExprNode::Unit => vals.push(Value::Unit),
                        ExprNode::Nil => vals.push(Value::nil()),
                        ExprNode::List {
                            elems_start,
                            elems_len,
                        } => {
                            let items = self.ir.expr_slice(elems_start, elems_len);
                            stack.push(ConstTask::FinishList {
                                id,
                                len: items.len(),
                            });
                            for &item in items.iter().rev() {
                                stack.push(ConstTask::Eval(item));
                            }
                        }
                        ExprNode::Tuple {
                            elems_start,
                            elems_len,
                        } => {
                            let items = self.ir.expr_slice(elems_start, elems_len);
                            stack.push(ConstTask::FinishTuple {
                                id,
                                len: items.len(),
                            });
                            for &item in items.iter().rev() {
                                stack.push(ConstTask::Eval(item));
                            }
                        }
                        ExprNode::Set {
                            elems_start,
                            elems_len,
                        } => {
                            let items = self.ir.expr_slice(elems_start, elems_len);
                            stack.push(ConstTask::FinishSet {
                                id,
                                len: items.len(),
                            });
                            for &item in items.iter().rev() {
                                stack.push(ConstTask::Eval(item));
                            }
                        }
                        ExprNode::Map {
                            pairs_start,
                            pairs_len,
                        } => {
                            let pairs = self.ir.expr_pair_slice(pairs_start, pairs_len);
                            stack.push(ConstTask::FinishMap {
                                id,
                                len: pairs.len(),
                            });
                            for &(k, v) in pairs.iter().rev() {
                                stack.push(ConstTask::Eval(v));
                                stack.push(ConstTask::Eval(k));
                            }
                        }
                        ExprNode::Record {
                            fields_start,
                            fields_len,
                        } => {
                            let fields = self.ir.field_expr_slice(fields_start, fields_len);
                            stack.push(ConstTask::FinishRecord {
                                id,
                                fields_start,
                                fields_len,
                            });
                            for &(_, v) in fields.iter().rev() {
                                stack.push(ConstTask::Eval(v));
                            }
                        }
                        ExprNode::Variant {
                            enum_id,
                            tag,
                            payload,
                        } => match payload {
                            Some(inner) => {
                                stack.push(ConstTask::FinishVariant { id, enum_id, tag });
                                stack.push(ConstTask::Eval(inner));
                            }
                            None => {
                                let enum_name = self.ir.str_arc(self.ir.enum_def(enum_id).name);
                                vals.push(Value::variant(enum_name, self.ir.str_arc(tag), None));
                            }
                        },
                        ExprNode::If {
                            cond,
                            then_br,
                            else_br,
                        } => {
                            stack.push(ConstTask::FinishIfCond {
                                id,
                                then_br,
                                else_br,
                            });
                            stack.push(ConstTask::Eval(cond));
                        }
                        ExprNode::Call {
                            args_start,
                            args_len,
                        } if !self.partial_arities.contains_key(&id) => {
                            let items = self.ir.expr_slice(args_start, args_len);
                            let Some(&head) = items.first() else {
                                self.mark_non_const(id, stack);
                                return None;
                            };
                            let Some(builtin) = self.resolve_direct_builtin(head) else {
                                self.mark_non_const(id, stack);
                                return None;
                            };
                            let args = &items[1..];
                            stack.push(ConstTask::FinishCall {
                                id,
                                builtin,
                                argc: args.len(),
                            });
                            for &arg in args.iter().rev() {
                                stack.push(ConstTask::Eval(arg));
                            }
                        }
                        _ => {
                            self.mark_non_const(id, stack);
                            return None;
                        }
                    }
                }
                ConstTask::FinishList { len, .. } => {
                    let items = vals.split_off(vals.len() - len);
                    vals.push(Value::list(items));
                }
                ConstTask::FinishTuple { len, .. } => {
                    let items = vals.split_off(vals.len() - len);
                    vals.push(Value::tuple(items));
                }
                ConstTask::FinishSet { id, len } => {
                    let items = vals.split_off(vals.len() - len);
                    let mut out = imbl::OrdSet::new();
                    for item in items {
                        let Some(key) = item.key() else {
                            self.mark_non_const(id, stack);
                            return None;
                        };
                        out.insert(key);
                    }
                    vals.push(Value::Set(out));
                }
                ConstTask::FinishMap { id, len } => {
                    let flat = vals.split_off(vals.len() - len * 2);
                    let mut out = imbl::OrdMap::new();
                    let mut iter = flat.into_iter();
                    while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                        let Some(key) = k.key() else {
                            self.mark_non_const(id, stack);
                            return None;
                        };
                        out.insert(key, v);
                    }
                    vals.push(Value::Map(out));
                }
                ConstTask::FinishRecord {
                    fields_start,
                    fields_len,
                    ..
                } => {
                    let field_vals = vals.split_off(vals.len() - fields_len as usize);
                    let fields = self.ir.field_expr_slice(fields_start, fields_len);
                    let mut out = BTreeMap::new();
                    for (&(name, _), v) in fields.iter().zip(field_vals) {
                        out.insert(self.ir.str_arc(name), v);
                    }
                    vals.push(Value::Record(Arc::new(out)));
                }
                ConstTask::FinishVariant { enum_id, tag, .. } => {
                    let payload_val = vals.pop().expect("variant payload");
                    let enum_name = self.ir.str_arc(self.ir.enum_def(enum_id).name);
                    vals.push(Value::variant(
                        enum_name,
                        self.ir.str_arc(tag),
                        Some(payload_val),
                    ));
                }
                ConstTask::FinishIfCond {
                    id,
                    then_br,
                    else_br,
                } => match vals.pop().expect("if cond") {
                    Value::Bool(true) => {
                        stack.push(ConstTask::FinishIfBranch { id });
                        stack.push(ConstTask::Eval(then_br));
                    }
                    Value::Bool(false) => {
                        stack.push(ConstTask::FinishIfBranch { id });
                        stack.push(ConstTask::Eval(else_br));
                    }
                    _ => {
                        self.mark_non_const(id, stack);
                        return None;
                    }
                },
                ConstTask::FinishIfBranch { .. } => {}
                ConstTask::FinishCall { id, builtin, argc } => {
                    let start = vals.len() - argc;
                    let Some(folded) = fold_const_builtin(builtin, &vals[start..]) else {
                        self.mark_non_const(id, stack);
                        return None;
                    };
                    vals.truncate(start);
                    vals.push(folded);
                }
            }
        }
        vals.pop()
    }

    fn emit_const_value(&mut self, val: crate::value::Value, pos: Pos) {
        use crate::value::Value;
        let op = match &val {
            Value::Int(n) => Op::LoadInt(*n),
            Value::Float(x) => Op::LoadFloat(*x),
            Value::Bool(b) => Op::LoadBool(*b),
            Value::Char(c) => Op::LoadChar(*c),
            Value::Text(s) => Op::LoadText(Arc::clone(s)),
            Value::Unit => Op::LoadUnit,
            Value::Option(None) => Op::LoadNil,
            _ => Op::LoadConst(val),
        };
        self.emit(op, pos);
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

    fn emit_var(&mut self, name: StrId, origin: SymbolOrigin, pos: Pos) {
        if let Some(slot) = self.lookup_local(name, origin) {
            self.emit(Op::LoadLocal(slot), pos);
            return;
        }
        if origin != SymbolOrigin::Prelude {
            if let Some(&gid) = self.globals.get(&name) {
                self.emit(Op::LoadGlobal(gid), pos);
                return;
            }
        }
        if let Some(b) = Builtin::from_name(self.ir.str(name)) {
            self.emit(Op::LoadBuiltin(b), pos);
        } else {
            if self.cmd_names.contains(&name) {
                self.emit(Op::LoadCommand(self.ir.str_arc(name)), pos);
                return;
            }
            if self.pipe_src_names.contains(&name) {
                self.emit(Op::LoadPipeSource(self.ir.str_arc(name)), pos);
                return;
            }
            if let Some(&(fn_idx, arity)) = self.pure_fn_indices.get(&name) {
                self.emit_host_pure_thunk(fn_idx, arity, pos);
                return;
            }
            self.emit(Op::LoadNil, pos);
        }
    }

    fn emit_expr(&mut self, root: ExprId, root_is_tail: bool) {
        let mut stack = Vec::with_capacity(16);
        stack.push(EmitTask::Expr {
            id: root,
            is_tail: root_is_tail,
        });
        while let Some(task) = stack.pop() {
            if self.slot_overflow.is_some() {
                break;
            }
            match task {
                EmitTask::Expr { id, is_tail } => {
                    self.step_expr(id, is_tail, &mut stack);
                }
                EmitTask::EmitOp { op, pos } => {
                    self.emit(op, pos);
                }
                EmitTask::IfAfterCond {
                    cond_pos,
                    then_br,
                    else_br,
                    is_tail,
                } => {
                    let j_false = self.emit(Op::JumpIfFalse(0), cond_pos);
                    let then_pos = self.ir.expr_pos(then_br);
                    stack.push(EmitTask::IfAfterThen {
                        j_false,
                        then_pos,
                        else_br,
                        is_tail,
                    });
                    stack.push(EmitTask::Expr {
                        id: then_br,
                        is_tail,
                    });
                }
                EmitTask::IfAfterThen {
                    j_false,
                    then_pos,
                    else_br,
                    is_tail,
                } => {
                    let j_end = self.emit(Op::Jump(0), then_pos);
                    let false_pc = self.current_pc();
                    self.patch_jump(j_false, false_pc);
                    stack.push(EmitTask::PatchJump { jump_idx: j_end });
                    stack.push(EmitTask::Expr {
                        id: else_br,
                        is_tail,
                    });
                }
                EmitTask::PatchJump { jump_idx } => {
                    let pc = self.current_pc();
                    self.patch_jump(jump_idx, pc);
                }
                EmitTask::CondNext {
                    clauses_start,
                    clauses_len,
                    idx,
                    default,
                    is_tail,
                    to_end,
                } => {
                    if idx < clauses_len {
                        let (test, result) =
                            self.ir.expr_pair_slice(clauses_start, clauses_len)[idx as usize];
                        let test_pos = self.ir.expr_pos(test);
                        stack.push(EmitTask::CondAfterTest {
                            clauses_start,
                            clauses_len,
                            idx,
                            result,
                            default,
                            is_tail,
                            to_end,
                            test_pos,
                        });
                        stack.push(EmitTask::Expr {
                            id: test,
                            is_tail: false,
                        });
                    } else {
                        stack.push(EmitTask::PatchJumps(to_end));
                        stack.push(EmitTask::Expr {
                            id: default,
                            is_tail,
                        });
                    }
                }
                EmitTask::CondAfterTest {
                    clauses_start,
                    clauses_len,
                    idx,
                    result,
                    default,
                    is_tail,
                    to_end,
                    test_pos,
                } => {
                    let j_next = self.emit(Op::JumpIfFalse(0), test_pos);
                    let result_pos = self.ir.expr_pos(result);
                    stack.push(EmitTask::CondAfterResult {
                        clauses_start,
                        clauses_len,
                        idx,
                        j_next,
                        result_pos,
                        default,
                        is_tail,
                        to_end,
                    });
                    stack.push(EmitTask::Expr {
                        id: result,
                        is_tail,
                    });
                }
                EmitTask::CondAfterResult {
                    clauses_start,
                    clauses_len,
                    idx,
                    j_next,
                    result_pos,
                    default,
                    is_tail,
                    mut to_end,
                } => {
                    to_end.push(self.emit(Op::Jump(0), result_pos));
                    let next_pc = self.current_pc();
                    self.patch_jump(j_next, next_pc);
                    stack.push(EmitTask::CondNext {
                        clauses_start,
                        clauses_len,
                        idx: idx + 1,
                        default,
                        is_tail,
                        to_end,
                    });
                }
                EmitTask::PatchJumps(jumps) => {
                    let pc = self.current_pc();
                    for j in jumps {
                        self.patch_jump(j, pc);
                    }
                }
                EmitTask::BindIrrefutable(pat) => {
                    self.emit_irrefutable_bind(pat);
                }
                EmitTask::BindLoopPat(pat) => {
                    let bind = self.emit_irrefutable_bind(pat);
                    self.loop_binds_stack.push(bind);
                }
                EmitTask::PushRecurTarget { binds_len } => {
                    let target_ip = self.current_pc();
                    let split = self.loop_binds_stack.len() - binds_len;
                    let binds = self.loop_binds_stack.split_off(split);
                    self.recur_targets.push(RecurTarget { target_ip, binds });
                }
                EmitTask::PopRecurTarget => {
                    self.recur_targets.pop();
                }
                EmitTask::RestoreScope {
                    mark_locals,
                    mark_slot,
                } => {
                    self.truncate_locals(mark_locals);
                    self.next_slot = mark_slot;
                }
                EmitTask::FinishRecur { pos } => {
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
                EmitTask::MatchAfterScrut {
                    scrut_pos,
                    arms_start,
                    arms_len,
                    is_tail,
                    pos,
                } => {
                    let scrut_slot = self.alloc_slot(scrut_pos);
                    self.emit(Op::StoreLocal(scrut_slot), scrut_pos);
                    stack.push(EmitTask::MatchArmNext {
                        scrut_slot,
                        arms_start,
                        arms_len,
                        idx: 0,
                        is_tail,
                        pos,
                        end_jumps: Vec::with_capacity(arms_len as usize),
                        is_recover: false,
                    });
                }
                EmitTask::MatchArmNext {
                    scrut_slot,
                    arms_start,
                    arms_len,
                    idx,
                    is_tail,
                    pos,
                    end_jumps,
                    is_recover,
                } => {
                    if idx < arms_len {
                        let (pat, guard, arm_body) = if is_recover {
                            let (p, b) = self.ir.pat_expr_slice(arms_start, arms_len)[idx as usize];
                            (p, None, b)
                        } else {
                            let arm = self.ir.match_arm_slice(arms_start, arms_len)[idx as usize];
                            (arm.pat, arm.guard, arm.body)
                        };
                        let mark_locals = self.locals.len();
                        let mark_slot = self.next_slot;
                        let fail_idx = self.emit_arm_pat_match(scrut_slot, pat, is_recover);
                        let arm_pos = self.ir.expr_pos(arm_body);
                        if let Some(guard_id) = guard {
                            let guard_pos = self.ir.expr_pos(guard_id);
                            stack.push(EmitTask::MatchArmAfterGuard {
                                scrut_slot,
                                arms_start,
                                arms_len,
                                idx,
                                fail_idx,
                                guard_pos,
                                arm_body,
                                arm_pos,
                                mark_locals,
                                mark_slot,
                                is_tail,
                                pos,
                                end_jumps,
                                is_recover,
                            });
                            stack.push(EmitTask::Expr {
                                id: guard_id,
                                is_tail: false,
                            });
                        } else {
                            stack.push(EmitTask::MatchArmAfter {
                                scrut_slot,
                                arms_start,
                                arms_len,
                                idx,
                                fail_idx,
                                guard_fail_idx: None,
                                arm_pos,
                                mark_locals,
                                mark_slot,
                                is_tail,
                                pos,
                                end_jumps,
                                is_recover,
                            });
                            stack.push(EmitTask::Expr {
                                id: arm_body,
                                is_tail,
                            });
                        }
                    } else {
                        if is_recover {
                            self.emit(Op::LoadLocal(scrut_slot), pos);
                            self.emit(Op::Fail, pos);
                        } else {
                            self.emit(Op::NoMatch, pos);
                        }
                        let end_pc = self.current_pc();
                        for j in end_jumps {
                            self.patch_jump(j, end_pc);
                        }
                    }
                }
                EmitTask::MatchArmAfterGuard {
                    scrut_slot,
                    arms_start,
                    arms_len,
                    idx,
                    fail_idx,
                    guard_pos,
                    arm_body,
                    arm_pos,
                    mark_locals,
                    mark_slot,
                    is_tail,
                    pos,
                    end_jumps,
                    is_recover,
                } => {
                    let guard_fail_idx = self.emit(Op::JumpIfFalse(0), guard_pos);
                    stack.push(EmitTask::MatchArmAfter {
                        scrut_slot,
                        arms_start,
                        arms_len,
                        idx,
                        fail_idx,
                        guard_fail_idx: Some(guard_fail_idx),
                        arm_pos,
                        mark_locals,
                        mark_slot,
                        is_tail,
                        pos,
                        end_jumps,
                        is_recover,
                    });
                    stack.push(EmitTask::Expr {
                        id: arm_body,
                        is_tail,
                    });
                }
                EmitTask::MatchArmAfter {
                    scrut_slot,
                    arms_start,
                    arms_len,
                    idx,
                    fail_idx,
                    guard_fail_idx,
                    arm_pos,
                    mark_locals,
                    mark_slot,
                    is_tail,
                    pos,
                    mut end_jumps,
                    is_recover,
                } => {
                    end_jumps.push(self.emit(Op::Jump(0), arm_pos));
                    let next_arm_pc = self.current_pc();
                    self.patch_jump(fail_idx, next_arm_pc);
                    if let Some(gf) = guard_fail_idx {
                        self.patch_jump(gf, next_arm_pc);
                    }
                    self.truncate_locals(mark_locals);
                    self.next_slot = mark_slot;
                    stack.push(EmitTask::MatchArmNext {
                        scrut_slot,
                        arms_start,
                        arms_len,
                        idx: idx + 1,
                        is_tail,
                        pos,
                        end_jumps,
                        is_recover,
                    });
                }
                EmitTask::RecoverAfterBody {
                    push_idx,
                    arms_start,
                    arms_len,
                    is_tail,
                    pos,
                } => {
                    self.emit(Op::PopRecover, pos);
                    let ok_jump = self.emit(Op::Jump(0), pos);
                    let handler_pc = self.current_pc();
                    self.patch_jump(push_idx, handler_pc);
                    let err_slot = self.alloc_slot(pos);
                    self.emit(Op::StoreLocal(err_slot), pos);
                    let mut end_jumps = Vec::with_capacity(arms_len as usize + 1);
                    end_jumps.push(ok_jump);
                    stack.push(EmitTask::MatchArmNext {
                        scrut_slot: err_slot,
                        arms_start,
                        arms_len,
                        idx: 0,
                        is_tail,
                        pos,
                        end_jumps,
                        is_recover: true,
                    });
                }
                EmitTask::FinallyAfterBody {
                    push_idx,
                    cleanup,
                    pos,
                } => {
                    self.emit(Op::PopFinallyNormal, pos);
                    let cleanup_pc = self.current_pc();
                    self.patch_jump(push_idx, cleanup_pc);
                    stack.push(EmitTask::EmitOp {
                        op: Op::EndFinally,
                        pos,
                    });
                    stack.push(EmitTask::Expr {
                        id: cleanup,
                        is_tail: false,
                    });
                }
                EmitTask::StorePartialCap { pos } => {
                    let slot = self.alloc_slot(pos);
                    self.emit(Op::StoreLocal(slot), pos);
                    self.partial_cap_stack.push(slot);
                }
                EmitTask::FinishPartial {
                    mark_slot,
                    cap_len,
                    remaining,
                    has_effects,
                    pos,
                } => {
                    let split = self.partial_cap_stack.len() - cap_len;
                    let capture_slots = self.partial_cap_stack.split_off(split);
                    let bound_count_usize = cap_len.saturating_sub(1);
                    let locals_count_usize = bound_count_usize + usize::from(remaining) + 1;
                    if locals_count_usize > usize::from(u16::MAX) {
                        self.slot_overflow.get_or_insert(pos);
                        self.next_slot = mark_slot;
                        continue;
                    }
                    let bound_count = bound_count_usize as u16;
                    let total_args = bound_count + remaining;
                    let locals_count = locals_count_usize as u16;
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
            }
        }
    }

    fn step_expr(&mut self, id: ExprId, is_tail: bool, stack: &mut Vec<EmitTask>) {
        let pos = self.ir.expr_pos(id);
        match self.ir.expr(id) {
            ExprNode::Int(n) => {
                self.emit(Op::LoadInt(n), pos);
            }
            ExprNode::Float(bits) => {
                self.emit(Op::LoadFloat(f64::from_bits(bits)), pos);
            }
            ExprNode::Bool(b) => {
                self.emit(Op::LoadBool(b), pos);
            }
            ExprNode::Char(ch) => {
                self.emit(Op::LoadChar(ch), pos);
            }
            ExprNode::Text(s) => {
                self.emit(Op::LoadText(self.ir.str_arc(s)), pos);
            }
            ExprNode::Unit => {
                self.emit(Op::LoadUnit, pos);
            }
            ExprNode::Nil => {
                self.emit(Op::LoadNil, pos);
            }
            ExprNode::Var(name, origin) => {
                self.emit_var(name, origin, pos);
            }
            ExprNode::List {
                elems_start,
                elems_len,
            } => {
                if let Some(val) = self.try_eval_const(id) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                let items = self.ir.expr_slice(elems_start, elems_len);
                let n = u16::try_from(items.len()).unwrap_or(u16::MAX);
                stack.push(EmitTask::EmitOp {
                    op: Op::MakeList(n),
                    pos,
                });
                for &item in items.iter().rev() {
                    stack.push(EmitTask::Expr {
                        id: item,
                        is_tail: false,
                    });
                }
            }
            ExprNode::Set {
                elems_start,
                elems_len,
            } => {
                if let Some(val) = self.try_eval_const(id) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                let items = self.ir.expr_slice(elems_start, elems_len);
                let n = u16::try_from(items.len()).unwrap_or(u16::MAX);
                stack.push(EmitTask::EmitOp {
                    op: Op::MakeSet(n),
                    pos,
                });
                for &item in items.iter().rev() {
                    stack.push(EmitTask::Expr {
                        id: item,
                        is_tail: false,
                    });
                }
            }
            ExprNode::Map {
                pairs_start,
                pairs_len,
            } => {
                if let Some(val) = self.try_eval_const(id) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                let pairs = self.ir.expr_pair_slice(pairs_start, pairs_len);
                let n = u16::try_from(pairs.len()).unwrap_or(u16::MAX);
                stack.push(EmitTask::EmitOp {
                    op: Op::MakeMap(n),
                    pos,
                });
                for &(k, v) in pairs.iter().rev() {
                    stack.push(EmitTask::Expr {
                        id: v,
                        is_tail: false,
                    });
                    stack.push(EmitTask::Expr {
                        id: k,
                        is_tail: false,
                    });
                }
            }
            ExprNode::Record {
                fields_start,
                fields_len,
            } => {
                if let Some(val) = self.try_eval_const(id) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                let fields = self.ir.field_expr_slice(fields_start, fields_len);
                let mut keys = Vec::with_capacity(fields.len());
                for &(name, _) in fields {
                    keys.push(self.ir.str_arc(name));
                }
                stack.push(EmitTask::EmitOp {
                    op: Op::MakeRecord(keys),
                    pos,
                });
                for &(_, val) in fields.iter().rev() {
                    stack.push(EmitTask::Expr {
                        id: val,
                        is_tail: false,
                    });
                }
            }
            ExprNode::GetField { target, field } => {
                stack.push(EmitTask::EmitOp {
                    op: Op::GetField(self.ir.str_arc(field)),
                    pos,
                });
                stack.push(EmitTask::Expr {
                    id: target,
                    is_tail: false,
                });
            }
            ExprNode::SetFields {
                target,
                updates_start,
                updates_len,
            } => {
                let updates = self.ir.field_expr_slice(updates_start, updates_len);
                let mut keys = Vec::with_capacity(updates.len());
                for &(field, _) in updates {
                    keys.push(self.ir.str_arc(field));
                }
                stack.push(EmitTask::EmitOp {
                    op: Op::SetFields(keys),
                    pos,
                });
                for &(_, val) in updates.iter().rev() {
                    stack.push(EmitTask::Expr {
                        id: val,
                        is_tail: false,
                    });
                }
                stack.push(EmitTask::Expr {
                    id: target,
                    is_tail: false,
                });
            }
            ExprNode::UpdateField {
                target,
                field,
                func,
            } => {
                stack.push(EmitTask::EmitOp {
                    op: Op::UpdateField(self.ir.str_arc(field)),
                    pos,
                });
                stack.push(EmitTask::Expr {
                    id: func,
                    is_tail: false,
                });
                stack.push(EmitTask::Expr {
                    id: target,
                    is_tail: false,
                });
            }
            ExprNode::Tuple {
                elems_start,
                elems_len,
            } => {
                if let Some(val) = self.try_eval_const(id) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                let items = self.ir.expr_slice(elems_start, elems_len);
                let n = u16::try_from(items.len()).unwrap_or(u16::MAX);
                stack.push(EmitTask::EmitOp {
                    op: Op::MakeTuple(n),
                    pos,
                });
                for &item in items.iter().rev() {
                    stack.push(EmitTask::Expr {
                        id: item,
                        is_tail: false,
                    });
                }
            }
            ExprNode::Variant {
                enum_id,
                tag,
                payload,
            } => {
                if let Some(val) = self.try_eval_const(id) {
                    self.emit(Op::LoadConst(val), pos);
                    return;
                }
                let enum_name = self.ir.str_arc(self.ir.enum_def(enum_id).name);
                let tag_arc = self.ir.str_arc(tag);
                stack.push(EmitTask::EmitOp {
                    op: Op::MakeVariant {
                        enum_name,
                        tag: tag_arc,
                        has_payload: payload.is_some(),
                    },
                    pos,
                });
                if let Some(inner) = payload {
                    stack.push(EmitTask::Expr {
                        id: inner,
                        is_tail: false,
                    });
                }
            }
            ExprNode::If {
                cond,
                then_br,
                else_br,
            } => {
                if let Some(crate::value::Value::Bool(b)) = self.try_eval_const(cond) {
                    stack.push(EmitTask::Expr {
                        id: if b { then_br } else { else_br },
                        is_tail,
                    });
                    return;
                }
                let cond_pos = self.ir.expr_pos(cond);
                stack.push(EmitTask::IfAfterCond {
                    cond_pos,
                    then_br,
                    else_br,
                    is_tail,
                });
                stack.push(EmitTask::Expr {
                    id: cond,
                    is_tail: false,
                });
            }
            ExprNode::Cond {
                clauses_start,
                clauses_len,
                default,
            } => {
                stack.push(EmitTask::CondNext {
                    clauses_start,
                    clauses_len,
                    idx: 0,
                    default,
                    is_tail,
                    to_end: Vec::with_capacity(clauses_len as usize),
                });
            }
            ExprNode::Let {
                binds_start,
                binds_len,
                body,
            } => {
                let mark_locals = self.locals.len();
                let mark_slot = self.next_slot;
                stack.push(EmitTask::RestoreScope {
                    mark_locals,
                    mark_slot,
                });
                stack.push(EmitTask::Expr { id: body, is_tail });
                let binds = self.ir.pat_expr_slice(binds_start, binds_len);
                for &(pat, val) in binds.iter().rev() {
                    stack.push(EmitTask::BindIrrefutable(pat));
                    stack.push(EmitTask::Expr {
                        id: val,
                        is_tail: false,
                    });
                }
            }
            ExprNode::Loop {
                binds_start,
                binds_len,
                body,
            } => {
                let mark_locals = self.locals.len();
                let mark_slot = self.next_slot;
                let binds = self.ir.pat_expr_slice(binds_start, binds_len);
                stack.push(EmitTask::RestoreScope {
                    mark_locals,
                    mark_slot,
                });
                stack.push(EmitTask::PopRecurTarget);
                stack.push(EmitTask::Expr { id: body, is_tail });
                stack.push(EmitTask::PushRecurTarget {
                    binds_len: binds.len(),
                });
                for &(pat, val) in binds.iter().rev() {
                    stack.push(EmitTask::BindLoopPat(pat));
                    stack.push(EmitTask::Expr {
                        id: val,
                        is_tail: false,
                    });
                }
            }
            ExprNode::Recur {
                args_start,
                args_len,
            } => {
                let args = self.ir.expr_slice(args_start, args_len);
                stack.push(EmitTask::FinishRecur { pos });
                for &arg in args.iter().rev() {
                    stack.push(EmitTask::Expr {
                        id: arg,
                        is_tail: false,
                    });
                }
            }
            ExprNode::Match {
                scrutinee,
                arms_start,
                arms_len,
            } => {
                let scrut_pos = self.ir.expr_pos(scrutinee);
                stack.push(EmitTask::MatchAfterScrut {
                    scrut_pos,
                    arms_start,
                    arms_len,
                    is_tail,
                    pos,
                });
                stack.push(EmitTask::Expr {
                    id: scrutinee,
                    is_tail: false,
                });
            }
            ExprNode::Fail(inner) => {
                stack.push(EmitTask::EmitOp { op: Op::Fail, pos });
                stack.push(EmitTask::Expr {
                    id: inner,
                    is_tail: false,
                });
            }
            ExprNode::Recover {
                body,
                arms_start,
                arms_len,
            } => {
                let push_idx = self.emit(Op::PushRecover(0), pos);
                stack.push(EmitTask::RecoverAfterBody {
                    push_idx,
                    arms_start,
                    arms_len,
                    is_tail,
                    pos,
                });
                stack.push(EmitTask::Expr {
                    id: body,
                    is_tail: false,
                });
            }
            ExprNode::Finally { body, cleanup } => {
                let push_idx = self.emit(Op::PushFinally(0), pos);
                stack.push(EmitTask::FinallyAfterBody {
                    push_idx,
                    cleanup,
                    pos,
                });
                stack.push(EmitTask::Expr {
                    id: body,
                    is_tail: false,
                });
            }
            ExprNode::Try(inner) => {
                stack.push(EmitTask::EmitOp {
                    op: Op::TryOption,
                    pos,
                });
                stack.push(EmitTask::Expr {
                    id: inner,
                    is_tail: false,
                });
            }
            ExprNode::Call {
                args_start,
                args_len,
            } => {
                let items = self.ir.expr_slice(args_start, args_len);
                if let Some(&remaining) = self.partial_arities.get(&id) {
                    let mark_slot = self.next_slot;
                    let cap_len = items.len().saturating_sub(1);
                    let has_effects = self.effectful_partials.contains(&id);
                    stack.push(EmitTask::FinishPartial {
                        mark_slot,
                        cap_len,
                        remaining,
                        has_effects,
                        pos,
                    });
                    for &item in items[1..].iter().rev() {
                        stack.push(EmitTask::StorePartialCap {
                            pos: self.ir.expr_pos(item),
                        });
                        stack.push(EmitTask::Expr {
                            id: item,
                            is_tail: false,
                        });
                    }
                } else if let Some(val) = self.try_eval_const(id) {
                    self.emit_const_value(val, pos);
                } else if let Some(b) = items
                    .first()
                    .and_then(|&head| self.resolve_direct_builtin(head))
                {
                    let argc = u16::try_from(items.len().saturating_sub(1)).unwrap_or(u16::MAX);
                    let op = if is_tail {
                        Op::TailCallBuiltin(b, argc)
                    } else {
                        Op::CallBuiltin(b, argc)
                    };
                    stack.push(EmitTask::EmitOp { op, pos });
                    for &arg in items[1..].iter().rev() {
                        stack.push(EmitTask::Expr {
                            id: arg,
                            is_tail: false,
                        });
                    }
                } else if let Some(fn_idx) = items
                    .first()
                    .and_then(|&head| self.resolve_direct_pure_fn(head))
                {
                    let argc = u16::try_from(items.len().saturating_sub(1)).unwrap_or(u16::MAX);
                    let op = if is_tail {
                        Op::TailCallHostPure(fn_idx, argc)
                    } else {
                        Op::CallHostPure(fn_idx, argc)
                    };
                    stack.push(EmitTask::EmitOp { op, pos });
                    for &arg in items[1..].iter().rev() {
                        stack.push(EmitTask::Expr {
                            id: arg,
                            is_tail: false,
                        });
                    }
                } else {
                    let argc = u16::try_from(items.len().saturating_sub(1)).unwrap_or(u16::MAX);
                    let op = if is_tail {
                        Op::TailCall(argc)
                    } else {
                        Op::Call(argc)
                    };
                    stack.push(EmitTask::EmitOp { op, pos });
                    for &item in items.iter().rev() {
                        stack.push(EmitTask::Expr {
                            id: item,
                            is_tail: false,
                        });
                    }
                }
            }
            ExprNode::Lambda(lam_id) => {
                let def = self.ir.lambda(lam_id);
                let mut free = Vec::new();
                let mut bound = BTreeSet::new();
                for p in self.ir.param_slice(def.params_start, def.params_len) {
                    bound.insert((p.name, p.origin));
                }
                collect_lambda_captures(self.ir, def.body, &mut bound, &self.locals, &mut free);
                let mut capture_names = Vec::with_capacity(free.len());
                let mut capture_slots = Vec::with_capacity(free.len());
                for (name, origin, slot) in free {
                    capture_names.push((name, origin));
                    capture_slots.push(slot);
                }
                let chunk_id = u32::try_from(self.chunks.len()).unwrap_or(u32::MAX);
                self.chunks.push(Chunk::empty());
                self.pending_lambdas.push_back(PendingLambda {
                    chunk_id,
                    lam_id,
                    captures: capture_names,
                });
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

    fn emit_irrefutable_bind(&mut self, pat: PatId) -> RecurBind {
        let pos = self.ir.pat_pos(pat);
        match self.ir.pat(pat) {
            PatNode::Wild => {
                let s = self.alloc_slot(pos);
                self.emit(Op::StoreLocal(s), pos);
                RecurBind::Slot(s)
            }
            PatNode::Var(name, origin) => {
                let s = self.alloc_slot(pos);
                self.emit(Op::StoreLocal(s), pos);
                self.push_local(name, origin, s);
                RecurBind::Slot(s)
            }
            _ => {
                let rule = self.compile_pat_rule(pat, None);
                self.emit_pat_rebind(&rule, pos);
                RecurBind::Rule(rule)
            }
        }
    }

    fn emit_arm_pat_match(&mut self, scrut_slot: u16, pat: PatId, is_recover: bool) -> usize {
        let pat_pos = self.ir.pat_pos(pat);
        if let PatNode::Or { start, len } = self.ir.pat(pat) {
            let alts: Vec<PatId> = self.ir.pat_slice(start, len).to_vec();
            let mut names = Vec::new();
            if let Some(&first) = alts.first() {
                collect_pat_names(self.ir, first, &mut names);
            }
            let mut shared_slots: BTreeMap<(StrId, SymbolOrigin), u16> = BTreeMap::new();
            for (name, origin) in names {
                if let std::collections::btree_map::Entry::Vacant(e) =
                    shared_slots.entry((name, origin))
                {
                    let slot = self.alloc_slot(pat_pos);
                    self.push_local(name, origin, slot);
                    e.insert(slot);
                }
            }
            let recover_bt = if is_recover {
                self.recover_pat_types.get(&pat).cloned()
            } else {
                None
            };
            let mut success_jumps = Vec::with_capacity(alts.len().saturating_sub(1));
            let mut last_fail_idx = 0usize;
            for (alt_i, &alt_pat) in alts.iter().enumerate() {
                let alt_pos = self.ir.pat_pos(alt_pat);
                self.emit(Op::LoadLocal(scrut_slot), alt_pos);
                let mut rule = self.compile_pat_rule(alt_pat, Some(&shared_slots));
                if let Some(bt) = &recover_bt {
                    let inner = rule.root;
                    let new_root = rule.push(PatRuleNode::TypeCheck(bt.clone(), inner));
                    rule.root = new_root;
                }
                let fail_idx = self.emit(
                    Op::TryMatch {
                        rule,
                        fail_target: 0,
                    },
                    alt_pos,
                );
                if alt_i + 1 < alts.len() {
                    success_jumps.push(self.emit(Op::Jump(0), alt_pos));
                    let next_alt_pc = self.current_pc();
                    self.patch_jump(fail_idx, next_alt_pc);
                } else {
                    last_fail_idx = fail_idx;
                }
            }
            let matched_pc = self.current_pc();
            for j in success_jumps {
                self.patch_jump(j, matched_pc);
            }
            return last_fail_idx;
        }
        self.emit(Op::LoadLocal(scrut_slot), pat_pos);
        let mut rule = self.compile_pat_rule(pat, None);
        if is_recover {
            if let Some(bt) = self.recover_pat_types.get(&pat) {
                let inner = rule.root;
                let new_root = rule.push(PatRuleNode::TypeCheck(bt.clone(), inner));
                rule.root = new_root;
            }
        }
        self.emit(
            Op::TryMatch {
                rule,
                fail_target: 0,
            },
            pat_pos,
        )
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

    fn compile_pat_rule(
        &mut self,
        root: PatId,
        shared_slots: Option<&BTreeMap<(StrId, SymbolOrigin), u16>>,
    ) -> PatRule {
        let mut nodes = Vec::new();
        let mut results: Vec<u32> = Vec::new();
        let mut stack = vec![PatCompileTask::Enter(root)];

        while let Some(task) = stack.pop() {
            match task {
                PatCompileTask::Enter(pat_id) => match self.ir.pat(pat_id) {
                    PatNode::Wild => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Wild);
                        results.push(id);
                    }
                    PatNode::Var(name, origin) => {
                        let slot = if let Some(map) = shared_slots {
                            *map.get(&(name, origin)).expect("shared or-pattern slot")
                        } else {
                            let s = self.alloc_slot(self.ir.pat_pos(pat_id));
                            self.push_local(name, origin, s);
                            s
                        };
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Var(slot));
                        results.push(id);
                    }
                    PatNode::Int(n) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Int(n));
                        results.push(id);
                    }
                    PatNode::Bool(b) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Bool(b));
                        results.push(id);
                    }
                    PatNode::Text(s) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Text(self.ir.str_arc(s)));
                        results.push(id);
                    }
                    PatNode::Char(c) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Char(c));
                        results.push(id);
                    }
                    PatNode::EmptyList => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::EmptyList);
                        results.push(id);
                    }
                    PatNode::Unit => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Unit);
                        results.push(id);
                    }
                    PatNode::Nil => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Nil);
                        results.push(id);
                    }
                    PatNode::Cons(h, t) => {
                        stack.push(PatCompileTask::FinishCons);
                        stack.push(PatCompileTask::Enter(t));
                        stack.push(PatCompileTask::Enter(h));
                    }
                    PatNode::Some(inner) => {
                        stack.push(PatCompileTask::FinishSome);
                        stack.push(PatCompileTask::Enter(inner));
                    }
                    PatNode::Tuple { start, len } => {
                        let pats = self.ir.pat_slice(start, len);
                        stack.push(PatCompileTask::FinishTuple(pats.len()));
                        for &p in pats.iter().rev() {
                            stack.push(PatCompileTask::Enter(p));
                        }
                    }
                    PatNode::Record { start, len } => {
                        let fields = self.ir.pat_field_slice(start, len);
                        stack.push(PatCompileTask::FinishRecord {
                            fields_start: start,
                            fields_len: len,
                        });
                        for &(_, p) in fields.iter().rev() {
                            stack.push(PatCompileTask::Enter(p));
                        }
                    }
                    PatNode::Variant {
                        enum_id,
                        tag,
                        payload,
                    } => {
                        let enum_name = self.ir.str_arc(self.ir.enum_def(enum_id).name);
                        let tag_arc = self.ir.str_arc(tag);
                        match payload {
                            Some(inner) => {
                                stack.push(PatCompileTask::FinishVariant {
                                    enum_name,
                                    tag: tag_arc,
                                });
                                stack.push(PatCompileTask::Enter(inner));
                            }
                            None => {
                                let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                                nodes.push(PatRuleNode::Variant {
                                    enum_name,
                                    tag: tag_arc,
                                    payload: None,
                                });
                                results.push(id);
                            }
                        }
                    }
                    PatNode::As(name, origin, inner) => {
                        let slot = if let Some(map) = shared_slots {
                            *map.get(&(name, origin)).expect("shared or-pattern as slot")
                        } else {
                            let s = self.alloc_slot(self.ir.pat_pos(pat_id));
                            self.push_local(name, origin, s);
                            s
                        };
                        stack.push(PatCompileTask::FinishAs(slot));
                        stack.push(PatCompileTask::Enter(inner));
                    }
                    PatNode::Or { .. } => {
                        unreachable!("or-patterns are compiled at arm level")
                    }
                },
                PatCompileTask::FinishCons => {
                    let tr = results.pop().expect("cons tail");
                    let hr = results.pop().expect("cons head");
                    let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                    nodes.push(PatRuleNode::Cons(hr, tr));
                    results.push(id);
                }
                PatCompileTask::FinishSome => {
                    let inner = results.pop().expect("some inner");
                    let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                    nodes.push(PatRuleNode::Some(inner));
                    results.push(id);
                }
                PatCompileTask::FinishTuple(len) => {
                    let elems = results.split_off(results.len() - len);
                    let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                    nodes.push(PatRuleNode::Tuple(elems));
                    results.push(id);
                }
                PatCompileTask::FinishRecord {
                    fields_start,
                    fields_len,
                } => {
                    let field_ids = results.split_off(results.len() - fields_len as usize);
                    let fields = self.ir.pat_field_slice(fields_start, fields_len);
                    let mut rules = Vec::with_capacity(fields.len());
                    for (&(name, _), sub) in fields.iter().zip(field_ids) {
                        rules.push((self.ir.str_arc(name), sub));
                    }
                    let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                    nodes.push(PatRuleNode::Record(rules));
                    results.push(id);
                }
                PatCompileTask::FinishVariant { enum_name, tag } => {
                    let inner = results.pop().expect("variant payload");
                    let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                    nodes.push(PatRuleNode::Variant {
                        enum_name,
                        tag,
                        payload: Some(inner),
                    });
                    results.push(id);
                }
                PatCompileTask::FinishAs(slot) => {
                    let inner = results.pop().expect("as inner");
                    let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                    nodes.push(PatRuleNode::As(slot, inner));
                    results.push(id);
                }
            }
        }
        let root_idx = results.pop().expect("pat rule root");
        PatRule {
            nodes,
            root: root_idx,
        }
    }
}

enum CapTask {
    Expr(ExprId),
    BindPat(PatId),
    EnterArm(PatId, Option<ExprId>, ExprId),
    Unbind(usize),
}

fn collect_lambda_captures(
    ir: &IrArena,
    root: ExprId,
    bound: &mut BTreeSet<(StrId, SymbolOrigin)>,
    outer_locals: &[(StrId, SymbolOrigin, u16)],
    out: &mut Vec<(StrId, SymbolOrigin, u16)>,
) {
    let mut stack = vec![CapTask::Expr(root)];
    let mut added_stack: Vec<(StrId, SymbolOrigin)> = Vec::new();
    let mut pvars = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            CapTask::Unbind(mark) => {
                while added_stack.len() > mark {
                    let key = added_stack.pop().expect("added key");
                    bound.remove(&key);
                }
            }
            CapTask::BindPat(pat) => {
                pvars.clear();
                collect_pat_names(ir, pat, &mut pvars);
                for &v in &pvars {
                    if bound.insert(v) {
                        added_stack.push(v);
                    }
                }
            }
            CapTask::EnterArm(pat, guard, body) => {
                let mark = added_stack.len();
                pvars.clear();
                collect_pat_names(ir, pat, &mut pvars);
                for &v in &pvars {
                    if bound.insert(v) {
                        added_stack.push(v);
                    }
                }
                stack.push(CapTask::Unbind(mark));
                stack.push(CapTask::Expr(body));
                if let Some(g) = guard {
                    stack.push(CapTask::Expr(g));
                }
            }
            CapTask::Expr(id) => match ir.expr(id) {
                ExprNode::Var(name, origin) => {
                    let key = (name, origin);
                    if !bound.contains(&key)
                        && !out.iter().any(|&(n, o, _)| n == name && o == origin)
                    {
                        if let Some(&(_, _, slot)) = outer_locals
                            .iter()
                            .rev()
                            .find(|&&(n, o, _)| n == name && o == origin)
                        {
                            out.push((name, origin, slot));
                        }
                    }
                }
                ExprNode::If {
                    cond,
                    then_br,
                    else_br,
                } => {
                    stack.push(CapTask::Expr(else_br));
                    stack.push(CapTask::Expr(then_br));
                    stack.push(CapTask::Expr(cond));
                }
                ExprNode::Cond {
                    clauses_start,
                    clauses_len,
                    default,
                } => {
                    stack.push(CapTask::Expr(default));
                    let clauses = ir.expr_pair_slice(clauses_start, clauses_len);
                    for &(test, result) in clauses.iter().rev() {
                        stack.push(CapTask::Expr(result));
                        stack.push(CapTask::Expr(test));
                    }
                }
                ExprNode::Let {
                    binds_start,
                    binds_len,
                    body,
                }
                | ExprNode::Loop {
                    binds_start,
                    binds_len,
                    body,
                } => {
                    let mark = added_stack.len();
                    stack.push(CapTask::Unbind(mark));
                    stack.push(CapTask::Expr(body));
                    let binds = ir.pat_expr_slice(binds_start, binds_len);
                    for &(pat, val) in binds.iter().rev() {
                        stack.push(CapTask::BindPat(pat));
                        stack.push(CapTask::Expr(val));
                    }
                }
                ExprNode::Match {
                    scrutinee,
                    arms_start,
                    arms_len,
                } => {
                    let arms = ir.match_arm_slice(arms_start, arms_len);
                    for arm in arms.iter().rev() {
                        stack.push(CapTask::EnterArm(arm.pat, arm.guard, arm.body));
                    }
                    stack.push(CapTask::Expr(scrutinee));
                }
                ExprNode::Recover {
                    body,
                    arms_start,
                    arms_len,
                } => {
                    let arms = ir.pat_expr_slice(arms_start, arms_len);
                    for &(pat, arm_body) in arms.iter().rev() {
                        stack.push(CapTask::EnterArm(pat, None, arm_body));
                    }
                    stack.push(CapTask::Expr(body));
                }
                ExprNode::Fail(inner) | ExprNode::Try(inner) => {
                    stack.push(CapTask::Expr(inner));
                }
                ExprNode::Finally { body, cleanup } => {
                    stack.push(CapTask::Expr(cleanup));
                    stack.push(CapTask::Expr(body));
                }
                ExprNode::Call {
                    args_start: start,
                    args_len: len,
                }
                | ExprNode::List {
                    elems_start: start,
                    elems_len: len,
                }
                | ExprNode::Set {
                    elems_start: start,
                    elems_len: len,
                }
                | ExprNode::Tuple {
                    elems_start: start,
                    elems_len: len,
                }
                | ExprNode::Recur {
                    args_start: start,
                    args_len: len,
                } => {
                    for &item in ir.expr_slice(start, len).iter().rev() {
                        stack.push(CapTask::Expr(item));
                    }
                }
                ExprNode::Map {
                    pairs_start,
                    pairs_len,
                } => {
                    for &(k, v) in ir.expr_pair_slice(pairs_start, pairs_len).iter().rev() {
                        stack.push(CapTask::Expr(v));
                        stack.push(CapTask::Expr(k));
                    }
                }
                ExprNode::Record {
                    fields_start,
                    fields_len,
                } => {
                    for &(_, v) in ir.field_expr_slice(fields_start, fields_len).iter().rev() {
                        stack.push(CapTask::Expr(v));
                    }
                }
                ExprNode::GetField { target, .. } => {
                    stack.push(CapTask::Expr(target));
                }
                ExprNode::SetFields {
                    target,
                    updates_start,
                    updates_len,
                } => {
                    for &(_, v) in ir.field_expr_slice(updates_start, updates_len).iter().rev() {
                        stack.push(CapTask::Expr(v));
                    }
                    stack.push(CapTask::Expr(target));
                }
                ExprNode::UpdateField { target, func, .. } => {
                    stack.push(CapTask::Expr(func));
                    stack.push(CapTask::Expr(target));
                }
                ExprNode::Variant {
                    payload: Some(inner),
                    ..
                } => {
                    stack.push(CapTask::Expr(inner));
                }
                ExprNode::Lambda(lam_id) => {
                    let def = ir.lambda(lam_id);
                    let mark = added_stack.len();
                    for p in ir.param_slice(def.params_start, def.params_len) {
                        let key = (p.name, p.origin);
                        if bound.insert(key) {
                            added_stack.push(key);
                        }
                    }
                    stack.push(CapTask::Unbind(mark));
                    stack.push(CapTask::Expr(def.body));
                }
                _ => {}
            },
        }
    }
}

fn collect_pat_names(ir: &IrArena, root: PatId, out: &mut Vec<(StrId, SymbolOrigin)>) {
    let mut stack = vec![root];
    while let Some(pat_id) = stack.pop() {
        match ir.pat(pat_id) {
            PatNode::Var(name, origin) => out.push((name, origin)),
            PatNode::Cons(h, t) => {
                stack.push(t);
                stack.push(h);
            }
            PatNode::Some(inner) => stack.push(inner),
            PatNode::Tuple { start, len } | PatNode::Or { start, len } => {
                for &p in ir.pat_slice(start, len).iter().rev() {
                    stack.push(p);
                }
            }
            PatNode::Record { start, len } => {
                for &(_, p) in ir.pat_field_slice(start, len).iter().rev() {
                    stack.push(p);
                }
            }
            PatNode::Variant {
                payload: Some(inner),
                ..
            } => stack.push(inner),
            PatNode::As(name, origin, inner) => {
                out.push((name, origin));
                stack.push(inner);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod variant_bytecode_tests {
    use super::*;
    use crate::eval::{run, Program};
    use crate::ir::{HintNode, LambdaNode, ParamNode};
    use crate::value::Value;

    fn pos() -> Pos {
        Pos { line: 1, col: 1 }
    }

    #[test]
    fn given_ir_with_variant_expr_and_pat_when_compiled_and_run_then_emits_variant_ops_and_matches()
    {
        let mut ir = IrArena::new();
        let int_hint = ir.push_hint(HintNode::Int, pos());
        let event_name = ir.intern_str("Event");
        let pending_tag = ir.intern_str("Pending");
        let num_tag = ir.intern_str("Num");
        let enum_id = ir.push_enum(
            event_name,
            &[(pending_tag, None, pos()), (num_tag, Some(int_hint), pos())],
        );

        let x_str = ir.intern_str("x");
        let n_str = ir.intern_str("n");
        let x_expr = ir.push_expr(ExprNode::Var(x_str, SymbolOrigin::User), pos());
        let scrut = ir.push_expr(
            ExprNode::Variant {
                enum_id,
                tag: num_tag,
                payload: Some(x_expr),
            },
            pos(),
        );
        let p_pending = ir.push_pat(
            PatNode::Variant {
                enum_id,
                tag: pending_tag,
                payload: None,
            },
            pos(),
        );
        let e_zero = ir.push_expr(ExprNode::Int(0), pos());
        let p_n = ir.push_pat(PatNode::Var(n_str, SymbolOrigin::User), pos());
        let p_num = ir.push_pat(
            PatNode::Variant {
                enum_id,
                tag: num_tag,
                payload: Some(p_n),
            },
            pos(),
        );
        let e_n = ir.push_expr(ExprNode::Var(n_str, SymbolOrigin::User), pos());
        let (arms_start, arms_len) = ir.push_match_arm_slice(&[
            crate::ir::MatchArm {
                pat: p_pending,
                guard: None,
                body: e_zero,
            },
            crate::ir::MatchArm {
                pat: p_num,
                guard: None,
                body: e_n,
            },
        ]);
        let match_expr = ir.push_expr(
            ExprNode::Match {
                scrutinee: scrut,
                arms_start,
                arms_len,
            },
            pos(),
        );
        let (params_start, params_len) = ir.push_params(&[ParamNode {
            name: x_str,
            origin: SymbolOrigin::User,
            hint: Some(int_hint),
            pos: pos(),
        }]);
        let root = ir.push_lambda(LambdaNode {
            params_start,
            params_len,
            body: match_expr,
            ret_hint: Some(int_hint),
            pos: pos(),
        });

        let chunks = compile_functions(
            &ir,
            &[(Arc::from("f"), root)],
            &PartialArities::new(),
            &RecoverPatTypes::new(),
            &EffectfulLambdas::new(),
            &EffectfulPartials::new(),
            &[],
            &[],
            &[],
            &[],
        )
        .expect("compile");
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
            Op::TryMatch { rule, .. }
                if matches!(
                    rule.root_node(),
                    PatRuleNode::Variant {
                        enum_name,
                        tag,
                        payload: Some(_),
                    } if enum_name.as_ref() == "Event" && tag.as_ref() == "Num"
                )
        )));

        let prog =
            Program::from_bytecode(Arc::from("f"), Arc::new(chunks), 0, Vec::new(), Vec::new());
        let (res, _) = run(&prog, vec![Value::Int(42)], 1000);
        assert_eq!(res.unwrap(), Value::Int(42));
    }
}

#[cfg(test)]
mod stack_safe_bytecode_tests {
    use super::*;
    use crate::eval::{run, Program};
    use crate::ir::{LambdaNode, ParamNode};
    use crate::value::Value;

    const DEPTH: usize = 2000;

    fn run_on_256kib<F: FnOnce() + Send + 'static>(f: F) {
        let handle = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(f)
            .expect("spawn 256 KiB thread");
        handle.join().expect("256 KiB thread should not overflow");
    }

    fn compile_and_run_single(ir: &IrArena, root: LambdaId, args: Vec<Value>) -> Value {
        let chunks = compile_functions(
            ir,
            &[(Arc::from("f"), root)],
            &PartialArities::new(),
            &RecoverPatTypes::new(),
            &EffectfulLambdas::new(),
            &EffectfulPartials::new(),
            &[],
            &[],
            &[],
            &[],
        )
        .expect("compile");
        let prog =
            Program::from_bytecode(Arc::from("f"), Arc::new(chunks), 0, Vec::new(), Vec::new());
        let (res, _) = run(&prog, args, 10_000_000);
        res.expect("program should succeed")
    }

    #[test]
    fn given_5000_binding_let_chain_when_declared_and_called_on_256kib_stack_then_succeeds() {
        let mut binds = String::from("a 1");
        for _ in 0..5000 {
            binds.push_str(" a [a 0]");
        }
        let src = format!("(fn [] (let [{binds}] a))");
        run_on_256kib(move || {
            let f = crate::declare("let5000", &src).expect("declare let5000 on 256 KiB stack");
            let out = f.call(&[], &crate::Limits::unbounded(10_000_000));
            assert!(out.result.is_ok(), "call failed: {:?}", out.result);
        });
    }

    #[test]
    fn given_deep_nested_if_when_compiled_and_run_on_256kib_stack_then_succeeds() {
        run_on_256kib(|| {
            let pos = Pos { line: 1, col: 1 };
            let mut ir = IrArena::new();
            let flag = ir.intern_str("flag");
            let x = ir.intern_str("x");
            let mut body = ir.push_expr(ExprNode::Var(x, SymbolOrigin::User), pos);
            for _ in 0..DEPTH {
                let cond = ir.push_expr(ExprNode::Var(flag, SymbolOrigin::User), pos);
                let alt = ir.push_expr(ExprNode::Int(0), pos);
                body = ir.push_expr(
                    ExprNode::If {
                        cond,
                        then_br: body,
                        else_br: alt,
                    },
                    pos,
                );
            }
            let (params_start, params_len) = ir.push_params(&[
                ParamNode {
                    name: flag,
                    origin: SymbolOrigin::User,
                    hint: None,
                    pos,
                },
                ParamNode {
                    name: x,
                    origin: SymbolOrigin::User,
                    hint: None,
                    pos,
                },
            ]);
            let root = ir.push_lambda(LambdaNode {
                params_start,
                params_len,
                body,
                ret_hint: None,
                pos,
            });
            let v = compile_and_run_single(&ir, root, vec![Value::Bool(true), Value::Int(77)]);
            assert_eq!(v, Value::Int(77));
        });
    }

    #[test]
    fn given_deep_nested_let_and_match_and_pat_when_compiled_and_run_on_256kib_stack_then_succeeds()
    {
        run_on_256kib(|| {
            let pos = Pos { line: 1, col: 1 };
            let mut ir = IrArena::new();
            let x = ir.intern_str("x");
            let mut body = ir.push_expr(ExprNode::Var(x, SymbolOrigin::User), pos);
            for _ in 0..DEPTH {
                let pat = ir.push_pat(PatNode::Var(x, SymbolOrigin::User), pos);
                let val = ir.push_expr(ExprNode::Var(x, SymbolOrigin::User), pos);
                let (binds_start, binds_len) = ir.push_pat_expr_slice(&[(pat, val)]);
                body = ir.push_expr(
                    ExprNode::Let {
                        binds_start,
                        binds_len,
                        body,
                    },
                    pos,
                );
            }
            let mut deep_pat = ir.push_pat(PatNode::Var(x, SymbolOrigin::User), pos);
            let mut deep_val = Value::Int(99);
            for _ in 0..DEPTH {
                let (start, len) = ir.push_pat_slice(&[deep_pat]);
                deep_pat = ir.push_pat(PatNode::Tuple { start, len }, pos);
                deep_val = Value::tuple(vec![deep_val]);
            }
            let scrut = ir.push_expr(ExprNode::Var(x, SymbolOrigin::User), pos);
            let (arms_start, arms_len) = ir.push_match_arm_slice(&[crate::ir::MatchArm {
                pat: deep_pat,
                guard: None,
                body,
            }]);
            let match_expr = ir.push_expr(
                ExprNode::Match {
                    scrutinee: scrut,
                    arms_start,
                    arms_len,
                },
                pos,
            );
            let (params_start, params_len) = ir.push_params(&[ParamNode {
                name: x,
                origin: SymbolOrigin::User,
                hint: None,
                pos,
            }]);
            let root = ir.push_lambda(LambdaNode {
                params_start,
                params_len,
                body: match_expr,
                ret_hint: None,
                pos,
            });
            let v = compile_and_run_single(&ir, root, vec![deep_val]);
            assert_eq!(v, Value::Int(99));
        });
    }

    #[test]
    fn given_deep_nested_lambdas_with_capture_when_compiled_on_256kib_stack_then_succeeds() {
        run_on_256kib(|| {
            let pos = Pos { line: 1, col: 1 };
            let mut ir = IrArena::new();
            let x = ir.intern_str("x");
            let mut body = ir.push_expr(ExprNode::Var(x, SymbolOrigin::User), pos);
            for _ in 0..500 {
                let lam = ir.push_lambda(LambdaNode {
                    params_start: 0,
                    params_len: 0,
                    body,
                    ret_hint: None,
                    pos,
                });
                body = ir.push_expr(ExprNode::Lambda(lam), pos);
            }
            let (params_start, params_len) = ir.push_params(&[ParamNode {
                name: x,
                origin: SymbolOrigin::User,
                hint: None,
                pos,
            }]);
            let root = ir.push_lambda(LambdaNode {
                params_start,
                params_len,
                body,
                ret_hint: None,
                pos,
            });
            let chunks = compile_functions(
                &ir,
                &[(Arc::from("nested_fn"), root)],
                &PartialArities::new(),
                &RecoverPatTypes::new(),
                &EffectfulLambdas::new(),
                &EffectfulPartials::new(),
                &[],
                &[],
                &[],
                &[],
            )
            .expect("compile");
            assert_eq!(chunks.len(), 501);
        });
    }

    #[test]
    fn given_deep_nested_loop_record_recover_const_when_compiled_and_run_on_256kib_stack_then_succeeds(
    ) {
        run_on_256kib(|| {
            let pos = Pos { line: 1, col: 1 };
            let mut ir = IrArena::new();
            let x = ir.intern_str("x");
            let fld = ir.intern_str("a");

            let mut rec_expr = ir.push_expr(ExprNode::Int(5), pos);
            for _ in 0..DEPTH {
                let (fields_start, fields_len) = ir.push_field_expr_slice(&[(fld, rec_expr)]);
                rec_expr = ir.push_expr(
                    ExprNode::Record {
                        fields_start,
                        fields_len,
                    },
                    pos,
                );
            }
            for _ in 0..DEPTH {
                rec_expr = ir.push_expr(
                    ExprNode::GetField {
                        target: rec_expr,
                        field: fld,
                    },
                    pos,
                );
            }

            let mut body = rec_expr;
            for _ in 0..500 {
                let pat = ir.push_pat(PatNode::Wild, pos);
                let arm_val = ir.push_expr(ExprNode::Int(0), pos);
                let (arms_start, arms_len) = ir.push_pat_expr_slice(&[(pat, arm_val)]);
                body = ir.push_expr(
                    ExprNode::Recover {
                        body,
                        arms_start,
                        arms_len,
                    },
                    pos,
                );
            }
            for _ in 0..500 {
                let pat = ir.push_pat(PatNode::Var(x, SymbolOrigin::User), pos);
                let init = ir.push_expr(ExprNode::Int(1), pos);
                let (binds_start, binds_len) = ir.push_pat_expr_slice(&[(pat, init)]);
                body = ir.push_expr(
                    ExprNode::Loop {
                        binds_start,
                        binds_len,
                        body,
                    },
                    pos,
                );
            }
            let root = ir.push_lambda(LambdaNode {
                params_start: 0,
                params_len: 0,
                body,
                ret_hint: None,
                pos,
            });
            let v = compile_and_run_single(&ir, root, vec![]);
            assert_eq!(v, Value::Int(5));
        });
    }

    #[test]
    fn given_declared_function_exceeding_local_slot_limit_when_declared_then_returns_diagnostic() {
        let count = usize::from(u16::MAX) + 1;
        let mut src = String::with_capacity(count * 8 + 32);
        src.push_str("(fn [] (let [");
        for _ in 0..count {
            src.push_str("a 1 ");
        }
        src.push_str("] a))");
        let limits = crate::SourceLimits {
            max_bytes: src.len() + 64,
            ..crate::SourceLimits::default()
        };
        let dialect = crate::Dialect::default().with_source_limits(limits);
        let err = crate::declare_with(&dialect, "too_many_locals", &src)
            .expect_err("65,536 simultaneous locals must be refused at compile time");
        assert!(
            err.message.contains("local slots"),
            "unexpected diagnostic: {}",
            err.message
        );
    }

    #[test]
    fn given_function_at_exact_local_slot_limit_when_compiled_then_succeeds_with_in_bounds_slots() {
        let pos = Pos { line: 1, col: 1 };
        let mut ir = IrArena::new();
        let x = ir.intern_str("x");
        let count = usize::from(u16::MAX);
        let mut binds = Vec::with_capacity(count);
        for _ in 0..count {
            let pat = ir.push_pat(PatNode::Var(x, SymbolOrigin::User), pos);
            let val = ir.push_expr(ExprNode::Int(1), pos);
            binds.push((pat, val));
        }
        let (binds_start, binds_len) = ir.push_pat_expr_slice(&binds);
        let body_var = ir.push_expr(ExprNode::Var(x, SymbolOrigin::User), pos);
        let body = ir.push_expr(
            ExprNode::Let {
                binds_start,
                binds_len,
                body: body_var,
            },
            pos,
        );
        let root = ir.push_lambda(LambdaNode {
            params_start: 0,
            params_len: 0,
            body,
            ret_hint: None,
            pos,
        });
        let chunks = compile_functions(
            &ir,
            &[(Arc::from("exact_max_locals"), root)],
            &PartialArities::new(),
            &RecoverPatTypes::new(),
            &EffectfulLambdas::new(),
            &EffectfulPartials::new(),
            &[],
            &[],
            &[],
            &[],
        )
        .expect("65,535 simultaneous locals must succeed");
        assert_eq!(chunks[0].locals_count, u16::MAX);
        for op in &chunks[0].code {
            match *op {
                Op::LoadLocal(s) | Op::StoreLocal(s) => {
                    assert!(s < chunks[0].locals_count, "slot {s} out of bounds");
                }
                _ => {}
            }
        }
        let v = compile_and_run_single(&ir, root, vec![]);
        assert_eq!(v, Value::Int(1));
    }

    #[test]
    fn given_sequential_scopes_exceeding_u16_max_total_bindings_when_compiled_then_reuses_slots() {
        let pos = Pos { line: 1, col: 1 };
        let mut ir = IrArena::new();
        let x = ir.intern_str("x");
        let count = usize::from(u16::MAX) + 5_000;
        let mut clauses = Vec::with_capacity(count);
        for _ in 0..count {
            let pat = ir.push_pat(PatNode::Var(x, SymbolOrigin::User), pos);
            let val = ir.push_expr(ExprNode::Bool(false), pos);
            let (binds_start, binds_len) = ir.push_pat_expr_slice(&[(pat, val)]);
            let test_body = ir.push_expr(ExprNode::Var(x, SymbolOrigin::User), pos);
            let test = ir.push_expr(
                ExprNode::Let {
                    binds_start,
                    binds_len,
                    body: test_body,
                },
                pos,
            );
            let res = ir.push_expr(ExprNode::Int(0), pos);
            clauses.push((test, res));
        }
        let (clauses_start, clauses_len) = ir.push_expr_pair_slice(&clauses);
        let default = ir.push_expr(ExprNode::Int(7), pos);
        let body = ir.push_expr(
            ExprNode::Cond {
                clauses_start,
                clauses_len,
                default,
            },
            pos,
        );
        let root = ir.push_lambda(LambdaNode {
            params_start: 0,
            params_len: 0,
            body,
            ret_hint: None,
            pos,
        });
        let chunks = compile_functions(
            &ir,
            &[(Arc::from("reused_slots"), root)],
            &PartialArities::new(),
            &RecoverPatTypes::new(),
            &EffectfulLambdas::new(),
            &EffectfulPartials::new(),
            &[],
            &[],
            &[],
            &[],
        )
        .expect("sequential scopes must reuse slots");
        assert_eq!(chunks[0].locals_count, 1);
        let v = compile_and_run_single(&ir, root, vec![]);
        assert_eq!(v, Value::Int(7));
    }

    #[test]
    fn given_partial_wrapper_exceeding_local_slot_limit_when_compiled_then_returns_diagnostic() {
        let pos = Pos { line: 3, col: 5 };
        let mut ir = IrArena::new();
        let partial_head = ir.intern_str("partial");
        let f_name = ir.intern_str("f");
        let head = ir.push_expr(ExprNode::Var(partial_head, SymbolOrigin::User), pos);
        let callee = ir.push_expr(ExprNode::Var(f_name, SymbolOrigin::User), pos);
        let arg = ir.push_expr(ExprNode::Int(1), pos);
        let (args_start, args_len) = ir.push_expr_slice(&[head, callee, arg]);
        let call_id = ir.push_expr(
            ExprNode::Call {
                args_start,
                args_len,
            },
            pos,
        );
        let root = ir.push_lambda(LambdaNode {
            params_start: 0,
            params_len: 0,
            body: call_id,
            ret_hint: None,
            pos,
        });
        let mut partial_arities = PartialArities::new();
        partial_arities.insert(call_id, u16::MAX - 1);
        let err = compile_functions(
            &ir,
            &[(Arc::from("partial_overflow"), root)],
            &partial_arities,
            &RecoverPatTypes::new(),
            &EffectfulLambdas::new(),
            &EffectfulPartials::new(),
            &[],
            &[],
            &[],
            &[],
        )
        .expect_err("partial wrapper needing 65,536 local slots must be refused");
        assert!(
            err.message.contains("local slots"),
            "unexpected diagnostic: {}",
            err.message
        );
        assert_eq!(err.pos, Some(pos));
    }

    #[test]
    fn given_partial_wrapper_at_exact_local_slot_limit_when_compiled_then_succeeds() {
        let pos = Pos { line: 1, col: 1 };
        let mut ir = IrArena::new();
        let partial_head = ir.intern_str("partial");
        let f_name = ir.intern_str("f");
        let head = ir.push_expr(ExprNode::Var(partial_head, SymbolOrigin::User), pos);
        let callee = ir.push_expr(ExprNode::Var(f_name, SymbolOrigin::User), pos);
        let arg = ir.push_expr(ExprNode::Int(1), pos);
        let (args_start, args_len) = ir.push_expr_slice(&[head, callee, arg]);
        let call_id = ir.push_expr(
            ExprNode::Call {
                args_start,
                args_len,
            },
            pos,
        );
        let root = ir.push_lambda(LambdaNode {
            params_start: 0,
            params_len: 0,
            body: call_id,
            ret_hint: None,
            pos,
        });
        let mut partial_arities = PartialArities::new();
        partial_arities.insert(call_id, u16::MAX - 2);
        let chunks = compile_functions(
            &ir,
            &[(Arc::from("partial_exact_max"), root)],
            &partial_arities,
            &RecoverPatTypes::new(),
            &EffectfulLambdas::new(),
            &EffectfulPartials::new(),
            &[],
            &[],
            &[],
            &[],
        )
        .expect("partial wrapper needing 65,535 local slots must succeed");
        let wrapper = &chunks[1];
        assert_eq!(wrapper.locals_count, u16::MAX);
        for op in &wrapper.code {
            if let Op::LoadLocal(s) = *op {
                assert!(s < wrapper.locals_count, "slot {s} out of bounds");
            }
        }
    }
}
