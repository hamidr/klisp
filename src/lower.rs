use crate::ast::Pos;
use crate::diag::Diagnostic;
#[cfg(any(feature = "modules", feature = "include"))]
use crate::ir::resolve_type_defs_on_arena;
#[cfg(feature = "modules")]
use crate::ir::DefSigIr;
use crate::ir::{
    hint_is_key, resolve_hint_into_arena, AliasMeta, EnumId, ExprId, ExprNode, HintId, HintNode,
    IrArena, LambdaId, LambdaNode, MatchArm, ParamNode, PatId, PatNode, ResolvedAlias,
    ResolvedTypes, SigEffectRowId, SigEffectRowNode, StrId, TypeDefEntry, WithHandler,
};
use crate::syntax::{format_syntax, SymbolOrigin, Syntax, SyntaxKind};
use crate::types::TypeArena;
use crate::value::{Key, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

type Res<T> = Result<T, Diagnostic>;

#[derive(Copy, Clone)]
struct Item<'a> {
    node: &'a Syntax,
    hint: Option<(HintId, Pos)>,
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

pub(crate) struct TypeAliases {
    ir: IrArena,
    #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
    type_arena: TypeArena,
    resolved: ResolvedTypes,
}

impl Default for TypeAliases {
    fn default() -> Self {
        Self::new()
    }
}

fn seed_builtin_type_aliases(ir: &mut IrArena) {
    let pos = Pos::default();
    let expected_key = ir.intern_str("expected");
    let found_key = ir.intern_str("found");
    let path_key = ir.intern_str("path");
    let text_hint = ir.push_hint(HintNode::Text, pos);
    let list_text_hint = ir.push_hint(HintNode::List(text_hint), pos);
    let (start, len) = ir.push_hint_field_slice(&[
        (expected_key, text_hint),
        (found_key, text_hint),
        (path_key, list_text_hint),
    ]);
    let rec_hint = ir.push_hint(HintNode::Record { start, len }, pos);
    let name_id = ir.intern_str("DecodeError");
    ir.type_defs.insert(
        name_id,
        TypeDefEntry::Alias {
            rhs: rec_hint,
            private: false,
            pos,
            source: String::new(),
        },
    );
}

impl TypeAliases {
    pub(crate) fn new() -> Self {
        let mut ir = IrArena::new();
        seed_builtin_type_aliases(&mut ir);
        let mut type_arena = TypeArena::new();
        let expected_name = type_arena.intern_name("expected");
        let found_name = type_arena.intern_name("found");
        let path_name = type_arena.intern_name("path");
        let list_text = type_arena.intern_list(crate::types::TypeId::TEXT);
        let decode_err_ty = type_arena.intern_record_sorted(
            &[
                (expected_name, crate::types::TypeId::TEXT),
                (found_name, crate::types::TypeId::TEXT),
                (path_name, list_text),
            ],
            None,
        );
        let mut resolved = ResolvedTypes::new();
        let decode_err_id = ir.intern_str("DecodeError");
        resolved.aliases.insert(
            decode_err_id,
            AliasMeta {
                resolved: ResolvedAlias::Closed(decode_err_ty),
                has_open: false,
                first_forbidden: None,
                is_concrete_boundary: true,
                is_key_type: false,
                is_ord_type: false,
            },
        );
        Self {
            ir,
            type_arena,
            resolved,
        }
    }

    pub(crate) fn with_opaque_types(opaque_types: &[crate::OpaqueTypeSpec]) -> Self {
        let mut out = Self::new();
        for spec in opaque_types {
            let str_id = out.ir.intern_str(spec.name());
            out.ir.type_defs.insert(
                str_id,
                TypeDefEntry::Opaque {
                    key: spec.is_key(),
                    ord: spec.is_ord(),
                },
            );
            let name_id = out.type_arena.intern_name(spec.name());
            let ty = out.type_arena.intern_opaque(name_id);
            out.resolved.aliases.insert(
                str_id,
                AliasMeta {
                    resolved: ResolvedAlias::Closed(ty),
                    has_open: false,
                    first_forbidden: None,
                    is_concrete_boundary: true,
                    is_key_type: spec.is_key(),
                    is_ord_type: spec.is_ord(),
                },
            );
        }
        out
    }

    pub(crate) fn opaque_key_flag(&self, name: &str) -> Option<bool> {
        let id = self.ir.lookup_str(name)?;
        match self.ir.type_defs.get(&id)? {
            TypeDefEntry::Opaque { key, .. } | TypeDefEntry::ScriptOpaque { key, .. } => Some(*key),
            _ => None,
        }
    }

    pub(crate) fn opaque_is_key(&self, name: &str) -> bool {
        self.opaque_key_flag(name).unwrap_or(false)
    }

    pub(crate) fn opaque_is_ord(&self, name: &str) -> bool {
        self.ir.lookup_str(name).is_some_and(|id| {
            matches!(
                self.ir.type_defs.get(&id),
                Some(
                    TypeDefEntry::Opaque { ord: true, .. }
                        | TypeDefEntry::ScriptOpaque { ord: true, .. }
                )
            )
        })
    }

    pub(crate) fn enum_is_key(&self, name: &str) -> bool {
        self.ir.lookup_str(name).is_some_and(|id| {
            matches!(
                self.ir.type_defs.get(&id),
                Some(TypeDefEntry::Enum { key: true, .. })
            )
        })
    }

    pub(crate) fn enum_is_ord(&self, name: &str) -> bool {
        self.ir.lookup_str(name).is_some_and(|id| {
            matches!(
                self.ir.type_defs.get(&id),
                Some(TypeDefEntry::Enum { ord: true, .. })
            )
        })
    }

    pub(crate) fn is_script_opaque(&self, name: &str) -> bool {
        self.ir.lookup_str(name).is_some_and(|id| {
            matches!(
                self.ir.type_defs.get(&id),
                Some(TypeDefEntry::ScriptOpaque { .. })
            )
        })
    }

    pub(crate) fn script_opaque_inner_type(&self, name: &str) -> Option<crate::types::TypeId> {
        let id = self.ir.lookup_str(name)?;
        self.resolved.script_opaque_inner(id)
    }

    pub(crate) fn check_type_visible(&self, name: &str, current_source: &str, pos: Pos) -> Res<()> {
        if current_source.is_empty() {
            return Ok(());
        }
        let Some(id) = self.ir.lookup_str(name) else {
            return Ok(());
        };
        let private_src = match self.ir.type_defs.get(&id) {
            Some(TypeDefEntry::Alias {
                private: true,
                source,
                ..
            })
            | Some(TypeDefEntry::Enum {
                private: true,
                source,
                ..
            }) if !source.is_empty() && source.as_str() != current_source => Some(source.as_str()),
            _ => None,
        };
        if let Some(def_src) = private_src {
            return Err(Diagnostic::new(
                format!("type `{name}` is private to `{def_src}`"),
                pos,
            ));
        }
        Ok(())
    }

    pub(crate) fn ir(&self) -> &IrArena {
        &self.ir
    }

    pub(crate) fn type_arena(&self) -> &TypeArena {
        &self.type_arena
    }

    pub(crate) fn resolved(&self) -> &ResolvedTypes {
        &self.resolved
    }

    pub(crate) fn contains_name(&self, name: &str) -> bool {
        self.ir
            .lookup_str(name)
            .is_some_and(|id| self.ir.type_defs.contains_key(&id))
    }

    pub(crate) fn alias_has_open(&self, name: &str) -> bool {
        self.ir
            .lookup_str(name)
            .is_some_and(|id| self.resolved.alias_has_open(id))
    }

    pub(crate) fn alias_is_concrete_boundary(&self, name: &str) -> bool {
        self.ir
            .lookup_str(name)
            .is_some_and(|id| self.resolved.alias_is_concrete_boundary(id))
    }

    #[cfg(test)]
    pub(crate) fn insert_test_enum(&mut self, name: &str, variants: &[(&str, Option<HintNode>)]) {
        let pos = Pos { line: 1, col: 1 };
        let name_id = self.ir.intern_str(name);
        let mut var_list = Vec::with_capacity(variants.len());
        for &(tag, payload) in variants {
            let tag_id = self.ir.intern_str(tag);
            let payload_id = payload.map(|node| self.ir.push_hint(node, pos));
            var_list.push((tag_id, payload_id, pos));
        }
        let enum_id = self.ir.push_enum(name_id, &var_list);
        self.ir.type_defs.insert(
            name_id,
            TypeDefEntry::Enum {
                enum_id,
                private: false,
                key: false,
                ord: false,
                pos,
                source: String::new(),
            },
        );
    }
}

pub(crate) struct LoweredForm {
    pub(crate) ir: IrArena,
    pub(crate) root: LambdaId,
    pub(crate) free_symbols: BTreeSet<String>,
    pub(crate) meta: BTreeMap<String, Value>,
}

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
            )
            .with_kind(crate::diag::DiagnosticKind::ReservedName));
        }
        if let Some(prefix) = crate::syntax::reserved_core_prefix(name) {
            return Err(Diagnostic::new(
                format!(
                    "`{name}` uses the reserved `{prefix}` prefix and cannot be defined or bound"
                ),
                pos,
            )
            .with_kind(crate::diag::DiagnosticKind::ReservedName));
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
    "with",
    "?",
    "and",
    "or",
    "hmap",
    "tuple",
    "decode",
    "encode",
    "syntax/text",
    "syntax/line",
    "syntax/meta",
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
    "defsyntax",
];

pub(crate) const BUILTIN_TYPE_NAMES: &[&str] = &[
    "int",
    "float",
    "text",
    "bool",
    "char",
    "unit",
    "bytes",
    "dyn",
    "option",
    "result",
    "list",
    "tuple",
    "map",
    "set",
    "io",
    "pipe",
    "open",
    "_",
    "DecodeError",
];

const NO_FN: &str = "expected a function declaration such as (fn [params] body)";

fn keyword_name(raw: &str, pos: Pos) -> Res<Arc<str>> {
    let name = raw.strip_prefix(':').unwrap_or(raw);
    if name.is_empty() {
        return Err(Diagnostic::new("record field name cannot be empty", pos));
    }
    Ok(Arc::from(name))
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

fn is_else(item: &Item) -> bool {
    matches!(&item.node.kind, SyntaxKind::Key(k) if matches!(k.as_ref(), "else" | ":else"))
        && !item.quoted
}

fn is_when(item: &Item) -> bool {
    matches!(&item.node.kind, SyntaxKind::Key(k) if matches!(k.as_ref(), "when" | ":when"))
        && !item.quoted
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

#[derive(Copy, Clone)]
enum HintMode<'a> {
    Resolved {
        aliases: &'a TypeAliases,
        source: &'a str,
        permissive: bool,
    },
    #[cfg(any(feature = "modules", feature = "include"))]
    Unresolved,
}

enum HintTask<'a> {
    VisitType(&'a Syntax),
    VisitEffect(&'a Syntax),
    CheckMapKey(Pos),
    CheckSetKey(Pos),
    CheckFnRet(Pos),
    CheckFailItem {
        item_pos: Pos,
        ty_pos: Pos,
    },
    BuildOption(Pos),
    BuildResult(Pos),
    BuildList(Pos),
    BuildSet(Pos),
    BuildMap(Pos),
    BuildTuple {
        pos: Pos,
        len: usize,
    },
    BuildRecord {
        pos: Pos,
        open: bool,
        keys: Vec<StrId>,
    },
    BuildFn {
        pos: Pos,
        args_len: usize,
        has_eff: bool,
    },
    BuildEffectRow {
        io_untagged: bool,
        io_caps: Vec<(StrId, Pos)>,
        fails_len: usize,
        tail: Option<StrId>,
    },
    BuildPipe(Pos),
}

fn parse_effect_var(name: &Arc<str>, pos: Pos, mode: HintMode<'_>) -> Res<Arc<str>> {
    if name.as_ref() == "io" {
        return Err(Diagnostic::new(
            "`io` is an effect name, not a row variable; write `! #{io}`",
            pos,
        ));
    }
    let is_alias = match mode {
        HintMode::Resolved { aliases, .. } => aliases.contains_name(name.as_ref()),
        #[cfg(any(feature = "modules", feature = "include"))]
        HintMode::Unresolved => false,
    };
    if matches!(
        name.as_ref(),
        "int"
            | "float"
            | "text"
            | "bool"
            | "char"
            | "unit"
            | "bytes"
            | "dyn"
            | "_"
            | "option"
            | "result"
            | "list"
            | "map"
            | "set"
            | "pipe"
            | "open"
            | "fn"
            | "fail"
            | "|"
    ) || is_alias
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

fn lower_symbol_hint(name: &str, pos: Pos, ir: &mut IrArena, mode: HintMode<'_>) -> Res<HintId> {
    match name {
        "int" => return Ok(ir.push_hint(HintNode::Int, pos)),
        "float" => return Ok(ir.push_hint(HintNode::Float, pos)),
        "text" => return Ok(ir.push_hint(HintNode::Text, pos)),
        "bool" => return Ok(ir.push_hint(HintNode::Bool, pos)),
        "char" => return Ok(ir.push_hint(HintNode::Char, pos)),
        "unit" => return Ok(ir.push_hint(HintNode::Unit, pos)),
        "bytes" => return Ok(ir.push_hint(HintNode::Bytes, pos)),
        "dyn" => return Ok(ir.push_hint(HintNode::Dyn, pos)),
        "_" => {
            if matches!(
                mode,
                HintMode::Resolved {
                    permissive: true,
                    ..
                }
            ) {
                return Ok(ir.push_hint(HintNode::Unit, pos));
            }
            return Err(Diagnostic::new(
                "`_` is not allowed in type expression",
                pos,
            ));
        }
        "option" | "result" | "list" | "map" | "set" | "pipe" | "open" | "fn" => {
            return Err(Diagnostic::new(
                format!("`{name}` is a type constructor and requires arguments"),
                pos,
            ));
        }
        _ => {}
    }
    match mode {
        HintMode::Resolved {
            aliases,
            source,
            permissive,
        } => {
            if aliases.contains_name(name) {
                if !permissive {
                    aliases.check_type_visible(name, source, pos)?;
                }
                let s = ir.intern_str(name);
                Ok(ir.push_hint(HintNode::Alias(s), pos))
            } else if !name.contains('/')
                && name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            {
                let s = ir.intern_str(name);
                Ok(ir.push_hint(HintNode::Var(s), pos))
            } else if permissive {
                Ok(ir.push_hint(HintNode::Unit, pos))
            } else {
                Err(Diagnostic::new(format!("unknown type `{name}`"), pos))
            }
        }
        #[cfg(any(feature = "modules", feature = "include"))]
        HintMode::Unresolved => {
            let s = ir.intern_str(name);
            Ok(ir.push_hint(HintNode::Alias(s), pos))
        }
    }
}

fn lower_hint_with_mode(root: &Syntax, ir: &mut IrArena, mode: HintMode<'_>) -> Res<HintId> {
    let mut fail_arena = TypeArena::new();
    let mut none = crate::budget::CompileBudgetGuard::new(None);
    lower_hint_with_budget(root, ir, mode, &mut fail_arena, &mut none)
}

fn lower_hint_with_budget(
    root: &Syntax,
    ir: &mut IrArena,
    mode: HintMode<'_>,
    fail_arena: &mut TypeArena,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<HintId> {
    let mut stack: Vec<HintTask<'_>> = vec![HintTask::VisitType(root)];
    let mut vals: Vec<HintId> = Vec::new();
    let mut eff_vals: Vec<SigEffectRowId> = Vec::new();
    let mut fail_sets: Vec<Vec<crate::types::TypeId>> = Vec::new();
    run_hint_tasks(
        &mut stack,
        &mut vals,
        &mut eff_vals,
        &mut fail_sets,
        ir,
        mode,
        fail_arena,
        budget,
    )?;
    Ok(vals.pop().expect("hint result"))
}

#[cfg(feature = "modules")]
fn lower_effect_row_with_budget(
    root: &Syntax,
    ir: &mut IrArena,
    mode: HintMode<'_>,
    fail_arena: &mut TypeArena,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<SigEffectRowId> {
    let mut stack: Vec<HintTask<'_>> = vec![HintTask::VisitEffect(root)];
    let mut vals: Vec<HintId> = Vec::new();
    let mut eff_vals: Vec<SigEffectRowId> = Vec::new();
    let mut fail_sets: Vec<Vec<crate::types::TypeId>> = Vec::new();
    run_hint_tasks(
        &mut stack,
        &mut vals,
        &mut eff_vals,
        &mut fail_sets,
        ir,
        mode,
        fail_arena,
        budget,
    )?;
    Ok(eff_vals.pop().expect("effect row result"))
}

#[allow(clippy::too_many_arguments)]
fn run_hint_tasks<'a>(
    stack: &mut Vec<HintTask<'a>>,
    vals: &mut Vec<HintId>,
    eff_vals: &mut Vec<SigEffectRowId>,
    fail_sets: &mut Vec<Vec<crate::types::TypeId>>,
    ir: &mut IrArena,
    mode: HintMode<'_>,
    fail_arena: &mut TypeArena,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<()> {
    let mut closed_memo: BTreeMap<StrId, crate::types::TypeId> = BTreeMap::new();
    let mut dummy_var = 0u32;

    while let Some(task) = stack.pop() {
        ir.charge_budget(budget).map_err(|_| {
            Diagnostic::new("declaration exceeds compile memory budget", Pos::default())
        })?;
        match task {
            HintTask::VisitType(node) => match &node.kind {
                SyntaxKind::Symbol(name) => {
                    vals.push(lower_symbol_hint(name, node.pos, ir, mode)?);
                }
                SyntaxKind::Unit => {
                    vals.push(ir.push_hint(HintNode::Unit, node.pos));
                }
                SyntaxKind::Map(entries) => {
                    push_record_hint_tasks(entries, node.pos, false, ir, stack)?;
                }
                SyntaxKind::Vector(_) => {
                    return Err(Diagnostic::new(
                        "tuple types use `(tuple T1 T2 ...)`, not `[T1 T2]`; list types use `(list T)`",
                        node.pos,
                    ));
                }
                SyntaxKind::List(elems) => {
                    push_list_hint_tasks(elems, node.pos, ir, stack)?;
                }
                _ => {
                    return Err(Diagnostic::new(
                        "invalid type expression; expected a scalar, type variable, container, tuple, record, or `(fn [A...] R)`",
                        node.pos,
                    ));
                }
            },
            HintTask::VisitEffect(node) => match &node.kind {
                SyntaxKind::Symbol(name) => {
                    let tail = parse_effect_var(name, node.pos, mode)?;
                    let tail_id = ir.intern_arc_str(tail);
                    let eff_id = ir.push_sig_effect(SigEffectRowNode {
                        io_untagged: false,
                        io_caps_start: 0,
                        io_caps_len: 0,
                        fails_start: 0,
                        fails_len: 0,
                        tail: Some(tail_id),
                    });
                    eff_vals.push(eff_id);
                }
                SyntaxKind::Set(elems) => {
                    let mut io_untagged = false;
                    let mut io_caps: Vec<(StrId, Pos)> = Vec::new();
                    let mut tail: Option<StrId> = None;
                    let mut fail_nodes: Vec<(Pos, &'a Syntax)> = Vec::new();
                    let mut i = 0;
                    while i < elems.len() {
                        let elem = &elems[i];
                        if matches!(&elem.kind, SyntaxKind::Symbol(s) if s.as_ref() == "|") {
                            if i + 2 != elems.len() {
                                return Err(Diagnostic::new(
                                    "`|` in effect row must be followed by a single row variable",
                                    elem.pos,
                                ));
                            }
                            let var_node = &elems[i + 1];
                            let SyntaxKind::Symbol(var_name) = &var_node.kind else {
                                return Err(Diagnostic::new(
                                    "`|` in effect row must be followed by a lowercase row variable symbol",
                                    var_node.pos,
                                ));
                            };
                            let t = parse_effect_var(var_name, var_node.pos, mode)?;
                            tail = Some(ir.intern_arc_str(t));
                            break;
                        }
                        match &elem.kind {
                            SyntaxKind::Symbol(s) if s.as_ref() == "io" => {
                                if io_untagged {
                                    return Err(Diagnostic::new(
                                        "duplicate `io` effect in effect row",
                                        elem.pos,
                                    ));
                                }
                                io_untagged = true;
                            }
                            SyntaxKind::Symbol(s) if s.as_ref() == "fail" => {
                                return Err(Diagnostic::new(
                                    "expected `(fail T)`, not bare `fail`, in effect row",
                                    elem.pos,
                                ));
                            }
                            SyntaxKind::Symbol(s) => {
                                if !crate::io::is_valid_io_capability_name(s) {
                                    return Err(Diagnostic::new(
                                        format!("invalid IO capability `{s}` in effect row"),
                                        elem.pos,
                                    ));
                                }
                                let cap_id = ir.intern_arc_str(Arc::clone(s));
                                if io_caps.iter().any(|&(id, _)| id == cap_id) {
                                    return Err(Diagnostic::new(
                                        format!("duplicate `{s}` effect in effect row"),
                                        elem.pos,
                                    ));
                                }
                                io_caps.push((cap_id, elem.pos));
                            }
                            SyntaxKind::List(list_elems) => {
                                let [head, ty_node] = list_elems.as_slice() else {
                                    return Err(Diagnostic::new(
                                        "effect item must be `io`, an IO capability, or `(fail T)`",
                                        elem.pos,
                                    ));
                                };
                                if !matches!(&head.kind, SyntaxKind::Symbol(s) if s.as_ref() == "fail")
                                {
                                    return Err(Diagnostic::new(
                                        "effect item must be `io`, an IO capability, or `(fail T)`",
                                        head.pos,
                                    ));
                                }
                                fail_nodes.push((elem.pos, ty_node));
                            }
                            _ => {
                                return Err(Diagnostic::new(
                                    "expected `io`, an IO capability, `(fail T)`, or `| e` in effect row",
                                    elem.pos,
                                ));
                            }
                        }
                        i += 1;
                    }
                    fail_sets.push(Vec::new());
                    stack.push(HintTask::BuildEffectRow {
                        io_untagged,
                        io_caps,
                        fails_len: fail_nodes.len(),
                        tail,
                    });
                    for (item_pos, ty_node) in fail_nodes.into_iter().rev() {
                        stack.push(HintTask::CheckFailItem {
                            item_pos,
                            ty_pos: ty_node.pos,
                        });
                        stack.push(HintTask::VisitType(ty_node));
                    }
                }
                _ => {
                    return Err(Diagnostic::new(
                        "effect row must be a set literal `#{...}` or a lowercase row variable",
                        node.pos,
                    ));
                }
            },
            HintTask::CheckMapKey(k_pos) => {
                let k_id = *vals.last().expect("map key hint");
                match mode {
                    HintMode::Resolved {
                        aliases,
                        permissive,
                        ..
                    } => {
                        if !permissive && !hint_is_key(ir, k_id, aliases.ir(), aliases.resolved()) {
                            return Err(Diagnostic::new(
                                "map key type must be int, bool, or text",
                                k_pos,
                            ));
                        }
                    }
                    #[cfg(any(feature = "modules", feature = "include"))]
                    HintMode::Unresolved => {}
                }
            }
            HintTask::CheckSetKey(k_pos) => {
                let k_id = *vals.last().expect("set key hint");
                match mode {
                    HintMode::Resolved {
                        aliases,
                        permissive,
                        ..
                    } => {
                        if !permissive && !hint_is_key(ir, k_id, aliases.ir(), aliases.resolved()) {
                            return Err(Diagnostic::new(
                                "set element type must be int, bool, or text",
                                k_pos,
                            ));
                        }
                    }
                    #[cfg(any(feature = "modules", feature = "include"))]
                    HintMode::Unresolved => {}
                }
            }
            HintTask::CheckFnRet(ret_pos) => {
                let ret = *vals.last().expect("fn ret hint");
                match mode {
                    HintMode::Resolved {
                        aliases,
                        permissive,
                        ..
                    } => {
                        if !permissive
                            && ir.hint_contains_open_record(ret, |n| aliases.alias_has_open(n))
                        {
                            return Err(Diagnostic::new(
                                "function return type cannot contain `(open ...)`",
                                ret_pos,
                            ));
                        }
                    }
                    #[cfg(any(feature = "modules", feature = "include"))]
                    HintMode::Unresolved => {}
                }
            }
            HintTask::CheckFailItem { item_pos, ty_pos } => {
                let ty_id = *vals.last().expect("fail hint type");
                match mode {
                    HintMode::Resolved {
                        aliases,
                        permissive,
                        ..
                    } if !permissive => {
                        if !ir.hint_is_concrete_boundary(ty_id, |n| {
                            aliases.alias_is_concrete_boundary(n)
                        }) {
                            return Err(Diagnostic::new(
                                "`(fail T)` in effect row requires a concrete boundary type",
                                ty_pos,
                            ));
                        }
                        let resolved_ty = resolve_hint_into_arena(
                            ir,
                            aliases.ir(),
                            aliases.resolved(),
                            ty_id,
                            fail_arena,
                            &mut closed_memo,
                            &mut || {
                                let v = dummy_var;
                                dummy_var += 1;
                                v
                            },
                            budget,
                        )?;
                        let current_fails = fail_sets.last_mut().expect("fail set");
                        if current_fails.contains(&resolved_ty) {
                            return Err(Diagnostic::new(
                                "duplicate `fail` effect in effect row",
                                item_pos,
                            ));
                        }
                        current_fails.push(resolved_ty);
                    }
                    _ => {}
                }
            }
            HintTask::BuildOption(pos) => {
                let inner = vals.pop().expect("option inner");
                vals.push(ir.push_hint(HintNode::Option(inner), pos));
            }
            HintTask::BuildResult(pos) => {
                let err = vals.pop().expect("result err");
                let ok = vals.pop().expect("result ok");
                vals.push(ir.push_hint(HintNode::Result(ok, err), pos));
            }
            HintTask::BuildList(pos) => {
                let inner = vals.pop().expect("list inner");
                vals.push(ir.push_hint(HintNode::List(inner), pos));
            }
            HintTask::BuildSet(pos) => {
                let k = vals.pop().expect("set inner");
                vals.push(ir.push_hint(HintNode::Set(k), pos));
            }
            HintTask::BuildMap(pos) => {
                let v = vals.pop().expect("map val");
                let k = vals.pop().expect("map key");
                vals.push(ir.push_hint(HintNode::Map(k, v), pos));
            }
            HintTask::BuildTuple { pos, len } => {
                let start = vals.len() - len;
                let elems: Vec<HintId> = vals.drain(start..).collect();
                let (p_start, p_len) = ir.push_hint_slice(&elems);
                vals.push(ir.push_hint(
                    HintNode::Tuple {
                        start: p_start,
                        len: p_len,
                    },
                    pos,
                ));
            }
            HintTask::BuildRecord { pos, open, keys } => {
                let n = keys.len();
                let start = vals.len() - n;
                let field_vals: Vec<HintId> = vals.drain(start..).collect();
                let mut pairs: Vec<(StrId, HintId)> = keys.into_iter().zip(field_vals).collect();
                crate::ir::heapsort_by(&mut pairs, |a, b| ir.str(a.0).cmp(ir.str(b.0)));
                let (p_start, p_len) = ir.push_hint_field_slice(&pairs);
                let node = if open {
                    HintNode::OpenRecord {
                        start: p_start,
                        len: p_len,
                    }
                } else {
                    HintNode::Record {
                        start: p_start,
                        len: p_len,
                    }
                };
                vals.push(ir.push_hint(node, pos));
            }
            HintTask::BuildFn {
                pos,
                args_len,
                has_eff,
            } => {
                let eff = if has_eff {
                    eff_vals.pop().expect("fn hint eff")
                } else {
                    ir.push_sig_effect(SigEffectRowNode {
                        io_untagged: false,
                        io_caps_start: 0,
                        io_caps_len: 0,
                        fails_start: 0,
                        fails_len: 0,
                        tail: None,
                    })
                };
                let ret = vals.pop().expect("fn hint ret");
                let start = vals.len() - args_len;
                let args: Vec<HintId> = vals.drain(start..).collect();
                let (as_start, as_len) = ir.push_hint_slice(&args);
                vals.push(ir.push_hint(
                    HintNode::Fn {
                        args_start: as_start,
                        args_len: as_len,
                        ret,
                        eff,
                    },
                    pos,
                ));
            }
            HintTask::BuildEffectRow {
                io_untagged,
                mut io_caps,
                fails_len,
                tail,
            } => {
                fail_sets.pop();
                let start = vals.len() - fails_len;
                let fails: Vec<HintId> = vals.drain(start..).collect();
                let (fs, fl) = ir.push_hint_slice(&fails);
                if io_caps.len() > 1 {
                    crate::ir::heapsort_by(&mut io_caps, |a, b| ir.str(a.0).cmp(ir.str(b.0)));
                }
                let (cs, cl) = ir.push_sig_io_cap_slice(&io_caps);
                let eff_id = ir.push_sig_effect(SigEffectRowNode {
                    io_untagged,
                    io_caps_start: cs,
                    io_caps_len: cl,
                    fails_start: fs,
                    fails_len: fl,
                    tail,
                });
                eff_vals.push(eff_id);
            }
            HintTask::BuildPipe(pos) => {
                let inner = vals.pop().expect("pipe inner");
                vals.push(ir.push_hint(HintNode::Pipe(inner), pos));
            }
        }
    }
    Ok(())
}

fn push_record_hint_tasks<'a>(
    entries: &'a [(Syntax, Syntax)],
    pos: Pos,
    open: bool,
    ir: &mut IrArena,
    stack: &mut Vec<HintTask<'a>>,
) -> Res<()> {
    let mut seen: BTreeSet<StrId> = BTreeSet::new();
    let mut keys = Vec::with_capacity(entries.len());
    for (k, _) in entries {
        let SyntaxKind::Key(raw) = &k.kind else {
            return Err(Diagnostic::new(
                "record type keys must be `:keyword` labels",
                k.pos,
            ));
        };
        let field = keyword_name(raw, k.pos)?;
        let field_id = ir.intern_arc_str(field);
        if !seen.insert(field_id) {
            return Err(Diagnostic::new(
                format!("duplicate field `:{}` in record type", ir.str(field_id)),
                k.pos,
            ));
        }
        keys.push(field_id);
    }
    stack.push(HintTask::BuildRecord { pos, open, keys });
    for (_, v) in entries.iter().rev() {
        stack.push(HintTask::VisitType(v));
    }
    Ok(())
}

fn push_list_hint_tasks<'a>(
    elems: &'a [Syntax],
    pos: Pos,
    ir: &mut IrArena,
    stack: &mut Vec<HintTask<'a>>,
) -> Res<()> {
    let Some(first) = elems.first() else {
        return Err(Diagnostic::new("type cannot be an empty list", pos));
    };
    let SyntaxKind::Symbol(head) = &first.kind else {
        return Err(Diagnostic::new(
            "compound type must start with a type constructor",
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
            stack.push(HintTask::BuildOption(pos));
            stack.push(HintTask::VisitType(inner));
            Ok(())
        }
        "result" => {
            let [_, ok_node, err_node] = elems else {
                return Err(Diagnostic::new(
                    "`result` expects 2 arguments: (result T E)",
                    pos,
                ));
            };
            stack.push(HintTask::BuildResult(pos));
            stack.push(HintTask::VisitType(err_node));
            stack.push(HintTask::VisitType(ok_node));
            Ok(())
        }
        "list" => {
            let [_, inner] = elems else {
                return Err(Diagnostic::new("`list` expects 1 argument: (list T)", pos));
            };
            stack.push(HintTask::BuildList(pos));
            stack.push(HintTask::VisitType(inner));
            Ok(())
        }
        "tuple" => {
            let tuple_elems = &elems[1..];
            if tuple_elems.len() < 2 {
                return Err(Diagnostic::new(
                    "tuple type must have at least 2 elements: `(tuple T1 T2 ...)`",
                    pos,
                ));
            }
            stack.push(HintTask::BuildTuple {
                pos,
                len: tuple_elems.len(),
            });
            for elem in tuple_elems.iter().rev() {
                stack.push(HintTask::VisitType(elem));
            }
            Ok(())
        }
        "map" => {
            let [_, k_node, v_node] = elems else {
                return Err(Diagnostic::new("`map` expects 2 arguments: (map K V)", pos));
            };
            stack.push(HintTask::BuildMap(pos));
            stack.push(HintTask::VisitType(v_node));
            stack.push(HintTask::CheckMapKey(k_node.pos));
            stack.push(HintTask::VisitType(k_node));
            Ok(())
        }
        "set" => {
            let [_, k_node] = elems else {
                return Err(Diagnostic::new("`set` expects 1 argument: (set K)", pos));
            };
            stack.push(HintTask::BuildSet(pos));
            stack.push(HintTask::CheckSetKey(k_node.pos));
            stack.push(HintTask::VisitType(k_node));
            Ok(())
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
            push_record_hint_tasks(entries, rec_node.pos, true, ir, stack)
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
                        "`fn` type effect clause expects `! #{...}` or `! e`"
                    } else {
                        "`fn` type expects `(fn [A...] R)` or `(fn [A...] R ! E)`"
                    };
                    return Err(Diagnostic::new(msg, pos));
                }
            };
            let SyntaxKind::Vector(param_nodes) = &params_node.kind else {
                return Err(Diagnostic::new(
                    "`fn` parameter types must be a vector `[A...]`",
                    params_node.pos,
                ));
            };
            if let Some((bang_node, _)) = eff_clause {
                if !matches!(&bang_node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "!") {
                    return Err(Diagnostic::new(
                        "`fn` type effect clause must start with `!`",
                        bang_node.pos,
                    ));
                }
            }
            stack.push(HintTask::BuildFn {
                pos,
                args_len: param_nodes.len(),
                has_eff: eff_clause.is_some(),
            });
            if let Some((_, eff_node)) = eff_clause {
                stack.push(HintTask::VisitEffect(eff_node));
            }
            stack.push(HintTask::CheckFnRet(ret_node.pos));
            stack.push(HintTask::VisitType(ret_node));
            for pnode in param_nodes.iter().rev() {
                stack.push(HintTask::VisitType(pnode));
            }
            Ok(())
        }
        "pipe" => {
            let [_, inner] = elems else {
                return Err(Diagnostic::new("`pipe` expects 1 argument: (pipe T)", pos));
            };
            stack.push(HintTask::BuildPipe(pos));
            stack.push(HintTask::VisitType(inner));
            Ok(())
        }
        other => Err(Diagnostic::new(
            format!("unknown compound type `({other} ...)`"),
            first.pos,
        )),
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn lower_hint_to_ir(
    node: &Syntax,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    permissive: bool,
) -> Res<HintId> {
    lower_hint_with_mode(
        node,
        ir,
        HintMode::Resolved {
            aliases,
            source: "",
            permissive,
        },
    )
}

fn items_with_mode<'a>(
    nodes: &'a [Syntax],
    ir: &mut IrArena,
    aliases: &TypeAliases,
    source: &str,
    permissive: bool,
) -> Res<Vec<Item<'a>>> {
    let mode = HintMode::Resolved {
        aliases,
        source,
        permissive,
    };
    let mut out = Vec::with_capacity(nodes.len());
    let mut hint: Option<(HintId, Pos)> = None;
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
                        let parsed = lower_hint_with_mode(&nodes[idx], ir, mode)?;
                        idx += 1;
                        hint = Some((parsed, pos));
                        continue;
                    }
                    return Err(Diagnostic::new("a type hint has nothing to attach to", pos));
                }
                let parsed = lower_symbol_hint(name, pos, ir, mode)?;
                hint = Some((parsed, pos));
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

#[cfg(any(feature = "modules", feature = "include"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DefMetaKind {
    #[cfg(feature = "modules")]
    Def,
    Deftype,
    Defdata,
}

#[cfg(any(feature = "modules", feature = "include"))]
impl DefMetaKind {
    fn form_name(self) -> &'static str {
        match self {
            #[cfg(feature = "modules")]
            Self::Def => "def",
            Self::Deftype => "deftype",
            Self::Defdata => "defdata",
        }
    }
}

#[cfg(any(feature = "modules", feature = "include"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DefMetaFlags {
    private: bool,
    opaque: bool,
    key: bool,
    ord: bool,
}

#[cfg(any(feature = "modules", feature = "include"))]
fn apply_def_meta_tag(
    flags: &mut DefMetaFlags,
    tag: &str,
    pos: Pos,
    kind: DefMetaKind,
    first_key_or_ord: &mut Option<(&'static str, Pos)>,
    opaque_pos: &mut Option<Pos>,
) -> Res<()> {
    let form = kind.form_name();
    let slot = match tag {
        "private" => &mut flags.private,
        "opaque" => match kind {
            #[cfg(feature = "modules")]
            DefMetaKind::Def => {
                return Err(Diagnostic::new(
                    "metadata tag `^:opaque` is not allowed on `def`/`defn`; only `^:private` is supported",
                    pos,
                ));
            }
            DefMetaKind::Defdata => {
                return Err(Diagnostic::new(
                    "metadata tag `^:opaque` is not allowed on `defdata`; wrap a `^:private` `defdata` in `(deftype ^:opaque ...)` instead",
                    pos,
                ));
            }
            DefMetaKind::Deftype => {
                opaque_pos.get_or_insert(pos);
                &mut flags.opaque
            }
        },
        "key" => match kind {
            #[cfg(feature = "modules")]
            DefMetaKind::Def => {
                return Err(Diagnostic::new(
                    "metadata tag `^:key` is not allowed on `def`/`defn`; only `^:private` is supported",
                    pos,
                ));
            }
            DefMetaKind::Deftype | DefMetaKind::Defdata => {
                first_key_or_ord.get_or_insert(("key", pos));
                &mut flags.key
            }
        },
        "ord" => match kind {
            #[cfg(feature = "modules")]
            DefMetaKind::Def => {
                return Err(Diagnostic::new(
                    "metadata tag `^:ord` is not allowed on `def`/`defn`; only `^:private` is supported",
                    pos,
                ));
            }
            DefMetaKind::Deftype | DefMetaKind::Defdata => {
                first_key_or_ord.get_or_insert(("ord", pos));
                &mut flags.ord
            }
        },
        _ => {
            return Err(Diagnostic::new(
                format!("unknown metadata tag `^:{tag}` on `{form}`"),
                pos,
            ));
        }
    };
    if *slot {
        return Err(Diagnostic::new(
            format!("duplicate metadata tag `^:{tag}` on `{form}`"),
            pos,
        ));
    }
    *slot = true;
    Ok(())
}

#[cfg(any(feature = "modules", feature = "include"))]
fn parse_def_meta_tags(rest: &[Syntax], kind: DefMetaKind) -> Res<(DefMetaFlags, usize)> {
    let mut flags = DefMetaFlags::default();
    let mut first_key_or_ord: Option<(&'static str, Pos)> = None;
    let mut opaque_pos: Option<Pos> = None;
    let mut idx = 0usize;
    while idx < rest.len() {
        let node = &rest[idx];
        let SyntaxKind::Symbol(s) = &node.kind else {
            break;
        };
        let Some(after_caret) = s.strip_prefix('^') else {
            break;
        };
        let Some(tag) = after_caret.strip_prefix(':') else {
            return Err(Diagnostic::new(
                format!(
                    "misplaced type hint on `{}` name; expected a metadata tag like `^:private`",
                    kind.form_name()
                ),
                node.pos,
            ));
        };
        apply_def_meta_tag(
            &mut flags,
            tag,
            node.pos,
            kind,
            &mut first_key_or_ord,
            &mut opaque_pos,
        )?;
        idx += 1;
    }
    if kind == DefMetaKind::Deftype {
        if flags.private && flags.opaque {
            return Err(Diagnostic::new(
                "cannot combine `^:private` and `^:opaque` on `deftype`",
                opaque_pos.unwrap_or_default(),
            ));
        }
        if !flags.opaque {
            if let Some((tag, pos)) = first_key_or_ord {
                return Err(Diagnostic::new(
                    format!("metadata tag `^:{tag}` on `deftype` requires `^:opaque`"),
                    pos,
                ));
            }
        }
    }
    Ok((flags, idx))
}

#[cfg(any(feature = "modules", feature = "include"))]
fn parse_deftype_to_ir(node: &Syntax, ir: &mut IrArena) -> Res<(StrId, Pos, DefMetaFlags, HintId)> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(deftype Name TypeExpr)` form",
            node.pos,
        ));
    };
    if children.is_empty() {
        return Err(Diagnostic::new(
            "deftype takes a name and a type expression: (deftype Name TypeExpr)",
            node.pos,
        ));
    }
    let (flags, consumed) = parse_def_meta_tags(&children[1..], DefMetaKind::Deftype)?;
    let empty = TypeAliases::new();
    let parsed = items_with_mode(&children[1 + consumed..], ir, &empty, "", false)?;
    let [name_item, rhs_item] = parsed.as_slice() else {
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
    let name: StrId = match &name_item.node.kind {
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
            ir.intern_arc_str(Arc::clone(sym))
        }
        _ => {
            return Err(Diagnostic::new(
                "deftype name must be a plain symbol",
                name_item.node.pos,
            ));
        }
    };
    let rhs = lower_hint_with_mode(rhs_item.node, ir, HintMode::Unresolved)?;
    Ok((name, name_item.node.pos, flags, rhs))
}

#[cfg(any(feature = "modules", feature = "include"))]
fn parse_defdata_to_ir(node: &Syntax, ir: &mut IrArena) -> Res<(StrId, Pos, DefMetaFlags, EnumId)> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(defdata Name Variant...)` form",
            node.pos,
        ));
    };
    if children.is_empty() {
        return Err(Diagnostic::new(
            "defdata takes a name and at least one variant: (defdata Name Variant...)",
            node.pos,
        ));
    }
    let (flags, consumed) = parse_def_meta_tags(&children[1..], DefMetaKind::Defdata)?;
    let empty = TypeAliases::new();
    let parsed = items_with_mode(&children[1 + consumed..], ir, &empty, "", false)?;
    if parsed.is_empty() {
        return Err(Diagnostic::new(
            "defdata takes a name and at least one variant: (defdata Name Variant...)",
            node.pos,
        ));
    }
    let name_item = &parsed[0];
    forbid_hint(name_item)?;
    if name_item.quoted {
        return Err(Diagnostic::new(
            "defdata arguments cannot be quoted",
            name_item.node.pos,
        ));
    }
    let name_arc: Arc<str> = match &name_item.node.kind {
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
    let variant_items = &parsed[1..];
    if variant_items.is_empty() {
        return Err(Diagnostic::new(
            format!("defdata `{name_arc}` must declare at least one variant"),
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
                        format!("invalid variant tag `{tag}` in defdata `{name_arc}`"),
                        v_item.node.pos,
                    ));
                }
                if !seen_tags.insert(Arc::clone(tag)) {
                    return Err(Diagnostic::new(
                        format!("duplicate variant `{tag}` in defdata `{name_arc}`"),
                        v_item.node.pos,
                    ));
                }
                let tag_id = ir.intern_arc_str(Arc::clone(tag));
                variants.push((tag_id, None, v_item.node.pos));
            }
            SyntaxKind::List(v_children) => {
                let v_parts = items_with_mode(v_children, ir, &empty, "", false)?;
                let [tag_item, payload_item] = v_parts.as_slice() else {
                    return Err(Diagnostic::new(
                        format!(
                            "payload variant in defdata `{name_arc}` must have the form `(Tag TypeExpr)`"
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
                        format!("invalid variant tag `{tag}` in defdata `{name_arc}`"),
                        tag_item.node.pos,
                    ));
                }
                if !seen_tags.insert(Arc::clone(tag)) {
                    return Err(Diagnostic::new(
                        format!("duplicate variant `{tag}` in defdata `{name_arc}`"),
                        tag_item.node.pos,
                    ));
                }
                let tag_id = ir.intern_arc_str(Arc::clone(tag));
                let payload_hint =
                    lower_hint_with_mode(payload_item.node, ir, HintMode::Unresolved)?;
                variants.push((tag_id, Some(payload_hint), payload_item.node.pos));
            }
            _ => {
                return Err(Diagnostic::new(
                    "defdata variant must be a symbol `Tag` or `(Tag TypeExpr)`",
                    v_item.node.pos,
                ));
            }
        }
    }
    let name_id = ir.intern_arc_str(name_arc);
    let enum_id = ir.push_enum(name_id, &variants);
    Ok((name_id, name_item.node.pos, flags, enum_id))
}

#[cfg(all(test, any(feature = "modules", feature = "include")))]
pub(crate) fn resolve_type_aliases(
    defs: &[(String, Syntax)],
    reserved: &BTreeSet<String>,
) -> Res<TypeAliases> {
    let mut none = crate::budget::CompileBudgetGuard::new(None);
    resolve_type_aliases_in(
        defs,
        reserved,
        &[],
        false,
        crate::types::DEFAULT_MAX_TYPE_NODES,
        &mut none,
    )
}

#[cfg(any(feature = "modules", feature = "include"))]
pub(crate) fn resolve_type_aliases_with_limit(
    defs: &[(String, Syntax)],
    reserved: &BTreeSet<String>,
    opaque_types: &[crate::OpaqueTypeSpec],
    max_nodes: usize,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<TypeAliases> {
    resolve_type_aliases_in(defs, reserved, opaque_types, false, max_nodes, budget)
}

#[cfg(any(feature = "modules", feature = "include"))]
pub(crate) fn resolve_type_aliases_permissive_with_limit(
    defs: &[(String, Syntax)],
    max_nodes: usize,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<TypeAliases> {
    resolve_type_aliases_in(defs, &BTreeSet::new(), &[], true, max_nodes, budget)
}

#[cfg(any(feature = "modules", feature = "include"))]
fn resolve_type_aliases_in(
    defs: &[(String, Syntax)],
    reserved: &BTreeSet<String>,
    opaque_types: &[crate::OpaqueTypeSpec],
    permissive: bool,
    max_nodes: usize,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<TypeAliases> {
    if defs.is_empty() {
        return Ok(TypeAliases::with_opaque_types(opaque_types));
    }
    let mut ir = IrArena::new();
    let mut owners: BTreeMap<StrId, String> = BTreeMap::new();
    for (src_name, form) in defs {
        let reservation = Reservation::new(reserved, src_name);
        let (name_id, name_pos, entry) = if form.is_defdata() {
            let (name_id, name_pos, flags, enum_id) =
                parse_defdata_to_ir(form, &mut ir).map_err(|d| d.with_source_if_none(src_name))?;
            let enum_name = ir.str_arc(name_id);
            let tags: Vec<Arc<str>> = ir
                .enum_variants(enum_id)
                .iter()
                .map(|&(t, _, _)| ir.str_arc(t))
                .collect();
            for tag in tags {
                reservation
                    .check(&format!("{enum_name}/{tag}"), name_pos)
                    .map_err(|d| d.with_source_if_none(src_name))?;
            }
            (
                name_id,
                name_pos,
                TypeDefEntry::Enum {
                    enum_id,
                    private: flags.private,
                    key: flags.key,
                    ord: flags.ord,
                    pos: name_pos,
                    source: src_name.clone(),
                },
            )
        } else {
            let (name_id, name_pos, flags, rhs) =
                parse_deftype_to_ir(form, &mut ir).map_err(|d| d.with_source_if_none(src_name))?;
            let entry = if flags.opaque {
                TypeDefEntry::ScriptOpaque {
                    underlying: rhs,
                    key: flags.key,
                    ord: flags.ord,
                    pos: name_pos,
                    source: src_name.clone(),
                }
            } else {
                TypeDefEntry::Alias {
                    rhs,
                    private: flags.private,
                    pos: name_pos,
                    source: src_name.clone(),
                }
            };
            (name_id, name_pos, entry)
        };
        let name_str = ir.str_arc(name_id);
        reservation
            .check(&name_str, name_pos)
            .map_err(|d| d.with_source_if_none(src_name))?;
        if opaque_types.iter().any(|o| o.name() == name_str.as_ref()) {
            let kind = if form.is_defdata() {
                "defdata"
            } else {
                "deftype"
            };
            return Err(Diagnostic::new(
                format!("{kind} cannot redefine host opaque type `{name_str}`"),
                name_pos,
            )
            .with_source(src_name.as_str()));
        }
        if let Some(prev_src) = owners.insert(name_id, src_name.clone()) {
            let msg = if prev_src == *src_name {
                format!("duplicate type definition `{name_str}`")
            } else {
                format!("type `{name_str}` is defined in both `{prev_src}` and `{src_name}`")
            };
            return Err(Diagnostic::new(msg, name_pos).with_source(src_name.as_str()));
        }
        ir.type_defs.insert(name_id, entry);
        ir.charge_budget(budget).map_err(|_| {
            Diagnostic::new("declaration exceeds compile memory budget", name_pos)
                .with_source(src_name.as_str())
        })?;
    }
    seed_builtin_type_aliases(&mut ir);
    for spec in opaque_types {
        let str_id = ir.intern_str(spec.name());
        ir.type_defs.insert(
            str_id,
            TypeDefEntry::Opaque {
                key: spec.is_key(),
                ord: spec.is_ord(),
            },
        );
    }
    let mut type_arena = TypeArena::with_max_nodes(max_nodes);
    let resolved = resolve_type_defs_on_arena(&ir, &mut type_arena, permissive, budget)?;
    Ok(TypeAliases {
        ir,
        type_arena,
        resolved,
    })
}

enum EnumLookup {
    NotEnum,
    Found {
        alias_enum_id: EnumId,
        tag: Arc<str>,
        has_payload: bool,
    },
    UnknownVariant {
        enum_name: Arc<str>,
        tag: Arc<str>,
    },
    Private {
        enum_name: Arc<str>,
        owner_source: String,
    },
}

fn lookup_enum_variant(name: &str, aliases: &TypeAliases, current_source: &str) -> EnumLookup {
    let Some((prefix, tag)) = name.split_once('/') else {
        return EnumLookup::NotEnum;
    };
    if prefix.is_empty() || tag.is_empty() || tag.contains('/') {
        return EnumLookup::NotEnum;
    }
    let alias_ir = aliases.ir();
    let Some(prefix_id) = alias_ir.lookup_str(prefix) else {
        return EnumLookup::NotEnum;
    };
    let Some(TypeDefEntry::Enum {
        enum_id,
        private,
        source,
        ..
    }) = alias_ir.type_defs.get(&prefix_id)
    else {
        return EnumLookup::NotEnum;
    };
    let enum_def = alias_ir.enum_def(*enum_id);
    if alias_ir.str(enum_def.name) != prefix {
        return EnumLookup::NotEnum;
    }
    if *private && !source.is_empty() && !current_source.is_empty() && source != current_source {
        return EnumLookup::Private {
            enum_name: alias_ir.str_arc(enum_def.name),
            owner_source: source.clone(),
        };
    }
    for &(v_tag, payload, _) in alias_ir.enum_variants(*enum_id) {
        if alias_ir.str(v_tag) == tag {
            return EnumLookup::Found {
                alias_enum_id: *enum_id,
                tag: alias_ir.str_arc(v_tag),
                has_payload: payload.is_some(),
            };
        }
    }
    EnumLookup::UnknownVariant {
        enum_name: alias_ir.str_arc(enum_def.name),
        tag: Arc::from(tag),
    }
}

enum ScriptOpaqueLookup<'a> {
    NotOpaque,
    Visible {
        alias_name_id: StrId,
        underlying: HintId,
        def_pos: Pos,
    },
    PrivateTo(&'a str),
}

fn lookup_script_opaque<'a>(
    name: &str,
    aliases: &'a TypeAliases,
    current_source: &str,
) -> ScriptOpaqueLookup<'a> {
    if name.contains('/') {
        return ScriptOpaqueLookup::NotOpaque;
    }
    let alias_ir = aliases.ir();
    let Some(alias_name_id) = alias_ir.lookup_str(name) else {
        return ScriptOpaqueLookup::NotOpaque;
    };
    let Some(TypeDefEntry::ScriptOpaque {
        underlying,
        pos,
        source,
        ..
    }) = alias_ir.type_defs.get(&alias_name_id)
    else {
        return ScriptOpaqueLookup::NotOpaque;
    };
    if !source.is_empty() && !current_source.is_empty() && source != current_source {
        return ScriptOpaqueLookup::PrivateTo(source.as_str());
    }
    ScriptOpaqueLookup::Visible {
        alias_name_id,
        underlying: *underlying,
        def_pos: *pos,
    }
}

fn copy_hint_between_arenas(src: &IrArena, root: HintId, dst: &mut IrArena) -> HintId {
    enum Frame {
        Enter(HintId),
        Exit(HintId),
    }
    let mut stack = vec![Frame::Enter(root)];
    let mut vals: Vec<HintId> = Vec::new();

    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Enter(id) => {
                let pos = src.hint_pos(id);
                match src.hint(id) {
                    HintNode::Int => vals.push(dst.push_hint(HintNode::Int, pos)),
                    HintNode::Float => vals.push(dst.push_hint(HintNode::Float, pos)),
                    HintNode::Text => vals.push(dst.push_hint(HintNode::Text, pos)),
                    HintNode::Bool => vals.push(dst.push_hint(HintNode::Bool, pos)),
                    HintNode::Char => vals.push(dst.push_hint(HintNode::Char, pos)),
                    HintNode::Unit => vals.push(dst.push_hint(HintNode::Unit, pos)),
                    HintNode::Bytes => vals.push(dst.push_hint(HintNode::Bytes, pos)),
                    HintNode::Dyn => vals.push(dst.push_hint(HintNode::Dyn, pos)),
                    HintNode::Var(s) => {
                        let d = dst.intern_arc_str(src.str_arc(s));
                        vals.push(dst.push_hint(HintNode::Var(d), pos));
                    }
                    HintNode::Alias(s) => {
                        let d = dst.intern_arc_str(src.str_arc(s));
                        vals.push(dst.push_hint(HintNode::Alias(d), pos));
                    }
                    HintNode::Option(inner) | HintNode::List(inner) | HintNode::Set(inner) => {
                        stack.push(Frame::Exit(id));
                        stack.push(Frame::Enter(inner));
                    }
                    HintNode::Pipe(inner) => {
                        stack.push(Frame::Exit(id));
                        stack.push(Frame::Enter(inner));
                    }
                    HintNode::Map(k, v) | HintNode::Result(k, v) => {
                        stack.push(Frame::Exit(id));
                        stack.push(Frame::Enter(v));
                        stack.push(Frame::Enter(k));
                    }
                    HintNode::Tuple { start, len } => {
                        stack.push(Frame::Exit(id));
                        for &e in src.hint_slice(start, len).iter().rev() {
                            stack.push(Frame::Enter(e));
                        }
                    }
                    HintNode::Record { start, len } | HintNode::OpenRecord { start, len } => {
                        stack.push(Frame::Exit(id));
                        for &(_, v) in src.hint_field_slice(start, len).iter().rev() {
                            stack.push(Frame::Enter(v));
                        }
                    }
                    HintNode::Fn {
                        args_start,
                        args_len,
                        ret,
                        eff,
                    } => {
                        stack.push(Frame::Exit(id));
                        let eff_node = src.sig_effect(eff);
                        for &ft in src
                            .hint_slice(eff_node.fails_start, eff_node.fails_len)
                            .iter()
                            .rev()
                        {
                            stack.push(Frame::Enter(ft));
                        }
                        stack.push(Frame::Enter(ret));
                        for &a in src.hint_slice(args_start, args_len).iter().rev() {
                            stack.push(Frame::Enter(a));
                        }
                    }
                }
            }
            Frame::Exit(id) => {
                let pos = src.hint_pos(id);
                match src.hint(id) {
                    HintNode::Option(_) => {
                        let inner = vals.pop().expect("opt");
                        vals.push(dst.push_hint(HintNode::Option(inner), pos));
                    }
                    HintNode::Result(_, _) => {
                        let err = vals.pop().expect("result err");
                        let ok = vals.pop().expect("result ok");
                        vals.push(dst.push_hint(HintNode::Result(ok, err), pos));
                    }
                    HintNode::List(_) => {
                        let inner = vals.pop().expect("list");
                        vals.push(dst.push_hint(HintNode::List(inner), pos));
                    }
                    HintNode::Set(_) => {
                        let inner = vals.pop().expect("set");
                        vals.push(dst.push_hint(HintNode::Set(inner), pos));
                    }
                    HintNode::Map(_, _) => {
                        let v = vals.pop().expect("map v");
                        let k = vals.pop().expect("map k");
                        vals.push(dst.push_hint(HintNode::Map(k, v), pos));
                    }
                    HintNode::Tuple { len, .. } => {
                        let n = len as usize;
                        let start = vals.len() - n;
                        let elems: Vec<HintId> = vals.drain(start..).collect();
                        let (ps, pl) = dst.push_hint_slice(&elems);
                        vals.push(dst.push_hint(HintNode::Tuple { start: ps, len: pl }, pos));
                    }
                    HintNode::Record { start, len } => {
                        let n = len as usize;
                        let ds = vals.len() - n;
                        let fvals: Vec<HintId> = vals.drain(ds..).collect();
                        let mut fields = Vec::with_capacity(n);
                        for (&(k, _), v) in src.hint_field_slice(start, len).iter().zip(fvals) {
                            let dk = dst.intern_arc_str(src.str_arc(k));
                            fields.push((dk, v));
                        }
                        let (ps, pl) = dst.push_hint_field_slice(&fields);
                        vals.push(dst.push_hint(HintNode::Record { start: ps, len: pl }, pos));
                    }
                    HintNode::OpenRecord { start, len } => {
                        let n = len as usize;
                        let ds = vals.len() - n;
                        let fvals: Vec<HintId> = vals.drain(ds..).collect();
                        let mut fields = Vec::with_capacity(n);
                        for (&(k, _), v) in src.hint_field_slice(start, len).iter().zip(fvals) {
                            let dk = dst.intern_arc_str(src.str_arc(k));
                            fields.push((dk, v));
                        }
                        let (ps, pl) = dst.push_hint_field_slice(&fields);
                        vals.push(dst.push_hint(HintNode::OpenRecord { start: ps, len: pl }, pos));
                    }
                    HintNode::Pipe(_) => {
                        let inner = vals.pop().expect("pipe");
                        vals.push(dst.push_hint(HintNode::Pipe(inner), pos));
                    }
                    HintNode::Fn { args_len, eff, .. } => {
                        let eff_node = src.sig_effect(eff);
                        let fail_start = vals.len() - eff_node.fails_len as usize;
                        let fails: Vec<HintId> = vals.drain(fail_start..).collect();
                        let (fs, fl) = dst.push_hint_slice(&fails);
                        let tail = eff_node.tail.map(|t| dst.intern_arc_str(src.str_arc(t)));
                        let copied_caps: Vec<(StrId, Pos)> = src
                            .sig_io_cap_slice(eff_node.io_caps_start, eff_node.io_caps_len)
                            .iter()
                            .map(|&(cap, pos)| (dst.intern_arc_str(src.str_arc(cap)), pos))
                            .collect();
                        let (cs, cl) = dst.push_sig_io_cap_slice(&copied_caps);
                        let new_eff = dst.push_sig_effect(SigEffectRowNode {
                            io_untagged: eff_node.io_untagged,
                            io_caps_start: cs,
                            io_caps_len: cl,
                            fails_start: fs,
                            fails_len: fl,
                            tail,
                        });
                        let ret = vals.pop().expect("fn ret");
                        let arg_start = vals.len() - args_len as usize;
                        let args: Vec<HintId> = vals.drain(arg_start..).collect();
                        let (as_start, as_len) = dst.push_hint_slice(&args);
                        vals.push(dst.push_hint(
                            HintNode::Fn {
                                args_start: as_start,
                                args_len: as_len,
                                ret,
                                eff: new_eff,
                            },
                            pos,
                        ));
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
    vals.pop().expect("copied hint")
}

fn copy_enum_to_ir(
    alias_ir: &IrArena,
    alias_enum_id: EnumId,
    dst: &mut IrArena,
    cache: &mut BTreeMap<EnumId, EnumId>,
) -> EnumId {
    if let Some(&existing) = cache.get(&alias_enum_id) {
        return existing;
    }
    let def = alias_ir.enum_def(alias_enum_id);
    let name_id = dst.intern_arc_str(alias_ir.str_arc(def.name));
    let mut dst_variants = Vec::with_capacity(def.variants_len as usize);
    for &(tag, payload, pos) in alias_ir.enum_variants(alias_enum_id) {
        let tag_id = dst.intern_arc_str(alias_ir.str_arc(tag));
        let dst_payload = payload.map(|h| copy_hint_between_arenas(alias_ir, h, dst));
        dst_variants.push((tag_id, dst_payload, pos));
    }
    let dst_id = dst.push_enum(name_id, &dst_variants);
    cache.insert(alias_enum_id, dst_id);
    dst_id
}

fn copy_script_opaque_enum_to_ir(
    alias_ir: &IrArena,
    alias_name_id: StrId,
    underlying: HintId,
    def_pos: Pos,
    dst: &mut IrArena,
    cache: &mut BTreeMap<StrId, EnumId>,
) -> (EnumId, StrId) {
    let name_id = dst.intern_arc_str(alias_ir.str_arc(alias_name_id));
    if let Some(&existing) = cache.get(&alias_name_id) {
        return (existing, name_id);
    }
    let dst_underlying = copy_hint_between_arenas(alias_ir, underlying, dst);
    let dst_id = dst.push_enum(name_id, &[(name_id, Some(dst_underlying), def_pos)]);
    cache.insert(alias_name_id, dst_id);
    (dst_id, name_id)
}

enum RecordPatSlot {
    Ready(StrId, PatId),
    Pending(StrId),
}

enum PatTask<'a> {
    Visit(Item<'a>),
    PushEmptyList(Pos),
    BuildCons(Pos),
    BuildSome(Pos),
    BuildOk(Pos),
    BuildErr(Pos),
    BuildTuple {
        pos: Pos,
        len: usize,
    },
    BuildRecord {
        pos: Pos,
        slots: Vec<RecordPatSlot>,
    },
    BuildVariant {
        pos: Pos,
        enum_id: EnumId,
        tag: StrId,
    },
    BuildAs {
        pos: Pos,
        name: StrId,
        origin: SymbolOrigin,
    },
    BuildOr {
        pos: Pos,
        len: usize,
    },
}

#[allow(clippy::too_many_arguments)]
fn lower_pattern_with<'a>(
    root: Item<'a>,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    enum_cache: &mut BTreeMap<EnumId, EnumId>,
    opaque_enum_cache: &mut BTreeMap<StrId, EnumId>,
    source: &str,
    permissive: bool,
    allow_or: bool,
) -> Res<PatId> {
    let mut stack: Vec<PatTask<'a>> = vec![PatTask::Visit(root)];
    let mut vals: Vec<PatId> = Vec::new();
    let mut allow_or_now = allow_or;

    while let Some(task) = stack.pop() {
        match task {
            PatTask::Visit(item) => {
                let can_or = std::mem::take(&mut allow_or_now);
                forbid_hint(&item)?;
                let pos = item.node.pos;
                if item.quoted {
                    return Err(Diagnostic::new(
                        "quoted patterns like `'()` were removed; use `[]` for the empty list pattern",
                        pos,
                    ));
                }
                match &item.node.kind {
                    SyntaxKind::Symbol(name) if name.as_ref() == "_" => {
                        vals.push(ir.push_pat(PatNode::Wild, pos));
                    }
                    SyntaxKind::Symbol(name) if name.contains('/') => {
                        match lookup_enum_variant(name, aliases, source) {
                            EnumLookup::Found {
                                alias_enum_id,
                                tag,
                                has_payload: false,
                            } => {
                                let enum_id =
                                    copy_enum_to_ir(aliases.ir(), alias_enum_id, ir, enum_cache);
                                let tag_id = ir.intern_arc_str(tag);
                                vals.push(ir.push_pat(
                                    PatNode::Variant {
                                        enum_id,
                                        tag: tag_id,
                                        payload: None,
                                    },
                                    pos,
                                ));
                            }
                            EnumLookup::Found {
                                alias_enum_id,
                                tag,
                                has_payload: true,
                            } => {
                                let enum_name =
                                    aliases.ir().str(aliases.ir().enum_def(alias_enum_id).name);
                                return Err(Diagnostic::new(
                                    format!(
                                        "variant pattern `{enum_name}/{tag}` requires a payload pattern: `({enum_name}/{tag} pat)`"
                                    ),
                                    pos,
                                ));
                            }
                            EnumLookup::Private {
                                enum_name,
                                owner_source,
                            } => {
                                return Err(Diagnostic::new(
                                    format!("type `{enum_name}` is private to `{owner_source}`"),
                                    pos,
                                ));
                            }
                            EnumLookup::UnknownVariant { enum_name, tag } => {
                                return Err(Diagnostic::new(
                                    format!("unknown variant `{enum_name}/{tag}` in pattern"),
                                    pos,
                                ));
                            }
                            EnumLookup::NotEnum if permissive => {
                                vals.push(ir.push_pat(PatNode::Wild, pos));
                            }
                            EnumLookup::NotEnum => {
                                return Err(Diagnostic::new(
                                    format!("unknown variant `{name}` in pattern"),
                                    pos,
                                ));
                            }
                        }
                    }
                    SyntaxKind::Symbol(name) => {
                        let s = ir.intern_arc_str(Arc::clone(name));
                        vals.push(ir.push_pat(PatNode::Var(s, item.node.origin), pos));
                    }
                    SyntaxKind::Int(n) => vals.push(ir.push_pat(PatNode::Int(*n), pos)),
                    SyntaxKind::Bool(b) => vals.push(ir.push_pat(PatNode::Bool(*b), pos)),
                    SyntaxKind::Char(c) => vals.push(ir.push_pat(PatNode::Char(*c), pos)),
                    SyntaxKind::Str(s) => {
                        let sid = ir.intern_arc_str(Arc::clone(s));
                        vals.push(ir.push_pat(PatNode::Text(sid), pos));
                    }
                    SyntaxKind::Unit => vals.push(ir.push_pat(PatNode::Unit, pos)),
                    SyntaxKind::Nil => vals.push(ir.push_pat(PatNode::Nil, pos)),
                    SyntaxKind::Vector(nodes) => {
                        push_vector_list_pattern_tasks(
                            nodes, pos, ir, aliases, source, permissive, &mut stack,
                        )?;
                    }
                    SyntaxKind::List(children) => {
                        push_list_pattern_tasks(
                            children,
                            pos,
                            ir,
                            aliases,
                            enum_cache,
                            opaque_enum_cache,
                            source,
                            permissive,
                            can_or,
                            &mut stack,
                        )?;
                    }
                    SyntaxKind::Map(entries) => {
                        push_record_pattern_tasks(
                            entries, pos, ir, aliases, source, permissive, &mut stack,
                        )?;
                    }
                    _ => return Err(Diagnostic::new("this is not a pattern", pos)),
                }
            }
            PatTask::PushEmptyList(pos) => {
                vals.push(ir.push_pat(PatNode::EmptyList, pos));
            }
            PatTask::BuildCons(pos) => {
                let b = vals.pop().expect("cons tail");
                let a = vals.pop().expect("cons head");
                vals.push(ir.push_pat(PatNode::Cons(a, b), pos));
            }
            PatTask::BuildSome(pos) => {
                let inner = vals.pop().expect("some inner");
                vals.push(ir.push_pat(PatNode::Some(inner), pos));
            }
            PatTask::BuildOk(pos) => {
                let inner = vals.pop().expect("ok inner");
                vals.push(ir.push_pat(PatNode::Ok(inner), pos));
            }
            PatTask::BuildErr(pos) => {
                let inner = vals.pop().expect("err inner");
                vals.push(ir.push_pat(PatNode::Err(inner), pos));
            }
            PatTask::BuildTuple { pos, len } => {
                let start = vals.len() - len;
                let pats: Vec<PatId> = vals.drain(start..).collect();
                let (ps, pl) = ir.push_pat_slice(&pats);
                vals.push(ir.push_pat(PatNode::Tuple { start: ps, len: pl }, pos));
            }
            PatTask::BuildRecord { pos, slots } => {
                let pending_count = slots
                    .iter()
                    .filter(|s| matches!(s, RecordPatSlot::Pending(_)))
                    .count();
                let start = vals.len() - pending_count;
                let pending_vals: Vec<PatId> = vals.drain(start..).collect();
                let mut pi = 0usize;
                let mut fields = Vec::with_capacity(slots.len());
                let mut sub_roots = Vec::with_capacity(slots.len());
                for slot in slots {
                    match slot {
                        RecordPatSlot::Ready(k, p) => {
                            fields.push((k, p));
                            sub_roots.push(p);
                        }
                        RecordPatSlot::Pending(k) => {
                            let p = pending_vals[pi];
                            pi += 1;
                            fields.push((k, p));
                            sub_roots.push(p);
                        }
                    }
                }
                ir.pat_check_unique_vars(&sub_roots)?;
                let (ps, pl) = ir.push_pat_field_slice(&fields);
                vals.push(ir.push_pat(PatNode::Record { start: ps, len: pl }, pos));
            }
            PatTask::BuildVariant { pos, enum_id, tag } => {
                let payload = vals.pop().expect("variant payload pat");
                vals.push(ir.push_pat(
                    PatNode::Variant {
                        enum_id,
                        tag,
                        payload: Some(payload),
                    },
                    pos,
                ));
            }
            PatTask::BuildAs { pos, name, origin } => {
                let inner = vals.pop().expect("as inner pat");
                let as_pat = ir.push_pat(PatNode::As(name, origin, inner), pos);
                ir.pat_check_unique_vars(&[as_pat])?;
                vals.push(as_pat);
            }
            PatTask::BuildOr { pos, len } => {
                let start = vals.len() - len;
                let alts: Vec<PatId> = vals.drain(start..).collect();
                ir.pat_check_or_vars(&alts)?;
                let (ps, pl) = ir.push_pat_slice(&alts);
                vals.push(ir.push_pat(PatNode::Or { start: ps, len: pl }, pos));
            }
        }
    }
    Ok(vals.pop().expect("pattern result"))
}

#[allow(clippy::too_many_arguments)]
fn push_list_pattern_tasks<'a>(
    children: &'a [Syntax],
    pos: Pos,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    enum_cache: &mut BTreeMap<EnumId, EnumId>,
    opaque_enum_cache: &mut BTreeMap<StrId, EnumId>,
    source: &str,
    permissive: bool,
    allow_or: bool,
    stack: &mut Vec<PatTask<'a>>,
) -> Res<()> {
    let items = items_with_mode(children, ir, aliases, source, permissive)?;
    if let Some(head) = items.first() {
        if let (SyntaxKind::Symbol(sym), false, None) = (&head.node.kind, head.quoted, &head.hint) {
            if sym.as_ref() == "or" {
                if !allow_or {
                    return Err(Diagnostic::new(
                        "`or` patterns are only allowed at the top level of a `match` or `recover` arm",
                        pos,
                    ));
                }
                if items.len() < 3 {
                    return Err(Diagnostic::new(
                        "`or` pattern requires at least 2 sub-patterns",
                        pos,
                    ));
                }
                stack.push(PatTask::BuildOr {
                    pos,
                    len: items.len() - 1,
                });
                for &sub in items[1..].iter().rev() {
                    stack.push(PatTask::Visit(sub));
                }
                return Ok(());
            }
            if sym.contains('/') {
                return match lookup_enum_variant(sym, aliases, source) {
                    EnumLookup::Found {
                        alias_enum_id,
                        tag,
                        has_payload: true,
                    } => {
                        let [_, sub] = items.as_slice() else {
                            let enum_name =
                                aliases.ir().str(aliases.ir().enum_def(alias_enum_id).name);
                            return Err(Diagnostic::new(
                                format!(
                                    "variant pattern `{enum_name}/{tag}` expects 1 payload pattern, found {}",
                                    items.len() - 1
                                ),
                                pos,
                            ));
                        };
                        let enum_id = copy_enum_to_ir(aliases.ir(), alias_enum_id, ir, enum_cache);
                        let tag_id = ir.intern_arc_str(tag);
                        stack.push(PatTask::BuildVariant {
                            pos,
                            enum_id,
                            tag: tag_id,
                        });
                        stack.push(PatTask::Visit(*sub));
                        Ok(())
                    }
                    EnumLookup::Found {
                        alias_enum_id,
                        tag,
                        has_payload: false,
                    } => {
                        let enum_name = aliases.ir().str(aliases.ir().enum_def(alias_enum_id).name);
                        Err(Diagnostic::new(
                            format!(
                                "unit variant pattern `{enum_name}/{tag}` takes no payload; write `{enum_name}/{tag}` without parentheses"
                            ),
                            pos,
                        ))
                    }
                    EnumLookup::Private {
                        enum_name,
                        owner_source,
                    } => Err(Diagnostic::new(
                        format!("type `{enum_name}` is private to `{owner_source}`"),
                        head.node.pos,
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
                        stack.push(PatTask::Visit(*sub));
                        Ok(())
                    }
                    EnumLookup::NotEnum => Err(Diagnostic::new(
                        format!("unknown variant `{sym}` in pattern"),
                        head.node.pos,
                    )),
                };
            }
            match lookup_script_opaque(sym, aliases, source) {
                ScriptOpaqueLookup::NotOpaque => {}
                ScriptOpaqueLookup::PrivateTo(def_src) => {
                    return Err(Diagnostic::new(
                        format!("opaque type `{sym}` can only be matched in `{def_src}`"),
                        head.node.pos,
                    ));
                }
                ScriptOpaqueLookup::Visible {
                    alias_name_id,
                    underlying,
                    def_pos,
                } => {
                    let [_, sub] = items.as_slice() else {
                        return Err(Diagnostic::new(
                            format!(
                                "opaque pattern `{sym}` expects 1 payload pattern, found {}",
                                items.len() - 1
                            ),
                            pos,
                        ));
                    };
                    let (enum_id, tag_id) = copy_script_opaque_enum_to_ir(
                        aliases.ir(),
                        alias_name_id,
                        underlying,
                        def_pos,
                        ir,
                        opaque_enum_cache,
                    );
                    stack.push(PatTask::BuildVariant {
                        pos,
                        enum_id,
                        tag: tag_id,
                    });
                    stack.push(PatTask::Visit(*sub));
                    return Ok(());
                }
            }
        }
    }
    if let Some(head) = items.first() {
        if let (SyntaxKind::Symbol(sym), false, None) = (&head.node.kind, head.quoted, &head.hint) {
            if sym.as_ref() == "tuple" {
                return push_tuple_pattern_tasks(&items[1..], pos, ir, stack);
            }
            if sym.as_ref() == "cons" {
                return Err(Diagnostic::new(
                    "legacy `(cons h t)` pattern was removed; use `[h & t]` instead",
                    pos,
                ));
            }
        }
    }
    match items.as_slice() {
        [head, inner]
            if matches!(&head.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "some") =>
        {
            stack.push(PatTask::BuildSome(pos));
            stack.push(PatTask::Visit(*inner));
            Ok(())
        }
        [head, inner]
            if matches!(&head.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "ok") =>
        {
            stack.push(PatTask::BuildOk(pos));
            stack.push(PatTask::Visit(*inner));
            Ok(())
        }
        [head, inner]
            if matches!(&head.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "err") =>
        {
            stack.push(PatTask::BuildErr(pos));
            stack.push(PatTask::Visit(*inner));
            Ok(())
        }
        _ => Err(Diagnostic::new(
            "unknown pattern; use _, a name, a literal, nil, (some p), [], [a b], [h & t], (tuple a b), or Enum/Variant",
            pos,
        )),
    }
}

fn parse_as_target(node: &Syntax, ir: &mut IrArena) -> Res<(StrId, SymbolOrigin, Pos)> {
    let SyntaxKind::Symbol(sym) = &node.kind else {
        return Err(Diagnostic::new(
            "`:as` target must be a plain variable name",
            node.pos,
        ));
    };
    if sym.as_ref() == "_" {
        return Err(Diagnostic::new(
            "`:as` target must be a plain variable name, not `_`",
            node.pos,
        ));
    }
    if sym.contains('/') {
        return Err(Diagnostic::new(
            "`:as` target must be a plain variable name",
            node.pos,
        ));
    }
    let sym_id = ir.intern_arc_str(Arc::clone(sym));
    Ok((sym_id, node.origin, node.pos))
}

fn is_as_keyword_item(item: &Item<'_>) -> Res<bool> {
    if item.quoted || item.hint.is_some() {
        return Ok(false);
    }
    if let SyntaxKind::Key(raw) = &item.node.kind {
        return Ok(keyword_name(raw, item.node.pos)?.as_ref() == "as");
    }
    Ok(false)
}

fn is_rest_amp_item(item: &Item<'_>) -> bool {
    !item.quoted
        && item.hint.is_none()
        && matches!(&item.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "&")
}

fn extract_trailing_as<'a>(
    children: &mut Vec<Item<'a>>,
    kind_name: &str,
    example: &str,
    ir: &mut IrArena,
) -> Res<Option<(StrId, SymbolOrigin, Pos)>> {
    let mut as_positions = Vec::new();
    for (idx, item) in children.iter().enumerate() {
        if is_as_keyword_item(item)? {
            as_positions.push(idx);
        }
    }
    if as_positions.len() > 1 {
        let dup_pos = children[as_positions[1]].node.pos;
        return Err(Diagnostic::new(
            format!("duplicate `:as` in {kind_name} pattern"),
            dup_pos,
        ));
    }
    let Some(as_idx) = as_positions.first().copied() else {
        return Ok(None);
    };
    if as_idx + 1 >= children.len() {
        return Err(Diagnostic::new(
            format!("`:as` in {kind_name} pattern requires a variable name"),
            children[as_idx].node.pos,
        ));
    }
    if as_idx + 2 != children.len() {
        return Err(Diagnostic::new(
            format!("`:as` must be at the end of a {kind_name} pattern as `{example}`"),
            children[as_idx].node.pos,
        ));
    }
    let target = children[as_idx + 1];
    forbid_hint(&target)?;
    if target.quoted {
        return Err(Diagnostic::new(
            "`:as` target cannot be quoted",
            target.node.pos,
        ));
    }
    let bind = parse_as_target(target.node, ir)?;
    children.truncate(as_idx);
    Ok(Some(bind))
}

fn push_tuple_pattern_tasks<'a>(
    elem_items: &[Item<'a>],
    pos: Pos,
    ir: &mut IrArena,
    stack: &mut Vec<PatTask<'a>>,
) -> Res<()> {
    let mut children = elem_items.to_vec();
    let as_bind = extract_trailing_as(&mut children, "tuple", "(tuple a b :as whole)", ir)?;
    if children.len() < 2 {
        let msg = if as_bind.is_some() {
            "a tuple pattern needs at least 2 elements before `:as`"
        } else {
            "a tuple pattern needs at least 2 elements"
        };
        return Err(Diagnostic::new(msg, pos));
    }
    if let Some((name, origin, as_pos)) = as_bind {
        stack.push(PatTask::BuildAs {
            pos: as_pos,
            name,
            origin,
        });
    }
    stack.push(PatTask::BuildTuple {
        pos,
        len: children.len(),
    });
    for child in children.into_iter().rev() {
        stack.push(PatTask::Visit(child));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn push_vector_list_pattern_tasks<'a>(
    nodes: &'a [Syntax],
    pos: Pos,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    source: &str,
    permissive: bool,
    stack: &mut Vec<PatTask<'a>>,
) -> Res<()> {
    let mut children = items_with_mode(nodes, ir, aliases, source, permissive)?;
    let as_bind = extract_trailing_as(&mut children, "list", "[a b & rest :as whole]", ir)?;
    let mut amp_positions = Vec::new();
    for (idx, item) in children.iter().enumerate() {
        if is_rest_amp_item(item) {
            amp_positions.push(idx);
        }
    }
    if amp_positions.len() > 1 {
        return Err(Diagnostic::new(
            "duplicate `&` in list pattern",
            children[amp_positions[1]].node.pos,
        ));
    }
    let (head_pats, rest_pat) = if let Some(amp_idx) = amp_positions.first().copied() {
        if amp_idx == 0 {
            return Err(Diagnostic::new(
                "list rest pattern `&` requires at least one element pattern before `&`",
                children[amp_idx].node.pos,
            ));
        }
        if amp_idx + 1 >= children.len() {
            return Err(Diagnostic::new(
                "`&` in list pattern must be followed by a rest pattern",
                children[amp_idx].node.pos,
            ));
        }
        if amp_idx + 2 != children.len() {
            return Err(Diagnostic::new(
                "`&` in list pattern must be followed by a single rest pattern",
                children[amp_idx].node.pos,
            ));
        }
        (&children[..amp_idx], Some(children[amp_idx + 1]))
    } else {
        (children.as_slice(), None)
    };
    if let Some((name, origin, as_pos)) = as_bind {
        stack.push(PatTask::BuildAs {
            pos: as_pos,
            name,
            origin,
        });
    }
    for _ in 0..head_pats.len() {
        stack.push(PatTask::BuildCons(pos));
    }
    if let Some(rest) = rest_pat {
        stack.push(PatTask::Visit(rest));
    } else {
        stack.push(PatTask::PushEmptyList(pos));
    }
    for pat in head_pats.iter().rev() {
        stack.push(PatTask::Visit(*pat));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn push_record_pattern_tasks<'a>(
    entries: &'a [(Syntax, Syntax)],
    pos: Pos,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    source: &str,
    permissive: bool,
    stack: &mut Vec<PatTask<'a>>,
) -> Res<()> {
    if entries.is_empty() {
        return Err(Diagnostic::new("a record pattern cannot be empty", pos));
    }
    let mut seen_keys: BTreeSet<StrId> = BTreeSet::new();
    let mut slots: Vec<RecordPatSlot> = Vec::with_capacity(entries.len());
    let mut pending_nodes: Vec<Item<'a>> = Vec::new();
    let mut as_bind: Option<(StrId, SymbolOrigin, Pos)> = None;

    for (k, v) in entries {
        let SyntaxKind::Key(raw) = &k.kind else {
            return Err(Diagnostic::new(
                "record pattern keys must be `:keyword` literals",
                k.pos,
            ));
        };
        let key = keyword_name(raw, k.pos)?;
        if key.as_ref() == "as" {
            if as_bind.is_some() {
                return Err(Diagnostic::new("duplicate `:as` in record pattern", k.pos));
            }
            as_bind = Some(parse_as_target(v, ir)?);
            continue;
        }
        if key.as_ref() == "keys" {
            let SyntaxKind::Vector(nodes) = &v.kind else {
                return Err(Diagnostic::new(
                    "`:keys` expects a vector of field names like `{:keys [name age]}`",
                    v.pos,
                ));
            };
            let key_items = items_with_mode(nodes, ir, aliases, source, permissive)?;
            if key_items.is_empty() {
                return Err(Diagnostic::new("`:keys` vector cannot be empty", v.pos));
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
                let sym_id = ir.intern_arc_str(Arc::clone(sym));
                if !seen_keys.insert(sym_id) {
                    return Err(Diagnostic::new(
                        format!("duplicate field `:{sym}` in record pattern"),
                        ki.node.pos,
                    ));
                }
                let pat_id = ir.push_pat(PatNode::Var(sym_id, ki.node.origin), ki.node.pos);
                slots.push(RecordPatSlot::Ready(sym_id, pat_id));
            }
        } else {
            let key_id = ir.intern_arc_str(key);
            if !seen_keys.insert(key_id) {
                return Err(Diagnostic::new(
                    format!("duplicate field `:{}` in record pattern", ir.str(key_id)),
                    k.pos,
                ));
            }
            slots.push(RecordPatSlot::Pending(key_id));
            pending_nodes.push(plain_item(v));
        }
    }
    if slots.is_empty() {
        return Err(Diagnostic::new(
            "a record pattern with `:as` must destructure at least one field",
            pos,
        ));
    }
    if let Some((name, origin, as_pos)) = as_bind {
        stack.push(PatTask::BuildAs {
            pos: as_pos,
            name,
            origin,
        });
    }
    stack.push(PatTask::BuildRecord { pos, slots });
    for item in pending_nodes.into_iter().rev() {
        stack.push(PatTask::Visit(item));
    }
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn lower_pattern_to_ir(
    node: &Syntax,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    permissive: bool,
) -> Res<PatId> {
    let mut enum_cache = BTreeMap::new();
    let mut opaque_enum_cache = BTreeMap::new();
    lower_pattern_with(
        plain_item(node),
        ir,
        aliases,
        &mut enum_cache,
        &mut opaque_enum_cache,
        "",
        permissive,
        false,
    )
}

#[cfg(feature = "modules")]
pub(crate) fn parse_def_header(node: &Syntax) -> Res<(Arc<str>, bool, Syntax)> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(def name (fn [params] body))` form",
            node.pos,
        ));
    };
    let Some(first) = children.first() else {
        return Err(Diagnostic::new("the form is empty", node.pos));
    };
    let SyntaxKind::Symbol(head) = &first.kind else {
        return Err(Diagnostic::new(
            "expected `(def name (fn [params] body))`",
            first.pos,
        ));
    };
    if head.as_ref() != "def" {
        return Err(Diagnostic::new(
            format!(
                "unknown module form `{head}`; expected `def`, `defsig`, `deftype`, `defdata`, `defsyntax` or `include`"
            ),
            first.pos,
        ));
    }
    let (flags, consumed) = parse_def_meta_tags(&children[1..], DefMetaKind::Def)?;
    let empty = TypeAliases::new();
    let mut ir = IrArena::new();
    let items = items_with_mode(&children[1 + consumed..], &mut ir, &empty, "", false)?;
    let [name_item, body_item] = items.as_slice() else {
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
    Ok((Arc::clone(def_name), flags.private, body_item.node.clone()))
}

#[cfg(feature = "modules")]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn parse_defsig_to_ir(
    node: &Syntax,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
) -> Res<DefSigIr> {
    let mut none = crate::budget::CompileBudgetGuard::new(None);
    parse_defsig_to_ir_with_budget(node, ir, aliases, reserved, &mut none)
}

#[cfg(feature = "modules")]
pub(crate) fn parse_defsig_to_ir_with_budget(
    node: &Syntax,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<DefSigIr> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(defsig name [P...] -> R)` form",
            node.pos,
        ));
    };
    let items = items_with_mode(children, ir, aliases, reserved.source, false)?;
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
    let sig_mode = HintMode::Resolved {
        aliases,
        source: reserved.source,
        permissive: false,
    };
    let mut fail_arena = TypeArena::new();
    let mut params = Vec::with_capacity(param_nodes.len());
    for pnode in param_nodes {
        params.push(lower_hint_with_budget(
            pnode,
            ir,
            sig_mode,
            &mut fail_arena,
            budget,
        )?);
    }
    let ret = lower_hint_with_budget(ret_item.node, ir, sig_mode, &mut fail_arena, budget)?;
    if ir.hint_contains_open_record(ret, |n| aliases.alias_has_open(n)) {
        return Err(Diagnostic::new(
            "defsig return type cannot contain `(open ...)`",
            ret_item.node.pos,
        ));
    }
    let effects = match eff_clause {
        None => ir.push_sig_effect(SigEffectRowNode {
            io_untagged: false,
            io_caps_start: 0,
            io_caps_len: 0,
            fails_start: 0,
            fails_len: 0,
            tail: None,
        }),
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
            lower_effect_row_with_budget(eff_item.node, ir, sig_mode, &mut fail_arena, budget)?
        }
    };
    let mut type_vars = BTreeSet::new();
    let mut eff_vars = BTreeSet::new();
    let mut roots = params.clone();
    roots.push(ret);
    ir.hint_collect_vars(&roots, &mut type_vars, &mut eff_vars);
    if let Some(tail) = ir.sig_effect(effects).tail {
        eff_vars.insert(tail);
    }
    if let Some(&dup) = type_vars.intersection(&eff_vars).next() {
        return Err(Diagnostic::new(
            format!(
                "`{}` cannot be used as both a type variable and an effect row variable in the same defsig",
                ir.str(dup)
            ),
            node.pos,
        ));
    }
    let (params_start, params_len) = ir.push_hint_slice(&params);
    let name_id = ir.intern_arc_str(Arc::clone(name));
    Ok(DefSigIr {
        name: name_id,
        params_start,
        params_len,
        ret,
        effects,
        pos: node.pos,
    })
}

fn syntax_literal_form(children: &[Syntax], pos: Pos, ir: &mut IrArena) -> Res<Option<ExprId>> {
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
    let node = if name.as_ref() == "syntax/text" {
        let s = ir.intern_str(&format_syntax(form));
        ExprNode::Text(s)
    } else {
        ExprNode::Int(i64::from(form.pos.line))
    };
    Ok(Some(ir.push_expr(node, pos)))
}

enum MetaTask<'a> {
    Visit(&'a Syntax),
    BuildList(usize),
    BuildRecord(Vec<Arc<str>>),
    BuildMap(Vec<Key>),
}

fn is_syntax_meta_form(node: &Syntax) -> bool {
    let SyntaxKind::List(children) = &node.kind else {
        return false;
    };
    matches!(
        children.first().map(|n| &n.kind),
        Some(SyntaxKind::Symbol(head)) if head.as_ref() == "syntax/meta"
    )
}

fn extract_top_level_meta(node: &Syntax) -> Res<(&Syntax, BTreeMap<String, Value>)> {
    if !is_syntax_meta_form(node) {
        return Ok((node, BTreeMap::new()));
    }
    let SyntaxKind::List(children) = &node.kind else {
        unreachable!();
    };
    let [_, meta_node, body_node] = children.as_slice() else {
        return Err(Diagnostic::new(
            format!(
                "`syntax/meta` expects 2 arguments (a literal map and a function form), found {}",
                children.len() - 1
            ),
            node.pos,
        ));
    };
    let SyntaxKind::Map(entries) = &meta_node.kind else {
        return Err(Diagnostic::new(
            "first argument to `syntax/meta` must be a literal map `{:key value ...}`",
            meta_node.pos,
        ));
    };
    if is_syntax_meta_form(body_node) {
        return Err(Diagnostic::new(
            "nested `syntax/meta` is not allowed",
            body_node.pos,
        ));
    }
    let meta = parse_meta_map(entries)?;
    Ok((body_node, meta))
}

fn parse_meta_map(entries: &[(Syntax, Syntax)]) -> Res<BTreeMap<String, Value>> {
    let mut meta = BTreeMap::new();
    for (k, v) in entries {
        let SyntaxKind::Key(raw) = &k.kind else {
            return Err(Diagnostic::new(
                "`syntax/meta` keys must be keywords such as `:class`",
                k.pos,
            ));
        };
        let key = keyword_name(raw, k.pos)?;
        if meta.contains_key(key.as_ref()) {
            return Err(Diagnostic::new(
                format!("duplicate `syntax/meta` key `:{key}`"),
                k.pos,
            ));
        }
        let val = eval_meta_literal(v)?;
        meta.insert(key.to_string(), val);
    }
    Ok(meta)
}

fn eval_meta_scalar_key(node: &Syntax) -> Res<Key> {
    match &node.kind {
        SyntaxKind::Int(n) => Ok(Key::Int(*n)),
        SyntaxKind::Bool(b) => Ok(Key::Bool(*b)),
        SyntaxKind::Char(c) => Ok(Key::Char(*c)),
        SyntaxKind::Str(s) => Ok(Key::Text(Arc::clone(s))),
        SyntaxKind::Key(raw) => Ok(Key::Text(keyword_name(raw, node.pos)?)),
        _ => Err(Diagnostic::new(
            "`syntax/meta` map/set keys must be scalar literals",
            node.pos,
        )),
    }
}

fn push_meta_map_tasks<'a>(
    entries: &'a [(Syntax, Syntax)],
    pos: Pos,
    stack: &mut Vec<MetaTask<'a>>,
    vals: &mut Vec<Value>,
) -> Res<()> {
    if entries.is_empty() {
        vals.push(Value::map([]));
        return Ok(());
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
        let mut keys = Vec::with_capacity(entries.len());
        for (k, _) in entries {
            let SyntaxKind::Key(raw) = &k.kind else {
                unreachable!();
            };
            let field = keyword_name(raw, k.pos)?;
            if !seen.insert(Arc::clone(&field)) {
                return Err(Diagnostic::new(
                    format!("duplicate record field `:{field}` in `syntax/meta`"),
                    k.pos,
                ));
            }
            keys.push(field);
        }
        stack.push(MetaTask::BuildRecord(keys));
    } else {
        let mut seen = BTreeSet::new();
        let mut keys = Vec::with_capacity(entries.len());
        for (k, _) in entries {
            let key = eval_meta_scalar_key(k)?;
            if !seen.insert(key.clone()) {
                return Err(Diagnostic::new("duplicate map key in `syntax/meta`", k.pos));
            }
            keys.push(key);
        }
        stack.push(MetaTask::BuildMap(keys));
    }
    for (_, v) in entries.iter().rev() {
        stack.push(MetaTask::Visit(v));
    }
    Ok(())
}

fn eval_meta_literal(root: &Syntax) -> Res<Value> {
    let mut stack = vec![MetaTask::Visit(root)];
    let mut vals: Vec<Value> = Vec::new();
    while let Some(task) = stack.pop() {
        match task {
            MetaTask::Visit(node) => match &node.kind {
                SyntaxKind::Int(n) => vals.push(Value::Int(*n)),
                SyntaxKind::Float(x) => {
                    if x.is_nan() {
                        return Err(Diagnostic::new(
                            "NaN is not a valid `syntax/meta` literal",
                            node.pos,
                        ));
                    }
                    vals.push(Value::Float(*x));
                }
                SyntaxKind::Bool(b) => vals.push(Value::Bool(*b)),
                SyntaxKind::Char(c) => vals.push(Value::Char(*c)),
                SyntaxKind::Str(s) => vals.push(Value::Text(Arc::clone(s))),
                SyntaxKind::Key(raw) => vals.push(Value::Text(keyword_name(raw, node.pos)?)),
                SyntaxKind::Nil => vals.push(Value::nil()),
                SyntaxKind::Unit => vals.push(Value::Unit),
                SyntaxKind::Vector(items) => {
                    stack.push(MetaTask::BuildList(items.len()));
                    for item in items.iter().rev() {
                        stack.push(MetaTask::Visit(item));
                    }
                }
                SyntaxKind::Set(items) => {
                    let mut keys = Vec::with_capacity(items.len());
                    for item in items {
                        keys.push(eval_meta_scalar_key(item)?);
                    }
                    vals.push(Value::set(keys));
                }
                SyntaxKind::Map(entries) => {
                    push_meta_map_tasks(entries, node.pos, &mut stack, &mut vals)?;
                }
                _ => {
                    return Err(Diagnostic::new(
                        "`syntax/meta` values must be compile-time literals",
                        node.pos,
                    ));
                }
            },
            MetaTask::BuildList(len) => {
                let start = vals.len() - len;
                let items = vals.split_off(start);
                vals.push(Value::list(items));
            }
            MetaTask::BuildRecord(keys) => {
                let start = vals.len() - keys.len();
                let items = vals.split_off(start);
                let mut rec = BTreeMap::new();
                for (k, v) in keys.into_iter().zip(items) {
                    rec.insert(k, v);
                }
                vals.push(Value::record(rec));
            }
            MetaTask::BuildMap(keys) => {
                let start = vals.len() - keys.len();
                let items = vals.split_off(start);
                vals.push(Value::map(keys.into_iter().zip(items)));
            }
        }
    }
    Ok(vals.pop().expect("meta literal value"))
}

enum ExprTask<'a> {
    Visit(Item<'a>),
    TruncateLocals(usize),
    BindPat(PatId),
    BindPairStart {
        pat_item: Item<'a>,
        val_item: Item<'a>,
        is_loop: bool,
    },
    ArmStart {
        pat_item: Item<'a>,
        guard_item: Option<Item<'a>>,
        body_item: Item<'a>,
        allow_or: bool,
    },
    BuildList {
        pos: Pos,
        len: usize,
    },
    BuildSet {
        pos: Pos,
        len: usize,
    },
    BuildTuple {
        pos: Pos,
        len: usize,
    },
    BuildMap {
        pos: Pos,
        pairs: usize,
    },
    BuildRecord {
        pos: Pos,
        fields: Vec<StrId>,
    },
    BuildCall {
        pos: Pos,
        len: usize,
    },
    BuildRecur {
        pos: Pos,
        len: usize,
    },
    BuildIf(Pos),
    BuildFail(Pos),
    BuildFinally(Pos),
    BuildWith {
        pos: Pos,
        ops: Vec<(StrId, Pos)>,
    },
    BuildTry(Pos),
    BuildLazy(Pos),
    BuildDecode {
        pos: Pos,
        hint: HintId,
    },
    BuildEncode(Pos),
    BuildGetField {
        pos: Pos,
        field: StrId,
    },
    BuildSetFields {
        pos: Pos,
        fields: Vec<StrId>,
    },
    BuildUpdateField {
        pos: Pos,
        field: StrId,
    },
    BuildVariantPayload {
        pos: Pos,
        enum_id: EnumId,
        tag: StrId,
    },
    BuildLet {
        pos: Pos,
        count: usize,
    },
    BuildSeq {
        pos: Pos,
        count: usize,
    },
    BuildLoop {
        pos: Pos,
        count: usize,
    },
    BuildMatch {
        pos: Pos,
        arm_has_guard: Vec<bool>,
    },
    BuildRecover {
        pos: Pos,
        arms: usize,
    },
    BuildCond {
        clauses: usize,
    },
    BuildLogic {
        init_len: usize,
        is_and: bool,
        last_pos: Pos,
    },
    BuildLambda {
        pos: Pos,
        params: Vec<ParamNode>,
        desugared: Vec<(PatId, StrId, Pos)>,
        ret_hint: Option<HintId>,
        emit_expr: bool,
    },
}

struct Lower<'a, 'b, 'g> {
    ir: IrArena,
    locals: Vec<(StrId, SymbolOrigin)>,
    local_counts: Vec<u32>,
    aliases: &'a TypeAliases,
    enum_cache: BTreeMap<EnumId, EnumId>,
    opaque_enum_cache: BTreeMap<StrId, EnumId>,
    reserved: Reservation<'a>,
    permissive: bool,
    free_symbols: Option<BTreeSet<String>>,
    expr_stack: Vec<ExprId>,
    pat_stack: Vec<PatId>,
    root_lambda: Option<LambdaId>,
    budget: &'b mut crate::budget::CompileBudgetGuard<'g>,
}

impl<'a, 'b, 'g> Lower<'a, 'b, 'g> {
    fn new_with_ir(
        ir: IrArena,
        aliases: &'a TypeAliases,
        reserved: Reservation<'a>,
        permissive: bool,
        budget: &'b mut crate::budget::CompileBudgetGuard<'g>,
    ) -> Self {
        Self {
            ir,
            locals: Vec::new(),
            local_counts: Vec::new(),
            aliases,
            enum_cache: BTreeMap::new(),
            opaque_enum_cache: BTreeMap::new(),
            reserved,
            permissive,
            free_symbols: permissive.then(BTreeSet::new),
            expr_stack: Vec::with_capacity(8),
            pat_stack: Vec::new(),
            root_lambda: None,
            budget,
        }
    }

    #[inline]
    fn local_slot_idx(name: StrId, origin: SymbolOrigin) -> usize {
        let o = match origin {
            SymbolOrigin::User => 0,
            SymbolOrigin::Module => 1,
            SymbolOrigin::Prelude => 2,
        };
        (name.0 as usize) * 3 + o
    }

    fn bind(&mut self, name: StrId, origin: SymbolOrigin, pos: Pos) -> Res<()> {
        if origin != SymbolOrigin::Prelude {
            self.reserved.check(self.ir.str(name), pos)?;
        }
        let idx = Self::local_slot_idx(name, origin);
        if idx >= self.local_counts.len() {
            self.local_counts.resize(idx + 1, 0);
        }
        self.local_counts[idx] += 1;
        self.locals.push((name, origin));
        Ok(())
    }

    fn truncate_locals(&mut self, mark: usize) {
        while self.locals.len() > mark {
            let (name, origin) = self.locals.pop().expect("local entry");
            let idx = Self::local_slot_idx(name, origin);
            self.local_counts[idx] -= 1;
        }
    }

    fn is_bound_for(&self, name: &str, origin: SymbolOrigin) -> bool {
        let Some(id) = self.ir.lookup_str(name) else {
            return false;
        };
        let idx = Self::local_slot_idx(id, origin);
        self.local_counts.get(idx).copied().unwrap_or(0) > 0
    }

    fn bind_pat(&mut self, root: PatId) -> Res<()> {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            match self.ir.pat(id) {
                PatNode::Var(name, origin) => {
                    let pos = self.ir.pat_pos(id);
                    self.bind(name, origin, pos)?;
                }
                PatNode::Cons(a, b) => {
                    stack.push(b);
                    stack.push(a);
                }
                PatNode::Some(inner) | PatNode::Ok(inner) | PatNode::Err(inner) => {
                    stack.push(inner)
                }
                PatNode::Tuple { start, len } => {
                    for &p in self.ir.pat_slice(start, len).iter().rev() {
                        stack.push(p);
                    }
                }
                PatNode::Record { start, len } => {
                    for &(_, p) in self.ir.pat_field_slice(start, len).iter().rev() {
                        stack.push(p);
                    }
                }
                PatNode::Variant {
                    payload: Some(inner),
                    ..
                } => stack.push(inner),
                PatNode::As(name, origin, inner) => {
                    let pos = self.ir.pat_pos(id);
                    self.bind(name, origin, pos)?;
                    stack.push(inner);
                }
                PatNode::Or { start, len } => {
                    if let Some(&first) = self.ir.pat_slice(start, len).first() {
                        stack.push(first);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn push_body_tasks<'s>(&self, body_items: &[Item<'s>], stack: &mut Vec<ExprTask<'s>>) {
        debug_assert!(!body_items.is_empty());
        if body_items.len() == 1 {
            stack.push(ExprTask::Visit(body_items[0]));
            return;
        }
        stack.push(ExprTask::BuildSeq {
            pos: body_items[0].node.pos,
            count: body_items.len(),
        });
        for item in body_items.iter().rev() {
            stack.push(ExprTask::Visit(*item));
        }
    }

    fn push_lambda_tasks<'s>(
        &mut self,
        pos: Pos,
        rest: &[Item<'s>],
        emit_expr: bool,
        stack: &mut Vec<ExprTask<'s>>,
    ) -> Res<()> {
        let [params_item, body_items @ ..] = rest else {
            return Err(Diagnostic::new(
                "fn takes a parameter vector and at least one body form",
                pos,
            ));
        };
        if body_items.is_empty() {
            return Err(Diagnostic::new(
                "fn takes a parameter vector and at least one body form",
                pos,
            ));
        }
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
        if let Some((h, hpos)) = params_item.hint {
            if self
                .ir
                .hint_contains_open_record(h, |n| self.aliases.alias_has_open(n))
            {
                return Err(Diagnostic::new(
                    "return type hint cannot contain `(open ...)`",
                    hpos,
                ));
            }
        }
        let param_items = items_with_mode(
            param_nodes,
            &mut self.ir,
            self.aliases,
            self.reserved.source,
            self.permissive,
        )?;
        let mut params = Vec::with_capacity(param_items.len());
        let mut desugared = Vec::new();
        for (idx, p) in param_items.into_iter().enumerate() {
            let ppos = p.node.pos;
            if p.quoted {
                return Err(Diagnostic::new("a parameter cannot be quoted", ppos));
            }
            match &p.node.kind {
                SyntaxKind::Symbol(name) if !name.contains('/') => {
                    let name_id = self.ir.intern_arc_str(Arc::clone(name));
                    params.push(ParamNode {
                        name: name_id,
                        origin: p.node.origin,
                        hint: p.hint.map(|(h, _)| h),
                        pos: ppos,
                    });
                }
                SyntaxKind::Symbol(_)
                | SyntaxKind::Map(_)
                | SyntaxKind::Vector(_)
                | SyntaxKind::List(_) => {
                    let pat = lower_pattern_with(
                        Item {
                            node: p.node,
                            hint: None,
                            quoted: false,
                        },
                        &mut self.ir,
                        self.aliases,
                        &mut self.enum_cache,
                        &mut self.opaque_enum_cache,
                        self.reserved.source,
                        self.permissive,
                        false,
                    )?;
                    if !self.ir.pat_is_irrefutable(pat) {
                        return Err(Diagnostic::new(
                            "parameter pattern must be irrefutable (_, a name, a tuple, or a record)",
                            self.ir.pat_pos(pat),
                        ));
                    }
                    let synth = self.ir.intern_str(&format!("$param_{idx}"));
                    params.push(ParamNode {
                        name: synth,
                        origin: SymbolOrigin::User,
                        hint: p.hint.map(|(h, _)| h),
                        pos: ppos,
                    });
                    desugared.push((pat, synth, ppos));
                }
                _ => {
                    return Err(Diagnostic::new(
                        "a parameter must be a plain name or an irrefutable pattern",
                        ppos,
                    ));
                }
            }
        }
        for body_item in body_items {
            forbid_hint(body_item)?;
        }
        if !self.permissive {
            let mut roots: Vec<HintId> = params.iter().filter_map(|p| p.hint).collect();
            if let Some((h, _)) = params_item.hint {
                roots.push(h);
            }
            if !roots.is_empty() {
                let mut type_vars = BTreeSet::new();
                let mut eff_vars = BTreeSet::new();
                self.ir
                    .hint_collect_vars(&roots, &mut type_vars, &mut eff_vars);
                if let Some(&dup) = type_vars.intersection(&eff_vars).next() {
                    return Err(Diagnostic::new(
                        format!(
                            "`{}` cannot be used as both a type variable and an effect row variable in the same fn",
                            self.ir.str(dup)
                        ),
                        pos,
                    ));
                }
            }
        }
        let mark = self.locals.len();
        for p in &params {
            self.bind(p.name, p.origin, p.pos)?;
        }
        for &(pat, _, _) in &desugared {
            self.bind_pat(pat)?;
        }
        stack.push(ExprTask::BuildLambda {
            pos,
            params,
            desugared,
            ret_hint: params_item.hint.map(|(h, _)| h),
            emit_expr,
        });
        stack.push(ExprTask::TruncateLocals(mark));
        self.push_body_tasks(body_items, stack);
        Ok(())
    }

    fn run<'s>(&mut self, mut stack: Vec<ExprTask<'s>>, root_pos: Pos) -> Res<()> {
        while let Some(task) = stack.pop() {
            self.ir.charge_budget(self.budget).map_err(|_| {
                Diagnostic::new("declaration exceeds compile memory budget", root_pos)
            })?;
            match task {
                ExprTask::TruncateLocals(mark) => {
                    self.truncate_locals(mark);
                }
                ExprTask::BindPat(pat_id) => {
                    self.bind_pat(pat_id)?;
                }
                ExprTask::BindPairStart {
                    pat_item,
                    val_item,
                    is_loop,
                } => {
                    let pat = lower_pattern_with(
                        pat_item,
                        &mut self.ir,
                        self.aliases,
                        &mut self.enum_cache,
                        &mut self.opaque_enum_cache,
                        self.reserved.source,
                        self.permissive,
                        false,
                    )?;
                    if !self.ir.pat_is_irrefutable(pat) {
                        let msg = if is_loop {
                            "loop binding must be an irrefutable pattern (_, a name, a tuple, or a record)"
                        } else {
                            "let binding must be an irrefutable pattern (_, a name, a tuple, or a record)"
                        };
                        return Err(Diagnostic::new(msg, self.ir.pat_pos(pat)));
                    }
                    self.pat_stack.push(pat);
                    stack.push(ExprTask::BindPat(pat));
                    stack.push(ExprTask::Visit(val_item));
                }
                ExprTask::ArmStart {
                    pat_item,
                    guard_item,
                    body_item,
                    allow_or,
                } => {
                    let pat = lower_pattern_with(
                        pat_item,
                        &mut self.ir,
                        self.aliases,
                        &mut self.enum_cache,
                        &mut self.opaque_enum_cache,
                        self.reserved.source,
                        self.permissive,
                        allow_or,
                    )?;
                    self.pat_stack.push(pat);
                    let mark = self.locals.len();
                    stack.push(ExprTask::TruncateLocals(mark));
                    stack.push(ExprTask::Visit(body_item));
                    if let Some(guard) = guard_item {
                        stack.push(ExprTask::Visit(guard));
                    }
                    stack.push(ExprTask::BindPat(pat));
                }
                ExprTask::Visit(item) => {
                    self.visit_expr(item, &mut stack)?;
                }
                ExprTask::BuildList { pos, len } => {
                    let start = self.expr_stack.len() - len;
                    let elems: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let (es, el) = self.ir.push_expr_slice(&elems);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::List {
                            elems_start: es,
                            elems_len: el,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildSet { pos, len } => {
                    let start = self.expr_stack.len() - len;
                    let elems: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let (es, el) = self.ir.push_expr_slice(&elems);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Set {
                            elems_start: es,
                            elems_len: el,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildTuple { pos, len } => {
                    let start = self.expr_stack.len() - len;
                    let elems: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let (es, el) = self.ir.push_expr_slice(&elems);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Tuple {
                            elems_start: es,
                            elems_len: el,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildMap { pos, pairs } => {
                    let start = self.expr_stack.len() - pairs * 2;
                    let flat: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let mut out = Vec::with_capacity(pairs);
                    for &[k, v] in flat.as_chunks::<2>().0 {
                        out.push((k, v));
                    }
                    let (ps, pl) = self.ir.push_expr_pair_slice(&out);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Map {
                            pairs_start: ps,
                            pairs_len: pl,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildRecord { pos, fields } => {
                    let n = fields.len();
                    let start = self.expr_stack.len() - n;
                    let vals: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let pairs: Vec<(StrId, ExprId)> = fields.into_iter().zip(vals).collect();
                    let (fs, fl) = self.ir.push_field_expr_slice(&pairs);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Record {
                            fields_start: fs,
                            fields_len: fl,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildCall { pos, len } => {
                    let start = self.expr_stack.len() - len;
                    let args: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let (as_start, as_len) = self.ir.push_expr_slice(&args);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Call {
                            args_start: as_start,
                            args_len: as_len,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildRecur { pos, len } => {
                    let start = self.expr_stack.len() - len;
                    let args: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let (as_start, as_len) = self.ir.push_expr_slice(&args);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Recur {
                            args_start: as_start,
                            args_len: as_len,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildIf(pos) => {
                    let else_br = self.expr_stack.pop().expect("if else");
                    let then_br = self.expr_stack.pop().expect("if then");
                    let cond = self.expr_stack.pop().expect("if cond");
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::If {
                            cond,
                            then_br,
                            else_br,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildFail(pos) => {
                    let arg = self.expr_stack.pop().expect("fail arg");
                    self.expr_stack
                        .push(self.ir.push_expr(ExprNode::Fail(arg), pos));
                }
                ExprTask::BuildFinally(pos) => {
                    let cleanup = self.expr_stack.pop().expect("finally cleanup");
                    let body = self.expr_stack.pop().expect("finally body");
                    self.expr_stack
                        .push(self.ir.push_expr(ExprNode::Finally { body, cleanup }, pos));
                }
                ExprTask::BuildWith { pos, ops } => {
                    let body = self.expr_stack.pop().expect("with body");
                    let n = ops.len();
                    let start = self.expr_stack.len() - n;
                    let handler_exprs: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let handlers: Vec<WithHandler> = ops
                        .into_iter()
                        .zip(handler_exprs)
                        .map(|((op, op_pos), handler)| WithHandler {
                            op,
                            op_pos,
                            handler,
                        })
                        .collect();
                    let (handlers_start, handlers_len) = self.ir.push_with_handler_slice(&handlers);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::With {
                            handlers_start,
                            handlers_len,
                            body,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildTry(pos) => {
                    let arg = self.expr_stack.pop().expect("try arg");
                    self.expr_stack
                        .push(self.ir.push_expr(ExprNode::Try(arg), pos));
                }
                ExprTask::BuildLazy(pos) => {
                    let inner = self.expr_stack.pop().expect("lazy expr");
                    self.expr_stack
                        .push(self.ir.push_expr(ExprNode::Lazy(inner), pos));
                }
                ExprTask::BuildDecode { pos, hint } => {
                    let expr = self.expr_stack.pop().expect("decode arg");
                    self.expr_stack
                        .push(self.ir.push_expr(ExprNode::Decode { hint, expr }, pos));
                }
                ExprTask::BuildEncode(pos) => {
                    let expr = self.expr_stack.pop().expect("encode arg");
                    self.expr_stack
                        .push(self.ir.push_expr(ExprNode::Encode(expr), pos));
                }
                ExprTask::BuildGetField { pos, field } => {
                    let target = self.expr_stack.pop().expect("get field target");
                    self.expr_stack
                        .push(self.ir.push_expr(ExprNode::GetField { target, field }, pos));
                }
                ExprTask::BuildSetFields { pos, fields } => {
                    let target = self.expr_stack.pop().expect("set fields target");
                    let n = fields.len();
                    let start = self.expr_stack.len() - n;
                    let vals: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let updates: Vec<(StrId, ExprId)> = fields.into_iter().zip(vals).collect();
                    let (us, ul) = self.ir.push_field_expr_slice(&updates);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::SetFields {
                            target,
                            updates_start: us,
                            updates_len: ul,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildUpdateField { pos, field } => {
                    let func = self.expr_stack.pop().expect("update field fn");
                    let target = self.expr_stack.pop().expect("update field target");
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::UpdateField {
                            target,
                            field,
                            func,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildVariantPayload { pos, enum_id, tag } => {
                    let payload = self.expr_stack.pop().expect("variant payload");
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Variant {
                            enum_id,
                            tag,
                            payload: Some(payload),
                        },
                        pos,
                    ));
                }
                ExprTask::BuildLet { pos, count } => {
                    let body = self.expr_stack.pop().expect("let body");
                    let e_start = self.expr_stack.len() - count;
                    let vals: Vec<ExprId> = self.expr_stack.drain(e_start..).collect();
                    let p_start = self.pat_stack.len() - count;
                    let pats: Vec<PatId> = self.pat_stack.drain(p_start..).collect();
                    let binds: Vec<(PatId, ExprId)> = pats.into_iter().zip(vals).collect();
                    let (bs, bl) = self.ir.push_pat_expr_slice(&binds);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Let {
                            binds_start: bs,
                            binds_len: bl,
                            body,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildSeq { pos, count } => {
                    let start = self.expr_stack.len() - count;
                    let mut exprs: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let body = exprs.pop().expect("seq body");
                    let binds: Vec<(PatId, ExprId)> = exprs
                        .into_iter()
                        .map(|val| {
                            let vpos = self.ir.expr_pos(val);
                            let wild = self.ir.push_pat(PatNode::Wild, vpos);
                            (wild, val)
                        })
                        .collect();
                    let (bs, bl) = self.ir.push_pat_expr_slice(&binds);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Let {
                            binds_start: bs,
                            binds_len: bl,
                            body,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildLoop { pos, count } => {
                    let body = self.expr_stack.pop().expect("loop body");
                    let e_start = self.expr_stack.len() - count;
                    let vals: Vec<ExprId> = self.expr_stack.drain(e_start..).collect();
                    let p_start = self.pat_stack.len() - count;
                    let pats: Vec<PatId> = self.pat_stack.drain(p_start..).collect();
                    let binds: Vec<(PatId, ExprId)> = pats.into_iter().zip(vals).collect();
                    let (bs, bl) = self.ir.push_pat_expr_slice(&binds);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Loop {
                            binds_start: bs,
                            binds_len: bl,
                            body,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildMatch { pos, arm_has_guard } => {
                    let expr_count: usize =
                        arm_has_guard.iter().map(|&g| if g { 2 } else { 1 }).sum();
                    let e_start = self.expr_stack.len() - expr_count;
                    let arm_exprs: Vec<ExprId> = self.expr_stack.drain(e_start..).collect();
                    let p_start = self.pat_stack.len() - arm_has_guard.len();
                    let pats: Vec<PatId> = self.pat_stack.drain(p_start..).collect();
                    let scrutinee = self.expr_stack.pop().expect("match scrutinee");
                    let mut expr_iter = arm_exprs.into_iter();
                    let mut match_arms = Vec::with_capacity(arm_has_guard.len());
                    for (pat, has_guard) in pats.into_iter().zip(arm_has_guard) {
                        let guard = if has_guard {
                            Some(expr_iter.next().expect("match guard"))
                        } else {
                            None
                        };
                        let body = expr_iter.next().expect("match body");
                        match_arms.push(MatchArm { pat, guard, body });
                    }
                    let (as_start, as_len) = self.ir.push_match_arm_slice(&match_arms);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Match {
                            scrutinee,
                            arms_start: as_start,
                            arms_len: as_len,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildRecover { pos, arms } => {
                    let e_start = self.expr_stack.len() - arms;
                    let handlers: Vec<ExprId> = self.expr_stack.drain(e_start..).collect();
                    let p_start = self.pat_stack.len() - arms;
                    let pats: Vec<PatId> = self.pat_stack.drain(p_start..).collect();
                    let body = self.expr_stack.pop().expect("recover body");
                    let pairs: Vec<(PatId, ExprId)> = pats.into_iter().zip(handlers).collect();
                    let (as_start, as_len) = self.ir.push_pat_expr_slice(&pairs);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Recover {
                            body,
                            arms_start: as_start,
                            arms_len: as_len,
                        },
                        pos,
                    ));
                }
                ExprTask::BuildCond { clauses } => {
                    let start = self.expr_stack.len() - clauses * 2;
                    let flat: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let default = self.expr_stack.pop().expect("cond default");
                    let mut pairs = Vec::with_capacity(clauses);
                    for &[c, t] in flat.as_chunks::<2>().0 {
                        pairs.push((c, t));
                    }
                    let first_pos = self.ir.expr_pos(pairs[0].0);
                    let (cs, cl) = self.ir.push_expr_pair_slice(&pairs);
                    self.expr_stack.push(self.ir.push_expr(
                        ExprNode::Cond {
                            clauses_start: cs,
                            clauses_len: cl,
                            default,
                        },
                        first_pos,
                    ));
                }
                ExprTask::BuildLogic {
                    init_len,
                    is_and,
                    last_pos,
                } => {
                    let start = self.expr_stack.len() - init_len;
                    let init_exprs: Vec<ExprId> = self.expr_stack.drain(start..).collect();
                    let last_expr = self.expr_stack.pop().expect("logic last");
                    let t_true = self.ir.push_expr(ExprNode::Bool(true), last_pos);
                    let t_false = self.ir.push_expr(ExprNode::Bool(false), last_pos);
                    let default = self.ir.push_expr(
                        ExprNode::If {
                            cond: last_expr,
                            then_br: t_true,
                            else_br: t_false,
                        },
                        last_pos,
                    );
                    if init_exprs.is_empty() {
                        self.expr_stack.push(default);
                    } else {
                        let mut clauses = Vec::with_capacity(init_exprs.len());
                        for test in init_exprs {
                            let tpos = self.ir.expr_pos(test);
                            if is_and {
                                let b_false1 = self.ir.push_expr(ExprNode::Bool(false), tpos);
                                let b_true = self.ir.push_expr(ExprNode::Bool(true), tpos);
                                let failed = self.ir.push_expr(
                                    ExprNode::If {
                                        cond: test,
                                        then_br: b_false1,
                                        else_br: b_true,
                                    },
                                    tpos,
                                );
                                let b_false2 = self.ir.push_expr(ExprNode::Bool(false), tpos);
                                clauses.push((failed, b_false2));
                            } else {
                                let b_true = self.ir.push_expr(ExprNode::Bool(true), tpos);
                                clauses.push((test, b_true));
                            }
                        }
                        let first_pos = self.ir.expr_pos(clauses[0].0);
                        let (cs, cl) = self.ir.push_expr_pair_slice(&clauses);
                        self.expr_stack.push(self.ir.push_expr(
                            ExprNode::Cond {
                                clauses_start: cs,
                                clauses_len: cl,
                                default,
                            },
                            first_pos,
                        ));
                    }
                }
                ExprTask::BuildLambda {
                    pos,
                    params,
                    desugared,
                    ret_hint,
                    emit_expr,
                } => {
                    let mut body = self.expr_stack.pop().expect("lambda body");
                    if !desugared.is_empty() {
                        let mut binds = Vec::with_capacity(desugared.len());
                        for (pat, synth, ppos) in desugared {
                            let v = self
                                .ir
                                .push_expr(ExprNode::Var(synth, SymbolOrigin::User), ppos);
                            binds.push((pat, v));
                        }
                        let (bs, bl) = self.ir.push_pat_expr_slice(&binds);
                        body = self.ir.push_expr(
                            ExprNode::Let {
                                binds_start: bs,
                                binds_len: bl,
                                body,
                            },
                            pos,
                        );
                    }
                    let (ps, pl) = self.ir.push_params(&params);
                    let lam_id = self.ir.push_lambda(LambdaNode {
                        params_start: ps,
                        params_len: pl,
                        body,
                        ret_hint,
                        pos,
                    });
                    if emit_expr {
                        self.expr_stack
                            .push(self.ir.push_expr(ExprNode::Lambda(lam_id), pos));
                    } else {
                        self.root_lambda = Some(lam_id);
                    }
                }
            }
        }
        Ok(())
    }

    fn visit_expr<'s>(&mut self, item: Item<'s>, stack: &mut Vec<ExprTask<'s>>) -> Res<()> {
        forbid_hint(&item)?;
        let pos = item.node.pos;
        if item.quoted {
            stack.push(ExprTask::BuildLazy(pos));
            stack.push(ExprTask::Visit(Item {
                node: item.node,
                hint: None,
                quoted: false,
            }));
            return Ok(());
        }
        match &item.node.kind {
            SyntaxKind::Int(n) => {
                self.expr_stack
                    .push(self.ir.push_expr(ExprNode::Int(*n), pos));
            }
            SyntaxKind::Float(x) => {
                self.expr_stack
                    .push(self.ir.push_expr(ExprNode::Float(x.to_bits()), pos));
            }
            SyntaxKind::Unit => {
                self.expr_stack.push(self.ir.push_expr(ExprNode::Unit, pos));
            }
            SyntaxKind::Nil => {
                self.expr_stack.push(self.ir.push_expr(ExprNode::Nil, pos));
            }
            SyntaxKind::Bool(b) => {
                self.expr_stack
                    .push(self.ir.push_expr(ExprNode::Bool(*b), pos));
            }
            SyntaxKind::Char(c) => {
                self.expr_stack
                    .push(self.ir.push_expr(ExprNode::Char(*c), pos));
            }
            SyntaxKind::Str(s) => {
                let sid = self.ir.intern_arc_str(Arc::clone(s));
                self.expr_stack
                    .push(self.ir.push_expr(ExprNode::Text(sid), pos));
            }
            SyntaxKind::Set(nodes) => {
                let members = items_with_mode(
                    nodes,
                    &mut self.ir,
                    self.aliases,
                    self.reserved.source,
                    self.permissive,
                )?;
                stack.push(ExprTask::BuildSet {
                    pos,
                    len: members.len(),
                });
                for m in members.into_iter().rev() {
                    stack.push(ExprTask::Visit(m));
                }
            }
            SyntaxKind::Vector(nodes) => {
                let elems = items_with_mode(
                    nodes,
                    &mut self.ir,
                    self.aliases,
                    self.reserved.source,
                    self.permissive,
                )?;
                stack.push(ExprTask::BuildList {
                    pos,
                    len: elems.len(),
                });
                for elem in elems.into_iter().rev() {
                    stack.push(ExprTask::Visit(elem));
                }
            }
            SyntaxKind::Map(entries) => {
                self.visit_record(entries, pos, stack)?;
            }
            SyntaxKind::Symbol(name) => {
                if item.node.origin != SymbolOrigin::Prelude
                    && !self.is_bound_for(name, item.node.origin)
                {
                    match lookup_enum_variant(name, self.aliases, self.reserved.source) {
                        EnumLookup::NotEnum => {}
                        EnumLookup::Private {
                            enum_name,
                            owner_source,
                        } => {
                            return Err(Diagnostic::new(
                                format!("type `{enum_name}` is private to `{owner_source}`"),
                                pos,
                            ));
                        }
                        EnumLookup::UnknownVariant { enum_name, tag } => {
                            return Err(Diagnostic::new(
                                format!("unknown variant `{enum_name}/{tag}`"),
                                pos,
                            ));
                        }
                        EnumLookup::Found {
                            alias_enum_id,
                            tag,
                            has_payload: false,
                        } => {
                            let enum_id = copy_enum_to_ir(
                                self.aliases.ir(),
                                alias_enum_id,
                                &mut self.ir,
                                &mut self.enum_cache,
                            );
                            let tag_id = self.ir.intern_arc_str(tag);
                            self.expr_stack.push(self.ir.push_expr(
                                ExprNode::Variant {
                                    enum_id,
                                    tag: tag_id,
                                    payload: None,
                                },
                                pos,
                            ));
                            return Ok(());
                        }
                        EnumLookup::Found {
                            alias_enum_id,
                            tag,
                            has_payload: true,
                        } => {
                            let enum_id = copy_enum_to_ir(
                                self.aliases.ir(),
                                alias_enum_id,
                                &mut self.ir,
                                &mut self.enum_cache,
                            );
                            let tag_id = self.ir.intern_arc_str(tag);
                            let param_name = self.ir.intern_str("$payload");
                            let var_expr = self
                                .ir
                                .push_expr(ExprNode::Var(param_name, SymbolOrigin::User), pos);
                            let body = self.ir.push_expr(
                                ExprNode::Variant {
                                    enum_id,
                                    tag: tag_id,
                                    payload: Some(var_expr),
                                },
                                pos,
                            );
                            let (ps, pl) = self.ir.push_params(&[ParamNode {
                                name: param_name,
                                origin: SymbolOrigin::User,
                                hint: None,
                                pos,
                            }]);
                            let lam_id = self.ir.push_lambda(LambdaNode {
                                params_start: ps,
                                params_len: pl,
                                body,
                                ret_hint: None,
                                pos,
                            });
                            self.expr_stack
                                .push(self.ir.push_expr(ExprNode::Lambda(lam_id), pos));
                            return Ok(());
                        }
                    }
                    match lookup_script_opaque(name, self.aliases, self.reserved.source) {
                        ScriptOpaqueLookup::NotOpaque => {}
                        ScriptOpaqueLookup::PrivateTo(def_src) => {
                            return Err(Diagnostic::new(
                                format!(
                                    "opaque type `{name}` can only be constructed in `{def_src}`"
                                ),
                                pos,
                            ));
                        }
                        ScriptOpaqueLookup::Visible {
                            alias_name_id,
                            underlying,
                            def_pos,
                        } => {
                            let (enum_id, tag_id) = copy_script_opaque_enum_to_ir(
                                self.aliases.ir(),
                                alias_name_id,
                                underlying,
                                def_pos,
                                &mut self.ir,
                                &mut self.opaque_enum_cache,
                            );
                            let param_name = self.ir.intern_str("$payload");
                            let var_expr = self
                                .ir
                                .push_expr(ExprNode::Var(param_name, SymbolOrigin::User), pos);
                            let body = self.ir.push_expr(
                                ExprNode::Variant {
                                    enum_id,
                                    tag: tag_id,
                                    payload: Some(var_expr),
                                },
                                pos,
                            );
                            let (ps, pl) = self.ir.push_params(&[ParamNode {
                                name: param_name,
                                origin: SymbolOrigin::User,
                                hint: None,
                                pos,
                            }]);
                            let lam_id = self.ir.push_lambda(LambdaNode {
                                params_start: ps,
                                params_len: pl,
                                body,
                                ret_hint: None,
                                pos,
                            });
                            self.expr_stack
                                .push(self.ir.push_expr(ExprNode::Lambda(lam_id), pos));
                            return Ok(());
                        }
                    }
                    if let Some(free) = &mut self.free_symbols {
                        free.insert(name.to_string());
                    }
                }
                let sid = self.ir.intern_arc_str(Arc::clone(name));
                self.expr_stack
                    .push(self.ir.push_expr(ExprNode::Var(sid, item.node.origin), pos));
            }
            SyntaxKind::Key(raw) => {
                let field = keyword_name(raw, pos)?;
                let field_id = self.ir.intern_arc_str(field);
                let param_name = self.ir.intern_str("$rec");
                let var_expr = self
                    .ir
                    .push_expr(ExprNode::Var(param_name, SymbolOrigin::User), pos);
                let body = self.ir.push_expr(
                    ExprNode::GetField {
                        target: var_expr,
                        field: field_id,
                    },
                    pos,
                );
                let (ps, pl) = self.ir.push_params(&[ParamNode {
                    name: param_name,
                    origin: SymbolOrigin::User,
                    hint: None,
                    pos,
                }]);
                let lam_id = self.ir.push_lambda(LambdaNode {
                    params_start: ps,
                    params_len: pl,
                    body,
                    ret_hint: None,
                    pos,
                });
                self.expr_stack
                    .push(self.ir.push_expr(ExprNode::Lambda(lam_id), pos));
            }
            SyntaxKind::List(children) => {
                self.visit_list_form(children, pos, stack)?;
            }
            SyntaxKind::Quote(inner) => {
                stack.push(ExprTask::BuildLazy(pos));
                stack.push(ExprTask::Visit(Item {
                    node: inner,
                    hint: None,
                    quoted: false,
                }));
            }
            SyntaxKind::Unsupported => {
                return Err(Diagnostic::new("this literal is not supported", pos));
            }
        }
        Ok(())
    }

    fn visit_record<'s>(
        &mut self,
        entries: &'s [(Syntax, Syntax)],
        pos: Pos,
        stack: &mut Vec<ExprTask<'s>>,
    ) -> Res<()> {
        if entries.is_empty() {
            self.expr_stack.push(self.ir.push_expr(
                ExprNode::Record {
                    fields_start: 0,
                    fields_len: 0,
                },
                pos,
            ));
            return Ok(());
        }
        let mut seen: BTreeSet<StrId> = BTreeSet::new();
        let mut fields = Vec::with_capacity(entries.len());
        for (k, _) in entries {
            let SyntaxKind::Key(raw) = &k.kind else {
                return Err(Diagnostic::new(
                    "record literal keys must be `:keyword` labels; use `(hmap k v ...)` for maps",
                    k.pos,
                ));
            };
            let field = keyword_name(raw, k.pos)?;
            let field_id = self.ir.intern_arc_str(field);
            if !seen.insert(field_id) {
                return Err(Diagnostic::new(
                    format!("duplicate record field `:{}`", self.ir.str(field_id)),
                    k.pos,
                ));
            }
            fields.push(field_id);
        }
        stack.push(ExprTask::BuildRecord { pos, fields });
        for (_, v) in entries.iter().rev() {
            stack.push(ExprTask::Visit(Item {
                node: v,
                hint: None,
                quoted: false,
            }));
        }
        Ok(())
    }

    fn try_record_assoc<'s>(
        &mut self,
        rest: &[Item<'s>],
        pos: Pos,
        stack: &mut Vec<ExprTask<'s>>,
    ) -> Res<bool> {
        if rest.len() < 2 {
            return Ok(false);
        }
        let kv = &rest[1..];
        let any_kw = kv.iter().step_by(2).any(|item| {
            matches!(&item.node.kind, SyntaxKind::Key(_)) && !item.quoted && item.hint.is_none()
        });
        if !any_kw {
            return Ok(false);
        }
        if !kv.len().is_multiple_of(2) {
            return Err(Diagnostic::new(
                "assoc expects a record followed by one or more :field value pairs",
                pos,
            ));
        }
        let mut seen: BTreeSet<StrId> = BTreeSet::new();
        let mut fields = Vec::with_capacity(kv.len() / 2);
        let mut vals = Vec::with_capacity(kv.len() / 2);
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
            let field_id = self.ir.intern_arc_str(field);
            if !seen.insert(field_id) {
                return Err(Diagnostic::new(
                    format!("duplicate field `:{}` in assoc", self.ir.str(field_id)),
                    k.node.pos,
                ));
            }
            fields.push(field_id);
            vals.push(*v);
        }
        stack.push(ExprTask::BuildSetFields { pos, fields });
        stack.push(ExprTask::Visit(rest[0]));
        for v in vals.into_iter().rev() {
            stack.push(ExprTask::Visit(v));
        }
        Ok(true)
    }

    fn try_record_update<'s>(
        &mut self,
        rest: &[Item<'s>],
        pos: Pos,
        stack: &mut Vec<ExprTask<'s>>,
    ) -> Res<bool> {
        if rest.len() < 2 {
            return Ok(false);
        }
        let key_item = &rest[1];
        let SyntaxKind::Key(raw) = &key_item.node.kind else {
            return Ok(false);
        };
        if key_item.quoted || key_item.hint.is_some() {
            return Ok(false);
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
        let field_id = self.ir.intern_arc_str(field);
        stack.push(ExprTask::BuildUpdateField {
            pos,
            field: field_id,
        });
        stack.push(ExprTask::Visit(rest[2]));
        stack.push(ExprTask::Visit(rest[0]));
        Ok(true)
    }

    fn visit_list_form<'s>(
        &mut self,
        children: &'s [Syntax],
        pos: Pos,
        stack: &mut Vec<ExprTask<'s>>,
    ) -> Res<()> {
        if let Some(literal) = syntax_literal_form(children, pos, &mut self.ir)? {
            self.expr_stack.push(literal);
            return Ok(());
        }
        let items = items_with_mode(
            children,
            &mut self.ir,
            self.aliases,
            self.reserved.source,
            self.permissive,
        )?;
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
            let field_id = self.ir.intern_arc_str(field);
            stack.push(ExprTask::BuildGetField {
                pos,
                field: field_id,
            });
            stack.push(ExprTask::Visit(*target));
            return Ok(());
        }
        if let (SyntaxKind::Symbol(head), false, None) =
            (&first.node.kind, first.quoted, &first.hint)
        {
            match head.as_ref() {
                "fn" => return self.push_lambda_tasks(pos, rest, true, stack),
                "syntax/meta" => {
                    return Err(Diagnostic::new(
                        "`syntax/meta` is only allowed at the top level of a function declaration",
                        pos,
                    ));
                }
                "let" => {
                    let [bindings, body_items @ ..] = rest else {
                        return Err(Diagnostic::new(
                            "let takes a binding vector and at least one body form",
                            pos,
                        ));
                    };
                    if body_items.is_empty() {
                        return Err(Diagnostic::new(
                            "let takes a binding vector and at least one body form",
                            pos,
                        ));
                    }
                    let SyntaxKind::Vector(nodes) = &bindings.node.kind else {
                        return Err(Diagnostic::new(
                            "let needs a binding vector like [a 1]",
                            bindings.node.pos,
                        ));
                    };
                    let pairs = items_with_mode(
                        nodes,
                        &mut self.ir,
                        self.aliases,
                        self.reserved.source,
                        self.permissive,
                    )?;
                    if !pairs.len().is_multiple_of(2) {
                        return Err(Diagnostic::new(
                            "let bindings come in name and value pairs",
                            bindings.node.pos,
                        ));
                    }
                    let count = pairs.len() / 2;
                    let mark = self.locals.len();
                    stack.push(ExprTask::BuildLet { pos, count });
                    stack.push(ExprTask::TruncateLocals(mark));
                    self.push_body_tasks(body_items, stack);
                    for &[pat_item, val_item] in pairs.as_chunks::<2>().0.iter().rev() {
                        stack.push(ExprTask::BindPairStart {
                            pat_item,
                            val_item,
                            is_loop: false,
                        });
                    }
                    return Ok(());
                }
                "loop" => {
                    let [bindings, body_items @ ..] = rest else {
                        return Err(Diagnostic::new(
                            "loop takes a binding vector and at least one body form",
                            pos,
                        ));
                    };
                    if body_items.is_empty() {
                        return Err(Diagnostic::new(
                            "loop takes a binding vector and at least one body form",
                            pos,
                        ));
                    }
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
                    let pairs = items_with_mode(
                        nodes,
                        &mut self.ir,
                        self.aliases,
                        self.reserved.source,
                        self.permissive,
                    )?;
                    if !pairs.len().is_multiple_of(2) {
                        return Err(Diagnostic::new(
                            "loop bindings come in pattern and value pairs",
                            bindings.node.pos,
                        ));
                    }
                    let count = pairs.len() / 2;
                    let mark = self.locals.len();
                    stack.push(ExprTask::BuildLoop { pos, count });
                    stack.push(ExprTask::TruncateLocals(mark));
                    self.push_body_tasks(body_items, stack);
                    for &[pat_item, val_item] in pairs.as_chunks::<2>().0.iter().rev() {
                        stack.push(ExprTask::BindPairStart {
                            pat_item,
                            val_item,
                            is_loop: true,
                        });
                    }
                    return Ok(());
                }
                "recur" => {
                    stack.push(ExprTask::BuildRecur {
                        pos,
                        len: rest.len(),
                    });
                    for item in rest.iter().rev() {
                        stack.push(ExprTask::Visit(*item));
                    }
                    return Ok(());
                }
                "if" => {
                    let [c, t, f] = rest else {
                        return Err(Diagnostic::new(
                            "if takes a test, a then branch and an else branch",
                            pos,
                        ));
                    };
                    stack.push(ExprTask::BuildIf(pos));
                    stack.push(ExprTask::Visit(*f));
                    stack.push(ExprTask::Visit(*t));
                    stack.push(ExprTask::Visit(*c));
                    return Ok(());
                }
                "cond" => {
                    if rest.is_empty() || !rest.len().is_multiple_of(2) {
                        return Err(Diagnostic::new(
                            "cond takes test and result pairs ending in `:else`",
                            pos,
                        ));
                    }
                    let mut pairs: Vec<&[Item<'s>]> = rest.chunks(2).collect();
                    let Some(last) = pairs.pop() else {
                        return Err(Diagnostic::new("cond needs a final `:else` clause", pos));
                    };
                    if !is_else(&last[0]) {
                        return Err(Diagnostic::new(
                            "cond needs a final `:else` clause",
                            last[0].node.pos,
                        ));
                    }
                    if pairs.is_empty() {
                        stack.push(ExprTask::Visit(last[1]));
                        return Ok(());
                    }
                    stack.push(ExprTask::BuildCond {
                        clauses: pairs.len(),
                    });
                    for pair in pairs.into_iter().rev() {
                        stack.push(ExprTask::Visit(pair[1]));
                        stack.push(ExprTask::Visit(pair[0]));
                    }
                    stack.push(ExprTask::Visit(last[1]));
                    return Ok(());
                }
                "match" => {
                    let Some((scrutinee, arms)) = rest.split_first() else {
                        return Err(Diagnostic::new("match needs a value to match on", pos));
                    };
                    if arms.is_empty() {
                        return Err(Diagnostic::new(
                            "match takes a value, then pattern and result pairs",
                            pos,
                        ));
                    }
                    let mut parsed_arms: Vec<(Item<'s>, Option<Item<'s>>, Item<'s>)> = Vec::new();
                    let mut i = 0;
                    while i < arms.len() {
                        let pat_item = arms[i];
                        if i + 1 >= arms.len() {
                            return Err(Diagnostic::new(
                                "match arm is missing a result expression",
                                pat_item.node.pos,
                            ));
                        }
                        if is_when(&arms[i + 1]) {
                            let when_pos = arms[i + 1].node.pos;
                            if i + 2 >= arms.len() {
                                return Err(Diagnostic::new(
                                    "match `:when` guard is missing a condition expression",
                                    when_pos,
                                ));
                            }
                            if i + 3 >= arms.len() {
                                return Err(Diagnostic::new(
                                    "match `:when` arm is missing a result expression",
                                    when_pos,
                                ));
                            }
                            parsed_arms.push((pat_item, Some(arms[i + 2]), arms[i + 3]));
                            i += 4;
                        } else {
                            parsed_arms.push((pat_item, None, arms[i + 1]));
                            i += 2;
                        }
                    }
                    let arm_has_guard: Vec<bool> =
                        parsed_arms.iter().map(|(_, g, _)| g.is_some()).collect();
                    stack.push(ExprTask::BuildMatch { pos, arm_has_guard });
                    for (pat_item, guard_item, body_item) in parsed_arms.into_iter().rev() {
                        stack.push(ExprTask::ArmStart {
                            pat_item,
                            guard_item,
                            body_item,
                            allow_or: true,
                        });
                    }
                    stack.push(ExprTask::Visit(*scrutinee));
                    return Ok(());
                }
                "fail" => {
                    let [arg] = rest else {
                        return Err(Diagnostic::new(
                            format!("fail expects 1 argument, found {}", rest.len()),
                            pos,
                        ));
                    };
                    stack.push(ExprTask::BuildFail(pos));
                    stack.push(ExprTask::Visit(*arg));
                    return Ok(());
                }
                "recover" => {
                    let Some((expr, arms)) = rest.split_first() else {
                        return Err(Diagnostic::new("recover needs a body expression", pos));
                    };
                    if arms.is_empty() || !arms.len().is_multiple_of(2) {
                        return Err(Diagnostic::new(
                            "recover takes an expression, then pattern and result pairs",
                            pos,
                        ));
                    }
                    stack.push(ExprTask::BuildRecover {
                        pos,
                        arms: arms.len() / 2,
                    });
                    for &[pat_item, body_item] in arms.as_chunks::<2>().0.iter().rev() {
                        stack.push(ExprTask::ArmStart {
                            pat_item,
                            guard_item: None,
                            body_item,
                            allow_or: true,
                        });
                    }
                    stack.push(ExprTask::Visit(*expr));
                    return Ok(());
                }
                "finally" => {
                    let [expr, cleanup] = rest else {
                        return Err(Diagnostic::new(
                            format!("finally expects 2 arguments, found {}", rest.len()),
                            pos,
                        ));
                    };
                    stack.push(ExprTask::BuildFinally(pos));
                    stack.push(ExprTask::Visit(*cleanup));
                    stack.push(ExprTask::Visit(*expr));
                    return Ok(());
                }
                "with" => {
                    let [bindings, body_items @ ..] = rest else {
                        return Err(Diagnostic::new(
                            "with takes a handler vector and at least one body form",
                            pos,
                        ));
                    };
                    if body_items.is_empty() {
                        return Err(Diagnostic::new(
                            "with takes a handler vector and at least one body form",
                            pos,
                        ));
                    }
                    forbid_hint(bindings)?;
                    if bindings.quoted {
                        return Err(Diagnostic::new(
                            "the with handler vector cannot be quoted",
                            bindings.node.pos,
                        ));
                    }
                    let SyntaxKind::Vector(nodes) = &bindings.node.kind else {
                        return Err(Diagnostic::new(
                            "with needs a handler vector like [op (fn [...] ...)]",
                            bindings.node.pos,
                        ));
                    };
                    let pairs = items_with_mode(
                        nodes,
                        &mut self.ir,
                        self.aliases,
                        self.reserved.source,
                        self.permissive,
                    )?;
                    if pairs.is_empty() || !pairs.len().is_multiple_of(2) {
                        return Err(Diagnostic::new(
                            "with handlers come in one or more operation and function pairs",
                            bindings.node.pos,
                        ));
                    }
                    let mut ops: Vec<(StrId, Pos)> = Vec::with_capacity(pairs.len() / 2);
                    let mut seen_ops: BTreeSet<StrId> = BTreeSet::new();
                    let mut handler_exprs: Vec<Item<'s>> = Vec::with_capacity(pairs.len() / 2);
                    for &[op_item, fn_item] in pairs.as_chunks::<2>().0 {
                        forbid_hint(&op_item)?;
                        if op_item.quoted {
                            return Err(Diagnostic::new(
                                "with operation name cannot be quoted",
                                op_item.node.pos,
                            ));
                        }
                        let SyntaxKind::Symbol(op_name) = &op_item.node.kind else {
                            return Err(Diagnostic::new(
                                "with handler key must be an operation symbol",
                                op_item.node.pos,
                            ));
                        };
                        let op_id = self.ir.intern_arc_str(Arc::clone(op_name));
                        if !seen_ops.insert(op_id) {
                            return Err(Diagnostic::new(
                                format!("duplicate handler for operation `{op_name}` in with"),
                                op_item.node.pos,
                            ));
                        }
                        if let Some(free) = &mut self.free_symbols {
                            free.insert(op_name.to_string());
                        }
                        ops.push((op_id, op_item.node.pos));
                        handler_exprs.push(fn_item);
                    }
                    stack.push(ExprTask::BuildWith { pos, ops });
                    self.push_body_tasks(body_items, stack);
                    for fn_item in handler_exprs.into_iter().rev() {
                        stack.push(ExprTask::Visit(fn_item));
                    }
                    return Ok(());
                }
                "?" => {
                    let [arg] = rest else {
                        return Err(Diagnostic::new(
                            format!("? expects 1 argument, found {}", rest.len()),
                            pos,
                        ));
                    };
                    stack.push(ExprTask::BuildTry(pos));
                    stack.push(ExprTask::Visit(*arg));
                    return Ok(());
                }
                "decode" => {
                    let [ty_item, arg] = rest else {
                        return Err(Diagnostic::new(
                            format!("decode expects 2 arguments, found {}", rest.len()),
                            pos,
                        ));
                    };
                    forbid_hint(ty_item)?;
                    forbid_hint(arg)?;
                    let hint = lower_hint_with_mode(
                        ty_item.node,
                        &mut self.ir,
                        HintMode::Resolved {
                            aliases: self.aliases,
                            source: "",
                            permissive: self.permissive,
                        },
                    )?;
                    stack.push(ExprTask::BuildDecode { pos, hint });
                    stack.push(ExprTask::Visit(*arg));
                    return Ok(());
                }
                "encode" => {
                    let [arg] = rest else {
                        return Err(Diagnostic::new(
                            format!("encode expects 1 argument, found {}", rest.len()),
                            pos,
                        ));
                    };
                    forbid_hint(arg)?;
                    stack.push(ExprTask::BuildEncode(pos));
                    stack.push(ExprTask::Visit(*arg));
                    return Ok(());
                }
                "assoc" if !self.is_bound_for("assoc", first.node.origin) => {
                    if self.try_record_assoc(rest, pos, stack)? {
                        return Ok(());
                    }
                }
                "update" if !self.is_bound_for("update", first.node.origin) => {
                    if self.try_record_update(rest, pos, stack)? {
                        return Ok(());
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
                "and" | "or" => {
                    let Some((last, init)) = rest.split_last() else {
                        return Err(Diagnostic::new("and and or need at least one operand", pos));
                    };
                    stack.push(ExprTask::BuildLogic {
                        init_len: init.len(),
                        is_and: head.as_ref() == "and",
                        last_pos: last.node.pos,
                    });
                    for item in init.iter().rev() {
                        stack.push(ExprTask::Visit(*item));
                    }
                    stack.push(ExprTask::Visit(*last));
                    return Ok(());
                }
                "tuple" => {
                    if rest.len() < 2 {
                        return Err(Diagnostic::new(
                            "a tuple needs at least 2 elements: `(tuple a b ...)`",
                            pos,
                        ));
                    }
                    stack.push(ExprTask::BuildTuple {
                        pos,
                        len: rest.len(),
                    });
                    for elem in rest.iter().rev() {
                        stack.push(ExprTask::Visit(*elem));
                    }
                    return Ok(());
                }
                "hmap" => {
                    if !rest.len().is_multiple_of(2) {
                        return Err(Diagnostic::new(
                            "hmap takes an even number of key and value arguments",
                            pos,
                        ));
                    }
                    if rest.is_empty() {
                        self.expr_stack.push(self.ir.push_expr(
                            ExprNode::Map {
                                pairs_start: 0,
                                pairs_len: 0,
                            },
                            pos,
                        ));
                        return Ok(());
                    }
                    stack.push(ExprTask::BuildMap {
                        pos,
                        pairs: rest.len() / 2,
                    });
                    for &[k, v] in rest.as_chunks::<2>().0.iter().rev() {
                        stack.push(ExprTask::Visit(v));
                        stack.push(ExprTask::Visit(k));
                    }
                    return Ok(());
                }
                _ => {
                    if first.node.origin != SymbolOrigin::Prelude
                        && !self.is_bound_for(head, first.node.origin)
                    {
                        match lookup_enum_variant(head, self.aliases, self.reserved.source) {
                            EnumLookup::NotEnum => {}
                            EnumLookup::Private {
                                enum_name,
                                owner_source,
                            } => {
                                return Err(Diagnostic::new(
                                    format!("type `{enum_name}` is private to `{owner_source}`"),
                                    first.node.pos,
                                ));
                            }
                            EnumLookup::UnknownVariant { enum_name, tag } => {
                                return Err(Diagnostic::new(
                                    format!("unknown variant `{enum_name}/{tag}`"),
                                    first.node.pos,
                                ));
                            }
                            EnumLookup::Found {
                                alias_enum_id,
                                tag,
                                has_payload: false,
                            } => {
                                let enum_name = self
                                    .aliases
                                    .ir()
                                    .str(self.aliases.ir().enum_def(alias_enum_id).name);
                                return Err(Diagnostic::new(
                                    format!(
                                        "unit variant `{enum_name}/{tag}` takes no arguments; write `{enum_name}/{tag}` without parentheses"
                                    ),
                                    pos,
                                ));
                            }
                            EnumLookup::Found {
                                alias_enum_id,
                                tag,
                                has_payload: true,
                            } => {
                                let [arg] = rest else {
                                    let enum_name = self
                                        .aliases
                                        .ir()
                                        .str(self.aliases.ir().enum_def(alias_enum_id).name);
                                    return Err(Diagnostic::new(
                                        format!(
                                            "variant `{enum_name}/{tag}` expects 1 payload argument, found {}",
                                            rest.len()
                                        ),
                                        pos,
                                    ));
                                };
                                let enum_id = copy_enum_to_ir(
                                    self.aliases.ir(),
                                    alias_enum_id,
                                    &mut self.ir,
                                    &mut self.enum_cache,
                                );
                                let tag_id = self.ir.intern_arc_str(tag);
                                stack.push(ExprTask::BuildVariantPayload {
                                    pos,
                                    enum_id,
                                    tag: tag_id,
                                });
                                stack.push(ExprTask::Visit(*arg));
                                return Ok(());
                            }
                        }
                        match lookup_script_opaque(head, self.aliases, self.reserved.source) {
                            ScriptOpaqueLookup::NotOpaque => {}
                            ScriptOpaqueLookup::PrivateTo(def_src) => {
                                return Err(Diagnostic::new(
                                    format!(
                                        "opaque type `{head}` can only be constructed in `{def_src}`"
                                    ),
                                    first.node.pos,
                                ));
                            }
                            ScriptOpaqueLookup::Visible {
                                alias_name_id,
                                underlying,
                                def_pos,
                            } => {
                                let [arg] = rest else {
                                    return Err(Diagnostic::new(
                                        format!(
                                            "opaque constructor `{head}` expects 1 argument, found {}",
                                            rest.len()
                                        ),
                                        pos,
                                    ));
                                };
                                let (enum_id, tag_id) = copy_script_opaque_enum_to_ir(
                                    self.aliases.ir(),
                                    alias_name_id,
                                    underlying,
                                    def_pos,
                                    &mut self.ir,
                                    &mut self.opaque_enum_cache,
                                );
                                stack.push(ExprTask::BuildVariantPayload {
                                    pos,
                                    enum_id,
                                    tag: tag_id,
                                });
                                stack.push(ExprTask::Visit(*arg));
                                return Ok(());
                            }
                        }
                    }
                }
            }
        }
        stack.push(ExprTask::BuildCall {
            pos,
            len: items.len(),
        });
        for item in items.into_iter().rev() {
            stack.push(ExprTask::Visit(item));
        }
        Ok(())
    }
}

fn lower_form_to_ir_in(
    node: &Syntax,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
    permissive: bool,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<LoweredForm> {
    let mut ir = IrArena::with_small_cap();
    let (root, free_symbols, meta) =
        lower_form_into_ir_inner(node, aliases, reserved, permissive, &mut ir, budget)?;
    Ok(LoweredForm {
        ir,
        root,
        free_symbols,
        meta,
    })
}

fn lower_form_into_ir_inner(
    node: &Syntax,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
    permissive: bool,
    ir: &mut IrArena,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<(LambdaId, BTreeSet<String>, BTreeMap<String, Value>)> {
    let (node, meta) = extract_top_level_meta(node)?;
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(NO_FN, node.pos));
    };
    let mut lower = Lower::new_with_ir(std::mem::take(ir), aliases, reserved, permissive, budget);
    if lower.ir.charge_budget(lower.budget).is_err() {
        *ir = lower.ir;
        return Err(Diagnostic::new(
            "declaration exceeds compile memory budget",
            node.pos,
        ));
    }
    let items = match items_with_mode(
        children,
        &mut lower.ir,
        aliases,
        reserved.source,
        permissive,
    ) {
        Ok(items) => items,
        Err(e) => {
            *ir = lower.ir;
            return Err(e);
        }
    };
    let Some(first) = items.first() else {
        *ir = lower.ir;
        return Err(Diagnostic::new("the form is empty", node.pos));
    };
    let SyntaxKind::Symbol(head) = &first.node.kind else {
        *ir = lower.ir;
        return Err(Diagnostic::new(NO_FN, first.node.pos));
    };
    match head.as_ref() {
        "fn" => {
            let mut stack = Vec::with_capacity(16);
            if let Err(e) = lower.push_lambda_tasks(node.pos, &items[1..], false, &mut stack) {
                *ir = lower.ir;
                return Err(e);
            }
            if let Err(e) = lower.run(stack, node.pos) {
                *ir = lower.ir;
                return Err(e);
            }
            if lower.ir.charge_budget(lower.budget).is_err() {
                *ir = lower.ir;
                return Err(Diagnostic::new(
                    "declaration exceeds compile memory budget",
                    node.pos,
                ));
            }
            *ir = lower.ir;
            Ok((
                lower.root_lambda.expect("root lambda"),
                lower.free_symbols.unwrap_or_default(),
                meta,
            ))
        }
        "defn" | "defn-" | "def" => {
            *ir = lower.ir;
            Err(Diagnostic::new(
                format!(
                    "`{head}` is not part of the language: declare a function with `(fn [params] body)`"
                ),
                first.node.pos,
            ))
        }
        "defsig" => {
            *ir = lower.ir;
            Err(Diagnostic::new(
                "`defsig` is only allowed at the top level of a module",
                first.node.pos,
            ))
        }
        h => {
            *ir = lower.ir;
            Err(Diagnostic::new(
                format!("unknown declaration head `{h}`; use `fn`"),
                first.node.pos,
            ))
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn lower_form_to_ir(
    node: &Syntax,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
) -> Res<LoweredForm> {
    let mut none = crate::budget::CompileBudgetGuard::new(None);
    lower_form_to_ir_in(node, aliases, reserved, false, &mut none)
}

pub(crate) fn lower_form_to_ir_with_budget(
    node: &Syntax,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<LoweredForm> {
    lower_form_to_ir_in(node, aliases, reserved, false, budget)
}

#[cfg(feature = "modules")]
pub(crate) fn lower_form_into_ir_with_budget(
    node: &Syntax,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
    ir: &mut IrArena,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<(LambdaId, BTreeMap<String, Value>)> {
    let (root, _, meta) = lower_form_into_ir_inner(node, aliases, reserved, false, ir, budget)?;
    Ok((root, meta))
}

#[cfg(test)]
pub(crate) fn collect_free_symbols(node: &Syntax, aliases: &TypeAliases) -> Res<BTreeSet<String>> {
    let mut none = crate::budget::CompileBudgetGuard::new(None);
    collect_free_symbols_with_budget(node, aliases, &mut none)
}

pub(crate) fn collect_free_symbols_with_budget(
    node: &Syntax,
    aliases: &TypeAliases,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Res<BTreeSet<String>> {
    let lowered = lower_form_to_ir_in(node, aliases, Reservation::none(), true, budget)?;
    Ok(lowered.free_symbols)
}
