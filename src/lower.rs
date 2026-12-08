#[cfg(feature = "modules")]
use crate::ast::{DefSig, SigEffectRow, SigType};
use crate::ast::{Expr, Hint, Kind, Lambda, Param, Pat, PatKind, Pos, E};
use crate::diag::Diagnostic;
#[cfg(any(feature = "modules", feature = "include"))]
use crate::ir::resolve_type_defs_on_arena;
use crate::ir::{
    hint_is_key, EnumId, ExprId, ExprNode, HintId, HintNode, IrArena, LambdaId, LambdaNode,
    ParamNode, PatId, PatNode, ResolvedTypes, StrId, TypeDefEntry,
};
#[cfg(feature = "modules")]
use crate::ir::{
    resolve_concrete_sig_type_to_arena, sig_type_is_key, DefSigIr, SigEffectRowId,
    SigEffectRowNode, SigTypeId, SigTypeNode,
};
use crate::syntax::{format_syntax, SymbolOrigin, Syntax, SyntaxKind};
use crate::types::TypeArena;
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

impl TypeAliases {
    pub(crate) fn new() -> Self {
        Self {
            ir: IrArena::new(),
            type_arena: TypeArena::new(),
            resolved: ResolvedTypes::new(),
        }
    }

    pub(crate) fn ir(&self) -> &IrArena {
        &self.ir
    }

    #[allow(dead_code)]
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

    #[cfg(feature = "modules")]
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
        permissive: bool,
    },
    #[cfg(any(feature = "modules", feature = "include"))]
    Unresolved,
}

enum HintTask<'a> {
    Visit(&'a Syntax),
    CheckMapKey(Pos),
    CheckSetKey(Pos),
    BuildOption(Pos),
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
    #[cfg(feature = "pipe")]
    BuildPipe(Pos),
}

fn lower_symbol_hint(name: &str, pos: Pos, ir: &mut IrArena, mode: HintMode<'_>) -> Res<HintId> {
    match name {
        "int" => return Ok(ir.push_hint(HintNode::Int, pos)),
        "float" => return Ok(ir.push_hint(HintNode::Float, pos)),
        "text" => return Ok(ir.push_hint(HintNode::Text, pos)),
        "bool" => return Ok(ir.push_hint(HintNode::Bool, pos)),
        "char" => return Ok(ir.push_hint(HintNode::Char, pos)),
        "unit" => return Ok(ir.push_hint(HintNode::Unit, pos)),
        _ => {}
    }
    match mode {
        HintMode::Resolved {
            aliases,
            permissive,
        } => {
            if aliases.contains_name(name) {
                let s = ir.intern_str(name);
                Ok(ir.push_hint(HintNode::Alias(s), pos))
            } else if permissive {
                Ok(ir.push_hint(HintNode::Unit, pos))
            } else {
                Err(Diagnostic::new(
                    format!(
                        "unknown type hint `^{name}`; use ^int, ^float, ^text, ^bool, ^char or ^unit"
                    ),
                    pos,
                ))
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
    let mut stack: Vec<HintTask<'_>> = vec![HintTask::Visit(root)];
    let mut vals: Vec<HintId> = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            HintTask::Visit(node) => match &node.kind {
                SyntaxKind::Symbol(name) => {
                    vals.push(lower_symbol_hint(name, node.pos, ir, mode)?);
                }
                SyntaxKind::Unit => {
                    vals.push(ir.push_hint(HintNode::Unit, node.pos));
                }
                SyntaxKind::Map(entries) => {
                    push_record_hint_tasks(entries, node.pos, false, ir, &mut stack)?;
                }
                SyntaxKind::Vector(elems) => {
                    if elems.len() < 2 {
                        return Err(Diagnostic::new(
                            "tuple type hint must have at least 2 elements",
                            node.pos,
                        ));
                    }
                    stack.push(HintTask::BuildTuple {
                        pos: node.pos,
                        len: elems.len(),
                    });
                    for elem in elems.iter().rev() {
                        stack.push(HintTask::Visit(elem));
                    }
                }
                SyntaxKind::List(elems) => {
                    push_list_hint_tasks(elems, node.pos, ir, &mut stack)?;
                }
                _ => {
                    return Err(Diagnostic::new(
                        "invalid type hint; expected int, float, text, bool, unit, a container, tuple, or record type",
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
                    } => {
                        if !permissive && !hint_is_key(ir, k_id, aliases.ir(), aliases.resolved()) {
                            return Err(Diagnostic::new(
                                "map key type hint must be int, bool, or text",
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
                    } => {
                        if !permissive && !hint_is_key(ir, k_id, aliases.ir(), aliases.resolved()) {
                            return Err(Diagnostic::new(
                                "set element type hint must be int, bool, or text",
                                k_pos,
                            ));
                        }
                    }
                    #[cfg(any(feature = "modules", feature = "include"))]
                    HintMode::Unresolved => {}
                }
            }
            HintTask::BuildOption(pos) => {
                let inner = vals.pop().expect("option inner");
                vals.push(ir.push_hint(HintNode::Option(inner), pos));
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
            #[cfg(feature = "pipe")]
            HintTask::BuildPipe(pos) => {
                let inner = vals.pop().expect("pipe inner");
                vals.push(ir.push_hint(HintNode::Pipe(inner), pos));
            }
        }
    }
    Ok(vals.pop().expect("hint result"))
}

fn push_record_hint_tasks<'a>(
    entries: &'a [(Syntax, Syntax)],
    pos: Pos,
    open: bool,
    ir: &mut IrArena,
    stack: &mut Vec<HintTask<'a>>,
) -> Res<()> {
    if entries.is_empty() {
        return Err(Diagnostic::new("record type hint cannot be empty", pos));
    }
    let mut seen: BTreeSet<StrId> = BTreeSet::new();
    let mut keys = Vec::with_capacity(entries.len());
    for (k, _) in entries {
        let SyntaxKind::Key(raw) = &k.kind else {
            return Err(Diagnostic::new(
                "record type hint keys must be `:keyword` labels",
                k.pos,
            ));
        };
        let field = keyword_name(raw, k.pos)?;
        let field_id = ir.intern_arc_str(field);
        if !seen.insert(field_id) {
            return Err(Diagnostic::new(
                format!(
                    "duplicate field `:{}` in record type hint",
                    ir.str(field_id)
                ),
                k.pos,
            ));
        }
        keys.push(field_id);
    }
    stack.push(HintTask::BuildRecord { pos, open, keys });
    for (_, v) in entries.iter().rev() {
        stack.push(HintTask::Visit(v));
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
            stack.push(HintTask::BuildOption(pos));
            stack.push(HintTask::Visit(inner));
            Ok(())
        }
        "list" => {
            let [_, inner] = elems else {
                return Err(Diagnostic::new(
                    "`list` type hint expects 1 argument: (list T)",
                    pos,
                ));
            };
            stack.push(HintTask::BuildList(pos));
            stack.push(HintTask::Visit(inner));
            Ok(())
        }
        "map" => {
            let [_, k_node, v_node] = elems else {
                return Err(Diagnostic::new(
                    "`map` type hint expects 2 arguments: (map K V)",
                    pos,
                ));
            };
            stack.push(HintTask::BuildMap(pos));
            stack.push(HintTask::Visit(v_node));
            stack.push(HintTask::CheckMapKey(k_node.pos));
            stack.push(HintTask::Visit(k_node));
            Ok(())
        }
        "set" => {
            let [_, k_node] = elems else {
                return Err(Diagnostic::new(
                    "`set` type hint expects 1 argument: (set K)",
                    pos,
                ));
            };
            stack.push(HintTask::BuildSet(pos));
            stack.push(HintTask::CheckSetKey(k_node.pos));
            stack.push(HintTask::Visit(k_node));
            Ok(())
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
            push_record_hint_tasks(entries, rec_node.pos, true, ir, stack)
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
                stack.push(HintTask::BuildPipe(pos));
                stack.push(HintTask::Visit(inner));
                Ok(())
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
            permissive,
        },
    )
}

fn items_with_mode<'a>(
    nodes: &'a [Syntax],
    ir: &mut IrArena,
    aliases: &TypeAliases,
    permissive: bool,
) -> Res<Vec<Item<'a>>> {
    let mode = HintMode::Resolved {
        aliases,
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
fn parse_deftype_to_ir(node: &Syntax, ir: &mut IrArena) -> Res<(StrId, Pos, HintId)> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(deftype Name TypeExpr)` form",
            node.pos,
        ));
    };
    let empty = TypeAliases::new();
    let parsed = items_with_mode(children, ir, &empty, false)?;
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
    Ok((name, name_item.node.pos, rhs))
}

#[cfg(any(feature = "modules", feature = "include"))]
fn parse_defdata_to_ir(node: &Syntax, ir: &mut IrArena) -> Res<(StrId, Pos, EnumId)> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(defdata Name Variant...)` form",
            node.pos,
        ));
    };
    let empty = TypeAliases::new();
    let parsed = items_with_mode(children, ir, &empty, false)?;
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
    let variant_items = &parsed[2..];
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
                let v_parts = items_with_mode(v_children, ir, &empty, false)?;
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
    Ok((name_id, name_item.node.pos, enum_id))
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
    let mut ir = IrArena::new();
    let mut owners: BTreeMap<StrId, String> = BTreeMap::new();
    for (src_name, form) in defs {
        let reservation = Reservation::new(reserved, src_name);
        let (name_id, name_pos, entry) = if form.is_defdata() {
            let (name_id, name_pos, enum_id) =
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
                    pos: name_pos,
                    source: src_name.clone(),
                },
            )
        } else {
            let (name_id, name_pos, rhs) =
                parse_deftype_to_ir(form, &mut ir).map_err(|d| d.with_source_if_none(src_name))?;
            (
                name_id,
                name_pos,
                TypeDefEntry::Alias {
                    rhs,
                    pos: name_pos,
                    source: src_name.clone(),
                },
            )
        };
        let name_str = ir.str_arc(name_id);
        reservation
            .check(&name_str, name_pos)
            .map_err(|d| d.with_source_if_none(src_name))?;
        if let Some(prev_src) = owners.insert(name_id, src_name.clone()) {
            let msg = if prev_src == *src_name {
                format!("duplicate type definition `{name_str}`")
            } else {
                format!("type `{name_str}` is defined in both `{prev_src}` and `{src_name}`")
            };
            return Err(Diagnostic::new(msg, name_pos).with_source(src_name.as_str()));
        }
        ir.type_defs.insert(name_id, entry);
    }
    let mut type_arena = TypeArena::new();
    let resolved = resolve_type_defs_on_arena(&ir, &mut type_arena, permissive)?;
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
}

fn lookup_enum_variant(name: &str, aliases: &TypeAliases) -> EnumLookup {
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
    let Some(TypeDefEntry::Enum { enum_id, .. }) = alias_ir.type_defs.get(&prefix_id) else {
        return EnumLookup::NotEnum;
    };
    let enum_def = alias_ir.enum_def(*enum_id);
    if alias_ir.str(enum_def.name) != prefix {
        return EnumLookup::NotEnum;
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
                    HintNode::Alias(s) => {
                        let d = dst.intern_arc_str(src.str_arc(s));
                        vals.push(dst.push_hint(HintNode::Alias(d), pos));
                    }
                    HintNode::Option(inner) | HintNode::List(inner) | HintNode::Set(inner) => {
                        stack.push(Frame::Exit(id));
                        stack.push(Frame::Enter(inner));
                    }
                    #[cfg(feature = "pipe")]
                    HintNode::Pipe(inner) => {
                        stack.push(Frame::Exit(id));
                        stack.push(Frame::Enter(inner));
                    }
                    HintNode::Map(k, v) => {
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
                }
            }
            Frame::Exit(id) => {
                let pos = src.hint_pos(id);
                match src.hint(id) {
                    HintNode::Option(_) => {
                        let inner = vals.pop().expect("opt");
                        vals.push(dst.push_hint(HintNode::Option(inner), pos));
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
                    #[cfg(feature = "pipe")]
                    HintNode::Pipe(_) => {
                        let inner = vals.pop().expect("pipe");
                        vals.push(dst.push_hint(HintNode::Pipe(inner), pos));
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

enum RecordPatSlot {
    Ready(StrId, PatId),
    Pending(StrId),
}

enum PatTask<'a> {
    Visit(Item<'a>),
    BuildCons(Pos),
    BuildSome(Pos),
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
}

fn lower_pattern_with<'a>(
    root: Item<'a>,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    enum_cache: &mut BTreeMap<EnumId, EnumId>,
    permissive: bool,
) -> Res<PatId> {
    let mut stack: Vec<PatTask<'a>> = vec![PatTask::Visit(root)];
    let mut vals: Vec<PatId> = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            PatTask::Visit(item) => {
                forbid_hint(&item)?;
                let pos = item.node.pos;
                if item.quoted {
                    match &item.node.kind {
                        SyntaxKind::List(children) if children.is_empty() => {
                            vals.push(ir.push_pat(PatNode::EmptyList, pos));
                        }
                        _ => {
                            return Err(Diagnostic::new("only '() can be quoted in a pattern", pos))
                        }
                    }
                    continue;
                }
                match &item.node.kind {
                    SyntaxKind::Symbol(name) if name.as_ref() == "_" => {
                        vals.push(ir.push_pat(PatNode::Wild, pos));
                    }
                    SyntaxKind::Symbol(name) if name.contains('/') => {
                        match lookup_enum_variant(name, aliases) {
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
                        let children = items_with_mode(nodes, ir, aliases, permissive)?;
                        if children.len() < 2 {
                            return Err(Diagnostic::new(
                                "a tuple pattern needs at least 2 elements",
                                pos,
                            ));
                        }
                        stack.push(PatTask::BuildTuple {
                            pos,
                            len: children.len(),
                        });
                        for child in children.into_iter().rev() {
                            stack.push(PatTask::Visit(child));
                        }
                    }
                    SyntaxKind::List(children) => {
                        push_list_pattern_tasks(
                            children, pos, ir, aliases, enum_cache, permissive, &mut stack,
                        )?;
                    }
                    SyntaxKind::Map(entries) => {
                        push_record_pattern_tasks(
                            entries, pos, ir, aliases, permissive, &mut stack,
                        )?;
                    }
                    _ => return Err(Diagnostic::new("this is not a pattern", pos)),
                }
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
        }
    }
    Ok(vals.pop().expect("pattern result"))
}

fn push_list_pattern_tasks<'a>(
    children: &'a [Syntax],
    pos: Pos,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    enum_cache: &mut BTreeMap<EnumId, EnumId>,
    permissive: bool,
    stack: &mut Vec<PatTask<'a>>,
) -> Res<()> {
    let items = items_with_mode(children, ir, aliases, permissive)?;
    if let Some(head) = items.first() {
        if let (SyntaxKind::Symbol(sym), false, None) = (&head.node.kind, head.quoted, &head.hint) {
            if sym.contains('/') {
                return match lookup_enum_variant(sym, aliases) {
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
        }
    }
    match items.as_slice() {
        [head, a, b]
            if matches!(&head.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "cons") =>
        {
            stack.push(PatTask::BuildCons(pos));
            stack.push(PatTask::Visit(*b));
            stack.push(PatTask::Visit(*a));
            Ok(())
        }
        [head, inner]
            if matches!(&head.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "some") =>
        {
            stack.push(PatTask::BuildSome(pos));
            stack.push(PatTask::Visit(*inner));
            Ok(())
        }
        _ => Err(Diagnostic::new(
            "unknown pattern; use _, a name, a literal, nil, (some p), '(), (cons head tail), or Enum/Variant",
            pos,
        )),
    }
}

fn push_record_pattern_tasks<'a>(
    entries: &'a [(Syntax, Syntax)],
    pos: Pos,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    permissive: bool,
    stack: &mut Vec<PatTask<'a>>,
) -> Res<()> {
    if entries.is_empty() {
        return Err(Diagnostic::new("a record pattern cannot be empty", pos));
    }
    let mut seen_keys: BTreeSet<StrId> = BTreeSet::new();
    let mut slots: Vec<RecordPatSlot> = Vec::with_capacity(entries.len());
    let mut pending_nodes: Vec<Item<'a>> = Vec::new();

    for (k, v) in entries {
        let SyntaxKind::Key(raw) = &k.kind else {
            return Err(Diagnostic::new(
                "record pattern keys must be `:keyword` literals",
                k.pos,
            ));
        };
        let key = keyword_name(raw, k.pos)?;
        if key.as_ref() == "keys" {
            let SyntaxKind::Vector(nodes) = &v.kind else {
                return Err(Diagnostic::new(
                    "`:keys` expects a vector of field names like `{:keys [name age]}`",
                    v.pos,
                ));
            };
            let key_items = items_with_mode(nodes, ir, aliases, permissive)?;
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
    lower_pattern_with(plain_item(node), ir, aliases, &mut enum_cache, permissive)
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
    let mut ir = IrArena::new();
    let items = items_with_mode(children, &mut ir, &empty, false)?;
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
    ) || aliases.contains_name(name.as_ref())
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
enum SigTask<'a> {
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
        io: bool,
        fails_len: usize,
        tail: Option<StrId>,
    },
    #[cfg(feature = "pipe")]
    BuildPipe(Pos),
}

#[cfg(feature = "modules")]
fn lower_sig_type_iter(
    root: &Syntax,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    enum_cache: &mut BTreeMap<EnumId, EnumId>,
    fail_arena: &mut TypeArena,
) -> Res<SigTypeId> {
    let mut stack = vec![SigTask::VisitType(root)];
    let mut type_vals: Vec<SigTypeId> = Vec::new();
    let mut eff_vals: Vec<SigEffectRowId> = Vec::new();
    let mut fail_sets: Vec<Vec<crate::types::TypeId>> = Vec::new();

    run_sig_tasks(
        &mut stack,
        &mut type_vals,
        &mut eff_vals,
        &mut fail_sets,
        ir,
        aliases,
        enum_cache,
        fail_arena,
    )?;
    Ok(type_vals.pop().expect("sig type"))
}

#[cfg(feature = "modules")]
fn lower_sig_effect_iter(
    root: &Syntax,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    enum_cache: &mut BTreeMap<EnumId, EnumId>,
    fail_arena: &mut TypeArena,
) -> Res<SigEffectRowId> {
    let mut stack = vec![SigTask::VisitEffect(root)];
    let mut type_vals: Vec<SigTypeId> = Vec::new();
    let mut eff_vals: Vec<SigEffectRowId> = Vec::new();
    let mut fail_sets: Vec<Vec<crate::types::TypeId>> = Vec::new();

    run_sig_tasks(
        &mut stack,
        &mut type_vals,
        &mut eff_vals,
        &mut fail_sets,
        ir,
        aliases,
        enum_cache,
        fail_arena,
    )?;
    Ok(eff_vals.pop().expect("sig effect"))
}

#[cfg(feature = "modules")]
#[allow(clippy::too_many_arguments)]
fn run_sig_tasks<'a>(
    stack: &mut Vec<SigTask<'a>>,
    type_vals: &mut Vec<SigTypeId>,
    eff_vals: &mut Vec<SigEffectRowId>,
    fail_sets: &mut Vec<Vec<crate::types::TypeId>>,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    enum_cache: &mut BTreeMap<EnumId, EnumId>,
    fail_arena: &mut TypeArena,
) -> Res<()> {
    while let Some(task) = stack.pop() {
        match task {
            SigTask::VisitType(node) => match &node.kind {
                SyntaxKind::Symbol(name) => {
                    let id = parse_sig_symbol_ir(name, node.pos, ir, aliases, enum_cache)?;
                    type_vals.push(id);
                }
                SyntaxKind::Unit => {
                    type_vals.push(ir.push_sig_type(SigTypeNode::Unit, node.pos));
                }
                SyntaxKind::Map(entries) => {
                    push_sig_record_tasks(entries, node.pos, false, ir, stack)?;
                }
                SyntaxKind::Vector(elems) => {
                    if elems.len() < 2 {
                        return Err(Diagnostic::new(
                            "tuple type in defsig must have at least 2 elements",
                            node.pos,
                        ));
                    }
                    stack.push(SigTask::BuildTuple {
                        pos: node.pos,
                        len: elems.len(),
                    });
                    for elem in elems.iter().rev() {
                        stack.push(SigTask::VisitType(elem));
                    }
                }
                SyntaxKind::List(elems) => {
                    push_sig_list_tasks(elems, node.pos, ir, stack)?;
                }
                _ => {
                    return Err(Diagnostic::new(
                        "invalid type in defsig; expected a scalar, type variable, container, tuple, record, or `(fn [A...] R)`",
                        node.pos,
                    ));
                }
            },
            SigTask::VisitEffect(node) => match &node.kind {
                SyntaxKind::Symbol(name) => {
                    let tail = parse_sig_effect_var(name, node.pos, aliases)?;
                    let tail_id = ir.intern_arc_str(tail);
                    let eff_id = ir.push_sig_effect(SigEffectRowNode {
                        io: false,
                        fails_start: 0,
                        fails_len: 0,
                        tail: Some(tail_id),
                    });
                    eff_vals.push(eff_id);
                }
                SyntaxKind::Set(elems) => {
                    let mut io = false;
                    let mut tail: Option<StrId> = None;
                    let mut fail_nodes: Vec<(Pos, &'a Syntax)> = Vec::new();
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
                            let t = parse_sig_effect_var(var_name, var_node.pos, aliases)?;
                            tail = Some(ir.intern_arc_str(t));
                            break;
                        }
                        match &elem.kind {
                            SyntaxKind::Symbol(s) if s.as_ref() == "io" => {
                                #[cfg(not(feature = "io"))]
                                {
                                    let _ = &mut io;
                                    return Err(Diagnostic::new(
                                        "`io` effect in defsig requires the `io` feature",
                                        elem.pos,
                                    ));
                                }
                                #[cfg(feature = "io")]
                                {
                                    if io {
                                        return Err(Diagnostic::new(
                                            "duplicate `io` effect in defsig effect row",
                                            elem.pos,
                                        ));
                                    }
                                    io = true;
                                }
                            }
                            SyntaxKind::List(list_elems) => {
                                let [head, ty_node] = list_elems.as_slice() else {
                                    return Err(Diagnostic::new(
                                        "effect item in defsig must be `io` or `(fail T)`",
                                        elem.pos,
                                    ));
                                };
                                if !matches!(&head.kind, SyntaxKind::Symbol(s) if s.as_ref() == "fail")
                                {
                                    return Err(Diagnostic::new(
                                        "effect item in defsig must be `io` or `(fail T)`",
                                        head.pos,
                                    ));
                                }
                                fail_nodes.push((elem.pos, ty_node));
                            }
                            _ => {
                                return Err(Diagnostic::new(
                                    "expected `io`, `(fail T)`, or `| e` in defsig effect row",
                                    elem.pos,
                                ));
                            }
                        }
                        i += 1;
                    }
                    fail_sets.push(Vec::new());
                    stack.push(SigTask::BuildEffectRow {
                        io,
                        fails_len: fail_nodes.len(),
                        tail,
                    });
                    for (item_pos, ty_node) in fail_nodes.into_iter().rev() {
                        stack.push(SigTask::CheckFailItem {
                            item_pos,
                            ty_pos: ty_node.pos,
                        });
                        stack.push(SigTask::VisitType(ty_node));
                    }
                }
                _ => {
                    return Err(Diagnostic::new(
                        "defsig effect row must be a set literal `#{...}` or a lowercase row variable",
                        node.pos,
                    ));
                }
            },
            SigTask::CheckMapKey(k_pos) => {
                let k = *type_vals.last().expect("sig map key");
                if !sig_type_is_key(ir, k, aliases.ir(), aliases.resolved()) {
                    return Err(Diagnostic::new(
                        "map key type in defsig must be int, bool, or text",
                        k_pos,
                    ));
                }
            }
            SigTask::CheckSetKey(k_pos) => {
                let k = *type_vals.last().expect("sig set key");
                if !sig_type_is_key(ir, k, aliases.ir(), aliases.resolved()) {
                    return Err(Diagnostic::new(
                        "set element type in defsig must be int, bool, or text",
                        k_pos,
                    ));
                }
            }
            SigTask::CheckFnRet(ret_pos) => {
                let ret = *type_vals.last().expect("sig fn ret");
                if ir.sig_contains_open_record(ret, |n| aliases.alias_has_open(n)) {
                    return Err(Diagnostic::new(
                        "function return type in defsig cannot contain `(open ...)`",
                        ret_pos,
                    ));
                }
            }
            SigTask::CheckFailItem { item_pos, ty_pos } => {
                let ty_id = *type_vals.last().expect("fail sig type");
                if !ir.sig_is_concrete_boundary(
                    ty_id,
                    |n| aliases.alias_is_concrete_boundary(n),
                    |n| aliases.alias_is_concrete_boundary(n),
                ) {
                    return Err(Diagnostic::new(
                        "`(fail T)` in defsig effect row requires a concrete boundary type",
                        ty_pos,
                    ));
                }
                let resolved_ty = resolve_concrete_sig_type_to_arena(
                    ir,
                    aliases.ir(),
                    aliases.resolved(),
                    ty_id,
                    fail_arena,
                )?;
                let current_fails = fail_sets.last_mut().expect("fail set");
                if current_fails.contains(&resolved_ty) {
                    return Err(Diagnostic::new(
                        "duplicate `fail` effect in defsig effect row",
                        item_pos,
                    ));
                }
                current_fails.push(resolved_ty);
            }
            SigTask::BuildOption(pos) => {
                let inner = type_vals.pop().expect("sig option");
                type_vals.push(ir.push_sig_type(SigTypeNode::Option(inner), pos));
            }
            SigTask::BuildList(pos) => {
                let inner = type_vals.pop().expect("sig list");
                type_vals.push(ir.push_sig_type(SigTypeNode::List(inner), pos));
            }
            SigTask::BuildSet(pos) => {
                let k = type_vals.pop().expect("sig set");
                type_vals.push(ir.push_sig_type(SigTypeNode::Set(k), pos));
            }
            SigTask::BuildMap(pos) => {
                let v = type_vals.pop().expect("sig map v");
                let k = type_vals.pop().expect("sig map k");
                type_vals.push(ir.push_sig_type(SigTypeNode::Map(k, v), pos));
            }
            SigTask::BuildTuple { pos, len } => {
                let start = type_vals.len() - len;
                let elems: Vec<SigTypeId> = type_vals.drain(start..).collect();
                let (ps, pl) = ir.push_sig_type_slice(&elems);
                type_vals.push(ir.push_sig_type(SigTypeNode::Tuple { start: ps, len: pl }, pos));
            }
            SigTask::BuildRecord { pos, open, keys } => {
                let n = keys.len();
                let start = type_vals.len() - n;
                let fvals: Vec<SigTypeId> = type_vals.drain(start..).collect();
                let mut pairs: Vec<(StrId, SigTypeId)> = keys.into_iter().zip(fvals).collect();
                crate::ir::heapsort_by(&mut pairs, |a, b| ir.str(a.0).cmp(ir.str(b.0)));
                let (ps, pl) = ir.push_sig_field_slice(&pairs);
                let node = if open {
                    SigTypeNode::OpenRecord { start: ps, len: pl }
                } else {
                    SigTypeNode::Record { start: ps, len: pl }
                };
                type_vals.push(ir.push_sig_type(node, pos));
            }
            SigTask::BuildFn {
                pos,
                args_len,
                has_eff,
            } => {
                let eff = if has_eff {
                    eff_vals.pop().expect("fn sig eff")
                } else {
                    ir.push_sig_effect(SigEffectRowNode {
                        io: false,
                        fails_start: 0,
                        fails_len: 0,
                        tail: None,
                    })
                };
                let ret = type_vals.pop().expect("fn sig ret");
                let start = type_vals.len() - args_len;
                let args: Vec<SigTypeId> = type_vals.drain(start..).collect();
                let (as_start, as_len) = ir.push_sig_type_slice(&args);
                type_vals.push(ir.push_sig_type(
                    SigTypeNode::Fn {
                        args_start: as_start,
                        args_len: as_len,
                        ret,
                        eff,
                    },
                    pos,
                ));
            }
            SigTask::BuildEffectRow {
                io,
                fails_len,
                tail,
            } => {
                fail_sets.pop();
                let start = type_vals.len() - fails_len;
                let fails: Vec<SigTypeId> = type_vals.drain(start..).collect();
                let (fs, fl) = ir.push_sig_type_slice(&fails);
                let eff_id = ir.push_sig_effect(SigEffectRowNode {
                    io,
                    fails_start: fs,
                    fails_len: fl,
                    tail,
                });
                eff_vals.push(eff_id);
            }
            #[cfg(feature = "pipe")]
            SigTask::BuildPipe(pos) => {
                let inner = type_vals.pop().expect("sig pipe");
                type_vals.push(ir.push_sig_type(SigTypeNode::Pipe(inner), pos));
            }
        }
    }
    Ok(())
}

#[cfg(feature = "modules")]
fn parse_sig_symbol_ir(
    name: &Arc<str>,
    pos: Pos,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    enum_cache: &mut BTreeMap<EnumId, EnumId>,
) -> Res<SigTypeId> {
    match name.as_ref() {
        "int" => return Ok(ir.push_sig_type(SigTypeNode::Int, pos)),
        "float" => return Ok(ir.push_sig_type(SigTypeNode::Float, pos)),
        "text" => return Ok(ir.push_sig_type(SigTypeNode::Text, pos)),
        "bool" => return Ok(ir.push_sig_type(SigTypeNode::Bool, pos)),
        "char" => return Ok(ir.push_sig_type(SigTypeNode::Char, pos)),
        "unit" => return Ok(ir.push_sig_type(SigTypeNode::Unit, pos)),
        "_" => return Err(Diagnostic::new("`_` is not allowed in defsig", pos)),
        "option" | "list" | "map" | "set" | "pipe" | "open" | "fn" => {
            return Err(Diagnostic::new(
                format!("`{name}` is a type constructor and requires arguments"),
                pos,
            ));
        }
        _ => {}
    }
    if let Some(alias_id) = aliases.ir().lookup_str(name.as_ref()) {
        if let Some(entry) = aliases.ir().type_defs.get(&alias_id) {
            return match entry {
                TypeDefEntry::Enum { enum_id, .. } => {
                    let dst_enum = copy_enum_to_ir(aliases.ir(), *enum_id, ir, enum_cache);
                    Ok(ir.push_sig_type(SigTypeNode::Enum(dst_enum), pos))
                }
                TypeDefEntry::Alias { .. } => {
                    let s = ir.intern_arc_str(Arc::clone(name));
                    Ok(ir.push_sig_type(SigTypeNode::Alias(s), pos))
                }
            };
        }
    }
    if !name.contains('/') && name.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        let s = ir.intern_arc_str(Arc::clone(name));
        return Ok(ir.push_sig_type(SigTypeNode::Var(s), pos));
    }
    Err(Diagnostic::new(
        format!("unknown type `{name}` in defsig"),
        pos,
    ))
}

#[cfg(feature = "modules")]
fn push_sig_record_tasks<'a>(
    entries: &'a [(Syntax, Syntax)],
    pos: Pos,
    open: bool,
    ir: &mut IrArena,
    stack: &mut Vec<SigTask<'a>>,
) -> Res<()> {
    if entries.is_empty() {
        return Err(Diagnostic::new(
            "record type in defsig cannot be empty",
            pos,
        ));
    }
    let mut seen: BTreeSet<StrId> = BTreeSet::new();
    let mut keys = Vec::with_capacity(entries.len());
    for (k, _) in entries {
        let SyntaxKind::Key(raw) = &k.kind else {
            return Err(Diagnostic::new(
                "record type keys in defsig must be `:keyword` labels",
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
    stack.push(SigTask::BuildRecord { pos, open, keys });
    for (_, v) in entries.iter().rev() {
        stack.push(SigTask::VisitType(v));
    }
    Ok(())
}

#[cfg(feature = "modules")]
fn push_sig_list_tasks<'a>(
    elems: &'a [Syntax],
    pos: Pos,
    ir: &mut IrArena,
    stack: &mut Vec<SigTask<'a>>,
) -> Res<()> {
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
            stack.push(SigTask::BuildOption(pos));
            stack.push(SigTask::VisitType(inner));
            Ok(())
        }
        "list" => {
            let [_, inner] = elems else {
                return Err(Diagnostic::new("`list` expects 1 argument: (list T)", pos));
            };
            stack.push(SigTask::BuildList(pos));
            stack.push(SigTask::VisitType(inner));
            Ok(())
        }
        "map" => {
            let [_, k_node, v_node] = elems else {
                return Err(Diagnostic::new("`map` expects 2 arguments: (map K V)", pos));
            };
            stack.push(SigTask::BuildMap(pos));
            stack.push(SigTask::VisitType(v_node));
            stack.push(SigTask::CheckMapKey(k_node.pos));
            stack.push(SigTask::VisitType(k_node));
            Ok(())
        }
        "set" => {
            let [_, k_node] = elems else {
                return Err(Diagnostic::new("`set` expects 1 argument: (set K)", pos));
            };
            stack.push(SigTask::BuildSet(pos));
            stack.push(SigTask::CheckSetKey(k_node.pos));
            stack.push(SigTask::VisitType(k_node));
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
            push_sig_record_tasks(entries, rec_node.pos, true, ir, stack)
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
            if let Some((bang_node, _)) = eff_clause {
                if !matches!(&bang_node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "!") {
                    return Err(Diagnostic::new(
                        "`fn` type effect clause in defsig must start with `!`",
                        bang_node.pos,
                    ));
                }
            }
            stack.push(SigTask::BuildFn {
                pos,
                args_len: param_nodes.len(),
                has_eff: eff_clause.is_some(),
            });
            if let Some((_, eff_node)) = eff_clause {
                stack.push(SigTask::VisitEffect(eff_node));
            }
            stack.push(SigTask::CheckFnRet(ret_node.pos));
            stack.push(SigTask::VisitType(ret_node));
            for pnode in param_nodes.iter().rev() {
                stack.push(SigTask::VisitType(pnode));
            }
            Ok(())
        }
        "pipe" => {
            #[cfg(feature = "pipe")]
            {
                let [_, inner] = elems else {
                    return Err(Diagnostic::new("`pipe` expects 1 argument: (pipe T)", pos));
                };
                stack.push(SigTask::BuildPipe(pos));
                stack.push(SigTask::VisitType(inner));
                Ok(())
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
pub(crate) fn parse_defsig_to_ir(
    node: &Syntax,
    ir: &mut IrArena,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
) -> Res<DefSigIr> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(defsig name [P...] -> R)` form",
            node.pos,
        ));
    };
    let items = items_with_mode(children, ir, aliases, false)?;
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
    let mut enum_cache = BTreeMap::new();
    let mut fail_arena = TypeArena::new();
    let mut params = Vec::with_capacity(param_nodes.len());
    for pnode in param_nodes {
        params.push(lower_sig_type_iter(
            pnode,
            ir,
            aliases,
            &mut enum_cache,
            &mut fail_arena,
        )?);
    }
    let ret = lower_sig_type_iter(ret_item.node, ir, aliases, &mut enum_cache, &mut fail_arena)?;
    if ir.sig_contains_open_record(ret, |n| aliases.alias_has_open(n)) {
        return Err(Diagnostic::new(
            "defsig return type cannot contain `(open ...)`",
            ret_item.node.pos,
        ));
    }
    let effects = match eff_clause {
        None => ir.push_sig_effect(SigEffectRowNode {
            io: false,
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
            lower_sig_effect_iter(eff_item.node, ir, aliases, &mut enum_cache, &mut fail_arena)?
        }
    };
    let mut type_vars = BTreeSet::new();
    let mut eff_vars = BTreeSet::new();
    let mut roots = params.clone();
    roots.push(ret);
    ir.sig_collect_vars(&roots, &mut type_vars, &mut eff_vars);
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
    let (params_start, params_len) = ir.push_sig_type_slice(&params);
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

#[cfg(feature = "modules")]
pub(crate) fn parse_defsig(
    node: &Syntax,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
) -> Res<DefSig> {
    let mut ir = IrArena::new();
    let sig_ir = parse_defsig_to_ir(node, &mut ir, aliases, reserved)?;
    Ok(materialize_defsig(&ir, aliases, sig_ir))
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
        body_item: Item<'a>,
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
    BuildTry(Pos),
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
    BuildLoop {
        pos: Pos,
        count: usize,
    },
    BuildMatch {
        pos: Pos,
        arms: usize,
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

struct Lower<'a> {
    ir: IrArena,
    locals: Vec<(StrId, SymbolOrigin)>,
    aliases: &'a TypeAliases,
    enum_cache: BTreeMap<EnumId, EnumId>,
    reserved: Reservation<'a>,
    permissive: bool,
    free_symbols: Option<BTreeSet<String>>,
    expr_stack: Vec<ExprId>,
    pat_stack: Vec<PatId>,
    root_lambda: Option<LambdaId>,
}

impl<'a> Lower<'a> {
    fn new(aliases: &'a TypeAliases, reserved: Reservation<'a>, permissive: bool) -> Self {
        Self {
            ir: IrArena::new(),
            locals: Vec::new(),
            aliases,
            enum_cache: BTreeMap::new(),
            reserved,
            permissive,
            free_symbols: permissive.then(BTreeSet::new),
            expr_stack: Vec::new(),
            pat_stack: Vec::new(),
            root_lambda: None,
        }
    }

    fn bind(&mut self, name: StrId, origin: SymbolOrigin, pos: Pos) -> Res<()> {
        if origin != SymbolOrigin::Prelude {
            self.reserved.check(self.ir.str(name), pos)?;
        }
        self.locals.push((name, origin));
        Ok(())
    }

    fn is_bound_for(&self, name: &str, origin: SymbolOrigin) -> bool {
        let Some(id) = self.ir.lookup_str(name) else {
            return false;
        };
        self.locals.iter().any(|&(n, o)| n == id && o == origin)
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
                PatNode::Some(inner) => stack.push(inner),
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
                _ => {}
            }
        }
        Ok(())
    }

    fn push_lambda_tasks<'s>(
        &mut self,
        pos: Pos,
        rest: &[Item<'s>],
        emit_expr: bool,
        stack: &mut Vec<ExprTask<'s>>,
    ) -> Res<()> {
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
        let param_items =
            items_with_mode(param_nodes, &mut self.ir, self.aliases, self.permissive)?;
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
                        self.permissive,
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
        forbid_hint(body_item)?;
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
        stack.push(ExprTask::Visit(*body_item));
        Ok(())
    }

    fn run<'s>(&mut self, mut stack: Vec<ExprTask<'s>>) -> Res<()> {
        while let Some(task) = stack.pop() {
            match task {
                ExprTask::TruncateLocals(mark) => {
                    self.locals.truncate(mark);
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
                        self.permissive,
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
                    body_item,
                } => {
                    let pat = lower_pattern_with(
                        pat_item,
                        &mut self.ir,
                        self.aliases,
                        &mut self.enum_cache,
                        self.permissive,
                    )?;
                    self.pat_stack.push(pat);
                    let mark = self.locals.len();
                    stack.push(ExprTask::TruncateLocals(mark));
                    stack.push(ExprTask::Visit(body_item));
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
                ExprTask::BuildTry(pos) => {
                    let arg = self.expr_stack.pop().expect("try arg");
                    self.expr_stack
                        .push(self.ir.push_expr(ExprNode::Try(arg), pos));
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
                ExprTask::BuildMatch { pos, arms } => {
                    let e_start = self.expr_stack.len() - arms;
                    let bodies: Vec<ExprId> = self.expr_stack.drain(e_start..).collect();
                    let p_start = self.pat_stack.len() - arms;
                    let pats: Vec<PatId> = self.pat_stack.drain(p_start..).collect();
                    let scrutinee = self.expr_stack.pop().expect("match scrutinee");
                    let pairs: Vec<(PatId, ExprId)> = pats.into_iter().zip(bodies).collect();
                    let (as_start, as_len) = self.ir.push_pat_expr_slice(&pairs);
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
            return match &item.node.kind {
                SyntaxKind::List(children) => {
                    let elems =
                        items_with_mode(children, &mut self.ir, self.aliases, self.permissive)?;
                    stack.push(ExprTask::BuildList {
                        pos,
                        len: elems.len(),
                    });
                    for child in elems.into_iter().rev() {
                        stack.push(ExprTask::Visit(child));
                    }
                    Ok(())
                }
                _ => Err(Diagnostic::new("only a list can be quoted", pos)),
            };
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
                let members = items_with_mode(nodes, &mut self.ir, self.aliases, self.permissive)?;
                stack.push(ExprTask::BuildSet {
                    pos,
                    len: members.len(),
                });
                for m in members.into_iter().rev() {
                    stack.push(ExprTask::Visit(m));
                }
            }
            SyntaxKind::Vector(nodes) => {
                let children = items_with_mode(nodes, &mut self.ir, self.aliases, self.permissive)?;
                if children.len() < 2 {
                    return Err(Diagnostic::new("a tuple needs at least 2 elements", pos));
                }
                stack.push(ExprTask::BuildTuple {
                    pos,
                    len: children.len(),
                });
                for c in children.into_iter().rev() {
                    stack.push(ExprTask::Visit(c));
                }
            }
            SyntaxKind::Map(entries) => {
                self.visit_map_or_record(entries, pos, stack)?;
            }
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
                    if name.as_ref() != "partial" {
                        if let Some(free) = &mut self.free_symbols {
                            free.insert(name.to_string());
                        }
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
                stack.push(ExprTask::Visit(Item {
                    node: inner,
                    hint: None,
                    quoted: true,
                }));
            }
            SyntaxKind::Unsupported => {
                return Err(Diagnostic::new("this literal is not supported", pos));
            }
        }
        Ok(())
    }

    fn visit_map_or_record<'s>(
        &mut self,
        entries: &'s [(Syntax, Syntax)],
        pos: Pos,
        stack: &mut Vec<ExprTask<'s>>,
    ) -> Res<()> {
        if entries.is_empty() {
            self.expr_stack.push(self.ir.push_expr(
                ExprNode::Map {
                    pairs_start: 0,
                    pairs_len: 0,
                },
                pos,
            ));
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
            let mut seen: BTreeSet<StrId> = BTreeSet::new();
            let mut fields = Vec::with_capacity(entries.len());
            for (k, _) in entries {
                let SyntaxKind::Key(raw) = &k.kind else {
                    unreachable!();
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
            return Ok(());
        }
        stack.push(ExprTask::BuildMap {
            pos,
            pairs: entries.len(),
        });
        for (k, v) in entries.iter().rev() {
            stack.push(ExprTask::Visit(Item {
                node: v,
                hint: None,
                quoted: false,
            }));
            stack.push(ExprTask::Visit(Item {
                node: k,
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
        let items = items_with_mode(children, &mut self.ir, self.aliases, self.permissive)?;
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
                "let" => {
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
                    let pairs =
                        items_with_mode(nodes, &mut self.ir, self.aliases, self.permissive)?;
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
                    stack.push(ExprTask::Visit(*body));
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
                    let pairs =
                        items_with_mode(nodes, &mut self.ir, self.aliases, self.permissive)?;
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
                    stack.push(ExprTask::Visit(*body));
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
                    if arms.is_empty() || !arms.len().is_multiple_of(2) {
                        return Err(Diagnostic::new(
                            "match takes a value, then pattern and result pairs",
                            pos,
                        ));
                    }
                    stack.push(ExprTask::BuildMatch {
                        pos,
                        arms: arms.len() / 2,
                    });
                    for &[pat_item, body_item] in arms.as_chunks::<2>().0.iter().rev() {
                        stack.push(ExprTask::ArmStart {
                            pat_item,
                            body_item,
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
                            body_item,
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
) -> Res<LoweredForm> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(NO_FN, node.pos));
    };
    let mut lower = Lower::new(aliases, reserved, permissive);
    let items = items_with_mode(children, &mut lower.ir, aliases, permissive)?;
    let Some(first) = items.first() else {
        return Err(Diagnostic::new("the form is empty", node.pos));
    };
    let SyntaxKind::Symbol(head) = &first.node.kind else {
        return Err(Diagnostic::new(NO_FN, first.node.pos));
    };
    match head.as_ref() {
        "fn" => {
            let mut stack = Vec::new();
            lower.push_lambda_tasks(node.pos, &items[1..], false, &mut stack)?;
            lower.run(stack)?;
            Ok(LoweredForm {
                ir: lower.ir,
                root: lower.root_lambda.expect("root lambda"),
                free_symbols: lower.free_symbols.unwrap_or_default(),
            })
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

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn lower_form_to_ir(
    node: &Syntax,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
) -> Res<LoweredForm> {
    lower_form_to_ir_in(node, aliases, reserved, false)
}

#[allow(dead_code)]
pub(crate) fn lower_form(node: &Syntax) -> Res<Arc<Lambda>> {
    lower_form_with_aliases(node, &TypeAliases::new(), Reservation::none())
}

pub(crate) fn lower_form_with_aliases(
    node: &Syntax,
    aliases: &TypeAliases,
    reserved: Reservation<'_>,
) -> Res<Arc<Lambda>> {
    let lowered = lower_form_to_ir_in(node, aliases, reserved, false)?;
    Ok(materialize_lambda(&lowered.ir, aliases, lowered.root))
}

pub(crate) fn collect_free_symbols(node: &Syntax, aliases: &TypeAliases) -> Res<BTreeSet<String>> {
    let lowered = lower_form_to_ir_in(node, aliases, Reservation::none(), true)?;
    Ok(lowered.free_symbols)
}

type EnumVariantMap = Arc<BTreeMap<Arc<str>, Option<Hint>>>;
type EnumVariantCache = BTreeMap<Arc<str>, EnumVariantMap>;

#[derive(Copy, Clone)]
enum MatSrc {
    Local,
    Alias,
}

enum MatHintTask {
    Enter(MatSrc, HintId),
    Exit(MatSrc, HintId),
    FinishEnum {
        name: Arc<str>,
        tags: Vec<(Arc<str>, bool)>,
    },
}

fn materialize_hint(
    local_ir: &IrArena,
    aliases: &TypeAliases,
    root: HintId,
    enum_cache: &mut EnumVariantCache,
) -> Hint {
    let alias_ir = aliases.ir();
    let mut stack = vec![MatHintTask::Enter(MatSrc::Local, root)];
    let mut vals: Vec<Hint> = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            MatHintTask::Enter(src, id) => {
                let ir = match src {
                    MatSrc::Local => local_ir,
                    MatSrc::Alias => alias_ir,
                };
                match ir.hint(id) {
                    HintNode::Int => vals.push(Hint::Int),
                    HintNode::Float => vals.push(Hint::Float),
                    HintNode::Text => vals.push(Hint::Text),
                    HintNode::Bool => vals.push(Hint::Bool),
                    HintNode::Char => vals.push(Hint::Char),
                    HintNode::Unit => vals.push(Hint::Unit),
                    HintNode::Alias(s) => {
                        let name = ir.str(s);
                        let aid = alias_ir.lookup_str(name).expect("known alias");
                        match alias_ir.type_defs.get(&aid).expect("alias def") {
                            TypeDefEntry::Alias { rhs, .. } => {
                                stack.push(MatHintTask::Enter(MatSrc::Alias, *rhs));
                            }
                            TypeDefEntry::Enum { enum_id, .. } => {
                                let name_arc = alias_ir.str_arc(aid);
                                if let Some(cached) = enum_cache.get(&name_arc) {
                                    vals.push(Hint::Enum(name_arc, Arc::clone(cached)));
                                } else {
                                    let variants = alias_ir.enum_variants(*enum_id);
                                    let tags: Vec<(Arc<str>, bool)> = variants
                                        .iter()
                                        .map(|&(t, p, _)| (alias_ir.str_arc(t), p.is_some()))
                                        .collect();
                                    stack.push(MatHintTask::FinishEnum {
                                        name: name_arc,
                                        tags,
                                    });
                                    for &(_, payload, _) in variants.iter().rev() {
                                        if let Some(ph) = payload {
                                            stack.push(MatHintTask::Enter(MatSrc::Alias, ph));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    HintNode::Option(inner) | HintNode::List(inner) | HintNode::Set(inner) => {
                        stack.push(MatHintTask::Exit(src, id));
                        stack.push(MatHintTask::Enter(src, inner));
                    }
                    #[cfg(feature = "pipe")]
                    HintNode::Pipe(inner) => {
                        stack.push(MatHintTask::Exit(src, id));
                        stack.push(MatHintTask::Enter(src, inner));
                    }
                    HintNode::Map(k, v) => {
                        stack.push(MatHintTask::Exit(src, id));
                        stack.push(MatHintTask::Enter(src, v));
                        stack.push(MatHintTask::Enter(src, k));
                    }
                    HintNode::Tuple { start, len } => {
                        stack.push(MatHintTask::Exit(src, id));
                        for &e in ir.hint_slice(start, len).iter().rev() {
                            stack.push(MatHintTask::Enter(src, e));
                        }
                    }
                    HintNode::Record { start, len } | HintNode::OpenRecord { start, len } => {
                        stack.push(MatHintTask::Exit(src, id));
                        for &(_, v) in ir.hint_field_slice(start, len).iter().rev() {
                            stack.push(MatHintTask::Enter(src, v));
                        }
                    }
                }
            }
            MatHintTask::FinishEnum { name, tags } => {
                let payload_count = tags.iter().filter(|(_, has)| *has).count();
                let start = vals.len() - payload_count;
                let payloads: Vec<Hint> = vals.drain(start..).collect();
                let mut pi = 0usize;
                let mut map = BTreeMap::new();
                for (tag, has_payload) in tags {
                    let p = if has_payload {
                        let h = payloads[pi].clone();
                        pi += 1;
                        Some(h)
                    } else {
                        None
                    };
                    map.insert(tag, p);
                }
                let arc_map = Arc::new(map);
                enum_cache.insert(Arc::clone(&name), Arc::clone(&arc_map));
                vals.push(Hint::Enum(name, arc_map));
            }
            MatHintTask::Exit(src, id) => {
                let ir = match src {
                    MatSrc::Local => local_ir,
                    MatSrc::Alias => alias_ir,
                };
                match ir.hint(id) {
                    HintNode::Option(_) => {
                        let inner = vals.pop().expect("opt");
                        vals.push(Hint::Option(Box::new(inner)));
                    }
                    HintNode::List(_) => {
                        let inner = vals.pop().expect("list");
                        vals.push(Hint::List(Box::new(inner)));
                    }
                    HintNode::Set(_) => {
                        let inner = vals.pop().expect("set");
                        vals.push(Hint::Set(Box::new(inner)));
                    }
                    HintNode::Map(_, _) => {
                        let v = vals.pop().expect("map v");
                        let k = vals.pop().expect("map k");
                        vals.push(Hint::Map(Box::new(k), Box::new(v)));
                    }
                    HintNode::Tuple { len, .. } => {
                        let n = len as usize;
                        let start = vals.len() - n;
                        let elems: Vec<Hint> = vals.drain(start..).collect();
                        vals.push(Hint::Tuple(elems));
                    }
                    HintNode::Record { start, len } => {
                        let n = len as usize;
                        let ds = vals.len() - n;
                        let fvals: Vec<Hint> = vals.drain(ds..).collect();
                        let mut map = BTreeMap::new();
                        for (&(k, _), v) in ir.hint_field_slice(start, len).iter().zip(fvals) {
                            map.insert(ir.str_arc(k), v);
                        }
                        vals.push(Hint::Record(map));
                    }
                    HintNode::OpenRecord { start, len } => {
                        let n = len as usize;
                        let ds = vals.len() - n;
                        let fvals: Vec<Hint> = vals.drain(ds..).collect();
                        let mut map = BTreeMap::new();
                        for (&(k, _), v) in ir.hint_field_slice(start, len).iter().zip(fvals) {
                            map.insert(ir.str_arc(k), v);
                        }
                        vals.push(Hint::OpenRecord(map));
                    }
                    #[cfg(feature = "pipe")]
                    HintNode::Pipe(_) => {
                        let inner = vals.pop().expect("pipe");
                        vals.push(Hint::Pipe(Box::new(inner)));
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
    vals.pop().expect("materialized hint")
}

fn materialize_enum_variants(
    ir: &IrArena,
    aliases: &TypeAliases,
    enum_id: EnumId,
    enum_cache: &mut EnumVariantCache,
) -> (Arc<str>, EnumVariantMap) {
    let name = ir.str_arc(ir.enum_def(enum_id).name);
    if let Some(cached) = enum_cache.get(&name) {
        return (name, Arc::clone(cached));
    }
    let mut map = BTreeMap::new();
    for &(tag, payload, _) in ir.enum_variants(enum_id) {
        let h = payload.map(|hid| materialize_hint(ir, aliases, hid, enum_cache));
        map.insert(ir.str_arc(tag), h);
    }
    let arc_map = Arc::new(map);
    enum_cache.insert(Arc::clone(&name), Arc::clone(&arc_map));
    (name, arc_map)
}

fn materialize_pat(
    ir: &IrArena,
    aliases: &TypeAliases,
    root: PatId,
    enum_cache: &mut EnumVariantCache,
) -> Pat {
    enum Task {
        Enter(PatId),
        Exit(PatId),
    }
    let mut stack = vec![Task::Enter(root)];
    let mut vals: Vec<Pat> = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            Task::Enter(id) => {
                let pos = ir.pat_pos(id);
                match ir.pat(id) {
                    PatNode::Wild => vals.push(Pat {
                        kind: PatKind::Wild,
                        pos,
                    }),
                    PatNode::Var(s, o) => vals.push(Pat {
                        kind: PatKind::Var(ir.str_arc(s), o),
                        pos,
                    }),
                    PatNode::Int(n) => vals.push(Pat {
                        kind: PatKind::Int(n),
                        pos,
                    }),
                    PatNode::Bool(b) => vals.push(Pat {
                        kind: PatKind::Bool(b),
                        pos,
                    }),
                    PatNode::Text(s) => vals.push(Pat {
                        kind: PatKind::Text(ir.str_arc(s)),
                        pos,
                    }),
                    PatNode::Char(c) => vals.push(Pat {
                        kind: PatKind::Char(c),
                        pos,
                    }),
                    PatNode::Unit => vals.push(Pat {
                        kind: PatKind::Unit,
                        pos,
                    }),
                    PatNode::EmptyList => vals.push(Pat {
                        kind: PatKind::EmptyList,
                        pos,
                    }),
                    PatNode::Nil => vals.push(Pat {
                        kind: PatKind::Nil,
                        pos,
                    }),
                    PatNode::Cons(a, b) => {
                        stack.push(Task::Exit(id));
                        stack.push(Task::Enter(b));
                        stack.push(Task::Enter(a));
                    }
                    PatNode::Some(inner) => {
                        stack.push(Task::Exit(id));
                        stack.push(Task::Enter(inner));
                    }
                    PatNode::Tuple { start, len } => {
                        stack.push(Task::Exit(id));
                        for &p in ir.pat_slice(start, len).iter().rev() {
                            stack.push(Task::Enter(p));
                        }
                    }
                    PatNode::Record { start, len } => {
                        stack.push(Task::Exit(id));
                        for &(_, p) in ir.pat_field_slice(start, len).iter().rev() {
                            stack.push(Task::Enter(p));
                        }
                    }
                    PatNode::Variant {
                        enum_id,
                        tag,
                        payload: None,
                    } => {
                        let (enum_name, variants) =
                            materialize_enum_variants(ir, aliases, enum_id, enum_cache);
                        vals.push(Pat {
                            kind: PatKind::Variant {
                                enum_name,
                                tag: ir.str_arc(tag),
                                variants,
                                payload: None,
                            },
                            pos,
                        });
                    }
                    PatNode::Variant {
                        payload: Some(inner),
                        ..
                    } => {
                        stack.push(Task::Exit(id));
                        stack.push(Task::Enter(inner));
                    }
                }
            }
            Task::Exit(id) => {
                let pos = ir.pat_pos(id);
                match ir.pat(id) {
                    PatNode::Cons(_, _) => {
                        let b = vals.pop().expect("cons b");
                        let a = vals.pop().expect("cons a");
                        vals.push(Pat {
                            kind: PatKind::Cons(Box::new(a), Box::new(b)),
                            pos,
                        });
                    }
                    PatNode::Some(_) => {
                        let inner = vals.pop().expect("some inner");
                        vals.push(Pat {
                            kind: PatKind::Some(Box::new(inner)),
                            pos,
                        });
                    }
                    PatNode::Tuple { len, .. } => {
                        let n = len as usize;
                        let start = vals.len() - n;
                        let elems: Vec<Pat> = vals.drain(start..).collect();
                        vals.push(Pat {
                            kind: PatKind::Tuple(elems),
                            pos,
                        });
                    }
                    PatNode::Record { start, len } => {
                        let n = len as usize;
                        let ds = vals.len() - n;
                        let fvals: Vec<Pat> = vals.drain(ds..).collect();
                        let fields = ir
                            .pat_field_slice(start, len)
                            .iter()
                            .zip(fvals)
                            .map(|(&(k, _), p)| (ir.str_arc(k), p))
                            .collect();
                        vals.push(Pat {
                            kind: PatKind::Record(fields),
                            pos,
                        });
                    }
                    PatNode::Variant { enum_id, tag, .. } => {
                        let inner = vals.pop().expect("variant pat payload");
                        let (enum_name, variants) =
                            materialize_enum_variants(ir, aliases, enum_id, enum_cache);
                        vals.push(Pat {
                            kind: PatKind::Variant {
                                enum_name,
                                tag: ir.str_arc(tag),
                                variants,
                                payload: Some(Box::new(inner)),
                            },
                            pos,
                        });
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
    vals.pop().expect("materialized pat")
}

fn materialize_lambda(ir: &IrArena, aliases: &TypeAliases, root: LambdaId) -> Arc<Lambda> {
    enum Task {
        EnterExpr(ExprId),
        ExitExpr(ExprId),
        ExitLambda(LambdaId, Option<Pos>),
    }
    let mut enum_cache = BTreeMap::new();
    let root_node = ir.lambda(root);
    let mut stack = vec![
        Task::ExitLambda(root, None),
        Task::EnterExpr(root_node.body),
    ];
    let mut vals: Vec<E> = Vec::new();
    let mut root_out: Option<Arc<Lambda>> = None;

    while let Some(task) = stack.pop() {
        match task {
            Task::ExitLambda(lam_id, expr_pos) => {
                let body = vals.pop().expect("lambda body");
                let lam = ir.lambda(lam_id);
                let params = ir
                    .param_slice(lam.params_start, lam.params_len)
                    .iter()
                    .map(|p| Param {
                        name: ir.str_arc(p.name),
                        origin: p.origin,
                        hint: p
                            .hint
                            .map(|h| materialize_hint(ir, aliases, h, &mut enum_cache)),
                        pos: p.pos,
                    })
                    .collect();
                let ret_hint = lam
                    .ret_hint
                    .map(|h| materialize_hint(ir, aliases, h, &mut enum_cache));
                let arc_lam = Arc::new(Lambda {
                    params,
                    body,
                    ret_hint,
                    pos: lam.pos,
                });
                if let Some(pos) = expr_pos {
                    vals.push(Arc::new(Expr {
                        kind: Kind::Lambda(arc_lam),
                        pos,
                    }));
                } else {
                    root_out = Some(arc_lam);
                }
            }
            Task::EnterExpr(id) => {
                let pos = ir.expr_pos(id);
                match ir.expr(id) {
                    ExprNode::Int(n) => vals.push(Arc::new(Expr {
                        kind: Kind::Int(n),
                        pos,
                    })),
                    ExprNode::Float(bits) => vals.push(Arc::new(Expr {
                        kind: Kind::Float(f64::from_bits(bits)),
                        pos,
                    })),
                    ExprNode::Bool(b) => vals.push(Arc::new(Expr {
                        kind: Kind::Bool(b),
                        pos,
                    })),
                    ExprNode::Text(s) => vals.push(Arc::new(Expr {
                        kind: Kind::Text(ir.str_arc(s)),
                        pos,
                    })),
                    ExprNode::Char(c) => vals.push(Arc::new(Expr {
                        kind: Kind::Char(c),
                        pos,
                    })),
                    ExprNode::Unit => vals.push(Arc::new(Expr {
                        kind: Kind::Unit,
                        pos,
                    })),
                    ExprNode::Nil => vals.push(Arc::new(Expr {
                        kind: Kind::Nil,
                        pos,
                    })),
                    ExprNode::Var(s, o) => vals.push(Arc::new(Expr {
                        kind: Kind::Var(ir.str_arc(s), o),
                        pos,
                    })),
                    ExprNode::If {
                        cond,
                        then_br,
                        else_br,
                    } => {
                        stack.push(Task::ExitExpr(id));
                        stack.push(Task::EnterExpr(else_br));
                        stack.push(Task::EnterExpr(then_br));
                        stack.push(Task::EnterExpr(cond));
                    }
                    ExprNode::Cond {
                        clauses_start,
                        clauses_len,
                        default,
                    } => {
                        stack.push(Task::ExitExpr(id));
                        stack.push(Task::EnterExpr(default));
                        for &(c, t) in ir.expr_pair_slice(clauses_start, clauses_len).iter().rev() {
                            stack.push(Task::EnterExpr(t));
                            stack.push(Task::EnterExpr(c));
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
                        stack.push(Task::ExitExpr(id));
                        stack.push(Task::EnterExpr(body));
                        for &(_, e) in ir.pat_expr_slice(binds_start, binds_len).iter().rev() {
                            stack.push(Task::EnterExpr(e));
                        }
                    }
                    ExprNode::Recur {
                        args_start,
                        args_len,
                    }
                    | ExprNode::Call {
                        args_start,
                        args_len,
                    } => {
                        stack.push(Task::ExitExpr(id));
                        for &a in ir.expr_slice(args_start, args_len).iter().rev() {
                            stack.push(Task::EnterExpr(a));
                        }
                    }
                    ExprNode::List {
                        elems_start,
                        elems_len,
                    }
                    | ExprNode::Set {
                        elems_start,
                        elems_len,
                    }
                    | ExprNode::Tuple {
                        elems_start,
                        elems_len,
                    } => {
                        stack.push(Task::ExitExpr(id));
                        for &e in ir.expr_slice(elems_start, elems_len).iter().rev() {
                            stack.push(Task::EnterExpr(e));
                        }
                    }
                    ExprNode::Map {
                        pairs_start,
                        pairs_len,
                    } => {
                        stack.push(Task::ExitExpr(id));
                        for &(k, v) in ir.expr_pair_slice(pairs_start, pairs_len).iter().rev() {
                            stack.push(Task::EnterExpr(v));
                            stack.push(Task::EnterExpr(k));
                        }
                    }
                    ExprNode::Record {
                        fields_start,
                        fields_len,
                    } => {
                        stack.push(Task::ExitExpr(id));
                        for &(_, e) in ir.field_expr_slice(fields_start, fields_len).iter().rev() {
                            stack.push(Task::EnterExpr(e));
                        }
                    }
                    ExprNode::Match {
                        scrutinee,
                        arms_start,
                        arms_len,
                    } => {
                        stack.push(Task::ExitExpr(id));
                        for &(_, b) in ir.pat_expr_slice(arms_start, arms_len).iter().rev() {
                            stack.push(Task::EnterExpr(b));
                        }
                        stack.push(Task::EnterExpr(scrutinee));
                    }
                    ExprNode::Recover {
                        body,
                        arms_start,
                        arms_len,
                    } => {
                        stack.push(Task::ExitExpr(id));
                        for &(_, h) in ir.pat_expr_slice(arms_start, arms_len).iter().rev() {
                            stack.push(Task::EnterExpr(h));
                        }
                        stack.push(Task::EnterExpr(body));
                    }
                    ExprNode::Fail(e) | ExprNode::Try(e) | ExprNode::GetField { target: e, .. } => {
                        stack.push(Task::ExitExpr(id));
                        stack.push(Task::EnterExpr(e));
                    }
                    ExprNode::Finally { body, cleanup } => {
                        stack.push(Task::ExitExpr(id));
                        stack.push(Task::EnterExpr(cleanup));
                        stack.push(Task::EnterExpr(body));
                    }
                    ExprNode::SetFields {
                        target,
                        updates_start,
                        updates_len,
                    } => {
                        stack.push(Task::ExitExpr(id));
                        for &(_, e) in ir.field_expr_slice(updates_start, updates_len).iter().rev()
                        {
                            stack.push(Task::EnterExpr(e));
                        }
                        stack.push(Task::EnterExpr(target));
                    }
                    ExprNode::UpdateField { target, func, .. } => {
                        stack.push(Task::ExitExpr(id));
                        stack.push(Task::EnterExpr(func));
                        stack.push(Task::EnterExpr(target));
                    }
                    ExprNode::Variant {
                        enum_id,
                        tag,
                        payload: None,
                    } => {
                        let (enum_name, variants) =
                            materialize_enum_variants(ir, aliases, enum_id, &mut enum_cache);
                        vals.push(Arc::new(Expr {
                            kind: Kind::Variant {
                                enum_name,
                                tag: ir.str_arc(tag),
                                variants,
                                payload: None,
                            },
                            pos,
                        }));
                    }
                    ExprNode::Variant {
                        payload: Some(p), ..
                    } => {
                        stack.push(Task::ExitExpr(id));
                        stack.push(Task::EnterExpr(p));
                    }
                    ExprNode::Lambda(lam_id) => {
                        let lam = ir.lambda(lam_id);
                        stack.push(Task::ExitLambda(lam_id, Some(pos)));
                        stack.push(Task::EnterExpr(lam.body));
                    }
                }
            }
            Task::ExitExpr(id) => {
                let pos = ir.expr_pos(id);
                let kind = match ir.expr(id) {
                    ExprNode::If { .. } => {
                        let f = vals.pop().expect("if f");
                        let t = vals.pop().expect("if t");
                        let c = vals.pop().expect("if c");
                        Kind::If(c, t, f)
                    }
                    ExprNode::Cond { clauses_len, .. } => {
                        let default = vals.pop().expect("cond default");
                        let n = clauses_len as usize * 2;
                        let start = vals.len() - n;
                        let flat: Vec<E> = vals.drain(start..).collect();
                        let mut clauses = Vec::with_capacity(clauses_len as usize);
                        let mut it = flat.into_iter();
                        while let (Some(c), Some(t)) = (it.next(), it.next()) {
                            clauses.push((c, t));
                        }
                        Kind::Cond(clauses, default)
                    }
                    ExprNode::Let {
                        binds_start,
                        binds_len,
                        ..
                    } => {
                        let body = vals.pop().expect("let body");
                        let n = binds_len as usize;
                        let start = vals.len() - n;
                        let es: Vec<E> = vals.drain(start..).collect();
                        let binds = ir
                            .pat_expr_slice(binds_start, binds_len)
                            .iter()
                            .zip(es)
                            .map(|(&(p, _), e)| {
                                (materialize_pat(ir, aliases, p, &mut enum_cache), e)
                            })
                            .collect();
                        Kind::Let(binds, body)
                    }
                    ExprNode::Loop {
                        binds_start,
                        binds_len,
                        ..
                    } => {
                        let body = vals.pop().expect("loop body");
                        let n = binds_len as usize;
                        let start = vals.len() - n;
                        let es: Vec<E> = vals.drain(start..).collect();
                        let binds = ir
                            .pat_expr_slice(binds_start, binds_len)
                            .iter()
                            .zip(es)
                            .map(|(&(p, _), e)| {
                                (materialize_pat(ir, aliases, p, &mut enum_cache), e)
                            })
                            .collect();
                        Kind::Loop(binds, body)
                    }
                    ExprNode::Recur { args_len, .. } => {
                        let start = vals.len() - args_len as usize;
                        Kind::Recur(vals.drain(start..).collect())
                    }
                    ExprNode::Call { args_len, .. } => {
                        let start = vals.len() - args_len as usize;
                        Kind::Call(vals.drain(start..).collect())
                    }
                    ExprNode::List { elems_len, .. } => {
                        let start = vals.len() - elems_len as usize;
                        Kind::List(vals.drain(start..).collect())
                    }
                    ExprNode::Set { elems_len, .. } => {
                        let start = vals.len() - elems_len as usize;
                        Kind::Set(vals.drain(start..).collect())
                    }
                    ExprNode::Tuple { elems_len, .. } => {
                        let start = vals.len() - elems_len as usize;
                        Kind::Tuple(vals.drain(start..).collect())
                    }
                    ExprNode::Map { pairs_len, .. } => {
                        let start = vals.len() - pairs_len as usize * 2;
                        let flat: Vec<E> = vals.drain(start..).collect();
                        let mut pairs = Vec::with_capacity(pairs_len as usize);
                        let mut it = flat.into_iter();
                        while let (Some(k), Some(v)) = (it.next(), it.next()) {
                            pairs.push((k, v));
                        }
                        Kind::Map(pairs)
                    }
                    ExprNode::Record {
                        fields_start,
                        fields_len,
                    } => {
                        let start = vals.len() - fields_len as usize;
                        let es: Vec<E> = vals.drain(start..).collect();
                        let fields = ir
                            .field_expr_slice(fields_start, fields_len)
                            .iter()
                            .zip(es)
                            .map(|(&(k, _), e)| (ir.str_arc(k), e))
                            .collect();
                        Kind::Record(fields)
                    }
                    ExprNode::Match {
                        arms_start,
                        arms_len,
                        ..
                    } => {
                        let start = vals.len() - arms_len as usize;
                        let bodies: Vec<E> = vals.drain(start..).collect();
                        let scrutinee = vals.pop().expect("match scrutinee");
                        let arms = ir
                            .pat_expr_slice(arms_start, arms_len)
                            .iter()
                            .zip(bodies)
                            .map(|(&(p, _), b)| {
                                (materialize_pat(ir, aliases, p, &mut enum_cache), b)
                            })
                            .collect();
                        Kind::Match(scrutinee, arms)
                    }
                    ExprNode::Recover {
                        arms_start,
                        arms_len,
                        ..
                    } => {
                        let start = vals.len() - arms_len as usize;
                        let handlers: Vec<E> = vals.drain(start..).collect();
                        let body = vals.pop().expect("recover body");
                        let arms = ir
                            .pat_expr_slice(arms_start, arms_len)
                            .iter()
                            .zip(handlers)
                            .map(|(&(p, _), h)| {
                                (materialize_pat(ir, aliases, p, &mut enum_cache), h)
                            })
                            .collect();
                        Kind::Recover(body, arms)
                    }
                    ExprNode::Fail(_) => Kind::Fail(vals.pop().expect("fail")),
                    ExprNode::Try(_) => Kind::Try(vals.pop().expect("try")),
                    ExprNode::Finally { .. } => {
                        let cleanup = vals.pop().expect("cleanup");
                        let body = vals.pop().expect("body");
                        Kind::Finally(body, cleanup)
                    }
                    ExprNode::GetField { field, .. } => {
                        Kind::GetField(vals.pop().expect("get field"), ir.str_arc(field))
                    }
                    ExprNode::SetFields {
                        updates_start,
                        updates_len,
                        ..
                    } => {
                        let start = vals.len() - updates_len as usize;
                        let es: Vec<E> = vals.drain(start..).collect();
                        let target = vals.pop().expect("set fields target");
                        let updates = ir
                            .field_expr_slice(updates_start, updates_len)
                            .iter()
                            .zip(es)
                            .map(|(&(k, _), e)| (ir.str_arc(k), e))
                            .collect();
                        Kind::SetFields(target, updates)
                    }
                    ExprNode::UpdateField { field, .. } => {
                        let func = vals.pop().expect("update fn");
                        let target = vals.pop().expect("update target");
                        Kind::UpdateField(target, ir.str_arc(field), func)
                    }
                    ExprNode::Variant { enum_id, tag, .. } => {
                        let payload = vals.pop().expect("variant payload");
                        let (enum_name, variants) =
                            materialize_enum_variants(ir, aliases, enum_id, &mut enum_cache);
                        Kind::Variant {
                            enum_name,
                            tag: ir.str_arc(tag),
                            variants,
                            payload: Some(payload),
                        }
                    }
                    _ => unreachable!(),
                };
                vals.push(Arc::new(Expr { kind, pos }));
            }
        }
    }
    root_out.expect("root lambda")
}

#[cfg(feature = "modules")]
fn sig_type_from_hint_iter(root: &Hint) -> SigType {
    enum Task<'a> {
        Enter(&'a Hint),
        Exit(&'a Hint),
    }
    let mut stack = vec![Task::Enter(root)];
    let mut vals: Vec<SigType> = Vec::new();
    while let Some(task) = stack.pop() {
        match task {
            Task::Enter(h) => match h {
                Hint::Int => vals.push(SigType::Int),
                Hint::Float => vals.push(SigType::Float),
                Hint::Text => vals.push(SigType::Text),
                Hint::Bool => vals.push(SigType::Bool),
                Hint::Char => vals.push(SigType::Char),
                Hint::Unit => vals.push(SigType::Unit),
                Hint::Enum(name, variants) => {
                    vals.push(SigType::Enum(Arc::clone(name), Arc::clone(variants)));
                }
                Hint::Option(inner) | Hint::List(inner) | Hint::Set(inner) => {
                    stack.push(Task::Exit(h));
                    stack.push(Task::Enter(inner));
                }
                #[cfg(feature = "pipe")]
                Hint::Pipe(inner) => {
                    stack.push(Task::Exit(h));
                    stack.push(Task::Enter(inner));
                }
                Hint::Map(k, v) => {
                    stack.push(Task::Exit(h));
                    stack.push(Task::Enter(v));
                    stack.push(Task::Enter(k));
                }
                Hint::Tuple(items) => {
                    stack.push(Task::Exit(h));
                    for item in items.iter().rev() {
                        stack.push(Task::Enter(item));
                    }
                }
                Hint::Record(fields) | Hint::OpenRecord(fields) => {
                    stack.push(Task::Exit(h));
                    for v in fields.values().rev() {
                        stack.push(Task::Enter(v));
                    }
                }
            },
            Task::Exit(h) => match h {
                Hint::Option(_) => {
                    let inner = vals.pop().expect("opt");
                    vals.push(SigType::Option(Box::new(inner)));
                }
                Hint::List(_) => {
                    let inner = vals.pop().expect("list");
                    vals.push(SigType::List(Box::new(inner)));
                }
                Hint::Set(_) => {
                    let inner = vals.pop().expect("set");
                    vals.push(SigType::Set(Box::new(inner)));
                }
                Hint::Map(_, _) => {
                    let v = vals.pop().expect("map v");
                    let k = vals.pop().expect("map k");
                    vals.push(SigType::Map(Box::new(k), Box::new(v)));
                }
                Hint::Tuple(items) => {
                    let start = vals.len() - items.len();
                    let elems = vals.drain(start..).collect();
                    vals.push(SigType::Tuple(elems));
                }
                Hint::Record(fields) => {
                    let start = vals.len() - fields.len();
                    let fvals: Vec<SigType> = vals.drain(start..).collect();
                    let mut map = BTreeMap::new();
                    for (k, v) in fields.keys().zip(fvals) {
                        map.insert(Arc::clone(k), v);
                    }
                    vals.push(SigType::Record(map));
                }
                Hint::OpenRecord(fields) => {
                    let start = vals.len() - fields.len();
                    let fvals: Vec<SigType> = vals.drain(start..).collect();
                    let mut map = BTreeMap::new();
                    for (k, v) in fields.keys().zip(fvals) {
                        map.insert(Arc::clone(k), v);
                    }
                    vals.push(SigType::OpenRecord(map));
                }
                #[cfg(feature = "pipe")]
                Hint::Pipe(_) => {
                    let inner = vals.pop().expect("pipe");
                    vals.push(SigType::Pipe(Box::new(inner)));
                }
                _ => unreachable!(),
            },
        }
    }
    vals.pop().expect("sig type from hint")
}

#[cfg(feature = "modules")]
fn materialize_sig_type(
    ir: &IrArena,
    aliases: &TypeAliases,
    root: SigTypeId,
    enum_cache: &mut EnumVariantCache,
) -> SigType {
    enum Task {
        EnterType(SigTypeId),
        ExitType(SigTypeId),
        ExitEffect(SigEffectRowId),
    }
    let mut stack = vec![Task::EnterType(root)];
    let mut type_vals: Vec<SigType> = Vec::new();
    let mut eff_vals: Vec<SigEffectRow> = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            Task::EnterType(id) => match ir.sig_type(id) {
                SigTypeNode::Int => type_vals.push(SigType::Int),
                SigTypeNode::Float => type_vals.push(SigType::Float),
                SigTypeNode::Text => type_vals.push(SigType::Text),
                SigTypeNode::Bool => type_vals.push(SigType::Bool),
                SigTypeNode::Char => type_vals.push(SigType::Char),
                SigTypeNode::Unit => type_vals.push(SigType::Unit),
                SigTypeNode::Var(s) => type_vals.push(SigType::Var(ir.str_arc(s))),
                SigTypeNode::Alias(s) => {
                    let name = ir.str(s);
                    let aid = aliases.ir().lookup_str(name).expect("known alias");
                    let hint = match aliases.ir().type_defs.get(&aid).expect("alias def") {
                        TypeDefEntry::Alias { rhs, .. } => {
                            materialize_hint(aliases.ir(), aliases, *rhs, enum_cache)
                        }
                        TypeDefEntry::Enum { enum_id, .. } => {
                            let (en, vs) = materialize_enum_variants(
                                aliases.ir(),
                                aliases,
                                *enum_id,
                                enum_cache,
                            );
                            Hint::Enum(en, vs)
                        }
                    };
                    type_vals.push(sig_type_from_hint_iter(&hint));
                }
                SigTypeNode::Enum(enum_id) => {
                    let (en, vs) = materialize_enum_variants(ir, aliases, enum_id, enum_cache);
                    type_vals.push(SigType::Enum(en, vs));
                }
                SigTypeNode::Option(inner) | SigTypeNode::List(inner) | SigTypeNode::Set(inner) => {
                    stack.push(Task::ExitType(id));
                    stack.push(Task::EnterType(inner));
                }
                #[cfg(feature = "pipe")]
                SigTypeNode::Pipe(inner) => {
                    stack.push(Task::ExitType(id));
                    stack.push(Task::EnterType(inner));
                }
                SigTypeNode::Map(k, v) => {
                    stack.push(Task::ExitType(id));
                    stack.push(Task::EnterType(v));
                    stack.push(Task::EnterType(k));
                }
                SigTypeNode::Tuple { start, len } => {
                    stack.push(Task::ExitType(id));
                    for &e in ir.sig_type_slice(start, len).iter().rev() {
                        stack.push(Task::EnterType(e));
                    }
                }
                SigTypeNode::Record { start, len } | SigTypeNode::OpenRecord { start, len } => {
                    stack.push(Task::ExitType(id));
                    for &(_, v) in ir.sig_field_slice(start, len).iter().rev() {
                        stack.push(Task::EnterType(v));
                    }
                }
                SigTypeNode::Fn {
                    args_start,
                    args_len,
                    ret,
                    eff,
                } => {
                    let eff_node = ir.sig_effect(eff);
                    stack.push(Task::ExitType(id));
                    stack.push(Task::ExitEffect(eff));
                    for &f in ir
                        .sig_type_slice(eff_node.fails_start, eff_node.fails_len)
                        .iter()
                        .rev()
                    {
                        stack.push(Task::EnterType(f));
                    }
                    stack.push(Task::EnterType(ret));
                    for &a in ir.sig_type_slice(args_start, args_len).iter().rev() {
                        stack.push(Task::EnterType(a));
                    }
                }
            },
            Task::ExitEffect(eff_id) => {
                let eff_node = ir.sig_effect(eff_id);
                let start = type_vals.len() - eff_node.fails_len as usize;
                let fails: Vec<SigType> = type_vals.drain(start..).collect();
                eff_vals.push(SigEffectRow {
                    io: eff_node.io,
                    fails,
                    tail: eff_node.tail.map(|t| ir.str_arc(t)),
                });
            }
            Task::ExitType(id) => match ir.sig_type(id) {
                SigTypeNode::Option(_) => {
                    let inner = type_vals.pop().expect("opt");
                    type_vals.push(SigType::Option(Box::new(inner)));
                }
                SigTypeNode::List(_) => {
                    let inner = type_vals.pop().expect("list");
                    type_vals.push(SigType::List(Box::new(inner)));
                }
                SigTypeNode::Set(_) => {
                    let inner = type_vals.pop().expect("set");
                    type_vals.push(SigType::Set(Box::new(inner)));
                }
                SigTypeNode::Map(_, _) => {
                    let v = type_vals.pop().expect("map v");
                    let k = type_vals.pop().expect("map k");
                    type_vals.push(SigType::Map(Box::new(k), Box::new(v)));
                }
                SigTypeNode::Tuple { len, .. } => {
                    let start = type_vals.len() - len as usize;
                    let elems = type_vals.drain(start..).collect();
                    type_vals.push(SigType::Tuple(elems));
                }
                SigTypeNode::Record { start, len } => {
                    let ds = type_vals.len() - len as usize;
                    let fvals: Vec<SigType> = type_vals.drain(ds..).collect();
                    let mut map = BTreeMap::new();
                    for (&(k, _), v) in ir.sig_field_slice(start, len).iter().zip(fvals) {
                        map.insert(ir.str_arc(k), v);
                    }
                    type_vals.push(SigType::Record(map));
                }
                SigTypeNode::OpenRecord { start, len } => {
                    let ds = type_vals.len() - len as usize;
                    let fvals: Vec<SigType> = type_vals.drain(ds..).collect();
                    let mut map = BTreeMap::new();
                    for (&(k, _), v) in ir.sig_field_slice(start, len).iter().zip(fvals) {
                        map.insert(ir.str_arc(k), v);
                    }
                    type_vals.push(SigType::OpenRecord(map));
                }
                #[cfg(feature = "pipe")]
                SigTypeNode::Pipe(_) => {
                    let inner = type_vals.pop().expect("pipe");
                    type_vals.push(SigType::Pipe(Box::new(inner)));
                }
                SigTypeNode::Fn { args_len, .. } => {
                    let eff = eff_vals.pop().expect("fn eff");
                    let ret = type_vals.pop().expect("fn ret");
                    let start = type_vals.len() - args_len as usize;
                    let args: Vec<SigType> = type_vals.drain(start..).collect();
                    type_vals.push(SigType::Fn(args, Box::new(ret), eff));
                }
                _ => unreachable!(),
            },
        }
    }
    type_vals.pop().expect("materialized sig type")
}

#[cfg(feature = "modules")]
fn materialize_defsig(ir: &IrArena, aliases: &TypeAliases, sig: DefSigIr) -> DefSig {
    let mut enum_cache = BTreeMap::new();
    let params = ir
        .sig_type_slice(sig.params_start, sig.params_len)
        .iter()
        .map(|&p| materialize_sig_type(ir, aliases, p, &mut enum_cache))
        .collect();
    let ret = materialize_sig_type(ir, aliases, sig.ret, &mut enum_cache);
    let eff_node = ir.sig_effect(sig.effects);
    let fails = ir
        .sig_type_slice(eff_node.fails_start, eff_node.fails_len)
        .iter()
        .map(|&f| materialize_sig_type(ir, aliases, f, &mut enum_cache))
        .collect();
    let effects = SigEffectRow {
        io: eff_node.io,
        fails,
        tail: eff_node.tail.map(|t| ir.str_arc(t)),
    };
    DefSig {
        name: ir.str_arc(sig.name),
        params,
        ret,
        effects,
        pos: sig.pos,
    }
}
