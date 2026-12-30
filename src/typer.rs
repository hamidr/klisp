use crate::ast::Pos;
use crate::builtins::Builtin;
#[cfg(feature = "modules")]
use crate::ir::DefSigIr;
use crate::ir::{
    format_hint_ir, resolve_enum_into_arena, resolve_hint_into_arena, ExprId, ExprNode, HintId,
    IrArena, LambdaId, PatId, PatNode, StrId,
};
use crate::lower::TypeAliases;
use crate::syntax::SymbolOrigin;
use crate::types::{
    ArenaEffectRow, ArenaFailEffect, EffectOrigin, EffectRowId, Infer, NameId, TypeArena, TypeId,
    TypeNode, UnifyError,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

mod exhaustiveness;
mod module_scc;
mod predicates;

use exhaustiveness::{
    check_match_arms_ir, is_exhaustive_on_ir, pat_binds_vars_ir, pat_needs_type_check_ir,
    type_matches_fail_shape_id,
};
use module_scc::resolve_inline_hint_ir;
#[cfg(feature = "modules")]
use module_scc::{scc_order_ir, sig_to_rigid_ir, sig_to_scheme_ir, SigSchemeBuild};
use predicates::{
    check_any_command_value_type_id, check_boundary_record_type_id, validate_command_sigs,
};
use predicates::{clojure_hint, is_equatable_id, is_equatable_open_id};

pub(crate) type RecoverPatTypes = BTreeMap<PatId, crate::signature::BoundaryType>;
pub(crate) type EffectfulLambdas = BTreeSet<LambdaId>;
pub(crate) type ExprDynSchemas = BTreeMap<ExprId, u32>;

fn intern_decode_error_type(arena: &mut TypeArena) -> TypeId {
    let expected = arena.intern_name("expected");
    let found = arena.intern_name("found");
    let path = arena.intern_name("path");
    let list_text = arena.intern_list(TypeId::TEXT);
    arena.intern_record_sorted(
        &[
            (expected, TypeId::TEXT),
            (found, TypeId::TEXT),
            (path, list_text),
        ],
        None,
    )
}

#[derive(Debug)]
pub(crate) struct TypeError {
    pub(crate) msg: String,
    pub(crate) pos: Pos,
    #[cfg_attr(not(feature = "modules"), allow(dead_code))]
    pub(crate) def_idx: Option<usize>,
    pub(crate) kind: crate::diag::DiagnosticKind,
}

impl TypeError {
    #[cfg(feature = "modules")]
    fn with_def_if_none(mut self, idx: usize) -> Self {
        if self.def_idx.is_none() {
            self.def_idx = Some(idx);
        }
        self
    }

    #[cfg(feature = "modules")]
    fn with_def_opt(mut self, idx: Option<usize>) -> Self {
        if self.def_idx.is_none() {
            self.def_idx = idx;
        }
        self
    }

    fn into_contract(mut self) -> Self {
        if self.kind == crate::diag::DiagnosticKind::Type {
            self.kind = crate::diag::DiagnosticKind::Contract;
        }
        self
    }
}

pub(crate) struct Inferred {
    pub(crate) arena: TypeArena,
    pub(crate) params: Vec<TypeId>,
    pub(crate) ret: TypeId,
    pub(crate) effects: EffectRowId,
    pub(crate) recover_pat_types: BTreeMap<PatId, crate::signature::BoundaryType>,
    pub(crate) effectful_lambdas: BTreeSet<LambdaId>,
    pub(crate) used_specialized_commands: Vec<String>,
    pub(crate) dyn_schemas: Vec<crate::decode::DynSchema>,
    pub(crate) expr_dyn_schemas: ExprDynSchemas,
    pub(crate) used_opaque_codecs: Vec<String>,
}

#[cfg(test)]
impl std::fmt::Debug for Inferred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inferred")
            .field("params", &self.params)
            .field("ret", &self.ret)
            .field("effects", &self.effects)
            .finish()
    }
}

#[cfg(feature = "modules")]
#[cfg_attr(test, derive(Debug))]
pub(crate) struct DefInferred {
    pub(crate) params: Vec<TypeId>,
    pub(crate) ret: TypeId,
    pub(crate) effects: EffectRowId,
}

#[cfg(feature = "modules")]
pub(crate) struct ModuleInferred {
    pub(crate) arena: TypeArena,
    pub(crate) defs: BTreeMap<Arc<str>, DefInferred>,
    pub(crate) recover_pat_types: BTreeMap<PatId, crate::signature::BoundaryType>,
    pub(crate) effectful_lambdas: BTreeSet<LambdaId>,
    pub(crate) used_specialized_commands: Vec<String>,
    pub(crate) dyn_schemas: Vec<crate::decode::DynSchema>,
    pub(crate) expr_dyn_schemas: ExprDynSchemas,
    pub(crate) used_opaque_codecs: Vec<String>,
}

#[cfg(all(test, feature = "modules"))]
impl std::fmt::Debug for ModuleInferred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModuleInferred")
            .field("defs", &self.defs)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Want {
    Num,
    Ord,
    Eq,
    Key(&'static str),
    BoundaryRecord,
    AnyCommandValue,
    Scalar,
    OptionalScalar,
}

#[derive(Clone, Copy, Debug)]
struct SchemeConstraint {
    ty: TypeId,
    want: Want,
}

#[derive(Clone, Debug)]
struct Scheme {
    quantified: BTreeSet<u32>,
    quantified_effects: BTreeSet<u32>,
    constraints: Vec<SchemeConstraint>,
    ty: TypeId,
}

impl Scheme {
    fn mono(ty: TypeId) -> Self {
        Scheme {
            quantified: BTreeSet::new(),
            quantified_effects: BTreeSet::new(),
            constraints: Vec::new(),
            ty,
        }
    }

    #[inline]
    fn is_mono(&self) -> bool {
        self.quantified.is_empty()
            && self.quantified_effects.is_empty()
            && self.constraints.is_empty()
    }
}

struct ClassConstraint {
    ty: TypeId,
    pos: Pos,
    want: Want,
    def_idx: Option<usize>,
}

#[derive(Clone, Copy)]
enum EnvSlot {
    Empty,
    Mono(TypeId),
    Poly(u32),
}

struct Env {
    slots: Vec<EnvSlot>,
    trail: Vec<(usize, EnvSlot)>,
    polys: Vec<Scheme>,
}

impl Env {
    fn new(str_count: usize) -> Self {
        Self {
            slots: vec![EnvSlot::Empty; str_count * 3],
            trail: Vec::new(),
            polys: Vec::new(),
        }
    }

    #[inline]
    fn slot_idx(name: StrId, origin: SymbolOrigin) -> usize {
        let o = match origin {
            SymbolOrigin::User => 0,
            SymbolOrigin::Module => 1,
            SymbolOrigin::Prelude => 2,
        };
        (name.0 as usize) * 3 + o
    }

    #[inline]
    fn mark(&self) -> usize {
        self.trail.len()
    }

    #[inline]
    fn bind_slot(&mut self, name: StrId, origin: SymbolOrigin, slot: EnvSlot) {
        let idx = Self::slot_idx(name, origin);
        if idx >= self.slots.len() {
            self.slots.resize(idx + 1, EnvSlot::Empty);
        }
        let prev = std::mem::replace(&mut self.slots[idx], slot);
        self.trail.push((idx, prev));
    }

    #[inline]
    fn bind_mono(&mut self, name: StrId, origin: SymbolOrigin, ty: TypeId) {
        self.bind_slot(name, origin, EnvSlot::Mono(ty));
    }

    #[inline]
    fn bind(&mut self, name: StrId, origin: SymbolOrigin, scheme: Scheme) {
        let slot = if scheme.is_mono() {
            EnvSlot::Mono(scheme.ty)
        } else {
            let pid = u32::try_from(self.polys.len()).expect("poly scheme overflow");
            self.polys.push(scheme);
            EnvSlot::Poly(pid)
        };
        self.bind_slot(name, origin, slot);
    }

    #[inline]
    fn get_slot(&self, name: StrId, origin: SymbolOrigin) -> EnvSlot {
        let idx = Self::slot_idx(name, origin);
        self.slots.get(idx).copied().unwrap_or(EnvSlot::Empty)
    }

    #[inline]
    fn contains(&self, name: StrId, origin: SymbolOrigin) -> bool {
        !matches!(self.get_slot(name, origin), EnvSlot::Empty)
    }

    #[inline]
    fn exit_scope(&mut self, mark: usize) {
        while self.trail.len() > mark {
            let (idx, prev) = self.trail.pop().expect("trail entry");
            self.slots[idx] = prev;
        }
    }
}

struct RecurTarget {
    param_types: Vec<TypeId>,
    is_fn: bool,
    used: bool,
}

#[cfg(feature = "modules")]
struct SigInst {
    callee: StrId,
    fmap: BTreeMap<u32, u32>,
    pos: Pos,
    def_idx: Option<usize>,
}

type WithSpecScope = BTreeMap<String, Vec<(Vec<TypeId>, TypeId, Pos)>>;

struct Checker<'a, 'b, 'g> {
    ir: &'a IrArena,
    aliases: &'a TypeAliases,
    infer: Infer,
    env: Env,
    self_name: &'a str,
    self_ty: TypeId,
    commands: &'a [crate::io::CommandSig],
    specialized_commands: &'a [crate::io::SpecializedCommand],
    used_specialized_commands: BTreeSet<String>,
    with_spec_scopes: Vec<WithSpecScope>,
    pipe_sources: &'a [crate::io::CommandSig],
    pure_fns: &'a [crate::io::CommandSig],
    externs: &'a [(String, crate::signature::Signature)],
    known_io_caps: BTreeSet<String>,
    opaque_codecs: BTreeSet<String>,
    codec_sites: Vec<(ExprId, TypeId, Pos, Option<usize>, &'static str)>,
    #[cfg(feature = "modules")]
    defs: BTreeMap<StrId, Scheme>,
    #[cfg(feature = "modules")]
    def_sources: &'a [Option<Arc<str>>],
    #[cfg(feature = "modules")]
    private_defs: BTreeMap<StrId, Arc<str>>,
    #[cfg(feature = "modules")]
    sig_insts: Vec<SigInst>,
    constraints: Vec<ClassConstraint>,
    recur_targets: Vec<RecurTarget>,
    cur_eff: EffectRowId,
    fn_try_used: Option<bool>,
    recover_pat_types: BTreeMap<PatId, crate::signature::BoundaryType>,
    lambda_effs: Vec<(LambdaId, EffectRowId)>,
    closed_alias_memo: BTreeMap<StrId, TypeId>,
    opaque_inners: BTreeMap<NameId, TypeId>,
    current_def: Option<usize>,
    budget: Option<&'b mut crate::budget::CompileBudgetGuard<'g>>,
}

struct CondState {
    clauses_start: u32,
    clauses_len: u32,
    default: ExprId,
    idx: u32,
    in_tail: bool,
    results: Vec<TypeId>,
    any_exit: bool,
}

struct LetState {
    binds_start: u32,
    binds_len: u32,
    body: ExprId,
    idx: u32,
    env_mark: usize,
    in_tail: bool,
}

struct LoopState {
    binds_start: u32,
    binds_len: u32,
    body: ExprId,
    idx: u32,
    env_mark: usize,
    bind_types: Vec<TypeId>,
    pos: Pos,
}

struct MatchState {
    scrutinee_ty: TypeId,
    arms_start: u32,
    arms_len: u32,
    idx: u32,
    result: Option<TypeId>,
    any_exit: bool,
    pos: Pos,
    in_tail: bool,
}

struct RecoverState {
    outer_eff: EffectRowId,
    expr_eff: ArenaEffectRow,
    single_closed_fail: bool,
    result_ty: TypeId,
    can_exit: bool,
    handler_eff: EffectRowId,
    arm_pats: Vec<(PatId, TypeId)>,
    arms_start: u32,
    arms_len: u32,
    idx: u32,
    pos: Pos,
    in_tail: bool,
}

enum WithOpTarget {
    Command(usize),
    Specialized(usize),
}

struct WithSpecializedEntry {
    name: String,
    op_pos: Pos,
    handler_pos: Pos,
    fn_ty: TypeId,
}

struct WithState {
    handlers_start: u32,
    handlers_len: u32,
    body: ExprId,
    idx: u32,
    pos: Pos,
    outer_eff: EffectRowId,
    handled_ops: BTreeSet<String>,
    handler_effs: Vec<(EffectRowId, Pos)>,
    specialized: Vec<WithSpecializedEntry>,
}

#[cfg(feature = "modules")]
struct LambdaSigCheck {
    sig_ret: TypeId,
    sig_eff: EffectRowId,
}

struct LambdaState {
    lam_id: LambdaId,
    env_mark: usize,
    params: Vec<TypeId>,
    prev_try: Option<bool>,
    prev_eff: EffectRowId,
    #[cfg(feature = "modules")]
    sig_check: Option<LambdaSigCheck>,
}

enum CallFinishKind {
    Normal {
        args_start: u32,
        args_len: u32,
        pos: Pos,
    },
    Specialized {
        fn_ty: TypeId,
        args_start: u32,
        args_len: u32,
        pos: Pos,
    },
    Str {
        args_start: u32,
        args_len: u32,
    },
    Pipe {
        builtin: Builtin,
        args_start: u32,
        args_len: u32,
        pos: Pos,
    },
}

enum ExprFrame {
    EnterExpr(ExprId, bool),
    IfAfterCond {
        cond_pos: Pos,
        then_br: ExprId,
        else_br: ExprId,
        in_tail: bool,
    },
    IfAfterThen {
        else_br: ExprId,
        in_tail: bool,
    },
    IfAfterElse {
        else_pos: Pos,
    },
    CondAfterTest(Box<CondState>, Pos),
    CondAfterResult(Box<CondState>),
    CondFinish(Box<CondState>),
    LetAfterLambdaBind {
        state: Box<LetState>,
        name: StrId,
        origin: SymbolOrigin,
        c_mark: usize,
    },
    LetAfterBind {
        state: Box<LetState>,
        pat: PatId,
        val_pos: Pos,
    },
    ExitEnv(usize),
    LoopAfterBind {
        state: Box<LoopState>,
        pat: PatId,
        val_pos: Pos,
    },
    LoopAfterBody {
        env_mark: usize,
        pos: Pos,
    },
    RecurFinish {
        args_start: u32,
        args_len: u32,
        expected: Vec<TypeId>,
    },
    MatchAfterScrutinee {
        arms_start: u32,
        arms_len: u32,
        pos: Pos,
        in_tail: bool,
    },
    MatchAfterGuard {
        state: Box<MatchState>,
        env_mark: usize,
        guard_pos: Pos,
        body: ExprId,
        body_pos: Pos,
    },
    MatchAfterArm {
        state: Box<MatchState>,
        env_mark: usize,
        body_pos: Pos,
    },
    FailAfter(Pos),
    FinallyAfterBody(ExprId),
    WithAfterHandler {
        state: Box<WithState>,
        target: WithOpTarget,
        op_pos: Pos,
        handler_pos: Pos,
    },
    WithAfterBody(Box<WithState>),
    FinallyAfterCleanup,
    TryAfter {
        inner_pos: Pos,
        pos: Pos,
    },
    DecodeAfter {
        expr_id: ExprId,
        target_ty: TypeId,
        arg_pos: Pos,
        pos: Pos,
    },
    EncodeAfter {
        expr_id: ExprId,
        pos: Pos,
    },
    RecoverAfterBody {
        outer_eff: EffectRowId,
        arms_start: u32,
        arms_len: u32,
        pos: Pos,
        in_tail: bool,
    },
    RecoverAfterArm {
        state: Box<RecoverState>,
        env_mark: usize,
        pat: PatId,
        pat_ty: TypeId,
        body_pos: Pos,
    },
    CallFinish(CallFinishKind),
    AssocFinish {
        args_start: u32,
        args_len: u32,
        k: TypeId,
        v: TypeId,
        map_ty: TypeId,
    },
    DissocFinish {
        args_start: u32,
        args_len: u32,
        k: TypeId,
        map_ty: TypeId,
    },
    MergeFinish {
        args_start: u32,
        args_len: u32,
        map_ty: TypeId,
    },
    ListFinish {
        elems_start: u32,
        elems_len: u32,
        is_set: bool,
        pos: Pos,
    },
    MapFinish {
        pairs_start: u32,
        pairs_len: u32,
        pos: Pos,
    },
    RecordFinish {
        fields_start: u32,
        fields_len: u32,
    },
    GetFieldFinish {
        rec_pos: Pos,
        field: StrId,
    },
    SetFieldsFinish {
        rec_pos: Pos,
        updates_start: u32,
        updates_len: u32,
    },
    UpdateFieldAfterRec {
        rec_pos: Pos,
        field: StrId,
        func: ExprId,
    },
    UpdateFieldAfterFunc {
        rec_ty: TypeId,
        field_ty: TypeId,
        func_pos: Pos,
    },
    TupleFinish {
        elems_len: u32,
    },
    VariantAfterPayload {
        enum_ty: TypeId,
        expected: TypeId,
        payload_pos: Pos,
    },
    LambdaAfterBody(Box<LambdaState>),
    LazyAfterBody {
        prev_eff: EffectRowId,
        prev_try: Option<bool>,
        prev_recur: Vec<RecurTarget>,
        pos: Pos,
    },
}

fn check_contract_arity(
    contract: &crate::contract::SignatureContract,
    arity: usize,
    pos: Pos,
) -> Result<(), TypeError> {
    check_contract_arity_inner(contract, arity, pos).map_err(TypeError::into_contract)
}

fn check_contract_arity_inner(
    contract: &crate::contract::SignatureContract,
    arity: usize,
    pos: Pos,
) -> Result<(), TypeError> {
    if let Some(constraint) = contract.arity() {
        match constraint {
            crate::contract::ArityConstraint::Exact(expected) if arity != expected => {
                return Err(TypeError {
                    msg: format!(
                        "contract requires exactly {expected} parameter(s), found {arity}"
                    ),
                    pos,
                    def_idx: None,
                    kind: crate::diag::DiagnosticKind::Type,
                });
            }
            crate::contract::ArityConstraint::AtLeast(min) if arity < min => {
                return Err(TypeError {
                    msg: format!("contract requires at least {min} parameter(s), found {arity}"),
                    pos,
                    def_idx: None,
                    kind: crate::diag::DiagnosticKind::Type,
                });
            }
            _ => {}
        }
    }
    for &idx in contract.params().keys() {
        if idx >= arity {
            return Err(TypeError {
                msg: format!(
                    "contract constrains parameter {idx}, but function only has {arity} parameter(s)"
                ),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
    }
    Ok(())
}

fn collect_known_io_caps(
    commands: &[crate::io::CommandSig],
    dialect_io_caps: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut known = dialect_io_caps.clone();
    for cmd in commands {
        for cap in &cmd.io_caps {
            known.insert(cap.clone());
        }
    }
    known
}

fn validate_known_sig_io_caps(
    ir: &IrArena,
    known_io_caps: &BTreeSet<String>,
) -> Result<(), TypeError> {
    for &(cap_id, cap_pos) in ir.sig_io_caps_all() {
        let cap_name = ir.str(cap_id);
        if !known_io_caps.contains(cap_name) {
            return Err(TypeError {
                msg: format!("unknown IO capability `{cap_name}` in effect row"),
                pos: cap_pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
    }
    Ok(())
}

fn check_contract_io(
    arena: &TypeArena,
    effects: EffectRowId,
    body_pos: Pos,
    policy: &crate::contract::IoPolicy,
    def_idx: Option<usize>,
) -> Result<(), TypeError> {
    let row = arena.effect_row(effects);
    match policy {
        crate::contract::IoPolicy::Allow => Ok(()),
        crate::contract::IoPolicy::Forbid if row.has_io() => {
            let origin = row
                .io_origin
                .as_ref()
                .or_else(|| row.io_cap_origins.values().next());
            let (msg, pos) = match origin {
                Some(origin) => (
                    format!("contract forbids `io` effect (via `{}`)", origin.call),
                    origin.pos,
                ),
                None => ("contract forbids `io` effect".to_string(), body_pos),
            };
            Err(TypeError {
                msg,
                pos,
                def_idx,
                kind: crate::diag::DiagnosticKind::Type,
            })
        }
        crate::contract::IoPolicy::Require if !row.has_io() => Err(TypeError {
            msg: "contract requires `io` effect".to_string(),
            pos: body_pos,
            def_idx,
            kind: crate::diag::DiagnosticKind::Type,
        }),
        crate::contract::IoPolicy::AllowedCapabilities(allowed) => {
            for cap in allowed {
                if !crate::io::is_valid_io_capability_name(cap) {
                    return Err(TypeError {
                        msg: format!("contract has invalid IO capability `{cap}`"),
                        pos: body_pos,
                        def_idx,
                        kind: crate::diag::DiagnosticKind::Type,
                    });
                }
            }
            if row.io_untagged {
                let (msg, pos) = match &row.io_origin {
                    Some(origin) => (
                        format!(
                            "contract forbids untagged `io` effect (via `{}`)",
                            origin.call
                        ),
                        origin.pos,
                    ),
                    None => (
                        "contract forbids untagged `io` effect".to_string(),
                        body_pos,
                    ),
                };
                return Err(TypeError {
                    msg,
                    pos,
                    def_idx,
                    kind: crate::diag::DiagnosticKind::Type,
                });
            }
            for cap in &row.io_caps {
                if !allowed.contains(cap) {
                    let origin = row.io_cap_origins.get(cap).or(row.io_origin.as_ref());
                    let (msg, pos) = match origin {
                        Some(origin) => (
                            format!(
                                "contract forbids IO capability `{cap}` (via `{}`)",
                                origin.call
                            ),
                            origin.pos,
                        ),
                        None => (format!("contract forbids IO capability `{cap}`"), body_pos),
                    };
                    return Err(TypeError {
                        msg,
                        pos,
                        def_idx,
                        kind: crate::diag::DiagnosticKind::Type,
                    });
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn fail_origin_pos(arena: &TypeArena, effects: EffectRowId, ty: TypeId, fallback: Pos) -> Pos {
    arena
        .effect_row(effects)
        .fails
        .iter()
        .find(|fe| arena.cmp_types_id(fe.ty, ty) == std::cmp::Ordering::Equal)
        .and_then(|fe| fe.origin.as_ref().map(|o| o.pos))
        .unwrap_or(fallback)
}

fn check_contract_fails(
    arena: &TypeArena,
    effects: EffectRowId,
    body_pos: Pos,
    policy: &crate::contract::FailPolicy,
    def_idx: Option<usize>,
) -> Result<(), TypeError> {
    if arena.effect_row(effects).fails.is_empty() {
        return Ok(());
    }
    match policy {
        crate::contract::FailPolicy::Allow => Ok(()),
        crate::contract::FailPolicy::Forbid => {
            let canonical = arena.canonical_fail_types_id(effects);
            let formatted: Vec<String> = canonical
                .iter()
                .map(|&ty| format!("fail {}", arena.render_type_for_diagnostic(ty)))
                .collect();
            let pos = canonical.first().map_or(body_pos, |&ty| {
                fail_origin_pos(arena, effects, ty, body_pos)
            });
            Err(TypeError {
                msg: format!(
                    "contract forbids unhandled failure effect(s): {}",
                    formatted.join(", ")
                ),
                pos,
                def_idx,
                kind: crate::diag::DiagnosticKind::Type,
            })
        }
        crate::contract::FailPolicy::Allowed(allowed) => {
            for ty in arena.canonical_fail_types_id(effects) {
                let is_allowed = crate::signature::boundary_type_for_recover_id(arena, None, ty)
                    .is_ok_and(|bt| allowed.contains(&bt));
                if !is_allowed {
                    let pos = fail_origin_pos(arena, effects, ty, body_pos);
                    return Err(TypeError {
                        msg: format!(
                            "contract does not allow unhandled failure effect `fail {}`",
                            arena.render_type_for_diagnostic(ty)
                        ),
                        pos,
                        def_idx,
                        kind: crate::diag::DiagnosticKind::Type,
                    });
                }
            }
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_contract_pipes(
    arena: &mut TypeArena,
    params: &[TypeId],
    ret: TypeId,
    ir: &IrArena,
    root: LambdaId,
    policy: crate::contract::PipePolicy,
    def_idx: Option<usize>,
) -> Result<(), TypeError> {
    if policy == crate::contract::PipePolicy::Allow {
        return Ok(());
    }
    let lam = ir.lambda(root);
    let ir_params = ir.param_slice(lam.params_start, lam.params_len);
    for (&ty, param) in params.iter().zip(ir_params) {
        if arena.contains_pipe_id(ty) {
            let param_name = ir.str(param.name);
            return Err(TypeError {
                msg: format!(
                    "contract forbids `pipe` in signature; parameter `{param_name}` has type {}",
                    arena.render_type_for_diagnostic(ty)
                ),
                pos: param.pos,
                def_idx,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
    }
    if arena.contains_pipe_id(ret) {
        return Err(TypeError {
            msg: format!(
                "contract forbids `pipe` in signature; return type is {}",
                arena.render_type_for_diagnostic(ret)
            ),
            pos: ir.expr_pos(lam.body),
            def_idx,
            kind: crate::diag::DiagnosticKind::Type,
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn check_contract_effects(
    arena: &mut TypeArena,
    params: &[TypeId],
    ret: TypeId,
    effects: EffectRowId,
    ir: &IrArena,
    root: LambdaId,
    policy: &crate::contract::EffectPolicy,
    def_idx: Option<usize>,
) -> Result<(), TypeError> {
    let body_pos = ir.expr_pos(ir.lambda(root).body);
    check_contract_io(arena, effects, body_pos, &policy.io, def_idx)
        .map_err(TypeError::into_contract)?;
    check_contract_fails(arena, effects, body_pos, &policy.fails, def_idx)
        .map_err(TypeError::into_contract)?;
    check_contract_pipes(arena, params, ret, ir, root, policy.pipes, def_idx)
        .map_err(TypeError::into_contract)
}

#[cfg(test)]
pub(crate) fn check_lambda(
    ir: &IrArena,
    aliases: &TypeAliases,
    name: &str,
    root: LambdaId,
    commands: &[crate::io::CommandSig],
    pipe_sources: &[crate::io::CommandSig],
    pure_fns: &[crate::io::CommandSig],
) -> Result<Inferred, TypeError> {
    let mut none = crate::budget::CompileBudgetGuard::new(None);
    let empty_caps = BTreeSet::new();
    let empty_codecs = BTreeSet::new();
    check_lambda_with_limits(
        ir,
        aliases,
        name,
        root,
        crate::types::TypeLimits::default(),
        &mut none,
        commands,
        &[],
        pipe_sources,
        pure_fns,
        &[],
        &empty_caps,
        &empty_codecs,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_lambda_with_limits(
    ir: &IrArena,
    aliases: &TypeAliases,
    name: &str,
    root: LambdaId,
    type_limits: crate::types::TypeLimits,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
    commands: &[crate::io::CommandSig],
    specialized_commands: &[crate::io::SpecializedCommand],
    pipe_sources: &[crate::io::CommandSig],
    pure_fns: &[crate::io::CommandSig],
    externs: &[(String, crate::signature::Signature)],
    dialect_io_caps: &BTreeSet<String>,
    opaque_codecs: &BTreeSet<String>,
    contract: Option<&crate::contract::SignatureContract>,
) -> Result<Inferred, TypeError> {
    let lam = ir.lambda(root);
    let root_pos = lam.pos;
    validate_command_sigs(commands, pipe_sources, pure_fns, aliases, root_pos)?;
    let known_io_caps = collect_known_io_caps(commands, dialect_io_caps);
    validate_known_sig_io_caps(aliases.ir(), &known_io_caps)?;
    if let Some(contract) = contract {
        check_contract_arity(contract, lam.params_len as usize, root_pos)?;
    }
    let mut c = Checker {
        ir,
        aliases,
        infer: Infer::with_max_nodes(type_limits.max_nodes),
        env: Env::new(ir.str_count()),
        self_name: name,
        self_ty: TypeId::INT,
        commands,
        specialized_commands,
        used_specialized_commands: BTreeSet::new(),
        with_spec_scopes: Vec::new(),
        pipe_sources,
        pure_fns,
        externs,
        known_io_caps,
        opaque_codecs: opaque_codecs.clone(),
        codec_sites: Vec::new(),
        #[cfg(feature = "modules")]
        defs: BTreeMap::new(),
        #[cfg(feature = "modules")]
        def_sources: &[],
        #[cfg(feature = "modules")]
        private_defs: BTreeMap::new(),
        #[cfg(feature = "modules")]
        sig_insts: Vec::new(),
        constraints: Vec::new(),
        recur_targets: Vec::new(),
        cur_eff: EffectRowId::PURE,
        fn_try_used: None,
        recover_pat_types: BTreeMap::new(),
        lambda_effs: Vec::new(),
        closed_alias_memo: BTreeMap::new(),
        opaque_inners: BTreeMap::new(),
        current_def: None,
        budget: Some(budget),
    };
    c.check_type_budget(root_pos)?;
    c.self_ty = c.infer.fresh_id();
    c.check_type_budget(root_pos)?;
    let pre_params = if let Some(contract) = contract {
        Some(c.build_contract_param_types(root, contract)?)
    } else {
        None
    };
    let ty = c.infer_lambda_with_params(root, pre_params)?;
    let self_ty = c.self_ty;
    c.expect(self_ty, ty, root_pos)?;
    if let Some(contract) = contract {
        if let Some(ret_constraint) = contract.ret() {
            let body_pos = ir.expr_pos(lam.body);
            let resolved_fn = c.infer.resolve_id(ty);
            if let TypeNode::Fn {
                start, args_len, ..
            } = c.infer.arena.node(resolved_fn)
            {
                let ret_ty = c.infer.arena.type_slice(start, args_len + 1)[args_len as usize];
                c.apply_return_constraint(ret_ty, ret_constraint, body_pos)?;
            }
        }
    }
    c.settle()?;
    c.check_type_budget(root_pos)?;
    let (dyn_schemas, expr_dyn_schemas, used_opaque_codecs) = c.resolve_codec_sites()?;
    let effectful_lambdas = c.resolve_effectful_sites();
    let resolved = c.infer.resolve_id(ty);
    match c.infer.arena.node(resolved) {
        TypeNode::Fn {
            start,
            args_len,
            eff,
        } => {
            let slice = c.infer.arena.type_slice(start, args_len + 1);
            let params = slice[..args_len as usize].to_vec();
            let ret = slice[args_len as usize];
            if let Some(contract) = contract {
                check_contract_effects(
                    &mut c.infer.arena,
                    &params,
                    ret,
                    eff,
                    ir,
                    root,
                    contract.effects(),
                    None,
                )?;
            }
            Ok(Inferred {
                arena: c.infer.arena,
                params,
                ret,
                effects: eff,
                recover_pat_types: c.recover_pat_types,
                effectful_lambdas,
                used_specialized_commands: c.used_specialized_commands.into_iter().collect(),
                dyn_schemas,
                expr_dyn_schemas,
                used_opaque_codecs,
            })
        }
        _ => Err(TypeError {
            msg: "declaration is not a function".to_string(),
            pos: root_pos,
            def_idx: None,
            kind: crate::diag::DiagnosticKind::Type,
        }),
    }
}

#[cfg(feature = "modules")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_module_defs_with_limits(
    ir: &IrArena,
    aliases: &TypeAliases,
    defs: &[(Arc<str>, LambdaId)],
    def_sources: &[Option<Arc<str>>],
    def_privates: &[bool],
    sigs: &BTreeMap<Arc<str>, DefSigIr>,
    type_limits: crate::types::TypeLimits,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
    commands: &[crate::io::CommandSig],
    specialized_commands: &[crate::io::SpecializedCommand],
    pipe_sources: &[crate::io::CommandSig],
    pure_fns: &[crate::io::CommandSig],
    externs: &[(String, crate::signature::Signature)],
    dialect_io_caps: &BTreeSet<String>,
    opaque_codecs: &BTreeSet<String>,
    target_contract: Option<(&str, &crate::contract::SignatureContract)>,
) -> Result<ModuleInferred, TypeError> {
    validate_command_sigs(
        commands,
        pipe_sources,
        pure_fns,
        aliases,
        defs.first()
            .map_or(Pos::default(), |(_, l)| ir.lambda(*l).pos),
    )?;
    let known_io_caps = collect_known_io_caps(commands, dialect_io_caps);
    validate_known_sig_io_caps(aliases.ir(), &known_io_caps)?;
    let target_def = target_contract.and_then(|(target_name, contract)| {
        defs.iter()
            .position(|(name, _)| name.as_ref() == target_name)
            .map(|idx| (idx, contract))
    });
    if let Some((target_idx, contract)) = target_def {
        let lam = ir.lambda(defs[target_idx].1);
        check_contract_arity(contract, lam.params_len as usize, lam.pos)
            .map_err(|e| e.with_def_if_none(target_idx))?;
    }
    let mut private_defs = BTreeMap::new();
    for (idx, (name, _)) in defs.iter().enumerate() {
        if def_privates.get(idx).copied().unwrap_or(false) {
            if let (Some(name_id), Some(Some(src))) = (ir.lookup_str(name), def_sources.get(idx)) {
                private_defs.insert(name_id, Arc::clone(src));
            }
        }
    }
    let sccs = scc_order_ir(ir, defs);
    let mut c = Checker {
        ir,
        aliases,
        infer: Infer::with_max_nodes(type_limits.max_nodes),
        env: Env::new(ir.str_count()),
        self_name: "",
        self_ty: TypeId::INT,
        commands,
        specialized_commands,
        used_specialized_commands: BTreeSet::new(),
        with_spec_scopes: Vec::new(),
        pipe_sources,
        pure_fns,
        externs,
        known_io_caps,
        opaque_codecs: opaque_codecs.clone(),
        codec_sites: Vec::new(),
        defs: BTreeMap::new(),
        def_sources,
        private_defs,
        sig_insts: Vec::new(),
        constraints: Vec::new(),
        recur_targets: Vec::new(),
        cur_eff: EffectRowId::PURE,
        fn_try_used: None,
        recover_pat_types: BTreeMap::new(),
        lambda_effs: Vec::new(),
        closed_alias_memo: BTreeMap::new(),
        opaque_inners: BTreeMap::new(),
        current_def: None,
        budget: Some(budget),
    };
    c.check_type_budget(
        defs.first()
            .map_or(Pos::default(), |(_, l)| ir.lambda(*l).pos),
    )?;
    let mut def_name_ids: Vec<Option<StrId>> = Vec::with_capacity(defs.len());
    for (name, _) in defs {
        def_name_ids.push(ir.lookup_str(name));
    }
    let mut sig_builds: BTreeMap<usize, SigSchemeBuild> = BTreeMap::new();
    for (idx, (name, lam_id)) in defs.iter().enumerate() {
        c.current_def = Some(idx);
        c.check_type_budget(ir.lambda(*lam_id).pos)?;
        if let Some(&defsig) = sigs.get(name) {
            let built = sig_to_scheme_ir(
                ir,
                aliases,
                &mut c.infer,
                defsig,
                &mut c.closed_alias_memo,
                &c.known_io_caps,
                c.budget.as_deref_mut().expect("module budget"),
            )
            .map_err(|d| TypeError {
                msg: d.message,
                pos: d.pos.unwrap_or_else(|| ir.lambda(*lam_id).pos),
                def_idx: Some(idx),
                kind: crate::diag::DiagnosticKind::Type,
            })?;
            c.check_type_budget(ir.lambda(*lam_id).pos)?;
            if let Some(name_id) = def_name_ids[idx] {
                c.defs.insert(name_id, built.scheme.clone());
            }
            sig_builds.insert(idx, built);
        }
    }
    c.current_def = None;
    let mut final_schemes: Vec<Option<Scheme>> = vec![None; defs.len()];
    for (idx, built) in &sig_builds {
        final_schemes[*idx] = Some(built.scheme.clone());
    }
    for group in sccs {
        let c_mark = c.constraints.len();
        c.sig_insts.clear();
        let mut group_tys = Vec::with_capacity(group.len());
        let mut rigid_row_maps: Vec<(StrId, BTreeMap<u32, u32>)> = Vec::new();
        for &idx in &group {
            if sig_builds.contains_key(&idx) {
                continue;
            }
            let tv = c.infer.fresh_id();
            if let Some(name_id) = def_name_ids[idx] {
                c.defs.insert(name_id, Scheme::mono(tv));
            }
            group_tys.push((idx, tv));
        }
        for &idx in &group {
            c.current_def = Some(idx);
            let (name, lam_id) = &defs[idx];
            if let Some(built) = sig_builds.get(&idx) {
                let defsig = sigs[name];
                let rigid = sig_to_rigid_ir(
                    ir,
                    aliases,
                    &mut c.infer,
                    defsig,
                    &mut c.closed_alias_memo,
                    &c.known_io_caps,
                    c.budget.as_deref_mut().expect("module budget"),
                )
                .map_err(|d| TypeError {
                    msg: d.message,
                    pos: d.pos.unwrap_or_else(|| ir.lambda(*lam_id).pos),
                    def_idx: Some(idx),
                    kind: crate::diag::DiagnosticKind::Type,
                })?;
                if !rigid.rigid_rows.is_empty() {
                    if let Some(name_id) = def_name_ids[idx] {
                        let mut row_map = BTreeMap::new();
                        for (rr, bv) in rigid
                            .rigid_rows
                            .into_iter()
                            .zip(built.row_vars.iter().copied())
                        {
                            row_map.insert(rr, bv);
                        }
                        rigid_row_maps.push((name_id, row_map));
                    }
                }
                let rigid_params = rigid.params.clone();
                let rigid_ret = rigid.ret;
                c.infer_lambda_with_sig(*lam_id, rigid.params, rigid.ret, rigid.effects)
                    .map_err(|e| e.with_def_if_none(idx))?;
                if let Some((target_idx, contract)) = target_def {
                    if idx == target_idx {
                        let lam = ir.lambda(*lam_id);
                        let ir_params = ir.param_slice(lam.params_start, lam.params_len);
                        for (p_idx, (&param_ty, p)) in
                            rigid_params.iter().zip(ir_params).enumerate()
                        {
                            if let Some(constraint) =
                                contract.param(p_idx).or_else(|| contract.all_params())
                            {
                                c.apply_param_constraint(param_ty, constraint, p.pos)
                                    .map_err(|e| e.with_def_if_none(idx))?;
                            }
                        }
                        if let Some(ret_constraint) = contract.ret() {
                            c.apply_return_constraint(
                                rigid_ret,
                                ret_constraint,
                                ir.expr_pos(lam.body),
                            )
                            .map_err(|e| e.with_def_if_none(idx))?;
                        }
                    }
                }
            } else {
                let tv = group_tys
                    .iter()
                    .find_map(|&(i, t)| (i == idx).then_some(t))
                    .expect("unannotated def in group_tys");
                let pre_params = match target_def {
                    Some((target_idx, contract)) if idx == target_idx => Some(
                        c.build_contract_param_types(*lam_id, contract)
                            .map_err(|e| e.with_def_if_none(idx))?,
                    ),
                    _ => None,
                };
                let ty = c
                    .infer_lambda_with_params(*lam_id, pre_params)
                    .map_err(|e| e.with_def_if_none(idx))?;
                c.expect(tv, ty, ir.lambda(*lam_id).pos)
                    .map_err(|e| e.with_def_if_none(idx))?;
                if let Some((target_idx, contract)) = target_def {
                    if idx == target_idx {
                        if let Some(ret_constraint) = contract.ret() {
                            let body_pos = ir.expr_pos(ir.lambda(*lam_id).body);
                            let resolved_fn = c.infer.resolve_id(ty);
                            if let TypeNode::Fn {
                                start, args_len, ..
                            } = c.infer.arena.node(resolved_fn)
                            {
                                let ret_ty = c.infer.arena.type_slice(start, args_len + 1)
                                    [args_len as usize];
                                c.apply_return_constraint(ret_ty, ret_constraint, body_pos)
                                    .map_err(|e| e.with_def_if_none(idx))?;
                            }
                        }
                    }
                }
            }
        }
        c.current_def = None;
        c.generalize_scc(
            defs,
            &def_name_ids,
            &group_tys,
            &rigid_row_maps,
            c_mark,
            &mut final_schemes,
        )?;
    }
    let effectful_lambdas = c.resolve_effectful_sites();
    let mut out = BTreeMap::new();
    for (idx, (name, lam_id)) in defs.iter().enumerate() {
        let lam_pos = ir.lambda(*lam_id).pos;
        let scheme = def_name_ids[idx]
            .and_then(|nid| c.defs.get(&nid))
            .or_else(|| final_schemes[idx].as_ref())
            .expect("def typed")
            .clone();
        let ty = c
            .instantiate_for_export(&scheme, lam_pos)
            .map_err(|e| e.with_def_if_none(idx))?;
        match c.infer.arena.node(ty) {
            TypeNode::Fn {
                start,
                args_len,
                eff,
            } => {
                let slice = c.infer.arena.type_slice(start, args_len + 1);
                let params = slice[..args_len as usize].to_vec();
                let ret = slice[args_len as usize];
                if let Some((target_idx, contract)) = target_def {
                    if idx == target_idx {
                        check_contract_effects(
                            &mut c.infer.arena,
                            &params,
                            ret,
                            eff,
                            ir,
                            *lam_id,
                            contract.effects(),
                            Some(idx),
                        )?;
                    }
                }
                out.insert(
                    Arc::clone(name),
                    DefInferred {
                        params,
                        ret,
                        effects: eff,
                    },
                );
            }
            _ => {
                return Err(TypeError {
                    msg: "declaration is not a function".to_string(),
                    pos: lam_pos,
                    def_idx: Some(idx),
                    kind: crate::diag::DiagnosticKind::Type,
                });
            }
        }
    }
    let (dyn_schemas, expr_dyn_schemas, used_opaque_codecs) = c.resolve_codec_sites()?;
    Ok(ModuleInferred {
        arena: c.infer.arena,
        defs: out,
        recover_pat_types: c.recover_pat_types,
        effectful_lambdas,
        used_specialized_commands: c.used_specialized_commands.into_iter().collect(),
        dyn_schemas,
        expr_dyn_schemas,
        used_opaque_codecs,
    })
}

impl Checker<'_, '_, '_> {
    fn resolve_codec_sites(
        &mut self,
    ) -> Result<(Vec<crate::decode::DynSchema>, ExprDynSchemas, Vec<String>), TypeError> {
        let mut schemas: Vec<crate::decode::DynSchema> = Vec::new();
        let mut expr_schemas: ExprDynSchemas = BTreeMap::new();
        let mut used_codecs: BTreeSet<String> = BTreeSet::new();
        let sites = std::mem::take(&mut self.codec_sites);
        for (expr_id, raw_ty, pos, def_idx, form) in sites {
            let resolved = self.infer.resolve_id(raw_ty);
            let schema = crate::decode::DynSchema::from_type_id(
                &self.infer.arena,
                self.aliases,
                resolved,
                &self.opaque_codecs,
                form,
            )
            .map_err(|msg| TypeError {
                msg,
                pos,
                def_idx,
                kind: crate::diag::DiagnosticKind::Type,
            })?;
            schema.collect_opaque_codecs(&mut used_codecs);
            let idx = if let Some(pos_idx) = schemas.iter().position(|s| s == &schema) {
                u32::try_from(pos_idx).expect("dyn schema index overflow")
            } else {
                let new_idx = u32::try_from(schemas.len()).expect("dyn schema index overflow");
                schemas.push(schema);
                new_idx
            };
            expr_schemas.insert(expr_id, idx);
        }
        Ok((schemas, expr_schemas, used_codecs.into_iter().collect()))
    }
    fn type_budget_err(&self, pos: Pos) -> TypeError {
        let limit = self
            .infer
            .arena
            .max_nodes()
            .unwrap_or(crate::types::DEFAULT_MAX_TYPE_NODES);
        TypeError {
            msg: format!("declaration exceeds maximum type nodes ({limit})"),
            pos,
            def_idx: self.current_def,
            kind: crate::diag::DiagnosticKind::Limit,
        }
    }

    fn compile_budget_err(&self, pos: Pos) -> TypeError {
        TypeError {
            msg: "declaration exceeds compile memory budget".to_string(),
            pos,
            def_idx: self.current_def,
            kind: crate::diag::DiagnosticKind::Limit,
        }
    }

    fn check_type_budget(&mut self, pos: Pos) -> Result<(), TypeError> {
        if self.infer.arena.exceeds_max_nodes() {
            return Err(self.type_budget_err(pos));
        }
        if let Some(budget) = self.budget.as_deref_mut() {
            if self.infer.arena.charge_budget(budget).is_err() {
                return Err(self.compile_budget_err(pos));
            }
        }
        Ok(())
    }

    fn expect(&mut self, expected: TypeId, found: TypeId, pos: Pos) -> Result<(), TypeError> {
        let res = if let Some(budget) = self.budget.as_deref_mut() {
            self.infer.unify_id_with_budget(expected, found, budget)
        } else {
            self.infer.unify_id(expected, found)
        };
        match res {
            Ok(()) => self.check_type_budget(pos),
            Err(UnifyError::TypeBudgetExceeded) => Err(self.type_budget_err(pos)),
            Err(UnifyError::CompileBudgetExceeded) => Err(self.compile_budget_err(pos)),
            Err(UnifyError::MissingField { field, record }) => Err(TypeError {
                msg: format!("record {record} is missing field `:{field}`"),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            }),
            Err(UnifyError::CyclicRow) => {
                let re = self.infer.resolve_id(expected);
                let rf = self.infer.resolve_id(found);
                Err(TypeError {
                    msg: format!(
                        "cyclic record row type between {} and {}",
                        self.infer.arena.render_type_for_diagnostic(re),
                        self.infer.arena.render_type_for_diagnostic(rf)
                    ),
                    pos,
                    def_idx: None,
                    kind: crate::diag::DiagnosticKind::Type,
                })
            }
            Err(UnifyError::EffectMismatch { effect, origin }) => {
                Err(Self::format_effect_mismatch(effect, origin, pos))
            }
            Err(UnifyError::Mismatch) => {
                let re = self.infer.resolve_id(expected);
                let rf = self.infer.resolve_id(found);
                Err(TypeError {
                    msg: format!(
                        "expected {}, found {}",
                        self.infer.arena.render_type_for_diagnostic(re),
                        self.infer.arena.render_type_for_diagnostic(rf)
                    ),
                    pos,
                    def_idx: None,
                    kind: crate::diag::DiagnosticKind::Type,
                })
            }
        }
    }

    fn require(&mut self, ty: TypeId, pos: Pos, want: Want) {
        self.constraints.push(ClassConstraint {
            ty,
            pos,
            want,
            def_idx: self.current_def,
        });
    }

    fn scheme_free_vars(&mut self, scheme: &Scheme, out: &mut BTreeSet<u32>) {
        let mut vars = BTreeSet::new();
        let rty = self.infer.resolve_id(scheme.ty);
        self.infer.arena.free_vars_id(rty, &mut vars);
        for sc in &scheme.constraints {
            let rct = self.infer.resolve_id(sc.ty);
            self.infer.arena.free_vars_id(rct, &mut vars);
        }
        for v in vars {
            if !scheme.quantified.contains(&v) {
                out.insert(v);
            }
        }
    }

    fn env_free_vars(&mut self) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        let slot_len = self.env.slots.len();
        for i in 0..slot_len {
            match self.env.slots[i] {
                EnvSlot::Empty => {}
                EnvSlot::Mono(ty) => {
                    let rty = self.infer.resolve_id(ty);
                    self.infer.arena.free_vars_id(rty, &mut out);
                }
                EnvSlot::Poly(pid) => {
                    let scheme = self.env.polys[pid as usize].clone();
                    self.scheme_free_vars(&scheme, &mut out);
                }
            }
        }
        let rself = self.infer.resolve_id(self.self_ty);
        self.infer.arena.free_vars_id(rself, &mut out);
        let target_tys: Vec<TypeId> = self
            .recur_targets
            .iter()
            .flat_map(|t| t.param_types.iter().copied())
            .collect();
        for t in target_tys {
            let rt = self.infer.resolve_id(t);
            self.infer.arena.free_vars_id(rt, &mut out);
        }
        #[cfg(feature = "modules")]
        {
            let def_schemes: Vec<Scheme> = self.defs.values().cloned().collect();
            for scheme in &def_schemes {
                self.scheme_free_vars(scheme, &mut out);
            }
        }
        out
    }

    fn check_open_class(
        &self,
        t: TypeId,
        want: Want,
        pos: Pos,
        allowed_open: &BTreeSet<u32>,
    ) -> Result<(), TypeError> {
        let _ = allowed_open;
        let node = self.infer.arena.node(t);
        let (ok, msg) = match (want, node) {
            (Want::Num, TypeNode::Var(_) | TypeNode::Int | TypeNode::Float) => {
                (true, String::new())
            }
            (Want::Num, _) => (
                false,
                format!(
                    "expected int or float, found {}",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
            (
                Want::Ord,
                TypeNode::Var(_)
                | TypeNode::Int
                | TypeNode::Float
                | TypeNode::Text
                | TypeNode::Bytes
                | TypeNode::Char
                | TypeNode::Bool,
            ) => (true, String::new()),
            (Want::Ord, TypeNode::Opaque(name)) => {
                let name_str = self.infer.arena.name(name);
                if self.aliases.opaque_is_ord(name_str) {
                    (true, String::new())
                } else {
                    (
                        false,
                        format!("opaque type `{name_str}` does not support ordering comparisons"),
                    )
                }
            }
            (Want::Ord, TypeNode::Enum { name, .. }) => {
                let name_str = self.infer.arena.name(name);
                if self.aliases.enum_is_ord(name_str) {
                    (true, String::new())
                } else {
                    (
                        false,
                        format!("defdata type `{name_str}` does not support ordering comparisons"),
                    )
                }
            }
            (Want::Ord, _) => (
                false,
                format!(
                    "expected int, float, text, char or bool, found {}",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
            (Want::Eq, _) if is_equatable_open_id(&self.infer.arena, t) => (true, String::new()),
            (Want::Eq, _) => (
                false,
                format!(
                    "values of type {} cannot be compared with `=` or `!=`",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
            (
                Want::Key(_),
                TypeNode::Var(_)
                | TypeNode::Int
                | TypeNode::Text
                | TypeNode::Bytes
                | TypeNode::Bool
                | TypeNode::Char,
            ) => (true, String::new()),
            (Want::Key(what), TypeNode::Opaque(name)) => {
                let name_str = self.infer.arena.name(name);
                if self.aliases.opaque_is_key(name_str) {
                    (true, String::new())
                } else {
                    (
                        false,
                        format!("opaque type `{name_str}` is not opted in as {what}"),
                    )
                }
            }
            (Want::Key(what), TypeNode::Enum { name, .. }) => {
                let name_str = self.infer.arena.name(name);
                if self.aliases.enum_is_key(name_str) {
                    (true, String::new())
                } else {
                    (
                        false,
                        format!("defdata type `{name_str}` is not opted in as {what}"),
                    )
                }
            }
            (Want::Key(what), _) => (
                false,
                format!(
                    "{what} must be int, text, bool or char, found {}",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
            (Want::BoundaryRecord, _) => match check_boundary_record_type_id(
                &self.infer.arena,
                self.aliases,
                t,
                Some(allowed_open),
            ) {
                Ok(()) => (true, String::new()),
                Err(msg) => (false, msg),
            },
            (Want::AnyCommandValue, _) => {
                match check_any_command_value_type_id(&self.infer.arena, self.aliases, t) {
                    Ok(()) => (true, String::new()),
                    Err(msg) => (false, msg),
                }
            }
            (
                Want::Scalar,
                TypeNode::Var(_)
                | TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text,
            ) => (true, String::new()),
            (Want::Scalar, _) => (
                false,
                format!(
                    "contract requires scalar type (int, float, bool, or text), found {}",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
            (
                Want::OptionalScalar,
                TypeNode::Var(_)
                | TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text,
            ) => (true, String::new()),
            (Want::OptionalScalar, TypeNode::Option(inner)) => {
                if matches!(
                    self.infer.arena.node(inner),
                    TypeNode::Var(_)
                        | TypeNode::Int
                        | TypeNode::Float
                        | TypeNode::Bool
                        | TypeNode::Text
                ) {
                    (true, String::new())
                } else {
                    (
                        false,
                        format!(
                            "contract requires scalar or optional scalar type, found {}",
                            self.infer.arena.render_type_for_diagnostic(t)
                        ),
                    )
                }
            }
            (Want::OptionalScalar, _) => (
                false,
                format!(
                    "contract requires scalar or optional scalar type, found {}",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
        };
        if !ok {
            return Err(TypeError {
                msg,
                pos,
                def_idx: None,
                kind: if matches!(want, Want::Scalar | Want::OptionalScalar) {
                    crate::diag::DiagnosticKind::Contract
                } else {
                    crate::diag::DiagnosticKind::Type
                },
            });
        }
        Ok(())
    }

    fn scheme_free_effect_vars(&mut self, scheme: &Scheme, out: &mut BTreeSet<u32>) {
        let mut vars = BTreeSet::new();
        let rty = self.infer.resolve_id(scheme.ty);
        self.infer.arena.free_effect_vars_id(rty, &mut vars);
        for sc in &scheme.constraints {
            let rct = self.infer.resolve_id(sc.ty);
            self.infer.arena.free_effect_vars_id(rct, &mut vars);
        }
        for v in vars {
            if !scheme.quantified_effects.contains(&v) {
                out.insert(v);
            }
        }
    }

    fn env_free_effect_vars(&mut self) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        let slot_len = self.env.slots.len();
        for i in 0..slot_len {
            match self.env.slots[i] {
                EnvSlot::Empty => {}
                EnvSlot::Mono(ty) => {
                    let rty = self.infer.resolve_id(ty);
                    self.infer.arena.free_effect_vars_id(rty, &mut out);
                }
                EnvSlot::Poly(pid) => {
                    let scheme = self.env.polys[pid as usize].clone();
                    self.scheme_free_effect_vars(&scheme, &mut out);
                }
            }
        }
        let rself = self.infer.resolve_id(self.self_ty);
        self.infer.arena.free_effect_vars_id(rself, &mut out);
        let target_tys: Vec<TypeId> = self
            .recur_targets
            .iter()
            .flat_map(|t| t.param_types.iter().copied())
            .collect();
        for t in target_tys {
            let rt = self.infer.resolve_id(t);
            self.infer.arena.free_effect_vars_id(rt, &mut out);
        }
        #[cfg(feature = "modules")]
        {
            let def_schemes: Vec<Scheme> = self.defs.values().cloned().collect();
            for scheme in &def_schemes {
                self.scheme_free_effect_vars(scheme, &mut out);
            }
        }
        if self.cur_eff != EffectRowId::PURE {
            let cur = self.infer.resolve_effect_row_id(self.cur_eff);
            if let Some(t) = self.infer.arena.effect_row(cur).tail {
                out.insert(t);
            }
        }
        out
    }

    fn format_effect_mismatch(effect: String, origin: Option<EffectOrigin>, pos: Pos) -> TypeError {
        let (msg, err_pos) = match origin {
            Some(o) => (
                format!(
                    "effect mismatch: unexpected effect `{effect}` introduced by `{}`",
                    o.call
                ),
                o.pos,
            ),
            None => (
                format!("effect mismatch: unexpected effect `{effect}`"),
                pos,
            ),
        };
        TypeError {
            msg,
            pos: err_pos,
            def_idx: None,
            kind: crate::diag::DiagnosticKind::Type,
        }
    }

    fn expect_effects(
        &mut self,
        allowed: EffectRowId,
        found: EffectRowId,
        pos: Pos,
    ) -> Result<(), TypeError> {
        match self.infer.check_effect_subset_id(found, allowed) {
            Ok(()) => self.check_type_budget(pos),
            Err(UnifyError::TypeBudgetExceeded) => Err(self.type_budget_err(pos)),
            Err(UnifyError::EffectMismatch { effect, origin }) => {
                Err(Self::format_effect_mismatch(effect, origin, pos))
            }
            Err(_) => {
                let ra = self.infer.resolve_effect_row_id(allowed);
                let rf = self.infer.resolve_effect_row_id(found);
                Err(TypeError {
                    msg: format!(
                        "effect mismatch: expected {}, found {}",
                        self.infer.arena.render_effect_row_for_diagnostic(ra),
                        self.infer.arena.render_effect_row_for_diagnostic(rf)
                    ),
                    pos,
                    def_idx: None,
                    kind: crate::diag::DiagnosticKind::Type,
                })
            }
        }
    }

    fn add_effect(&mut self, eff: EffectRowId, pos: Pos) -> Result<(), TypeError> {
        if eff == EffectRowId::PURE {
            return Ok(());
        }
        if self.cur_eff == EffectRowId::PURE {
            let flat = self.infer.flatten_effect_row_id(eff);
            self.cur_eff = self.infer.arena.intern_effect_row(flat);
            return self.check_type_budget(pos);
        }
        match self.infer.union_effect_rows_id(self.cur_eff, eff) {
            Ok(merged) => {
                self.cur_eff = merged;
                self.check_type_budget(pos)
            }
            Err(UnifyError::TypeBudgetExceeded) => Err(self.type_budget_err(pos)),
            Err(UnifyError::EffectMismatch { effect, origin }) => {
                Err(Self::format_effect_mismatch(effect, origin, pos))
            }
            Err(_) => Err(TypeError {
                msg: "effect mismatch".to_string(),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            }),
        }
    }

    fn instantiate(&mut self, scheme: &Scheme, pos: Pos) -> TypeId {
        self.instantiate_with_map(scheme, pos).0
    }

    fn instantiate_with_map(&mut self, scheme: &Scheme, pos: Pos) -> (TypeId, BTreeMap<u32, u32>) {
        if scheme.quantified.is_empty()
            && scheme.quantified_effects.is_empty()
            && scheme.constraints.is_empty()
        {
            return (scheme.ty, BTreeMap::new());
        }
        let mut fresh_map = BTreeMap::new();
        for &q in &scheme.quantified {
            fresh_map.insert(q, self.infer.fresh_var());
        }
        let mut eff_map = BTreeMap::new();
        for &q in &scheme.quantified_effects {
            eff_map.insert(q, self.infer.fresh_effect_var());
        }
        let inst_ty = self
            .infer
            .arena
            .substitute_id(scheme.ty, &fresh_map, &eff_map);
        for sc in &scheme.constraints {
            let inst_c_ty = self.infer.arena.substitute_id(sc.ty, &fresh_map, &eff_map);
            self.require(inst_c_ty, pos, sc.want);
        }
        (inst_ty, fresh_map)
    }

    fn generalize_let(&mut self, ty: TypeId, c_mark: usize) -> Result<Scheme, TypeError> {
        let resolved = self.infer.resolve_id(ty);
        let mut ty_vars = BTreeSet::new();
        self.infer.arena.free_vars_id(resolved, &mut ty_vars);
        let mut ty_eff_vars = BTreeSet::new();
        self.infer
            .arena
            .free_effect_vars_id(resolved, &mut ty_eff_vars);
        if ty_vars.is_empty() && ty_eff_vars.is_empty() {
            return Ok(Scheme::mono(resolved));
        }
        let env_vars = if ty_vars.is_empty() {
            BTreeSet::new()
        } else {
            self.env_free_vars()
        };
        let mut quantified: BTreeSet<u32> = ty_vars.difference(&env_vars).copied().collect();

        let quantified_effects: BTreeSet<u32> = if ty_eff_vars.is_empty() {
            BTreeSet::new()
        } else {
            let env_eff_vars = self.env_free_effect_vars();
            ty_eff_vars.difference(&env_eff_vars).copied().collect()
        };

        let tail = self.constraints.split_off(c_mark);
        let mut pending = Vec::new();
        for cl in tail {
            let rt = self.infer.resolve_id(cl.ty);
            let mut c_vars = BTreeSet::new();
            self.infer.arena.free_vars_id(rt, &mut c_vars);
            pending.push((cl, rt, c_vars));
        }
        let mut allowed_open: BTreeSet<u32> = quantified.union(&env_vars).copied().collect();
        let mut captured = Vec::new();
        loop {
            let mut rest = Vec::new();
            let mut grew = false;
            for (cl, rt, c_vars) in pending {
                if c_vars.iter().any(|v| quantified.contains(v)) {
                    self.check_open_class(rt, cl.want, cl.pos, &allowed_open)?;
                    for v in c_vars {
                        if !env_vars.contains(&v) && quantified.insert(v) {
                            allowed_open.insert(v);
                            grew = true;
                        }
                    }
                    captured.push(SchemeConstraint {
                        ty: rt,
                        want: cl.want,
                    });
                } else {
                    rest.push((cl, rt, c_vars));
                }
            }
            pending = rest;
            if !grew {
                break;
            }
        }
        for (cl, _, _) in pending {
            self.constraints.push(cl);
        }
        Ok(Scheme {
            quantified,
            quantified_effects,
            constraints: captured,
            ty: resolved,
        })
    }

    fn resolve_effectful_sites(&mut self) -> BTreeSet<LambdaId> {
        let mut lambdas = BTreeSet::new();
        let sites = std::mem::take(&mut self.lambda_effs);
        for (id, eff) in sites {
            if eff == EffectRowId::PURE {
                continue;
            }
            let resolved_id = self.infer.resolve_effect_row_id(eff);
            let row = self.infer.arena.effect_row(resolved_id);
            if row.has_io() || !row.fails.is_empty() {
                lambdas.insert(id);
            }
        }
        lambdas
    }

    #[cfg(feature = "modules")]
    fn generalize_scc(
        &mut self,
        defs: &[(Arc<str>, LambdaId)],
        def_name_ids: &[Option<StrId>],
        group_tys: &[(usize, TypeId)],
        rigid_row_maps: &[(StrId, BTreeMap<u32, u32>)],
        c_mark: usize,
        final_schemes: &mut [Option<Scheme>],
    ) -> Result<(), TypeError> {
        let classes = self.constraints.split_off(c_mark);

        let mut scc_vars = BTreeSet::new();
        let mut resolved_tys = Vec::with_capacity(group_tys.len());
        for &(idx, tv) in group_tys {
            let rt = self.infer.resolve_id(tv);
            self.infer.arena.free_vars_id(rt, &mut scc_vars);
            resolved_tys.push((idx, rt));
        }

        let mut remaining_classes = Vec::new();
        {
            let mut worklist = classes;
            while !worklist.is_empty() {
                let mut next = Vec::new();
                for cl in worklist {
                    if matches!(cl.want, Want::BoundaryRecord | Want::AnyCommandValue) {
                        let rt = self.infer.resolve_id(cl.ty);
                        let mut c_vars = BTreeSet::new();
                        self.infer.arena.free_vars_id(rt, &mut c_vars);
                        let mut handled = false;
                        for (def_name_id, row_map) in rigid_row_maps {
                            if c_vars.iter().any(|v| row_map.contains_key(v)) {
                                let allowed: BTreeSet<u32> = row_map.keys().copied().collect();
                                self.check_open_class(rt, cl.want, cl.pos, &allowed)
                                    .map_err(|e| e.with_def_opt(cl.def_idx))?;
                                let mapped =
                                    self.infer
                                        .arena
                                        .substitute_id(rt, row_map, &BTreeMap::new());
                                if !self.infer.arena.contains_skolem_id(mapped)
                                    && !self.infer.contains_rigid_row_id(mapped)
                                {
                                    let added = {
                                        let scheme =
                                            self.defs.get_mut(def_name_id).expect("sig scheme");
                                        let dup = scheme.constraints.iter().any(|sc| {
                                            sc.want == cl.want
                                                && self
                                                    .infer
                                                    .arena
                                                    .types_structurally_eq(sc.ty, mapped)
                                        });
                                        if dup {
                                            false
                                        } else {
                                            scheme.constraints.push(SchemeConstraint {
                                                ty: mapped,
                                                want: cl.want,
                                            });
                                            true
                                        }
                                    };
                                    if added {
                                        for inst in &self.sig_insts {
                                            if inst.callee == *def_name_id {
                                                let subbed = self.infer.arena.substitute_id(
                                                    mapped,
                                                    &inst.fmap,
                                                    &BTreeMap::new(),
                                                );
                                                next.push(ClassConstraint {
                                                    ty: subbed,
                                                    pos: inst.pos,
                                                    want: cl.want,
                                                    def_idx: inst.def_idx,
                                                });
                                            }
                                        }
                                    }
                                    handled = true;
                                }
                            }
                        }
                        if handled {
                            continue;
                        }
                    }
                    remaining_classes.push(cl);
                }
                worklist = next;
            }
        }

        let mut open_classes: Vec<(TypeId, Want, BTreeSet<u32>)> = Vec::new();
        let mut closed_classes = Vec::new();
        for cl in remaining_classes {
            let rt = self.infer.resolve_id(cl.ty);
            let mut c_vars = BTreeSet::new();
            self.infer.arena.free_vars_id(rt, &mut c_vars);
            if c_vars.iter().any(|v| scc_vars.contains(v)) {
                self.check_open_class(rt, cl.want, cl.pos, &scc_vars)
                    .map_err(|e| e.with_def_opt(cl.def_idx))?;
                open_classes.push((rt, cl.want, c_vars));
            } else {
                closed_classes.push(cl);
            }
        }
        self.settle_classes(closed_classes)?;

        for (idx, rt) in resolved_tys {
            let (name, lam_id) = &defs[idx];
            if let TypeNode::Fn {
                start,
                args_len,
                eff,
            } = self.infer.arena.node(rt)
            {
                if let Some(tail) = self.infer.arena.effect_row(eff).tail {
                    if !self.infer.is_rigid_effect_row(tail) {
                        let mut param_ret_effs = BTreeSet::new();
                        let slice: Vec<TypeId> =
                            self.infer.arena.type_slice(start, args_len + 1).to_vec();
                        for t in slice {
                            self.infer.arena.free_effect_vars_id(t, &mut param_ret_effs);
                        }
                        if !param_ret_effs.contains(&tail) {
                            self.infer.close_effect_var(tail);
                        }
                    }
                }
            }
            let rt = self.infer.resolve_id(rt);
            if self.infer.arena.contains_skolem_id(rt) || self.infer.contains_rigid_row_id(rt) {
                return Err(TypeError {
                    msg: format!(
                        "rigid type variable escaped into `{name}`; add a `defsig` for `{name}`"
                    ),
                    pos: self.ir.lambda(*lam_id).pos,
                    def_idx: Some(idx),
                    kind: crate::diag::DiagnosticKind::Type,
                });
            }
            let mut q = BTreeSet::new();
            self.infer.arena.free_vars_id(rt, &mut q);
            let mut qe = BTreeSet::new();
            self.infer.arena.free_effect_vars_id(rt, &mut qe);
            let mut my_constraints = Vec::new();
            for (cty, want, c_vars) in &open_classes {
                if c_vars.iter().any(|v| q.contains(v)) {
                    q.extend(c_vars.iter().copied());
                    my_constraints.push(SchemeConstraint {
                        ty: *cty,
                        want: *want,
                    });
                }
            }
            let scheme = Scheme {
                quantified: q,
                quantified_effects: qe,
                constraints: my_constraints,
                ty: rt,
            };
            if let Some(nid) = def_name_ids[idx] {
                self.defs.insert(nid, scheme.clone());
            }
            final_schemes[idx] = Some(scheme);
        }
        Ok(())
    }

    #[cfg(feature = "modules")]
    fn instantiate_for_export(&mut self, scheme: &Scheme, pos: Pos) -> Result<TypeId, TypeError> {
        let _ = pos;
        let mut fresh_map = BTreeMap::new();
        for &q in &scheme.quantified {
            fresh_map.insert(q, self.infer.fresh_var());
        }
        let mut eff_map = BTreeMap::new();
        for &q in &scheme.quantified_effects {
            eff_map.insert(q, self.infer.fresh_effect_var());
        }
        let inst_ty = self
            .infer
            .arena
            .substitute_id(scheme.ty, &fresh_map, &eff_map);
        for sc in &scheme.constraints {
            if matches!(sc.want, Want::Num | Want::Ord) {
                let subbed = self.infer.arena.substitute_id(sc.ty, &fresh_map, &eff_map);
                let ct = self.infer.resolve_id(subbed);
                if matches!(self.infer.arena.node(ct), TypeNode::Var(_)) {
                    let _ = self.infer.unify_id(ct, TypeId::INT);
                }
            }
        }
        let resolved = self.infer.resolve_id(inst_ty);
        if self.infer.arena.contains_skolem_id(resolved)
            || self.infer.contains_rigid_row_id(resolved)
        {
            return Err(TypeError {
                msg: "rigid type variable escaped into exported signature".to_string(),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
        {
            let mut export_vars = BTreeSet::new();
            self.infer.arena.free_vars_id(resolved, &mut export_vars);
            for sc in &scheme.constraints {
                match sc.want {
                    Want::BoundaryRecord => {
                        let subbed = self.infer.arena.substitute_id(sc.ty, &fresh_map, &eff_map);
                        let ct = self.infer.resolve_id(subbed);
                        if let Err(msg) = check_boundary_record_type_id(
                            &self.infer.arena,
                            self.aliases,
                            ct,
                            Some(&export_vars),
                        ) {
                            return Err(TypeError {
                                msg,
                                pos,
                                def_idx: None,
                                kind: crate::diag::DiagnosticKind::Type,
                            });
                        }
                    }
                    Want::AnyCommandValue => {
                        let subbed = self.infer.arena.substitute_id(sc.ty, &fresh_map, &eff_map);
                        let ct = self.infer.resolve_id(subbed);
                        if let Err(msg) =
                            check_any_command_value_type_id(&self.infer.arena, self.aliases, ct)
                        {
                            return Err(TypeError {
                                msg,
                                pos,
                                def_idx: None,
                                kind: crate::diag::DiagnosticKind::Type,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(resolved)
    }

    fn settle(&mut self) -> Result<(), TypeError> {
        let all = std::mem::take(&mut self.constraints);
        if all.is_empty() {
            return Ok(());
        }
        self.settle_classes(all)
    }

    fn settle_classes(&mut self, classes: Vec<ClassConstraint>) -> Result<(), TypeError> {
        let mut deferred = Vec::new();
        for c in classes {
            if matches!(c.want, Want::BoundaryRecord | Want::AnyCommandValue) {
                deferred.push(c);
                continue;
            }
            self.settle_class(c)?;
        }
        for c in deferred {
            self.settle_class(c)?;
        }
        Ok(())
    }

    fn settle_class(&mut self, c: ClassConstraint) -> Result<(), TypeError> {
        let t = self.infer.resolve_id(c.ty);
        let node = self.infer.arena.node(t);
        let (ok, msg) = match (c.want, node) {
            (Want::Num | Want::Ord, TypeNode::Var(_)) => {
                let _ = self.infer.unify_id(t, TypeId::INT);
                (true, String::new())
            }
            (Want::Num, TypeNode::Int | TypeNode::Float) => (true, String::new()),
            (Want::Num, _) => (
                false,
                format!(
                    "expected int or float, found {}",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
            (
                Want::Ord,
                TypeNode::Int
                | TypeNode::Float
                | TypeNode::Text
                | TypeNode::Bytes
                | TypeNode::Char
                | TypeNode::Bool,
            ) => (true, String::new()),
            (Want::Ord, TypeNode::Opaque(name)) => {
                let name_str = self.infer.arena.name(name);
                if self.aliases.opaque_is_ord(name_str) {
                    (true, String::new())
                } else {
                    (
                        false,
                        format!("opaque type `{name_str}` does not support ordering comparisons"),
                    )
                }
            }
            (Want::Ord, TypeNode::Enum { name, .. }) => {
                let name_str = self.infer.arena.name(name);
                if self.aliases.enum_is_ord(name_str) {
                    (true, String::new())
                } else {
                    (
                        false,
                        format!("defdata type `{name_str}` does not support ordering comparisons"),
                    )
                }
            }
            (Want::Ord, _) => (
                false,
                format!(
                    "expected int, float, text, char or bool, found {}",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
            (Want::Eq, _) if is_equatable_id(&self.infer.arena, t) => (true, String::new()),
            (Want::Eq, _) => (
                false,
                format!(
                    "values of type {} cannot be compared with `=` or `!=`",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
            (
                Want::Key(_),
                TypeNode::Var(_)
                | TypeNode::Int
                | TypeNode::Text
                | TypeNode::Bytes
                | TypeNode::Bool
                | TypeNode::Char,
            ) => (true, String::new()),
            (Want::Key(what), TypeNode::Opaque(name)) => {
                let name_str = self.infer.arena.name(name);
                if self.aliases.opaque_is_key(name_str) {
                    (true, String::new())
                } else {
                    (
                        false,
                        format!("opaque type `{name_str}` is not opted in as {what}"),
                    )
                }
            }
            (Want::Key(what), TypeNode::Enum { name, .. }) => {
                let name_str = self.infer.arena.name(name);
                if self.aliases.enum_is_key(name_str) {
                    (true, String::new())
                } else {
                    (
                        false,
                        format!("defdata type `{name_str}` is not opted in as {what}"),
                    )
                }
            }
            (Want::Key(what), _) => (
                false,
                format!(
                    "{what} must be int, text, bool or char, found {}",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
            (Want::BoundaryRecord, _) => {
                match check_boundary_record_type_id(&self.infer.arena, self.aliases, t, None) {
                    Ok(()) => (true, String::new()),
                    Err(msg) => (false, msg),
                }
            }
            (Want::AnyCommandValue, _) => {
                match check_any_command_value_type_id(&self.infer.arena, self.aliases, t) {
                    Ok(()) => (true, String::new()),
                    Err(msg) => (false, msg),
                }
            }
            (
                Want::Scalar,
                TypeNode::Var(_)
                | TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text,
            ) => (true, String::new()),
            (Want::Scalar, _) => (
                false,
                format!(
                    "contract requires scalar type (int, float, bool, or text), found {}",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
            (
                Want::OptionalScalar,
                TypeNode::Var(_)
                | TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text,
            ) => (true, String::new()),
            (Want::OptionalScalar, TypeNode::Option(inner)) => {
                if matches!(
                    self.infer.arena.node(inner),
                    TypeNode::Var(_)
                        | TypeNode::Int
                        | TypeNode::Float
                        | TypeNode::Bool
                        | TypeNode::Text
                ) {
                    (true, String::new())
                } else {
                    (
                        false,
                        format!(
                            "contract requires scalar or optional scalar type, found {}",
                            self.infer.arena.render_type_for_diagnostic(t)
                        ),
                    )
                }
            }
            (Want::OptionalScalar, _) => (
                false,
                format!(
                    "contract requires scalar or optional scalar type, found {}",
                    self.infer.arena.render_type_for_diagnostic(t)
                ),
            ),
        };
        if !ok {
            return Err(TypeError {
                msg,
                pos: c.pos,
                def_idx: c.def_idx,
                kind: if matches!(c.want, Want::Scalar | Want::OptionalScalar) {
                    crate::diag::DiagnosticKind::Contract
                } else {
                    crate::diag::DiagnosticKind::Type
                },
            });
        }
        Ok(())
    }

    fn resolve_hint(
        &mut self,
        hint: HintId,
        skolems: &mut BTreeMap<StrId, (u32, TypeId)>,
        rigid_effs: &mut BTreeMap<StrId, u32>,
    ) -> Result<TypeId, TypeError> {
        let mut none = crate::budget::CompileBudgetGuard::new(None);
        let budget = self.budget.as_deref_mut().unwrap_or(&mut none);
        resolve_inline_hint_ir(
            self.ir,
            self.aliases,
            &mut self.infer,
            hint,
            &mut self.closed_alias_memo,
            &self.known_io_caps,
            skolems,
            rigid_effs,
            budget,
        )
        .map_err(|d| TypeError {
            msg: d.message,
            pos: d.pos.unwrap_or_default(),
            def_idx: None,
            kind: crate::diag::DiagnosticKind::Type,
        })
    }

    fn check_inline_rigid_escape(
        &mut self,
        skolems: &BTreeMap<StrId, (u32, TypeId)>,
        rigid_effs: &BTreeMap<StrId, u32>,
        pos: Pos,
    ) -> Result<(), TypeError> {
        let skolem_ids: BTreeSet<u32> = skolems.values().map(|&(id, _)| id).collect();
        let eff_ids: BTreeSet<u32> = rigid_effs.values().copied().collect();
        let slot_len = self.env.slots.len();
        for i in 0..slot_len {
            let ty = match self.env.slots[i] {
                EnvSlot::Empty => continue,
                EnvSlot::Mono(t) => t,
                EnvSlot::Poly(pid) => self.env.polys[pid as usize].ty,
            };
            if let Some(escaped) = self.infer.contains_any_rigid_id(ty, &skolem_ids, &eff_ids) {
                return Err(TypeError {
                    msg: format!("rigid type variable `{escaped}` escaped its `fn` scope"),
                    pos,
                    def_idx: None,
                    kind: crate::diag::DiagnosticKind::Type,
                });
            }
        }
        let target_tys: Vec<TypeId> = self
            .recur_targets
            .iter()
            .flat_map(|t| t.param_types.iter().copied())
            .collect();
        for ty in target_tys {
            if let Some(escaped) = self.infer.contains_any_rigid_id(ty, &skolem_ids, &eff_ids) {
                return Err(TypeError {
                    msg: format!("rigid type variable `{escaped}` escaped its `fn` scope"),
                    pos,
                    def_idx: None,
                    kind: crate::diag::DiagnosticKind::Type,
                });
            }
        }
        Ok(())
    }

    fn resolve_enum(&mut self, enum_id: crate::ir::EnumId) -> Result<TypeId, TypeError> {
        let alias_ir = self.aliases.ir();
        let resolved = self.aliases.resolved();
        let (arena, mut alloc) = self.infer.split_arena_var_alloc();
        let mut none = crate::budget::CompileBudgetGuard::new(None);
        let budget = self.budget.as_deref_mut().unwrap_or(&mut none);
        resolve_enum_into_arena(
            self.ir,
            alias_ir,
            resolved,
            enum_id,
            arena,
            &mut self.closed_alias_memo,
            &mut || alloc.fresh_var(),
            budget,
        )
        .map_err(|d| TypeError {
            msg: d.message,
            pos: d.pos.unwrap_or_default(),
            def_idx: None,
            kind: crate::diag::DiagnosticKind::Type,
        })
    }

    fn resolve_variant_types(
        &mut self,
        enum_id: crate::ir::EnumId,
        tag: StrId,
    ) -> Result<(TypeId, Option<Option<TypeId>>), TypeError> {
        let enum_name_arc = self.ir.str_arc(self.ir.enum_def(enum_id).name);
        let tag_str = self.ir.str(tag);
        if self.aliases.is_script_opaque(&enum_name_arc) {
            let opaque_name = self.infer.arena.intern_arc_name(enum_name_arc);
            let opaque_ty = self.infer.arena.intern_opaque(opaque_name);
            let payload_hint = self
                .ir
                .enum_variants(enum_id)
                .iter()
                .find(|&&(vt, _, _)| self.ir.str(vt) == tag_str)
                .map(|&(_, p, _)| p);
            let expected_opt = match payload_hint {
                Some(Some(p_hint)) => {
                    let alias_ir = self.aliases.ir();
                    let resolved = self.aliases.resolved();
                    let (arena, mut alloc) = self.infer.split_arena_var_alloc();
                    let mut none = crate::budget::CompileBudgetGuard::new(None);
                    let budget = self.budget.as_deref_mut().unwrap_or(&mut none);
                    let payload_ty = resolve_hint_into_arena(
                        self.ir,
                        alias_ir,
                        resolved,
                        p_hint,
                        arena,
                        &mut self.closed_alias_memo,
                        &mut || alloc.fresh_var(),
                        budget,
                    )
                    .map_err(|d| TypeError {
                        msg: d.message,
                        pos: d.pos.unwrap_or_default(),
                        def_idx: None,
                        kind: crate::diag::DiagnosticKind::Type,
                    })?;
                    self.opaque_inners.insert(opaque_name, payload_ty);
                    Some(Some(payload_ty))
                }
                Some(None) => Some(None),
                None => None,
            };
            return Ok((opaque_ty, expected_opt));
        }
        let enum_ty = self.resolve_enum(enum_id)?;
        let expected_opt = match self.infer.arena.node(enum_ty) {
            TypeNode::Enum { start, len, .. } => self
                .infer
                .arena
                .variant_slice(start, len)
                .iter()
                .find(|&&(vt, _)| self.infer.arena.name(vt) == tag_str)
                .map(|&(_, p)| (p != u32::MAX).then_some(TypeId(p))),
            _ => None,
        };
        Ok((enum_ty, expected_opt))
    }

    fn build_contract_param_types(
        &mut self,
        root: LambdaId,
        contract: &crate::contract::SignatureContract,
    ) -> Result<Vec<TypeId>, TypeError> {
        let lam = self.ir.lambda(root);
        let ir_params = self.ir.param_slice(lam.params_start, lam.params_len);
        let mut out = Vec::with_capacity(ir_params.len());
        for (idx, p) in ir_params.iter().enumerate() {
            let ty = self.infer.fresh_id();
            if let Some(constraint) = contract.param(idx).or_else(|| contract.all_params()) {
                self.apply_param_constraint(ty, constraint, p.pos)?;
            }
            out.push(ty);
        }
        Ok(out)
    }

    fn apply_param_constraint(
        &mut self,
        param_ty: TypeId,
        constraint: &crate::contract::ParamConstraint,
        pos: Pos,
    ) -> Result<(), TypeError> {
        let res = match constraint {
            crate::contract::ParamConstraint::Exact(bt) => {
                let expected = bt.to_type_id_with_infer(&mut self.infer);
                self.expect(expected, param_ty, pos)
            }
            crate::contract::ParamConstraint::AnyPipe => {
                let elem = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pipe_ty = self.infer.arena.intern_pipe(elem, eff);
                self.expect(pipe_ty, param_ty, pos)
            }
            crate::contract::ParamConstraint::Scalar => {
                self.require(param_ty, pos, Want::Scalar);
                Ok(())
            }
        };
        res.map_err(TypeError::into_contract)
    }

    fn apply_return_constraint(
        &mut self,
        ret_ty: TypeId,
        constraint: &crate::contract::ReturnConstraint,
        pos: Pos,
    ) -> Result<(), TypeError> {
        let res = match constraint {
            crate::contract::ReturnConstraint::Exact(bt) => {
                let expected = bt.to_type_id_with_infer(&mut self.infer);
                self.expect(expected, ret_ty, pos)
            }
            crate::contract::ReturnConstraint::NonOptional(bt) => {
                let resolved = self.infer.resolve_id(ret_ty);
                if matches!(self.infer.arena.node(resolved), TypeNode::Option(_)) {
                    return Err(TypeError {
                        msg: format!(
                            "contract requires non-optional return type {bt}, found {}",
                            self.infer.arena.render_type_for_diagnostic(resolved)
                        ),
                        pos,
                        def_idx: self.current_def,
                        kind: crate::diag::DiagnosticKind::Contract,
                    });
                }
                let expected = bt.to_type_id_with_infer(&mut self.infer);
                self.expect(expected, ret_ty, pos)
            }
            crate::contract::ReturnConstraint::PipeRecord(fields) => {
                let mut req = Vec::with_capacity(fields.len());
                for (name, bt) in fields {
                    let name_id = self.infer.arena.intern_name(name.as_str());
                    let fty = bt.to_type_id_with_infer(&mut self.infer);
                    req.push((name_id, fty));
                }
                let row = self.infer.fresh_var();
                let elem = self.infer.arena.intern_record_sorted(&req, Some(row));
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let expected = self.infer.arena.intern_pipe(elem, eff);
                self.expect(expected, ret_ty, pos)
            }
            crate::contract::ReturnConstraint::Scalar => {
                self.require(ret_ty, pos, Want::Scalar);
                Ok(())
            }
            crate::contract::ReturnConstraint::OptionalScalar => {
                self.require(ret_ty, pos, Want::OptionalScalar);
                Ok(())
            }
        };
        res.map_err(TypeError::into_contract)
    }

    fn infer_lambda_with_params(
        &mut self,
        lam_id: LambdaId,
        pre_params: Option<Vec<TypeId>>,
    ) -> Result<TypeId, TypeError> {
        let mut stack = Vec::with_capacity(16);
        let mut vals = Vec::with_capacity(8);
        self.push_lambda_frame(
            lam_id,
            pre_params,
            #[cfg(feature = "modules")]
            None,
            &mut stack,
        );
        self.run_expr_machine(&mut stack, &mut vals)?;
        Ok(vals.pop().expect("lambda result").0)
    }

    #[cfg(feature = "modules")]
    fn infer_lambda_with_sig(
        &mut self,
        lam_id: LambdaId,
        sig_params: Vec<TypeId>,
        sig_ret: TypeId,
        sig_eff: EffectRowId,
    ) -> Result<(), TypeError> {
        let mut stack = Vec::new();
        let mut vals = Vec::new();
        self.push_lambda_frame(
            lam_id,
            None,
            Some((sig_params, sig_ret, sig_eff)),
            &mut stack,
        );
        self.run_expr_machine(&mut stack, &mut vals)?;
        let _ = vals.pop();
        Ok(())
    }

    fn push_lambda_frame(
        &mut self,
        lam_id: LambdaId,
        pre_params: Option<Vec<TypeId>>,
        #[cfg(feature = "modules")] sig: Option<(Vec<TypeId>, TypeId, EffectRowId)>,
        stack: &mut Vec<ExprFrame>,
    ) {
        let lam = self.ir.lambda(lam_id);
        let ir_params = self.ir.param_slice(lam.params_start, lam.params_len);
        let env_mark = self.env.mark();
        let mut params = Vec::with_capacity(ir_params.len());
        #[cfg(feature = "modules")]
        let sig_check = if let Some((sig_params, sig_ret, sig_eff)) = sig {
            for (p, st) in ir_params.iter().zip(sig_params) {
                self.env.bind_mono(p.name, p.origin, st);
                params.push(st);
            }
            Some(LambdaSigCheck { sig_ret, sig_eff })
        } else if let Some(bound_params) = pre_params {
            for (p, t) in ir_params.iter().zip(bound_params) {
                self.env.bind_mono(p.name, p.origin, t);
                params.push(t);
            }
            None
        } else {
            for p in ir_params {
                let t = self.infer.fresh_id();
                self.env.bind_mono(p.name, p.origin, t);
                params.push(t);
            }
            None
        };
        #[cfg(not(feature = "modules"))]
        if let Some(bound_params) = pre_params {
            for (p, t) in ir_params.iter().zip(bound_params) {
                self.env.bind_mono(p.name, p.origin, t);
                params.push(t);
            }
        } else {
            for p in ir_params {
                let t = self.infer.fresh_id();
                self.env.bind_mono(p.name, p.origin, t);
                params.push(t);
            }
        }
        self.recur_targets.push(RecurTarget {
            param_types: params.clone(),
            is_fn: true,
            used: false,
        });
        let prev_try = self.fn_try_used.replace(false);
        let prev_eff = std::mem::replace(&mut self.cur_eff, EffectRowId::PURE);
        stack.push(ExprFrame::LambdaAfterBody(Box::new(LambdaState {
            lam_id,
            env_mark,
            params,
            prev_try,
            prev_eff,
            #[cfg(feature = "modules")]
            sig_check,
        })));
        stack.push(ExprFrame::EnterExpr(lam.body, true));
    }

    fn push_let_step(&mut self, state: Box<LetState>, stack: &mut Vec<ExprFrame>) {
        if state.idx == state.binds_len {
            let body = state.body;
            let in_tail = state.in_tail;
            stack.push(ExprFrame::ExitEnv(state.env_mark));
            stack.push(ExprFrame::EnterExpr(body, in_tail));
            return;
        }
        let (pat, value) =
            self.ir.pat_expr_slice(state.binds_start, state.binds_len)[state.idx as usize];
        if matches!(self.ir.expr(value), ExprNode::Lambda(_)) {
            if let PatNode::Var(name, origin) = self.ir.pat(pat) {
                let c_mark = self.constraints.len();
                stack.push(ExprFrame::LetAfterLambdaBind {
                    state,
                    name,
                    origin,
                    c_mark,
                });
                stack.push(ExprFrame::EnterExpr(value, false));
                return;
            }
        }
        let val_pos = self.ir.expr_pos(value);
        stack.push(ExprFrame::LetAfterBind {
            state,
            pat,
            val_pos,
        });
        stack.push(ExprFrame::EnterExpr(value, false));
    }

    fn push_loop_step(&mut self, state: Box<LoopState>, stack: &mut Vec<ExprFrame>) {
        if state.idx == state.binds_len {
            let body = state.body;
            let env_mark = state.env_mark;
            let pos = state.pos;
            self.recur_targets.push(RecurTarget {
                param_types: state.bind_types,
                is_fn: false,
                used: false,
            });
            stack.push(ExprFrame::LoopAfterBody { env_mark, pos });
            stack.push(ExprFrame::EnterExpr(body, true));
            return;
        }
        let (pat, value) =
            self.ir.pat_expr_slice(state.binds_start, state.binds_len)[state.idx as usize];
        let val_pos = self.ir.expr_pos(value);
        stack.push(ExprFrame::LoopAfterBind {
            state,
            pat,
            val_pos,
        });
        stack.push(ExprFrame::EnterExpr(value, false));
    }

    fn push_cond_step(&self, state: Box<CondState>, stack: &mut Vec<ExprFrame>) {
        if state.idx == state.clauses_len {
            let default = state.default;
            let in_tail = state.in_tail;
            stack.push(ExprFrame::CondFinish(state));
            stack.push(ExprFrame::EnterExpr(default, in_tail));
            return;
        }
        let (test, _) = self
            .ir
            .expr_pair_slice(state.clauses_start, state.clauses_len)[state.idx as usize];
        let test_pos = self.ir.expr_pos(test);
        stack.push(ExprFrame::CondAfterTest(state, test_pos));
        stack.push(ExprFrame::EnterExpr(test, false));
    }

    fn push_match_step(
        &mut self,
        state: Box<MatchState>,
        stack: &mut Vec<ExprFrame>,
        vals: &mut Vec<(TypeId, bool)>,
    ) -> Result<(), TypeError> {
        if state.idx == state.arms_len {
            let scrutinee_ty = self.infer.resolve_id(state.scrutinee_ty);
            check_match_arms_ir(
                self.ir,
                &self.infer.arena,
                &self.opaque_inners,
                state.arms_start,
                state.arms_len,
                scrutinee_ty,
                state.pos,
            )?;
            let ty = state.result.unwrap_or_else(|| self.infer.fresh_id());
            vals.push((ty, state.any_exit));
            return Ok(());
        }
        let arm = self.ir.match_arm_slice(state.arms_start, state.arms_len)[state.idx as usize];
        let env_mark = self.env.mark();
        let pt = self.infer_pat(arm.pat)?;
        self.expect(state.scrutinee_ty, pt, self.ir.pat_pos(arm.pat))?;
        let in_tail = state.in_tail;
        let body_pos = self.ir.expr_pos(arm.body);
        if let Some(guard) = arm.guard {
            let guard_pos = self.ir.expr_pos(guard);
            stack.push(ExprFrame::MatchAfterGuard {
                state,
                env_mark,
                guard_pos,
                body: arm.body,
                body_pos,
            });
            stack.push(ExprFrame::EnterExpr(guard, false));
        } else {
            stack.push(ExprFrame::MatchAfterArm {
                state,
                env_mark,
                body_pos,
            });
            stack.push(ExprFrame::EnterExpr(arm.body, in_tail));
        }
        Ok(())
    }

    fn push_recover_step(
        &mut self,
        state: Box<RecoverState>,
        stack: &mut Vec<ExprFrame>,
        vals: &mut Vec<(TypeId, bool)>,
    ) -> Result<(), TypeError> {
        if state.idx == state.arms_len {
            let arms = self.ir.pat_expr_slice(state.arms_start, state.arms_len);
            let has_wild = arms
                .iter()
                .any(|&(p, _)| matches!(self.ir.pat(p), PatNode::Wild));
            let mut remaining_fails: Vec<ArenaFailEffect> = Vec::new();
            if !has_wild {
                for fe in &state.expr_eff.fails {
                    let fail_ty = self.infer.resolve_id(fe.ty);
                    let mut matching: Vec<PatId> = Vec::new();
                    let mut has_var_catch = false;
                    for &(pat, pat_ty) in &state.arm_pats {
                        let pty = self.infer.resolve_id(pat_ty);
                        if matches!(self.ir.pat(pat), PatNode::Var(_, _)) {
                            if self.infer.arena.types_structurally_eq(pty, fail_ty) {
                                has_var_catch = true;
                                matching.push(pat);
                            }
                        } else if type_matches_fail_shape_id(&self.infer.arena, pty, fail_ty) {
                            matching.push(pat);
                        }
                    }
                    if has_var_catch {
                        continue;
                    }
                    if !matching.is_empty()
                        && is_exhaustive_on_ir(
                            self.ir,
                            &self.infer.arena,
                            &self.opaque_inners,
                            fail_ty,
                            &matching,
                            state.pos,
                        )?
                    {
                        continue;
                    }
                    remaining_fails.push(fe.clone());
                }
            }
            let remaining_eff = self.infer.arena.intern_effect_row(ArenaEffectRow {
                io_untagged: state.expr_eff.io_untagged,
                io_caps: state.expr_eff.io_caps,
                io_origin: state.expr_eff.io_origin,
                io_cap_origins: state.expr_eff.io_cap_origins,
                io_cap_ops: state.expr_eff.io_cap_ops,
                io_opaque_caps: state.expr_eff.io_opaque_caps,
                fails: remaining_fails,
                tail: state.expr_eff.tail,
                tail_origin: state.expr_eff.tail_origin,
            });
            self.cur_eff = state.outer_eff;
            self.add_effect(remaining_eff, state.pos)?;
            self.add_effect(state.handler_eff, state.pos)?;
            vals.push((state.result_ty, state.can_exit));
            return Ok(());
        }
        let (pat, body) =
            self.ir.pat_expr_slice(state.arms_start, state.arms_len)[state.idx as usize];
        let env_mark = self.env.mark();
        let pat_ty = self.infer_pat(pat)?;
        if state.single_closed_fail && !matches!(self.ir.pat(pat), PatNode::Wild) {
            self.expect(state.expr_eff.fails[0].ty, pat_ty, self.ir.pat_pos(pat))?;
        }
        self.cur_eff = EffectRowId::PURE;
        let in_tail = state.in_tail;
        let body_pos = self.ir.expr_pos(body);
        stack.push(ExprFrame::RecoverAfterArm {
            state,
            env_mark,
            pat,
            pat_ty,
            body_pos,
        });
        stack.push(ExprFrame::EnterExpr(body, in_tail));
        Ok(())
    }

    fn resolve_with_op(&self, op: StrId, pos: Pos) -> Result<WithOpTarget, TypeError> {
        let name = self.ir.str(op);
        if let Some(idx) = self.commands.iter().position(|c| c.name == name) {
            return Ok(WithOpTarget::Command(idx));
        }
        if let Some(idx) = self
            .specialized_commands
            .iter()
            .position(|c| c.name == name)
        {
            return Ok(WithOpTarget::Specialized(idx));
        }
        let msg = if name == "fail" {
            "cannot handle `fail` with `with`; use `recover` instead".to_string()
        } else if self.pure_fns.iter().any(|c| c.name == name) {
            format!("`{name}` is a pure host function, not an effect operation")
        } else if self.pipe_sources.iter().any(|c| c.name == name) {
            format!("`{name}` is a pipe source, not an effect operation")
        } else {
            format!("unknown effect operation `{name}` in `with`")
        };
        Err(TypeError {
            msg,
            pos,
            def_idx: None,
            kind: crate::diag::DiagnosticKind::Type,
        })
    }

    fn push_with_step(
        &mut self,
        mut state: Box<WithState>,
        stack: &mut Vec<ExprFrame>,
    ) -> Result<(), TypeError> {
        if state.idx < state.handlers_len {
            let h = self
                .ir
                .with_handler_slice(state.handlers_start, state.handlers_len)[state.idx as usize];
            let target = self.resolve_with_op(h.op, h.op_pos)?;
            let handler_pos = self.ir.expr_pos(h.handler);
            stack.push(ExprFrame::WithAfterHandler {
                state,
                target,
                op_pos: h.op_pos,
                handler_pos,
            });
            stack.push(ExprFrame::EnterExpr(h.handler, false));
            return Ok(());
        }
        state.outer_eff = std::mem::replace(&mut self.cur_eff, EffectRowId::PURE);
        let mut spec_scope = WithSpecScope::new();
        for entry in &state.specialized {
            spec_scope.insert(entry.name.clone(), Vec::new());
        }
        self.with_spec_scopes.push(spec_scope);
        let body = state.body;
        stack.push(ExprFrame::WithAfterBody(state));
        stack.push(ExprFrame::EnterExpr(body, false));
        Ok(())
    }

    fn finish_with_handler(
        &mut self,
        mut state: Box<WithState>,
        target: WithOpTarget,
        op_pos: Pos,
        handler_pos: Pos,
        fn_ty: TypeId,
        stack: &mut Vec<ExprFrame>,
    ) -> Result<(), TypeError> {
        match target {
            WithOpTarget::Command(cmd_idx) => {
                let cmd = &self.commands[cmd_idx];
                state.handled_ops.insert(cmd.name.clone());
                let params = self.command_sig_params(cmd, op_pos);
                let ret = cmd.ret.to_type_id(&mut self.infer.arena);
                let ev = self.infer.fresh_effect_var();
                let handler_eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let expected = self.infer.arena.intern_fn(&params, ret, handler_eff);
                self.expect(expected, fn_ty, handler_pos)?;
                state.handler_effs.push((handler_eff, handler_pos));
            }
            WithOpTarget::Specialized(spec_idx) => {
                let name = self.specialized_commands[spec_idx].name.clone();
                state.handled_ops.insert(name.clone());
                state.specialized.push(WithSpecializedEntry {
                    name,
                    op_pos,
                    handler_pos,
                    fn_ty,
                });
            }
        }
        state.idx += 1;
        self.push_with_step(state, stack)
    }

    fn can_discharge_opaque_cap(&self, cap: &str, handled_ops: &BTreeSet<String>) -> bool {
        if self.specialized_commands.iter().any(|spec| {
            spec.effect_caps
                .as_ref()
                .is_none_or(|caps| caps.contains(cap))
        }) {
            return false;
        }
        let mut found_any = false;
        for cmd in self.commands {
            if cmd.io_caps.contains(cap) {
                found_any = true;
                if !handled_ops.contains(&cmd.name) {
                    return false;
                }
            }
        }
        found_any
    }

    fn discharge_with_effects(
        &mut self,
        body_eff: ArenaEffectRow,
        handled_ops: &BTreeSet<String>,
    ) -> EffectRowId {
        let mut io_caps = BTreeSet::new();
        let mut io_cap_origins = BTreeMap::new();
        let mut io_cap_ops = BTreeMap::new();
        let mut io_opaque_caps = BTreeSet::new();
        for cap in &body_eff.io_caps {
            let rem_ops: BTreeSet<String> = body_eff
                .io_cap_ops
                .get(cap)
                .map(|ops| {
                    ops.iter()
                        .filter(|op| !handled_ops.contains(*op))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let is_opaque = body_eff.io_opaque_caps.contains(cap);
            let discharged = rem_ops.is_empty()
                && (!is_opaque || self.can_discharge_opaque_cap(cap, handled_ops));
            if !discharged {
                io_caps.insert(cap.clone());
                if let Some(orig) = body_eff.io_cap_origins.get(cap) {
                    io_cap_origins.insert(cap.clone(), orig.clone());
                }
                if !rem_ops.is_empty() {
                    io_cap_ops.insert(cap.clone(), rem_ops);
                }
                if is_opaque {
                    io_opaque_caps.insert(cap.clone());
                }
            }
        }
        let has_io = body_eff.io_untagged || !io_caps.is_empty();
        self.infer.arena.intern_effect_row(ArenaEffectRow {
            io_untagged: body_eff.io_untagged,
            io_caps,
            io_origin: if has_io { body_eff.io_origin } else { None },
            io_cap_origins,
            io_cap_ops,
            io_opaque_caps,
            fails: body_eff.fails,
            tail: body_eff.tail,
            tail_origin: body_eff.tail_origin,
        })
    }

    fn finish_with_body(&mut self, mut state: WithState) -> Result<(), TypeError> {
        let spec_scope = self.with_spec_scopes.pop().expect("with spec scope");
        for entry in &state.specialized {
            let sites = spec_scope
                .get(&entry.name)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if sites.is_empty() {
                return Err(TypeError {
                    msg: format!(
                        "specialized operation `{}` in `with` has no resolved call site in body",
                        entry.name
                    ),
                    pos: entry.op_pos,
                    def_idx: None,
                    kind: crate::diag::DiagnosticKind::Type,
                });
            }
            let ev = self.infer.fresh_effect_var();
            let handler_eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
            for (site_params, site_ret, _) in sites {
                let expected = self
                    .infer
                    .arena
                    .intern_fn(site_params, *site_ret, handler_eff);
                self.expect(expected, entry.fn_ty, entry.handler_pos)?;
            }
            state.handler_effs.push((handler_eff, entry.handler_pos));
        }
        let body_eff = self.infer.flatten_effect_row_id(self.cur_eff);
        let remaining_eff = self.discharge_with_effects(body_eff, &state.handled_ops);
        self.cur_eff = state.outer_eff;
        self.add_effect(remaining_eff, state.pos)?;
        for (heff, hpos) in state.handler_effs {
            self.add_effect(heff, hpos)?;
        }
        Ok(())
    }

    fn run_expr_machine(
        &mut self,
        stack: &mut Vec<ExprFrame>,
        vals: &mut Vec<(TypeId, bool)>,
    ) -> Result<(), TypeError> {
        while let Some(frame) = stack.pop() {
            match frame {
                ExprFrame::EnterExpr(id, in_tail) => {
                    let pos = self.ir.expr_pos(id);
                    self.check_type_budget(pos)?;
                    match self.ir.expr(id) {
                        ExprNode::Int(_) => vals.push((TypeId::INT, true)),
                        ExprNode::Float(_) => vals.push((TypeId::FLOAT, true)),
                        ExprNode::Bool(_) => vals.push((TypeId::BOOL, true)),
                        ExprNode::Unit => vals.push((TypeId::UNIT, true)),
                        ExprNode::Text(_) => vals.push((TypeId::TEXT, true)),
                        ExprNode::Char(_) => vals.push((TypeId::CHAR, true)),
                        ExprNode::Nil => {
                            let fv = self.infer.fresh_id();
                            let ty = self.infer.arena.intern_option(fv);
                            vals.push((ty, true));
                        }
                        ExprNode::Var(name, origin) => {
                            let ty = self.var(name, origin, pos)?;
                            vals.push((ty, true));
                        }
                        ExprNode::If {
                            cond,
                            then_br,
                            else_br,
                        } => {
                            stack.push(ExprFrame::IfAfterCond {
                                cond_pos: self.ir.expr_pos(cond),
                                then_br,
                                else_br,
                                in_tail,
                            });
                            stack.push(ExprFrame::EnterExpr(cond, false));
                        }
                        ExprNode::Cond {
                            clauses_start,
                            clauses_len,
                            default,
                        } => {
                            let state = Box::new(CondState {
                                clauses_start,
                                clauses_len,
                                default,
                                idx: 0,
                                in_tail,
                                results: Vec::with_capacity(clauses_len as usize),
                                any_exit: false,
                            });
                            self.push_cond_step(state, stack);
                        }
                        ExprNode::Let {
                            binds_start,
                            binds_len,
                            body,
                        } => {
                            let env_mark = self.env.mark();
                            let state = Box::new(LetState {
                                binds_start,
                                binds_len,
                                body,
                                idx: 0,
                                env_mark,
                                in_tail,
                            });
                            self.push_let_step(state, stack);
                        }
                        ExprNode::Loop {
                            binds_start,
                            binds_len,
                            body,
                        } => {
                            let env_mark = self.env.mark();
                            let state = Box::new(LoopState {
                                binds_start,
                                binds_len,
                                body,
                                idx: 0,
                                env_mark,
                                bind_types: Vec::with_capacity(binds_len as usize),
                                pos,
                            });
                            self.push_loop_step(state, stack);
                        }
                        ExprNode::Recur {
                            args_start,
                            args_len,
                        } => {
                            if !in_tail {
                                return Err(TypeError {
                                    msg: "`recur` is only valid in tail position".to_string(),
                                    pos,
                                    def_idx: None,
                                    kind: crate::diag::DiagnosticKind::Type,
                                });
                            }
                            let Some(target) = self.recur_targets.last_mut() else {
                                return Err(TypeError {
                                    msg: "`recur` has no enclosing `loop` or `fn`".to_string(),
                                    pos,
                                    def_idx: None,
                                    kind: crate::diag::DiagnosticKind::Type,
                                });
                            };
                            target.used = true;
                            let expected = target.param_types.clone();
                            let is_fn = target.is_fn;
                            if args_len as usize != expected.len() {
                                let what = if is_fn {
                                    "fn parameters"
                                } else {
                                    "loop bindings"
                                };
                                return Err(TypeError {
                                    msg: format!(
                                        "`recur` expects {} arguments to match {what}, found {}",
                                        expected.len(),
                                        args_len
                                    ),
                                    pos,
                                    def_idx: None,
                                    kind: crate::diag::DiagnosticKind::Type,
                                });
                            }
                            stack.push(ExprFrame::RecurFinish {
                                args_start,
                                args_len,
                                expected,
                            });
                            for &arg in self.ir.expr_slice(args_start, args_len).iter().rev() {
                                stack.push(ExprFrame::EnterExpr(arg, false));
                            }
                        }
                        ExprNode::Match {
                            scrutinee,
                            arms_start,
                            arms_len,
                        } => {
                            stack.push(ExprFrame::MatchAfterScrutinee {
                                arms_start,
                                arms_len,
                                pos,
                                in_tail,
                            });
                            stack.push(ExprFrame::EnterExpr(scrutinee, false));
                        }
                        ExprNode::Fail(inner) => {
                            stack.push(ExprFrame::FailAfter(pos));
                            stack.push(ExprFrame::EnterExpr(inner, false));
                        }
                        ExprNode::Finally { body, cleanup } => {
                            stack.push(ExprFrame::FinallyAfterBody(cleanup));
                            stack.push(ExprFrame::EnterExpr(body, false));
                        }
                        ExprNode::With {
                            handlers_start,
                            handlers_len,
                            body,
                        } => {
                            let state = Box::new(WithState {
                                handlers_start,
                                handlers_len,
                                body,
                                idx: 0,
                                pos,
                                outer_eff: EffectRowId::PURE,
                                handled_ops: BTreeSet::new(),
                                handler_effs: Vec::with_capacity(handlers_len as usize),
                                specialized: Vec::new(),
                            });
                            self.push_with_step(state, stack)?;
                        }
                        ExprNode::Try(inner) => {
                            stack.push(ExprFrame::TryAfter {
                                inner_pos: self.ir.expr_pos(inner),
                                pos,
                            });
                            stack.push(ExprFrame::EnterExpr(inner, false));
                        }
                        ExprNode::Decode { hint, expr } => {
                            let target_ty = self.resolve_hint(
                                hint,
                                &mut BTreeMap::new(),
                                &mut BTreeMap::new(),
                            )?;
                            stack.push(ExprFrame::DecodeAfter {
                                expr_id: id,
                                target_ty,
                                arg_pos: self.ir.expr_pos(expr),
                                pos,
                            });
                            stack.push(ExprFrame::EnterExpr(expr, false));
                        }
                        ExprNode::Encode(expr) => {
                            stack.push(ExprFrame::EncodeAfter { expr_id: id, pos });
                            stack.push(ExprFrame::EnterExpr(expr, false));
                        }
                        ExprNode::Recover {
                            body,
                            arms_start,
                            arms_len,
                        } => {
                            let outer_eff = std::mem::replace(&mut self.cur_eff, EffectRowId::PURE);
                            stack.push(ExprFrame::RecoverAfterBody {
                                outer_eff,
                                arms_start,
                                arms_len,
                                pos,
                                in_tail,
                            });
                            stack.push(ExprFrame::EnterExpr(body, false));
                        }
                        ExprNode::Call {
                            args_start,
                            args_len,
                        } => {
                            self.enter_call(args_start, args_len, pos, stack)?;
                        }
                        ExprNode::List {
                            elems_start,
                            elems_len,
                        } => {
                            stack.push(ExprFrame::ListFinish {
                                elems_start,
                                elems_len,
                                is_set: false,
                                pos,
                            });
                            for &e in self.ir.expr_slice(elems_start, elems_len).iter().rev() {
                                stack.push(ExprFrame::EnterExpr(e, false));
                            }
                        }
                        ExprNode::Set {
                            elems_start,
                            elems_len,
                        } => {
                            stack.push(ExprFrame::ListFinish {
                                elems_start,
                                elems_len,
                                is_set: true,
                                pos,
                            });
                            for &e in self.ir.expr_slice(elems_start, elems_len).iter().rev() {
                                stack.push(ExprFrame::EnterExpr(e, false));
                            }
                        }
                        ExprNode::Map {
                            pairs_start,
                            pairs_len,
                        } => {
                            stack.push(ExprFrame::MapFinish {
                                pairs_start,
                                pairs_len,
                                pos,
                            });
                            for &(k, v) in
                                self.ir.expr_pair_slice(pairs_start, pairs_len).iter().rev()
                            {
                                stack.push(ExprFrame::EnterExpr(v, false));
                                stack.push(ExprFrame::EnterExpr(k, false));
                            }
                        }
                        ExprNode::Record {
                            fields_start,
                            fields_len,
                        } => {
                            stack.push(ExprFrame::RecordFinish {
                                fields_start,
                                fields_len,
                            });
                            for &(_, v) in self
                                .ir
                                .field_expr_slice(fields_start, fields_len)
                                .iter()
                                .rev()
                            {
                                stack.push(ExprFrame::EnterExpr(v, false));
                            }
                        }
                        ExprNode::GetField { target, field } => {
                            stack.push(ExprFrame::GetFieldFinish {
                                rec_pos: self.ir.expr_pos(target),
                                field,
                            });
                            stack.push(ExprFrame::EnterExpr(target, false));
                        }
                        ExprNode::SetFields {
                            target,
                            updates_start,
                            updates_len,
                        } => {
                            stack.push(ExprFrame::SetFieldsFinish {
                                rec_pos: self.ir.expr_pos(target),
                                updates_start,
                                updates_len,
                            });
                            for &(_, v) in self
                                .ir
                                .field_expr_slice(updates_start, updates_len)
                                .iter()
                                .rev()
                            {
                                stack.push(ExprFrame::EnterExpr(v, false));
                            }
                            stack.push(ExprFrame::EnterExpr(target, false));
                        }
                        ExprNode::UpdateField {
                            target,
                            field,
                            func,
                        } => {
                            stack.push(ExprFrame::UpdateFieldAfterRec {
                                rec_pos: self.ir.expr_pos(target),
                                field,
                                func,
                            });
                            stack.push(ExprFrame::EnterExpr(target, false));
                        }
                        ExprNode::Tuple {
                            elems_start,
                            elems_len,
                        } => {
                            stack.push(ExprFrame::TupleFinish { elems_len });
                            for &e in self.ir.expr_slice(elems_start, elems_len).iter().rev() {
                                stack.push(ExprFrame::EnterExpr(e, false));
                            }
                        }
                        ExprNode::Variant {
                            enum_id,
                            tag,
                            payload,
                        } => {
                            let (enum_ty, expected_opt) =
                                self.resolve_variant_types(enum_id, tag)?;
                            let enum_name = self.ir.str(self.ir.enum_def(enum_id).name);
                            let tag_str = self.ir.str(tag);
                            match (expected_opt, payload) {
                                (Some(Some(expected)), Some(expr)) => {
                                    stack.push(ExprFrame::VariantAfterPayload {
                                        enum_ty,
                                        expected,
                                        payload_pos: self.ir.expr_pos(expr),
                                    });
                                    stack.push(ExprFrame::EnterExpr(expr, false));
                                }
                                (Some(None), None) => {
                                    vals.push((enum_ty, true));
                                }
                                (Some(Some(_)), None) => {
                                    return Err(TypeError {
                                        msg: format!(
                                            "variant `{enum_name}/{tag_str}` requires a payload"
                                        ),
                                        pos,
                                        def_idx: None,
                                        kind: crate::diag::DiagnosticKind::Type,
                                    });
                                }
                                (Some(None), Some(expr)) => {
                                    return Err(TypeError {
                                        msg: format!(
                                            "variant `{enum_name}/{tag_str}` takes no payload"
                                        ),
                                        pos: self.ir.expr_pos(expr),
                                        def_idx: None,
                                        kind: crate::diag::DiagnosticKind::Type,
                                    });
                                }
                                (None, _) => {
                                    return Err(TypeError {
                                        msg: format!("unknown variant `{enum_name}/{tag_str}`"),
                                        pos,
                                        def_idx: None,
                                        kind: crate::diag::DiagnosticKind::Type,
                                    });
                                }
                            }
                        }
                        ExprNode::Lambda(lam_id) => {
                            self.push_lambda_frame(
                                lam_id,
                                None,
                                #[cfg(feature = "modules")]
                                None,
                                stack,
                            );
                        }
                        ExprNode::Lazy(inner) => {
                            let prev_eff = std::mem::replace(&mut self.cur_eff, EffectRowId::PURE);
                            let prev_try = self.fn_try_used.take();
                            let prev_recur = std::mem::take(&mut self.recur_targets);
                            stack.push(ExprFrame::LazyAfterBody {
                                prev_eff,
                                prev_try,
                                prev_recur,
                                pos,
                            });
                            stack.push(ExprFrame::EnterExpr(inner, false));
                        }
                    }
                }
                ExprFrame::IfAfterCond {
                    cond_pos,
                    then_br,
                    else_br,
                    in_tail,
                } => {
                    let (ct, _) = vals.pop().expect("if cond");
                    self.expect(TypeId::BOOL, ct, cond_pos)?;
                    stack.push(ExprFrame::IfAfterThen { else_br, in_tail });
                    stack.push(ExprFrame::EnterExpr(then_br, in_tail));
                }
                ExprFrame::IfAfterThen { else_br, in_tail } => {
                    stack.push(ExprFrame::IfAfterElse {
                        else_pos: self.ir.expr_pos(else_br),
                    });
                    stack.push(ExprFrame::EnterExpr(else_br, in_tail));
                }
                ExprFrame::IfAfterElse { else_pos } => {
                    let (ft, f_exit) = vals.pop().expect("if else");
                    let (tt, t_exit) = vals.pop().expect("if then");
                    let ty = self.join_id(tt, ft, else_pos)?;
                    vals.push((ty, t_exit || f_exit));
                }
                ExprFrame::CondAfterTest(state, test_pos) => {
                    let (ct, _) = vals.pop().expect("cond test");
                    self.expect(TypeId::BOOL, ct, test_pos)?;
                    let (_, result) = self
                        .ir
                        .expr_pair_slice(state.clauses_start, state.clauses_len)
                        [state.idx as usize];
                    let in_tail = state.in_tail;
                    stack.push(ExprFrame::CondAfterResult(state));
                    stack.push(ExprFrame::EnterExpr(result, in_tail));
                }
                ExprFrame::CondAfterResult(mut state) => {
                    let (rt, r_exit) = vals.pop().expect("cond result");
                    state.any_exit |= r_exit;
                    state.results.push(rt);
                    state.idx += 1;
                    self.push_cond_step(state, stack);
                }
                ExprFrame::CondFinish(state) => {
                    let (mut joined, d_exit) = vals.pop().expect("cond default");
                    let any_exit = state.any_exit || d_exit;
                    let mut rest_pos = self.ir.expr_pos(state.default);
                    let clauses = self
                        .ir
                        .expr_pair_slice(state.clauses_start, state.clauses_len);
                    for (&(test, _), &ty) in clauses.iter().zip(&state.results).rev() {
                        joined = self.join_id(ty, joined, rest_pos)?;
                        rest_pos = self.ir.expr_pos(test);
                    }
                    vals.push((joined, any_exit));
                }
                ExprFrame::LetAfterLambdaBind {
                    mut state,
                    name,
                    origin,
                    c_mark,
                } => {
                    let (vt, _) = vals.pop().expect("let lambda val");
                    let scheme = self.generalize_let(vt, c_mark)?;
                    self.env.bind(name, origin, scheme);
                    state.idx += 1;
                    self.push_let_step(state, stack);
                }
                ExprFrame::LetAfterBind {
                    mut state,
                    pat,
                    val_pos,
                } => {
                    let (vt, _) = vals.pop().expect("let val");
                    let pt = self.infer_pat(pat)?;
                    self.expect(pt, vt, val_pos)?;
                    state.idx += 1;
                    self.push_let_step(state, stack);
                }
                ExprFrame::ExitEnv(mark) => {
                    self.env.exit_scope(mark);
                }
                ExprFrame::LoopAfterBind {
                    mut state,
                    pat,
                    val_pos,
                } => {
                    let (vt, _) = vals.pop().expect("loop val");
                    let pt = self.infer_pat(pat)?;
                    self.expect(pt, vt, val_pos)?;
                    state.bind_types.push(pt);
                    state.idx += 1;
                    self.push_loop_step(state, stack);
                }
                ExprFrame::LoopAfterBody { env_mark, pos } => {
                    self.recur_targets.pop();
                    self.env.exit_scope(env_mark);
                    let (ty, can_exit) = vals.pop().expect("loop body");
                    if !can_exit {
                        return Err(TypeError {
                            msg: "loop has no exit path: every branch ends in `recur`".to_string(),
                            pos,
                            def_idx: None,
                            kind: crate::diag::DiagnosticKind::Type,
                        });
                    }
                    vals.push((ty, true));
                }
                ExprFrame::RecurFinish {
                    args_start,
                    args_len,
                    expected,
                } => {
                    let n = args_len as usize;
                    let start = vals.len() - n;
                    let arg_vals: Vec<(TypeId, bool)> = vals.drain(start..).collect();
                    let args = self.ir.expr_slice(args_start, args_len);
                    for ((&arg_id, (at, _)), &exp) in args.iter().zip(arg_vals).zip(&expected) {
                        self.expect(exp, at, self.ir.expr_pos(arg_id))?;
                    }
                    vals.push((self.infer.fresh_id(), false));
                }
                ExprFrame::MatchAfterScrutinee {
                    arms_start,
                    arms_len,
                    pos,
                    in_tail,
                } => {
                    let (st, _) = vals.pop().expect("match scrutinee");
                    let state = Box::new(MatchState {
                        scrutinee_ty: st,
                        arms_start,
                        arms_len,
                        idx: 0,
                        result: None,
                        any_exit: false,
                        pos,
                        in_tail,
                    });
                    self.push_match_step(state, stack, vals)?;
                }
                ExprFrame::MatchAfterGuard {
                    state,
                    env_mark,
                    guard_pos,
                    body,
                    body_pos,
                } => {
                    let (gt, _) = vals.pop().expect("match guard");
                    self.expect(TypeId::BOOL, gt, guard_pos)?;
                    let in_tail = state.in_tail;
                    stack.push(ExprFrame::MatchAfterArm {
                        state,
                        env_mark,
                        body_pos,
                    });
                    stack.push(ExprFrame::EnterExpr(body, in_tail));
                }
                ExprFrame::MatchAfterArm {
                    mut state,
                    env_mark,
                    body_pos,
                } => {
                    self.env.exit_scope(env_mark);
                    let (bt, b_exit) = vals.pop().expect("match arm");
                    state.any_exit |= b_exit;
                    state.result = Some(match state.result {
                        None => bt,
                        Some(prev) => self.join_id(prev, bt, body_pos)?,
                    });
                    state.idx += 1;
                    self.push_match_step(state, stack, vals)?;
                }
                ExprFrame::FailAfter(pos) => {
                    let (err_ty, _) = vals.pop().expect("fail arg");
                    let origin = EffectOrigin {
                        call: Arc::from("fail"),
                        pos,
                    };
                    let eff = self
                        .infer
                        .arena
                        .intern_effect_row(ArenaEffectRow::fail(err_ty, Some(origin)));
                    self.add_effect(eff, pos)?;
                    vals.push((self.infer.fresh_id(), true));
                }
                ExprFrame::FinallyAfterBody(cleanup) => {
                    stack.push(ExprFrame::FinallyAfterCleanup);
                    stack.push(ExprFrame::EnterExpr(cleanup, false));
                }
                ExprFrame::WithAfterHandler {
                    state,
                    target,
                    op_pos,
                    handler_pos,
                } => {
                    let (fn_ty, _) = vals.pop().expect("with handler");
                    self.finish_with_handler(state, target, op_pos, handler_pos, fn_ty, stack)?;
                }
                ExprFrame::WithAfterBody(state) => {
                    let (body_ty, body_exit) = vals.pop().expect("with body");
                    self.finish_with_body(*state)?;
                    vals.push((body_ty, body_exit));
                }
                ExprFrame::FinallyAfterCleanup => {
                    let _ = vals.pop().expect("finally cleanup");
                    let (body_ty, _) = vals.pop().expect("finally body");
                    vals.push((body_ty, true));
                }
                ExprFrame::TryAfter { inner_pos, pos } => {
                    let (inner_ty, _) = vals.pop().expect("try inner");
                    let ok_ty = self.infer.fresh_id();
                    let opt_ty = self.infer.arena.intern_option(ok_ty);
                    self.expect(opt_ty, inner_ty, inner_pos)?;
                    let Some(flag) = self.fn_try_used.as_mut() else {
                        return Err(TypeError {
                            msg: "`?` can only be used inside a `fn`".to_string(),
                            pos,
                            def_idx: None,
                            kind: crate::diag::DiagnosticKind::Type,
                        });
                    };
                    *flag = true;
                    vals.push((ok_ty, true));
                }
                ExprFrame::DecodeAfter {
                    expr_id,
                    target_ty,
                    arg_pos,
                    pos,
                } => {
                    let (arg_ty, _) = vals.pop().expect("decode arg");
                    self.expect(TypeId::DYN, arg_ty, arg_pos)?;
                    self.codec_sites
                        .push((expr_id, target_ty, pos, self.current_def, "decode"));
                    let err_ty = intern_decode_error_type(&mut self.infer.arena);
                    let res_ty = self.infer.arena.intern_result(target_ty, err_ty);
                    vals.push((res_ty, true));
                }
                ExprFrame::EncodeAfter { expr_id, pos } => {
                    let (arg_ty, _) = vals.pop().expect("encode arg");
                    self.codec_sites
                        .push((expr_id, arg_ty, pos, self.current_def, "encode"));
                    vals.push((TypeId::DYN, true));
                }
                ExprFrame::RecoverAfterBody {
                    outer_eff,
                    arms_start,
                    arms_len,
                    pos,
                    in_tail,
                } => {
                    let (expr_ty, _) = vals.pop().expect("recover body");
                    let raw_expr_eff = std::mem::replace(&mut self.cur_eff, EffectRowId::PURE);
                    let expr_eff_id = self.infer.resolve_effect_row_id(raw_expr_eff);
                    let expr_eff = self.infer.arena.effect_row(expr_eff_id).clone();
                    let single_closed_fail = expr_eff.fails.len() == 1 && expr_eff.tail.is_none();
                    let state = Box::new(RecoverState {
                        outer_eff,
                        expr_eff,
                        single_closed_fail,
                        result_ty: expr_ty,
                        can_exit: true,
                        handler_eff: EffectRowId::PURE,
                        arm_pats: Vec::with_capacity(arms_len as usize),
                        arms_start,
                        arms_len,
                        idx: 0,
                        pos,
                        in_tail,
                    });
                    self.push_recover_step(state, stack, vals)?;
                }
                ExprFrame::RecoverAfterArm {
                    mut state,
                    env_mark,
                    pat,
                    pat_ty,
                    body_pos,
                } => {
                    let (body_ty, arm_exit) = vals.pop().expect("recover arm");
                    let arm_eff = std::mem::replace(&mut self.cur_eff, EffectRowId::PURE);
                    self.env.exit_scope(env_mark);
                    self.expect(state.result_ty, body_ty, body_pos)?;
                    state.result_ty = self.infer.resolve_id(state.result_ty);
                    state.can_exit = state.can_exit || arm_exit;
                    if arm_eff != EffectRowId::PURE {
                        state.handler_eff = match self
                            .infer
                            .union_effect_rows_id(state.handler_eff, arm_eff)
                        {
                            Ok(merged) => merged,
                            Err(UnifyError::TypeBudgetExceeded) => {
                                return Err(self.type_budget_err(body_pos));
                            }
                            Err(UnifyError::EffectMismatch { effect, origin }) => {
                                return Err(Self::format_effect_mismatch(effect, origin, body_pos));
                            }
                            Err(_) => {
                                return Err(TypeError {
                                    msg: "effect mismatch".to_string(),
                                    pos: body_pos,
                                    def_idx: None,
                                    kind: crate::diag::DiagnosticKind::Type,
                                });
                            }
                        };
                    }
                    let mut resolved_pat_ty = self.infer.resolve_id(pat_ty);
                    let pat_pos = self.ir.pat_pos(pat);
                    if !state.single_closed_fail && pat_needs_type_check_ir(self.ir, pat) {
                        if state.expr_eff.tail.is_none() {
                            let mut matching_fails = Vec::new();
                            for fe in &state.expr_eff.fails {
                                let fty = self.infer.resolve_id(fe.ty);
                                if type_matches_fail_shape_id(
                                    &self.infer.arena,
                                    resolved_pat_ty,
                                    fty,
                                ) {
                                    matching_fails.push(fty);
                                }
                            }
                            if matching_fails.len() == 1 {
                                self.expect(matching_fails[0], pat_ty, pat_pos)?;
                                resolved_pat_ty = self.infer.resolve_id(pat_ty);
                            } else if state.expr_eff.has_io()
                                && state.expr_eff.fails.is_empty()
                                && matches!(self.ir.pat(pat), PatNode::Var(_, _))
                                && matches!(
                                    self.infer.arena.node(resolved_pat_ty),
                                    TypeNode::Var(_)
                                )
                            {
                                self.expect(TypeId::TEXT, pat_ty, pat_pos)?;
                                resolved_pat_ty = self.infer.resolve_id(pat_ty);
                            }
                        }
                        let has_possible_fail = !state.expr_eff.fails.is_empty()
                            || state.expr_eff.tail.is_some()
                            || state.expr_eff.has_io();
                        if matches!(self.ir.pat(pat), PatNode::Var(_, _))
                            && matches!(self.infer.arena.node(resolved_pat_ty), TypeNode::Var(_))
                            && has_possible_fail
                        {
                            return Err(TypeError {
                                msg: "ambiguous failure variable pattern in `recover`: multiple failure types are possible; match a specific pattern or use `_`".to_string(),
                                pos: pat_pos,
                                def_idx: None,
                                kind: crate::diag::DiagnosticKind::Type,
                            });
                        }
                        match crate::signature::boundary_type_for_recover_id(
                            &self.infer.arena,
                            Some(self.aliases),
                            resolved_pat_ty,
                        ) {
                            Ok(bt) => {
                                self.recover_pat_types.insert(pat, bt);
                            }
                            Err(crate::signature::BoundaryReject::TooLarge) => {
                                return Err(self.type_budget_err(pat_pos));
                            }
                            Err(_) if pat_binds_vars_ir(self.ir, pat) && has_possible_fail => {
                                return Err(TypeError {
                                    msg: "ambiguous failure pattern in `recover`: pattern bindings require a concrete boundary failure type".to_string(),
                                    pos: pat_pos,
                                    def_idx: None,
                                    kind: crate::diag::DiagnosticKind::Type,
                                });
                            }
                            Err(_) => {}
                        }
                    }
                    state.arm_pats.push((pat, resolved_pat_ty));
                    state.idx += 1;
                    self.push_recover_step(state, stack, vals)?;
                }
                ExprFrame::CallFinish(kind) => {
                    let ty = self.finish_call(kind, vals)?;
                    vals.push((ty, true));
                }
                ExprFrame::AssocFinish {
                    args_start,
                    args_len,
                    k,
                    v,
                    map_ty,
                } => {
                    let n = args_len as usize - 1;
                    let start = vals.len() - n;
                    let arg_vals: Vec<(TypeId, bool)> = vals.drain(start..).collect();
                    let args = &self.ir.expr_slice(args_start, args_len)[1..];
                    self.expect(map_ty, arg_vals[0].0, self.ir.expr_pos(args[0]))?;
                    let mut i = 1;
                    while i + 1 < args.len() {
                        self.expect(k, arg_vals[i].0, self.ir.expr_pos(args[i]))?;
                        self.expect(v, arg_vals[i + 1].0, self.ir.expr_pos(args[i + 1]))?;
                        i += 2;
                    }
                    vals.push((map_ty, true));
                }
                ExprFrame::DissocFinish {
                    args_start,
                    args_len,
                    k,
                    map_ty,
                } => {
                    let n = args_len as usize - 1;
                    let start = vals.len() - n;
                    let arg_vals: Vec<(TypeId, bool)> = vals.drain(start..).collect();
                    let args = &self.ir.expr_slice(args_start, args_len)[1..];
                    self.expect(map_ty, arg_vals[0].0, self.ir.expr_pos(args[0]))?;
                    for (&key_id, (kt, _)) in args[1..].iter().zip(&arg_vals[1..]) {
                        self.expect(k, *kt, self.ir.expr_pos(key_id))?;
                    }
                    vals.push((map_ty, true));
                }
                ExprFrame::MergeFinish {
                    args_start,
                    args_len,
                    map_ty,
                } => {
                    let n = args_len as usize - 1;
                    let start = vals.len() - n;
                    let arg_vals: Vec<(TypeId, bool)> = vals.drain(start..).collect();
                    let args = &self.ir.expr_slice(args_start, args_len)[1..];
                    for (&m_id, (mt, _)) in args.iter().zip(arg_vals) {
                        self.expect(map_ty, mt, self.ir.expr_pos(m_id))?;
                    }
                    vals.push((map_ty, true));
                }
                ExprFrame::ListFinish {
                    elems_start,
                    elems_len,
                    is_set,
                    pos,
                } => {
                    let n = elems_len as usize;
                    let start = vals.len() - n;
                    let elem_vals: Vec<(TypeId, bool)> = vals.drain(start..).collect();
                    let elem = self.infer.fresh_id();
                    for (&e_id, (et, _)) in self
                        .ir
                        .expr_slice(elems_start, elems_len)
                        .iter()
                        .zip(elem_vals)
                    {
                        self.expect(elem, et, self.ir.expr_pos(e_id))?;
                    }
                    let ty = if is_set {
                        self.require(elem, pos, Want::Key("set members"));
                        self.infer.arena.intern_set(elem)
                    } else {
                        self.infer.arena.intern_list(elem)
                    };
                    vals.push((ty, true));
                }
                ExprFrame::MapFinish {
                    pairs_start,
                    pairs_len,
                    pos,
                } => {
                    let n = pairs_len as usize * 2;
                    let start = vals.len() - n;
                    let pair_vals: Vec<(TypeId, bool)> = vals.drain(start..).collect();
                    let k = self.infer.fresh_id();
                    let v = self.infer.fresh_id();
                    let pairs = self.ir.expr_pair_slice(pairs_start, pairs_len);
                    for (idx, &(k_id, v_id)) in pairs.iter().enumerate() {
                        let kt = pair_vals[idx * 2].0;
                        let vt = pair_vals[idx * 2 + 1].0;
                        self.expect(k, kt, self.ir.expr_pos(k_id))?;
                        self.expect(v, vt, self.ir.expr_pos(v_id))?;
                    }
                    self.require(k, pos, Want::Key("map keys"));
                    let ty = self.infer.arena.intern_map(k, v);
                    vals.push((ty, true));
                }
                ExprFrame::RecordFinish {
                    fields_start,
                    fields_len,
                } => {
                    let n = fields_len as usize;
                    let start = vals.len() - n;
                    let field_vals: Vec<(TypeId, bool)> = vals.drain(start..).collect();
                    let fdefs = self.ir.field_expr_slice(fields_start, fields_len);
                    let mut fields: Vec<(NameId, TypeId)> = Vec::with_capacity(n);
                    for (&(fname, _), (vt, _)) in fdefs.iter().zip(field_vals) {
                        let nid = self.infer.arena.intern_arc_name(self.ir.str_arc(fname));
                        fields.push((nid, vt));
                    }
                    let ty = self.infer.arena.intern_record(&fields, None);
                    vals.push((ty, true));
                }
                ExprFrame::GetFieldFinish { rec_pos, field } => {
                    let (rec_ty, _) = vals.pop().expect("getfield target");
                    let val_ty = self.infer.fresh_id();
                    let tail = self.infer.fresh_var();
                    let nid = self.infer.arena.intern_arc_name(self.ir.str_arc(field));
                    let want = self
                        .infer
                        .arena
                        .intern_record_sorted(&[(nid, val_ty)], Some(tail));
                    self.expect(want, rec_ty, rec_pos)?;
                    vals.push((val_ty, true));
                }
                ExprFrame::SetFieldsFinish {
                    rec_pos,
                    updates_start,
                    updates_len,
                } => {
                    let n = updates_len as usize;
                    let start = vals.len() - n;
                    let upd_vals: Vec<(TypeId, bool)> = vals.drain(start..).collect();
                    let (rec_ty, _) = vals.pop().expect("setfields target");
                    let udefs = self.ir.field_expr_slice(updates_start, updates_len);
                    let mut req: Vec<(NameId, TypeId)> = Vec::with_capacity(n);
                    let mut checks = Vec::with_capacity(n);
                    for (&(field, val_id), (vt, _)) in udefs.iter().zip(upd_vals) {
                        let expected_ty = self.infer.fresh_id();
                        let nid = self.infer.arena.intern_arc_name(self.ir.str_arc(field));
                        req.push((nid, expected_ty));
                        checks.push((expected_ty, vt, self.ir.expr_pos(val_id)));
                    }
                    let tail = self.infer.fresh_var();
                    let want = self.infer.arena.intern_record(&req, Some(tail));
                    self.expect(want, rec_ty, rec_pos)?;
                    for (expected_ty, vt, vpos) in checks {
                        self.expect(expected_ty, vt, vpos)?;
                    }
                    vals.push((rec_ty, true));
                }
                ExprFrame::UpdateFieldAfterRec {
                    rec_pos,
                    field,
                    func,
                } => {
                    let (rec_ty, _) = vals.pop().expect("updatefield target");
                    let field_ty = self.infer.fresh_id();
                    let tail = self.infer.fresh_var();
                    let nid = self.infer.arena.intern_arc_name(self.ir.str_arc(field));
                    let want = self
                        .infer
                        .arena
                        .intern_record_sorted(&[(nid, field_ty)], Some(tail));
                    self.expect(want, rec_ty, rec_pos)?;
                    stack.push(ExprFrame::UpdateFieldAfterFunc {
                        rec_ty,
                        field_ty,
                        func_pos: self.ir.expr_pos(func),
                    });
                    stack.push(ExprFrame::EnterExpr(func, false));
                }
                ExprFrame::UpdateFieldAfterFunc {
                    rec_ty,
                    field_ty,
                    func_pos,
                } => {
                    let (func_ty, _) = vals.pop().expect("updatefield func");
                    let eff_var = self.infer.fresh_effect_var();
                    let eff = self
                        .infer
                        .arena
                        .intern_effect_row(ArenaEffectRow::open(eff_var));
                    let expected_fn = self.infer.arena.intern_fn(&[field_ty], field_ty, eff);
                    self.expect(expected_fn, func_ty, func_pos)?;
                    self.add_effect(eff, func_pos)?;
                    vals.push((rec_ty, true));
                }
                ExprFrame::TupleFinish { elems_len } => {
                    let n = elems_len as usize;
                    let start = vals.len() - n;
                    let elems: Vec<TypeId> = vals.drain(start..).map(|(t, _)| t).collect();
                    let ty = self.infer.arena.intern_tuple(&elems);
                    vals.push((ty, true));
                }
                ExprFrame::VariantAfterPayload {
                    enum_ty,
                    expected,
                    payload_pos,
                } => {
                    let (actual, _) = vals.pop().expect("variant payload");
                    self.expect(expected, actual, payload_pos)?;
                    vals.push((enum_ty, true));
                }
                ExprFrame::LambdaAfterBody(state) => {
                    let body_eff = std::mem::replace(&mut self.cur_eff, state.prev_eff);
                    let used_try =
                        std::mem::replace(&mut self.fn_try_used, state.prev_try).unwrap_or(false);
                    let target = self.recur_targets.pop().expect("fn recur target");
                    self.env.exit_scope(state.env_mark);
                    let (ret, can_exit) = vals.pop().expect("lambda body");
                    let lam = self.ir.lambda(state.lam_id);
                    let body_pos = self.ir.expr_pos(lam.body);
                    if target.used && !can_exit {
                        return Err(TypeError {
                            msg: "fn has no exit path: every branch ends in `recur`".to_string(),
                            pos: lam.pos,
                            def_idx: None,
                            kind: crate::diag::DiagnosticKind::Type,
                        });
                    }
                    if used_try {
                        let opt_inner = self.infer.fresh_id();
                        let opt_ty = self.infer.arena.intern_option(opt_inner);
                        self.expect(opt_ty, ret, body_pos)?;
                    }
                    #[cfg(feature = "modules")]
                    if let Some(sig_check) = state.sig_check {
                        self.expect(sig_check.sig_ret, ret, body_pos)?;
                        if body_eff != EffectRowId::PURE {
                            self.expect_effects(sig_check.sig_eff, body_eff, body_pos)?;
                            self.lambda_effs.push((state.lam_id, body_eff));
                        }
                        vals.push((TypeId::UNIT, true));
                        continue;
                    }
                    let mut fn_skolems: BTreeMap<StrId, (u32, TypeId)> = BTreeMap::new();
                    let mut fn_rigid_effs: BTreeMap<StrId, u32> = BTreeMap::new();
                    let ir_params = self.ir.param_slice(lam.params_start, lam.params_len);
                    for (p, &t) in ir_params.iter().zip(&state.params) {
                        if let Some(h) = p.hint {
                            let ht = self.resolve_hint(h, &mut fn_skolems, &mut fn_rigid_effs)?;
                            let res = if let Some(budget) = self.budget.as_deref_mut() {
                                self.infer.unify_id_with_budget(t, ht, budget)
                            } else {
                                self.infer.unify_id(t, ht)
                            };
                            match res {
                                Ok(()) => self.check_type_budget(p.pos)?,
                                Err(UnifyError::TypeBudgetExceeded) => {
                                    return Err(self.type_budget_err(p.pos));
                                }
                                Err(UnifyError::CompileBudgetExceeded) => {
                                    return Err(self.compile_budget_err(p.pos));
                                }
                                Err(_) => {
                                    let name = format_hint_ir(self.ir, self.aliases.ir(), h);
                                    let rt = self.infer.resolve_id(t);
                                    return Err(TypeError {
                                        msg: format!(
                                            "`{}` is hinted ^{name} but is used as {}",
                                            self.ir.str(p.name),
                                            self.infer.arena.render_type_for_diagnostic(rt)
                                        ),
                                        pos: p.pos,
                                        def_idx: None,
                                        kind: crate::diag::DiagnosticKind::Type,
                                    });
                                }
                            }
                        }
                    }
                    if let Some(h) = lam.ret_hint {
                        let ht = self.resolve_hint(h, &mut fn_skolems, &mut fn_rigid_effs)?;
                        let res = if let Some(budget) = self.budget.as_deref_mut() {
                            self.infer.unify_id_with_budget(ret, ht, budget)
                        } else {
                            self.infer.unify_id(ret, ht)
                        };
                        match res {
                            Ok(()) => self.check_type_budget(body_pos)?,
                            Err(UnifyError::TypeBudgetExceeded) => {
                                return Err(self.type_budget_err(body_pos));
                            }
                            Err(UnifyError::CompileBudgetExceeded) => {
                                return Err(self.compile_budget_err(body_pos));
                            }
                            Err(_) => {
                                let name = format_hint_ir(self.ir, self.aliases.ir(), h);
                                let rt = self.infer.resolve_id(ret);
                                return Err(TypeError {
                                    msg: format!(
                                        "the result is hinted ^{name} but the body returns {}",
                                        self.infer.arena.render_type_for_diagnostic(rt)
                                    ),
                                    pos: body_pos,
                                    def_idx: None,
                                    kind: crate::diag::DiagnosticKind::Type,
                                });
                            }
                        }
                    }
                    let (final_params, final_ret, resolved_eff) = if !fn_skolems.is_empty()
                        || !fn_rigid_effs.is_empty()
                    {
                        self.check_inline_rigid_escape(&fn_skolems, &fn_rigid_effs, lam.pos)?;
                        let mut skolem_thaw: BTreeMap<u32, TypeId> = BTreeMap::new();
                        for &(sid, _) in fn_skolems.values() {
                            skolem_thaw.insert(sid, self.infer.fresh_id());
                        }
                        let mut eff_thaw: BTreeMap<u32, u32> = BTreeMap::new();
                        for &eid in fn_rigid_effs.values() {
                            eff_thaw.insert(eid, self.infer.fresh_effect_var());
                        }
                        let thawed_params: Vec<TypeId> = state
                            .params
                            .iter()
                            .map(|&t| self.infer.thaw_skolems_id(t, &skolem_thaw, &eff_thaw))
                            .collect();
                        let thawed_ret = self.infer.thaw_skolems_id(ret, &skolem_thaw, &eff_thaw);
                        let thawed_eff =
                            self.infer
                                .thaw_effect_row_id(body_eff, &skolem_thaw, &eff_thaw);
                        if self.recur_targets.is_empty() {
                            self.self_ty =
                                self.infer
                                    .thaw_skolems_id(self.self_ty, &skolem_thaw, &eff_thaw);
                        }
                        (thawed_params, thawed_ret, thawed_eff)
                    } else {
                        let r = if body_eff == EffectRowId::PURE {
                            EffectRowId::PURE
                        } else {
                            self.infer.resolve_effect_row_id(body_eff)
                        };
                        (state.params, ret, r)
                    };
                    if resolved_eff != EffectRowId::PURE
                        && !self.infer.arena.effect_row(resolved_eff).is_pure()
                    {
                        self.lambda_effs.push((state.lam_id, resolved_eff));
                    }
                    let fn_ty = self
                        .infer
                        .arena
                        .intern_fn(&final_params, final_ret, resolved_eff);
                    vals.push((fn_ty, true));
                }
                ExprFrame::LazyAfterBody {
                    prev_eff,
                    prev_try,
                    prev_recur,
                    pos,
                } => {
                    let body_eff = std::mem::replace(&mut self.cur_eff, prev_eff);
                    self.fn_try_used = prev_try;
                    self.recur_targets = prev_recur;
                    let (ty, _) = vals.pop().expect("lazy body");
                    if body_eff != EffectRowId::PURE {
                        self.expect_effects(EffectRowId::PURE, body_eff, pos)?;
                    }
                    vals.push((ty, true));
                }
            }
        }
        Ok(())
    }

    fn infer_pat(&mut self, root: PatId) -> Result<TypeId, TypeError> {
        if let PatNode::Or { start, len } = self.ir.pat(root) {
            let alts = self.ir.pat_slice(start, len);
            let Some((&first, rest)) = alts.split_first() else {
                return Err(TypeError {
                    msg: "`or` pattern requires at least 2 sub-patterns".to_string(),
                    pos: self.ir.pat_pos(root),
                    def_idx: None,
                    kind: crate::diag::DiagnosticKind::Type,
                });
            };
            let mut first_vars: BTreeMap<(StrId, SymbolOrigin), (TypeId, Pos)> = BTreeMap::new();
            let pat_ty = self.infer_single_pat(first, &mut first_vars)?;
            for &alt in rest {
                let mut alt_vars: BTreeMap<(StrId, SymbolOrigin), (TypeId, Pos)> = BTreeMap::new();
                let alt_ty = self.infer_single_pat(alt, &mut alt_vars)?;
                self.expect(pat_ty, alt_ty, self.ir.pat_pos(alt))?;
                for &(name, origin) in first_vars.keys() {
                    if !alt_vars.contains_key(&(name, origin)) {
                        return Err(TypeError {
                            msg: format!(
                                "or-pattern alternative is missing variable `{}` bound in earlier alternative",
                                self.ir.str(name)
                            ),
                            pos: self.ir.pat_pos(alt),
                            def_idx: None,
                            kind: crate::diag::DiagnosticKind::Type,
                        });
                    }
                }
                for (&(name, origin), &(alt_var_ty, alt_var_pos)) in &alt_vars {
                    let Some(&(first_var_ty, _)) = first_vars.get(&(name, origin)) else {
                        return Err(TypeError {
                            msg: format!(
                                "or-pattern alternative binds variable `{}` not bound in earlier alternative",
                                self.ir.str(name)
                            ),
                            pos: alt_var_pos,
                            def_idx: None,
                            kind: crate::diag::DiagnosticKind::Type,
                        });
                    };
                    self.expect(first_var_ty, alt_var_ty, alt_var_pos)?;
                }
            }
            for ((name, origin), (ty, _)) in first_vars {
                self.env.bind_mono(name, origin, ty);
            }
            return Ok(pat_ty);
        }
        let mut vars = BTreeMap::new();
        let ty = self.infer_single_pat(root, &mut vars)?;
        for ((name, origin), (var_ty, _)) in vars {
            self.env.bind_mono(name, origin, var_ty);
        }
        Ok(ty)
    }

    fn infer_single_pat(
        &mut self,
        root: PatId,
        vars: &mut BTreeMap<(StrId, SymbolOrigin), (TypeId, Pos)>,
    ) -> Result<TypeId, TypeError> {
        enum PatFrame {
            Enter(PatId),
            Exit(PatId),
        }
        let mut stack = vec![PatFrame::Enter(root)];
        let mut vals: Vec<TypeId> = Vec::new();

        while let Some(frame) = stack.pop() {
            match frame {
                PatFrame::Enter(id) => {
                    self.check_type_budget(self.ir.pat_pos(id))?;
                    match self.ir.pat(id) {
                        PatNode::Wild => vals.push(self.infer.fresh_id()),
                        PatNode::Var(name, origin) => {
                            let t = self.infer.fresh_id();
                            vars.insert((name, origin), (t, self.ir.pat_pos(id)));
                            vals.push(t);
                        }
                        PatNode::Int(_) => vals.push(TypeId::INT),
                        PatNode::Bool(_) => vals.push(TypeId::BOOL),
                        PatNode::Unit => vals.push(TypeId::UNIT),
                        PatNode::Text(_) => vals.push(TypeId::TEXT),
                        PatNode::Char(_) => vals.push(TypeId::CHAR),
                        PatNode::EmptyList => {
                            let fv = self.infer.fresh_id();
                            vals.push(self.infer.arena.intern_list(fv));
                        }
                        PatNode::Nil => {
                            let fv = self.infer.fresh_id();
                            vals.push(self.infer.arena.intern_option(fv));
                        }
                        PatNode::Cons(head, tail) => {
                            stack.push(PatFrame::Exit(id));
                            stack.push(PatFrame::Enter(tail));
                            stack.push(PatFrame::Enter(head));
                        }
                        PatNode::Some(inner)
                        | PatNode::Ok(inner)
                        | PatNode::Err(inner)
                        | PatNode::As(_, _, inner) => {
                            stack.push(PatFrame::Exit(id));
                            stack.push(PatFrame::Enter(inner));
                        }
                        PatNode::Tuple { start, len } => {
                            stack.push(PatFrame::Exit(id));
                            for &p in self.ir.pat_slice(start, len).iter().rev() {
                                stack.push(PatFrame::Enter(p));
                            }
                        }
                        PatNode::Record { start, len } => {
                            stack.push(PatFrame::Exit(id));
                            for &(_, sub) in self.ir.pat_field_slice(start, len).iter().rev() {
                                stack.push(PatFrame::Enter(sub));
                            }
                        }
                        PatNode::Variant {
                            enum_id,
                            tag,
                            payload,
                        } => {
                            let (enum_ty, expected_opt) =
                                self.resolve_variant_types(enum_id, tag)?;
                            let enum_name = self.ir.str(self.ir.enum_def(enum_id).name);
                            let tag_str = self.ir.str(tag);
                            match (expected_opt, payload) {
                                (Some(Some(_)), Some(sub)) => {
                                    stack.push(PatFrame::Exit(id));
                                    stack.push(PatFrame::Enter(sub));
                                }
                                (Some(None), None) => vals.push(enum_ty),
                                (Some(Some(_)), None) => {
                                    return Err(TypeError {
                                    msg: format!(
                                        "variant pattern `{enum_name}/{tag_str}` requires a payload pattern"
                                    ),
                                    pos: self.ir.pat_pos(id),
                                    def_idx: None,
                                    kind: crate::diag::DiagnosticKind::Type,
                                });
                                }
                                (Some(None), Some(sub)) => {
                                    return Err(TypeError {
                                        msg: format!(
                                        "variant pattern `{enum_name}/{tag_str}` takes no payload"
                                    ),
                                        pos: self.ir.pat_pos(sub),
                                        def_idx: None,
                                        kind: crate::diag::DiagnosticKind::Type,
                                    });
                                }
                                (None, _) => {
                                    return Err(TypeError {
                                        msg: format!("unknown variant `{enum_name}/{tag_str}`"),
                                        pos: self.ir.pat_pos(id),
                                        def_idx: None,
                                        kind: crate::diag::DiagnosticKind::Type,
                                    });
                                }
                            }
                        }
                        PatNode::Or { .. } => {
                            return Err(TypeError {
                                msg: "`or` patterns are only allowed at the top level of a `match` or `recover` arm".to_string(),
                                pos: self.ir.pat_pos(id),
                                def_idx: None,
                                kind: crate::diag::DiagnosticKind::Type,
                            });
                        }
                    }
                }
                PatFrame::Exit(id) => match self.ir.pat(id) {
                    PatNode::Cons(_, tail) => {
                        let tt = vals.pop().expect("cons tail");
                        let ht = vals.pop().expect("cons head");
                        let list_ht = self.infer.arena.intern_list(ht);
                        self.expect(tt, list_ht, self.ir.pat_pos(tail))?;
                        vals.push(tt);
                    }
                    PatNode::Some(_) => {
                        let it = vals.pop().expect("some inner");
                        vals.push(self.infer.arena.intern_option(it));
                    }
                    PatNode::Ok(_) => {
                        let ok_ty = vals.pop().expect("ok inner");
                        let err_ty = self.infer.fresh_id();
                        vals.push(self.infer.arena.intern_result(ok_ty, err_ty));
                    }
                    PatNode::Err(_) => {
                        let err_ty = vals.pop().expect("err inner");
                        let ok_ty = self.infer.fresh_id();
                        vals.push(self.infer.arena.intern_result(ok_ty, err_ty));
                    }
                    PatNode::As(name, origin, _) => {
                        let it = vals.pop().expect("as inner");
                        vars.insert((name, origin), (it, self.ir.pat_pos(id)));
                        vals.push(it);
                    }
                    PatNode::Tuple { len, .. } => {
                        let n = len as usize;
                        let start = vals.len() - n;
                        let tys: Vec<TypeId> = vals.drain(start..).collect();
                        vals.push(self.infer.arena.intern_tuple(&tys));
                    }
                    PatNode::Record { start, len } => {
                        let n = len as usize;
                        let ds = vals.len() - n;
                        let sub_tys: Vec<TypeId> = vals.drain(ds..).collect();
                        let fdefs = self.ir.pat_field_slice(start, len);
                        let mut fields = Vec::with_capacity(n);
                        for (&(fname, _), ty) in fdefs.iter().zip(sub_tys) {
                            let nid = self.infer.arena.intern_arc_name(self.ir.str_arc(fname));
                            fields.push((nid, ty));
                        }
                        let row = self.infer.fresh_var();
                        vals.push(self.infer.arena.intern_record(&fields, Some(row)));
                    }
                    PatNode::Variant {
                        enum_id,
                        tag,
                        payload: Some(sub),
                    } => {
                        let actual = vals.pop().expect("variant pat payload");
                        let (enum_ty, expected_opt) = self.resolve_variant_types(enum_id, tag)?;
                        let expected = expected_opt.flatten().expect("variant payload type");
                        self.expect(expected, actual, self.ir.pat_pos(sub))?;
                        vals.push(enum_ty);
                    }
                    _ => unreachable!(),
                },
            }
        }
        Ok(vals.pop().expect("inferred pat"))
    }

    fn var(&mut self, name: StrId, origin: SymbolOrigin, pos: Pos) -> Result<TypeId, TypeError> {
        match self.env.get_slot(name, origin) {
            EnvSlot::Empty => {}
            EnvSlot::Mono(ty) => return Ok(ty),
            EnvSlot::Poly(pid) => {
                let scheme = self.env.polys[pid as usize].clone();
                return Ok(self.instantiate(&scheme, pos));
            }
        }
        let name_str = self.ir.str(name);
        if origin != SymbolOrigin::Prelude {
            if name_str == self.self_name {
                return Ok(self.self_ty);
            }
            #[cfg(feature = "modules")]
            if let Some(owner_src) = self.private_defs.get(&name) {
                let current_src = self
                    .current_def
                    .and_then(|idx| self.def_sources.get(idx))
                    .and_then(|s| s.as_deref());
                if current_src != Some(owner_src.as_ref()) {
                    return Err(TypeError {
                        msg: format!("`{name_str}` is private to `{owner_src}`"),
                        pos,
                        def_idx: self.current_def,
                        kind: crate::diag::DiagnosticKind::Type,
                    });
                }
            }
            #[cfg(feature = "modules")]
            if let Some(scheme) = self.defs.get(&name).cloned() {
                {
                    let (ty, map) = self.instantiate_with_map(&scheme, pos);
                    if !map.is_empty() {
                        self.sig_insts.push(SigInst {
                            callee: name,
                            fmap: map,
                            pos,
                            def_idx: self.current_def,
                        });
                    }
                    return Ok(ty);
                }
            }
        }
        if let Some(b) = Builtin::from_name(name_str) {
            return Ok(self.builtin_scheme(b, pos));
        }
        if let Some(cmd) = self.commands.iter().find(|c| c.name == name_str) {
            let params = self.command_sig_params(cmd, pos);
            let ret = cmd.ret.to_type_id(&mut self.infer.arena);
            let eff =
                self.infer
                    .arena
                    .intern_effect_row(ArenaEffectRow::from_command_io_caps_for_op(
                        &cmd.name,
                        &cmd.io_caps,
                        Some(EffectOrigin {
                            call: self.ir.str_arc(name),
                            pos,
                        }),
                    ));
            return Ok(self.infer.arena.intern_fn(&params, ret, eff));
        }
        if self.specialized_commands.iter().any(|c| c.name == name_str) {
            return Err(TypeError {
                msg: format!(
                    "specialized command `{name_str}` must be called directly as `({name_str} arg1 ...)`"
                ),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
        if let Some(src) = self.pipe_sources.iter().find(|c| c.name == name_str) {
            let params = self.command_sig_params(src, pos);
            let elem = src.ret.to_type_id(&mut self.infer.arena);
            let ret = self.infer.arena.intern_pipe(elem, EffectRowId::PURE);
            return Ok(self.infer.arena.intern_fn(&params, ret, EffectRowId::PURE));
        }
        if let Some(pf) = self.pure_fns.iter().find(|c| c.name == name_str) {
            let params = self.command_sig_params(pf, pos);
            let ret = pf.ret.to_type_id(&mut self.infer.arena);
            return Ok(self.infer.arena.intern_fn(&params, ret, EffectRowId::PURE));
        }
        if let Some((_, sig)) = self.externs.iter().find(|(n, _)| n == name_str) {
            return Ok(self.extern_sig_type(sig, self.ir.str_arc(name), pos));
        }
        let msg = match clojure_hint(name_str) {
            Some(hint) if hint.starts_with("declare") => {
                format!("unknown symbol `{name_str}`: {hint}")
            }
            Some(hint) => format!("unknown symbol `{name_str}`; {hint}"),
            None => format!("unknown symbol `{name_str}`"),
        };
        Err(TypeError {
            msg,
            pos,
            def_idx: None,
            kind: crate::diag::DiagnosticKind::Type,
        })
    }

    fn command_sig_params(&mut self, sig: &crate::io::CommandSig, pos: Pos) -> Vec<TypeId> {
        let mut open_records = Vec::new();
        let mut any_values = Vec::new();
        let params: Vec<TypeId> = sig
            .params
            .iter()
            .map(|p| p.to_param_type_id(&mut self.infer, &mut open_records, &mut any_values))
            .collect();
        for rec_ty in open_records {
            self.require(rec_ty, pos, Want::BoundaryRecord);
        }
        for any_ty in any_values {
            self.require(any_ty, pos, Want::AnyCommandValue);
        }
        params
    }

    fn extern_sig_type(
        &mut self,
        sig: &crate::signature::Signature,
        call_name: Arc<str>,
        pos: Pos,
    ) -> TypeId {
        let params: Vec<TypeId> = sig
            .params
            .iter()
            .map(|p| p.to_type_id_with_infer(&mut self.infer))
            .collect();
        let mut ret = sig.ret.to_type_id(&mut self.infer.arena);
        if sig.ret_optional {
            ret = self.infer.arena.intern_option(ret);
        }
        let eff = if sig.effects.is_pure() {
            EffectRowId::PURE
        } else {
            let io_untagged =
                sig.effects.io_untagged || (sig.effects.io && sig.effects.io_caps.is_empty());
            let fails = sig
                .effects
                .fails
                .iter()
                .map(|bt| crate::types::ArenaFailEffect {
                    ty: bt.to_type_id(&mut self.infer.arena),
                    origin: None,
                })
                .collect();
            let row = ArenaEffectRow {
                io_untagged,
                io_caps: sig.effects.io_caps.clone(),
                io_origin: None,
                io_cap_origins: BTreeMap::new(),
                io_cap_ops: BTreeMap::new(),
                io_opaque_caps: sig.effects.io_caps.clone(),
                fails,
                tail: None,
                tail_origin: None,
            }
            .with_origin(call_name, pos);
            self.infer.arena.intern_effect_row(row)
        };
        self.infer.arena.intern_fn(&params, ret, eff)
    }

    fn builtin_scheme(&mut self, b: Builtin, pos: Pos) -> TypeId {
        match b {
            Builtin::Add | Builtin::Sub | Builtin::Mul | Builtin::Div => {
                let a = self.infer.fresh_id();
                self.require(a, pos, Want::Num);
                self.infer.arena.intern_fn(&[a, a], a, EffectRowId::PURE)
            }
            Builtin::Rem => self.infer.arena.intern_fn(
                &[TypeId::INT, TypeId::INT],
                TypeId::INT,
                EffectRowId::PURE,
            ),
            Builtin::Lt | Builtin::Gt | Builtin::Le | Builtin::Ge => {
                let a = self.infer.fresh_id();
                self.require(a, pos, Want::Ord);
                self.infer
                    .arena
                    .intern_fn(&[a, a], TypeId::BOOL, EffectRowId::PURE)
            }
            Builtin::Eq | Builtin::Ne => {
                let a = self.infer.fresh_id();
                self.require(a, pos, Want::Eq);
                self.infer
                    .arena
                    .intern_fn(&[a, a], TypeId::BOOL, EffectRowId::PURE)
            }
            Builtin::Not => {
                self.infer
                    .arena
                    .intern_fn(&[TypeId::BOOL], TypeId::BOOL, EffectRowId::PURE)
            }
            Builtin::Chars => {
                let lc = self.infer.arena.intern_list(TypeId::CHAR);
                self.infer
                    .arena
                    .intern_fn(&[TypeId::TEXT], lc, EffectRowId::PURE)
            }
            Builtin::Str => {
                let lc = self.infer.arena.intern_list(TypeId::CHAR);
                self.infer
                    .arena
                    .intern_fn(&[lc], TypeId::TEXT, EffectRowId::PURE)
            }
            Builtin::Map => {
                let (a, r) = (self.infer.fresh_id(), self.infer.fresh_id());
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let f = self.infer.arena.intern_fn(&[a], r, eff);
                let la = self.infer.arena.intern_list(a);
                let lr = self.infer.arena.intern_list(r);
                self.infer.arena.intern_fn(&[f, la], lr, eff)
            }
            Builtin::Fold => {
                let (a, acc) = (self.infer.fresh_id(), self.infer.fresh_id());
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let f = self.infer.arena.intern_fn(&[a, acc], acc, eff);
                let la = self.infer.arena.intern_list(a);
                self.infer.arena.intern_fn(&[f, acc, la], acc, eff)
            }
            Builtin::Filter => {
                let a = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let f = self.infer.arena.intern_fn(&[a], TypeId::BOOL, eff);
                let la = self.infer.arena.intern_list(a);
                self.infer.arena.intern_fn(&[f, la], la, eff)
            }
            Builtin::Reverse | Builtin::Cdr => {
                let a = self.infer.fresh_id();
                let la = self.infer.arena.intern_list(a);
                self.infer.arena.intern_fn(&[la], la, EffectRowId::PURE)
            }
            Builtin::Car => {
                let a = self.infer.fresh_id();
                let la = self.infer.arena.intern_list(a);
                let oa = self.infer.arena.intern_option(a);
                self.infer.arena.intern_fn(&[la], oa, EffectRowId::PURE)
            }
            Builtin::Cons => {
                let a = self.infer.fresh_id();
                let la = self.infer.arena.intern_list(a);
                self.infer.arena.intern_fn(&[a, la], la, EffectRowId::PURE)
            }
            Builtin::Some => {
                let a = self.infer.fresh_id();
                let oa = self.infer.arena.intern_option(a);
                self.infer.arena.intern_fn(&[a], oa, EffectRowId::PURE)
            }
            Builtin::Ok => {
                let (a, b) = (self.infer.fresh_id(), self.infer.fresh_id());
                let res = self.infer.arena.intern_result(a, b);
                self.infer.arena.intern_fn(&[a], res, EffectRowId::PURE)
            }
            Builtin::Err => {
                let (a, b) = (self.infer.fresh_id(), self.infer.fresh_id());
                let res = self.infer.arena.intern_result(a, b);
                self.infer.arena.intern_fn(&[b], res, EffectRowId::PURE)
            }
            Builtin::IsNil => {
                let a = self.infer.fresh_id();
                let oa = self.infer.arena.intern_option(a);
                self.infer
                    .arena
                    .intern_fn(&[oa], TypeId::BOOL, EffectRowId::PURE)
            }
            Builtin::ToFloat => {
                self.infer
                    .arena
                    .intern_fn(&[TypeId::INT], TypeId::FLOAT, EffectRowId::PURE)
            }
            Builtin::GetOr => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                self.infer.arena.intern_fn(&[m, k, v], v, EffectRowId::PURE)
            }
            Builtin::Get => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                let ov = self.infer.arena.intern_option(v);
                self.infer.arena.intern_fn(&[m, k], ov, EffectRowId::PURE)
            }
            Builtin::Assoc => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                self.infer.arena.intern_fn(&[m, k, v], m, EffectRowId::PURE)
            }
            Builtin::Dissoc => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                self.infer.arena.intern_fn(&[m, k], m, EffectRowId::PURE)
            }
            Builtin::Update => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let f = self.infer.arena.intern_fn(&[v], v, eff);
                self.infer.arena.intern_fn(&[m, k, f], m, eff)
            }
            Builtin::UpdateOr => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let f = self.infer.arena.intern_fn(&[v], v, eff);
                self.infer.arena.intern_fn(&[m, k, v, f], m, eff)
            }
            Builtin::Merge => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                self.infer.arena.intern_fn(&[m, m], m, EffectRowId::PURE)
            }
            Builtin::Keys => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                let lk = self.infer.arena.intern_list(k);
                self.infer.arena.intern_fn(&[m], lk, EffectRowId::PURE)
            }
            Builtin::Vals => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                let lv = self.infer.arena.intern_list(v);
                self.infer.arena.intern_fn(&[m], lv, EffectRowId::PURE)
            }
            Builtin::Entries => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                let tup = self.infer.arena.intern_tuple(&[k, v]);
                let lt = self.infer.arena.intern_list(tup);
                self.infer.arena.intern_fn(&[m], lt, EffectRowId::PURE)
            }
            Builtin::FromEntries => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let tup = self.infer.arena.intern_tuple(&[k, v]);
                let lt = self.infer.arena.intern_list(tup);
                let m = self.infer.arena.intern_map(k, v);
                self.infer.arena.intern_fn(&[lt], m, EffectRowId::PURE)
            }
            Builtin::HasKey => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                self.infer
                    .arena
                    .intern_fn(&[m, k], TypeId::BOOL, EffectRowId::PURE)
            }
            Builtin::MapLen => {
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let m = self.infer.arena.intern_map(k, v);
                self.infer
                    .arena
                    .intern_fn(&[m], TypeId::INT, EffectRowId::PURE)
            }
            Builtin::Contains => {
                let a = self.infer.fresh_id();
                self.require(a, pos, Want::Key("set members"));
                let sa = self.infer.arena.intern_set(a);
                self.infer
                    .arena
                    .intern_fn(&[sa, a], TypeId::BOOL, EffectRowId::PURE)
            }
            Builtin::SetConj | Builtin::SetDisj => {
                let a = self.infer.fresh_id();
                self.require(a, pos, Want::Key("set members"));
                let sa = self.infer.arena.intern_set(a);
                self.infer.arena.intern_fn(&[sa, a], sa, EffectRowId::PURE)
            }
            Builtin::SetUnion | Builtin::SetIntersection | Builtin::SetDifference => {
                let a = self.infer.fresh_id();
                self.require(a, pos, Want::Key("set members"));
                let sa = self.infer.arena.intern_set(a);
                self.infer.arena.intern_fn(&[sa, sa], sa, EffectRowId::PURE)
            }
            Builtin::SetToList => {
                let a = self.infer.fresh_id();
                self.require(a, pos, Want::Key("set members"));
                let sa = self.infer.arena.intern_set(a);
                let la = self.infer.arena.intern_list(a);
                self.infer.arena.intern_fn(&[sa], la, EffectRowId::PURE)
            }
            Builtin::SetFromList => {
                let a = self.infer.fresh_id();
                self.require(a, pos, Want::Key("set members"));
                let la = self.infer.arena.intern_list(a);
                let sa = self.infer.arena.intern_set(a);
                self.infer.arena.intern_fn(&[la], sa, EffectRowId::PURE)
            }
            Builtin::SetLen => {
                let a = self.infer.fresh_id();
                self.require(a, pos, Want::Key("set members"));
                let sa = self.infer.arena.intern_set(a);
                self.infer
                    .arena
                    .intern_fn(&[sa], TypeId::INT, EffectRowId::PURE)
            }
            Builtin::BytesLen => {
                self.infer
                    .arena
                    .intern_fn(&[TypeId::BYTES], TypeId::INT, EffectRowId::PURE)
            }
            Builtin::BytesGet => {
                let oi = self.infer.arena.intern_option(TypeId::INT);
                self.infer
                    .arena
                    .intern_fn(&[TypeId::BYTES, TypeId::INT], oi, EffectRowId::PURE)
            }
            Builtin::BytesSlice => self.infer.arena.intern_fn(
                &[TypeId::BYTES, TypeId::INT, TypeId::INT],
                TypeId::BYTES,
                EffectRowId::PURE,
            ),
            Builtin::BytesConcat => self.infer.arena.intern_fn(
                &[TypeId::BYTES, TypeId::BYTES],
                TypeId::BYTES,
                EffectRowId::PURE,
            ),
            Builtin::BytesFromList => {
                let li = self.infer.arena.intern_list(TypeId::INT);
                self.infer
                    .arena
                    .intern_fn(&[li], TypeId::BYTES, EffectRowId::PURE)
            }
            Builtin::BytesToList => {
                let li = self.infer.arena.intern_list(TypeId::INT);
                self.infer
                    .arena
                    .intern_fn(&[TypeId::BYTES], li, EffectRowId::PURE)
            }
            Builtin::BytesFromUtf8 => {
                self.infer
                    .arena
                    .intern_fn(&[TypeId::TEXT], TypeId::BYTES, EffectRowId::PURE)
            }
            Builtin::BytesToUtf8 => {
                let ot = self.infer.arena.intern_option(TypeId::TEXT);
                self.infer
                    .arena
                    .intern_fn(&[TypeId::BYTES], ot, EffectRowId::PURE)
            }
            Builtin::DynKind => {
                self.infer
                    .arena
                    .intern_fn(&[TypeId::DYN], TypeId::TEXT, EffectRowId::PURE)
            }
            Builtin::DynGet => {
                let od = self.infer.arena.intern_option(TypeId::DYN);
                self.infer
                    .arena
                    .intern_fn(&[TypeId::DYN, TypeId::TEXT], od, EffectRowId::PURE)
            }
            Builtin::DynAt => {
                let od = self.infer.arena.intern_option(TypeId::DYN);
                self.infer
                    .arena
                    .intern_fn(&[TypeId::DYN, TypeId::INT], od, EffectRowId::PURE)
            }
            Builtin::Fst => {
                let (a, b) = (self.infer.fresh_id(), self.infer.fresh_id());
                let tup = self.infer.arena.intern_tuple(&[a, b]);
                self.infer.arena.intern_fn(&[tup], a, EffectRowId::PURE)
            }
            Builtin::Snd => {
                let (a, b) = (self.infer.fresh_id(), self.infer.fresh_id());
                let tup = self.infer.arena.intern_tuple(&[a, b]);
                self.infer.arena.intern_fn(&[tup], b, EffectRowId::PURE)
            }
            Builtin::PipeFromList => {
                let a = self.infer.fresh_id();
                let la = self.infer.arena.intern_list(a);
                let pa = self.infer.arena.intern_pipe(a, EffectRowId::PURE);
                self.infer.arena.intern_fn(&[la], pa, EffectRowId::PURE)
            }
            Builtin::PipeEmpty => {
                let a = self.infer.fresh_id();
                let pa = self.infer.arena.intern_pipe(a, EffectRowId::PURE);
                self.infer.arena.intern_fn(&[], pa, EffectRowId::PURE)
            }
            Builtin::PipeOnce => {
                let a = self.infer.fresh_id();
                let pa = self.infer.arena.intern_pipe(a, EffectRowId::PURE);
                self.infer.arena.intern_fn(&[a], pa, EffectRowId::PURE)
            }
            Builtin::PipeIterate => {
                let a = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let f = self.infer.arena.intern_fn(&[a], a, eff);
                let pa = self.infer.arena.intern_pipe(a, eff);
                self.infer.arena.intern_fn(&[a, f], pa, EffectRowId::PURE)
            }
            Builtin::PipeUnfold => {
                let (s, a) = (self.infer.fresh_id(), self.infer.fresh_id());
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let tup = self.infer.arena.intern_tuple(&[a, s]);
                let step_ret = self.infer.arena.intern_option(tup);
                let f = self.infer.arena.intern_fn(&[s], step_ret, eff);
                let pa = self.infer.arena.intern_pipe(a, eff);
                self.infer.arena.intern_fn(&[s, f], pa, EffectRowId::PURE)
            }
            Builtin::PipeMap => {
                let (a, b) = (self.infer.fresh_id(), self.infer.fresh_id());
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pa = self.infer.arena.intern_pipe(a, eff);
                let f = self.infer.arena.intern_fn(&[a], b, eff);
                let pb = self.infer.arena.intern_pipe(b, eff);
                self.infer.arena.intern_fn(&[pa, f], pb, EffectRowId::PURE)
            }
            Builtin::PipeFilter | Builtin::PipeTakeWhile => {
                let a = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pa = self.infer.arena.intern_pipe(a, eff);
                let f = self.infer.arena.intern_fn(&[a], TypeId::BOOL, eff);
                self.infer.arena.intern_fn(&[pa, f], pa, EffectRowId::PURE)
            }
            Builtin::PipeFilterMap => {
                let (a, b) = (self.infer.fresh_id(), self.infer.fresh_id());
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pa = self.infer.arena.intern_pipe(a, eff);
                let ob = self.infer.arena.intern_option(b);
                let f = self.infer.arena.intern_fn(&[a], ob, eff);
                let pb = self.infer.arena.intern_pipe(b, eff);
                self.infer.arena.intern_fn(&[pa, f], pb, EffectRowId::PURE)
            }
            Builtin::PipeFlatMap => {
                let (a, b) = (self.infer.fresh_id(), self.infer.fresh_id());
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pa = self.infer.arena.intern_pipe(a, eff);
                let pb = self.infer.arena.intern_pipe(b, eff);
                let f = self.infer.arena.intern_fn(&[a], pb, eff);
                self.infer.arena.intern_fn(&[pa, f], pb, EffectRowId::PURE)
            }
            Builtin::PipeScan => {
                let (a, s) = (self.infer.fresh_id(), self.infer.fresh_id());
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pa = self.infer.arena.intern_pipe(a, eff);
                let f = self.infer.arena.intern_fn(&[s, a], s, eff);
                let ps = self.infer.arena.intern_pipe(s, eff);
                self.infer
                    .arena
                    .intern_fn(&[pa, s, f], ps, EffectRowId::PURE)
            }
            Builtin::PipeTake
            | Builtin::PipeDrop
            | Builtin::PipeThrottle
            | Builtin::PipeDebounce
            | Builtin::PipeTimeout
            | Builtin::PipeDelayBy => {
                let a = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pa = self.infer.arena.intern_pipe(a, eff);
                self.infer
                    .arena
                    .intern_fn(&[pa, TypeId::INT], pa, EffectRowId::PURE)
            }
            Builtin::PipeChunks => {
                let a = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pa = self.infer.arena.intern_pipe(a, eff);
                let la = self.infer.arena.intern_list(a);
                let pla = self.infer.arena.intern_pipe(la, eff);
                self.infer
                    .arena
                    .intern_fn(&[pa, TypeId::INT], pla, EffectRowId::PURE)
            }
            Builtin::PipeChunksTimeout => {
                let a = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pa = self.infer.arena.intern_pipe(a, eff);
                let la = self.infer.arena.intern_list(a);
                let pla = self.infer.arena.intern_pipe(la, eff);
                self.infer
                    .arena
                    .intern_fn(&[pa, TypeId::INT, TypeId::INT], pla, EffectRowId::PURE)
            }
            Builtin::PipeMerge => {
                let a = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pa = self.infer.arena.intern_pipe(a, eff);
                let lpa = self.infer.arena.intern_list(pa);
                self.infer.arena.intern_fn(&[lpa], pa, EffectRowId::PURE)
            }
            Builtin::PipeZip => {
                let (a, b) = (self.infer.fresh_id(), self.infer.fresh_id());
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pa = self.infer.arena.intern_pipe(a, eff);
                let pb = self.infer.arena.intern_pipe(b, eff);
                let tup = self.infer.arena.intern_tuple(&[a, b]);
                let pt = self.infer.arena.intern_pipe(tup, eff);
                self.infer.arena.intern_fn(&[pa, pb], pt, EffectRowId::PURE)
            }
            Builtin::PipeEnumerate => {
                let a = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let pa = self.infer.arena.intern_pipe(a, eff);
                let tup = self.infer.arena.intern_tuple(&[TypeId::INT, a]);
                let pt = self.infer.arena.intern_pipe(tup, eff);
                self.infer.arena.intern_fn(&[pa], pt, EffectRowId::PURE)
            }
            Builtin::PipeFold => {
                let (a, b) = (self.infer.fresh_id(), self.infer.fresh_id());
                let tail = self.infer.fresh_effect_var();
                let eff = self
                    .infer
                    .arena
                    .intern_effect_row(ArenaEffectRow::open(tail));
                let term_eff = self.infer.arena.intern_effect_row(ArenaEffectRow {
                    io_untagged: true,
                    io_caps: BTreeSet::new(),
                    io_origin: Some(EffectOrigin {
                        call: Arc::from("pipe/fold"),
                        pos,
                    }),
                    io_cap_origins: BTreeMap::new(),
                    io_cap_ops: BTreeMap::new(),
                    io_opaque_caps: BTreeSet::new(),
                    fails: Vec::new(),
                    tail: Some(tail),
                    tail_origin: None,
                });
                let pa = self.infer.arena.intern_pipe(a, eff);
                let f = self.infer.arena.intern_fn(&[b, a], b, eff);
                self.infer.arena.intern_fn(&[pa, b, f], b, term_eff)
            }
            Builtin::PipeCollect => {
                let a = self.infer.fresh_id();
                let tail = self.infer.fresh_effect_var();
                let eff = self
                    .infer
                    .arena
                    .intern_effect_row(ArenaEffectRow::open(tail));
                let term_eff = self.infer.arena.intern_effect_row(ArenaEffectRow {
                    io_untagged: true,
                    io_caps: BTreeSet::new(),
                    io_origin: Some(EffectOrigin {
                        call: Arc::from("pipe/collect"),
                        pos,
                    }),
                    io_cap_origins: BTreeMap::new(),
                    io_cap_ops: BTreeMap::new(),
                    io_opaque_caps: BTreeSet::new(),
                    fails: Vec::new(),
                    tail: Some(tail),
                    tail_origin: None,
                });
                let pa = self.infer.arena.intern_pipe(a, eff);
                let la = self.infer.arena.intern_list(a);
                self.infer.arena.intern_fn(&[pa], la, term_eff)
            }
            Builtin::PipeFirst => {
                let a = self.infer.fresh_id();
                let tail = self.infer.fresh_effect_var();
                let eff = self
                    .infer
                    .arena
                    .intern_effect_row(ArenaEffectRow::open(tail));
                let term_eff = self.infer.arena.intern_effect_row(ArenaEffectRow {
                    io_untagged: true,
                    io_caps: BTreeSet::new(),
                    io_origin: Some(EffectOrigin {
                        call: Arc::from("pipe/first"),
                        pos,
                    }),
                    io_cap_origins: BTreeMap::new(),
                    io_cap_ops: BTreeMap::new(),
                    io_opaque_caps: BTreeSet::new(),
                    fails: Vec::new(),
                    tail: Some(tail),
                    tail_origin: None,
                });
                let pa = self.infer.arena.intern_pipe(a, eff);
                let oa = self.infer.arena.intern_option(a);
                self.infer.arena.intern_fn(&[pa], oa, term_eff)
            }
            Builtin::PipeCount => {
                let a = self.infer.fresh_id();
                let tail = self.infer.fresh_effect_var();
                let eff = self
                    .infer
                    .arena
                    .intern_effect_row(ArenaEffectRow::open(tail));
                let term_eff = self.infer.arena.intern_effect_row(ArenaEffectRow {
                    io_untagged: true,
                    io_caps: BTreeSet::new(),
                    io_origin: Some(EffectOrigin {
                        call: Arc::from("pipe/count"),
                        pos,
                    }),
                    io_cap_origins: BTreeMap::new(),
                    io_cap_ops: BTreeMap::new(),
                    io_opaque_caps: BTreeSet::new(),
                    fails: Vec::new(),
                    tail: Some(tail),
                    tail_origin: None,
                });
                let pa = self.infer.arena.intern_pipe(a, eff);
                self.infer.arena.intern_fn(&[pa], TypeId::INT, term_eff)
            }
            Builtin::PipeForEach => {
                let (a, b) = (self.infer.fresh_id(), self.infer.fresh_id());
                let tail = self.infer.fresh_effect_var();
                let eff = self
                    .infer
                    .arena
                    .intern_effect_row(ArenaEffectRow::open(tail));
                let term_eff = self.infer.arena.intern_effect_row(ArenaEffectRow {
                    io_untagged: true,
                    io_caps: BTreeSet::new(),
                    io_origin: Some(EffectOrigin {
                        call: Arc::from("pipe/for-each"),
                        pos,
                    }),
                    io_cap_origins: BTreeMap::new(),
                    io_cap_ops: BTreeMap::new(),
                    io_opaque_caps: BTreeSet::new(),
                    fails: Vec::new(),
                    tail: Some(tail),
                    tail_origin: None,
                });
                let pa = self.infer.arena.intern_pipe(a, eff);
                let f = self.infer.arena.intern_fn(&[a], b, eff);
                self.infer.arena.intern_fn(&[pa, f], TypeId::INT, term_eff)
            }
        }
    }

    fn join_id(&mut self, mut a: TypeId, mut b: TypeId, pos: Pos) -> Result<TypeId, TypeError> {
        let mut pipe_layers: Vec<(EffectRowId, EffectRowId)> = Vec::new();
        let inner = loop {
            let sa = self.infer.shallow_id(a);
            let sb = self.infer.shallow_id(b);
            let plain = |node: TypeNode| !matches!(node, TypeNode::Var(_) | TypeNode::Option(_));
            match (self.infer.arena.node(sa), self.infer.arena.node(sb)) {
                (TypeNode::Option(x), other) if plain(other) => {
                    self.expect(x, sb, pos)?;
                    break sa;
                }
                (other, TypeNode::Option(y)) if plain(other) => {
                    self.expect(y, sa, pos)?;
                    break sb;
                }
                (TypeNode::Pipe(x, ex), TypeNode::Pipe(y, ey)) => {
                    pipe_layers.push((ex, ey));
                    a = x;
                    b = y;
                }
                _ => {
                    self.expect(sa, sb, pos)?;
                    break sa;
                }
            }
        };
        {
            let mut cur = inner;
            for (ex, ey) in pipe_layers.into_iter().rev() {
                let merged = self.union_effects(ex, ey, pos)?;
                cur = self.infer.arena.intern_pipe(cur, merged);
            }
            Ok(cur)
        }
    }

    fn is_shadowed_for(&self, name: StrId, origin: SymbolOrigin) -> bool {
        if self.env.contains(name, origin) {
            return true;
        }
        if origin == SymbolOrigin::Prelude {
            return false;
        }
        let self_def = self.self_name == self.ir.str(name);
        #[cfg(feature = "modules")]
        let module_def = self.defs.contains_key(&name);
        #[cfg(not(feature = "modules"))]
        let module_def = false;
        self_def || module_def
    }

    fn direct_builtin(&self, head: ExprId) -> Option<Builtin> {
        let ExprNode::Var(name, origin) = self.ir.expr(head) else {
            return None;
        };
        if self.is_shadowed_for(name, origin) {
            return None;
        }
        Builtin::from_name(self.ir.str(name))
    }

    fn direct_specialized_command(&self, head: ExprId) -> Option<usize> {
        let ExprNode::Var(name, origin) = self.ir.expr(head) else {
            return None;
        };
        if self.is_shadowed_for(name, origin) {
            return None;
        }
        let name_str = self.ir.str(name);
        self.specialized_commands
            .iter()
            .position(|c| c.name == name_str)
    }

    fn literal_arg_of(&self, expr: ExprId) -> crate::io::LiteralArg {
        match self.ir.expr(expr) {
            ExprNode::Int(v) => crate::io::LiteralArg::Int(v),
            ExprNode::Float(bits) => crate::io::LiteralArg::Float(f64::from_bits(bits)),
            ExprNode::Bool(v) => crate::io::LiteralArg::Bool(v),
            ExprNode::Text(sid) => crate::io::LiteralArg::Text(self.ir.str(sid).to_string()),
            _ => crate::io::LiteralArg::Dynamic,
        }
    }

    fn enter_call(
        &mut self,
        args_start: u32,
        args_len: u32,
        pos: Pos,
        stack: &mut Vec<ExprFrame>,
    ) -> Result<(), TypeError> {
        let items = self.ir.expr_slice(args_start, args_len);
        let head = items[0];
        let tail = &items[1..];
        if let Some(spec_idx) = self.direct_specialized_command(head) {
            let spec = &self.specialized_commands[spec_idx];
            let literal_args: Vec<crate::io::LiteralArg> =
                tail.iter().map(|&a| self.literal_arg_of(a)).collect();
            let call = crate::io::SpecializedCall {
                command_name: &spec.name,
                literal_args: &literal_args,
                pos,
            };
            let sig = (spec.resolver)(&call).map_err(|msg| TypeError {
                msg,
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Host,
            })?;
            validate_command_sigs(std::slice::from_ref(&sig), &[], &[], self.aliases, pos)?;
            self.used_specialized_commands.insert(spec.name.clone());
            let params = self.command_sig_params(&sig, pos);
            let ret = sig.ret.to_type_id(&mut self.infer.arena);
            for scope in self.with_spec_scopes.iter_mut().rev() {
                if let Some(sites) = scope.get_mut(&spec.name) {
                    sites.push((params.clone(), ret, pos));
                    break;
                }
            }
            let eff =
                self.infer
                    .arena
                    .intern_effect_row(ArenaEffectRow::from_command_io_caps_for_op(
                        &spec.name,
                        &sig.io_caps,
                        Some(EffectOrigin {
                            call: Arc::from(spec.name.as_str()),
                            pos,
                        }),
                    ));
            let fn_ty = self.infer.arena.intern_fn(&params, ret, eff);
            stack.push(ExprFrame::CallFinish(CallFinishKind::Specialized {
                fn_ty,
                args_start,
                args_len,
                pos,
            }));
            for &a in tail.iter().rev() {
                stack.push(ExprFrame::EnterExpr(a, false));
            }
            return Ok(());
        }
        match self.direct_builtin(head) {
            Some(Builtin::Str) => {
                stack.push(ExprFrame::CallFinish(CallFinishKind::Str {
                    args_start,
                    args_len,
                }));
                for &a in tail.iter().rev() {
                    stack.push(ExprFrame::EnterExpr(a, false));
                }
                return Ok(());
            }
            Some(Builtin::Assoc) => {
                if tail.len() < 3 || !(tail.len() - 1).is_multiple_of(2) {
                    return Err(TypeError {
                        msg: "assoc expects a map followed by one or more key/value pairs"
                            .to_string(),
                        pos,
                        def_idx: None,
                        kind: crate::diag::DiagnosticKind::Type,
                    });
                }
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let map_ty = self.infer.arena.intern_map(k, v);
                stack.push(ExprFrame::AssocFinish {
                    args_start,
                    args_len,
                    k,
                    v,
                    map_ty,
                });
                for &a in tail.iter().rev() {
                    stack.push(ExprFrame::EnterExpr(a, false));
                }
                return Ok(());
            }
            Some(Builtin::Dissoc) => {
                if tail.len() < 2 {
                    return Err(TypeError {
                        msg: "dissoc expects a map followed by one or more keys".to_string(),
                        pos,
                        def_idx: None,
                        kind: crate::diag::DiagnosticKind::Type,
                    });
                }
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let map_ty = self.infer.arena.intern_map(k, v);
                stack.push(ExprFrame::DissocFinish {
                    args_start,
                    args_len,
                    k,
                    map_ty,
                });
                for &a in tail.iter().rev() {
                    stack.push(ExprFrame::EnterExpr(a, false));
                }
                return Ok(());
            }
            Some(Builtin::Merge) => {
                if tail.len() < 2 {
                    return Err(TypeError {
                        msg: "merge expects at least 2 maps".to_string(),
                        pos,
                        def_idx: None,
                        kind: crate::diag::DiagnosticKind::Type,
                    });
                }
                let (k, v) = (self.infer.fresh_id(), self.infer.fresh_id());
                self.require(k, pos, Want::Key("map keys"));
                let map_ty = self.infer.arena.intern_map(k, v);
                stack.push(ExprFrame::MergeFinish {
                    args_start,
                    args_len,
                    map_ty,
                });
                for &a in tail.iter().rev() {
                    stack.push(ExprFrame::EnterExpr(a, false));
                }
                return Ok(());
            }
            Some(
                b @ (Builtin::PipeMap
                | Builtin::PipeFilter
                | Builtin::PipeTakeWhile
                | Builtin::PipeFilterMap
                | Builtin::PipeFlatMap
                | Builtin::PipeScan
                | Builtin::PipeZip
                | Builtin::PipeFold
                | Builtin::PipeForEach
                | Builtin::PipeCollect
                | Builtin::PipeFirst
                | Builtin::PipeCount),
            ) => {
                let expected = match b {
                    Builtin::PipeScan | Builtin::PipeFold => 3,
                    Builtin::PipeCollect | Builtin::PipeFirst | Builtin::PipeCount => 1,
                    _ => 2,
                };
                if tail.len() != expected {
                    return Err(TypeError {
                        msg: format!("expected {expected} arguments, found {}", tail.len()),
                        pos,
                        def_idx: None,
                        kind: crate::diag::DiagnosticKind::Type,
                    });
                }
                stack.push(ExprFrame::CallFinish(CallFinishKind::Pipe {
                    builtin: b,
                    args_start,
                    args_len,
                    pos,
                }));
                for &a in tail.iter().rev() {
                    stack.push(ExprFrame::EnterExpr(a, false));
                }
                return Ok(());
            }
            _ => {}
        }
        stack.push(ExprFrame::CallFinish(CallFinishKind::Normal {
            args_start,
            args_len,
            pos,
        }));
        for &a in items.iter().rev() {
            stack.push(ExprFrame::EnterExpr(a, false));
        }
        Ok(())
    }

    fn finish_call(
        &mut self,
        kind: CallFinishKind,
        vals: &mut Vec<(TypeId, bool)>,
    ) -> Result<TypeId, TypeError> {
        match kind {
            CallFinishKind::Str {
                args_start,
                args_len,
            } => {
                let n = args_len as usize - 1;
                let start = vals.len() - n;
                let types: Vec<TypeId> = vals.drain(start..).map(|(t, _)| t).collect();
                let args = &self.ir.expr_slice(args_start, args_len)[1..];
                let single_list = types.len() == 1
                    && matches!(
                        self.infer.arena.node(self.infer.shallow_id(types[0])),
                        TypeNode::List(_)
                    );
                if single_list {
                    let lc = self.infer.arena.intern_list(TypeId::CHAR);
                    self.expect(lc, types[0], self.ir.expr_pos(args[0]))?;
                } else {
                    for (&t, &a) in types.iter().zip(args) {
                        self.expect(TypeId::TEXT, t, self.ir.expr_pos(a))?;
                    }
                }
                Ok(TypeId::TEXT)
            }
            CallFinishKind::Pipe {
                builtin,
                args_start,
                args_len,
                pos,
            } => {
                let n = args_len as usize - 1;
                let start = vals.len() - n;
                let arg_tys: Vec<TypeId> = vals.drain(start..).map(|(t, _)| t).collect();
                let args = &self.ir.expr_slice(args_start, args_len)[1..];
                self.finish_pipe_call(builtin, args, &arg_tys, pos)
            }
            CallFinishKind::Specialized {
                fn_ty,
                args_start,
                args_len,
                pos,
            } => {
                let n = args_len as usize - 1;
                let start = vals.len() - n;
                let arg_types: Vec<TypeId> = vals.drain(start..).map(|(t, _)| t).collect();
                let items = self.ir.expr_slice(args_start, args_len);
                self.finish_callee_call(fn_ty, items, &arg_types, pos)
            }
            CallFinishKind::Normal {
                args_start,
                args_len,
                pos,
            } => {
                let n = args_len as usize;
                let start = vals.len() - n;
                let all_vals: Vec<(TypeId, bool)> = vals.drain(start..).collect();
                let items = self.ir.expr_slice(args_start, args_len);
                let callee = self.infer.shallow_id(all_vals[0].0);
                let arg_types: Vec<TypeId> = all_vals[1..].iter().map(|&(t, _)| t).collect();
                self.finish_callee_call(callee, items, &arg_types, pos)
            }
        }
    }

    fn finish_callee_call(
        &mut self,
        callee: TypeId,
        items: &[ExprId],
        arg_types: &[TypeId],
        pos: Pos,
    ) -> Result<TypeId, TypeError> {
        match self.infer.arena.node(callee) {
            TypeNode::Fn {
                start,
                args_len: fn_arity,
                eff,
            } => {
                if fn_arity as usize != arg_types.len() {
                    return Err(TypeError {
                        msg: format!("expected {} arguments, found {}", fn_arity, arg_types.len()),
                        pos,
                        def_idx: None,
                        kind: crate::diag::DiagnosticKind::Type,
                    });
                }
                let slice = self.infer.arena.type_slice(start, fn_arity + 1);
                let params = slice[..fn_arity as usize].to_vec();
                let ret = slice[fn_arity as usize];
                for ((&param, &found), &arg_id) in params.iter().zip(arg_types).zip(&items[1..]) {
                    self.expect(param, found, self.ir.expr_pos(arg_id))?;
                }
                if eff != EffectRowId::PURE {
                    let resolved_eff = self.infer.resolve_effect_row_id(eff);
                    if !self.infer.arena.effect_row(resolved_eff).is_pure() {
                        let eff_with_origin = match self.ir.expr(items[0]) {
                            ExprNode::Var(name, _) => self.infer.effect_row_with_origin(
                                resolved_eff,
                                self.ir.str_arc(name),
                                pos,
                            ),
                            _ => resolved_eff,
                        };
                        self.add_effect(eff_with_origin, pos)?;
                    }
                }
                Ok(ret)
            }
            _ => {
                let ret = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let want = self.infer.arena.intern_fn(arg_types, ret, eff);
                self.expect(callee, want, pos)?;
                self.add_effect(eff, pos)?;
                Ok(ret)
            }
        }
    }

    fn union_effects(
        &mut self,
        a: EffectRowId,
        b: EffectRowId,
        pos: Pos,
    ) -> Result<EffectRowId, TypeError> {
        match self.infer.union_effect_rows_id(a, b) {
            Ok(merged) => {
                self.check_type_budget(pos)?;
                Ok(merged)
            }
            Err(UnifyError::TypeBudgetExceeded) => Err(self.type_budget_err(pos)),
            Err(UnifyError::EffectMismatch { effect, origin }) => {
                Err(Self::format_effect_mismatch(effect, origin, pos))
            }
            Err(_) => Err(TypeError {
                msg: "effect mismatch".to_string(),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            }),
        }
    }

    fn expect_pipe(&mut self, found: TypeId, pos: Pos) -> Result<(TypeId, EffectRowId), TypeError> {
        let a = self.infer.fresh_id();
        let ev = self.infer.fresh_effect_var();
        let eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
        let want = self.infer.arena.intern_pipe(a, eff);
        self.expect(want, found, pos)?;
        let ra = self.infer.resolve_id(a);
        let re = self.infer.resolve_effect_row_id(eff);
        Ok((ra, re))
    }

    fn finish_pipe_call(
        &mut self,
        b: Builtin,
        args: &[ExprId],
        arg_tys: &[TypeId],
        pos: Pos,
    ) -> Result<TypeId, TypeError> {
        match b {
            Builtin::PipeMap => {
                let (a, p_eff) = self.expect_pipe(arg_tys[0], self.ir.expr_pos(args[0]))?;
                let out_elem = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let f_eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let want_fn = self.infer.arena.intern_fn(&[a], out_elem, f_eff);
                self.expect(want_fn, arg_tys[1], self.ir.expr_pos(args[1]))?;
                let merged = self.union_effects(p_eff, f_eff, pos)?;
                Ok(self.infer.arena.intern_pipe(out_elem, merged))
            }
            Builtin::PipeFilter | Builtin::PipeTakeWhile => {
                let (a, p_eff) = self.expect_pipe(arg_tys[0], self.ir.expr_pos(args[0]))?;
                let ev = self.infer.fresh_effect_var();
                let f_eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let want_fn = self.infer.arena.intern_fn(&[a], TypeId::BOOL, f_eff);
                self.expect(want_fn, arg_tys[1], self.ir.expr_pos(args[1]))?;
                let merged = self.union_effects(p_eff, f_eff, pos)?;
                Ok(self.infer.arena.intern_pipe(a, merged))
            }
            Builtin::PipeFilterMap => {
                let (a, p_eff) = self.expect_pipe(arg_tys[0], self.ir.expr_pos(args[0]))?;
                let out_elem = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let f_eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let opt_out = self.infer.arena.intern_option(out_elem);
                let want_fn = self.infer.arena.intern_fn(&[a], opt_out, f_eff);
                self.expect(want_fn, arg_tys[1], self.ir.expr_pos(args[1]))?;
                let merged = self.union_effects(p_eff, f_eff, pos)?;
                Ok(self.infer.arena.intern_pipe(out_elem, merged))
            }
            Builtin::PipeFlatMap => {
                let (a, p_eff) = self.expect_pipe(arg_tys[0], self.ir.expr_pos(args[0]))?;
                let out_elem = self.infer.fresh_id();
                let inner_ev = self.infer.fresh_effect_var();
                let inner_eff = self
                    .infer
                    .arena
                    .intern_effect_row(ArenaEffectRow::open(inner_ev));
                let f_ev = self.infer.fresh_effect_var();
                let f_eff = self
                    .infer
                    .arena
                    .intern_effect_row(ArenaEffectRow::open(f_ev));
                let ret_pipe = self.infer.arena.intern_pipe(out_elem, inner_eff);
                let want_fn = self.infer.arena.intern_fn(&[a], ret_pipe, f_eff);
                self.expect(want_fn, arg_tys[1], self.ir.expr_pos(args[1]))?;
                let merged1 = self.union_effects(p_eff, f_eff, pos)?;
                let merged = self.union_effects(merged1, inner_eff, pos)?;
                Ok(self.infer.arena.intern_pipe(out_elem, merged))
            }
            Builtin::PipeScan => {
                let (a, p_eff) = self.expect_pipe(arg_tys[0], self.ir.expr_pos(args[0]))?;
                let init_ty = arg_tys[1];
                let ev = self.infer.fresh_effect_var();
                let f_eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let want_fn = self.infer.arena.intern_fn(&[init_ty, a], init_ty, f_eff);
                self.expect(want_fn, arg_tys[2], self.ir.expr_pos(args[2]))?;
                let merged = self.union_effects(p_eff, f_eff, pos)?;
                Ok(self.infer.arena.intern_pipe(init_ty, merged))
            }
            Builtin::PipeZip => {
                let (a, e1) = self.expect_pipe(arg_tys[0], self.ir.expr_pos(args[0]))?;
                let (b_ty, e2) = self.expect_pipe(arg_tys[1], self.ir.expr_pos(args[1]))?;
                let merged = self.union_effects(e1, e2, pos)?;
                let tup = self.infer.arena.intern_tuple(&[a, b_ty]);
                Ok(self.infer.arena.intern_pipe(tup, merged))
            }
            Builtin::PipeFold => {
                let (a, p_eff) = self.expect_pipe(arg_tys[0], self.ir.expr_pos(args[0]))?;
                let init_ty = arg_tys[1];
                let ev = self.infer.fresh_effect_var();
                let f_eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let want_fn = self.infer.arena.intern_fn(&[init_ty, a], init_ty, f_eff);
                self.expect(want_fn, arg_tys[2], self.ir.expr_pos(args[2]))?;
                let io_eff =
                    self.infer
                        .arena
                        .intern_effect_row(ArenaEffectRow::io(Some(EffectOrigin {
                            call: Arc::from("pipe/fold"),
                            pos,
                        })));
                let merged1 = self.union_effects(io_eff, p_eff, pos)?;
                let merged = self.union_effects(merged1, f_eff, pos)?;
                self.add_effect(merged, pos)?;
                Ok(init_ty)
            }
            Builtin::PipeForEach => {
                let (a, p_eff) = self.expect_pipe(arg_tys[0], self.ir.expr_pos(args[0]))?;
                let ret_ignored = self.infer.fresh_id();
                let ev = self.infer.fresh_effect_var();
                let f_eff = self.infer.arena.intern_effect_row(ArenaEffectRow::open(ev));
                let want_fn = self.infer.arena.intern_fn(&[a], ret_ignored, f_eff);
                self.expect(want_fn, arg_tys[1], self.ir.expr_pos(args[1]))?;
                let io_eff =
                    self.infer
                        .arena
                        .intern_effect_row(ArenaEffectRow::io(Some(EffectOrigin {
                            call: Arc::from("pipe/for-each"),
                            pos,
                        })));
                let merged1 = self.union_effects(io_eff, p_eff, pos)?;
                let merged = self.union_effects(merged1, f_eff, pos)?;
                self.add_effect(merged, pos)?;
                Ok(TypeId::INT)
            }
            Builtin::PipeCollect | Builtin::PipeFirst | Builtin::PipeCount => {
                let (a, p_eff) = self.expect_pipe(arg_tys[0], self.ir.expr_pos(args[0]))?;
                let io_eff =
                    self.infer
                        .arena
                        .intern_effect_row(ArenaEffectRow::io(Some(EffectOrigin {
                            call: Arc::from(b.name()),
                            pos,
                        })));
                let merged = self.union_effects(io_eff, p_eff, pos)?;
                self.add_effect(merged, pos)?;
                Ok(match b {
                    Builtin::PipeCollect => self.infer.arena.intern_list(a),
                    Builtin::PipeFirst => self.infer.arena.intern_option(a),
                    Builtin::PipeCount => TypeId::INT,
                    _ => unreachable!(),
                })
            }
            _ => unreachable!("non-pipe builtin passed to finish_pipe_call"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{LambdaNode, ParamNode};

    fn test_checker<'a>(
        ir: &'a IrArena,
        aliases: &'a TypeAliases,
    ) -> Checker<'a, 'static, 'static> {
        Checker {
            ir,
            aliases,
            infer: Infer::default(),
            env: Env::new(ir.str_count()),
            self_name: "",
            self_ty: TypeId::INT,
            commands: &[],
            specialized_commands: &[],
            used_specialized_commands: BTreeSet::new(),
            with_spec_scopes: Vec::new(),
            pipe_sources: &[],
            pure_fns: &[],
            externs: &[],
            known_io_caps: BTreeSet::new(),
            opaque_codecs: BTreeSet::new(),
            codec_sites: Vec::new(),
            #[cfg(feature = "modules")]
            defs: BTreeMap::new(),
            #[cfg(feature = "modules")]
            def_sources: &[],
            #[cfg(feature = "modules")]
            private_defs: BTreeMap::new(),
            #[cfg(feature = "modules")]
            sig_insts: Vec::new(),
            constraints: Vec::new(),
            recur_targets: Vec::new(),
            cur_eff: EffectRowId::PURE,
            fn_try_used: None,
            recover_pat_types: BTreeMap::new(),
            lambda_effs: Vec::new(),
            closed_alias_memo: BTreeMap::new(),
            opaque_inners: BTreeMap::new(),
            current_def: None,
            budget: None,
        }
    }

    fn rec(arena: &mut TypeArena, pairs: &[(&str, TypeId)], tail: Option<u32>) -> TypeId {
        let fields: Vec<(NameId, TypeId)> = pairs
            .iter()
            .map(|&(k, v)| (arena.intern_name(k), v))
            .collect();
        arena.intern_record(&fields, tail)
    }

    fn enum_ty(arena: &mut TypeArena, name: &str, variants: &[(&str, Option<TypeId>)]) -> TypeId {
        let name_id = arena.intern_name(name);
        let mut vs: Vec<(NameId, u32)> = variants
            .iter()
            .map(|&(tag, p)| (arena.intern_name(tag), p.map_or(u32::MAX, |t| t.0)))
            .collect();
        crate::ir::heapsort_by(&mut vs, |a, b| arena.name(a.0).cmp(arena.name(b.0)));
        arena.intern_enum_sorted(name_id, &vs)
    }

    #[test]
    fn record_equatability_accepts_closed_equatable_and_rejects_open_or_non_equatable_fields() {
        let mut arena = TypeArena::new();
        let closed_eq = rec(
            &mut arena,
            &[("age", TypeId::INT), ("name", TypeId::TEXT)],
            None,
        );
        assert!(is_equatable_id(&arena, closed_eq));

        let nested_eq = rec(
            &mut arena,
            &[("user", closed_eq), ("ok", TypeId::BOOL)],
            None,
        );
        assert!(is_equatable_id(&arena, nested_eq));

        let fn_ty = arena.intern_fn(&[TypeId::INT], TypeId::INT, EffectRowId::PURE);
        let closed_fn = rec(&mut arena, &[("age", TypeId::INT), ("f", fn_ty)], None);
        assert!(!is_equatable_id(&arena, closed_fn));

        let open_rec = rec(&mut arena, &[("age", TypeId::INT)], Some(0));
        assert!(!is_equatable_id(&arena, open_rec));
    }

    #[test]
    fn enum_equatability_and_class_constraints_match_adr_021_rules() {
        let ir = IrArena::new();
        let aliases = TypeAliases::new();
        let mut c = test_checker(&ir, &aliases);
        let signup = rec(&mut c.infer.arena, &[("email", TypeId::TEXT)], None);
        let eq_enum = enum_ty(
            &mut c.infer.arena,
            "Event",
            &[("Pending", None), ("Signup", Some(signup))],
        );
        let fn_ty = c
            .infer
            .arena
            .intern_fn(&[TypeId::INT], TypeId::INT, EffectRowId::PURE);
        let non_eq_enum = enum_ty(
            &mut c.infer.arena,
            "Callback",
            &[("None", None), ("Fn", Some(fn_ty))],
        );

        assert!(is_equatable_id(&c.infer.arena, eq_enum));
        assert!(!is_equatable_id(&c.infer.arena, non_eq_enum));

        assert!(c
            .settle_class(ClassConstraint {
                ty: eq_enum,
                pos: Pos::default(),
                want: Want::Eq,
                def_idx: None,
            })
            .is_ok());

        assert!(c
            .settle_class(ClassConstraint {
                ty: non_eq_enum,
                pos: Pos::default(),
                want: Want::Eq,
                def_idx: None,
            })
            .is_err());

        for want in [Want::Num, Want::Ord, Want::Key("map keys")] {
            assert!(
                c.settle_class(ClassConstraint {
                    ty: eq_enum,
                    pos: Pos::default(),
                    want,
                    def_idx: None,
                })
                .is_err(),
                "Type::Enum must be rejected for {want:?}"
            );
        }
    }

    #[test]
    fn record_class_constraints_reject_key_num_ord_and_open_eq() {
        let ir = IrArena::new();
        let aliases = TypeAliases::new();
        let mut c = test_checker(&ir, &aliases);
        let closed = rec(&mut c.infer.arena, &[("age", TypeId::INT)], None);
        let r = c.infer.fresh_var();
        let open = rec(&mut c.infer.arena, &[("age", TypeId::INT)], Some(r));

        assert!(c
            .settle_class(ClassConstraint {
                ty: closed,
                pos: Pos::default(),
                want: Want::Eq,
                def_idx: None,
            })
            .is_ok());

        let open_eq_err = c
            .settle_class(ClassConstraint {
                ty: open,
                pos: Pos::default(),
                want: Want::Eq,
                def_idx: None,
            })
            .unwrap_err();
        assert!(
            open_eq_err
                .msg
                .contains("values of type {:age int | _} cannot be compared with `=` or `!=`"),
            "{}",
            open_eq_err.msg
        );

        let key_err = c
            .settle_class(ClassConstraint {
                ty: closed,
                pos: Pos::default(),
                want: Want::Key("map keys"),
                def_idx: None,
            })
            .unwrap_err();
        assert!(
            key_err
                .msg
                .contains("map keys must be int, text, bool or char, found {:age int}"),
            "{}",
            key_err.msg
        );

        let num_err = c
            .settle_class(ClassConstraint {
                ty: closed,
                pos: Pos::default(),
                want: Want::Num,
                def_idx: None,
            })
            .unwrap_err();
        assert!(
            num_err
                .msg
                .contains("expected int or float, found {:age int}"),
            "{}",
            num_err.msg
        );

        let ord_err = c
            .settle_class(ClassConstraint {
                ty: closed,
                pos: Pos::default(),
                want: Want::Ord,
                def_idx: None,
            })
            .unwrap_err();
        assert!(
            ord_err
                .msg
                .contains("expected int, float, text, char or bool, found {:age int}"),
            "{}",
            ord_err.msg
        );
    }

    #[test]
    fn record_expect_formats_missing_field_and_cyclic_row_diagnostics() {
        let ir = IrArena::new();
        let aliases = TypeAliases::new();
        let mut c = test_checker(&ir, &aliases);
        let r = c.infer.fresh_var();
        let need_age = rec(&mut c.infer.arena, &[("age", TypeId::INT)], Some(r));
        let only_name = rec(&mut c.infer.arena, &[("name", TypeId::TEXT)], None);
        let err = c.expect(need_age, only_name, Pos::default()).unwrap_err();
        assert!(
            err.msg
                .contains("record {:name text} is missing field `:age`"),
            "{}",
            err.msg
        );

        let r2 = c.infer.fresh_var();
        let lhs = rec(&mut c.infer.arena, &[("age", TypeId::INT)], Some(r2));
        let rhs = rec(
            &mut c.infer.arena,
            &[("age", TypeId::INT), ("name", TypeId::TEXT)],
            Some(r2),
        );
        let cyc = c.expect(lhs, rhs, Pos::default()).unwrap_err();
        assert!(cyc.msg.contains("cyclic record row type"), "{}", cyc.msg);
    }

    #[test]
    fn record_row_polymorphic_scheme_instantiates_fresh_row_vars_and_carries_eq_constraints() {
        let ir = IrArena::new();
        let aliases = TypeAliases::new();
        let mut c = test_checker(&ir, &aliases);
        let row = c.infer.fresh_var();
        let open_rec = rec(&mut c.infer.arena, &[("age", TypeId::INT)], Some(row));
        let fn_ty = c
            .infer
            .arena
            .intern_fn(&[open_rec, open_rec], TypeId::BOOL, EffectRowId::PURE);
        let c_mark = c.constraints.len();
        c.require(open_rec, Pos::default(), Want::Eq);
        let scheme = c
            .generalize_let(fn_ty, c_mark)
            .expect("generalize row-poly eq");
        assert!(scheme.quantified.contains(&row));
        assert_eq!(scheme.constraints.len(), 1);

        let inst1 = c.instantiate(&scheme, Pos::default());
        let user_rec = rec(
            &mut c.infer.arena,
            &[("age", TypeId::INT), ("name", TypeId::TEXT)],
            None,
        );
        let call1 = c
            .infer
            .arena
            .intern_fn(&[user_rec, user_rec], TypeId::BOOL, EffectRowId::PURE);
        c.expect(inst1, call1, Pos::default())
            .expect("call site 1 with {:age int :name text}");

        let inst2 = c.instantiate(&scheme, Pos::default());
        let flag_rec = rec(
            &mut c.infer.arena,
            &[("age", TypeId::INT), ("active", TypeId::BOOL)],
            None,
        );
        let call2 = c
            .infer
            .arena
            .intern_fn(&[flag_rec, flag_rec], TypeId::BOOL, EffectRowId::PURE);
        c.expect(inst2, call2, Pos::default())
            .expect("call site 2 with {:age int :active bool}");

        c.settle().expect("both closed equatable call sites settle");

        let inst3 = c.instantiate(&scheme, Pos::default());
        let cb_fn = c
            .infer
            .arena
            .intern_fn(&[TypeId::INT], TypeId::INT, EffectRowId::PURE);
        let bad_rec = rec(
            &mut c.infer.arena,
            &[("age", TypeId::INT), ("cb", cb_fn)],
            None,
        );
        let call3 = c
            .infer
            .arena
            .intern_fn(&[bad_rec, bad_rec], TypeId::BOOL, EffectRowId::PURE);
        c.expect(inst3, call3, Pos::default())
            .expect("unification succeeds before Eq settle");
        let eq_err = c.settle().unwrap_err();
        assert!(
            eq_err.msg.contains("cannot be compared with `=` or `!=`"),
            "{}",
            eq_err.msg
        );
    }

    #[test]
    fn signature_rejects_record_types_as_non_boundary() {
        let mut ir = IrArena::new();
        let u = ir.intern_str("u");
        let (pstart, plen) = ir.push_params(&[ParamNode {
            name: u,
            origin: SymbolOrigin::User,
            hint: None,
            pos: Pos::default(),
        }]);
        let body = ir.push_expr(ExprNode::Int(0), Pos::default());
        let root = ir.push_lambda(LambdaNode {
            params_start: pstart,
            params_len: plen,
            body,
            ret_hint: None,
            pos: Pos::default(),
        });

        let mut arena = TypeArena::new();
        let closed_u = rec(&mut arena, &[("age", TypeId::INT)], None);
        let open_u = rec(&mut arena, &[("age", TypeId::INT)], Some(0));
        let empty_open = rec(&mut arena, &[], Some(0));

        let sig = crate::signature::from_arena_sig(
            &arena,
            &[closed_u],
            TypeId::INT,
            EffectRowId::PURE,
            &ir,
            root,
        )
        .unwrap();
        assert_eq!(sig.to_string(), "({:age int}) -> int");

        let open_sig = crate::signature::from_arena_sig(
            &arena,
            &[open_u],
            TypeId::INT,
            EffectRowId::PURE,
            &ir,
            root,
        )
        .unwrap();
        assert_eq!(open_sig.to_string(), "({:age int, ...}) -> int");

        let err = crate::signature::from_arena_sig(
            &arena,
            &[open_u],
            open_u,
            EffectRowId::PURE,
            &ir,
            root,
        )
        .unwrap_err();
        assert!(
            err.message.contains("the result has an open type"),
            "{}",
            err.message
        );

        let empty_open_sig = crate::signature::from_arena_sig(
            &arena,
            &[empty_open],
            TypeId::INT,
            EffectRowId::PURE,
            &ir,
            root,
        )
        .unwrap();
        assert_eq!(empty_open_sig.to_string(), "({...}) -> int");
    }
}
