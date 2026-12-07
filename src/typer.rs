#[cfg(feature = "modules")]
use crate::ast::{DefSig, SigEffectRow, SigType};
use crate::ast::{Expr, Hint, Kind, Lambda, Pat, PatKind, Pos, E};
use crate::builtins::Builtin;
use crate::syntax::SymbolOrigin;
#[cfg(feature = "modules")]
use crate::types::contains_skolem;
use crate::types::{
    free_effect_vars, free_vars, substitute_vars_and_effects, EffectOrigin, EffectRow, FailEffect,
    Infer, Type, UnifyError,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub(crate) type PartialArities = BTreeMap<usize, u16>;
pub(crate) type RecoverPatTypes = BTreeMap<usize, crate::signature::BoundaryType>;
pub(crate) type EffectfulLambdas = BTreeSet<usize>;

#[derive(Debug)]
pub(crate) struct TypeError {
    pub(crate) msg: String,
    pub(crate) pos: Pos,
    #[cfg_attr(not(feature = "modules"), allow(dead_code))]
    pub(crate) def_idx: Option<usize>,
}

impl TypeError {
    #[cfg(feature = "modules")]
    fn with_def_if_none(mut self, idx: usize) -> Self {
        if self.def_idx.is_none() {
            self.def_idx = Some(idx);
        }
        self
    }

    fn with_def_opt(mut self, idx: Option<usize>) -> Self {
        if self.def_idx.is_none() {
            self.def_idx = idx;
        }
        self
    }
}

#[derive(Debug)]
pub(crate) struct Inferred {
    pub(crate) params: Vec<Type>,
    pub(crate) ret: Type,
    pub(crate) effects: EffectRow,
    pub(crate) partial_arities: PartialArities,
    pub(crate) recover_pat_types: RecoverPatTypes,
    pub(crate) effectful_lambdas: EffectfulLambdas,
}

#[cfg(feature = "modules")]
#[derive(Debug)]
pub(crate) struct ModuleInferred {
    pub(crate) defs: BTreeMap<Arc<str>, Inferred>,
    pub(crate) partial_arities: PartialArities,
    pub(crate) recover_pat_types: RecoverPatTypes,
    pub(crate) effectful_lambdas: EffectfulLambdas,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Want {
    Num,
    Ord,
    Eq,
    Key(&'static str),
    #[cfg(feature = "io")]
    BoundaryRecord,
    #[cfg(feature = "io")]
    AnyCommandValue,
}

#[derive(Clone, Debug)]
struct SchemeConstraint {
    ty: Type,
    want: Want,
}

#[derive(Clone, Debug)]
struct Scheme {
    quantified: BTreeSet<u32>,
    quantified_effects: BTreeSet<u32>,
    constraints: Vec<SchemeConstraint>,
    ty: Type,
}

impl Scheme {
    fn mono(ty: Type) -> Self {
        Scheme {
            quantified: BTreeSet::new(),
            quantified_effects: BTreeSet::new(),
            constraints: Vec::new(),
            ty,
        }
    }
}

fn is_equatable(t: &Type) -> bool {
    match t {
        Type::Var(_)
        | Type::Int
        | Type::Float
        | Type::Bool
        | Type::Text
        | Type::Char
        | Type::Unit => true,
        Type::List(e) | Type::Set(e) | Type::Option(e) => is_equatable(e),
        Type::Map(k, v) => is_equatable(k) && is_equatable(v),
        Type::Tuple(ts) => ts.iter().all(is_equatable),
        Type::Record(fields, None) => fields.values().all(is_equatable),
        Type::Record(_, Some(_)) => false,
        Type::Enum(_, variants) => variants.values().flatten().all(is_equatable),
        #[cfg(feature = "modules")]
        Type::Skolem(..) => false,
        Type::Fn(..) => false,
        #[cfg(feature = "pipe")]
        Type::Pipe(_, _) => false,
    }
}

fn is_equatable_open(t: &Type) -> bool {
    match t {
        Type::Var(_)
        | Type::Int
        | Type::Float
        | Type::Bool
        | Type::Text
        | Type::Char
        | Type::Unit => true,
        Type::List(e) | Type::Set(e) | Type::Option(e) => is_equatable_open(e),
        Type::Map(k, v) => is_equatable_open(k) && is_equatable_open(v),
        Type::Tuple(ts) => ts.iter().all(is_equatable_open),
        Type::Record(fields, _) => fields.values().all(is_equatable_open),
        Type::Enum(_, variants) => variants.values().flatten().all(is_equatable_open),
        #[cfg(feature = "modules")]
        Type::Skolem(..) => false,
        Type::Fn(..) => false,
        #[cfg(feature = "pipe")]
        Type::Pipe(_, _) => false,
    }
}

struct ClassConstraint {
    ty: Type,
    pos: Pos,
    want: Want,
    def_idx: Option<usize>,
}

struct PartialConstraint {
    call_id: usize,
    target_ty: Type,
    target_pos: Pos,
    bound_tys: Vec<Type>,
    bound_pos: Vec<Pos>,
    result_ty: Type,
    pos: Pos,
    def_idx: Option<usize>,
}

enum Constraint {
    Class(ClassConstraint),
    Partial(PartialConstraint),
}

#[cfg(feature = "io")]
fn validate_command_sigs(
    commands: &[crate::io::CommandSig],
    #[cfg(feature = "pipe")] pipe_sources: &[crate::io::CommandSig],
    pos: Pos,
) -> Result<(), TypeError> {
    for sig in commands {
        if let Err(msg) = sig.validate("command") {
            return Err(TypeError {
                msg,
                pos,
                def_idx: None,
            });
        }
    }
    #[cfg(feature = "pipe")]
    for sig in pipe_sources {
        if let Err(msg) = sig.validate("pipe source") {
            return Err(TypeError {
                msg,
                pos,
                def_idx: None,
            });
        }
    }
    Ok(())
}

#[cfg(feature = "io")]
fn check_boundary_key_type(
    k: &Type,
    what: &str,
    allowed_open: Option<&BTreeSet<u32>>,
) -> Result<(), String> {
    match k {
        Type::Int | Type::Bool | Type::Text => Ok(()),
        Type::Var(id) if allowed_open.is_some_and(|s| s.contains(id)) => Ok(()),
        Type::Var(_) => Err(format!(
            "{what} in open-record command argument has an unresolved type variable; add a type annotation"
        )),
        other => Err(format!(
            "{what} `{other}` in open-record command argument is not boundary-serializable"
        )),
    }
}

#[cfg(feature = "io")]
fn check_boundary_value_type(t: &Type, allowed_open: Option<&BTreeSet<u32>>) -> Result<(), String> {
    match t {
        Type::Int | Type::Float | Type::Bool | Type::Text | Type::Unit => Ok(()),
        Type::Var(id) if allowed_open.is_some_and(|s| s.contains(id)) => Ok(()),
        Type::Var(_) => Err(
            "open-record command argument contains an unresolved type variable; add a type annotation"
                .to_string(),
        ),
        Type::Option(inner) | Type::List(inner) => check_boundary_value_type(inner, allowed_open),
        Type::Tuple(items) => {
            if items.len() < 2 {
                return Err(format!(
                    "tuple `{t}` in open-record command argument must have at least 2 elements"
                ));
            }
            for item in items {
                check_boundary_value_type(item, allowed_open)?;
            }
            Ok(())
        }
        Type::Map(k, v) => {
            check_boundary_key_type(k, "map key", allowed_open)?;
            check_boundary_value_type(v, allowed_open)
        }
        Type::Set(k) => check_boundary_key_type(k, "set element", allowed_open),
        Type::Record(fields, tail) => {
            let tail_open = tail.is_some_and(|id| allowed_open.is_some_and(|s| s.contains(&id)));
            if fields.is_empty() && !tail_open {
                return Err(
                    "open-record command argument requires a non-empty record with concrete fields"
                        .to_string(),
                );
            }
            for (name, v) in fields {
                check_boundary_value_type(v, allowed_open)
                    .map_err(|e| format!("field `:{name}`: {e}"))?;
            }
            Ok(())
        }
        Type::Enum(name, variants) => {
            if variants.is_empty() {
                return Err(format!(
                    "enum `{name}` in open-record command argument must have at least one variant"
                ));
            }
            for (tag, payload) in variants {
                if let Some(ty) = payload {
                    check_boundary_value_type(ty, allowed_open)
                        .map_err(|e| format!("variant `{name}/{tag}`: {e}"))?;
                }
            }
            Ok(())
        }
        #[cfg(feature = "modules")]
        Type::Skolem(_, name) => Err(format!(
            "type variable `{name}` in open-record command argument is not boundary-serializable"
        )),
        Type::Char => Err(
            "`char` values are not boundary-serializable in open-record command arguments"
                .to_string(),
        ),
        Type::Fn(..) => Err(
            "function values are not boundary-serializable in open-record command arguments"
                .to_string(),
        ),
        #[cfg(feature = "pipe")]
        Type::Pipe(_, _) => Err(
            "`pipe` handles are not boundary-serializable in open-record command arguments"
                .to_string(),
        ),
    }
}

#[cfg(feature = "io")]
fn check_boundary_record_type(
    t: &Type,
    allowed_open: Option<&BTreeSet<u32>>,
) -> Result<(), String> {
    match t {
        Type::Var(id) if allowed_open.is_some_and(|s| s.contains(id)) => Ok(()),
        Type::Record(..) => check_boundary_value_type(t, allowed_open),
        other => Err(format!(
            "open-record command parameter expects a record, found {other}"
        )),
    }
}

#[cfg(feature = "io")]
fn check_any_command_value_type(t: &Type) -> Result<(), String> {
    match t {
        Type::Int
        | Type::Float
        | Type::Bool
        | Type::Text
        | Type::Char
        | Type::Unit
        | Type::Var(_) => Ok(()),
        Type::Option(inner) | Type::List(inner) => check_any_command_value_type(inner),
        Type::Tuple(items) => {
            if items.len() < 2 {
                return Err(format!(
                    "tuple `{t}` in `any` command argument must have at least 2 elements"
                ));
            }
            for item in items {
                check_any_command_value_type(item)?;
            }
            Ok(())
        }
        Type::Map(k, v) => {
            match k.as_ref() {
                Type::Int | Type::Bool | Type::Text | Type::Char | Type::Var(_) => {}
                other => {
                    return Err(format!(
                        "map key `{other}` in `any` command argument is not serializable"
                    ))
                }
            }
            check_any_command_value_type(v)
        }
        Type::Set(k) => match k.as_ref() {
            Type::Int | Type::Bool | Type::Text | Type::Char | Type::Var(_) => Ok(()),
            other => Err(format!(
                "set element `{other}` in `any` command argument is not serializable"
            )),
        },
        Type::Record(fields, _) => {
            for (name, v) in fields {
                check_any_command_value_type(v).map_err(|e| format!("field `:{name}`: {e}"))?;
            }
            Ok(())
        }
        Type::Enum(name, variants) => {
            if variants.is_empty() {
                return Err(format!(
                    "enum `{name}` in `any` command argument must have at least one variant"
                ));
            }
            for (tag, payload) in variants {
                if let Some(ty) = payload {
                    check_any_command_value_type(ty)
                        .map_err(|e| format!("variant `{name}/{tag}`: {e}"))?;
                }
            }
            Ok(())
        }
        #[cfg(feature = "modules")]
        Type::Skolem(_, name) => Err(format!(
            "type variable `{name}` is not allowed in `any` command arguments"
        )),
        Type::Fn(..) => Err("function values are not allowed in `any` command arguments".into()),
        #[cfg(feature = "pipe")]
        Type::Pipe(_, _) => Err("`pipe` handles are not allowed in `any` command arguments".into()),
    }
}

pub(crate) fn check_lambda(
    name: &str,
    lambda: &Lambda,
    #[cfg(feature = "io")] commands: &[crate::io::CommandSig],
    #[cfg(feature = "pipe")] pipe_sources: &[crate::io::CommandSig],
) -> Result<Inferred, TypeError> {
    #[cfg(feature = "io")]
    validate_command_sigs(
        commands,
        #[cfg(feature = "pipe")]
        pipe_sources,
        lambda.pos,
    )?;
    let mut c = Checker {
        infer: Infer::default(),
        vars: Vec::new(),
        self_name: name,
        self_ty: Type::Int,
        #[cfg(feature = "io")]
        commands,
        #[cfg(feature = "pipe")]
        pipe_sources,
        #[cfg(feature = "modules")]
        defs: BTreeMap::new(),
        #[cfg(all(feature = "modules", feature = "io"))]
        sig_insts: Vec::new(),
        constraints: Vec::new(),
        recur_targets: Vec::new(),
        partial_arities: PartialArities::new(),
        cur_eff: None,
        fn_try_used: None,
        recover_pat_types: RecoverPatTypes::new(),
        lambda_effs: Vec::new(),
        current_def: None,
    };
    c.self_ty = c.infer.fresh();
    let ty = c.lambda(lambda)?;
    let self_ty = c.self_ty.clone();
    c.expect(&self_ty, &ty, lambda.pos)?;
    c.settle()?;
    let effectful_lambdas = c.resolve_effectful_lambdas();
    match c.infer.resolve(&ty) {
        Type::Fn(params, ret, effects) => Ok(Inferred {
            params,
            ret: *ret,
            effects: effects.map_or_else(EffectRow::pure, |e| *e),
            partial_arities: c.partial_arities,
            recover_pat_types: c.recover_pat_types,
            effectful_lambdas,
        }),
        _ => Err(TypeError {
            msg: "declaration is not a function".to_string(),
            pos: lambda.pos,
            def_idx: None,
        }),
    }
}

#[cfg(feature = "modules")]
struct SigSchemeBuild {
    scheme: Scheme,
    #[cfg_attr(not(feature = "io"), allow(dead_code))]
    row_vars: Vec<u32>,
}

#[cfg(feature = "modules")]
struct SigSchemeCtx<'a> {
    var_map: &'a mut BTreeMap<Arc<str>, u32>,
    quantified: &'a mut BTreeSet<u32>,
    row_vars: &'a mut Vec<u32>,
    eff_var_map: &'a mut BTreeMap<Arc<str>, u32>,
    quantified_effects: &'a mut BTreeSet<u32>,
}

#[cfg(feature = "modules")]
fn sig_effect_for_scheme(
    infer: &mut Infer,
    eff: &SigEffectRow,
    ctx: &mut SigSchemeCtx<'_>,
) -> EffectRow {
    let fails = eff
        .fails
        .iter()
        .map(|ft| FailEffect {
            ty: sig_type_for_scheme(infer, ft, ctx),
            origin: None,
        })
        .collect();
    let tail = eff.tail.as_ref().map(|name| {
        *ctx.eff_var_map.entry(Arc::clone(name)).or_insert_with(|| {
            let v = infer.fresh_effect_var();
            ctx.quantified_effects.insert(v);
            v
        })
    });
    EffectRow {
        io: eff.io,
        io_origin: None,
        fails,
        tail,
        tail_origin: None,
    }
}

#[cfg(feature = "modules")]
fn sig_type_for_scheme(infer: &mut Infer, st: &SigType, ctx: &mut SigSchemeCtx<'_>) -> Type {
    match st {
        SigType::Int => Type::Int,
        SigType::Float => Type::Float,
        SigType::Text => Type::Text,
        SigType::Bool => Type::Bool,
        SigType::Char => Type::Char,
        SigType::Unit => Type::Unit,
        SigType::Var(name) => {
            let id = *ctx.var_map.entry(Arc::clone(name)).or_insert_with(|| {
                let v = infer.fresh_var();
                ctx.quantified.insert(v);
                v
            });
            Type::Var(id)
        }
        SigType::Option(inner) => Type::Option(Box::new(sig_type_for_scheme(infer, inner, ctx))),
        SigType::List(inner) => Type::List(Box::new(sig_type_for_scheme(infer, inner, ctx))),
        SigType::Map(k, v) => Type::Map(
            Box::new(sig_type_for_scheme(infer, k, ctx)),
            Box::new(sig_type_for_scheme(infer, v, ctx)),
        ),
        SigType::Set(k) => Type::Set(Box::new(sig_type_for_scheme(infer, k, ctx))),
        SigType::Tuple(items) => Type::Tuple(
            items
                .iter()
                .map(|i| sig_type_for_scheme(infer, i, ctx))
                .collect(),
        ),
        SigType::Record(fields) => Type::Record(
            fields
                .iter()
                .map(|(k, v)| (Arc::clone(k), sig_type_for_scheme(infer, v, ctx)))
                .collect(),
            None,
        ),
        SigType::OpenRecord(fields) => {
            let map = fields
                .iter()
                .map(|(k, v)| (Arc::clone(k), sig_type_for_scheme(infer, v, ctx)))
                .collect();
            let row = infer.fresh_var();
            ctx.quantified.insert(row);
            ctx.row_vars.push(row);
            Type::Record(map, Some(row))
        }
        SigType::Enum(name, variants) => {
            let map = hint_enum_variants(infer, variants);
            Type::Enum(Arc::clone(name), map)
        }
        #[cfg(feature = "pipe")]
        SigType::Pipe(inner) => Type::Pipe(
            Box::new(sig_type_for_scheme(infer, inner, ctx)),
            Box::new(EffectRow::pure()),
        ),
        SigType::Fn(args, ret, eff) => Type::Fn(
            args.iter()
                .map(|a| sig_type_for_scheme(infer, a, ctx))
                .collect(),
            Box::new(sig_type_for_scheme(infer, ret, ctx)),
            sig_effect_for_scheme(infer, eff, ctx).into_fn_eff(),
        ),
    }
}

#[cfg(feature = "modules")]
fn sig_to_scheme(infer: &mut Infer, sig: &DefSig) -> SigSchemeBuild {
    let mut var_map = BTreeMap::new();
    let mut quantified = BTreeSet::new();
    let mut row_vars = Vec::new();
    let mut eff_var_map = BTreeMap::new();
    let mut quantified_effects = BTreeSet::new();
    let mut ctx = SigSchemeCtx {
        var_map: &mut var_map,
        quantified: &mut quantified,
        row_vars: &mut row_vars,
        eff_var_map: &mut eff_var_map,
        quantified_effects: &mut quantified_effects,
    };
    let params = sig
        .params
        .iter()
        .map(|p| sig_type_for_scheme(infer, p, &mut ctx))
        .collect();
    let ret = sig_type_for_scheme(infer, &sig.ret, &mut ctx);
    let effects = sig_effect_for_scheme(infer, &sig.effects, &mut ctx);
    SigSchemeBuild {
        scheme: Scheme {
            quantified,
            quantified_effects,
            constraints: Vec::new(),
            ty: Type::Fn(params, Box::new(ret), effects.into_fn_eff()),
        },
        row_vars,
    }
}

#[cfg(feature = "modules")]
struct SigRigidCtx<'a> {
    skolems: &'a mut BTreeMap<Arc<str>, (u32, Type)>,
    rigid_rows: &'a mut Vec<u32>,
    rigid_effs: &'a mut BTreeMap<Arc<str>, u32>,
}

#[cfg(feature = "modules")]
fn sig_effect_for_rigid(
    infer: &mut Infer,
    eff: &SigEffectRow,
    ctx: &mut SigRigidCtx<'_>,
) -> EffectRow {
    let fails = eff
        .fails
        .iter()
        .map(|ft| FailEffect {
            ty: sig_type_for_rigid(infer, ft, ctx),
            origin: None,
        })
        .collect();
    let tail = eff.tail.as_ref().map(|name| {
        *ctx.rigid_effs
            .entry(Arc::clone(name))
            .or_insert_with(|| infer.fresh_rigid_effect_var(Arc::clone(name)))
    });
    EffectRow {
        io: eff.io,
        io_origin: None,
        fails,
        tail,
        tail_origin: None,
    }
}

#[cfg(feature = "modules")]
fn sig_type_for_rigid(infer: &mut Infer, st: &SigType, ctx: &mut SigRigidCtx<'_>) -> Type {
    match st {
        SigType::Int => Type::Int,
        SigType::Float => Type::Float,
        SigType::Text => Type::Text,
        SigType::Bool => Type::Bool,
        SigType::Char => Type::Char,
        SigType::Unit => Type::Unit,
        SigType::Var(name) => ctx
            .skolems
            .entry(Arc::clone(name))
            .or_insert_with(|| infer.fresh_skolem(Arc::clone(name)))
            .1
            .clone(),
        SigType::Option(inner) => Type::Option(Box::new(sig_type_for_rigid(infer, inner, ctx))),
        SigType::List(inner) => Type::List(Box::new(sig_type_for_rigid(infer, inner, ctx))),
        SigType::Map(k, v) => Type::Map(
            Box::new(sig_type_for_rigid(infer, k, ctx)),
            Box::new(sig_type_for_rigid(infer, v, ctx)),
        ),
        SigType::Set(k) => Type::Set(Box::new(sig_type_for_rigid(infer, k, ctx))),
        SigType::Tuple(items) => Type::Tuple(
            items
                .iter()
                .map(|i| sig_type_for_rigid(infer, i, ctx))
                .collect(),
        ),
        SigType::Record(fields) => Type::Record(
            fields
                .iter()
                .map(|(k, v)| (Arc::clone(k), sig_type_for_rigid(infer, v, ctx)))
                .collect(),
            None,
        ),
        SigType::OpenRecord(fields) => {
            let map = fields
                .iter()
                .map(|(k, v)| (Arc::clone(k), sig_type_for_rigid(infer, v, ctx)))
                .collect();
            let row = infer.fresh_rigid_row();
            ctx.rigid_rows.push(row);
            Type::Record(map, Some(row))
        }
        SigType::Enum(name, variants) => {
            let map = hint_enum_variants(infer, variants);
            Type::Enum(Arc::clone(name), map)
        }
        #[cfg(feature = "pipe")]
        SigType::Pipe(inner) => Type::Pipe(
            Box::new(sig_type_for_rigid(infer, inner, ctx)),
            Box::new(EffectRow::pure()),
        ),
        SigType::Fn(args, ret, eff) => Type::Fn(
            args.iter()
                .map(|a| sig_type_for_rigid(infer, a, ctx))
                .collect(),
            Box::new(sig_type_for_rigid(infer, ret, ctx)),
            sig_effect_for_rigid(infer, eff, ctx).into_fn_eff(),
        ),
    }
}

#[cfg(feature = "modules")]
pub(crate) fn check_module_defs(
    defs: &[(Arc<str>, Arc<Lambda>)],
    sigs: &BTreeMap<Arc<str>, DefSig>,
    #[cfg(feature = "io")] commands: &[crate::io::CommandSig],
    #[cfg(feature = "pipe")] pipe_sources: &[crate::io::CommandSig],
) -> Result<ModuleInferred, TypeError> {
    #[cfg(feature = "io")]
    validate_command_sigs(
        commands,
        #[cfg(feature = "pipe")]
        pipe_sources,
        defs.first().map_or(Pos::default(), |(_, l)| l.pos),
    )?;
    let sccs = scc_order(defs);
    let mut c = Checker {
        infer: Infer::default(),
        vars: Vec::new(),
        self_name: "",
        self_ty: Type::Int,
        #[cfg(feature = "io")]
        commands,
        #[cfg(feature = "pipe")]
        pipe_sources,
        defs: BTreeMap::new(),
        #[cfg(feature = "io")]
        sig_insts: Vec::new(),
        constraints: Vec::new(),
        recur_targets: Vec::new(),
        partial_arities: PartialArities::new(),
        cur_eff: None,
        fn_try_used: None,
        recover_pat_types: RecoverPatTypes::new(),
        lambda_effs: Vec::new(),
        current_def: None,
    };
    let mut sig_builds: BTreeMap<usize, SigSchemeBuild> = BTreeMap::new();
    for (idx, (name, _)) in defs.iter().enumerate() {
        if let Some(defsig) = sigs.get(name) {
            let built = sig_to_scheme(&mut c.infer, defsig);
            c.defs.insert(Arc::clone(name), built.scheme.clone());
            sig_builds.insert(idx, built);
        }
    }
    for group in sccs {
        let c_mark = c.constraints.len();
        #[cfg(feature = "io")]
        c.sig_insts.clear();
        let mut group_tys = Vec::with_capacity(group.len());
        #[cfg(feature = "io")]
        let mut rigid_row_maps: Vec<(Arc<str>, BTreeMap<u32, u32>)> = Vec::new();
        for &idx in &group {
            if sig_builds.contains_key(&idx) {
                continue;
            }
            let (name, _) = &defs[idx];
            let tv = c.infer.fresh();
            c.defs.insert(Arc::clone(name), Scheme::mono(tv.clone()));
            group_tys.push((idx, tv));
        }
        for &idx in &group {
            c.current_def = Some(idx);
            let (name, lambda) = &defs[idx];
            if let Some(built) = sig_builds.get(&idx) {
                let defsig = &sigs[name];
                let mut skolems = BTreeMap::new();
                let mut rigid_rows = Vec::new();
                let mut rigid_effs = BTreeMap::new();
                let mut ctx = SigRigidCtx {
                    skolems: &mut skolems,
                    rigid_rows: &mut rigid_rows,
                    rigid_effs: &mut rigid_effs,
                };
                let rigid_params: Vec<Type> = defsig
                    .params
                    .iter()
                    .map(|p| sig_type_for_rigid(&mut c.infer, p, &mut ctx))
                    .collect();
                let rigid_ret = sig_type_for_rigid(&mut c.infer, &defsig.ret, &mut ctx);
                let rigid_eff = sig_effect_for_rigid(&mut c.infer, &defsig.effects, &mut ctx);
                #[cfg(feature = "io")]
                if !rigid_rows.is_empty() {
                    let row_map: BTreeMap<u32, u32> = rigid_rows
                        .into_iter()
                        .zip(built.row_vars.iter().copied())
                        .collect();
                    rigid_row_maps.push((Arc::clone(name), row_map));
                }
                #[cfg(not(feature = "io"))]
                let _ = built;
                c.lambda_with_sig(lambda, &rigid_params, &rigid_ret, &rigid_eff)
                    .map_err(|e| e.with_def_if_none(idx))?;
            } else {
                let tv = group_tys
                    .iter()
                    .find_map(|(i, t)| (*i == idx).then(|| t.clone()))
                    .expect("unannotated def in group_tys");
                let ty = c.lambda(lambda).map_err(|e| e.with_def_if_none(idx))?;
                c.expect(&tv, &ty, lambda.pos)
                    .map_err(|e| e.with_def_if_none(idx))?;
            }
        }
        c.current_def = None;
        c.generalize_scc(
            defs,
            &group_tys,
            #[cfg(feature = "io")]
            &rigid_row_maps,
            c_mark,
        )?;
    }
    let effectful_lambdas = c.resolve_effectful_lambdas();
    let mut out = BTreeMap::new();
    for (idx, (name, lambda)) in defs.iter().enumerate() {
        let scheme = c.defs.get(name).expect("def typed").clone();
        let ty = c
            .instantiate_for_export(&scheme, lambda.pos)
            .map_err(|e| e.with_def_if_none(idx))?;
        match ty {
            Type::Fn(params, ret, effects) => {
                out.insert(
                    Arc::clone(name),
                    Inferred {
                        params,
                        ret: *ret,
                        effects: effects.map_or_else(EffectRow::pure, |e| *e),
                        partial_arities: PartialArities::new(),
                        recover_pat_types: RecoverPatTypes::new(),
                        effectful_lambdas: EffectfulLambdas::new(),
                    },
                );
            }
            _ => {
                return Err(TypeError {
                    msg: "declaration is not a function".to_string(),
                    pos: lambda.pos,
                    def_idx: Some(idx),
                })
            }
        }
    }
    Ok(ModuleInferred {
        defs: out,
        partial_arities: c.partial_arities,
        recover_pat_types: c.recover_pat_types,
        effectful_lambdas,
    })
}

#[cfg(feature = "modules")]
fn scc_order(defs: &[(Arc<str>, Arc<Lambda>)]) -> Vec<Vec<usize>> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut name_to_idx = BTreeMap::new();
    for (i, (name, _)) in defs.iter().enumerate() {
        name_to_idx.insert(Arc::clone(name), i);
    }
    let mut adj = vec![Vec::new(); defs.len()];
    for (i, (_, lambda)) in defs.iter().enumerate() {
        let mut refs = BTreeSet::new();
        let mut bound: BTreeSet<(Arc<str>, SymbolOrigin)> = lambda
            .params
            .iter()
            .map(|p| (p.name.clone(), p.origin))
            .collect();
        collect_free_refs(&lambda.body, &mut bound, &name_to_idx, &mut refs);
        adj[i] = refs.into_iter().collect();
    }
    struct Tarjan<'a> {
        adj: &'a [Vec<usize>],
        index: usize,
        indices: Vec<Option<usize>>,
        lowlink: Vec<usize>,
        stack: Vec<usize>,
        on_stack: Vec<bool>,
        sccs: Vec<Vec<usize>>,
    }
    impl<'a> Tarjan<'a> {
        fn strongconnect(&mut self, v: usize) {
            self.indices[v] = Some(self.index);
            self.lowlink[v] = self.index;
            self.index += 1;
            self.stack.push(v);
            self.on_stack[v] = true;
            for &w in &self.adj[v] {
                if self.indices[w].is_none() {
                    self.strongconnect(w);
                    self.lowlink[v] = self.lowlink[v].min(self.lowlink[w]);
                } else if self.on_stack[w] {
                    self.lowlink[v] = self.lowlink[v].min(self.indices[w].unwrap());
                }
            }
            if self.lowlink[v] == self.indices[v].unwrap() {
                let mut comp = Vec::new();
                while let Some(w) = self.stack.pop() {
                    self.on_stack[w] = false;
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                self.sccs.push(comp);
            }
        }
    }
    let n = defs.len();
    let mut t = Tarjan {
        adj: &adj,
        index: 0,
        indices: vec![None; n],
        lowlink: vec![0; n],
        stack: Vec::new(),
        on_stack: vec![false; n],
        sccs: Vec::new(),
    };
    for v in 0..n {
        if t.indices[v].is_none() {
            t.strongconnect(v);
        }
    }
    t.sccs
}

#[cfg(feature = "modules")]
fn collect_free_refs(
    e: &Expr,
    bound: &mut std::collections::BTreeSet<(Arc<str>, SymbolOrigin)>,
    targets: &std::collections::BTreeMap<Arc<str>, usize>,
    out: &mut std::collections::BTreeSet<usize>,
) {
    match &e.kind {
        Kind::Var(name, origin) => match origin {
            SymbolOrigin::User | SymbolOrigin::Module => {
                if !bound.contains(&(Arc::clone(name), *origin)) {
                    if let Some(&idx) = targets.get(name) {
                        out.insert(idx);
                    }
                }
            }
            SymbolOrigin::Prelude => {}
        },
        Kind::If(c, t, f) => {
            collect_free_refs(c, bound, targets, out);
            collect_free_refs(t, bound, targets, out);
            collect_free_refs(f, bound, targets, out);
        }
        Kind::Cond(clauses, default) => {
            for (test, result) in clauses {
                collect_free_refs(test, bound, targets, out);
                collect_free_refs(result, bound, targets, out);
            }
            collect_free_refs(default, bound, targets, out);
        }
        Kind::Let(binds, body) | Kind::Loop(binds, body) => {
            let mut added = Vec::new();
            for (pat, val) in binds {
                collect_free_refs(val, bound, targets, out);
                let mut pvars = Vec::new();
                collect_pat_bound(pat, &mut pvars);
                for v in pvars {
                    if bound.insert(v.clone()) {
                        added.push(v);
                    }
                }
            }
            collect_free_refs(body, bound, targets, out);
            for v in added {
                bound.remove(&v);
            }
        }
        Kind::Match(scrut, arms) | Kind::Recover(scrut, arms) => {
            collect_free_refs(scrut, bound, targets, out);
            for (pat, body) in arms {
                let mut pvars = Vec::new();
                collect_pat_bound(pat, &mut pvars);
                let mut added = Vec::new();
                for v in pvars {
                    if bound.insert(v.clone()) {
                        added.push(v);
                    }
                }
                collect_free_refs(body, bound, targets, out);
                for v in added {
                    bound.remove(&v);
                }
            }
        }
        Kind::Fail(inner) | Kind::Try(inner) => {
            collect_free_refs(inner, bound, targets, out);
        }
        Kind::Finally(expr, cleanup) => {
            collect_free_refs(expr, bound, targets, out);
            collect_free_refs(cleanup, bound, targets, out);
        }
        Kind::Call(items)
        | Kind::List(items)
        | Kind::Set(items)
        | Kind::Tuple(items)
        | Kind::Recur(items) => {
            for item in items {
                collect_free_refs(item, bound, targets, out);
            }
        }
        Kind::Map(pairs) => {
            for (k, v) in pairs {
                collect_free_refs(k, bound, targets, out);
                collect_free_refs(v, bound, targets, out);
            }
        }
        Kind::Record(fields) => {
            for (_, v) in fields {
                collect_free_refs(v, bound, targets, out);
            }
        }
        Kind::GetField(rec, _) => {
            collect_free_refs(rec, bound, targets, out);
        }
        Kind::SetFields(rec, updates) => {
            collect_free_refs(rec, bound, targets, out);
            for (_, v) in updates {
                collect_free_refs(v, bound, targets, out);
            }
        }
        Kind::UpdateField(rec, _, func) => {
            collect_free_refs(rec, bound, targets, out);
            collect_free_refs(func, bound, targets, out);
        }
        Kind::Variant {
            payload: Some(inner),
            ..
        } => {
            collect_free_refs(inner, bound, targets, out);
        }
        Kind::Lambda(def) => {
            let mut added = Vec::new();
            for p in &def.params {
                let key = (p.name.clone(), p.origin);
                if bound.insert(key.clone()) {
                    added.push(key);
                }
            }
            collect_free_refs(&def.body, bound, targets, out);
            for v in added {
                bound.remove(&v);
            }
        }
        _ => {}
    }
}

#[cfg(feature = "modules")]
fn collect_pat_bound(pat: &Pat, out: &mut Vec<(Arc<str>, SymbolOrigin)>) {
    match &pat.kind {
        PatKind::Var(name, origin) => out.push((name.clone(), *origin)),
        PatKind::Cons(a, b) => {
            collect_pat_bound(a, out);
            collect_pat_bound(b, out);
        }
        PatKind::Some(inner) => collect_pat_bound(inner, out),
        PatKind::Tuple(pats) => {
            for p in pats {
                collect_pat_bound(p, out);
            }
        }
        PatKind::Record(fields) => {
            for (_, p) in fields {
                collect_pat_bound(p, out);
            }
        }
        PatKind::Variant {
            payload: Some(inner),
            ..
        } => collect_pat_bound(inner, out),
        _ => {}
    }
}

struct RecurTarget {
    param_types: Vec<Type>,
    is_fn: bool,
    used: bool,
}

#[cfg(all(feature = "modules", feature = "io"))]
struct SigInst {
    callee: Arc<str>,
    fmap: BTreeMap<u32, u32>,
    pos: Pos,
    def_idx: Option<usize>,
}

struct Checker<'a> {
    infer: Infer,
    vars: Vec<(Arc<str>, SymbolOrigin, Scheme)>,
    self_name: &'a str,
    self_ty: Type,
    #[cfg(feature = "io")]
    commands: &'a [crate::io::CommandSig],
    #[cfg(feature = "pipe")]
    pipe_sources: &'a [crate::io::CommandSig],
    #[cfg(feature = "modules")]
    defs: BTreeMap<Arc<str>, Scheme>,
    #[cfg(all(feature = "modules", feature = "io"))]
    sig_insts: Vec<SigInst>,
    constraints: Vec<Constraint>,
    recur_targets: Vec<RecurTarget>,
    partial_arities: PartialArities,
    cur_eff: Option<Box<EffectRow>>,
    fn_try_used: Option<bool>,
    recover_pat_types: RecoverPatTypes,
    lambda_effs: Vec<(usize, EffectRow)>,
    current_def: Option<usize>,
}

fn hint_enum_variants(
    infer: &mut Infer,
    variants: &BTreeMap<Arc<str>, Option<Hint>>,
) -> BTreeMap<Arc<str>, Option<Type>> {
    let mut map = BTreeMap::new();
    for (tag, payload) in variants {
        let ty = payload.as_ref().map(|h| hint_type(infer, h).0);
        map.insert(Arc::clone(tag), ty);
    }
    map
}

fn hint_record_fields(
    infer: &mut Infer,
    fields: &BTreeMap<Arc<str>, Hint>,
) -> (BTreeMap<Arc<str>, Type>, String) {
    let mut map = BTreeMap::new();
    let mut parts = Vec::with_capacity(fields.len());
    for (k, v) in fields {
        let (t, s) = hint_type(infer, v);
        map.insert(Arc::clone(k), t);
        parts.push(format!(":{k} {s}"));
    }
    (map, format!("{{{}}}", parts.join(" ")))
}

fn hint_type(infer: &mut Infer, h: &Hint) -> (Type, String) {
    match h {
        Hint::Int => (Type::Int, "int".to_string()),
        Hint::Float => (Type::Float, "float".to_string()),
        Hint::Text => (Type::Text, "text".to_string()),
        Hint::Bool => (Type::Bool, "bool".to_string()),
        Hint::Char => (Type::Char, "char".to_string()),
        Hint::Unit => (Type::Unit, "unit".to_string()),
        Hint::Option(inner) => {
            let (t, s) = hint_type(infer, inner);
            (Type::Option(Box::new(t)), format!("(option {s})"))
        }
        Hint::List(inner) => {
            let (t, s) = hint_type(infer, inner);
            (Type::List(Box::new(t)), format!("(list {s})"))
        }
        Hint::Map(k, v) => {
            let (kt, ks) = hint_type(infer, k);
            let (vt, vs) = hint_type(infer, v);
            (
                Type::Map(Box::new(kt), Box::new(vt)),
                format!("(map {ks} {vs})"),
            )
        }
        Hint::Set(k) => {
            let (kt, ks) = hint_type(infer, k);
            (Type::Set(Box::new(kt)), format!("(set {ks})"))
        }
        Hint::Tuple(items) => {
            let mut ts = Vec::with_capacity(items.len());
            let mut ss = Vec::with_capacity(items.len());
            for item in items {
                let (t, s) = hint_type(infer, item);
                ts.push(t);
                ss.push(s);
            }
            (Type::Tuple(ts), format!("[{}]", ss.join(" ")))
        }
        Hint::Record(fields) => {
            let (map, body) = hint_record_fields(infer, fields);
            (Type::Record(map, None), body)
        }
        Hint::OpenRecord(fields) => {
            let (map, body) = hint_record_fields(infer, fields);
            let row = infer.fresh_var();
            (Type::Record(map, Some(row)), format!("(open {body})"))
        }
        Hint::Enum(name, variants) => {
            let map = hint_enum_variants(infer, variants);
            (Type::Enum(Arc::clone(name), map), name.to_string())
        }
        #[cfg(feature = "pipe")]
        Hint::Pipe(inner) => {
            let (t, s) = hint_type(infer, inner);
            (
                Type::Pipe(Box::new(t), Box::new(EffectRow::pure())),
                format!("(pipe {s})"),
            )
        }
    }
}

fn clojure_hint(name: &str) -> Option<String> {
    match name {
        "defn" | "defn-" => {
            return Some("declare a function with `(fn [params] body)`".to_string());
        }
        "def" => {
            #[cfg(feature = "modules")]
            return Some(
                "declare a module function at the top level with `(def name (fn [params] body))`"
                    .to_string(),
            );
            #[cfg(not(feature = "modules"))]
            return Some("declare a function with `(fn [params] body)`".to_string());
        }
        "reduce" => return Some("did you mean `fold`?".to_string()),
        "first" => return Some("did you mean `car`?".to_string()),
        "rest" => return Some("did you mean `cdr`?".to_string()),
        "nil?" => return Some("did you mean `is_nil`?".to_string()),
        _ => {}
    }
    let snake = name.trim_end_matches('?').replace('-', "_");
    if snake != name && Builtin::from_name(&snake).is_some() {
        return Some(format!("did you mean `{snake}`?"));
    }
    None
}

impl Checker<'_> {
    fn expect(&mut self, expected: &Type, found: &Type, pos: Pos) -> Result<(), TypeError> {
        match self.infer.unify(expected, found) {
            Ok(()) => Ok(()),
            Err(UnifyError::MissingField { field, record }) => Err(TypeError {
                msg: format!("record {record} is missing field `:{field}`"),
                pos,
                def_idx: None,
            }),
            Err(UnifyError::CyclicRow) => Err(TypeError {
                msg: format!(
                    "cyclic record row type between {} and {}",
                    self.infer.resolve(expected),
                    self.infer.resolve(found)
                ),
                pos,
                def_idx: None,
            }),
            Err(UnifyError::EffectMismatch { effect, origin }) => {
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
                Err(TypeError {
                    msg,
                    pos: err_pos,
                    def_idx: None,
                })
            }
            Err(UnifyError::Mismatch) => Err(TypeError {
                msg: format!(
                    "expected {}, found {}",
                    self.infer.resolve(expected),
                    self.infer.resolve(found)
                ),
                pos,
                def_idx: None,
            }),
        }
    }

    fn require(&mut self, ty: &Type, pos: Pos, want: Want) {
        self.constraints.push(Constraint::Class(ClassConstraint {
            ty: ty.clone(),
            pos,
            want,
            def_idx: self.current_def,
        }));
    }

    fn scheme_free_vars(&self, scheme: &Scheme, out: &mut BTreeSet<u32>) {
        let mut vars = BTreeSet::new();
        free_vars(&self.infer.resolve(&scheme.ty), &mut vars);
        for sc in &scheme.constraints {
            free_vars(&self.infer.resolve(&sc.ty), &mut vars);
        }
        for v in vars {
            if !scheme.quantified.contains(&v) {
                out.insert(v);
            }
        }
    }

    fn env_free_vars(&self) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        for (_, _, scheme) in &self.vars {
            self.scheme_free_vars(scheme, &mut out);
        }
        free_vars(&self.infer.resolve(&self.self_ty), &mut out);
        for target in &self.recur_targets {
            for t in &target.param_types {
                free_vars(&self.infer.resolve(t), &mut out);
            }
        }
        #[cfg(feature = "modules")]
        for scheme in self.defs.values() {
            self.scheme_free_vars(scheme, &mut out);
        }
        for c in &self.constraints {
            if let Constraint::Partial(p) = c {
                free_vars(&self.infer.resolve(&p.target_ty), &mut out);
                for bt in &p.bound_tys {
                    free_vars(&self.infer.resolve(bt), &mut out);
                }
                free_vars(&self.infer.resolve(&p.result_ty), &mut out);
            }
        }
        out
    }

    fn check_open_class(
        &self,
        t: &Type,
        want: Want,
        pos: Pos,
        allowed_open: &BTreeSet<u32>,
    ) -> Result<(), TypeError> {
        let _ = allowed_open;
        let (ok, msg) = match (want, t) {
            (Want::Num, Type::Var(_) | Type::Int | Type::Float) => (true, String::new()),
            (Want::Num, _) => (false, format!("expected int or float, found {t}")),
            (
                Want::Ord,
                Type::Var(_) | Type::Int | Type::Float | Type::Text | Type::Char | Type::Bool,
            ) => (true, String::new()),
            (Want::Ord, _) => (
                false,
                format!("expected int, float, text, char or bool, found {t}"),
            ),
            (Want::Eq, _) if is_equatable_open(t) => (true, String::new()),
            (Want::Eq, _) => (
                false,
                format!("values of type {t} cannot be compared with `=` or `!=`"),
            ),
            (Want::Key(_), Type::Var(_) | Type::Int | Type::Text | Type::Bool | Type::Char) => {
                (true, String::new())
            }
            (Want::Key(what), _) => (
                false,
                format!("{what} must be int, text, bool or char, found {t}"),
            ),
            #[cfg(feature = "io")]
            (Want::BoundaryRecord, _) => match check_boundary_record_type(t, Some(allowed_open)) {
                Ok(()) => (true, String::new()),
                Err(msg) => (false, msg),
            },
            #[cfg(feature = "io")]
            (Want::AnyCommandValue, _) => match check_any_command_value_type(t) {
                Ok(()) => (true, String::new()),
                Err(msg) => (false, msg),
            },
        };
        if !ok {
            return Err(TypeError {
                msg,
                pos,
                def_idx: None,
            });
        }
        Ok(())
    }

    fn scheme_free_effect_vars(&self, scheme: &Scheme, out: &mut BTreeSet<u32>) {
        let mut vars = BTreeSet::new();
        free_effect_vars(&self.infer.resolve(&scheme.ty), &mut vars);
        for sc in &scheme.constraints {
            free_effect_vars(&self.infer.resolve(&sc.ty), &mut vars);
        }
        for v in vars {
            if !scheme.quantified_effects.contains(&v) {
                out.insert(v);
            }
        }
    }

    fn env_free_effect_vars(&self) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        for (_, _, scheme) in &self.vars {
            self.scheme_free_effect_vars(scheme, &mut out);
        }
        free_effect_vars(&self.infer.resolve(&self.self_ty), &mut out);
        for target in &self.recur_targets {
            for t in &target.param_types {
                free_effect_vars(&self.infer.resolve(t), &mut out);
            }
        }
        #[cfg(feature = "modules")]
        for scheme in self.defs.values() {
            self.scheme_free_effect_vars(scheme, &mut out);
        }
        for c in &self.constraints {
            if let Constraint::Partial(p) = c {
                free_effect_vars(&self.infer.resolve(&p.target_ty), &mut out);
                for bt in &p.bound_tys {
                    free_effect_vars(&self.infer.resolve(bt), &mut out);
                }
                free_effect_vars(&self.infer.resolve(&p.result_ty), &mut out);
            }
        }
        if let Some(cur_eff) = self.cur_eff.as_deref() {
            let cur = self.infer.resolve_effect_row(cur_eff);
            if let Some(t) = cur.tail {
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
        }
    }

    #[cfg(feature = "modules")]
    fn expect_effects(
        &mut self,
        allowed: &EffectRow,
        found: &EffectRow,
        pos: Pos,
    ) -> Result<(), TypeError> {
        match self.infer.check_effect_subset(found, allowed) {
            Ok(()) => Ok(()),
            Err(UnifyError::EffectMismatch { effect, origin }) => {
                Err(Self::format_effect_mismatch(effect, origin, pos))
            }
            Err(_) => Err(TypeError {
                msg: format!(
                    "effect mismatch: expected {}, found {}",
                    self.infer.resolve_effect_row(allowed),
                    self.infer.resolve_effect_row(found)
                ),
                pos,
                def_idx: None,
            }),
        }
    }

    fn add_effect(&mut self, eff: &EffectRow, pos: Pos) -> Result<(), TypeError> {
        if eff.is_pure() {
            return Ok(());
        }
        let Some(cur) = self.cur_eff.as_deref() else {
            self.cur_eff = self.infer.flatten_effect_row(eff).into_fn_eff();
            return Ok(());
        };
        match self.infer.union_effect_rows(cur, eff) {
            Ok(merged) => {
                self.cur_eff = merged.into_fn_eff();
                Ok(())
            }
            Err(UnifyError::EffectMismatch { effect, origin }) => {
                Err(Self::format_effect_mismatch(effect, origin, pos))
            }
            Err(_) => Err(TypeError {
                msg: "effect mismatch".to_string(),
                pos,
                def_idx: None,
            }),
        }
    }

    fn instantiate(&mut self, scheme: &Scheme, pos: Pos) -> Type {
        self.instantiate_with_map(scheme, pos).0
    }

    fn instantiate_with_map(&mut self, scheme: &Scheme, pos: Pos) -> (Type, BTreeMap<u32, u32>) {
        if scheme.quantified.is_empty()
            && scheme.quantified_effects.is_empty()
            && scheme.constraints.is_empty()
        {
            return (scheme.ty.clone(), BTreeMap::new());
        }
        let mut fresh_map = BTreeMap::new();
        for &q in &scheme.quantified {
            fresh_map.insert(q, self.infer.fresh_var());
        }
        let mut eff_map = BTreeMap::new();
        for &q in &scheme.quantified_effects {
            eff_map.insert(q, self.infer.fresh_effect_var());
        }
        let inst_ty = substitute_vars_and_effects(&scheme.ty, &fresh_map, &eff_map);
        for sc in &scheme.constraints {
            let inst_c_ty = substitute_vars_and_effects(&sc.ty, &fresh_map, &eff_map);
            self.require(&inst_c_ty, pos, sc.want);
        }
        (inst_ty, fresh_map)
    }

    fn generalize_let(&mut self, ty: &Type, c_mark: usize) -> Result<Scheme, TypeError> {
        let resolved = self.infer.resolve(ty);
        let mut ty_vars = BTreeSet::new();
        free_vars(&resolved, &mut ty_vars);
        let mut ty_eff_vars = BTreeSet::new();
        free_effect_vars(&resolved, &mut ty_eff_vars);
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
        for c in tail {
            match c {
                Constraint::Partial(p) => self.constraints.push(Constraint::Partial(p)),
                Constraint::Class(cl) => {
                    let rt = self.infer.resolve(&cl.ty);
                    let mut c_vars = BTreeSet::new();
                    free_vars(&rt, &mut c_vars);
                    pending.push((cl, rt, c_vars));
                }
            }
        }
        let mut allowed_open: BTreeSet<u32> = quantified.union(&env_vars).copied().collect();
        let mut captured = Vec::new();
        loop {
            let mut rest = Vec::new();
            let mut grew = false;
            for (cl, rt, c_vars) in pending {
                if c_vars.iter().any(|v| quantified.contains(v)) {
                    self.check_open_class(&rt, cl.want, cl.pos, &allowed_open)?;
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
            self.constraints.push(Constraint::Class(cl));
        }
        Ok(Scheme {
            quantified,
            quantified_effects,
            constraints: captured,
            ty: resolved,
        })
    }

    fn resolve_effectful_lambdas(&self) -> EffectfulLambdas {
        let mut out = EffectfulLambdas::new();
        for (ptr, eff) in &self.lambda_effs {
            let resolved = self.infer.resolve_effect_row(eff);
            if resolved.io || !resolved.fails.is_empty() {
                out.insert(*ptr);
            }
        }
        out
    }

    #[cfg(feature = "modules")]
    fn generalize_scc(
        &mut self,
        defs: &[(Arc<str>, Arc<Lambda>)],
        group_tys: &[(usize, Type)],
        #[cfg(feature = "io")] rigid_row_maps: &[(Arc<str>, BTreeMap<u32, u32>)],
        c_mark: usize,
    ) -> Result<(), TypeError> {
        let tail = self.constraints.split_off(c_mark);
        let mut partials = Vec::new();
        let mut classes = Vec::new();
        for c in tail {
            match c {
                Constraint::Partial(p) => partials.push(p),
                Constraint::Class(cl) => classes.push(cl),
            }
        }
        self.settle_partials(partials)?;

        let mut scc_vars = BTreeSet::new();
        let mut resolved_tys = Vec::with_capacity(group_tys.len());
        for (idx, tv) in group_tys {
            let rt = self.infer.resolve(tv);
            free_vars(&rt, &mut scc_vars);
            resolved_tys.push((*idx, rt));
        }

        #[cfg(feature = "io")]
        let mut remaining_classes = Vec::new();
        #[cfg(feature = "io")]
        {
            let mut worklist = classes;
            while !worklist.is_empty() {
                let mut next = Vec::new();
                for cl in worklist {
                    if matches!(cl.want, Want::BoundaryRecord | Want::AnyCommandValue) {
                        let rt = self.infer.resolve(&cl.ty);
                        let mut c_vars = BTreeSet::new();
                        free_vars(&rt, &mut c_vars);
                        let mut handled = false;
                        for (def_name, row_map) in rigid_row_maps {
                            if c_vars.iter().any(|v| row_map.contains_key(v)) {
                                let allowed: BTreeSet<u32> = row_map.keys().copied().collect();
                                self.check_open_class(&rt, cl.want, cl.pos, &allowed)
                                    .map_err(|e| e.with_def_opt(cl.def_idx))?;
                                let mapped =
                                    substitute_vars_and_effects(&rt, row_map, &BTreeMap::new());
                                if !contains_skolem(&mapped)
                                    && !self.infer.contains_rigid_row(&mapped)
                                {
                                    let added = {
                                        let scheme =
                                            self.defs.get_mut(def_name).expect("sig scheme");
                                        let dup = scheme
                                            .constraints
                                            .iter()
                                            .any(|sc| sc.want == cl.want && sc.ty == mapped);
                                        if dup {
                                            false
                                        } else {
                                            scheme.constraints.push(SchemeConstraint {
                                                ty: mapped.clone(),
                                                want: cl.want,
                                            });
                                            true
                                        }
                                    };
                                    if added {
                                        for inst in &self.sig_insts {
                                            if inst.callee == *def_name {
                                                next.push(ClassConstraint {
                                                    ty: substitute_vars_and_effects(
                                                        &mapped,
                                                        &inst.fmap,
                                                        &BTreeMap::new(),
                                                    ),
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
        #[cfg(not(feature = "io"))]
        let remaining_classes = classes;

        let mut open_classes: Vec<(Type, Want, BTreeSet<u32>)> = Vec::new();
        let mut closed_classes = Vec::new();
        for cl in remaining_classes {
            let rt = self.infer.resolve(&cl.ty);
            let mut c_vars = BTreeSet::new();
            free_vars(&rt, &mut c_vars);
            if c_vars.iter().any(|v| scc_vars.contains(v)) {
                self.check_open_class(&rt, cl.want, cl.pos, &scc_vars)
                    .map_err(|e| e.with_def_opt(cl.def_idx))?;
                open_classes.push((rt, cl.want, c_vars));
            } else {
                closed_classes.push(cl);
            }
        }
        self.settle_classes(closed_classes)?;

        for (idx, rt) in resolved_tys {
            let (name, lambda) = &defs[idx];
            if let Type::Fn(params, ret, Some(eff)) = &rt {
                if let Some(tail) = eff.tail {
                    if !self.infer.is_rigid_effect_row(tail) {
                        let mut param_ret_effs = BTreeSet::new();
                        for p in params {
                            free_effect_vars(p, &mut param_ret_effs);
                        }
                        free_effect_vars(ret, &mut param_ret_effs);
                        if !param_ret_effs.contains(&tail) {
                            self.infer.close_effect_var(tail);
                        }
                    }
                }
            }
            let rt = self.infer.resolve(&rt);
            if contains_skolem(&rt) || self.infer.contains_rigid_row(&rt) {
                return Err(TypeError {
                    msg: format!(
                        "rigid type variable escaped into `{name}`; add a `defsig` for `{name}`"
                    ),
                    pos: lambda.pos,
                    def_idx: Some(idx),
                });
            }
            let mut q = BTreeSet::new();
            free_vars(&rt, &mut q);
            let mut qe = BTreeSet::new();
            free_effect_vars(&rt, &mut qe);
            let mut my_constraints = Vec::new();
            for (cty, want, c_vars) in &open_classes {
                if c_vars.iter().any(|v| q.contains(v)) {
                    q.extend(c_vars.iter().copied());
                    my_constraints.push(SchemeConstraint {
                        ty: cty.clone(),
                        want: *want,
                    });
                }
            }
            self.defs.insert(
                Arc::clone(name),
                Scheme {
                    quantified: q,
                    quantified_effects: qe,
                    constraints: my_constraints,
                    ty: rt,
                },
            );
        }
        Ok(())
    }

    #[cfg(feature = "modules")]
    fn instantiate_for_export(&mut self, scheme: &Scheme, pos: Pos) -> Result<Type, TypeError> {
        let _ = pos;
        let mut fresh_map = BTreeMap::new();
        for &q in &scheme.quantified {
            fresh_map.insert(q, self.infer.fresh_var());
        }
        let mut eff_map = BTreeMap::new();
        for &q in &scheme.quantified_effects {
            eff_map.insert(q, self.infer.fresh_effect_var());
        }
        let inst_ty = substitute_vars_and_effects(&scheme.ty, &fresh_map, &eff_map);
        for sc in &scheme.constraints {
            if matches!(sc.want, Want::Num | Want::Ord) {
                let ct = self
                    .infer
                    .resolve(&substitute_vars_and_effects(&sc.ty, &fresh_map, &eff_map));
                if matches!(ct, Type::Var(_)) {
                    let _ = self.infer.unify(&ct, &Type::Int);
                }
            }
        }
        let resolved = self.infer.resolve(&inst_ty);
        if contains_skolem(&resolved) || self.infer.contains_rigid_row(&resolved) {
            return Err(TypeError {
                msg: "rigid type variable escaped into exported signature".to_string(),
                pos,
                def_idx: None,
            });
        }
        #[cfg(feature = "io")]
        {
            let mut export_vars = BTreeSet::new();
            free_vars(&resolved, &mut export_vars);
            for sc in &scheme.constraints {
                match sc.want {
                    Want::BoundaryRecord => {
                        let ct = self
                            .infer
                            .resolve(&substitute_vars_and_effects(&sc.ty, &fresh_map, &eff_map));
                        if let Err(msg) = check_boundary_record_type(&ct, Some(&export_vars)) {
                            return Err(TypeError {
                                msg,
                                pos,
                                def_idx: None,
                            });
                        }
                    }
                    Want::AnyCommandValue => {
                        let ct = self
                            .infer
                            .resolve(&substitute_vars_and_effects(&sc.ty, &fresh_map, &eff_map));
                        if let Err(msg) = check_any_command_value_type(&ct) {
                            return Err(TypeError {
                                msg,
                                pos,
                                def_idx: None,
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
        let mut partials = Vec::new();
        let mut classes = Vec::new();
        for c in std::mem::take(&mut self.constraints) {
            match c {
                Constraint::Partial(p) => partials.push(p),
                Constraint::Class(cl) => classes.push(cl),
            }
        }
        self.settle_partials(partials)?;
        self.settle_classes(classes)?;
        Ok(())
    }

    fn settle_classes(&mut self, classes: Vec<ClassConstraint>) -> Result<(), TypeError> {
        #[cfg(feature = "io")]
        let mut deferred = Vec::new();
        for c in classes {
            #[cfg(feature = "io")]
            if matches!(c.want, Want::BoundaryRecord | Want::AnyCommandValue) {
                deferred.push(c);
                continue;
            }
            self.settle_class(c)?;
        }
        #[cfg(feature = "io")]
        for c in deferred {
            self.settle_class(c)?;
        }
        Ok(())
    }

    fn settle_partials(&mut self, mut pending: Vec<PartialConstraint>) -> Result<(), TypeError> {
        while !pending.is_empty() {
            let mut next = Vec::new();
            let mut progress = false;
            for pc in pending {
                let target = self.infer.shallow(&pc.target_ty);
                let result = self.infer.shallow(&pc.result_ty);
                match (target, result) {
                    (Type::Fn(params, ret, eff), _) => {
                        let inferred_res = self
                            .apply_partial_target(
                                pc.call_id,
                                &params,
                                *ret,
                                eff.map_or_else(EffectRow::pure, |e| *e),
                                &pc.bound_tys,
                                &pc.bound_pos,
                                pc.pos,
                            )
                            .map_err(|e| e.with_def_opt(pc.def_idx))?;
                        self.expect(&pc.result_ty, &inferred_res, pc.pos)
                            .map_err(|e| e.with_def_opt(pc.def_idx))?;
                        progress = true;
                    }
                    (Type::Var(_), Type::Fn(rem_params, ret, eff)) => {
                        if rem_params.is_empty() {
                            return Err(TypeError {
                                msg: "`partial` result must take at least 1 argument; use `(fn [] ...)` for a 0-argument function".to_string(),
                                pos: pc.pos,
                                def_idx: pc.def_idx,
                            });
                        }
                        let remaining = u16::try_from(rem_params.len()).map_err(|_| TypeError {
                            msg: "`partial` remaining arity exceeds maximum".to_string(),
                            pos: pc.pos,
                            def_idx: pc.def_idx,
                        })?;
                        let mut full_params =
                            Vec::with_capacity(pc.bound_tys.len() + rem_params.len());
                        full_params.extend(pc.bound_tys);
                        full_params.extend(rem_params);
                        let target_fn = Type::Fn(full_params, ret, eff);
                        self.expect(&pc.target_ty, &target_fn, pc.pos)
                            .map_err(|e| e.with_def_opt(pc.def_idx))?;
                        self.partial_arities.insert(pc.call_id, remaining);
                        progress = true;
                    }
                    (Type::Var(_), Type::Var(_)) => {
                        next.push(pc);
                    }
                    (Type::Var(_), other) => {
                        return Err(TypeError {
                            msg: format!(
                                "`partial` returns a function, found {}",
                                self.infer.resolve(&other)
                            ),
                            pos: pc.pos,
                            def_idx: pc.def_idx,
                        });
                    }
                    (other, _) => {
                        return Err(TypeError {
                            msg: format!(
                                "`partial` expects a function, found {}",
                                self.infer.resolve(&other)
                            ),
                            pos: pc.target_pos,
                            def_idx: pc.def_idx,
                        });
                    }
                }
            }
            if !progress {
                return Err(TypeError {
                    msg: "`partial` target arity cannot be inferred; add a type annotation or call site that fixes its arity".to_string(),
                    pos: next[0].pos,
                    def_idx: next[0].def_idx,
                });
            }
            pending = next;
        }
        Ok(())
    }

    fn settle_class(&mut self, c: ClassConstraint) -> Result<(), TypeError> {
        let t = self.infer.resolve(&c.ty);
        let (ok, msg) = match (&c.want, &t) {
            (Want::Num | Want::Ord, Type::Var(_)) => {
                let _ = self.infer.unify(&t, &Type::Int);
                (true, String::new())
            }
            (Want::Num, Type::Int | Type::Float) => (true, String::new()),
            (Want::Num, _) => (false, format!("expected int or float, found {t}")),
            (Want::Ord, Type::Int | Type::Float | Type::Text | Type::Char | Type::Bool) => {
                (true, String::new())
            }
            (Want::Ord, _) => (
                false,
                format!("expected int, float, text, char or bool, found {t}"),
            ),
            (Want::Eq, _) if is_equatable(&t) => (true, String::new()),
            (Want::Eq, _) => (
                false,
                format!("values of type {t} cannot be compared with `=` or `!=`"),
            ),
            (Want::Key(_), Type::Var(_) | Type::Int | Type::Text | Type::Bool | Type::Char) => {
                (true, String::new())
            }
            (Want::Key(what), _) => (
                false,
                format!("{what} must be int, text, bool or char, found {t}"),
            ),
            #[cfg(feature = "io")]
            (Want::BoundaryRecord, _) => match check_boundary_record_type(&t, None) {
                Ok(()) => (true, String::new()),
                Err(msg) => (false, msg),
            },
            #[cfg(feature = "io")]
            (Want::AnyCommandValue, _) => match check_any_command_value_type(&t) {
                Ok(()) => (true, String::new()),
                Err(msg) => (false, msg),
            },
        };
        if !ok {
            return Err(TypeError {
                msg,
                pos: c.pos,
                def_idx: c.def_idx,
            });
        }
        Ok(())
    }

    fn expr(&mut self, e: &Expr) -> Result<Type, TypeError> {
        let (ty, _) = self.expr_in(e, false)?;
        Ok(ty)
    }

    fn expr_in(&mut self, e: &Expr, in_tail: bool) -> Result<(Type, bool), TypeError> {
        match &e.kind {
            Kind::Int(_) => Ok((Type::Int, true)),
            Kind::Float(_) => Ok((Type::Float, true)),
            Kind::Bool(_) => Ok((Type::Bool, true)),
            Kind::Unit => Ok((Type::Unit, true)),
            Kind::Text(_) => Ok((Type::Text, true)),
            Kind::Char(_) => Ok((Type::Char, true)),
            Kind::Nil => Ok((Type::Option(Box::new(self.infer.fresh())), true)),
            Kind::Var(name, origin) => Ok((self.var(name, *origin, e.pos)?, true)),
            Kind::If(c, t, f) => self.if_expr(c, t, f, in_tail),
            Kind::Cond(clauses, default) => self.cond_expr(clauses, default, in_tail),
            Kind::Let(binds, body) => self.let_expr(binds, body, in_tail),
            Kind::Loop(binds, body) => self.loop_expr(binds, body, e.pos),
            Kind::Recur(args) => self.recur_expr(args, in_tail, e.pos),
            Kind::Match(scrutinee, arms) => self.match_expr(scrutinee, arms, e.pos, in_tail),
            Kind::Fail(inner) => self.fail_expr(inner, e.pos),
            Kind::Recover(body, arms) => self.recover_expr(body, arms, e.pos, in_tail),
            Kind::Finally(body, cleanup) => self.finally_expr(body, cleanup),
            Kind::Try(inner) => self.try_expr(inner, e.pos),
            Kind::Call(items) => Ok((self.call(e, items, e.pos)?, true)),
            Kind::List(items) => {
                let elem = self.elements(items)?;
                Ok((Type::List(Box::new(elem)), true))
            }
            Kind::Set(items) => {
                let elem = self.elements(items)?;
                self.require(&elem, e.pos, Want::Key("set members"));
                Ok((Type::Set(Box::new(elem)), true))
            }
            Kind::Map(pairs) => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                for (key, value) in pairs {
                    let kt = self.expr(key)?;
                    self.expect(&k, &kt, key.pos)?;
                    let vt = self.expr(value)?;
                    self.expect(&v, &vt, value.pos)?;
                }
                self.require(&k, e.pos, Want::Key("map keys"));
                Ok((Type::Map(Box::new(k), Box::new(v)), true))
            }
            Kind::Record(fields) => {
                let mut field_types = BTreeMap::new();
                for (name, val) in fields {
                    let vt = self.expr(val)?;
                    field_types.insert(Arc::clone(name), vt);
                }
                Ok((Type::Record(field_types, None), true))
            }
            Kind::GetField(rec, field) => {
                let rec_ty = self.expr(rec)?;
                let val_ty = self.infer.fresh();
                let tail = self.infer.fresh_var();
                let mut req = BTreeMap::new();
                req.insert(Arc::clone(field), val_ty.clone());
                let want = Type::Record(req, Some(tail));
                self.expect(&want, &rec_ty, rec.pos)?;
                Ok((val_ty, true))
            }
            Kind::SetFields(rec, updates) => {
                let rec_ty = self.expr(rec)?;
                let mut req = BTreeMap::new();
                let mut val_tys = Vec::with_capacity(updates.len());
                for (field, val) in updates {
                    let vt = self.expr(val)?;
                    let expected_ty = self.infer.fresh();
                    req.insert(Arc::clone(field), expected_ty.clone());
                    val_tys.push((expected_ty, vt, val.pos));
                }
                let tail = self.infer.fresh_var();
                let want = Type::Record(req, Some(tail));
                self.expect(&want, &rec_ty, rec.pos)?;
                for (expected_ty, vt, vpos) in val_tys {
                    self.expect(&expected_ty, &vt, vpos)?;
                }
                Ok((rec_ty, true))
            }
            Kind::UpdateField(rec, field, func) => {
                let rec_ty = self.expr(rec)?;
                let field_ty = self.infer.fresh();
                let tail = self.infer.fresh_var();
                let mut req = BTreeMap::new();
                req.insert(Arc::clone(field), field_ty.clone());
                let want = Type::Record(req, Some(tail));
                self.expect(&want, &rec_ty, rec.pos)?;
                let func_ty = self.expr(func)?;
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                let expected_fn = Type::Fn(
                    vec![field_ty.clone()],
                    Box::new(field_ty),
                    eff.clone().into_fn_eff(),
                );
                self.expect(&expected_fn, &func_ty, func.pos)?;
                self.add_effect(&eff, func.pos)?;
                Ok((rec_ty, true))
            }
            Kind::Tuple(items) => {
                let mut tys = Vec::with_capacity(items.len());
                for item in items {
                    tys.push(self.expr(item)?);
                }
                Ok((Type::Tuple(tys), true))
            }
            Kind::Variant {
                enum_name,
                tag,
                variants,
                payload,
            } => {
                let variant_types = hint_enum_variants(&mut self.infer, variants);
                match (variant_types.get(tag), payload) {
                    (Some(Some(expected)), Some(expr)) => {
                        let actual = self.expr(expr)?;
                        self.expect(expected, &actual, expr.pos)?;
                    }
                    (Some(None), None) => {}
                    (Some(Some(_)), None) => {
                        return Err(TypeError {
                            msg: format!("variant `{enum_name}/{tag}` requires a payload"),
                            pos: e.pos,
                            def_idx: None,
                        });
                    }
                    (Some(None), Some(expr)) => {
                        return Err(TypeError {
                            msg: format!("variant `{enum_name}/{tag}` takes no payload"),
                            pos: expr.pos,
                            def_idx: None,
                        });
                    }
                    (None, _) => {
                        return Err(TypeError {
                            msg: format!("unknown variant `{enum_name}/{tag}`"),
                            pos: e.pos,
                            def_idx: None,
                        });
                    }
                }
                Ok((Type::Enum(Arc::clone(enum_name), variant_types), true))
            }
            Kind::Lambda(def) => Ok((self.lambda(def)?, true)),
        }
    }

    fn elements(&mut self, items: &[E]) -> Result<Type, TypeError> {
        let elem = self.infer.fresh();
        for item in items {
            let t = self.expr(item)?;
            self.expect(&elem, &t, item.pos)?;
        }
        Ok(elem)
    }

    fn var(&mut self, name: &Arc<str>, origin: SymbolOrigin, pos: Pos) -> Result<Type, TypeError> {
        if let Some((_, _, scheme)) = self
            .vars
            .iter()
            .rev()
            .find(|(n, o, _)| n == name && *o == origin)
        {
            let scheme = scheme.clone();
            return Ok(self.instantiate(&scheme, pos));
        }
        if origin != SymbolOrigin::Prelude {
            if **name == *self.self_name {
                return Ok(self.self_ty.clone());
            }
            #[cfg(feature = "modules")]
            if let Some(scheme) = self.defs.get(name) {
                let scheme = scheme.clone();
                #[cfg(feature = "io")]
                {
                    let (ty, map) = self.instantiate_with_map(&scheme, pos);
                    if !map.is_empty() {
                        self.sig_insts.push(SigInst {
                            callee: Arc::clone(name),
                            fmap: map,
                            pos,
                            def_idx: self.current_def,
                        });
                    }
                    return Ok(ty);
                }
                #[cfg(not(feature = "io"))]
                return Ok(self.instantiate(&scheme, pos));
            }
        }
        if name.as_ref() == "partial" {
            return Err(TypeError {
                msg: "`partial` can only be called directly as `(partial f arg1 ...)`".to_string(),
                pos,
                def_idx: None,
            });
        }
        if let Some(b) = Builtin::from_name(name) {
            return Ok(self.scheme(b, pos));
        }
        #[cfg(feature = "io")]
        if let Some(cmd) = self.commands.iter().find(|c| c.name == name.as_ref()) {
            let mut open_records = Vec::new();
            let mut any_values = Vec::new();
            let params = cmd
                .params
                .iter()
                .map(|p| p.to_param_type(&mut self.infer, &mut open_records, &mut any_values))
                .collect();
            for rec_ty in open_records {
                self.require(&rec_ty, pos, Want::BoundaryRecord);
            }
            for any_ty in any_values {
                self.require(&any_ty, pos, Want::AnyCommandValue);
            }
            let ret = cmd.ret.to_type();
            let eff = EffectRow::io(Some(EffectOrigin {
                call: Arc::clone(name),
                pos,
            }));
            return Ok(Type::Fn(params, Box::new(ret), eff.into_fn_eff()));
        }
        #[cfg(feature = "pipe")]
        if let Some(src) = self.pipe_sources.iter().find(|c| c.name == name.as_ref()) {
            let mut open_records = Vec::new();
            let mut any_values = Vec::new();
            let params = src
                .params
                .iter()
                .map(|p| p.to_param_type(&mut self.infer, &mut open_records, &mut any_values))
                .collect();
            for rec_ty in open_records {
                self.require(&rec_ty, pos, Want::BoundaryRecord);
            }
            for any_ty in any_values {
                self.require(&any_ty, pos, Want::AnyCommandValue);
            }
            let ret = Type::Pipe(Box::new(src.ret.to_type()), Box::new(EffectRow::pure()));
            return Ok(Type::Fn(params, Box::new(ret), None));
        }
        let msg = match clojure_hint(name) {
            Some(hint) if hint.starts_with("declare") => {
                format!("unknown symbol `{name}`: {hint}")
            }
            Some(hint) => format!("unknown symbol `{name}`; {hint}"),
            None => format!("unknown symbol `{name}`"),
        };
        Err(TypeError {
            msg,
            pos,
            def_idx: None,
        })
    }

    fn scheme(&mut self, b: Builtin, pos: Pos) -> Type {
        let list = |t: &Type| Type::List(Box::new(t.clone()));
        let option = |t: &Type| Type::Option(Box::new(t.clone()));
        let func = |args: Vec<Type>, ret: Type| Type::Fn(args, Box::new(ret), None);
        let func_eff = |args: Vec<Type>, ret: Type, eff: EffectRow| {
            Type::Fn(args, Box::new(ret), eff.into_fn_eff())
        };
        match b {
            Builtin::Add | Builtin::Sub | Builtin::Mul | Builtin::Div => {
                let a = self.infer.fresh();
                self.require(&a, pos, Want::Num);
                func(vec![a.clone(), a.clone()], a)
            }
            Builtin::Rem => func(vec![Type::Int, Type::Int], Type::Int),
            Builtin::Lt | Builtin::Gt | Builtin::Le | Builtin::Ge => {
                let a = self.infer.fresh();
                self.require(&a, pos, Want::Ord);
                func(vec![a.clone(), a], Type::Bool)
            }
            Builtin::Eq | Builtin::Ne => {
                let a = self.infer.fresh();
                self.require(&a, pos, Want::Eq);
                func(vec![a.clone(), a], Type::Bool)
            }
            Builtin::Not => func(vec![Type::Bool], Type::Bool),
            Builtin::Chars => func(vec![Type::Text], list(&Type::Char)),
            Builtin::Str => func(vec![list(&Type::Char)], Type::Text),
            Builtin::Map => {
                let (a, r) = (self.infer.fresh(), self.infer.fresh());
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func_eff(
                    vec![func_eff(vec![a.clone()], r.clone(), eff.clone()), list(&a)],
                    list(&r),
                    eff,
                )
            }
            Builtin::Fold => {
                let (a, acc) = (self.infer.fresh(), self.infer.fresh());
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func_eff(
                    vec![
                        func_eff(vec![a.clone(), acc.clone()], acc.clone(), eff.clone()),
                        acc.clone(),
                        list(&a),
                    ],
                    acc,
                    eff,
                )
            }
            Builtin::Filter => {
                let a = self.infer.fresh();
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func_eff(
                    vec![func_eff(vec![a.clone()], Type::Bool, eff.clone()), list(&a)],
                    list(&a),
                    eff,
                )
            }
            Builtin::Reverse => {
                let a = self.infer.fresh();
                func(vec![list(&a)], list(&a))
            }
            Builtin::Car => {
                let a = self.infer.fresh();
                func(vec![list(&a)], option(&a))
            }
            Builtin::Cdr => {
                let a = self.infer.fresh();
                func(vec![list(&a)], list(&a))
            }
            Builtin::Cons => {
                let a = self.infer.fresh();
                func(vec![a.clone(), list(&a)], list(&a))
            }
            Builtin::Some => {
                let a = self.infer.fresh();
                func(vec![a.clone()], option(&a))
            }
            Builtin::IsNil => {
                let a = self.infer.fresh();
                func(vec![option(&a)], Type::Bool)
            }
            Builtin::ToFloat => func(vec![Type::Int], Type::Float),
            Builtin::GetOr => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                func(
                    vec![
                        Type::Map(Box::new(k.clone()), Box::new(v.clone())),
                        k,
                        v.clone(),
                    ],
                    v,
                )
            }
            Builtin::Get => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                func(
                    vec![Type::Map(Box::new(k.clone()), Box::new(v.clone())), k],
                    option(&v),
                )
            }
            Builtin::Assoc => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                let m = Type::Map(Box::new(k.clone()), Box::new(v.clone()));
                func(vec![m.clone(), k, v], m)
            }
            Builtin::Dissoc => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                let m = Type::Map(Box::new(k.clone()), Box::new(v));
                func(vec![m.clone(), k], m)
            }
            Builtin::Update => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                let m = Type::Map(Box::new(k.clone()), Box::new(v.clone()));
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func_eff(
                    vec![m.clone(), k, func_eff(vec![v.clone()], v, eff.clone())],
                    m,
                    eff,
                )
            }
            Builtin::UpdateOr => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                let m = Type::Map(Box::new(k.clone()), Box::new(v.clone()));
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func_eff(
                    vec![
                        m.clone(),
                        k,
                        v.clone(),
                        func_eff(vec![v.clone()], v, eff.clone()),
                    ],
                    m,
                    eff,
                )
            }
            Builtin::Merge => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                let m = Type::Map(Box::new(k), Box::new(v));
                func(vec![m.clone(), m.clone()], m)
            }
            Builtin::Keys => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                func(vec![Type::Map(Box::new(k.clone()), Box::new(v))], list(&k))
            }
            Builtin::Vals => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                func(vec![Type::Map(Box::new(k), Box::new(v.clone()))], list(&v))
            }
            Builtin::Entries => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                func(
                    vec![Type::Map(Box::new(k.clone()), Box::new(v.clone()))],
                    list(&Type::Tuple(vec![k, v])),
                )
            }
            Builtin::FromEntries => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                func(
                    vec![list(&Type::Tuple(vec![k.clone(), v.clone()]))],
                    Type::Map(Box::new(k), Box::new(v)),
                )
            }
            Builtin::HasKey => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                func(
                    vec![Type::Map(Box::new(k.clone()), Box::new(v)), k],
                    Type::Bool,
                )
            }
            Builtin::MapLen => {
                let (k, v) = (self.infer.fresh(), self.infer.fresh());
                self.require(&k, pos, Want::Key("map keys"));
                func(vec![Type::Map(Box::new(k), Box::new(v))], Type::Int)
            }
            Builtin::Contains => {
                let a = self.infer.fresh();
                self.require(&a, pos, Want::Key("set members"));
                func(vec![Type::Set(Box::new(a.clone())), a], Type::Bool)
            }
            Builtin::SetConj | Builtin::SetDisj => {
                let a = self.infer.fresh();
                self.require(&a, pos, Want::Key("set members"));
                let set_a = Type::Set(Box::new(a.clone()));
                func(vec![set_a.clone(), a], set_a)
            }
            Builtin::SetUnion | Builtin::SetIntersection | Builtin::SetDifference => {
                let a = self.infer.fresh();
                self.require(&a, pos, Want::Key("set members"));
                let set_a = Type::Set(Box::new(a));
                func(vec![set_a.clone(), set_a.clone()], set_a)
            }
            Builtin::SetToList => {
                let a = self.infer.fresh();
                self.require(&a, pos, Want::Key("set members"));
                func(vec![Type::Set(Box::new(a.clone()))], list(&a))
            }
            Builtin::SetFromList => {
                let a = self.infer.fresh();
                self.require(&a, pos, Want::Key("set members"));
                func(vec![list(&a)], Type::Set(Box::new(a)))
            }
            Builtin::SetLen => {
                let a = self.infer.fresh();
                self.require(&a, pos, Want::Key("set members"));
                func(vec![Type::Set(Box::new(a))], Type::Int)
            }
            Builtin::Fst => {
                let (a, b) = (self.infer.fresh(), self.infer.fresh());
                func(vec![Type::Tuple(vec![a.clone(), b])], a)
            }
            Builtin::Snd => {
                let (a, b) = (self.infer.fresh(), self.infer.fresh());
                func(vec![Type::Tuple(vec![a, b.clone()])], b)
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeFromList => {
                let a = self.infer.fresh();
                func(
                    vec![list(&a)],
                    Type::Pipe(Box::new(a), Box::new(EffectRow::pure())),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeEmpty => {
                let a = self.infer.fresh();
                func(
                    Vec::new(),
                    Type::Pipe(Box::new(a), Box::new(EffectRow::pure())),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeOnce => {
                let a = self.infer.fresh();
                func(
                    vec![a.clone()],
                    Type::Pipe(Box::new(a), Box::new(EffectRow::pure())),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeIterate => {
                let a = self.infer.fresh();
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func(
                    vec![a.clone(), func_eff(vec![a.clone()], a.clone(), eff.clone())],
                    Type::Pipe(Box::new(a), Box::new(eff)),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeUnfold => {
                let (s, a) = (self.infer.fresh(), self.infer.fresh());
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                let step_ret = option(&Type::Tuple(vec![a.clone(), s.clone()]));
                func(
                    vec![s.clone(), func_eff(vec![s], step_ret, eff.clone())],
                    Type::Pipe(Box::new(a), Box::new(eff)),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeMap => {
                let (a, b) = (self.infer.fresh(), self.infer.fresh());
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func(
                    vec![
                        Type::Pipe(Box::new(a.clone()), Box::new(eff.clone())),
                        func_eff(vec![a], b.clone(), eff.clone()),
                    ],
                    Type::Pipe(Box::new(b), Box::new(eff)),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeFilter | Builtin::PipeTakeWhile => {
                let a = self.infer.fresh();
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func(
                    vec![
                        Type::Pipe(Box::new(a.clone()), Box::new(eff.clone())),
                        func_eff(vec![a.clone()], Type::Bool, eff.clone()),
                    ],
                    Type::Pipe(Box::new(a), Box::new(eff)),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeFilterMap => {
                let (a, b) = (self.infer.fresh(), self.infer.fresh());
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func(
                    vec![
                        Type::Pipe(Box::new(a.clone()), Box::new(eff.clone())),
                        func_eff(vec![a], option(&b), eff.clone()),
                    ],
                    Type::Pipe(Box::new(b), Box::new(eff)),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeFlatMap => {
                let (a, b) = (self.infer.fresh(), self.infer.fresh());
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                let pipe_b = Type::Pipe(Box::new(b), Box::new(eff.clone()));
                func(
                    vec![
                        Type::Pipe(Box::new(a.clone()), Box::new(eff.clone())),
                        func_eff(vec![a], pipe_b.clone(), eff),
                    ],
                    pipe_b,
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeScan => {
                let (a, s) = (self.infer.fresh(), self.infer.fresh());
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func(
                    vec![
                        Type::Pipe(Box::new(a.clone()), Box::new(eff.clone())),
                        s.clone(),
                        func_eff(vec![s.clone(), a], s.clone(), eff.clone()),
                    ],
                    Type::Pipe(Box::new(s), Box::new(eff)),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeTake
            | Builtin::PipeDrop
            | Builtin::PipeThrottle
            | Builtin::PipeDebounce
            | Builtin::PipeTimeout
            | Builtin::PipeDelayBy => {
                let a = self.infer.fresh();
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                let pipe_a = Type::Pipe(Box::new(a), Box::new(eff));
                func(vec![pipe_a.clone(), Type::Int], pipe_a)
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeChunks => {
                let a = self.infer.fresh();
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func(
                    vec![
                        Type::Pipe(Box::new(a.clone()), Box::new(eff.clone())),
                        Type::Int,
                    ],
                    Type::Pipe(Box::new(list(&a)), Box::new(eff)),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeChunksTimeout => {
                let a = self.infer.fresh();
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func(
                    vec![
                        Type::Pipe(Box::new(a.clone()), Box::new(eff.clone())),
                        Type::Int,
                        Type::Int,
                    ],
                    Type::Pipe(Box::new(list(&a)), Box::new(eff)),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeMerge => {
                let a = self.infer.fresh();
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                let pipe_a = Type::Pipe(Box::new(a), Box::new(eff));
                func(vec![list(&pipe_a)], pipe_a)
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeZip => {
                let (a, b) = (self.infer.fresh(), self.infer.fresh());
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func(
                    vec![
                        Type::Pipe(Box::new(a.clone()), Box::new(eff.clone())),
                        Type::Pipe(Box::new(b.clone()), Box::new(eff.clone())),
                    ],
                    Type::Pipe(Box::new(Type::Tuple(vec![a, b])), Box::new(eff)),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeEnumerate => {
                let a = self.infer.fresh();
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                func(
                    vec![Type::Pipe(Box::new(a.clone()), Box::new(eff.clone()))],
                    Type::Pipe(Box::new(Type::Tuple(vec![Type::Int, a])), Box::new(eff)),
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeFold => {
                let (a, b) = (self.infer.fresh(), self.infer.fresh());
                let tail = self.infer.fresh_effect_var();
                let eff = EffectRow::open(tail);
                let term_eff = EffectRow {
                    io: true,
                    io_origin: Some(EffectOrigin {
                        call: Arc::from("pipe/fold"),
                        pos,
                    }),
                    fails: Vec::new(),
                    tail: Some(tail),
                    tail_origin: None,
                };
                func_eff(
                    vec![
                        Type::Pipe(Box::new(a.clone()), Box::new(eff.clone())),
                        b.clone(),
                        func_eff(vec![b.clone(), a], b.clone(), eff),
                    ],
                    b,
                    term_eff,
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeCollect => {
                let a = self.infer.fresh();
                let tail = self.infer.fresh_effect_var();
                let eff = EffectRow::open(tail);
                let term_eff = EffectRow {
                    io: true,
                    io_origin: Some(EffectOrigin {
                        call: Arc::from("pipe/collect"),
                        pos,
                    }),
                    fails: Vec::new(),
                    tail: Some(tail),
                    tail_origin: None,
                };
                func_eff(
                    vec![Type::Pipe(Box::new(a.clone()), Box::new(eff))],
                    list(&a),
                    term_eff,
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeFirst => {
                let a = self.infer.fresh();
                let tail = self.infer.fresh_effect_var();
                let eff = EffectRow::open(tail);
                let term_eff = EffectRow {
                    io: true,
                    io_origin: Some(EffectOrigin {
                        call: Arc::from("pipe/first"),
                        pos,
                    }),
                    fails: Vec::new(),
                    tail: Some(tail),
                    tail_origin: None,
                };
                func_eff(
                    vec![Type::Pipe(Box::new(a.clone()), Box::new(eff))],
                    option(&a),
                    term_eff,
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeCount => {
                let a = self.infer.fresh();
                let tail = self.infer.fresh_effect_var();
                let eff = EffectRow::open(tail);
                let term_eff = EffectRow {
                    io: true,
                    io_origin: Some(EffectOrigin {
                        call: Arc::from("pipe/count"),
                        pos,
                    }),
                    fails: Vec::new(),
                    tail: Some(tail),
                    tail_origin: None,
                };
                func_eff(
                    vec![Type::Pipe(Box::new(a), Box::new(eff))],
                    Type::Int,
                    term_eff,
                )
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeForEach => {
                let (a, b) = (self.infer.fresh(), self.infer.fresh());
                let tail = self.infer.fresh_effect_var();
                let eff = EffectRow::open(tail);
                let term_eff = EffectRow {
                    io: true,
                    io_origin: Some(EffectOrigin {
                        call: Arc::from("pipe/for_each"),
                        pos,
                    }),
                    fails: Vec::new(),
                    tail: Some(tail),
                    tail_origin: None,
                };
                func_eff(
                    vec![
                        Type::Pipe(Box::new(a.clone()), Box::new(eff.clone())),
                        func_eff(vec![a], b, eff),
                    ],
                    Type::Int,
                    term_eff,
                )
            }
        }
    }

    fn join(&mut self, a: &Type, b: &Type, pos: Pos) -> Result<Type, TypeError> {
        let (sa, sb) = (self.infer.shallow(a), self.infer.shallow(b));
        let plain = |t: &Type| !matches!(t, Type::Var(_) | Type::Option(_));
        match (&sa, &sb) {
            (Type::Option(x), other) if plain(other) => {
                self.expect(x, other, pos)?;
                Ok(sa.clone())
            }
            (other, Type::Option(y)) if plain(other) => {
                self.expect(y, other, pos)?;
                Ok(sb.clone())
            }
            #[cfg(feature = "pipe")]
            (Type::Pipe(x, ex), Type::Pipe(y, ey)) => {
                let elem = self.join(x, y, pos)?;
                let merged = self.union_effects(ex, ey, pos)?;
                Ok(Type::Pipe(Box::new(elem), Box::new(merged)))
            }
            _ => {
                self.expect(&sa, &sb, pos)?;
                Ok(sa)
            }
        }
    }

    fn if_expr(&mut self, c: &E, t: &E, f: &E, in_tail: bool) -> Result<(Type, bool), TypeError> {
        let ct = self.expr(c)?;
        self.expect(&Type::Bool, &ct, c.pos)?;
        let (tt, t_exit) = self.expr_in(t, in_tail)?;
        let (ft, f_exit) = self.expr_in(f, in_tail)?;
        let ty = self.join(&tt, &ft, f.pos)?;
        Ok((ty, t_exit || f_exit))
    }

    fn cond_expr(
        &mut self,
        clauses: &[(E, E)],
        default: &E,
        in_tail: bool,
    ) -> Result<(Type, bool), TypeError> {
        let mut results = Vec::with_capacity(clauses.len());
        let mut any_exit = false;
        for (test, result) in clauses {
            let ct = self.expr(test)?;
            self.expect(&Type::Bool, &ct, test.pos)?;
            let (rt, r_exit) = self.expr_in(result, in_tail)?;
            any_exit |= r_exit;
            results.push(rt);
        }
        let (mut joined, d_exit) = self.expr_in(default, in_tail)?;
        any_exit |= d_exit;
        let mut rest_pos = default.pos;
        for ((test, _), ty) in clauses.iter().zip(&results).rev() {
            joined = self.join(ty, &joined, rest_pos)?;
            rest_pos = test.pos;
        }
        Ok((joined, any_exit))
    }

    fn let_expr(
        &mut self,
        binds: &[(Pat, E)],
        body: &E,
        in_tail: bool,
    ) -> Result<(Type, bool), TypeError> {
        let mark = self.vars.len();
        for (pat, value) in binds {
            if matches!(value.kind, Kind::Lambda(_)) {
                if let PatKind::Var(name, origin) = &pat.kind {
                    let c_mark = self.constraints.len();
                    let vt = self.expr(value)?;
                    let scheme = self.generalize_let(&vt, c_mark)?;
                    self.vars.push((name.clone(), *origin, scheme));
                    continue;
                }
            }
            let vt = self.expr(value)?;
            let pt = self.pat(pat)?;
            self.expect(&pt, &vt, value.pos)?;
        }
        let res = self.expr_in(body, in_tail);
        self.vars.truncate(mark);
        res
    }

    fn loop_expr(
        &mut self,
        binds: &[(Pat, E)],
        body: &E,
        pos: Pos,
    ) -> Result<(Type, bool), TypeError> {
        let mark = self.vars.len();
        let mut bind_types = Vec::with_capacity(binds.len());
        for (pat, value) in binds {
            let vt = self.expr(value)?;
            let pt = self.pat(pat)?;
            self.expect(&pt, &vt, value.pos)?;
            bind_types.push(pt);
        }
        self.recur_targets.push(RecurTarget {
            param_types: bind_types,
            is_fn: false,
            used: false,
        });
        let body_res = self.expr_in(body, true);
        self.recur_targets.pop();
        self.vars.truncate(mark);
        let (ty, can_exit) = body_res?;
        if !can_exit {
            return Err(TypeError {
                msg: "loop has no exit path: every branch ends in `recur`".to_string(),
                pos,
                def_idx: None,
            });
        }
        Ok((ty, true))
    }

    fn recur_expr(
        &mut self,
        args: &[E],
        in_tail: bool,
        pos: Pos,
    ) -> Result<(Type, bool), TypeError> {
        if !in_tail {
            return Err(TypeError {
                msg: "`recur` is only valid in tail position".to_string(),
                pos,
                def_idx: None,
            });
        }
        let Some(target) = self.recur_targets.last_mut() else {
            return Err(TypeError {
                msg: "`recur` has no enclosing `loop` or `fn`".to_string(),
                pos,
                def_idx: None,
            });
        };
        target.used = true;
        let expected_types = target.param_types.clone();
        let is_fn = target.is_fn;
        if args.len() != expected_types.len() {
            let what = if is_fn {
                "fn parameters"
            } else {
                "loop bindings"
            };
            return Err(TypeError {
                msg: format!(
                    "`recur` expects {} arguments to match {what}, found {}",
                    expected_types.len(),
                    args.len()
                ),
                pos,
                def_idx: None,
            });
        }
        for (arg, expected) in args.iter().zip(&expected_types) {
            let at = self.expr(arg)?;
            self.expect(expected, &at, arg.pos)?;
        }
        Ok((self.infer.fresh(), false))
    }

    fn match_expr(
        &mut self,
        scrutinee: &E,
        arms: &[(Pat, E)],
        pos: Pos,
        in_tail: bool,
    ) -> Result<(Type, bool), TypeError> {
        let st = self.expr(scrutinee)?;
        let mut result: Option<Type> = None;
        let mut any_exit = false;
        for (pat, body) in arms {
            let mark = self.vars.len();
            let pt = self.pat(pat)?;
            self.expect(&st, &pt, pat.pos)?;
            let body_res = self.expr_in(body, in_tail);
            self.vars.truncate(mark);
            let (bt, b_exit) = body_res?;
            any_exit |= b_exit;
            result = Some(match result {
                None => bt,
                Some(prev) => self.join(&prev, &bt, body.pos)?,
            });
        }
        let scrutinee_ty = self.infer.resolve(&st);
        check_match_arms(arms, &scrutinee_ty, pos)?;
        Ok((result.unwrap_or_else(|| self.infer.fresh()), any_exit))
    }

    fn pat(&mut self, p: &Pat) -> Result<Type, TypeError> {
        match &p.kind {
            PatKind::Wild => Ok(self.infer.fresh()),
            PatKind::Var(name, origin) => {
                let t = self.infer.fresh();
                self.vars
                    .push((name.clone(), *origin, Scheme::mono(t.clone())));
                Ok(t)
            }
            PatKind::Int(_) => Ok(Type::Int),
            PatKind::Bool(_) => Ok(Type::Bool),
            PatKind::Unit => Ok(Type::Unit),
            PatKind::Text(_) => Ok(Type::Text),
            PatKind::Char(_) => Ok(Type::Char),
            PatKind::EmptyList => Ok(Type::List(Box::new(self.infer.fresh()))),
            PatKind::Cons(head, tail) => {
                let ht = self.pat(head)?;
                let tt = self.pat(tail)?;
                self.expect(&tt, &Type::List(Box::new(ht)), tail.pos)?;
                Ok(tt)
            }
            PatKind::Nil => Ok(Type::Option(Box::new(self.infer.fresh()))),
            PatKind::Some(inner) => {
                let it = self.pat(inner)?;
                Ok(Type::Option(Box::new(it)))
            }
            PatKind::Tuple(pats) => {
                let mut tys = Vec::with_capacity(pats.len());
                for pat in pats {
                    tys.push(self.pat(pat)?);
                }
                Ok(Type::Tuple(tys))
            }
            PatKind::Record(fields) => {
                let mut map = BTreeMap::new();
                for (name, sub) in fields {
                    let ty = self.pat(sub)?;
                    map.insert(Arc::clone(name), ty);
                }
                Ok(Type::Record(map, Some(self.infer.fresh_var())))
            }
            PatKind::Variant {
                enum_name,
                tag,
                variants,
                payload,
            } => {
                let variant_types = hint_enum_variants(&mut self.infer, variants);
                match (variant_types.get(tag), payload) {
                    (Some(Some(expected)), Some(sub)) => {
                        let actual = self.pat(sub)?;
                        self.expect(expected, &actual, sub.pos)?;
                    }
                    (Some(None), None) => {}
                    (Some(Some(_)), None) => {
                        return Err(TypeError {
                            msg: format!(
                                "variant pattern `{enum_name}/{tag}` requires a payload pattern"
                            ),
                            pos: p.pos,
                            def_idx: None,
                        });
                    }
                    (Some(None), Some(sub)) => {
                        return Err(TypeError {
                            msg: format!("variant pattern `{enum_name}/{tag}` takes no payload"),
                            pos: sub.pos,
                            def_idx: None,
                        });
                    }
                    (None, _) => {
                        return Err(TypeError {
                            msg: format!("unknown variant `{enum_name}/{tag}`"),
                            pos: p.pos,
                            def_idx: None,
                        });
                    }
                }
                Ok(Type::Enum(Arc::clone(enum_name), variant_types))
            }
        }
    }

    fn is_shadowed_for(&self, name: &Arc<str>, origin: SymbolOrigin) -> bool {
        if self.vars.iter().any(|(n, o, _)| n == name && *o == origin) {
            return true;
        }
        if origin == SymbolOrigin::Prelude {
            return false;
        }
        let self_def = self.self_name == name.as_ref();
        #[cfg(feature = "modules")]
        let module_def = self.defs.contains_key(name);
        #[cfg(not(feature = "modules"))]
        let module_def = false;
        self_def || module_def
    }

    fn is_unshadowed_partial(&self, head: &Expr) -> bool {
        matches!(
            &head.kind,
            Kind::Var(name, origin)
                if name.as_ref() == "partial" && !self.is_shadowed_for(name, *origin)
        )
    }

    fn direct_builtin(&self, head: &Expr) -> Option<Builtin> {
        let Kind::Var(name, origin) = &head.kind else {
            return None;
        };
        if self.is_shadowed_for(name, *origin) {
            return None;
        }
        Builtin::from_name(name)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_partial_target(
        &mut self,
        call_id: usize,
        params: &[Type],
        ret: Type,
        eff: EffectRow,
        bound_tys: &[Type],
        bound_pos: &[Pos],
        pos: Pos,
    ) -> Result<Type, TypeError> {
        let n = params.len();
        let k = bound_tys.len();
        if n < 2 {
            return Err(TypeError {
                msg: format!(
                "`partial` requires a function of at least 2 arguments, found {n}-argument function"
            ),
                pos,
                def_idx: None,
            });
        }
        if k >= n {
            return Err(TypeError { msg: format!(
                "`partial` bound {k} arguments for a {n}-argument function; must leave at least 1 argument"
            ), pos, def_idx: None });
        }
        for ((param, found), &arg_pos) in params[..k].iter().zip(bound_tys).zip(bound_pos) {
            self.expect(param, found, arg_pos)?;
        }
        let remaining = u16::try_from(n - k).map_err(|_| TypeError {
            msg: "`partial` remaining arity exceeds maximum".to_string(),
            pos,
            def_idx: None,
        })?;
        self.partial_arities.insert(call_id, remaining);
        if !eff.is_pure() {
            self.lambda_effs.push((call_id, eff.clone()));
        }
        Ok(Type::Fn(
            params[k..].to_vec(),
            Box::new(ret),
            eff.into_fn_eff(),
        ))
    }

    fn partial_call(&mut self, call_expr: &Expr, args: &[E], pos: Pos) -> Result<Type, TypeError> {
        if args.len() < 2 {
            return Err(TypeError {
                msg: "`partial` expects a function and at least one bound argument".to_string(),
                pos,
                def_idx: None,
            });
        }
        let call_id = std::ptr::from_ref(call_expr) as usize;
        let target_ty = self.expr(&args[0])?;
        let mut bound_tys = Vec::with_capacity(args.len() - 1);
        let mut bound_pos = Vec::with_capacity(args.len() - 1);
        for arg in &args[1..] {
            bound_tys.push(self.expr(arg)?);
            bound_pos.push(arg.pos);
        }
        match self.infer.shallow(&target_ty) {
            Type::Fn(params, ret, eff) => self.apply_partial_target(
                call_id,
                &params,
                *ret,
                eff.map_or_else(EffectRow::pure, |e| *e),
                &bound_tys,
                &bound_pos,
                pos,
            ),
            Type::Var(_) => {
                let result_ty = self.infer.fresh();
                self.constraints
                    .push(Constraint::Partial(PartialConstraint {
                        call_id,
                        target_ty,
                        target_pos: args[0].pos,
                        bound_tys,
                        bound_pos,
                        result_ty: result_ty.clone(),
                        pos,
                        def_idx: self.current_def,
                    }));
                Ok(result_ty)
            }
            other => Err(TypeError {
                msg: format!(
                    "`partial` expects a function, found {}",
                    self.infer.resolve(&other)
                ),
                pos: args[0].pos,
                def_idx: None,
            }),
        }
    }

    fn str_call(&mut self, args: &[E]) -> Result<Type, TypeError> {
        let mut types = Vec::with_capacity(args.len());
        for a in args {
            types.push(self.expr(a)?);
        }
        let single_list =
            types.len() == 1 && matches!(self.infer.shallow(&types[0]), Type::List(_));
        if single_list {
            self.expect(&Type::List(Box::new(Type::Char)), &types[0], args[0].pos)?;
        } else {
            for (t, a) in types.iter().zip(args) {
                self.expect(&Type::Text, t, a.pos)?;
            }
        }
        Ok(Type::Text)
    }

    fn assoc_call(&mut self, args: &[E], pos: Pos) -> Result<Type, TypeError> {
        if args.len() < 3 || !(args.len() - 1).is_multiple_of(2) {
            return Err(TypeError {
                msg: "assoc expects a map followed by one or more key/value pairs".to_string(),
                pos,
                def_idx: None,
            });
        }
        let (k, v) = (self.infer.fresh(), self.infer.fresh());
        self.require(&k, pos, Want::Key("map keys"));
        let map_ty = Type::Map(Box::new(k.clone()), Box::new(v.clone()));
        let mt = self.expr(&args[0])?;
        self.expect(&map_ty, &mt, args[0].pos)?;
        for [key, val] in args[1..].as_chunks::<2>().0 {
            let kt = self.expr(key)?;
            self.expect(&k, &kt, key.pos)?;
            let vt = self.expr(val)?;
            self.expect(&v, &vt, val.pos)?;
        }
        Ok(map_ty)
    }

    fn dissoc_call(&mut self, args: &[E], pos: Pos) -> Result<Type, TypeError> {
        if args.len() < 2 {
            return Err(TypeError {
                msg: "dissoc expects a map followed by one or more keys".to_string(),
                pos,
                def_idx: None,
            });
        }
        let (k, v) = (self.infer.fresh(), self.infer.fresh());
        self.require(&k, pos, Want::Key("map keys"));
        let map_ty = Type::Map(Box::new(k.clone()), Box::new(v));
        let mt = self.expr(&args[0])?;
        self.expect(&map_ty, &mt, args[0].pos)?;
        for key in &args[1..] {
            let kt = self.expr(key)?;
            self.expect(&k, &kt, key.pos)?;
        }
        Ok(map_ty)
    }

    fn merge_call(&mut self, args: &[E], pos: Pos) -> Result<Type, TypeError> {
        if args.len() < 2 {
            return Err(TypeError {
                msg: "merge expects at least 2 maps".to_string(),
                pos,
                def_idx: None,
            });
        }
        let (k, v) = (self.infer.fresh(), self.infer.fresh());
        self.require(&k, pos, Want::Key("map keys"));
        let map_ty = Type::Map(Box::new(k), Box::new(v));
        for m in args {
            let mt = self.expr(m)?;
            self.expect(&map_ty, &mt, m.pos)?;
        }
        Ok(map_ty)
    }

    #[cfg(feature = "pipe")]
    fn union_effects(
        &mut self,
        a: &EffectRow,
        b: &EffectRow,
        pos: Pos,
    ) -> Result<EffectRow, TypeError> {
        match self.infer.union_effect_rows(a, b) {
            Ok(merged) => Ok(merged),
            Err(UnifyError::EffectMismatch { effect, origin }) => {
                Err(Self::format_effect_mismatch(effect, origin, pos))
            }
            Err(_) => Err(TypeError {
                msg: "effect mismatch".to_string(),
                pos,
                def_idx: None,
            }),
        }
    }

    #[cfg(feature = "pipe")]
    fn expect_pipe(&mut self, found: &Type, pos: Pos) -> Result<(Type, EffectRow), TypeError> {
        let a = self.infer.fresh();
        let eff = EffectRow::open(self.infer.fresh_effect_var());
        self.expect(
            &Type::Pipe(Box::new(a.clone()), Box::new(eff.clone())),
            found,
            pos,
        )?;
        Ok((self.infer.resolve(&a), self.infer.resolve_effect_row(&eff)))
    }

    #[cfg(feature = "pipe")]
    fn pipe_call(&mut self, b: Builtin, args: &[E], pos: Pos) -> Result<Type, TypeError> {
        let check_arity = |expected: usize| -> Result<(), TypeError> {
            if args.len() != expected {
                return Err(TypeError {
                    msg: format!("expected {expected} arguments, found {}", args.len()),
                    pos,
                    def_idx: None,
                });
            }
            Ok(())
        };
        let fn_ty = |params: Vec<Type>, ret: Type, eff: EffectRow| {
            Type::Fn(params, Box::new(ret), eff.into_fn_eff())
        };
        match b {
            Builtin::PipeMap => {
                check_arity(2)?;
                let p_ty = self.expr(&args[0])?;
                let f_ty = self.expr(&args[1])?;
                let (a, p_eff) = self.expect_pipe(&p_ty, args[0].pos)?;
                let out_elem = self.infer.fresh();
                let f_eff = EffectRow::open(self.infer.fresh_effect_var());
                self.expect(
                    &fn_ty(vec![a], out_elem.clone(), f_eff.clone()),
                    &f_ty,
                    args[1].pos,
                )?;
                let merged = self.union_effects(&p_eff, &f_eff, pos)?;
                Ok(Type::Pipe(Box::new(out_elem), Box::new(merged)))
            }
            Builtin::PipeFilter | Builtin::PipeTakeWhile => {
                check_arity(2)?;
                let p_ty = self.expr(&args[0])?;
                let f_ty = self.expr(&args[1])?;
                let (a, p_eff) = self.expect_pipe(&p_ty, args[0].pos)?;
                let f_eff = EffectRow::open(self.infer.fresh_effect_var());
                self.expect(
                    &fn_ty(vec![a.clone()], Type::Bool, f_eff.clone()),
                    &f_ty,
                    args[1].pos,
                )?;
                let merged = self.union_effects(&p_eff, &f_eff, pos)?;
                Ok(Type::Pipe(Box::new(a), Box::new(merged)))
            }
            Builtin::PipeFilterMap => {
                check_arity(2)?;
                let p_ty = self.expr(&args[0])?;
                let f_ty = self.expr(&args[1])?;
                let (a, p_eff) = self.expect_pipe(&p_ty, args[0].pos)?;
                let out_elem = self.infer.fresh();
                let f_eff = EffectRow::open(self.infer.fresh_effect_var());
                self.expect(
                    &fn_ty(
                        vec![a],
                        Type::Option(Box::new(out_elem.clone())),
                        f_eff.clone(),
                    ),
                    &f_ty,
                    args[1].pos,
                )?;
                let merged = self.union_effects(&p_eff, &f_eff, pos)?;
                Ok(Type::Pipe(Box::new(out_elem), Box::new(merged)))
            }
            Builtin::PipeFlatMap => {
                check_arity(2)?;
                let p_ty = self.expr(&args[0])?;
                let f_ty = self.expr(&args[1])?;
                let (a, p_eff) = self.expect_pipe(&p_ty, args[0].pos)?;
                let out_elem = self.infer.fresh();
                let inner_eff = EffectRow::open(self.infer.fresh_effect_var());
                let f_eff = EffectRow::open(self.infer.fresh_effect_var());
                let ret_pipe = Type::Pipe(Box::new(out_elem.clone()), Box::new(inner_eff.clone()));
                self.expect(&fn_ty(vec![a], ret_pipe, f_eff.clone()), &f_ty, args[1].pos)?;
                let merged1 = self.union_effects(&p_eff, &f_eff, pos)?;
                let merged = self.union_effects(&merged1, &inner_eff, pos)?;
                Ok(Type::Pipe(Box::new(out_elem), Box::new(merged)))
            }
            Builtin::PipeScan => {
                check_arity(3)?;
                let p_ty = self.expr(&args[0])?;
                let init_ty = self.expr(&args[1])?;
                let f_ty = self.expr(&args[2])?;
                let (a, p_eff) = self.expect_pipe(&p_ty, args[0].pos)?;
                let f_eff = EffectRow::open(self.infer.fresh_effect_var());
                self.expect(
                    &fn_ty(vec![init_ty.clone(), a], init_ty.clone(), f_eff.clone()),
                    &f_ty,
                    args[2].pos,
                )?;
                let merged = self.union_effects(&p_eff, &f_eff, pos)?;
                Ok(Type::Pipe(Box::new(init_ty), Box::new(merged)))
            }
            Builtin::PipeZip => {
                check_arity(2)?;
                let p1_ty = self.expr(&args[0])?;
                let p2_ty = self.expr(&args[1])?;
                let (a, e1) = self.expect_pipe(&p1_ty, args[0].pos)?;
                let (b_ty, e2) = self.expect_pipe(&p2_ty, args[1].pos)?;
                let merged = self.union_effects(&e1, &e2, pos)?;
                Ok(Type::Pipe(
                    Box::new(Type::Tuple(vec![a, b_ty])),
                    Box::new(merged),
                ))
            }
            Builtin::PipeFold => {
                check_arity(3)?;
                let p_ty = self.expr(&args[0])?;
                let init_ty = self.expr(&args[1])?;
                let f_ty = self.expr(&args[2])?;
                let (a, p_eff) = self.expect_pipe(&p_ty, args[0].pos)?;
                let f_eff = EffectRow::open(self.infer.fresh_effect_var());
                self.expect(
                    &fn_ty(vec![init_ty.clone(), a], init_ty.clone(), f_eff.clone()),
                    &f_ty,
                    args[2].pos,
                )?;
                let io_eff = EffectRow::io(Some(EffectOrigin {
                    call: Arc::from("pipe/fold"),
                    pos,
                }));
                let merged1 = self.union_effects(&io_eff, &p_eff, pos)?;
                let merged = self.union_effects(&merged1, &f_eff, pos)?;
                self.add_effect(&merged, pos)?;
                Ok(init_ty)
            }
            Builtin::PipeForEach => {
                check_arity(2)?;
                let p_ty = self.expr(&args[0])?;
                let f_ty = self.expr(&args[1])?;
                let (a, p_eff) = self.expect_pipe(&p_ty, args[0].pos)?;
                let ret_ignored = self.infer.fresh();
                let f_eff = EffectRow::open(self.infer.fresh_effect_var());
                self.expect(
                    &fn_ty(vec![a], ret_ignored, f_eff.clone()),
                    &f_ty,
                    args[1].pos,
                )?;
                let io_eff = EffectRow::io(Some(EffectOrigin {
                    call: Arc::from("pipe/for_each"),
                    pos,
                }));
                let merged1 = self.union_effects(&io_eff, &p_eff, pos)?;
                let merged = self.union_effects(&merged1, &f_eff, pos)?;
                self.add_effect(&merged, pos)?;
                Ok(Type::Int)
            }
            Builtin::PipeCollect | Builtin::PipeFirst | Builtin::PipeCount => {
                check_arity(1)?;
                let p_ty = self.expr(&args[0])?;
                let (a, p_eff) = self.expect_pipe(&p_ty, args[0].pos)?;
                let io_eff = EffectRow::io(Some(EffectOrigin {
                    call: Arc::from(b.name()),
                    pos,
                }));
                let merged = self.union_effects(&io_eff, &p_eff, pos)?;
                self.add_effect(&merged, pos)?;
                Ok(match b {
                    Builtin::PipeCollect => Type::List(Box::new(a)),
                    Builtin::PipeFirst => Type::Option(Box::new(a)),
                    Builtin::PipeCount => Type::Int,
                    _ => unreachable!(),
                })
            }
            _ => unreachable!("non-pipe builtin passed to pipe_call"),
        }
    }

    fn call(&mut self, call_expr: &Expr, items: &[E], pos: Pos) -> Result<Type, TypeError> {
        if self.is_unshadowed_partial(&items[0]) {
            return self.partial_call(call_expr, &items[1..], pos);
        }
        match self.direct_builtin(&items[0]) {
            Some(Builtin::Str) => return self.str_call(&items[1..]),
            Some(Builtin::Assoc) => return self.assoc_call(&items[1..], pos),
            Some(Builtin::Dissoc) => return self.dissoc_call(&items[1..], pos),
            Some(Builtin::Merge) => return self.merge_call(&items[1..], pos),
            #[cfg(feature = "pipe")]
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
            ) => return self.pipe_call(b, &items[1..], pos),
            _ => {}
        }
        let callee = self.expr(&items[0])?;
        let mut arg_types = Vec::with_capacity(items.len() - 1);
        for a in &items[1..] {
            arg_types.push(self.expr(a)?);
        }
        let callee = match callee {
            Type::Var(_) => self.infer.shallow(&callee),
            other => other,
        };
        match callee {
            Type::Fn(params, ret, eff) => {
                if params.len() != arg_types.len() {
                    return Err(TypeError {
                        msg: format!(
                            "expected {} arguments, found {}",
                            params.len(),
                            arg_types.len()
                        ),
                        pos,
                        def_idx: None,
                    });
                }
                for ((param, found), arg) in params.iter().zip(&arg_types).zip(&items[1..]) {
                    self.expect(param, found, arg.pos)?;
                }
                if let Some(eff) = eff {
                    let eff = self.infer.resolve_effect_row(&eff);
                    if !eff.is_pure() {
                        let eff = match &items[0].kind {
                            Kind::Var(name, _) => eff.with_origin(Arc::clone(name), pos),
                            _ => eff,
                        };
                        self.add_effect(&eff, pos)?;
                    }
                }
                Ok(*ret)
            }
            _ => {
                let ret = self.infer.fresh();
                let eff = EffectRow::open(self.infer.fresh_effect_var());
                let want = Type::Fn(arg_types, Box::new(ret.clone()), eff.clone().into_fn_eff());
                self.expect(&callee, &want, pos)?;
                self.add_effect(&eff, pos)?;
                Ok(ret)
            }
        }
    }

    fn fail_expr(&mut self, inner: &Expr, pos: Pos) -> Result<(Type, bool), TypeError> {
        let err_ty = self.expr(inner)?;
        let origin = EffectOrigin {
            call: Arc::from("fail"),
            pos,
        };
        self.add_effect(&EffectRow::fail(err_ty, Some(origin)), pos)?;
        Ok((self.infer.fresh(), true))
    }

    fn finally_expr(&mut self, body: &Expr, cleanup: &Expr) -> Result<(Type, bool), TypeError> {
        let body_ty = self.expr(body)?;
        let _cleanup_ty = self.expr(cleanup)?;
        Ok((body_ty, true))
    }

    fn try_expr(&mut self, inner: &Expr, pos: Pos) -> Result<(Type, bool), TypeError> {
        let inner_ty = self.expr(inner)?;
        let ok_ty = self.infer.fresh();
        self.expect(&Type::Option(Box::new(ok_ty.clone())), &inner_ty, inner.pos)?;
        let Some(flag) = self.fn_try_used.as_mut() else {
            return Err(TypeError {
                msg: "`?` can only be used inside a `fn`".to_string(),
                pos,
                def_idx: None,
            });
        };
        *flag = true;
        Ok((ok_ty, true))
    }

    fn recover_expr(
        &mut self,
        expr: &Expr,
        arms: &[(Pat, E)],
        pos: Pos,
        in_tail: bool,
    ) -> Result<(Type, bool), TypeError> {
        let outer_eff = self.cur_eff.take();
        let expr_res = self.expr(expr);
        let raw_expr_eff = self.cur_eff.take();
        let expr_ty = match expr_res {
            Ok(t) => t,
            Err(e) => {
                self.cur_eff = outer_eff;
                return Err(e);
            }
        };
        let expr_eff =
            raw_expr_eff.map_or_else(EffectRow::pure, |e| self.infer.resolve_effect_row(&e));

        let mut result_ty = expr_ty;
        let mut can_exit = true;
        let mut arm_pats: Vec<(&Pat, Type)> = Vec::with_capacity(arms.len());
        let mut handler_eff = EffectRow::pure();
        let single_closed_fail = expr_eff.fails.len() == 1 && expr_eff.tail.is_none();

        for (pat, body) in arms {
            let mark = self.vars.len();
            let pat_ty = match self.pat(pat) {
                Ok(t) => t,
                Err(e) => {
                    self.vars.truncate(mark);
                    self.cur_eff = outer_eff;
                    return Err(e);
                }
            };
            if single_closed_fail && !matches!(pat.kind, PatKind::Wild) {
                if let Err(e) = self.expect(&expr_eff.fails[0].ty, &pat_ty, pat.pos) {
                    self.vars.truncate(mark);
                    self.cur_eff = outer_eff;
                    return Err(e);
                }
            }
            self.cur_eff = None;
            let body_res = self.expr_in(body, in_tail);
            let arm_eff = self.cur_eff.take();
            self.vars.truncate(mark);
            let (body_ty, arm_exit) = match body_res {
                Ok(v) => v,
                Err(e) => {
                    self.cur_eff = outer_eff;
                    return Err(e);
                }
            };
            if let Err(e) = self.expect(&result_ty, &body_ty, body.pos) {
                self.cur_eff = outer_eff;
                return Err(e);
            }
            result_ty = self.infer.resolve(&result_ty);
            can_exit = can_exit || arm_exit;
            if let Some(arm_eff) = arm_eff {
                handler_eff = match self.infer.union_effect_rows(&handler_eff, &arm_eff) {
                    Ok(merged) => merged,
                    Err(UnifyError::EffectMismatch { effect, origin }) => {
                        self.cur_eff = outer_eff;
                        return Err(Self::format_effect_mismatch(effect, origin, body.pos));
                    }
                    Err(_) => {
                        self.cur_eff = outer_eff;
                        return Err(TypeError {
                            msg: "effect mismatch".to_string(),
                            pos: body.pos,
                            def_idx: None,
                        });
                    }
                };
            }
            let mut resolved_pat_ty = self.infer.resolve(&pat_ty);
            if !single_closed_fail && pat_needs_type_check(pat) {
                if expr_eff.tail.is_none() {
                    let matching_fails: Vec<Type> = expr_eff
                        .fails
                        .iter()
                        .map(|fe| self.infer.resolve(&fe.ty))
                        .filter(|fty| type_matches_fail_shape(&resolved_pat_ty, fty))
                        .collect();
                    if matching_fails.len() == 1 {
                        if let Err(e) = self.expect(&matching_fails[0], &pat_ty, pat.pos) {
                            self.cur_eff = outer_eff;
                            return Err(e);
                        }
                        resolved_pat_ty = self.infer.resolve(&pat_ty);
                    } else if expr_eff.io
                        && expr_eff.fails.is_empty()
                        && matches!(pat.kind, PatKind::Var(_, _))
                        && matches!(resolved_pat_ty, Type::Var(_))
                    {
                        if let Err(e) = self.expect(&Type::Text, &pat_ty, pat.pos) {
                            self.cur_eff = outer_eff;
                            return Err(e);
                        }
                        resolved_pat_ty = self.infer.resolve(&pat_ty);
                    }
                }
                let has_possible_fail =
                    !expr_eff.fails.is_empty() || expr_eff.tail.is_some() || expr_eff.io;
                if matches!(pat.kind, PatKind::Var(_, _))
                    && matches!(resolved_pat_ty, Type::Var(_))
                    && has_possible_fail
                {
                    self.cur_eff = outer_eff;
                    return Err(TypeError { msg: "ambiguous failure variable pattern in `recover`: multiple failure types are possible; match a specific pattern or use `_`".to_string(), pos: pat.pos, def_idx: None });
                }
                match crate::signature::boundary_type_for_recover(&resolved_pat_ty) {
                    Ok(bt) => {
                        self.recover_pat_types
                            .insert(std::ptr::from_ref(pat) as usize, bt);
                    }
                    Err(_) if pat_binds_vars(pat) && has_possible_fail => {
                        self.cur_eff = outer_eff;
                        return Err(TypeError { msg: "ambiguous failure pattern in `recover`: pattern bindings require a concrete boundary failure type".to_string(), pos: pat.pos, def_idx: None });
                    }
                    Err(_) => {}
                }
            }
            arm_pats.push((pat, resolved_pat_ty));
        }

        let has_wild = arms.iter().any(|(p, _)| matches!(p.kind, PatKind::Wild));
        let mut remaining_fails: Vec<FailEffect> = Vec::new();
        if !has_wild {
            for fe in &expr_eff.fails {
                let fail_ty = self.infer.resolve(&fe.ty);
                let mut matching: Vec<&Pat> = Vec::new();
                let mut has_var_catch = false;
                for (pat, pat_ty) in &arm_pats {
                    let pty = self.infer.resolve(pat_ty);
                    if matches!(pat.kind, PatKind::Var(_, _)) {
                        if pty == fail_ty {
                            has_var_catch = true;
                            matching.push(*pat);
                        }
                    } else if type_matches_fail_shape(&pty, &fail_ty) {
                        matching.push(*pat);
                    }
                }
                if has_var_catch {
                    continue;
                }
                if !matching.is_empty() && is_exhaustive_on(&fail_ty, &matching, pos)? {
                    continue;
                }
                remaining_fails.push(fe.clone());
            }
        }

        let remaining_eff = EffectRow {
            io: expr_eff.io,
            io_origin: expr_eff.io_origin,
            fails: remaining_fails,
            tail: expr_eff.tail,
            tail_origin: expr_eff.tail_origin,
        };
        self.cur_eff = outer_eff;
        self.add_effect(&remaining_eff, pos)?;
        self.add_effect(&handler_eff, pos)?;
        Ok((result_ty, can_exit))
    }

    #[cfg(feature = "modules")]
    fn lambda_with_sig(
        &mut self,
        def: &Lambda,
        sig_params: &[Type],
        sig_ret: &Type,
        sig_eff: &EffectRow,
    ) -> Result<(), TypeError> {
        let mark = self.vars.len();
        let mut params = Vec::with_capacity(def.params.len());
        for (p, st) in def.params.iter().zip(sig_params) {
            self.vars
                .push((p.name.clone(), p.origin, Scheme::mono(st.clone())));
            params.push(st.clone());
        }
        self.recur_targets.push(RecurTarget {
            param_types: params,
            is_fn: true,
            used: false,
        });
        let prev_try = self.fn_try_used.replace(false);
        let prev_eff = self.cur_eff.take();
        let body_res = self.expr_in(&def.body, true);
        let body_eff = std::mem::replace(&mut self.cur_eff, prev_eff);
        let used_try = std::mem::replace(&mut self.fn_try_used, prev_try).unwrap_or(false);
        let target = self.recur_targets.pop().expect("fn recur target");
        self.vars.truncate(mark);
        let (ret, can_exit) = body_res?;
        if target.used && !can_exit {
            return Err(TypeError {
                msg: "fn has no exit path: every branch ends in `recur`".to_string(),
                pos: def.pos,
                def_idx: None,
            });
        }
        if used_try {
            let opt_inner = self.infer.fresh();
            self.expect(&Type::Option(Box::new(opt_inner)), &ret, def.body.pos)?;
        }
        self.expect(sig_ret, &ret, def.body.pos)?;
        if let Some(body_eff) = body_eff {
            self.expect_effects(sig_eff, &body_eff, def.body.pos)?;
            self.lambda_effs
                .push((std::ptr::from_ref(def) as usize, *body_eff));
        }
        Ok(())
    }

    fn lambda(&mut self, def: &Lambda) -> Result<Type, TypeError> {
        let mark = self.vars.len();
        let mut params = Vec::with_capacity(def.params.len());
        for p in &def.params {
            let t = self.infer.fresh();
            self.vars
                .push((p.name.clone(), p.origin, Scheme::mono(t.clone())));
            params.push(t);
        }
        self.recur_targets.push(RecurTarget {
            param_types: params.clone(),
            is_fn: true,
            used: false,
        });
        let prev_try = self.fn_try_used.replace(false);
        let prev_eff = self.cur_eff.take();
        let body_res = self.expr_in(&def.body, true);
        let body_eff = std::mem::replace(&mut self.cur_eff, prev_eff);
        let used_try = std::mem::replace(&mut self.fn_try_used, prev_try).unwrap_or(false);
        let target = self.recur_targets.pop().expect("fn recur target");
        self.vars.truncate(mark);
        let (ret, can_exit) = body_res?;
        if target.used && !can_exit {
            return Err(TypeError {
                msg: "fn has no exit path: every branch ends in `recur`".to_string(),
                pos: def.pos,
                def_idx: None,
            });
        }
        if used_try {
            let opt_inner = self.infer.fresh();
            self.expect(&Type::Option(Box::new(opt_inner)), &ret, def.body.pos)?;
        }
        for (p, t) in def.params.iter().zip(&params) {
            if let Some(h) = &p.hint {
                let (ht, name) = hint_type(&mut self.infer, h);
                if self.infer.unify(t, &ht).is_err() {
                    return Err(TypeError {
                        msg: format!(
                            "`{}` is hinted ^{name} but is used as {}",
                            p.name,
                            self.infer.resolve(t)
                        ),
                        pos: p.pos,
                        def_idx: None,
                    });
                }
            }
        }
        if let Some(h) = &def.ret_hint {
            let (ht, name) = hint_type(&mut self.infer, h);
            if self.infer.unify(&ret, &ht).is_err() {
                return Err(TypeError {
                    msg: format!(
                        "the result is hinted ^{name} but the body returns {}",
                        self.infer.resolve(&ret)
                    ),
                    pos: def.body.pos,
                    def_idx: None,
                });
            }
        }
        let resolved_eff = match body_eff {
            None => None,
            Some(eff) => {
                let resolved = self.infer.resolve_effect_row(&eff);
                if !resolved.is_pure() {
                    self.lambda_effs
                        .push((std::ptr::from_ref(def) as usize, resolved.clone()));
                }
                resolved.into_fn_eff()
            }
        };
        Ok(Type::Fn(params, Box::new(ret), resolved_eff))
    }
}

#[derive(Clone, Copy)]
enum PatView<'a> {
    Wild,
    Pat(&'a Pat),
    VariantWild {
        tag: &'a Arc<str>,
        has_payload: bool,
    },
}

impl PatView<'_> {
    fn is_wild(self) -> bool {
        match self {
            PatView::Wild => true,
            PatView::Pat(p) => matches!(p.kind, PatKind::Wild | PatKind::Var(_, _) | PatKind::Unit),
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
            Ctor::Some => 1,
            Ctor::Cons => 2,
            Ctor::Tuple(n) => *n,
            Ctor::Record(keys) => keys.len(),
            Ctor::Variant { has_payload, .. } => usize::from(*has_payload),
        }
    }
}

fn pat_contains_variant(pat: &Pat) -> bool {
    match &pat.kind {
        PatKind::Variant { .. } => true,
        PatKind::Cons(h, t) => pat_contains_variant(h) || pat_contains_variant(t),
        PatKind::Some(inner) => pat_contains_variant(inner),
        PatKind::Tuple(items) => items.iter().any(pat_contains_variant),
        PatKind::Record(fields) => fields.iter().any(|(_, p)| pat_contains_variant(p)),
        _ => false,
    }
}

fn collect_record_keys(matrix: &[Vec<PatView<'_>>], row: &[PatView<'_>]) -> Vec<Arc<str>> {
    let mut keys = BTreeSet::new();
    let mut add = |pv: PatView<'_>| {
        if let PatView::Pat(p) = pv {
            if let PatKind::Record(fields) = &p.kind {
                for (k, _) in fields {
                    keys.insert(Arc::clone(k));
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

fn ctor_of(pv: PatView<'_>, record_keys: &[Arc<str>]) -> Option<Ctor> {
    match pv {
        PatView::Wild => None,
        PatView::VariantWild { tag, has_payload } => Some(Ctor::Variant {
            tag: Arc::clone(tag),
            has_payload,
        }),
        PatView::Pat(p) => match &p.kind {
            PatKind::Wild | PatKind::Var(_, _) | PatKind::Unit => None,
            PatKind::Int(n) => Some(Ctor::Int(*n)),
            PatKind::Bool(b) => Some(Ctor::Bool(*b)),
            PatKind::Text(s) => Some(Ctor::Text(Arc::clone(s))),
            PatKind::Char(c) => Some(Ctor::Char(*c)),
            PatKind::EmptyList => Some(Ctor::EmptyList),
            PatKind::Cons(..) => Some(Ctor::Cons),
            PatKind::Nil => Some(Ctor::Nil),
            PatKind::Some(_) => Some(Ctor::Some),
            PatKind::Tuple(items) => Some(Ctor::Tuple(items.len())),
            PatKind::Record(_) => Some(Ctor::Record(record_keys.to_vec())),
            PatKind::Variant { tag, payload, .. } => Some(Ctor::Variant {
                tag: Arc::clone(tag),
                has_payload: payload.is_some(),
            }),
        },
    }
}

fn complete_ctors(ty: &Type, record_keys: &[Arc<str>]) -> Option<Vec<Ctor>> {
    match ty {
        Type::Bool => Some(vec![Ctor::Bool(true), Ctor::Bool(false)]),
        Type::Option(_) => Some(vec![Ctor::Nil, Ctor::Some]),
        Type::List(_) => Some(vec![Ctor::EmptyList, Ctor::Cons]),
        Type::Tuple(items) => Some(vec![Ctor::Tuple(items.len())]),
        Type::Record(_, _) => Some(vec![Ctor::Record(record_keys.to_vec())]),
        Type::Enum(_, variants) => Some(
            variants
                .iter()
                .map(|(tag, payload)| Ctor::Variant {
                    tag: Arc::clone(tag),
                    has_payload: payload.is_some(),
                })
                .collect(),
        ),
        _ => None,
    }
}

fn ctor_sub_tys(ctor: &Ctor, col_ty: &Type) -> Vec<Type> {
    match ctor {
        Ctor::Int(_)
        | Ctor::Bool(_)
        | Ctor::Text(_)
        | Ctor::Char(_)
        | Ctor::EmptyList
        | Ctor::Nil => Vec::new(),
        Ctor::Cons => match col_ty {
            Type::List(elem) => vec![(**elem).clone(), col_ty.clone()],
            _ => vec![Type::Var(0), Type::List(Box::new(Type::Var(0)))],
        },
        Ctor::Some => match col_ty {
            Type::Option(inner) => vec![(**inner).clone()],
            _ => vec![Type::Var(0)],
        },
        Ctor::Tuple(n) => match col_ty {
            Type::Tuple(items) if items.len() == *n => items.clone(),
            _ => vec![Type::Var(0); *n],
        },
        Ctor::Record(keys) => match col_ty {
            Type::Record(fields, _) => keys
                .iter()
                .map(|k| fields.get(k).cloned().unwrap_or(Type::Var(0)))
                .collect(),
            _ => vec![Type::Var(0); keys.len()],
        },
        Ctor::Variant { tag, has_payload } => {
            if !*has_payload {
                Vec::new()
            } else if let Type::Enum(_, variants) = col_ty {
                vec![variants
                    .get(tag)
                    .and_then(|o| o.clone())
                    .unwrap_or(Type::Var(0))]
            } else {
                vec![Type::Var(0)]
            }
        }
    }
}

fn specialize_row<'a>(row: &[PatView<'a>], ctor: &Ctor) -> Option<Vec<PatView<'a>>> {
    let tail = &row[1..];
    match row[0] {
        pv if pv.is_wild() => {
            let mut out = Vec::with_capacity(ctor.arity() + tail.len());
            out.extend(std::iter::repeat_n(PatView::Wild, ctor.arity()));
            out.extend_from_slice(tail);
            Some(out)
        }
        PatView::VariantWild { tag, has_payload } => match ctor {
            Ctor::Variant {
                tag: ct,
                has_payload: chp,
            } if ct == tag && *chp == has_payload => {
                let mut out = Vec::with_capacity(usize::from(has_payload) + tail.len());
                if has_payload {
                    out.push(PatView::Wild);
                }
                out.extend_from_slice(tail);
                Some(out)
            }
            _ => None,
        },
        PatView::Pat(p) => match (&p.kind, ctor) {
            (PatKind::Int(a), Ctor::Int(b)) if a == b => Some(tail.to_vec()),
            (PatKind::Bool(a), Ctor::Bool(b)) if a == b => Some(tail.to_vec()),
            (PatKind::Text(a), Ctor::Text(b)) if a == b => Some(tail.to_vec()),
            (PatKind::Char(a), Ctor::Char(b)) if a == b => Some(tail.to_vec()),
            (PatKind::EmptyList, Ctor::EmptyList) => Some(tail.to_vec()),
            (PatKind::Cons(h, t), Ctor::Cons) => {
                let mut out = Vec::with_capacity(2 + tail.len());
                out.push(PatView::Pat(h));
                out.push(PatView::Pat(t));
                out.extend_from_slice(tail);
                Some(out)
            }
            (PatKind::Nil, Ctor::Nil) => Some(tail.to_vec()),
            (PatKind::Some(inner), Ctor::Some) => {
                let mut out = Vec::with_capacity(1 + tail.len());
                out.push(PatView::Pat(inner));
                out.extend_from_slice(tail);
                Some(out)
            }
            (PatKind::Tuple(items), Ctor::Tuple(n)) if items.len() == *n => {
                let mut out = Vec::with_capacity(*n + tail.len());
                out.extend(items.iter().map(PatView::Pat));
                out.extend_from_slice(tail);
                Some(out)
            }
            (PatKind::Record(fields), Ctor::Record(keys)) => {
                let mut out = Vec::with_capacity(keys.len() + tail.len());
                for k in keys {
                    let sub = fields
                        .iter()
                        .find(|(fk, _)| fk == k)
                        .map_or(PatView::Wild, |(_, sp)| PatView::Pat(sp));
                    out.push(sub);
                }
                out.extend_from_slice(tail);
                Some(out)
            }
            (
                PatKind::Variant {
                    tag: pt, payload, ..
                },
                Ctor::Variant {
                    tag: ct,
                    has_payload,
                },
            ) if pt == ct => {
                let mut out = Vec::with_capacity(usize::from(*has_payload) + tail.len());
                if *has_payload {
                    out.push(payload.as_deref().map_or(PatView::Wild, PatView::Pat));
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

fn specialize_and_check(
    matrix: &[Vec<PatView<'_>>],
    row: &[PatView<'_>],
    tys: &[Type],
    ctor: &Ctor,
    steps: &mut usize,
    pos: Pos,
) -> Result<bool, TypeError> {
    let spec_matrix: Vec<Vec<PatView<'_>>> = matrix
        .iter()
        .filter_map(|r| specialize_row(r, ctor))
        .collect();
    let Some(spec_row) = specialize_row(row, ctor) else {
        return Ok(false);
    };
    let mut spec_tys = ctor_sub_tys(ctor, &tys[0]);
    spec_tys.extend_from_slice(&tys[1..]);
    is_useful(&spec_matrix, &spec_row, &spec_tys, steps, pos)
}

fn is_useful(
    matrix: &[Vec<PatView<'_>>],
    row: &[PatView<'_>],
    tys: &[Type],
    steps: &mut usize,
    pos: Pos,
) -> Result<bool, TypeError> {
    if *steps >= MAX_MATCH_MATRIX_STEPS {
        return Err(TypeError { msg: "match exhaustiveness check exceeded complexity limit: simplify patterns or add a `_` arm"
            .to_string(), pos, def_idx: None });
    }
    *steps += 1;
    if tys.is_empty() {
        return Ok(matrix.is_empty());
    }
    if matrix.is_empty() {
        return Ok(true);
    }
    let record_keys = collect_record_keys(matrix, row);
    if let Some(ctor) = ctor_of(row[0], &record_keys) {
        return specialize_and_check(matrix, row, tys, &ctor, steps, pos);
    }
    let mut present = BTreeSet::new();
    for r in matrix {
        if let Some(c) = ctor_of(r[0], &record_keys) {
            present.insert(c);
        }
    }
    if present.is_empty() {
        let next_matrix: Vec<Vec<PatView<'_>>> = matrix.iter().map(|r| r[1..].to_vec()).collect();
        return is_useful(&next_matrix, &row[1..], &tys[1..], steps, pos);
    }
    if let Some(complete) = complete_ctors(&tys[0], &record_keys) {
        if complete.iter().all(|c| present.contains(c)) {
            for c in &complete {
                if specialize_and_check(matrix, row, tys, c, steps, pos)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
    }
    let default_matrix: Vec<Vec<PatView<'_>>> = matrix
        .iter()
        .filter(|r| r[0].is_wild())
        .map(|r| r[1..].to_vec())
        .collect();
    is_useful(&default_matrix, &row[1..], &tys[1..], steps, pos)
}

fn check_match_arms(
    arms: &[(Pat, E)],
    scrutinee_ty: &Type,
    match_pos: Pos,
) -> Result<(), TypeError> {
    let tys = std::slice::from_ref(scrutinee_ty);
    let mut steps = 0usize;
    let mut prev_matrix: Vec<Vec<PatView<'_>>> = Vec::with_capacity(arms.len());
    for (pat, _) in arms {
        if pat_contains_variant(pat)
            && !is_useful(&prev_matrix, &[PatView::Pat(pat)], tys, &mut steps, pat.pos)?
        {
            let msg = match &pat.kind {
                PatKind::Variant { enum_name, tag, .. } => format!(
                    "unreachable match arm: variant `{enum_name}/{tag}` is already covered by previous arms"
                ),
                _ => "unreachable match arm: pattern is already covered by previous arms"
                    .to_string(),
            };
            return Err(TypeError {
                msg,
                pos: pat.pos,
                def_idx: None,
            });
        }
        prev_matrix.push(vec![PatView::Pat(pat)]);
    }
    if is_useful(&prev_matrix, &[PatView::Wild], tys, &mut steps, match_pos)? {
        if let Type::Enum(enum_name, variants) = scrutinee_ty {
            let mut missing = Vec::new();
            for (tag, payload) in variants {
                if is_useful(
                    &prev_matrix,
                    &[PatView::VariantWild {
                        tag,
                        has_payload: payload.is_some(),
                    }],
                    tys,
                    &mut steps,
                    match_pos,
                )? {
                    missing.push(format!("`{enum_name}/{tag}`"));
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
            });
        }
        return Err(TypeError {
            msg: "match is not exhaustive: add a `_` arm".to_string(),
            pos: match_pos,
            def_idx: None,
        });
    }
    Ok(())
}

fn is_exhaustive_on(ty: &Type, pats: &[&Pat], pos: Pos) -> Result<bool, TypeError> {
    let tys = std::slice::from_ref(ty);
    let matrix: Vec<Vec<PatView<'_>>> = pats.iter().map(|p| vec![PatView::Pat(p)]).collect();
    let mut steps = 0usize;
    Ok(!is_useful(&matrix, &[PatView::Wild], tys, &mut steps, pos)?)
}

fn pat_needs_type_check(pat: &Pat) -> bool {
    matches!(
        pat.kind,
        PatKind::Var(_, _)
            | PatKind::Nil
            | PatKind::Some(_)
            | PatKind::EmptyList
            | PatKind::Cons(_, _)
            | PatKind::Tuple(_)
            | PatKind::Record(_)
    )
}

fn pat_binds_vars(pat: &Pat) -> bool {
    match &pat.kind {
        PatKind::Var(_, _) => true,
        PatKind::Some(inner) => pat_binds_vars(inner),
        PatKind::Cons(h, t) => pat_binds_vars(h) || pat_binds_vars(t),
        PatKind::Tuple(ps) => ps.iter().any(pat_binds_vars),
        PatKind::Record(fs) => fs.iter().any(|(_, p)| pat_binds_vars(p)),
        PatKind::Variant { payload, .. } => payload.as_deref().is_some_and(pat_binds_vars),
        _ => false,
    }
}

fn type_matches_fail_shape(pat_ty: &Type, fail_ty: &Type) -> bool {
    match (pat_ty, fail_ty) {
        (Type::Var(_), _) => true,
        (Type::Option(a), Type::Option(b)) | (Type::List(a), Type::List(b)) => {
            type_matches_fail_shape(a, b)
        }
        (Type::Tuple(xs), Type::Tuple(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys)
                    .all(|(x, y)| type_matches_fail_shape(x, y))
        }
        (Type::Record(f1, t1), Type::Record(f2, None)) => {
            if t1.is_none() && f1.len() != f2.len() {
                return false;
            }
            f1.iter()
                .all(|(k, v1)| f2.get(k).is_some_and(|v2| type_matches_fail_shape(v1, v2)))
        }
        (a, b) => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_checker() -> Checker<'static> {
        Checker {
            infer: Infer::default(),
            vars: Vec::new(),
            self_name: "",
            self_ty: Type::Int,
            #[cfg(feature = "io")]
            commands: &[],
            #[cfg(feature = "pipe")]
            pipe_sources: &[],
            #[cfg(feature = "modules")]
            defs: BTreeMap::new(),
            #[cfg(all(feature = "modules", feature = "io"))]
            sig_insts: Vec::new(),
            constraints: Vec::new(),
            recur_targets: Vec::new(),
            partial_arities: PartialArities::new(),
            cur_eff: None,
            fn_try_used: None,
            recover_pat_types: RecoverPatTypes::new(),
            lambda_effs: Vec::new(),
            current_def: None,
        }
    }

    fn rec(pairs: &[(&str, Type)], tail: Option<u32>) -> Type {
        let mut fields = BTreeMap::new();
        for (k, v) in pairs {
            fields.insert(Arc::from(*k), v.clone());
        }
        Type::Record(fields, tail)
    }

    #[test]
    fn record_equatability_accepts_closed_equatable_and_rejects_open_or_non_equatable_fields() {
        let closed_eq = rec(&[("age", Type::Int), ("name", Type::Text)], None);
        assert!(is_equatable(&closed_eq));

        let nested_eq = rec(&[("user", closed_eq.clone()), ("ok", Type::Bool)], None);
        assert!(is_equatable(&nested_eq));

        let closed_fn = rec(
            &[
                ("age", Type::Int),
                ("f", Type::Fn(vec![Type::Int], Box::new(Type::Int), None)),
            ],
            None,
        );
        assert!(!is_equatable(&closed_fn));

        let open_rec = rec(&[("age", Type::Int)], Some(0));
        assert!(!is_equatable(&open_rec));
    }

    fn enum_ty(name: &str, variants: &[(&str, Option<Type>)]) -> Type {
        let mut map = BTreeMap::new();
        for (tag, payload) in variants {
            map.insert(Arc::from(*tag), payload.clone());
        }
        Type::Enum(Arc::from(name), map)
    }

    #[test]
    fn enum_equatability_and_class_constraints_match_adr_021_rules() {
        let eq_enum = enum_ty(
            "Event",
            &[
                ("Pending", None),
                ("Signup", Some(rec(&[("email", Type::Text)], None))),
            ],
        );
        let non_eq_enum = enum_ty(
            "Callback",
            &[
                ("None", None),
                (
                    "Fn",
                    Some(Type::Fn(vec![Type::Int], Box::new(Type::Int), None)),
                ),
            ],
        );

        assert!(is_equatable(&eq_enum));
        assert!(!is_equatable(&non_eq_enum));

        let mut c = test_checker();
        assert!(c
            .settle_class(ClassConstraint {
                ty: eq_enum.clone(),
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
                    ty: eq_enum.clone(),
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
        let mut c = test_checker();
        let closed = rec(&[("age", Type::Int)], None);
        let r = c.infer.fresh_var();
        let open = rec(&[("age", Type::Int)], Some(r));

        assert!(c
            .settle_class(ClassConstraint {
                ty: closed.clone(),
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
                ty: closed.clone(),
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
                ty: closed.clone(),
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
        let mut c = test_checker();
        let r = c.infer.fresh_var();
        let need_age = rec(&[("age", Type::Int)], Some(r));
        let only_name = rec(&[("name", Type::Text)], None);
        let err = c.expect(&need_age, &only_name, Pos::default()).unwrap_err();
        assert!(
            err.msg
                .contains("record {:name text} is missing field `:age`"),
            "{}",
            err.msg
        );

        let r2 = c.infer.fresh_var();
        let lhs = rec(&[("age", Type::Int)], Some(r2));
        let rhs = rec(&[("age", Type::Int), ("name", Type::Text)], Some(r2));
        let cyc = c.expect(&lhs, &rhs, Pos::default()).unwrap_err();
        assert!(cyc.msg.contains("cyclic record row type"), "{}", cyc.msg);
    }

    #[test]
    fn record_row_polymorphic_scheme_instantiates_fresh_row_vars_and_carries_eq_constraints() {
        let mut c = test_checker();
        let row = c.infer.fresh_var();
        let open_rec = rec(&[("age", Type::Int)], Some(row));
        let fn_ty = Type::Fn(
            vec![open_rec.clone(), open_rec.clone()],
            Box::new(Type::Bool),
            None,
        );
        let c_mark = c.constraints.len();
        c.require(&open_rec, Pos::default(), Want::Eq);
        let scheme = c
            .generalize_let(&fn_ty, c_mark)
            .expect("generalize row-poly eq");
        assert!(scheme.quantified.contains(&row));
        assert_eq!(scheme.constraints.len(), 1);

        let inst1 = c.instantiate(&scheme, Pos::default());
        let user_rec = rec(&[("age", Type::Int), ("name", Type::Text)], None);
        c.expect(
            &inst1,
            &Type::Fn(vec![user_rec.clone(), user_rec], Box::new(Type::Bool), None),
            Pos::default(),
        )
        .expect("call site 1 with {:age int :name text}");

        let inst2 = c.instantiate(&scheme, Pos::default());
        let flag_rec = rec(&[("age", Type::Int), ("active", Type::Bool)], None);
        c.expect(
            &inst2,
            &Type::Fn(vec![flag_rec.clone(), flag_rec], Box::new(Type::Bool), None),
            Pos::default(),
        )
        .expect("call site 2 with {:age int :active bool}");

        c.settle().expect("both closed equatable call sites settle");

        let inst3 = c.instantiate(&scheme, Pos::default());
        let bad_rec = rec(
            &[
                ("age", Type::Int),
                ("cb", Type::Fn(vec![Type::Int], Box::new(Type::Int), None)),
            ],
            None,
        );
        c.expect(
            &inst3,
            &Type::Fn(vec![bad_rec.clone(), bad_rec], Box::new(Type::Bool), None),
            Pos::default(),
        )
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
        let lambda = Lambda {
            params: vec![crate::ast::Param {
                name: Arc::from("u"),
                origin: SymbolOrigin::User,
                hint: None,
                pos: Pos::default(),
            }],
            ret_hint: None,
            body: Arc::new(Expr {
                kind: Kind::Int(0),
                pos: Pos::default(),
            }),
            pos: Pos::default(),
        };
        let inf = Inferred {
            params: vec![rec(&[("age", Type::Int)], None)],
            ret: Type::Int,
            partial_arities: PartialArities::new(),
            effects: EffectRow::pure(),
            recover_pat_types: RecoverPatTypes::new(),
            effectful_lambdas: EffectfulLambdas::new(),
        };
        let sig = crate::signature::from_inferred(&inf, &lambda).unwrap();
        assert_eq!(sig.to_string(), "({:age int}) -> int");

        let open_inf = Inferred {
            params: vec![rec(&[("age", Type::Int)], Some(0))],
            ret: Type::Int,
            partial_arities: PartialArities::new(),
            effects: EffectRow::pure(),
            recover_pat_types: RecoverPatTypes::new(),
            effectful_lambdas: EffectfulLambdas::new(),
        };
        let open_sig = crate::signature::from_inferred(&open_inf, &lambda).unwrap();
        assert_eq!(open_sig.to_string(), "({:age int, ...}) -> int");

        let open_ret_inf = Inferred {
            params: vec![rec(&[("age", Type::Int)], Some(0))],
            ret: rec(&[("age", Type::Int)], Some(0)),
            partial_arities: PartialArities::new(),
            effects: EffectRow::pure(),
            recover_pat_types: RecoverPatTypes::new(),
            effectful_lambdas: EffectfulLambdas::new(),
        };
        let err = crate::signature::from_inferred(&open_ret_inf, &lambda).unwrap_err();
        assert!(
            err.message.contains("the result has an open type"),
            "{}",
            err.message
        );

        let empty_open_inf = Inferred {
            params: vec![rec(&[], Some(0))],
            ret: Type::Int,
            partial_arities: PartialArities::new(),
            effects: EffectRow::pure(),
            recover_pat_types: RecoverPatTypes::new(),
            effectful_lambdas: EffectfulLambdas::new(),
        };
        let empty_err = crate::signature::from_inferred(&empty_open_inf, &lambda).unwrap_err();
        assert!(
            empty_err.message.contains("parameter `u` has an open type"),
            "{}",
            empty_err.message
        );
    }
}
