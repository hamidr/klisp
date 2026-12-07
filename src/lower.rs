#[cfg(feature = "modules")]
use crate::ast::{DefSig, SigEffectRow, SigType};
use crate::ast::{Expr, Hint, Kind, Lambda, Param, Pat, PatKind, Pos, E};
use crate::diag::Diagnostic;
use crate::syntax::{format_syntax, SymbolOrigin, Syntax, SyntaxKind};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

type Res<T> = Result<T, Diagnostic>;

struct Item<'a> {
    node: &'a Syntax,
    hint: Option<(Hint, Pos)>,
    quoted: bool,
}

#[cfg(test)]
thread_local! {
    static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reads_on_this_thread() -> usize {
    READS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn bump_reads() {
    READS.with(|r| r.set(r.get() + 1));
}

pub(crate) type TypeAliases = BTreeMap<Arc<str>, Hint>;

static NO_RESERVED_NAMES: BTreeSet<String> = BTreeSet::new();

/// The names a dialect reserves, checked against one source wherever klisp
/// defines or binds a name from it.
#[derive(Clone, Copy)]
pub(crate) struct Reservation<'a> {
    names: &'a BTreeSet<String>,
    source: &'a str,
}

impl<'a> Reservation<'a> {
    pub(crate) fn new(names: &'a BTreeSet<String>, source: &'a str) -> Self {
        Self { names, source }
    }

    pub(crate) fn none() -> Reservation<'static> {
        Reservation {
            names: &NO_RESERVED_NAMES,
            source: "",
        }
    }

    pub(crate) fn check(self, name: &str, pos: Pos) -> Res<()> {
        if self.names.contains(name) {
            return Err(Diagnostic::new(
                format!(
                    "`{name}` is a reserved name: `{}` line {} cannot define or bind it",
                    self.source, pos.line
                ),
                pos,
            ));
        }
        if let Some(prefix) = crate::syntax::reserved_core_prefix(name) {
            return Err(Diagnostic::new(
                format!(
                    "`{name}` uses the reserved `{prefix}` prefix and cannot be defined or bound"
                ),
                pos,
            ));
        }
        Ok(())
    }
}

pub(crate) const SPECIAL_FORMS: &[&str] = &[
    "fn",
    "let",
    "loop",
    "recur",
    "if",
    "cond",
    "match",
    "fail",
    "recover",
    "finally",
    "?",
    "and",
    "or",
    "partial",
    "syntax/text",
    "syntax/line",
    #[cfg(feature = "modules")]
    "def",
    #[cfg(feature = "modules")]
    "defsig",
    #[cfg(any(feature = "modules", feature = "include"))]
    "deftype",
    #[cfg(any(feature = "modules", feature = "include"))]
    "defdata",
    #[cfg(feature = "include")]
    "include",
    #[cfg(feature = "macros")]
    "defsyntax",
];

#[cfg(any(feature = "modules", feature = "include"))]
const BUILTIN_TYPE_NAMES: &[&str] = &[
    "int", "float", "text", "bool", "char", "unit", "option", "list", "map", "set", "io", "pipe",
    "open", "_",
];

#[cfg(any(feature = "modules", feature = "include"))]
#[derive(Clone)]
struct RawVariant {
    tag: Arc<str>,
    payload: Option<(Syntax, Pos)>,
}

#[cfg(any(feature = "modules", feature = "include"))]
#[derive(Clone)]
enum RawTypeDef {
    Alias(Syntax),
    Data(Vec<RawVariant>),
}

enum HintEnv<'a> {
    Resolved {
        aliases: &'a TypeAliases,
        permissive: bool,
    },
    #[cfg(any(feature = "modules", feature = "include"))]
    Resolving {
        raw: &'a BTreeMap<Arc<str>, (RawTypeDef, Pos, String)>,
        visiting: Vec<Arc<str>>,
        resolved: TypeAliases,
        permissive: bool,
    },
}

impl HintEnv<'_> {
    fn is_permissive(&self) -> bool {
        match self {
            HintEnv::Resolved { permissive, .. } => *permissive,
            #[cfg(any(feature = "modules", feature = "include"))]
            HintEnv::Resolving { permissive, .. } => *permissive,
        }
    }
}

#[cfg(any(feature = "modules", feature = "include"))]
fn parse_deftype(node: &Syntax) -> Res<(Arc<str>, Pos, Syntax)> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(deftype Name TypeExpr)` form",
            node.pos,
        ));
    };
    let empty = TypeAliases::new();
    let parsed = items(children, &empty)?;
    let [_, name_item, rhs_item] = parsed.as_slice() else {
        return Err(Diagnostic::new(
            "deftype takes a name and a type expression: (deftype Name TypeExpr)",
            node.pos,
        ));
    };
    forbid_hint(name_item)?;
    forbid_hint(rhs_item)?;
    if name_item.quoted || rhs_item.quoted {
        return Err(Diagnostic::new(
            "deftype arguments cannot be quoted",
            node.pos,
        ));
    }
    let name: Arc<str> = match &name_item.node.kind {
        SyntaxKind::Unit => {
            return Err(Diagnostic::new(
                "cannot define type `unit`: shadows builtin type name",
                name_item.node.pos,
            ));
        }
        SyntaxKind::Symbol(sym) => {
            if BUILTIN_TYPE_NAMES.contains(&sym.as_ref()) {
                return Err(Diagnostic::new(
                    format!("cannot define type `{sym}`: shadows builtin type name"),
                    name_item.node.pos,
                ));
            }
            Arc::clone(sym)
        }
        _ => {
            return Err(Diagnostic::new(
                "deftype name must be a plain symbol",
                name_item.node.pos,
            ));
        }
    };
    Ok((name, name_item.node.pos, rhs_item.node.clone()))
}

#[cfg(any(feature = "modules", feature = "include"))]
fn parse_defdata(node: &Syntax) -> Res<(Arc<str>, Pos, Vec<RawVariant>)> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(defdata Name Variant...)` form",
            node.pos,
        ));
    };
    let empty = TypeAliases::new();
    let parsed = items(children, &empty)?;
    if parsed.len() < 2 {
        return Err(Diagnostic::new(
            "defdata takes a name and at least one variant: (defdata Name Variant...)",
            node.pos,
        ));
    }
    let name_item = &parsed[1];
    forbid_hint(name_item)?;
    if name_item.quoted {
        return Err(Diagnostic::new(
            "defdata arguments cannot be quoted",
            name_item.node.pos,
        ));
    }
    let name: Arc<str> = match &name_item.node.kind {
        SyntaxKind::Unit => {
            return Err(Diagnostic::new(
                "cannot define data type `unit`: shadows builtin type name",
                name_item.node.pos,
            ));
        }
        SyntaxKind::Symbol(sym) => {
            if BUILTIN_TYPE_NAMES.contains(&sym.as_ref()) {
                return Err(Diagnostic::new(
                    format!("cannot define data type `{sym}`: shadows builtin type name"),
                    name_item.node.pos,
                ));
            }
            if sym.contains('/') {
                return Err(Diagnostic::new(
                    format!("defdata name `{sym}` cannot contain `/`"),
                    name_item.node.pos,
                ));
            }
            Arc::clone(sym)
        }
        _ => {
            return Err(Diagnostic::new(
                "defdata name must be a plain symbol",
                name_item.node.pos,
            ));
        }
    };
    let variant_items = &parsed[2..];
    if variant_items.is_empty() {
        return Err(Diagnostic::new(
            format!("defdata `{name}` must declare at least one variant"),
            node.pos,
        ));
    }
    let mut seen_tags = BTreeSet::new();
    let mut variants = Vec::with_capacity(variant_items.len());
    for v_item in variant_items {
        forbid_hint(v_item)?;
        if v_item.quoted {
            return Err(Diagnostic::new(
                "defdata variants cannot be quoted",
                v_item.node.pos,
            ));
        }
        match &v_item.node.kind {
            SyntaxKind::Symbol(tag) => {
                if tag.as_ref() == "_" || tag.contains('/') {
                    return Err(Diagnostic::new(
                        format!("invalid variant tag `{tag}` in defdata `{name}`"),
                        v_item.node.pos,
                    ));
                }
                if !seen_tags.insert(Arc::clone(tag)) {
                    return Err(Diagnostic::new(
                        format!("duplicate variant `{tag}` in defdata `{name}`"),
                        v_item.node.pos,
                    ));
                }
                variants.push(RawVariant {
                    tag: Arc::clone(tag),
                    payload: None,
                });
            }
            SyntaxKind::List(v_children) => {
                let v_parts = items(v_children, &empty)?;
                let [tag_item, payload_item] = v_parts.as_slice() else {
                    return Err(Diagnostic::new(
                        format!(
                            "payload variant in defdata `{name}` must have the form `(Tag TypeExpr)`"
                        ),
                        v_item.node.pos,
                    ));
                };
                forbid_hint(tag_item)?;
                forbid_hint(payload_item)?;
                if tag_item.quoted || payload_item.quoted {
                    return Err(Diagnostic::new(
                        "defdata variant arguments cannot be quoted",
                        v_item.node.pos,
                    ));
                }
                let SyntaxKind::Symbol(tag) = &tag_item.node.kind else {
                    return Err(Diagnostic::new(
                        "defdata variant tag must be a plain symbol",
                        tag_item.node.pos,
                    ));
                };
                if tag.as_ref() == "_" || tag.contains('/') {
                    return Err(Diagnostic::new(
                        format!("invalid variant tag `{tag}` in defdata `{name}`"),
                        tag_item.node.pos,
                    ));
                }
                if !seen_tags.insert(Arc::clone(tag)) {
                    return Err(Diagnostic::new(
                        format!("duplicate variant `{tag}` in defdata `{name}`"),
                        tag_item.node.pos,
                    ));
                }
                variants.push(RawVariant {
                    tag: Arc::clone(tag),
                    payload: Some((payload_item.node.clone(), payload_item.node.pos)),
                });
            }
            _ => {
                return Err(Diagnostic::new(
                    "defdata variant must be a symbol `Tag` or `(Tag TypeExpr)`",
                    v_item.node.pos,
                ));
            }
        }
    }
    Ok((name, name_item.node.pos, variants))
}

#[cfg(any(feature = "modules", feature = "include"))]
fn forbidden_variant_payload(hint: &Hint) -> Option<&'static str> {
    match hint {
        Hint::OpenRecord(_) => Some("(open ...)"),
        #[cfg(feature = "pipe")]
        Hint::Pipe(_) => Some("(pipe ...)"),
        Hint::Option(h) | Hint::List(h) | Hint::Set(h) => forbidden_variant_payload(h),
        Hint::Map(k, v) => forbidden_variant_payload(k).or_else(|| forbidden_variant_payload(v)),
        Hint::Tuple(hs) => hs.iter().find_map(forbidden_variant_payload),
        Hint::Record(fields) => fields.values().find_map(forbidden_variant_payload),
        Hint::Enum(_, variants) => variants
            .values()
            .flatten()
            .find_map(forbidden_variant_payload),
        Hint::Int | Hint::Float | Hint::Text | Hint::Bool | Hint::Char | Hint::Unit => None,
    }
}

#[cfg(any(feature = "modules", feature = "include"))]
pub(crate) fn resolve_type_aliases(
    defs: &[(String, Syntax)],
    reserved: &BTreeSet<String>,
) -> Res<TypeAliases> {
    resolve_type_aliases_in(defs, reserved, false)
}

#[cfg(feature = "include")]
pub(crate) fn resolve_type_aliases_permissive(defs: &[(String, Syntax)]) -> Res<TypeAliases> {
    resolve_type_aliases_in(defs, &BTreeSet::new(), true)
}

#[cfg(any(feature = "modules", feature = "include"))]
fn resolve_type_aliases_in(
    defs: &[(String, Syntax)],
    reserved: &BTreeSet<String>,
    permissive: bool,
) -> Res<TypeAliases> {
    if defs.is_empty() {
        return Ok(TypeAliases::new());
    }
    let mut owners: BTreeMap<Arc<str>, String> = BTreeMap::new();
    let mut raw: BTreeMap<Arc<str>, (RawTypeDef, Pos, String)> = BTreeMap::new();
    for (src_name, form) in defs {
        let reservation = Reservation::new(reserved, src_name);
        let (name, name_pos, def) = if form.is_defdata() {
            let (name, name_pos, variants) =
                parse_defdata(form).map_err(|d| d.with_source_if_none(src_name))?;
            for variant in &variants {
                reservation
                    .check(&format!("{name}/{}", variant.tag), name_pos)
                    .map_err(|d| d.with_source_if_none(src_name))?;
            }
            (name, name_pos, RawTypeDef::Data(variants))
        } else {
            let (name, name_pos, rhs) =
                parse_deftype(form).map_err(|d| d.with_source_if_none(src_name))?;
            (name, name_pos, RawTypeDef::Alias(rhs))
        };
        reservation
            .check(&name, name_pos)
            .map_err(|d| d.with_source_if_none(src_name))?;
        if let Some(prev_src) = owners.insert(Arc::clone(&name), src_name.clone()) {
            let msg = if prev_src == *src_name {
                format!("duplicate type definition `{name}`")
            } else {
                format!("type `{name}` is defined in both `{prev_src}` and `{src_name}`")
            };
            return Err(Diagnostic::new(msg, name_pos).with_source(src_name.as_str()));
        }
        raw.insert(name, (def, name_pos, src_name.clone()));
    }
    let mut env = HintEnv::Resolving {
        raw: &raw,
        visiting: Vec::new(),
        resolved: TypeAliases::new(),
        permissive,
    };
    for (name, (_, name_pos, _)) in &raw {
        resolve_alias(name, *name_pos, &mut env)?;
    }
    match env {
        HintEnv::Resolving { resolved, .. } => Ok(resolved),
        HintEnv::Resolved { .. } => unreachable!(),
    }
}

#[cfg(any(feature = "modules", feature = "include"))]
fn resolve_alias(name: &str, use_pos: Pos, env: &mut HintEnv<'_>) -> Res<Hint> {
    let (key, def, owner) = match env {
        HintEnv::Resolving {
            raw,
            visiting,
            resolved,
            permissive,
        } => {
            if let Some(hint) = resolved.get(name) {
                return Ok(hint.clone());
            }
            if visiting.iter().any(|n| n.as_ref() == name) {
                return Err(Diagnostic::new(
                    format!("cyclic type definition `{name}`"),
                    use_pos,
                ));
            }
            let Some((key, (def, _, owner))) = raw.get_key_value(name) else {
                if *permissive {
                    return Ok(Hint::Unit);
                }
                return Err(Diagnostic::new(format!("unknown type `{name}`"), use_pos));
            };
            visiting.push(Arc::clone(key));
            (Arc::clone(key), def.clone(), owner.clone())
        }
        HintEnv::Resolved { .. } => unreachable!(),
    };
    let hint = match def {
        RawTypeDef::Alias(rhs) => {
            parse_hint(&rhs, true, env).map_err(|d| d.with_source_if_none(&owner))?
        }
        RawTypeDef::Data(raw_variants) => {
            let mut resolved_variants = BTreeMap::new();
            for RawVariant { tag, payload } in raw_variants {
                let payload_hint = match payload {
                    None => None,
                    Some((payload_node, payload_pos)) => {
                        let h = parse_hint(&payload_node, false, env)
                            .map_err(|d| d.with_source_if_none(&owner))?;
                        if let Some(what) = forbidden_variant_payload(&h) {
                            return Err(Diagnostic::new(
                                format!(
                                    "defdata variant `{key}/{tag}` payload cannot contain `{what}`"
                                ),
                                payload_pos,
                            )
                            .with_source(owner.as_str()));
                        }
                        Some(h)
                    }
                };
                resolved_variants.insert(tag, payload_hint);
            }
            Hint::Enum(Arc::clone(&key), Arc::new(resolved_variants))
        }
    };
    if let HintEnv::Resolving {
        visiting, resolved, ..
    } = env
    {
        visiting.pop();
        resolved.insert(key, hint.clone());
    }
    Ok(hint)
}

#[allow(dead_code)]
pub(crate) fn lower_form(node: &Syntax) -> Res<Arc<Lambda>> {
    lower_form_with_aliases(node, &TypeAliases::new(), Reservation::none())
}

fn lower_form_in(
    node: &Syntax,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
    permissive: bool,
) -> Res<(Arc<Lambda>, BTreeSet<String>)> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(NO_FN, node.pos));
    };
    let items = items_with_mode(children, aliases, permissive)?;
    let Some(first) = items.first() else {
        return Err(Diagnostic::new("the form is empty", node.pos));
    };
    let SyntaxKind::Symbol(head) = &first.node.kind else {
        return Err(Diagnostic::new(NO_FN, first.node.pos));
    };
    match head.as_ref() {
        "fn" => {
            let mut lower = if permissive {
                Lower::new_permissive(aliases, reserved)
            } else {
                Lower::new(aliases, reserved)
            };
            let lambda = lower.lambda(node.pos, &items[1..])?;
            Ok((lambda, lower.free_symbols.unwrap_or_default()))
        }
        "defn" | "defn-" | "def" => Err(Diagnostic::new(
            format!(
                "`{head}` is not part of the language: declare a function with `(fn [params] body)`"
            ),
            first.node.pos,
        )),
        "defsig" => Err(Diagnostic::new(
            "`defsig` is only allowed at the top level of a module",
            first.node.pos,
        )),
        h => Err(Diagnostic::new(
            format!("unknown declaration head `{h}`; use `fn`"),
            first.node.pos,
        )),
    }
}

pub(crate) fn lower_form_with_aliases(
    node: &Syntax,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
) -> Res<Arc<Lambda>> {
    let (lambda, _) = lower_form_in(node, aliases, reserved, false)?;
    Ok(lambda)
}

pub(crate) fn collect_free_symbols(node: &Syntax, aliases: &TypeAliases) -> Res<BTreeSet<String>> {
    let (_, free) = lower_form_in(node, aliases, Reservation::none(), true)?;
    Ok(free)
}

#[cfg(feature = "modules")]
pub(crate) fn parse_def_header(node: &Syntax) -> Res<(Arc<str>, Syntax)> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(def name (fn [params] body))` form",
            node.pos,
        ));
    };
    let empty = TypeAliases::new();
    let items = items(children, &empty)?;
    let Some(first) = items.first() else {
        return Err(Diagnostic::new("the form is empty", node.pos));
    };
    let SyntaxKind::Symbol(head) = &first.node.kind else {
        return Err(Diagnostic::new(
            "expected `(def name (fn [params] body))`",
            first.node.pos,
        ));
    };
    if head.as_ref() != "def" {
        return Err(Diagnostic::new(
            format!(
                "unknown module form `{head}`; expected `def`, `defsig`, `deftype`, `defdata`, `defsyntax` or `include`"
            ),
            first.node.pos,
        ));
    }
    let [_, name_item, body_item] = items.as_slice() else {
        return Err(Diagnostic::new(
            "def takes a name and a function form: (def name (fn [params] body))",
            node.pos,
        ));
    };
    forbid_hint(name_item)?;
    forbid_hint(body_item)?;
    if name_item.quoted || body_item.quoted {
        return Err(Diagnostic::new("def arguments cannot be quoted", node.pos));
    }
    let SyntaxKind::Symbol(def_name) = &name_item.node.kind else {
        return Err(Diagnostic::new(
            "def name must be a plain symbol",
            name_item.node.pos,
        ));
    };
    Ok((Arc::clone(def_name), body_item.node.clone()))
}

#[cfg(feature = "modules")]
pub(crate) fn parse_defsig(
    node: &Syntax,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
) -> Res<DefSig> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(defsig name [P...] -> R)` form",
            node.pos,
        ));
    };
    let items = items(children, aliases)?;
    let (name_item, params_item, arrow_item, ret_item, eff_clause) = match items.as_slice() {
        [_, name_item, params_item, arrow_item, ret_item] => {
            (name_item, params_item, arrow_item, ret_item, None)
        }
        [_, name_item, params_item, arrow_item, ret_item, bang_item, eff_item] => (
            name_item,
            params_item,
            arrow_item,
            ret_item,
            Some((bang_item, eff_item)),
        ),
        _ => {
            let msg = if items
                .get(5)
                .is_some_and(|i| matches!(&i.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "!"))
            {
                "defsig effect clause expects `! #{...}` or `! e`"
            } else {
                "defsig expects `(defsig name [P...] -> R)` or `(defsig name [P...] -> R ! E)`"
            };
            return Err(Diagnostic::new(msg, node.pos));
        }
    };
    for item in [name_item, params_item, arrow_item, ret_item] {
        forbid_hint(item)?;
        if item.quoted {
            return Err(Diagnostic::new(
                "defsig arguments cannot be quoted",
                item.node.pos,
            ));
        }
    }
    let SyntaxKind::Symbol(name) = &name_item.node.kind else {
        return Err(Diagnostic::new(
            "defsig name must be a plain symbol",
            name_item.node.pos,
        ));
    };
    reserved.check(name, name_item.node.pos)?;
    let SyntaxKind::Vector(param_nodes) = &params_item.node.kind else {
        return Err(Diagnostic::new(
            "defsig parameter types must be a vector `[P1 P2 ...]`",
            params_item.node.pos,
        ));
    };
    if !matches!(&arrow_item.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "->") {
        return Err(Diagnostic::new(
            "defsig expects `->` before the return type",
            arrow_item.node.pos,
        ));
    }
    let mut params = Vec::with_capacity(param_nodes.len());
    for pnode in param_nodes {
        params.push(parse_sig_type(pnode, false, aliases)?);
    }
    let ret = parse_sig_type(ret_item.node, true, aliases)?;
    if ret.contains_open_record() {
        return Err(Diagnostic::new(
            "defsig return type cannot contain `(open ...)`",
            ret_item.node.pos,
        ));
    }
    let effects = match eff_clause {
        None => SigEffectRow::default(),
        Some((bang_item, eff_item)) => {
            for item in [bang_item, eff_item] {
                forbid_hint(item)?;
                if item.quoted {
                    return Err(Diagnostic::new(
                        "defsig effect clause cannot be quoted",
                        item.node.pos,
                    ));
                }
            }
            if !matches!(&bang_item.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "!") {
                return Err(Diagnostic::new(
                    "defsig effect clause must start with `!`",
                    bang_item.node.pos,
                ));
            }
            parse_sig_effect_row(eff_item.node, aliases)?
        }
    };
    check_defsig_var_disjoint(&params, &ret, &effects, node.pos)?;
    Ok(DefSig {
        name: Arc::clone(name),
        params,
        ret,
        effects,
        pos: node.pos,
    })
}

#[cfg(feature = "modules")]
fn check_defsig_var_disjoint(
    params: &[SigType],
    ret: &SigType,
    effects: &SigEffectRow,
    pos: Pos,
) -> Res<()> {
    let mut type_vars = BTreeSet::new();
    let mut eff_vars = BTreeSet::new();
    for p in params {
        p.collect_type_vars(&mut type_vars);
        p.collect_effect_vars(&mut eff_vars);
    }
    ret.collect_type_vars(&mut type_vars);
    ret.collect_effect_vars(&mut eff_vars);
    effects.collect_effect_vars(&mut eff_vars);
    if let Some(dup) = type_vars.intersection(&eff_vars).next() {
        return Err(Diagnostic::new(
            format!(
                "`{dup}` cannot be used as both a type variable and an effect row variable in the same defsig"
            ),
            pos,
        ));
    }
    Ok(())
}

#[cfg(feature = "modules")]
fn parse_sig_effect_var(name: &Arc<str>, pos: Pos, aliases: &TypeAliases) -> Res<Arc<str>> {
    if name.as_ref() == "io" {
        return Err(Diagnostic::new(
            "`io` is an effect name, not a row variable; write `! #{io}`",
            pos,
        ));
    }
    if matches!(
        name.as_ref(),
        "int"
            | "float"
            | "text"
            | "bool"
            | "char"
            | "unit"
            | "_"
            | "option"
            | "list"
            | "map"
            | "set"
            | "pipe"
            | "open"
            | "fn"
            | "fail"
            | "|"
    ) || aliases.contains_key(name.as_ref())
    {
        return Err(Diagnostic::new(
            format!("`{name}` cannot be used as an effect row variable"),
            pos,
        ));
    }
    if !name.contains('/') && name.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        return Ok(Arc::clone(name));
    }
    Err(Diagnostic::new(
        format!("effect row variable `{name}` must be a lowercase symbol"),
        pos,
    ))
}

#[cfg(feature = "modules")]
fn parse_sig_effect_item(
    elem: &Syntax,
    aliases: &TypeAliases,
    io: &mut bool,
    fails: &mut Vec<SigType>,
) -> Res<()> {
    match &elem.kind {
        SyntaxKind::Symbol(s) if s.as_ref() == "io" => {
            #[cfg(not(feature = "io"))]
            {
                let _ = io;
                Err(Diagnostic::new(
                    "`io` effect in defsig requires the `io` feature",
                    elem.pos,
                ))
            }
            #[cfg(feature = "io")]
            {
                if *io {
                    return Err(Diagnostic::new(
                        "duplicate `io` effect in defsig effect row",
                        elem.pos,
                    ));
                }
                *io = true;
                Ok(())
            }
        }
        SyntaxKind::List(list_elems) => {
            let [head, ty_node] = list_elems.as_slice() else {
                return Err(Diagnostic::new(
                    "effect item in defsig must be `io` or `(fail T)`",
                    elem.pos,
                ));
            };
            if !matches!(&head.kind, SyntaxKind::Symbol(s) if s.as_ref() == "fail") {
                return Err(Diagnostic::new(
                    "effect item in defsig must be `io` or `(fail T)`",
                    head.pos,
                ));
            }
            let ty = parse_sig_type(ty_node, false, aliases)?;
            if !ty.is_concrete_boundary() {
                return Err(Diagnostic::new(
                    "`(fail T)` in defsig effect row requires a concrete boundary type",
                    ty_node.pos,
                ));
            }
            if fails.contains(&ty) {
                return Err(Diagnostic::new(
                    "duplicate `fail` effect in defsig effect row",
                    elem.pos,
                ));
            }
            fails.push(ty);
            Ok(())
        }
        _ => Err(Diagnostic::new(
            "expected `io`, `(fail T)`, or `| e` in defsig effect row",
            elem.pos,
        )),
    }
}

#[cfg(feature = "modules")]
fn parse_sig_effect_row(node: &Syntax, aliases: &TypeAliases) -> Res<SigEffectRow> {
    match &node.kind {
        SyntaxKind::Symbol(name) => {
            let tail = parse_sig_effect_var(name, node.pos, aliases)?;
            Ok(SigEffectRow {
                io: false,
                fails: Vec::new(),
                tail: Some(tail),
            })
        }
        SyntaxKind::Set(elems) => {
            let mut io = false;
            let mut fails = Vec::new();
            let mut tail = None;
            let mut i = 0;
            while i < elems.len() {
                let elem = &elems[i];
                if matches!(&elem.kind, SyntaxKind::Symbol(s) if s.as_ref() == "|") {
                    if i + 2 != elems.len() {
                        return Err(Diagnostic::new(
                            "`|` in defsig effect row must be followed by a single row variable",
                            elem.pos,
                        ));
                    }
                    let var_node = &elems[i + 1];
                    let SyntaxKind::Symbol(var_name) = &var_node.kind else {
                        return Err(Diagnostic::new(
                            "`|` in defsig effect row must be followed by a lowercase row variable symbol",
                            var_node.pos,
                        ));
                    };
                    tail = Some(parse_sig_effect_var(var_name, var_node.pos, aliases)?);
                    break;
                }
                parse_sig_effect_item(elem, aliases, &mut io, &mut fails)?;
                i += 1;
            }
            Ok(SigEffectRow { io, fails, tail })
        }
        _ => Err(Diagnostic::new(
            "defsig effect row must be a set literal `#{...}` or a lowercase row variable",
            node.pos,
        )),
    }
}

#[cfg(feature = "modules")]
fn parse_sig_record(
    entries: &[(Syntax, Syntax)],
    pos: Pos,
    open: bool,
    aliases: &TypeAliases,
) -> Res<SigType> {
    if entries.is_empty() {
        return Err(Diagnostic::new(
            "record type in defsig cannot be empty",
            pos,
        ));
    }
    let mut fields = BTreeMap::new();
    for (k, v) in entries {
        let SyntaxKind::Key(raw) = &k.kind else {
            return Err(Diagnostic::new(
                "record type keys in defsig must be `:keyword` labels",
                k.pos,
            ));
        };
        let field = keyword_name(raw, k.pos)?;
        if fields.contains_key(&field) {
            return Err(Diagnostic::new(
                format!("duplicate field `:{field}` in record type"),
                k.pos,
            ));
        }
        fields.insert(field, parse_sig_type(v, false, aliases)?);
    }
    Ok(if open {
        SigType::OpenRecord(fields)
    } else {
        SigType::Record(fields)
    })
}

#[cfg(feature = "modules")]
#[cfg_attr(not(feature = "io"), allow(unused_variables))]
fn parse_sig_symbol(
    name: &Arc<str>,
    pos: Pos,
    _allow_io: bool,
    aliases: &TypeAliases,
) -> Res<SigType> {
    match name.as_ref() {
        "int" => return Ok(SigType::Int),
        "float" => return Ok(SigType::Float),
        "text" => return Ok(SigType::Text),
        "bool" => return Ok(SigType::Bool),
        "char" => return Ok(SigType::Char),
        "unit" => return Ok(SigType::Unit),
        "_" => return Err(Diagnostic::new("`_` is not allowed in defsig", pos)),
        "option" | "list" | "map" | "set" | "pipe" | "open" | "fn" => {
            return Err(Diagnostic::new(
                format!("`{name}` is a type constructor and requires arguments"),
                pos,
            ))
        }
        _ => {}
    }
    if let Some(hint) = aliases.get(name.as_ref()) {
        return Ok(SigType::from_hint(hint));
    }
    if !name.contains('/') && name.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        return Ok(SigType::Var(Arc::clone(name)));
    }
    Err(Diagnostic::new(
        format!("unknown type `{name}` in defsig"),
        pos,
    ))
}

#[cfg(feature = "modules")]
#[cfg_attr(not(feature = "io"), allow(unused_variables))]
fn parse_sig_list(
    elems: &[Syntax],
    pos: Pos,
    _allow_io: bool,
    aliases: &TypeAliases,
) -> Res<SigType> {
    let Some(first) = elems.first() else {
        return Err(Diagnostic::new(
            "type in defsig cannot be an empty list",
            pos,
        ));
    };
    let SyntaxKind::Symbol(head) = &first.kind else {
        return Err(Diagnostic::new(
            "compound type in defsig must start with a type constructor",
            first.pos,
        ));
    };
    match head.as_ref() {
        "option" => {
            let [_, inner] = elems else {
                return Err(Diagnostic::new(
                    "`option` expects 1 argument: (option T)",
                    pos,
                ));
            };
            Ok(SigType::Option(Box::new(parse_sig_type(
                inner, false, aliases,
            )?)))
        }
        "list" => {
            let [_, inner] = elems else {
                return Err(Diagnostic::new("`list` expects 1 argument: (list T)", pos));
            };
            Ok(SigType::List(Box::new(parse_sig_type(
                inner, false, aliases,
            )?)))
        }
        "map" => {
            let [_, k_node, v_node] = elems else {
                return Err(Diagnostic::new("`map` expects 2 arguments: (map K V)", pos));
            };
            let k = parse_sig_type(k_node, false, aliases)?;
            if !k.is_key_type() {
                return Err(Diagnostic::new(
                    "map key type in defsig must be int, bool, or text",
                    k_node.pos,
                ));
            }
            let v = parse_sig_type(v_node, false, aliases)?;
            Ok(SigType::Map(Box::new(k), Box::new(v)))
        }
        "set" => {
            let [_, k_node] = elems else {
                return Err(Diagnostic::new("`set` expects 1 argument: (set K)", pos));
            };
            let k = parse_sig_type(k_node, false, aliases)?;
            if !k.is_key_type() {
                return Err(Diagnostic::new(
                    "set element type in defsig must be int, bool, or text",
                    k_node.pos,
                ));
            }
            Ok(SigType::Set(Box::new(k)))
        }
        "open" => {
            let [_, rec_node] = elems else {
                return Err(Diagnostic::new(
                    "`open` expects 1 record map argument: (open {:field type})",
                    pos,
                ));
            };
            let SyntaxKind::Map(entries) = &rec_node.kind else {
                return Err(Diagnostic::new(
                    "`open` expects a record map like (open {:field type})",
                    rec_node.pos,
                ));
            };
            parse_sig_record(entries, rec_node.pos, true, aliases)
        }
        "fn" => {
            let (params_node, ret_node, eff_clause) = match elems {
                [_, params_node, ret_node] => (params_node, ret_node, None),
                [_, params_node, ret_node, bang_node, eff_node] => {
                    (params_node, ret_node, Some((bang_node, eff_node)))
                }
                _ => {
                    let msg = if elems.get(3).is_some_and(
                        |n| matches!(&n.kind, SyntaxKind::Symbol(s) if s.as_ref() == "!"),
                    ) {
                        "`fn` type effect clause in defsig expects `! #{...}` or `! e`"
                    } else {
                        "`fn` type in defsig expects `(fn [A...] R)` or `(fn [A...] R ! E)`"
                    };
                    return Err(Diagnostic::new(msg, pos));
                }
            };
            let SyntaxKind::Vector(param_nodes) = &params_node.kind else {
                return Err(Diagnostic::new(
                    "`fn` parameter types in defsig must be a vector `[A...]`",
                    params_node.pos,
                ));
            };
            let mut args = Vec::with_capacity(param_nodes.len());
            for pnode in param_nodes {
                args.push(parse_sig_type(pnode, false, aliases)?);
            }
            let ret = parse_sig_type(ret_node, false, aliases)?;
            if ret.contains_open_record() {
                return Err(Diagnostic::new(
                    "function return type in defsig cannot contain `(open ...)`",
                    ret_node.pos,
                ));
            }
            let effects = match eff_clause {
                None => SigEffectRow::default(),
                Some((bang_node, eff_node)) => {
                    if !matches!(&bang_node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "!") {
                        return Err(Diagnostic::new(
                            "`fn` type effect clause in defsig must start with `!`",
                            bang_node.pos,
                        ));
                    }
                    parse_sig_effect_row(eff_node, aliases)?
                }
            };
            Ok(SigType::Fn(args, Box::new(ret), effects))
        }
        "pipe" => {
            #[cfg(feature = "pipe")]
            {
                let [_, inner] = elems else {
                    return Err(Diagnostic::new("`pipe` expects 1 argument: (pipe T)", pos));
                };
                Ok(SigType::Pipe(Box::new(parse_sig_type(
                    inner, false, aliases,
                )?)))
            }
            #[cfg(not(feature = "pipe"))]
            Err(Diagnostic::new(
                "`(pipe ...)` requires the `pipe` feature",
                pos,
            ))
        }
        other => Err(Diagnostic::new(
            format!("unknown compound type `({other} ...)` in defsig"),
            first.pos,
        )),
    }
}

#[cfg(feature = "modules")]
fn parse_sig_type(node: &Syntax, allow_io: bool, aliases: &TypeAliases) -> Res<SigType> {
    match &node.kind {
        SyntaxKind::Symbol(name) => parse_sig_symbol(name, node.pos, allow_io, aliases),
        SyntaxKind::Unit => Ok(SigType::Unit),
        SyntaxKind::Map(entries) => parse_sig_record(entries, node.pos, false, aliases),
        SyntaxKind::Vector(elems) => {
            if elems.len() < 2 {
                return Err(Diagnostic::new(
                    "tuple type in defsig must have at least 2 elements",
                    node.pos,
                ));
            }
            let mut items = Vec::with_capacity(elems.len());
            for elem in elems {
                items.push(parse_sig_type(elem, false, aliases)?);
            }
            Ok(SigType::Tuple(items))
        }
        SyntaxKind::List(elems) => parse_sig_list(elems, node.pos, allow_io, aliases),
        _ => Err(Diagnostic::new(
            "invalid type in defsig; expected a scalar, type variable, container, tuple, record, or `(fn [A...] R)`",
            node.pos,
        )),
    }
}

const NO_FN: &str = "expected a function declaration such as (fn [params] body)";

fn keyword_name(raw: &str, pos: Pos) -> Res<Arc<str>> {
    let name = raw.strip_prefix(':').unwrap_or(raw);
    if name.is_empty() {
        return Err(Diagnostic::new("record field name cannot be empty", pos));
    }
    Ok(Arc::from(name))
}

fn record_hint(
    entries: &[(Syntax, Syntax)],
    pos: Pos,
    open: bool,
    env: &mut HintEnv<'_>,
) -> Res<Hint> {
    if entries.is_empty() {
        return Err(Diagnostic::new("record type hint cannot be empty", pos));
    }
    let mut fields = BTreeMap::new();
    for (k, v) in entries {
        let SyntaxKind::Key(raw) = &k.kind else {
            return Err(Diagnostic::new(
                "record type hint keys must be `:keyword` labels",
                k.pos,
            ));
        };
        let field = keyword_name(raw, k.pos)?;
        if fields.contains_key(&field) {
            return Err(Diagnostic::new(
                format!("duplicate field `:{field}` in record type hint"),
                k.pos,
            ));
        }
        fields.insert(field, parse_hint(v, false, env)?);
    }
    Ok(if open {
        Hint::OpenRecord(fields)
    } else {
        Hint::Record(fields)
    })
}

#[cfg_attr(not(feature = "io"), allow(unused_variables))]
fn resolve_symbol_hint(name: &str, pos: Pos, _allow_io: bool, env: &mut HintEnv<'_>) -> Res<Hint> {
    match name {
        "int" => return Ok(Hint::Int),
        "float" => return Ok(Hint::Float),
        "text" => return Ok(Hint::Text),
        "bool" => return Ok(Hint::Bool),
        "char" => return Ok(Hint::Char),
        "unit" => return Ok(Hint::Unit),
        _ => {}
    }
    let hint = match env {
        HintEnv::Resolved {
            aliases,
            permissive,
        } => match aliases.get(name) {
            Some(h) => h.clone(),
            None if *permissive => Hint::Unit,
            None => {
                return Err(Diagnostic::new(
                    format!(
                        "unknown type hint `^{name}`; use ^int, ^float, ^text, ^bool, ^char or ^unit"
                    ),
                    pos,
                ));
            }
        },
        #[cfg(any(feature = "modules", feature = "include"))]
        HintEnv::Resolving { .. } => resolve_alias(name, pos, env)?,
    };
    Ok(hint)
}

fn parse_list_hint(
    elems: &[Syntax],
    pos: Pos,
    _allow_io: bool,
    env: &mut HintEnv<'_>,
) -> Res<Hint> {
    let Some(first) = elems.first() else {
        return Err(Diagnostic::new("type hint cannot be an empty list", pos));
    };
    let SyntaxKind::Symbol(head) = &first.kind else {
        return Err(Diagnostic::new(
            "compound type hint must start with a type constructor",
            first.pos,
        ));
    };
    match head.as_ref() {
        "option" => {
            let [_, inner] = elems else {
                return Err(Diagnostic::new(
                    "`option` type hint expects 1 argument: (option T)",
                    pos,
                ));
            };
            Ok(Hint::Option(Box::new(parse_hint(inner, false, env)?)))
        }
        "list" => {
            let [_, inner] = elems else {
                return Err(Diagnostic::new(
                    "`list` type hint expects 1 argument: (list T)",
                    pos,
                ));
            };
            Ok(Hint::List(Box::new(parse_hint(inner, false, env)?)))
        }
        "map" => {
            let [_, k_node, v_node] = elems else {
                return Err(Diagnostic::new(
                    "`map` type hint expects 2 arguments: (map K V)",
                    pos,
                ));
            };
            let k = parse_hint(k_node, false, env)?;
            if !env.is_permissive() && !k.is_key_type() {
                return Err(Diagnostic::new(
                    "map key type hint must be int, bool, or text",
                    k_node.pos,
                ));
            }
            let v = parse_hint(v_node, false, env)?;
            Ok(Hint::Map(Box::new(k), Box::new(v)))
        }
        "set" => {
            let [_, k_node] = elems else {
                return Err(Diagnostic::new(
                    "`set` type hint expects 1 argument: (set K)",
                    pos,
                ));
            };
            let k = parse_hint(k_node, false, env)?;
            if !env.is_permissive() && !k.is_key_type() {
                return Err(Diagnostic::new(
                    "set element type hint must be int, bool, or text",
                    k_node.pos,
                ));
            }
            Ok(Hint::Set(Box::new(k)))
        }
        "open" => {
            let [_, rec_node] = elems else {
                return Err(Diagnostic::new(
                    "`open` type hint expects 1 record map argument: (open {:field type})",
                    pos,
                ));
            };
            let SyntaxKind::Map(entries) = &rec_node.kind else {
                return Err(Diagnostic::new(
                    "`open` type hint expects a record map like (open {:field type})",
                    rec_node.pos,
                ));
            };
            record_hint(entries, rec_node.pos, true, env)
        }
        "pipe" => {
            #[cfg(feature = "pipe")]
            {
                let [_, inner] = elems else {
                    return Err(Diagnostic::new(
                        "`pipe` type hint expects 1 argument: (pipe T)",
                        pos,
                    ));
                };
                Ok(Hint::Pipe(Box::new(parse_hint(inner, false, env)?)))
            }
            #[cfg(not(feature = "pipe"))]
            Err(Diagnostic::new(
                "`(pipe ...)` type hints require the `pipe` feature",
                pos,
            ))
        }
        other => Err(Diagnostic::new(
            format!("unknown compound type hint `({other} ...)`"),
            first.pos,
        )),
    }
}

fn parse_hint(node: &Syntax, allow_io: bool, env: &mut HintEnv<'_>) -> Res<Hint> {
    match &node.kind {
        SyntaxKind::Symbol(name) => resolve_symbol_hint(name, node.pos, allow_io, env),
        SyntaxKind::Unit => Ok(Hint::Unit),
        SyntaxKind::Map(entries) => record_hint(entries, node.pos, false, env),
        SyntaxKind::Vector(elems) => {
            if elems.len() < 2 {
                return Err(Diagnostic::new(
                    "tuple type hint must have at least 2 elements",
                    node.pos,
                ));
            }
            let mut items = Vec::with_capacity(elems.len());
            for elem in elems {
                items.push(parse_hint(elem, false, env)?);
            }
            Ok(Hint::Tuple(items))
        }
        SyntaxKind::List(elems) => parse_list_hint(elems, node.pos, allow_io, env),
        _ => Err(Diagnostic::new(
            "invalid type hint; expected int, float, text, bool, unit, a container, tuple, or record type",
            node.pos,
        )),
    }
}

#[cfg(any(feature = "modules", feature = "include"))]
fn items<'a>(nodes: &'a [Syntax], aliases: &TypeAliases) -> Res<Vec<Item<'a>>> {
    items_with_mode(nodes, aliases, false)
}

fn items_with_mode<'a>(
    nodes: &'a [Syntax],
    aliases: &TypeAliases,
    permissive: bool,
) -> Res<Vec<Item<'a>>> {
    let mut env = HintEnv::Resolved {
        aliases,
        permissive,
    };
    let mut out = Vec::with_capacity(nodes.len());
    let mut hint = None;
    let mut idx = 0usize;
    while idx < nodes.len() {
        let node = &nodes[idx];
        idx += 1;
        if let SyntaxKind::Symbol(s) = &node.kind {
            if let Some(name) = s.strip_prefix('^') {
                if hint.is_some() {
                    return Err(Diagnostic::new("misplaced type hint", node.pos));
                }
                let pos = node.pos;
                if name.is_empty() {
                    if idx < nodes.len() {
                        let parsed = parse_hint(&nodes[idx], true, &mut env)?;
                        idx += 1;
                        hint = Some((parsed, pos));
                        continue;
                    }
                    return Err(Diagnostic::new("a type hint has nothing to attach to", pos));
                }
                hint = Some((resolve_symbol_hint(name, pos, true, &mut env)?, pos));
                continue;
            }
        }
        if let SyntaxKind::Quote(inner) = &node.kind {
            if hint.is_some() {
                return Err(Diagnostic::new("misplaced quote", node.pos));
            }
            out.push(Item {
                node: inner,
                hint: None,
                quoted: true,
            });
            continue;
        }
        out.push(Item {
            node,
            hint: hint.take(),
            quoted: false,
        });
    }
    if let Some((_, pos)) = hint {
        return Err(Diagnostic::new("a type hint has nothing to attach to", pos));
    }
    Ok(out)
}

fn node_expr(kind: Kind, pos: Pos) -> E {
    Arc::new(Expr { kind, pos })
}

fn syntax_literal_form(children: &[Syntax], pos: Pos) -> Res<Option<E>> {
    let Some((head, rest)) = children.split_first() else {
        return Ok(None);
    };
    let SyntaxKind::Symbol(name) = &head.kind else {
        return Ok(None);
    };
    if !matches!(name.as_ref(), "syntax/text" | "syntax/line") {
        return Ok(None);
    }
    let [form] = rest else {
        return Err(Diagnostic::new(
            format!("`{name}` takes exactly one form, found {}", rest.len()),
            pos,
        ));
    };
    let kind = if name.as_ref() == "syntax/text" {
        Kind::Text(Arc::from(format_syntax(form)))
    } else {
        Kind::Int(i64::from(form.pos.line))
    };
    Ok(Some(node_expr(kind, pos)))
}

fn forbid_hint(item: &Item) -> Res<()> {
    match &item.hint {
        Some((_, pos)) => Err(Diagnostic::new(
            "type hints belong on parameters and on the result of fn",
            *pos,
        )),
        None => Ok(()),
    }
}

enum EnumLookup {
    NotEnum,
    Found {
        enum_name: Arc<str>,
        tag: Arc<str>,
        variants: Arc<BTreeMap<Arc<str>, Option<Hint>>>,
        has_payload: bool,
    },
    UnknownVariant {
        enum_name: Arc<str>,
        tag: Arc<str>,
    },
}

fn lookup_enum_variant(name: &str, aliases: &TypeAliases) -> EnumLookup {
    let Some((prefix, tag)) = name.split_once('/') else {
        return EnumLookup::NotEnum;
    };
    if prefix.is_empty() || tag.is_empty() || tag.contains('/') {
        return EnumLookup::NotEnum;
    }
    let Some(Hint::Enum(enum_name, variants)) = aliases.get(prefix) else {
        return EnumLookup::NotEnum;
    };
    if enum_name.as_ref() != prefix {
        return EnumLookup::NotEnum;
    }
    match variants.get_key_value(tag) {
        Some((stored_tag, payload_hint)) => EnumLookup::Found {
            enum_name: Arc::clone(enum_name),
            tag: Arc::clone(stored_tag),
            variants: Arc::clone(variants),
            has_payload: payload_hint.is_some(),
        },
        None => EnumLookup::UnknownVariant {
            enum_name: Arc::clone(enum_name),
            tag: Arc::from(tag),
        },
    }
}

struct Lower<'a> {
    locals: Vec<(Arc<str>, SymbolOrigin)>,
    aliases: &'a TypeAliases,
    reserved: Reservation<'a>,
    permissive: bool,
    free_symbols: Option<BTreeSet<String>>,
}

impl<'a> Lower<'a> {
    fn new(aliases: &'a TypeAliases, reserved: Reservation<'a>) -> Self {
        Self {
            locals: Vec::new(),
            aliases,
            reserved,
            permissive: false,
            free_symbols: None,
        }
    }

    fn new_permissive(aliases: &'a TypeAliases, reserved: Reservation<'a>) -> Self {
        Self {
            locals: Vec::new(),
            aliases,
            reserved,
            permissive: true,
            free_symbols: Some(BTreeSet::new()),
        }
    }

    fn items<'s>(&self, nodes: &'s [Syntax]) -> Res<Vec<Item<'s>>> {
        items_with_mode(nodes, self.aliases, self.permissive)
    }

    fn pattern(&self, item: &Item) -> Res<Pat> {
        pattern(item, self.aliases, self.permissive)
    }

    fn bind(&mut self, name: &Arc<str>, origin: SymbolOrigin, pos: Pos) -> Res<()> {
        if origin != SymbolOrigin::Prelude {
            self.reserved.check(name, pos)?;
        }
        self.locals.push((Arc::clone(name), origin));
        Ok(())
    }

    fn is_bound_for(&self, name: &str, origin: SymbolOrigin) -> bool {
        self.locals
            .iter()
            .any(|(n, o)| n.as_ref() == name && *o == origin)
    }

    fn bind_pat(&mut self, pat: &Pat) -> Res<()> {
        match &pat.kind {
            PatKind::Var(name, origin) => self.bind(name, *origin, pat.pos),
            PatKind::Cons(a, b) => {
                self.bind_pat(a)?;
                self.bind_pat(b)
            }
            PatKind::Some(inner) => self.bind_pat(inner),
            PatKind::Tuple(pats) => pats.iter().try_for_each(|p| self.bind_pat(p)),
            PatKind::Record(fields) => fields.iter().try_for_each(|(_, p)| self.bind_pat(p)),
            PatKind::Variant {
                payload: Some(inner),
                ..
            } => self.bind_pat(inner),
            _ => Ok(()),
        }
    }

    fn expr(&mut self, item: &Item) -> Res<E> {
        forbid_hint(item)?;
        let pos = item.node.pos;
        if item.quoted {
            return match &item.node.kind {
                SyntaxKind::List(children) => {
                    let mut elems = Vec::new();
                    for child in self.items(children)? {
                        elems.push(self.expr(&child)?);
                    }
                    Ok(node_expr(Kind::List(elems), pos))
                }
                _ => Err(Diagnostic::new("only a list can be quoted", pos)),
            };
        }
        match &item.node.kind {
            SyntaxKind::Int(n) => Ok(node_expr(Kind::Int(*n), pos)),
            SyntaxKind::Float(x) => Ok(node_expr(Kind::Float(*x), pos)),
            SyntaxKind::Unit => Ok(node_expr(Kind::Unit, pos)),
            SyntaxKind::Nil => Ok(node_expr(Kind::Nil, pos)),
            SyntaxKind::Map(entries) => self.map_or_record(entries, pos),
            SyntaxKind::Set(nodes) => {
                let mut members = Vec::with_capacity(nodes.len());
                for member in self.items(nodes)? {
                    members.push(self.expr(&member)?);
                }
                Ok(node_expr(Kind::Set(members), pos))
            }
            SyntaxKind::Bool(b) => Ok(node_expr(Kind::Bool(*b), pos)),
            SyntaxKind::Char(c) => Ok(node_expr(Kind::Char(*c), pos)),
            SyntaxKind::Str(s) => Ok(node_expr(Kind::Text(Arc::clone(s)), pos)),
            SyntaxKind::Symbol(name) => {
                if item.node.origin != SymbolOrigin::Prelude
                    && !self.is_bound_for(name, item.node.origin)
                {
                    match lookup_enum_variant(name, self.aliases) {
                        EnumLookup::NotEnum => {}
                        EnumLookup::UnknownVariant { enum_name, tag } => {
                            return Err(Diagnostic::new(
                                format!("unknown variant `{enum_name}/{tag}`"),
                                pos,
                            ));
                        }
                        EnumLookup::Found {
                            enum_name,
                            tag,
                            variants,
                            has_payload: false,
                        } => {
                            return Ok(node_expr(
                                Kind::Variant {
                                    enum_name,
                                    tag,
                                    variants,
                                    payload: None,
                                },
                                pos,
                            ));
                        }
                        EnumLookup::Found {
                            enum_name,
                            tag,
                            variants,
                            has_payload: true,
                        } => {
                            let param_name: Arc<str> = Arc::from("$payload");
                            let body = node_expr(
                                Kind::Variant {
                                    enum_name,
                                    tag,
                                    variants,
                                    payload: Some(node_expr(
                                        Kind::Var(Arc::clone(&param_name), SymbolOrigin::User),
                                        pos,
                                    )),
                                },
                                pos,
                            );
                            return Ok(node_expr(
                                Kind::Lambda(Arc::new(Lambda {
                                    params: vec![Param {
                                        name: param_name,
                                        origin: SymbolOrigin::User,
                                        hint: None,
                                        pos,
                                    }],
                                    body,
                                    ret_hint: None,
                                    pos,
                                })),
                                pos,
                            ));
                        }
                    }
                    if name.as_ref() != "partial" {
                        if let Some(free) = &mut self.free_symbols {
                            free.insert(name.to_string());
                        }
                    }
                }
                Ok(node_expr(
                    Kind::Var(Arc::clone(name), item.node.origin),
                    pos,
                ))
            }
            SyntaxKind::Key(raw) => {
                let field = keyword_name(raw, pos)?;
                let param_name: Arc<str> = Arc::from("$rec");
                let body = node_expr(
                    Kind::GetField(
                        node_expr(Kind::Var(Arc::clone(&param_name), SymbolOrigin::User), pos),
                        field,
                    ),
                    pos,
                );
                Ok(node_expr(
                    Kind::Lambda(Arc::new(Lambda {
                        params: vec![Param {
                            name: param_name,
                            origin: SymbolOrigin::User,
                            hint: None,
                            pos,
                        }],
                        body,
                        ret_hint: None,
                        pos,
                    })),
                    pos,
                ))
            }
            SyntaxKind::Vector(nodes) => {
                let children = self.items(nodes)?;
                if children.len() < 2 {
                    return Err(Diagnostic::new("a tuple needs at least 2 elements", pos));
                }
                let mut elems = Vec::with_capacity(children.len());
                for child in children {
                    elems.push(self.expr(&child)?);
                }
                Ok(node_expr(Kind::Tuple(elems), pos))
            }
            SyntaxKind::List(children) => self.list_form(children, pos),
            SyntaxKind::Quote(inner) => self.expr(&Item {
                node: inner,
                hint: None,
                quoted: true,
            }),
            SyntaxKind::Unsupported => Err(Diagnostic::new("this literal is not supported", pos)),
        }
    }

    fn plain(&mut self, node: &Syntax) -> Res<E> {
        self.expr(&Item {
            node,
            hint: None,
            quoted: false,
        })
    }

    fn map_or_record(&mut self, entries: &[(Syntax, Syntax)], pos: Pos) -> Res<E> {
        if entries.is_empty() {
            return Ok(node_expr(Kind::Map(Vec::new()), pos));
        }
        let any_key = entries
            .iter()
            .any(|(k, _)| matches!(k.kind, SyntaxKind::Key(_)));
        let all_keys = entries
            .iter()
            .all(|(k, _)| matches!(k.kind, SyntaxKind::Key(_)));
        if any_key && !all_keys {
            return Err(Diagnostic::new(
                "cannot mix `:keyword` and non-keyword keys in a map/record literal",
                pos,
            ));
        }
        if all_keys {
            let mut seen = BTreeSet::new();
            let mut fields = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                let SyntaxKind::Key(raw) = &k.kind else {
                    unreachable!();
                };
                let field = keyword_name(raw, k.pos)?;
                if !seen.insert(Arc::clone(&field)) {
                    return Err(Diagnostic::new(
                        format!("duplicate record field `:{field}`"),
                        k.pos,
                    ));
                }
                fields.push((field, self.plain(v)?));
            }
            return Ok(node_expr(Kind::Record(fields), pos));
        }
        let mut pairs = Vec::with_capacity(entries.len());
        for (k, v) in entries {
            pairs.push((self.plain(k)?, self.plain(v)?));
        }
        Ok(node_expr(Kind::Map(pairs), pos))
    }

    fn record_assoc_form(&mut self, rest: &[Item], pos: Pos) -> Res<Option<E>> {
        if rest.len() < 2 {
            return Ok(None);
        }
        let kv = &rest[1..];
        let any_kw = kv.iter().step_by(2).any(|item| {
            matches!(&item.node.kind, SyntaxKind::Key(_)) && !item.quoted && item.hint.is_none()
        });
        if !any_kw {
            return Ok(None);
        }
        if !kv.len().is_multiple_of(2) {
            return Err(Diagnostic::new(
                "assoc expects a record followed by one or more :field value pairs",
                pos,
            ));
        }
        let mut seen = BTreeSet::new();
        let mut updates = Vec::with_capacity(kv.len() / 2);
        for [k, v] in kv.as_chunks::<2>().0 {
            forbid_hint(k)?;
            let SyntaxKind::Key(raw) = &k.node.kind else {
                return Err(Diagnostic::new(
                    "cannot mix `:keyword` and non-keyword keys in assoc",
                    k.node.pos,
                ));
            };
            if k.quoted {
                return Err(Diagnostic::new(
                    "cannot mix `:keyword` and non-keyword keys in assoc",
                    k.node.pos,
                ));
            }
            let field = keyword_name(raw, k.node.pos)?;
            if !seen.insert(Arc::clone(&field)) {
                return Err(Diagnostic::new(
                    format!("duplicate field `:{field}` in assoc"),
                    k.node.pos,
                ));
            }
            updates.push((field, self.expr(v)?));
        }
        Ok(Some(node_expr(
            Kind::SetFields(self.expr(&rest[0])?, updates),
            pos,
        )))
    }

    fn record_update_form(&mut self, rest: &[Item], pos: Pos) -> Res<Option<E>> {
        if rest.len() < 2 {
            return Ok(None);
        }
        let key_item = &rest[1];
        let SyntaxKind::Key(raw) = &key_item.node.kind else {
            return Ok(None);
        };
        if key_item.quoted || key_item.hint.is_some() {
            return Ok(None);
        }
        if rest.len() != 3 {
            return Err(Diagnostic::new(
                format!(
                    "update expects 3 arguments (record, :field, fn), found {}",
                    rest.len()
                ),
                pos,
            ));
        }
        let field = keyword_name(raw, key_item.node.pos)?;
        Ok(Some(node_expr(
            Kind::UpdateField(self.expr(&rest[0])?, field, self.expr(&rest[2])?),
            pos,
        )))
    }

    fn list_form(&mut self, children: &[Syntax], pos: Pos) -> Res<E> {
        if let Some(literal) = syntax_literal_form(children, pos)? {
            return Ok(literal);
        }
        let items = self.items(children)?;
        let Some(first) = items.first() else {
            return Err(Diagnostic::new("an empty form is not a call", pos));
        };
        let rest = &items[1..];
        if let (SyntaxKind::Key(raw), false, None) = (&first.node.kind, first.quoted, &first.hint) {
            let field = keyword_name(raw, first.node.pos)?;
            let [target] = rest else {
                return Err(Diagnostic::new(
                    format!(
                        "field access `:{field}` expects 1 argument, found {}",
                        rest.len()
                    ),
                    pos,
                ));
            };
            return Ok(node_expr(Kind::GetField(self.expr(target)?, field), pos));
        }
        if let (SyntaxKind::Symbol(head), false, None) =
            (&first.node.kind, first.quoted, &first.hint)
        {
            match head.as_ref() {
                "fn" => return Ok(node_expr(Kind::Lambda(self.lambda(pos, rest)?), pos)),
                "let" => return self.let_form(rest, pos),
                "loop" => return self.loop_form(rest, pos),
                "recur" => return self.recur_form(rest, pos),
                "if" => return self.if_form(rest, pos),
                "cond" => return self.cond_form(rest, pos),
                "match" => return self.match_form(rest, pos),
                "fail" => return self.fail_form(rest, pos),
                "recover" => return self.recover_form(rest, pos),
                "finally" => return self.finally_form(rest, pos),
                "?" => return self.try_form(rest, pos),
                "assoc" if !self.is_bound_for("assoc", first.node.origin) => {
                    if let Some(res) = self.record_assoc_form(rest, pos)? {
                        return Ok(res);
                    }
                }
                "update" if !self.is_bound_for("update", first.node.origin) => {
                    if let Some(res) = self.record_update_form(rest, pos)? {
                        return Ok(res);
                    }
                }
                "defn" | "defn-" | "def" => {
                    return Err(Diagnostic::new(
                        format!(
                            "`{head}` is not part of the language: declare a function with `(fn [params] body)`"
                        ),
                        first.node.pos,
                    ));
                }
                "defsig" => {
                    return Err(Diagnostic::new(
                        "`defsig` is only allowed at the top level of a module",
                        first.node.pos,
                    ));
                }
                "and" => return self.logic_form(rest, pos, true),
                "or" => return self.logic_form(rest, pos, false),
                _ => {
                    if first.node.origin != SymbolOrigin::Prelude
                        && !self.is_bound_for(head, first.node.origin)
                    {
                        match lookup_enum_variant(head, self.aliases) {
                            EnumLookup::NotEnum => {}
                            EnumLookup::UnknownVariant { enum_name, tag } => {
                                return Err(Diagnostic::new(
                                    format!("unknown variant `{enum_name}/{tag}`"),
                                    first.node.pos,
                                ));
                            }
                            EnumLookup::Found {
                                enum_name,
                                tag,
                                has_payload: false,
                                ..
                            } => {
                                return Err(Diagnostic::new(
                                    format!(
                                        "unit variant `{enum_name}/{tag}` takes no arguments; write `{enum_name}/{tag}` without parentheses"
                                    ),
                                    pos,
                                ));
                            }
                            EnumLookup::Found {
                                enum_name,
                                tag,
                                variants,
                                has_payload: true,
                            } => {
                                let [arg] = rest else {
                                    return Err(Diagnostic::new(
                                        format!(
                                            "variant `{enum_name}/{tag}` expects 1 payload argument, found {}",
                                            rest.len()
                                        ),
                                        pos,
                                    ));
                                };
                                let payload = self.expr(arg)?;
                                return Ok(node_expr(
                                    Kind::Variant {
                                        enum_name,
                                        tag,
                                        variants,
                                        payload: Some(payload),
                                    },
                                    pos,
                                ));
                            }
                        }
                    }
                }
            }
        }
        let mut calls = Vec::with_capacity(items.len());
        for item in &items {
            calls.push(self.expr(item)?);
        }
        Ok(node_expr(Kind::Call(calls), pos))
    }

    fn lambda(&mut self, pos: Pos, rest: &[Item]) -> Res<Arc<Lambda>> {
        let [params_item, body_item] = rest else {
            return Err(Diagnostic::new(
                "fn takes a parameter vector and exactly one body form",
                pos,
            ));
        };
        let SyntaxKind::Vector(param_nodes) = &params_item.node.kind else {
            return Err(Diagnostic::new(
                "fn needs a parameter vector like [a b]",
                params_item.node.pos,
            ));
        };
        if params_item.quoted {
            return Err(Diagnostic::new(
                "the parameter vector cannot be quoted",
                params_item.node.pos,
            ));
        }
        if let Some((h, hpos)) = &params_item.hint {
            if h.contains_open_record() {
                return Err(Diagnostic::new(
                    "return type hint cannot contain `(open ...)`",
                    *hpos,
                ));
            }
        }
        let mut params = Vec::new();
        let mut desugared_binds = Vec::new();
        for (idx, p) in self.items(param_nodes)?.into_iter().enumerate() {
            let ppos = p.node.pos;
            if p.quoted {
                return Err(Diagnostic::new("a parameter cannot be quoted", ppos));
            }
            match &p.node.kind {
                SyntaxKind::Symbol(name) if !name.contains('/') => {
                    params.push(Param {
                        name: Arc::clone(name),
                        origin: p.node.origin,
                        hint: p.hint.map(|(h, _)| h),
                        pos: ppos,
                    });
                }
                SyntaxKind::Symbol(_)
                | SyntaxKind::Map(_)
                | SyntaxKind::Vector(_)
                | SyntaxKind::List(_) => {
                    let pat = self.pattern(&Item {
                        node: p.node,
                        hint: None,
                        quoted: false,
                    })?;
                    if !pat.is_irrefutable() {
                        return Err(Diagnostic::new(
                            "parameter pattern must be irrefutable (_, a name, a tuple, or a record)",
                            pat.pos,
                        ));
                    }
                    let synth: Arc<str> = Arc::from(format!("$param_{idx}"));
                    params.push(Param {
                        name: Arc::clone(&synth),
                        origin: SymbolOrigin::User,
                        hint: p.hint.map(|(h, _)| h),
                        pos: ppos,
                    });
                    desugared_binds
                        .push((pat, node_expr(Kind::Var(synth, SymbolOrigin::User), ppos)));
                }
                _ => {
                    return Err(Diagnostic::new(
                        "a parameter must be a plain name or an irrefutable pattern",
                        ppos,
                    ));
                }
            }
        }
        forbid_hint(body_item)?;
        let mark = self.locals.len();
        let body = params
            .iter()
            .try_for_each(|p| self.bind(&p.name, p.origin, p.pos))
            .and_then(|()| {
                desugared_binds
                    .iter()
                    .try_for_each(|(pat, _)| self.bind_pat(pat))
            })
            .and_then(|()| self.expr(body_item));
        self.locals.truncate(mark);
        let body = body?;
        let body = if desugared_binds.is_empty() {
            body
        } else {
            node_expr(Kind::Let(desugared_binds, body), pos)
        };
        Ok(Arc::new(Lambda {
            params,
            body,
            ret_hint: params_item.hint.as_ref().map(|(h, _)| h.clone()),
            pos,
        }))
    }

    fn let_form(&mut self, rest: &[Item], pos: Pos) -> Res<E> {
        let [bindings, body] = rest else {
            return Err(Diagnostic::new(
                "let takes a binding vector and exactly one body form",
                pos,
            ));
        };
        let SyntaxKind::Vector(nodes) = &bindings.node.kind else {
            return Err(Diagnostic::new(
                "let needs a binding vector like [a 1]",
                bindings.node.pos,
            ));
        };
        let pairs = self.items(nodes)?;
        if !pairs.len().is_multiple_of(2) {
            return Err(Diagnostic::new(
                "let bindings come in name and value pairs",
                bindings.node.pos,
            ));
        }
        let mark = self.locals.len();
        let mut binds = Vec::new();
        for pair in pairs.chunks(2) {
            let name = match self.pattern(&pair[0]) {
                Ok(p) => p,
                Err(e) => {
                    self.locals.truncate(mark);
                    return Err(e);
                }
            };
            if !name.is_irrefutable() {
                self.locals.truncate(mark);
                return Err(Diagnostic::new(
                    "let binding must be an irrefutable pattern (_, a name, a tuple, or a record)",
                    name.pos,
                ));
            }
            let val = match self.expr(&pair[1]) {
                Ok(v) => v,
                Err(e) => {
                    self.locals.truncate(mark);
                    return Err(e);
                }
            };
            if let Err(e) = self.bind_pat(&name) {
                self.locals.truncate(mark);
                return Err(e);
            }
            binds.push((name, val));
        }
        let body_expr = self.expr(body);
        self.locals.truncate(mark);
        Ok(node_expr(Kind::Let(binds, body_expr?), pos))
    }

    fn loop_form(&mut self, rest: &[Item], pos: Pos) -> Res<E> {
        let [bindings, body] = rest else {
            return Err(Diagnostic::new(
                "loop takes a binding vector and exactly one body form",
                pos,
            ));
        };
        forbid_hint(bindings)?;
        if bindings.quoted {
            return Err(Diagnostic::new(
                "the loop binding vector cannot be quoted",
                bindings.node.pos,
            ));
        }
        let SyntaxKind::Vector(nodes) = &bindings.node.kind else {
            return Err(Diagnostic::new(
                "loop needs a binding vector like [i 0]",
                bindings.node.pos,
            ));
        };
        let pairs = self.items(nodes)?;
        if !pairs.len().is_multiple_of(2) {
            return Err(Diagnostic::new(
                "loop bindings come in pattern and value pairs",
                bindings.node.pos,
            ));
        }
        let mark = self.locals.len();
        let mut binds = Vec::with_capacity(pairs.len() / 2);
        for pair in pairs.chunks(2) {
            let pat = match self.pattern(&pair[0]) {
                Ok(p) => p,
                Err(e) => {
                    self.locals.truncate(mark);
                    return Err(e);
                }
            };
            if !pat.is_irrefutable() {
                self.locals.truncate(mark);
                return Err(Diagnostic::new(
                    "loop binding must be an irrefutable pattern (_, a name, a tuple, or a record)",
                    pat.pos,
                ));
            }
            let val = match self.expr(&pair[1]) {
                Ok(v) => v,
                Err(e) => {
                    self.locals.truncate(mark);
                    return Err(e);
                }
            };
            if let Err(e) = self.bind_pat(&pat) {
                self.locals.truncate(mark);
                return Err(e);
            }
            binds.push((pat, val));
        }
        let body_expr = self.expr(body);
        self.locals.truncate(mark);
        Ok(node_expr(Kind::Loop(binds, body_expr?), pos))
    }

    fn recur_form(&mut self, rest: &[Item], pos: Pos) -> Res<E> {
        let mut args = Vec::with_capacity(rest.len());
        for item in rest {
            args.push(self.expr(item)?);
        }
        Ok(node_expr(Kind::Recur(args), pos))
    }

    fn if_form(&mut self, rest: &[Item], pos: Pos) -> Res<E> {
        let [c, t, f] = rest else {
            return Err(Diagnostic::new(
                "if takes a test, a then branch and an else branch",
                pos,
            ));
        };
        Ok(node_expr(
            Kind::If(self.expr(c)?, self.expr(t)?, self.expr(f)?),
            pos,
        ))
    }

    fn cond_form(&mut self, rest: &[Item], pos: Pos) -> Res<E> {
        if rest.is_empty() || !rest.len().is_multiple_of(2) {
            return Err(Diagnostic::new(
                "cond takes test and result pairs ending in `:else`",
                pos,
            ));
        }
        let mut pairs: Vec<&[Item]> = rest.chunks(2).collect();
        let Some(last) = pairs.pop() else {
            return Err(Diagnostic::new("cond needs a final `:else` clause", pos));
        };
        if !is_else(&last[0]) {
            return Err(Diagnostic::new(
                "cond needs a final `:else` clause",
                last[0].node.pos,
            ));
        }
        let default = self.expr(&last[1])?;
        if pairs.is_empty() {
            return Ok(default);
        }
        let mut clauses = Vec::with_capacity(pairs.len());
        for pair in &pairs {
            clauses.push((self.expr(&pair[0])?, self.expr(&pair[1])?));
        }
        let first_test = clauses[0].0.pos;
        Ok(node_expr(Kind::Cond(clauses, default), first_test))
    }

    fn match_form(&mut self, rest: &[Item], pos: Pos) -> Res<E> {
        let Some((scrutinee, arms)) = rest.split_first() else {
            return Err(Diagnostic::new("match needs a value to match on", pos));
        };
        if arms.is_empty() || !arms.len().is_multiple_of(2) {
            return Err(Diagnostic::new(
                "match takes a value, then pattern and result pairs",
                pos,
            ));
        }
        let scrut_expr = self.expr(scrutinee)?;
        let mut cases = Vec::new();
        for pair in arms.chunks(2) {
            let pat = self.pattern(&pair[0])?;
            let mark = self.locals.len();
            let body = self.bind_pat(&pat).and_then(|()| self.expr(&pair[1]));
            self.locals.truncate(mark);
            cases.push((pat, body?));
        }
        Ok(node_expr(Kind::Match(scrut_expr, cases), pos))
    }

    fn fail_form(&mut self, rest: &[Item], pos: Pos) -> Res<E> {
        let [arg] = rest else {
            return Err(Diagnostic::new(
                format!("fail expects 1 argument, found {}", rest.len()),
                pos,
            ));
        };
        Ok(node_expr(Kind::Fail(self.expr(arg)?), pos))
    }

    fn recover_form(&mut self, rest: &[Item], pos: Pos) -> Res<E> {
        let Some((expr, arms)) = rest.split_first() else {
            return Err(Diagnostic::new("recover needs a body expression", pos));
        };
        if arms.is_empty() || !arms.len().is_multiple_of(2) {
            return Err(Diagnostic::new(
                "recover takes an expression, then pattern and result pairs",
                pos,
            ));
        }
        let body_expr = self.expr(expr)?;
        let mut cases = Vec::new();
        for pair in arms.chunks(2) {
            let pat = self.pattern(&pair[0])?;
            let mark = self.locals.len();
            let handler = self.bind_pat(&pat).and_then(|()| self.expr(&pair[1]));
            self.locals.truncate(mark);
            cases.push((pat, handler?));
        }
        Ok(node_expr(Kind::Recover(body_expr, cases), pos))
    }

    fn finally_form(&mut self, rest: &[Item], pos: Pos) -> Res<E> {
        let [expr, cleanup] = rest else {
            return Err(Diagnostic::new(
                format!("finally expects 2 arguments, found {}", rest.len()),
                pos,
            ));
        };
        Ok(node_expr(
            Kind::Finally(self.expr(expr)?, self.expr(cleanup)?),
            pos,
        ))
    }

    fn try_form(&mut self, rest: &[Item], pos: Pos) -> Res<E> {
        let [arg] = rest else {
            return Err(Diagnostic::new(
                format!("? expects 1 argument, found {}", rest.len()),
                pos,
            ));
        };
        Ok(node_expr(Kind::Try(self.expr(arg)?), pos))
    }

    fn logic_form(&mut self, rest: &[Item], pos: Pos, is_and: bool) -> Res<E> {
        let Some((last, init)) = rest.split_last() else {
            return Err(Diagnostic::new("and and or need at least one operand", pos));
        };
        let truth = |b: bool, at: Pos| node_expr(Kind::Bool(b), at);
        let lpos = last.node.pos;
        let default = node_expr(
            Kind::If(self.expr(last)?, truth(true, lpos), truth(false, lpos)),
            lpos,
        );
        if init.is_empty() {
            return Ok(default);
        }
        let mut clauses = Vec::with_capacity(init.len());
        for item in init {
            let test = self.expr(item)?;
            let tpos = test.pos;
            clauses.push(if is_and {
                let failed = node_expr(Kind::If(test, truth(false, tpos), truth(true, tpos)), tpos);
                (failed, truth(false, tpos))
            } else {
                (test, truth(true, tpos))
            });
        }
        let first_test = clauses[0].0.pos;
        Ok(node_expr(Kind::Cond(clauses, default), first_test))
    }
}

fn pattern(item: &Item, aliases: &TypeAliases, permissive: bool) -> Res<Pat> {
    forbid_hint(item)?;
    let pos = item.node.pos;
    let kind = if item.quoted {
        match &item.node.kind {
            SyntaxKind::List(children) if children.is_empty() => PatKind::EmptyList,
            _ => return Err(Diagnostic::new("only '() can be quoted in a pattern", pos)),
        }
    } else {
        match &item.node.kind {
            SyntaxKind::Symbol(name) if name.as_ref() == "_" => PatKind::Wild,
            SyntaxKind::Symbol(name) if name.contains('/') => {
                match lookup_enum_variant(name, aliases) {
                    EnumLookup::Found {
                        enum_name,
                        tag,
                        variants,
                        has_payload: false,
                    } => PatKind::Variant {
                        enum_name,
                        tag,
                        variants,
                        payload: None,
                    },
                    EnumLookup::Found {
                        enum_name,
                        tag,
                        has_payload: true,
                        ..
                    } => {
                        return Err(Diagnostic::new(
                            format!(
                                "variant pattern `{enum_name}/{tag}` requires a payload pattern: `({enum_name}/{tag} pat)`"
                            ),
                            pos,
                        ));
                    }
                    EnumLookup::UnknownVariant { enum_name, tag } => {
                        return Err(Diagnostic::new(
                            format!("unknown variant `{enum_name}/{tag}` in pattern"),
                            pos,
                        ));
                    }
                    EnumLookup::NotEnum if permissive => PatKind::Wild,
                    EnumLookup::NotEnum => {
                        return Err(Diagnostic::new(
                            format!("unknown variant `{name}` in pattern"),
                            pos,
                        ));
                    }
                }
            }
            SyntaxKind::Symbol(name) => PatKind::Var(Arc::clone(name), item.node.origin),
            SyntaxKind::Int(n) => PatKind::Int(*n),
            SyntaxKind::Bool(b) => PatKind::Bool(*b),
            SyntaxKind::Char(c) => PatKind::Char(*c),
            SyntaxKind::Str(s) => PatKind::Text(Arc::clone(s)),
            SyntaxKind::Unit => PatKind::Unit,
            SyntaxKind::Nil => PatKind::Nil,
            SyntaxKind::Vector(nodes) => {
                let children = items_with_mode(nodes, aliases, permissive)?;
                if children.len() < 2 {
                    return Err(Diagnostic::new(
                        "a tuple pattern needs at least 2 elements",
                        pos,
                    ));
                }
                let mut pats = Vec::with_capacity(children.len());
                for child in children {
                    pats.push(pattern(&child, aliases, permissive)?);
                }
                PatKind::Tuple(pats)
            }
            SyntaxKind::List(children) => list_pattern(children, pos, aliases, permissive)?,
            SyntaxKind::Map(entries) => record_pattern(entries, pos, aliases, permissive)?,
            _ => return Err(Diagnostic::new("this is not a pattern", pos)),
        }
    };
    Ok(Pat { kind, pos })
}

fn plain_item(node: &Syntax) -> Item<'_> {
    match &node.kind {
        SyntaxKind::Quote(inner) => Item {
            node: inner,
            hint: None,
            quoted: true,
        },
        _ => Item {
            node,
            hint: None,
            quoted: false,
        },
    }
}

fn record_pattern(
    entries: &[(Syntax, Syntax)],
    pos: Pos,
    aliases: &TypeAliases,
    permissive: bool,
) -> Res<PatKind> {
    if entries.is_empty() {
        return Err(Diagnostic::new("a record pattern cannot be empty", pos));
    }
    let mut seen_keys = BTreeSet::new();
    let mut fields = Vec::with_capacity(entries.len());
    for (k, v) in entries {
        let SyntaxKind::Key(raw) = &k.kind else {
            return Err(Diagnostic::new(
                "record pattern keys must be `:keyword` literals",
                k.pos,
            ));
        };
        let key = keyword_name(raw, k.pos)?;
        if key.as_ref() == "keys" {
            expand_keys_shorthand(v, &mut seen_keys, &mut fields, aliases, permissive)?;
        } else {
            if !seen_keys.insert(Arc::clone(&key)) {
                return Err(Diagnostic::new(
                    format!("duplicate field `:{key}` in record pattern"),
                    k.pos,
                ));
            }
            let sub = pattern(&plain_item(v), aliases, permissive)?;
            fields.push((key, sub));
        }
    }
    let mut seen_vars = BTreeSet::new();
    for (_, sub) in &fields {
        check_unique_pat_vars(sub, &mut seen_vars)?;
    }
    Ok(PatKind::Record(fields))
}

fn expand_keys_shorthand(
    node: &Syntax,
    seen_keys: &mut BTreeSet<Arc<str>>,
    fields: &mut Vec<(Arc<str>, Pat)>,
    aliases: &TypeAliases,
    permissive: bool,
) -> Res<()> {
    let SyntaxKind::Vector(nodes) = &node.kind else {
        return Err(Diagnostic::new(
            "`:keys` expects a vector of field names like `{:keys [name age]}`",
            node.pos,
        ));
    };
    let key_items = items_with_mode(nodes, aliases, permissive)?;
    if key_items.is_empty() {
        return Err(Diagnostic::new("`:keys` vector cannot be empty", node.pos));
    }
    for ki in key_items {
        forbid_hint(&ki)?;
        if ki.quoted {
            return Err(Diagnostic::new(
                "`:keys` entries cannot be quoted",
                ki.node.pos,
            ));
        }
        let SyntaxKind::Symbol(sym) = &ki.node.kind else {
            return Err(Diagnostic::new(
                "`:keys` entries must be plain variable names",
                ki.node.pos,
            ));
        };
        if sym.as_ref() == "_" {
            return Err(Diagnostic::new(
                "`:keys` entries must be plain variable names, not `_`",
                ki.node.pos,
            ));
        }
        if !seen_keys.insert(Arc::clone(sym)) {
            return Err(Diagnostic::new(
                format!("duplicate field `:{sym}` in record pattern"),
                ki.node.pos,
            ));
        }
        fields.push((
            Arc::clone(sym),
            Pat {
                kind: PatKind::Var(Arc::clone(sym), ki.node.origin),
                pos: ki.node.pos,
            },
        ));
    }
    Ok(())
}

fn check_unique_pat_vars(pat: &Pat, seen: &mut BTreeSet<Arc<str>>) -> Res<()> {
    match &pat.kind {
        PatKind::Var(name, _) => {
            if !seen.insert(Arc::clone(name)) {
                return Err(Diagnostic::new(
                    format!("duplicate variable `{name}` in pattern"),
                    pat.pos,
                ));
            }
        }
        PatKind::Cons(a, b) => {
            check_unique_pat_vars(a, seen)?;
            check_unique_pat_vars(b, seen)?;
        }
        PatKind::Some(inner) => check_unique_pat_vars(inner, seen)?,
        PatKind::Tuple(pats) => {
            for p in pats {
                check_unique_pat_vars(p, seen)?;
            }
        }
        PatKind::Record(fields) => {
            for (_, p) in fields {
                check_unique_pat_vars(p, seen)?;
            }
        }
        PatKind::Variant {
            payload: Some(inner),
            ..
        } => check_unique_pat_vars(inner, seen)?,
        _ => {}
    }
    Ok(())
}

fn list_pattern(
    children: &[Syntax],
    pos: Pos,
    aliases: &TypeAliases,
    permissive: bool,
) -> Res<PatKind> {
    let items = items_with_mode(children, aliases, permissive)?;
    if let Some(head) = items.first() {
        if let (SyntaxKind::Symbol(sym), false, None) = (&head.node.kind, head.quoted, &head.hint) {
            if sym.contains('/') {
                return match lookup_enum_variant(sym, aliases) {
                    EnumLookup::Found {
                        enum_name,
                        tag,
                        variants,
                        has_payload: true,
                    } => {
                        let [_, sub] = items.as_slice() else {
                            return Err(Diagnostic::new(
                                format!(
                                    "variant pattern `{enum_name}/{tag}` expects 1 payload pattern, found {}",
                                    items.len() - 1
                                ),
                                pos,
                            ));
                        };
                        Ok(PatKind::Variant {
                            enum_name,
                            tag,
                            variants,
                            payload: Some(Box::new(pattern(sub, aliases, permissive)?)),
                        })
                    }
                    EnumLookup::Found {
                        enum_name,
                        tag,
                        has_payload: false,
                        ..
                    } => Err(Diagnostic::new(
                        format!(
                            "unit variant pattern `{enum_name}/{tag}` takes no payload; write `{enum_name}/{tag}` without parentheses"
                        ),
                        pos,
                    )),
                    EnumLookup::UnknownVariant { enum_name, tag } => Err(Diagnostic::new(
                        format!("unknown variant `{enum_name}/{tag}` in pattern"),
                        head.node.pos,
                    )),
                    EnumLookup::NotEnum if permissive => {
                        let [_, sub] = items.as_slice() else {
                            return Err(Diagnostic::new(
                                format!(
                                    "variant pattern `{sym}` expects 1 payload pattern, found {}",
                                    items.len() - 1
                                ),
                                pos,
                            ));
                        };
                        Ok(pattern(sub, aliases, permissive)?.kind)
                    }
                    EnumLookup::NotEnum => Err(Diagnostic::new(
                        format!("unknown variant `{sym}` in pattern"),
                        head.node.pos,
                    )),
                };
            }
        }
    }
    match items.as_slice() {
        [head, a, b] if matches!(&head.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "cons") => {
            Ok(PatKind::Cons(
                Box::new(pattern(a, aliases, permissive)?),
                Box::new(pattern(b, aliases, permissive)?),
            ))
        }
        [head, inner] if matches!(&head.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "some") => {
            Ok(PatKind::Some(Box::new(pattern(inner, aliases, permissive)?)))
        }
        _ => Err(Diagnostic::new(
            "unknown pattern; use _, a name, a literal, nil, (some p), '(), (cons head tail), or Enum/Variant",
            pos,
        )),
    }
}

fn is_else(item: &Item) -> bool {
    matches!(&item.node.kind, SyntaxKind::Key(k) if matches!(k.as_ref(), "else" | ":else"))
        && !item.quoted
}
