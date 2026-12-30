#[cfg(feature = "modules")]
use super::Scheme;
use crate::ast::Pos;
use crate::diag::Diagnostic;
use crate::ir::{
    check_arena_budget, resolve_enum_into_arena, resolve_hint_into_arena, HintId, HintNode,
    IrArena, SigEffectRowId, StrId, TypeDefEntry,
};
#[cfg(feature = "modules")]
use crate::ir::{DefSigIr, ExprId, ExprNode, LambdaId, PatId, PatNode};
use crate::lower::TypeAliases;
#[cfg(feature = "modules")]
use crate::syntax::SymbolOrigin;
use crate::types::{ArenaEffectRow, ArenaFailEffect, EffectRowId, Infer, TypeId};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "modules")]
use std::sync::Arc;

#[cfg(feature = "modules")]
pub(super) struct SigSchemeBuild {
    pub(super) scheme: Scheme,
    pub(super) row_vars: Vec<u32>,
}

#[cfg(feature = "modules")]
pub(super) struct SigRigidBuild {
    pub(super) params: Vec<TypeId>,
    pub(super) ret: TypeId,
    pub(super) effects: EffectRowId,
    pub(super) rigid_rows: Vec<u32>,
}

enum SigMode<'a> {
    #[cfg(feature = "modules")]
    Scheme {
        var_map: &'a mut BTreeMap<StrId, u32>,
        quantified: &'a mut BTreeSet<u32>,
        row_vars: &'a mut Vec<u32>,
        eff_var_map: &'a mut BTreeMap<StrId, u32>,
        quantified_effects: &'a mut BTreeSet<u32>,
    },
    #[cfg(feature = "modules")]
    Rigid {
        skolems: &'a mut BTreeMap<StrId, (u32, TypeId)>,
        rigid_rows: &'a mut Vec<u32>,
        rigid_effs: &'a mut BTreeMap<StrId, u32>,
    },
    InlineFn {
        skolems: &'a mut BTreeMap<StrId, (u32, TypeId)>,
        rigid_effs: &'a mut BTreeMap<StrId, u32>,
    },
}

impl SigMode<'_> {
    fn alloc_row_var_with(&mut self, alloc: &mut crate::types::VarAlloc<'_>) -> u32 {
        match self {
            #[cfg(feature = "modules")]
            SigMode::Scheme {
                quantified,
                row_vars,
                ..
            } => {
                let r = alloc.fresh_var();
                quantified.insert(r);
                row_vars.push(r);
                r
            }
            #[cfg(feature = "modules")]
            SigMode::Rigid { rigid_rows, .. } => {
                let r = alloc.fresh_rigid_row();
                rigid_rows.push(r);
                r
            }
            SigMode::InlineFn { .. } => alloc.fresh_var(),
        }
    }

    fn alloc_row_var(&mut self, infer: &mut Infer) -> u32 {
        let (_, mut alloc) = infer.split_arena_var_alloc();
        self.alloc_row_var_with(&mut alloc)
    }

    fn resolve_var(&mut self, ir: &IrArena, infer: &mut Infer, name: StrId) -> TypeId {
        match self {
            #[cfg(feature = "modules")]
            SigMode::Scheme {
                var_map,
                quantified,
                ..
            } => {
                let id = *var_map.entry(name).or_insert_with(|| {
                    let v = infer.fresh_var();
                    quantified.insert(v);
                    v
                });
                infer.arena.intern_var(id)
            }
            #[cfg(feature = "modules")]
            SigMode::Rigid { skolems, .. } => {
                skolems
                    .entry(name)
                    .or_insert_with(|| infer.fresh_skolem_id(ir.str_arc(name)))
                    .1
            }
            SigMode::InlineFn { skolems, .. } => {
                skolems
                    .entry(name)
                    .or_insert_with(|| infer.fresh_skolem_id(ir.str_arc(name)))
                    .1
            }
        }
    }

    fn resolve_eff_var(&mut self, ir: &IrArena, infer: &mut Infer, name: StrId) -> u32 {
        match self {
            #[cfg(feature = "modules")]
            SigMode::Scheme {
                eff_var_map,
                quantified_effects,
                ..
            } => *eff_var_map.entry(name).or_insert_with(|| {
                let v = infer.fresh_effect_var();
                quantified_effects.insert(v);
                v
            }),
            #[cfg(feature = "modules")]
            SigMode::Rigid { rigid_effs, .. } => *rigid_effs
                .entry(name)
                .or_insert_with(|| infer.fresh_rigid_effect_var(ir.str_arc(name))),
            SigMode::InlineFn { rigid_effs, .. } => *rigid_effs
                .entry(name)
                .or_insert_with(|| infer.fresh_rigid_effect_var(ir.str_arc(name))),
        }
    }
}

enum SigTask {
    EnterType(HintId),
    ExitType(HintId),
    EnterEffect(SigEffectRowId),
    ExitEffect(SigEffectRowId),
}

#[allow(clippy::too_many_arguments)]
fn eval_sig_tasks(
    ir: &IrArena,
    aliases: &TypeAliases,
    infer: &mut Infer,
    closed_memo: &mut BTreeMap<StrId, TypeId>,
    known_io_caps: &BTreeSet<String>,
    mode: &mut SigMode<'_>,
    mut tasks: Vec<SigTask>,
    pos: Pos,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Result<(Vec<TypeId>, Vec<EffectRowId>), Diagnostic> {
    let mut ty_vals: Vec<TypeId> = Vec::new();
    let mut eff_vals: Vec<EffectRowId> = Vec::new();
    let alias_ir = aliases.ir();
    let resolved = aliases.resolved();

    while let Some(task) = tasks.pop() {
        check_arena_budget(&mut infer.arena, tasks.len(), pos, budget)?;
        match task {
            SigTask::EnterType(id) => match ir.hint(id) {
                HintNode::Int => ty_vals.push(TypeId::INT),
                HintNode::Float => ty_vals.push(TypeId::FLOAT),
                HintNode::Text => ty_vals.push(TypeId::TEXT),
                HintNode::Bool => ty_vals.push(TypeId::BOOL),
                HintNode::Char => ty_vals.push(TypeId::CHAR),
                HintNode::Unit => ty_vals.push(TypeId::UNIT),
                HintNode::Bytes => ty_vals.push(TypeId::BYTES),
                HintNode::Dyn => ty_vals.push(TypeId::DYN),
                HintNode::Var(name) => {
                    let ty = mode.resolve_var(ir, infer, name);
                    ty_vals.push(ty);
                }
                HintNode::Alias(name) => {
                    let name_str = ir.str(name);
                    let alias_id = alias_ir.lookup_str(name_str).expect("known alias");
                    let is_open = resolved.alias_has_open(alias_id);
                    let ty = if !is_open {
                        if let Some(&cached) = closed_memo.get(&alias_id) {
                            cached
                        } else {
                            let built = resolve_alias_entry(
                                alias_ir,
                                resolved,
                                alias_id,
                                infer,
                                closed_memo,
                                mode,
                                budget,
                            )?;
                            closed_memo.insert(alias_id, built);
                            built
                        }
                    } else {
                        resolve_alias_entry(
                            alias_ir,
                            resolved,
                            alias_id,
                            infer,
                            closed_memo,
                            mode,
                            budget,
                        )?
                    };
                    ty_vals.push(ty);
                }
                HintNode::Option(inner) | HintNode::List(inner) | HintNode::Set(inner) => {
                    tasks.push(SigTask::ExitType(id));
                    tasks.push(SigTask::EnterType(inner));
                }
                HintNode::Pipe(inner) => {
                    tasks.push(SigTask::ExitType(id));
                    tasks.push(SigTask::EnterType(inner));
                }
                HintNode::Map(k, v) | HintNode::Result(k, v) => {
                    tasks.push(SigTask::ExitType(id));
                    tasks.push(SigTask::EnterType(v));
                    tasks.push(SigTask::EnterType(k));
                }
                HintNode::Tuple { start, len } => {
                    tasks.push(SigTask::ExitType(id));
                    for &e in ir.hint_slice(start, len).iter().rev() {
                        tasks.push(SigTask::EnterType(e));
                    }
                }
                HintNode::Record { start, len } | HintNode::OpenRecord { start, len } => {
                    tasks.push(SigTask::ExitType(id));
                    for &(_, v) in ir.hint_field_slice(start, len).iter().rev() {
                        tasks.push(SigTask::EnterType(v));
                    }
                }
                HintNode::Fn {
                    args_start,
                    args_len,
                    ret,
                    eff,
                } => {
                    tasks.push(SigTask::ExitType(id));
                    tasks.push(SigTask::EnterEffect(eff));
                    tasks.push(SigTask::EnterType(ret));
                    for &a in ir.hint_slice(args_start, args_len).iter().rev() {
                        tasks.push(SigTask::EnterType(a));
                    }
                }
            },
            SigTask::ExitType(id) => match ir.hint(id) {
                HintNode::Option(_) => {
                    let inner = ty_vals.pop().expect("sig opt");
                    ty_vals.push(infer.arena.intern_option(inner));
                }
                HintNode::Result(_, _) => {
                    let err = ty_vals.pop().expect("sig result err");
                    let ok = ty_vals.pop().expect("sig result ok");
                    ty_vals.push(infer.arena.intern_result(ok, err));
                }
                HintNode::List(_) => {
                    let inner = ty_vals.pop().expect("sig list");
                    ty_vals.push(infer.arena.intern_list(inner));
                }
                HintNode::Set(_) => {
                    let k = ty_vals.pop().expect("sig set");
                    ty_vals.push(infer.arena.intern_set(k));
                }
                HintNode::Pipe(_) => {
                    let inner = ty_vals.pop().expect("sig pipe");
                    ty_vals.push(infer.arena.intern_pipe(inner, EffectRowId::PURE));
                }
                HintNode::Map(_, _) => {
                    let v = ty_vals.pop().expect("sig map v");
                    let k = ty_vals.pop().expect("sig map k");
                    ty_vals.push(infer.arena.intern_map(k, v));
                }
                HintNode::Tuple { len, .. } => {
                    let n = len as usize;
                    let start = ty_vals.len() - n;
                    let elems: Vec<TypeId> = ty_vals.drain(start..).collect();
                    ty_vals.push(infer.arena.intern_tuple(&elems));
                }
                HintNode::Record { start, len } => {
                    let n = len as usize;
                    let ds = ty_vals.len() - n;
                    let vals: Vec<TypeId> = ty_vals.drain(ds..).collect();
                    let fdefs = ir.hint_field_slice(start, len);
                    let mut fields = Vec::with_capacity(n);
                    for (&(k, _), v) in fdefs.iter().zip(vals) {
                        let name_id = infer.arena.intern_arc_name(ir.str_arc(k));
                        fields.push((name_id, v));
                    }
                    ty_vals.push(infer.arena.intern_record(&fields, None));
                }
                HintNode::OpenRecord { start, len } => {
                    let n = len as usize;
                    let ds = ty_vals.len() - n;
                    let vals: Vec<TypeId> = ty_vals.drain(ds..).collect();
                    let fdefs = ir.hint_field_slice(start, len);
                    let mut fields = Vec::with_capacity(n);
                    for (&(k, _), v) in fdefs.iter().zip(vals) {
                        let name_id = infer.arena.intern_arc_name(ir.str_arc(k));
                        fields.push((name_id, v));
                    }
                    let row = mode.alloc_row_var(infer);
                    ty_vals.push(infer.arena.intern_record(&fields, Some(row)));
                }
                HintNode::Fn { args_len, .. } => {
                    let eff = eff_vals.pop().expect("sig fn eff");
                    let ret = ty_vals.pop().expect("sig fn ret");
                    let n = args_len as usize;
                    let start = ty_vals.len() - n;
                    let args: Vec<TypeId> = ty_vals.drain(start..).collect();
                    ty_vals.push(infer.arena.intern_fn(&args, ret, eff));
                }
                _ => unreachable!(),
            },
            SigTask::EnterEffect(eid) => {
                let eff = ir.sig_effect(eid);
                tasks.push(SigTask::ExitEffect(eid));
                for &ft in ir.hint_slice(eff.fails_start, eff.fails_len).iter().rev() {
                    tasks.push(SigTask::EnterType(ft));
                }
            }
            SigTask::ExitEffect(eid) => {
                let eff = ir.sig_effect(eid);
                let mut io_caps = BTreeSet::new();
                for &(cap_id, cap_pos) in ir.sig_io_cap_slice(eff.io_caps_start, eff.io_caps_len) {
                    let cap_name = ir.str(cap_id);
                    if !known_io_caps.contains(cap_name) {
                        return Err(Diagnostic::new(
                            format!("unknown IO capability `{cap_name}` in effect row"),
                            cap_pos,
                        ));
                    }
                    io_caps.insert(cap_name.to_string());
                }
                let n = eff.fails_len as usize;
                let start = ty_vals.len() - n;
                let fails: Vec<ArenaFailEffect> = ty_vals
                    .drain(start..)
                    .map(|ty| ArenaFailEffect { ty, origin: None })
                    .collect();
                let tail = eff.tail.map(|name| mode.resolve_eff_var(ir, infer, name));
                let row = ArenaEffectRow {
                    io_untagged: eff.io_untagged,
                    io_opaque_caps: io_caps.clone(),
                    io_caps,
                    io_origin: None,
                    io_cap_origins: BTreeMap::new(),
                    io_cap_ops: BTreeMap::new(),
                    fails,
                    tail,
                    tail_origin: None,
                };
                eff_vals.push(infer.arena.intern_effect_row(row));
            }
        }
    }

    check_arena_budget(&mut infer.arena, 0, pos, budget)?;
    Ok((ty_vals, eff_vals))
}

fn resolve_alias_entry(
    alias_ir: &IrArena,
    resolved: &crate::ir::ResolvedTypes,
    alias_id: StrId,
    infer: &mut Infer,
    closed_memo: &mut BTreeMap<StrId, TypeId>,
    mode: &mut SigMode<'_>,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Result<TypeId, Diagnostic> {
    let (arena, mut alloc) = infer.split_arena_var_alloc();
    match alias_ir.type_defs.get(&alias_id).expect("alias def") {
        TypeDefEntry::Alias { rhs, .. } => resolve_hint_into_arena(
            alias_ir,
            alias_ir,
            resolved,
            *rhs,
            arena,
            closed_memo,
            &mut || mode.alloc_row_var_with(&mut alloc),
            budget,
        ),
        TypeDefEntry::Enum { enum_id, .. } => resolve_enum_into_arena(
            alias_ir,
            alias_ir,
            resolved,
            *enum_id,
            arena,
            closed_memo,
            &mut || mode.alloc_row_var_with(&mut alloc),
            budget,
        ),
        TypeDefEntry::Opaque { .. } | TypeDefEntry::ScriptOpaque { .. } => {
            let opaque_name = arena.intern_name(alias_ir.str(alias_id));
            Ok(arena.intern_opaque(opaque_name))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_inline_hint_ir(
    ir: &IrArena,
    aliases: &TypeAliases,
    infer: &mut Infer,
    hint: HintId,
    closed_memo: &mut BTreeMap<StrId, TypeId>,
    known_io_caps: &BTreeSet<String>,
    skolems: &mut BTreeMap<StrId, (u32, TypeId)>,
    rigid_effs: &mut BTreeMap<StrId, u32>,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Result<TypeId, Diagnostic> {
    let mut mode = SigMode::InlineFn {
        skolems,
        rigid_effs,
    };
    let (mut ty_vals, _) = eval_sig_tasks(
        ir,
        aliases,
        infer,
        closed_memo,
        known_io_caps,
        &mut mode,
        vec![SigTask::EnterType(hint)],
        ir.hint_pos(hint),
        budget,
    )?;
    Ok(ty_vals.pop().expect("inline hint type"))
}

#[cfg(feature = "modules")]
#[allow(clippy::too_many_arguments)]
pub(super) fn sig_to_scheme_ir(
    ir: &IrArena,
    aliases: &TypeAliases,
    infer: &mut Infer,
    sig: DefSigIr,
    closed_memo: &mut BTreeMap<StrId, TypeId>,
    known_io_caps: &BTreeSet<String>,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Result<SigSchemeBuild, Diagnostic> {
    let mut var_map = BTreeMap::new();
    let mut quantified = BTreeSet::new();
    let mut row_vars = Vec::new();
    let mut eff_var_map = BTreeMap::new();
    let mut quantified_effects = BTreeSet::new();
    let mut mode = SigMode::Scheme {
        var_map: &mut var_map,
        quantified: &mut quantified,
        row_vars: &mut row_vars,
        eff_var_map: &mut eff_var_map,
        quantified_effects: &mut quantified_effects,
    };
    let mut tasks = Vec::with_capacity(sig.params_len as usize + 2);
    tasks.push(SigTask::EnterEffect(sig.effects));
    tasks.push(SigTask::EnterType(sig.ret));
    for &p in ir.hint_slice(sig.params_start, sig.params_len).iter().rev() {
        tasks.push(SigTask::EnterType(p));
    }
    let (mut ty_vals, mut eff_vals) = eval_sig_tasks(
        ir,
        aliases,
        infer,
        closed_memo,
        known_io_caps,
        &mut mode,
        tasks,
        sig.pos,
        budget,
    )?;
    let ret = ty_vals.pop().expect("sig ret");
    let eff = eff_vals.pop().expect("sig eff");
    let fn_ty = infer.arena.intern_fn(&ty_vals, ret, eff);
    check_arena_budget(&mut infer.arena, 0, sig.pos, budget)?;
    Ok(SigSchemeBuild {
        scheme: Scheme {
            quantified,
            quantified_effects,
            constraints: Vec::new(),
            ty: fn_ty,
        },
        row_vars,
    })
}

#[cfg(feature = "modules")]
#[allow(clippy::too_many_arguments)]
pub(super) fn sig_to_rigid_ir(
    ir: &IrArena,
    aliases: &TypeAliases,
    infer: &mut Infer,
    sig: DefSigIr,
    closed_memo: &mut BTreeMap<StrId, TypeId>,
    known_io_caps: &BTreeSet<String>,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Result<SigRigidBuild, Diagnostic> {
    let mut skolems = BTreeMap::new();
    let mut rigid_rows = Vec::new();
    let mut rigid_effs = BTreeMap::new();
    let mut mode = SigMode::Rigid {
        skolems: &mut skolems,
        rigid_rows: &mut rigid_rows,
        rigid_effs: &mut rigid_effs,
    };
    let mut tasks = Vec::with_capacity(sig.params_len as usize + 2);
    tasks.push(SigTask::EnterEffect(sig.effects));
    tasks.push(SigTask::EnterType(sig.ret));
    for &p in ir.hint_slice(sig.params_start, sig.params_len).iter().rev() {
        tasks.push(SigTask::EnterType(p));
    }
    let (mut ty_vals, mut eff_vals) = eval_sig_tasks(
        ir,
        aliases,
        infer,
        closed_memo,
        known_io_caps,
        &mut mode,
        tasks,
        sig.pos,
        budget,
    )?;
    let ret = ty_vals.pop().expect("rigid ret");
    let effects = eff_vals.pop().expect("rigid eff");
    Ok(SigRigidBuild {
        params: ty_vals,
        ret,
        effects,
        rigid_rows,
    })
}

#[cfg(feature = "modules")]
pub(super) fn scc_order_ir(ir: &IrArena, defs: &[(Arc<str>, LambdaId)]) -> Vec<Vec<usize>> {
    let mut name_to_idx: BTreeMap<StrId, usize> = BTreeMap::new();
    for (i, (name, _)) in defs.iter().enumerate() {
        if let Some(id) = ir.lookup_str(name) {
            name_to_idx.insert(id, i);
        }
    }
    let mut adj = vec![Vec::new(); defs.len()];
    for (i, &(_, lam_id)) in defs.iter().enumerate() {
        let lam = ir.lambda(lam_id);
        let mut refs = BTreeSet::new();
        let mut bound: BTreeSet<(StrId, SymbolOrigin)> = BTreeSet::new();
        for p in ir.param_slice(lam.params_start, lam.params_len) {
            bound.insert((p.name, p.origin));
        }
        collect_free_refs_ir(ir, lam.body, &mut bound, &name_to_idx, &mut refs);
        adj[i] = refs.into_iter().collect();
    }

    let n = defs.len();
    let mut index = 0usize;
    let mut indices: Vec<Option<usize>> = vec![None; n];
    let mut lowlink: Vec<usize> = vec![0; n];
    let mut tarjan_stack: Vec<usize> = Vec::new();
    let mut on_stack: Vec<bool> = vec![false; n];
    let mut sccs: Vec<Vec<usize>> = Vec::new();
    let mut call_stack: Vec<(usize, usize)> = Vec::new();

    for start in 0..n {
        if indices[start].is_some() {
            continue;
        }
        indices[start] = Some(index);
        lowlink[start] = index;
        index += 1;
        tarjan_stack.push(start);
        on_stack[start] = true;
        call_stack.push((start, 0));

        while let Some((v, next_edge)) = call_stack.last_mut() {
            let v = *v;
            if *next_edge < adj[v].len() {
                let w = adj[v][*next_edge];
                *next_edge += 1;
                if indices[w].is_none() {
                    indices[w] = Some(index);
                    lowlink[w] = index;
                    index += 1;
                    tarjan_stack.push(w);
                    on_stack[w] = true;
                    call_stack.push((w, 0));
                } else if on_stack[w] {
                    lowlink[v] = lowlink[v].min(indices[w].expect("visited index"));
                }
            } else {
                if lowlink[v] == indices[v].expect("v index") {
                    let mut comp = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        on_stack[w] = false;
                        comp.push(w);
                        if w == v {
                            break;
                        }
                    }
                    sccs.push(comp);
                }
                call_stack.pop();
                if let Some(&(parent, _)) = call_stack.last() {
                    lowlink[parent] = lowlink[parent].min(lowlink[v]);
                }
            }
        }
    }
    sccs
}

#[cfg(feature = "modules")]
fn collect_free_refs_ir(
    ir: &IrArena,
    root: ExprId,
    bound: &mut BTreeSet<(StrId, SymbolOrigin)>,
    targets: &BTreeMap<StrId, usize>,
    out: &mut BTreeSet<usize>,
) {
    enum Task {
        Expr(ExprId),
        BindPat(PatId),
        EnterScope,
        ExitScope,
    }

    let mut stack = vec![Task::Expr(root)];
    let mut undo: Vec<(StrId, SymbolOrigin)> = Vec::new();
    let mut marks: Vec<usize> = Vec::new();
    let mut pat_buf: Vec<(StrId, SymbolOrigin)> = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            Task::EnterScope => {
                marks.push(undo.len());
            }
            Task::ExitScope => {
                let mark = marks.pop().expect("scope mark");
                while undo.len() > mark {
                    if let Some(key) = undo.pop() {
                        bound.remove(&key);
                    }
                }
            }
            Task::BindPat(pat) => {
                pat_buf.clear();
                collect_pat_bound_ir(ir, pat, &mut pat_buf);
                for key in pat_buf.drain(..) {
                    if bound.insert(key) {
                        undo.push(key);
                    }
                }
            }
            Task::Expr(id) => match ir.expr(id) {
                ExprNode::Var(name, origin) => match origin {
                    SymbolOrigin::User | SymbolOrigin::Module => {
                        if !bound.contains(&(name, origin)) {
                            if let Some(&idx) = targets.get(&name) {
                                out.insert(idx);
                            }
                        }
                    }
                    SymbolOrigin::Prelude => {}
                },
                ExprNode::If {
                    cond,
                    then_br,
                    else_br,
                } => {
                    stack.push(Task::Expr(else_br));
                    stack.push(Task::Expr(then_br));
                    stack.push(Task::Expr(cond));
                }
                ExprNode::Cond {
                    clauses_start,
                    clauses_len,
                    default,
                } => {
                    stack.push(Task::Expr(default));
                    for &(test, res) in ir.expr_pair_slice(clauses_start, clauses_len).iter().rev()
                    {
                        stack.push(Task::Expr(res));
                        stack.push(Task::Expr(test));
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
                    marks.push(undo.len());
                    stack.push(Task::ExitScope);
                    stack.push(Task::Expr(body));
                    for &(pat, val) in ir.pat_expr_slice(binds_start, binds_len).iter().rev() {
                        stack.push(Task::BindPat(pat));
                        stack.push(Task::Expr(val));
                    }
                }
                ExprNode::Match {
                    scrutinee,
                    arms_start,
                    arms_len,
                } => {
                    for arm in ir.match_arm_slice(arms_start, arms_len).iter().rev() {
                        stack.push(Task::ExitScope);
                        stack.push(Task::Expr(arm.body));
                        if let Some(guard) = arm.guard {
                            stack.push(Task::Expr(guard));
                        }
                        stack.push(Task::BindPat(arm.pat));
                        stack.push(Task::EnterScope);
                    }
                    stack.push(Task::Expr(scrutinee));
                }
                ExprNode::Recover {
                    body: scrutinee,
                    arms_start,
                    arms_len,
                } => {
                    for &(pat, body) in ir.pat_expr_slice(arms_start, arms_len).iter().rev() {
                        stack.push(Task::ExitScope);
                        stack.push(Task::Expr(body));
                        stack.push(Task::BindPat(pat));
                        stack.push(Task::EnterScope);
                    }
                    stack.push(Task::Expr(scrutinee));
                }
                ExprNode::Fail(inner)
                | ExprNode::Try(inner)
                | ExprNode::Decode { expr: inner, .. }
                | ExprNode::Encode(inner)
                | ExprNode::GetField { target: inner, .. } => {
                    stack.push(Task::Expr(inner));
                }
                ExprNode::Finally { body, cleanup } => {
                    stack.push(Task::Expr(cleanup));
                    stack.push(Task::Expr(body));
                }
                ExprNode::With {
                    handlers_start,
                    handlers_len,
                    body,
                } => {
                    stack.push(Task::Expr(body));
                    for h in ir
                        .with_handler_slice(handlers_start, handlers_len)
                        .iter()
                        .rev()
                    {
                        stack.push(Task::Expr(h.handler));
                    }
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
                        stack.push(Task::Expr(item));
                    }
                }
                ExprNode::Map {
                    pairs_start,
                    pairs_len,
                } => {
                    for &(k, v) in ir.expr_pair_slice(pairs_start, pairs_len).iter().rev() {
                        stack.push(Task::Expr(v));
                        stack.push(Task::Expr(k));
                    }
                }
                ExprNode::Record {
                    fields_start,
                    fields_len,
                } => {
                    for &(_, v) in ir.field_expr_slice(fields_start, fields_len).iter().rev() {
                        stack.push(Task::Expr(v));
                    }
                }
                ExprNode::SetFields {
                    target,
                    updates_start,
                    updates_len,
                } => {
                    for &(_, v) in ir.field_expr_slice(updates_start, updates_len).iter().rev() {
                        stack.push(Task::Expr(v));
                    }
                    stack.push(Task::Expr(target));
                }
                ExprNode::UpdateField { target, func, .. } => {
                    stack.push(Task::Expr(func));
                    stack.push(Task::Expr(target));
                }
                ExprNode::Variant {
                    payload: Some(inner),
                    ..
                } => {
                    stack.push(Task::Expr(inner));
                }
                ExprNode::Lambda(lam_id) => {
                    let lam = ir.lambda(lam_id);
                    marks.push(undo.len());
                    for p in ir.param_slice(lam.params_start, lam.params_len) {
                        let key = (p.name, p.origin);
                        if bound.insert(key) {
                            undo.push(key);
                        }
                    }
                    stack.push(Task::ExitScope);
                    stack.push(Task::Expr(lam.body));
                }
                ExprNode::Lazy(inner) => {
                    stack.push(Task::Expr(inner));
                }
                _ => {}
            },
        }
    }
}

#[cfg(feature = "modules")]
fn collect_pat_bound_ir(ir: &IrArena, root: PatId, out: &mut Vec<(StrId, SymbolOrigin)>) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        match ir.pat(id) {
            PatNode::Var(name, origin) => out.push((name, origin)),
            PatNode::Cons(a, b) => {
                stack.push(b);
                stack.push(a);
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
