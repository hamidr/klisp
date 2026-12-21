use super::TypeError;
use crate::ast::Pos;
use crate::ir::{IrArena, PatId, PatNode};
use crate::types::{NameId, TypeArena, TypeId, TypeNode};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

fn unwrap_as(ir: &IrArena, mut p: PatId) -> PatId {
    while let PatNode::As(_, _, inner) = ir.pat(p) {
        p = inner;
    }
    p
}

#[derive(Clone, Copy)]
enum PatView {
    Wild,
    Pat(PatId),
    VariantWild { tag: NameId, has_payload: bool },
}

impl PatView {
    fn is_wild(self, ir: &IrArena) -> bool {
        match self {
            PatView::Wild => true,
            PatView::Pat(p) => {
                matches!(
                    ir.pat(unwrap_as(ir, p)),
                    PatNode::Wild | PatNode::Var(_, _) | PatNode::Unit
                )
            }
            PatView::VariantWild { .. } => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Ctor {
    Int(i64),
    Bool(bool),
    Text(Arc<str>),
    Char(char),
    EmptyList,
    Cons,
    Nil,
    Some,
    Ok,
    Err,
    Tuple(usize),
    Record(Vec<Arc<str>>),
    Variant { tag: Arc<str>, has_payload: bool },
}

impl Ctor {
    fn arity(&self) -> usize {
        match self {
            Ctor::Int(_)
            | Ctor::Bool(_)
            | Ctor::Text(_)
            | Ctor::Char(_)
            | Ctor::EmptyList
            | Ctor::Nil => 0,
            Ctor::Some | Ctor::Ok | Ctor::Err => 1,
            Ctor::Cons => 2,
            Ctor::Tuple(n) => *n,
            Ctor::Record(keys) => keys.len(),
            Ctor::Variant { has_payload, .. } => usize::from(*has_payload),
        }
    }
}

pub(super) fn pat_contains_variant_ir(ir: &IrArena, root: PatId) -> bool {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        match ir.pat(id) {
            PatNode::Variant { .. } => return true,
            PatNode::Cons(h, t) => {
                stack.push(t);
                stack.push(h);
            }
            PatNode::Some(inner)
            | PatNode::Ok(inner)
            | PatNode::Err(inner)
            | PatNode::As(_, _, inner) => stack.push(inner),
            PatNode::Tuple { start, len } | PatNode::Or { start, len } => {
                for &p in ir.pat_slice(start, len) {
                    stack.push(p);
                }
            }
            PatNode::Record { start, len } => {
                for &(_, p) in ir.pat_field_slice(start, len) {
                    stack.push(p);
                }
            }
            _ => {}
        }
    }
    false
}

fn collect_record_keys(ir: &IrArena, matrix: &[Vec<PatView>], row: &[PatView]) -> Vec<Arc<str>> {
    let mut keys = BTreeSet::new();
    let mut add = |pv: PatView| {
        if let PatView::Pat(p) = pv {
            if let PatNode::Record { start, len } = ir.pat(unwrap_as(ir, p)) {
                for &(k, _) in ir.pat_field_slice(start, len) {
                    keys.insert(ir.str_arc(k));
                }
            }
        }
    };
    for r in matrix {
        add(r[0]);
    }
    add(row[0]);
    keys.into_iter().collect()
}

fn ctor_of(ir: &IrArena, arena: &TypeArena, pv: PatView, record_keys: &[Arc<str>]) -> Option<Ctor> {
    match pv {
        PatView::Wild => None,
        PatView::VariantWild { tag, has_payload } => Some(Ctor::Variant {
            tag: arena.name_arc(tag),
            has_payload,
        }),
        PatView::Pat(p) => match ir.pat(unwrap_as(ir, p)) {
            PatNode::Wild | PatNode::Var(_, _) | PatNode::Unit => None,
            PatNode::Int(n) => Some(Ctor::Int(n)),
            PatNode::Bool(b) => Some(Ctor::Bool(b)),
            PatNode::Text(s) => Some(Ctor::Text(ir.str_arc(s))),
            PatNode::Char(c) => Some(Ctor::Char(c)),
            PatNode::EmptyList => Some(Ctor::EmptyList),
            PatNode::Cons(..) => Some(Ctor::Cons),
            PatNode::Nil => Some(Ctor::Nil),
            PatNode::Some(_) => Some(Ctor::Some),
            PatNode::Ok(_) => Some(Ctor::Ok),
            PatNode::Err(_) => Some(Ctor::Err),
            PatNode::Tuple { len, .. } => Some(Ctor::Tuple(len as usize)),
            PatNode::Record { .. } => Some(Ctor::Record(record_keys.to_vec())),
            PatNode::Variant { tag, payload, .. } => Some(Ctor::Variant {
                tag: ir.str_arc(tag),
                has_payload: payload.is_some(),
            }),
            PatNode::As(_, _, _) => unreachable!("unwrapped by unwrap_as"),
            PatNode::Or { .. } => unreachable!("or-patterns are expanded before specialization"),
        },
    }
}

fn complete_ctors(
    arena: &TypeArena,
    opaque_inners: &BTreeMap<NameId, TypeId>,
    ty: TypeId,
    record_keys: &[Arc<str>],
) -> Option<Vec<Ctor>> {
    match arena.node(ty) {
        TypeNode::Bool => Some(vec![Ctor::Bool(true), Ctor::Bool(false)]),
        TypeNode::Option(_) => Some(vec![Ctor::Nil, Ctor::Some]),
        TypeNode::Result(_, _) => Some(vec![Ctor::Ok, Ctor::Err]),
        TypeNode::List(_) => Some(vec![Ctor::EmptyList, Ctor::Cons]),
        TypeNode::Tuple { len, .. } => Some(vec![Ctor::Tuple(len as usize)]),
        TypeNode::Record { .. } => Some(vec![Ctor::Record(record_keys.to_vec())]),
        TypeNode::Enum { start, len, .. } => Some(
            arena
                .variant_slice(start, len)
                .iter()
                .map(|&(tag, payload)| Ctor::Variant {
                    tag: arena.name_arc(tag),
                    has_payload: payload != u32::MAX,
                })
                .collect(),
        ),
        TypeNode::Opaque(name) if opaque_inners.contains_key(&name) => Some(vec![Ctor::Variant {
            tag: arena.name_arc(name),
            has_payload: true,
        }]),
        _ => None,
    }
}

fn ctor_sub_tys(
    arena: &TypeArena,
    opaque_inners: &BTreeMap<NameId, TypeId>,
    ctor: &Ctor,
    col_ty: TypeId,
) -> Vec<TypeId> {
    match ctor {
        Ctor::Int(_)
        | Ctor::Bool(_)
        | Ctor::Text(_)
        | Ctor::Char(_)
        | Ctor::EmptyList
        | Ctor::Nil => Vec::new(),
        Ctor::Cons => match arena.node(col_ty) {
            TypeNode::List(elem) => vec![elem, col_ty],
            _ => vec![TypeId::UNIT, TypeId::UNIT],
        },
        Ctor::Some => match arena.node(col_ty) {
            TypeNode::Option(inner) => vec![inner],
            _ => vec![TypeId::UNIT],
        },
        Ctor::Ok => match arena.node(col_ty) {
            TypeNode::Result(ok, _) => vec![ok],
            _ => vec![TypeId::UNIT],
        },
        Ctor::Err => match arena.node(col_ty) {
            TypeNode::Result(_, err) => vec![err],
            _ => vec![TypeId::UNIT],
        },
        Ctor::Tuple(n) => match arena.node(col_ty) {
            TypeNode::Tuple { start, len } if len as usize == *n => {
                arena.type_slice(start, len).to_vec()
            }
            _ => vec![TypeId::UNIT; *n],
        },
        Ctor::Record(keys) => match arena.node(col_ty) {
            TypeNode::Record { start, len, .. } => {
                let fields = arena.field_slice(start, len);
                keys.iter()
                    .map(|k| {
                        fields
                            .iter()
                            .find(|&&(fk, _)| arena.name(fk) == k.as_ref())
                            .map_or(TypeId::UNIT, |&(_, fv)| fv)
                    })
                    .collect()
            }
            _ => vec![TypeId::UNIT; keys.len()],
        },
        Ctor::Variant { tag, has_payload } => {
            if !*has_payload {
                Vec::new()
            } else if let TypeNode::Enum { start, len, .. } = arena.node(col_ty) {
                let payload = arena
                    .variant_slice(start, len)
                    .iter()
                    .find(|&&(vt, _)| arena.name(vt) == tag.as_ref())
                    .and_then(|&(_, p)| (p != u32::MAX).then_some(TypeId(p)))
                    .unwrap_or(TypeId::UNIT);
                vec![payload]
            } else if let TypeNode::Opaque(name) = arena.node(col_ty) {
                vec![opaque_inners.get(&name).copied().unwrap_or(TypeId::UNIT)]
            } else {
                vec![TypeId::UNIT]
            }
        }
    }
}

fn specialize_row(
    ir: &IrArena,
    arena: &TypeArena,
    row: &[PatView],
    ctor: &Ctor,
) -> Option<Vec<PatView>> {
    let tail = &row[1..];
    match row[0] {
        pv if pv.is_wild(ir) => {
            let mut out = Vec::with_capacity(ctor.arity() + tail.len());
            out.extend(std::iter::repeat_n(PatView::Wild, ctor.arity()));
            out.extend_from_slice(tail);
            Some(out)
        }
        PatView::VariantWild { tag, has_payload } => match ctor {
            Ctor::Variant {
                tag: ct,
                has_payload: chp,
            } if ct.as_ref() == arena.name(tag) && *chp == has_payload => {
                let mut out = Vec::with_capacity(usize::from(has_payload) + tail.len());
                if has_payload {
                    out.push(PatView::Wild);
                }
                out.extend_from_slice(tail);
                Some(out)
            }
            _ => None,
        },
        PatView::Pat(p) => match (ir.pat(unwrap_as(ir, p)), ctor) {
            (PatNode::Int(a), Ctor::Int(b)) if a == *b => Some(tail.to_vec()),
            (PatNode::Bool(a), Ctor::Bool(b)) if a == *b => Some(tail.to_vec()),
            (PatNode::Text(a), Ctor::Text(b)) if ir.str(a) == b.as_ref() => Some(tail.to_vec()),
            (PatNode::Char(a), Ctor::Char(b)) if a == *b => Some(tail.to_vec()),
            (PatNode::EmptyList, Ctor::EmptyList) => Some(tail.to_vec()),
            (PatNode::Cons(h, t), Ctor::Cons) => {
                let mut out = Vec::with_capacity(2 + tail.len());
                out.push(PatView::Pat(h));
                out.push(PatView::Pat(t));
                out.extend_from_slice(tail);
                Some(out)
            }
            (PatNode::Nil, Ctor::Nil) => Some(tail.to_vec()),
            (PatNode::Some(inner), Ctor::Some)
            | (PatNode::Ok(inner), Ctor::Ok)
            | (PatNode::Err(inner), Ctor::Err) => {
                let mut out = Vec::with_capacity(1 + tail.len());
                out.push(PatView::Pat(inner));
                out.extend_from_slice(tail);
                Some(out)
            }
            (PatNode::Tuple { start, len }, Ctor::Tuple(n)) if len as usize == *n => {
                let mut out = Vec::with_capacity(*n + tail.len());
                out.extend(
                    ir.pat_slice(start, len)
                        .iter()
                        .map(|&sub| PatView::Pat(sub)),
                );
                out.extend_from_slice(tail);
                Some(out)
            }
            (PatNode::Record { start, len }, Ctor::Record(keys)) => {
                let fields = ir.pat_field_slice(start, len);
                let mut out = Vec::with_capacity(keys.len() + tail.len());
                for k in keys {
                    let sub = fields
                        .iter()
                        .find(|&&(fk, _)| ir.str(fk) == k.as_ref())
                        .map_or(PatView::Wild, |&(_, sp)| PatView::Pat(sp));
                    out.push(sub);
                }
                out.extend_from_slice(tail);
                Some(out)
            }
            (
                PatNode::Variant {
                    tag: pt, payload, ..
                },
                Ctor::Variant {
                    tag: ct,
                    has_payload,
                },
            ) if ir.str(pt) == ct.as_ref() => {
                let mut out = Vec::with_capacity(usize::from(*has_payload) + tail.len());
                if *has_payload {
                    out.push(payload.map_or(PatView::Wild, PatView::Pat));
                }
                out.extend_from_slice(tail);
                Some(out)
            }
            _ => None,
        },
        PatView::Wild => unreachable!("handled by is_wild"),
    }
}

const MAX_MATCH_MATRIX_STEPS: usize = 50_000;

type UsefulWork = (Vec<Vec<PatView>>, Vec<PatView>, Vec<TypeId>);

#[allow(clippy::too_many_arguments)]
fn push_specialized(
    ir: &IrArena,
    arena: &TypeArena,
    opaque_inners: &BTreeMap<NameId, TypeId>,
    matrix: &[Vec<PatView>],
    row: &[PatView],
    tys: &[TypeId],
    ctor: &Ctor,
    worklist: &mut Vec<UsefulWork>,
) {
    let Some(spec_row) = specialize_row(ir, arena, row, ctor) else {
        return;
    };
    let spec_matrix: Vec<Vec<PatView>> = matrix
        .iter()
        .filter_map(|r| specialize_row(ir, arena, r, ctor))
        .collect();
    let mut spec_tys = ctor_sub_tys(arena, opaque_inners, ctor, tys[0]);
    spec_tys.extend_from_slice(&tys[1..]);
    worklist.push((spec_matrix, spec_row, spec_tys));
}

#[allow(clippy::too_many_arguments)]
fn is_useful_ir(
    ir: &IrArena,
    arena: &TypeArena,
    opaque_inners: &BTreeMap<NameId, TypeId>,
    init_matrix: &[Vec<PatView>],
    init_row: &[PatView],
    init_tys: &[TypeId],
    steps: &mut usize,
    pos: Pos,
) -> Result<bool, TypeError> {
    let mut worklist = vec![(init_matrix.to_vec(), init_row.to_vec(), init_tys.to_vec())];
    while let Some((matrix, row, tys)) = worklist.pop() {
        if *steps >= MAX_MATCH_MATRIX_STEPS {
            return Err(TypeError {
                msg: "match exhaustiveness check exceeded complexity limit: simplify patterns or add a `_` arm"
                    .to_string(),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
        *steps += 1;
        if tys.is_empty() {
            if matrix.is_empty() {
                return Ok(true);
            }
            continue;
        }
        if matrix.is_empty() {
            return Ok(true);
        }
        let record_keys = collect_record_keys(ir, &matrix, &row);
        if let Some(ctor) = ctor_of(ir, arena, row[0], &record_keys) {
            push_specialized(
                ir,
                arena,
                opaque_inners,
                &matrix,
                &row,
                &tys,
                &ctor,
                &mut worklist,
            );
            continue;
        }
        let mut present = BTreeSet::new();
        for r in &matrix {
            if let Some(c) = ctor_of(ir, arena, r[0], &record_keys) {
                present.insert(c);
            }
        }
        if present.is_empty() {
            let next_matrix: Vec<Vec<PatView>> = matrix.iter().map(|r| r[1..].to_vec()).collect();
            worklist.push((next_matrix, row[1..].to_vec(), tys[1..].to_vec()));
            continue;
        }
        if let Some(complete) = complete_ctors(arena, opaque_inners, tys[0], &record_keys) {
            if complete.iter().all(|c| present.contains(c)) {
                for c in complete.iter().rev() {
                    push_specialized(
                        ir,
                        arena,
                        opaque_inners,
                        &matrix,
                        &row,
                        &tys,
                        c,
                        &mut worklist,
                    );
                }
                continue;
            }
        }
        let default_matrix: Vec<Vec<PatView>> = matrix
            .iter()
            .filter(|r| r[0].is_wild(ir))
            .map(|r| r[1..].to_vec())
            .collect();
        worklist.push((default_matrix, row[1..].to_vec(), tys[1..].to_vec()));
    }
    Ok(false)
}

pub(super) fn check_match_arms_ir(
    ir: &IrArena,
    arena: &TypeArena,
    opaque_inners: &BTreeMap<NameId, TypeId>,
    arms_start: u32,
    arms_len: u32,
    scrutinee_ty: TypeId,
    match_pos: Pos,
) -> Result<(), TypeError> {
    let arms = ir.match_arm_slice(arms_start, arms_len);
    let tys = [scrutinee_ty];
    let mut steps = 0usize;
    let mut prev_matrix: Vec<Vec<PatView>> = Vec::with_capacity(arms.len());
    for arm in arms {
        let pat = arm.pat;
        let pat_pos = ir.pat_pos(pat);
        if pat_contains_variant_ir(ir, pat) {
            let useful = if let PatNode::Or { start, len } = ir.pat(pat) {
                let mut any = false;
                for &sub in ir.pat_slice(start, len) {
                    if is_useful_ir(
                        ir,
                        arena,
                        opaque_inners,
                        &prev_matrix,
                        &[PatView::Pat(sub)],
                        &tys,
                        &mut steps,
                        pat_pos,
                    )? {
                        any = true;
                        break;
                    }
                }
                any
            } else {
                is_useful_ir(
                    ir,
                    arena,
                    opaque_inners,
                    &prev_matrix,
                    &[PatView::Pat(pat)],
                    &tys,
                    &mut steps,
                    pat_pos,
                )?
            };
            if !useful {
                let msg = match ir.pat(pat) {
                    PatNode::Variant { enum_id, tag, .. } => {
                        let enum_name = ir.str(ir.enum_def(enum_id).name);
                        let tag_name = ir.str(tag);
                        format!(
                            "unreachable match arm: variant `{enum_name}/{tag_name}` is already covered by previous arms"
                        )
                    }
                    _ => "unreachable match arm: pattern is already covered by previous arms"
                        .to_string(),
                };
                return Err(TypeError {
                    msg,
                    pos: pat_pos,
                    def_idx: None,
                    kind: crate::diag::DiagnosticKind::Type,
                });
            }
        }
        if arm.guard.is_none() {
            if let PatNode::Or { start, len } = ir.pat(pat) {
                for &sub in ir.pat_slice(start, len) {
                    prev_matrix.push(vec![PatView::Pat(sub)]);
                }
            } else {
                prev_matrix.push(vec![PatView::Pat(pat)]);
            }
        }
    }
    if is_useful_ir(
        ir,
        arena,
        opaque_inners,
        &prev_matrix,
        &[PatView::Wild],
        &tys,
        &mut steps,
        match_pos,
    )? {
        if let TypeNode::Enum { name, start, len } = arena.node(scrutinee_ty) {
            let enum_name = arena.name(name);
            let mut missing = Vec::new();
            for &(tag, payload) in arena.variant_slice(start, len) {
                if is_useful_ir(
                    ir,
                    arena,
                    opaque_inners,
                    &prev_matrix,
                    &[PatView::VariantWild {
                        tag,
                        has_payload: payload != u32::MAX,
                    }],
                    &tys,
                    &mut steps,
                    match_pos,
                )? {
                    missing.push(format!("`{enum_name}/{}`", arena.name(tag)));
                }
            }
            let msg = if missing.is_empty() {
                format!("match is not exhaustive on `{enum_name}`: add a `_` arm")
            } else {
                format!(
                    "match is not exhaustive on `{enum_name}`: missing {} (or add a `_` arm)",
                    missing.join(", ")
                )
            };
            return Err(TypeError {
                msg,
                pos: match_pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
        return Err(TypeError {
            msg: "match is not exhaustive: add a `_` arm".to_string(),
            pos: match_pos,
            def_idx: None,
            kind: crate::diag::DiagnosticKind::Type,
        });
    }
    Ok(())
}

pub(super) fn is_exhaustive_on_ir(
    ir: &IrArena,
    arena: &TypeArena,
    opaque_inners: &BTreeMap<NameId, TypeId>,
    ty: TypeId,
    pats: &[PatId],
    pos: Pos,
) -> Result<bool, TypeError> {
    let tys = [ty];
    let mut matrix: Vec<Vec<PatView>> = Vec::with_capacity(pats.len());
    for &p in pats {
        if let PatNode::Or { start, len } = ir.pat(p) {
            for &sub in ir.pat_slice(start, len) {
                matrix.push(vec![PatView::Pat(sub)]);
            }
        } else {
            matrix.push(vec![PatView::Pat(p)]);
        }
    }
    let mut steps = 0usize;
    Ok(!is_useful_ir(
        ir,
        arena,
        opaque_inners,
        &matrix,
        &[PatView::Wild],
        &tys,
        &mut steps,
        pos,
    )?)
}

fn single_pat_needs_type_check_ir(ir: &IrArena, pat: PatId) -> bool {
    matches!(
        ir.pat(unwrap_as(ir, pat)),
        PatNode::Var(_, _)
            | PatNode::Nil
            | PatNode::Some(_)
            | PatNode::Ok(_)
            | PatNode::Err(_)
            | PatNode::EmptyList
            | PatNode::Cons(_, _)
            | PatNode::Tuple { .. }
            | PatNode::Record { .. }
    )
}

pub(super) fn pat_needs_type_check_ir(ir: &IrArena, pat: PatId) -> bool {
    if let PatNode::Or { start, len } = ir.pat(pat) {
        return ir
            .pat_slice(start, len)
            .iter()
            .any(|&sub| single_pat_needs_type_check_ir(ir, sub));
    }
    single_pat_needs_type_check_ir(ir, pat)
}

pub(super) fn pat_binds_vars_ir(ir: &IrArena, root: PatId) -> bool {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        match ir.pat(id) {
            PatNode::Var(_, _) | PatNode::As(_, _, _) => return true,
            PatNode::Some(inner) | PatNode::Ok(inner) | PatNode::Err(inner) => stack.push(inner),
            PatNode::Cons(h, t) => {
                stack.push(t);
                stack.push(h);
            }
            PatNode::Tuple { start, len } | PatNode::Or { start, len } => {
                for &p in ir.pat_slice(start, len) {
                    stack.push(p);
                }
            }
            PatNode::Record { start, len } => {
                for &(_, p) in ir.pat_field_slice(start, len) {
                    stack.push(p);
                }
            }
            PatNode::Variant {
                payload: Some(inner),
                ..
            } => stack.push(inner),
            _ => {}
        }
    }
    false
}

pub(super) fn type_matches_fail_shape_id(
    arena: &TypeArena,
    pat_ty: TypeId,
    fail_ty: TypeId,
) -> bool {
    let mut stack = vec![(pat_ty, fail_ty)];
    let mut visited: BTreeSet<(TypeId, TypeId)> = BTreeSet::new();
    while let Some((p, f)) = stack.pop() {
        if !visited.insert((p, f)) {
            continue;
        }
        match (arena.node(p), arena.node(f)) {
            (TypeNode::Var(_), _) => {}
            (TypeNode::Option(a), TypeNode::Option(b)) | (TypeNode::List(a), TypeNode::List(b)) => {
                stack.push((a, b));
            }
            (TypeNode::Result(ok1, err1), TypeNode::Result(ok2, err2)) => {
                stack.push((err1, err2));
                stack.push((ok1, ok2));
            }
            (TypeNode::Tuple { start: s1, len: l1 }, TypeNode::Tuple { start: s2, len: l2 }) => {
                if l1 != l2 {
                    return false;
                }
                for (&x, &y) in arena
                    .type_slice(s1, l1)
                    .iter()
                    .zip(arena.type_slice(s2, l2))
                {
                    stack.push((x, y));
                }
            }
            (
                TypeNode::Record {
                    start: s1,
                    len: l1,
                    tail: t1,
                },
                TypeNode::Record {
                    start: s2,
                    len: l2,
                    tail: u32::MAX,
                },
            ) => {
                if t1 == u32::MAX && l1 != l2 {
                    return false;
                }
                let f1 = arena.field_slice(s1, l1);
                let f2 = arena.field_slice(s2, l2);
                for &(k1, v1) in f1 {
                    let Some(&(_, v2)) = f2.iter().find(|&&(k2, _)| k2 == k1) else {
                        return false;
                    };
                    stack.push((v1, v2));
                }
            }
            _ => {
                if !arena.types_structurally_eq(p, f) {
                    return false;
                }
            }
        }
    }
    true
}
