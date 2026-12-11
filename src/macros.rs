use crate::ast::Pos;
use crate::diag::Diagnostic;
use crate::syntax::{
    parse_prelude_forms_with, SourceLimits, SymbolOrigin, Syntax, SyntaxKind, DEFAULT_MAX_NESTING,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Default cap on nested macro expansions.
pub const DEFAULT_MAX_EXPANSION_DEPTH: usize = 128;

/// Default budget on the number of syntax nodes macro expansion may produce.
pub const DEFAULT_MAX_EXPANSION_NODES: usize = 10_000;

/// Bounds on macro expansion nesting depth, produced syntax nodes and the
/// delimiter nesting of the expanded form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExpansionLimits {
    /// Maximum nested macro expansion depth.
    pub max_depth: usize,
    /// Maximum total syntax nodes produced by macro expansion.
    pub max_nodes: usize,
    /// Maximum delimiter nesting of the expanded form, which later passes
    /// recurse through; a macro call counts as the form it expands to.
    pub max_nesting: usize,
}

impl Default for ExpansionLimits {
    fn default() -> Self {
        Self {
            max_depth: DEFAULT_MAX_EXPANSION_DEPTH,
            max_nodes: DEFAULT_MAX_EXPANSION_NODES,
            max_nesting: DEFAULT_MAX_NESTING,
        }
    }
}

struct MacroDef {
    name: Arc<str>,
    rules: Vec<Rule>,
    user_source: Option<Arc<str>>,
    diag_source: Option<Arc<str>>,
}

#[derive(Clone, Copy)]
struct PatId(u32);

#[derive(Clone, Copy)]
struct SeqId(u32);

struct PatArena {
    elems: Vec<PatElem>,
    seqs: Vec<SeqPattern>,
}

impl PatArena {
    fn new() -> Self {
        Self {
            elems: Vec::new(),
            seqs: Vec::new(),
        }
    }

    fn alloc_elem(&mut self, elem: PatElem) -> PatId {
        let id = PatId(self.elems.len() as u32);
        self.elems.push(elem);
        id
    }

    fn alloc_seq(&mut self, seq: SeqPattern) -> SeqId {
        let id = SeqId(self.seqs.len() as u32);
        self.seqs.push(seq);
        id
    }

    fn elem(&self, id: PatId) -> &PatElem {
        &self.elems[id.0 as usize]
    }

    fn seq(&self, id: SeqId) -> &SeqPattern {
        &self.seqs[id.0 as usize]
    }
}

struct Rule {
    arena: PatArena,
    pattern: SeqId,
    template: Syntax,
}

struct SeqPattern {
    prefix: Vec<PatId>,
    repeat: Option<PatId>,
    suffix: Vec<PatId>,
}

enum KeyMapVal {
    Required(PatId),
    Optional { var: Arc<str>, default: Syntax },
}

struct KeyMapEntry {
    key: Arc<str>,
    val: KeyMapVal,
}

enum PatElem {
    Var(Arc<str>),
    Symbol(Arc<str>),
    Key(Arc<str>),
    Int(i64),
    Float(u64),
    Bool(bool),
    Char(char),
    Str(Arc<str>),
    Unit,
    Nil,
    Quote(PatId),
    List(SeqId),
    Vector(SeqId),
    Set(SeqId),
    Map(Vec<(PatId, PatId)>),
    KeyMap {
        entries: Vec<KeyMapEntry>,
        rest: Option<Arc<str>>,
    },
}

#[derive(Clone, Copy)]
struct BindingId(u32);

enum BindingNode {
    One(Syntax),
    Many(Vec<BindingId>),
}

struct BindingArena {
    nodes: Vec<BindingNode>,
}

impl BindingArena {
    fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    fn alloc(&mut self, node: BindingNode) -> BindingId {
        let id = BindingId(self.nodes.len() as u32);
        self.nodes.push(node);
        id
    }

    fn get(&self, id: BindingId) -> &BindingNode {
        &self.nodes[id.0 as usize]
    }
}

type Bindings = HashMap<Arc<str>, BindingId>;

struct Expander<'a> {
    prelude_macros: &'a HashMap<Arc<str>, MacroDef>,
    user_macros: HashMap<Arc<str>, MacroDef>,
    reserved: &'a BTreeSet<String>,
    template_source: Option<Arc<str>>,
    template_diag_source: Option<Arc<str>>,
    reserved_binder: Option<Diagnostic>,
    limits: ExpansionLimits,
    nodes_produced: usize,
    nesting: usize,
    next_id: usize,
    used_names: HashSet<Arc<str>>,
}

fn map_macro_err(d: Diagnostic) -> Diagnostic {
    if d.kind == crate::diag::DiagnosticKind::Type {
        d.with_kind(crate::diag::DiagnosticKind::Macro)
    } else {
        d
    }
}

impl Expander<'_> {
    fn rename_binder(&mut self, name: &str, pos: Pos) -> Arc<str> {
        if let Some(source) = &self.template_source {
            if self.reserved_binder.is_none() {
                let reservation = crate::lower::Reservation::new(self.reserved, source);
                self.reserved_binder = reservation.check(name, pos).err().map(|d| {
                    if let Some(diag_src) = &self.template_diag_source {
                        d.with_source(diag_src.as_ref())
                    } else {
                        d
                    }
                });
            }
        }
        self.fresh_name(name)
    }

    fn fresh_name(&mut self, base: &str) -> Arc<str> {
        loop {
            self.next_id += 1;
            let candidate: Arc<str> = Arc::from(format!("{base}__m{}", self.next_id));
            if !self.used_names.contains(&candidate) {
                self.used_names.insert(Arc::clone(&candidate));
                return candidate;
            }
        }
    }

    fn charge_node(&mut self, macro_name: &str, pos: Pos) -> Result<(), Diagnostic> {
        self.nodes_produced += 1;
        if self.nodes_produced > self.limits.max_nodes {
            return Err(Diagnostic::new(
                format!(
                    "macro `{macro_name}` exceeded the expansion node budget of {}",
                    self.limits.max_nodes
                ),
                pos,
            )
            .with_kind(crate::diag::DiagnosticKind::Limit));
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn expand_declaration(
    preludes: &[String],
    local_defs: &[Syntax],
    form: Syntax,
    limits: ExpansionLimits,
) -> Result<Syntax, Diagnostic> {
    let sources = local_defs.iter().map(|def| ("", None, def));
    let prelude_macros = PreludeMacros::compile(preludes, SourceLimits::default())?;
    expand_reserving(&prelude_macros, sources, &BTreeSet::new(), form, limits)
}

#[cfg(test)]
thread_local! {
    static PRELUDE_COMPILES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn prelude_compiles_on_this_thread() -> usize {
    PRELUDE_COMPILES.with(std::cell::Cell::get)
}

/// The macros defined by a dialect's preludes, parsed and compiled.
pub(crate) struct PreludeMacros {
    defs: HashMap<Arc<str>, MacroDef>,
}

impl PreludeMacros {
    fn compile(preludes: &[String], source_limits: SourceLimits) -> Result<Self, Diagnostic> {
        Self::compile_inner(preludes, source_limits).map_err(map_macro_err)
    }

    fn compile_inner(preludes: &[String], source_limits: SourceLimits) -> Result<Self, Diagnostic> {
        #[cfg(test)]
        PRELUDE_COMPILES.with(|c| c.set(c.get() + 1));
        let mut defs = HashMap::new();
        for prelude in preludes {
            let forms = parse_prelude_forms_with(prelude, source_limits)?;
            for item in forms {
                if !item.is_defsyntax() {
                    return Err(Diagnostic::new(
                        "prelude forms must be (defsyntax name ([pat ...] template) ...)",
                        item.pos,
                    ));
                }
                let def = parse_defsyntax(&item, true)?;
                defs.insert(Arc::clone(&def.name), def);
            }
        }
        Ok(PreludeMacros { defs })
    }

    pub(crate) fn names(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for name in self.defs.keys() {
            out.insert(name.to_string());
        }
        out
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.defs.contains_key(name)
    }
}

/// A dialect's compiled preludes, built on first use and shared by clones.
/// Changing the preludes or their source limits must replace the cache.
#[derive(Clone, Default)]
pub(crate) struct PreludeCache(Arc<std::sync::OnceLock<Result<PreludeMacros, Diagnostic>>>);

impl PreludeCache {
    pub(crate) fn get_or_compile(
        &self,
        preludes: &[String],
        source_limits: SourceLimits,
    ) -> Result<&PreludeMacros, Diagnostic> {
        self.0
            .get_or_init(|| PreludeMacros::compile(preludes, source_limits))
            .as_ref()
            .map_err(Clone::clone)
    }
}

pub(crate) fn expand_reserving<'a>(
    prelude_macros: &PreludeMacros,
    local_defs: impl Iterator<Item = (&'a str, Option<&'a str>, &'a Syntax)>,
    reserved: &BTreeSet<String>,
    form: Syntax,
    limits: ExpansionLimits,
) -> Result<Syntax, Diagnostic> {
    expand_reserving_inner(prelude_macros, local_defs, reserved, form, limits)
        .map_err(map_macro_err)
}

fn expand_reserving_inner<'a>(
    prelude_macros: &PreludeMacros,
    local_defs: impl Iterator<Item = (&'a str, Option<&'a str>, &'a Syntax)>,
    reserved: &BTreeSet<String>,
    form: Syntax,
    limits: ExpansionLimits,
) -> Result<Syntax, Diagnostic> {
    let prelude_macros = &prelude_macros.defs;
    let mut user_macros: Option<HashMap<Arc<str>, MacroDef>> = None;
    for (source, diag_source, item) in local_defs {
        let mut def = parse_defsyntax(item, false).map_err(|d| {
            if let Some(src) = diag_source {
                d.with_source(src)
            } else {
                d
            }
        })?;
        def.user_source = Some(Arc::from(source));
        def.diag_source = diag_source.map(Arc::from);
        user_macros
            .get_or_insert_with(HashMap::new)
            .insert(Arc::clone(&def.name), def);
    }
    if prelude_macros.is_empty() && user_macros.is_none() {
        return Ok(form);
    }
    if !needs_expansion(
        &form,
        prelude_macros,
        user_macros.as_ref(),
        limits.max_nesting,
    ) {
        return Ok(form);
    }
    #[allow(clippy::manual_unwrap_or_default)]
    let user_macros = match user_macros {
        Some(m) => m,
        None => HashMap::new(),
    };
    let mut used_names = HashSet::new();
    collect_symbols(&form, &mut used_names);
    let mut state = Expander {
        prelude_macros,
        user_macros,
        reserved,
        template_source: None,
        template_diag_source: None,
        reserved_binder: None,
        limits,
        nodes_produced: 0,
        nesting: 0,
        next_id: 0,
        used_names,
    };
    expand_root(form, &mut state)
}

fn push_scan_item<'a>(
    item: (&'a Syntax, usize),
    inline: &mut [(&'a Syntax, usize); 8],
    inline_len: &mut usize,
    overflow: &mut Vec<(&'a Syntax, usize)>,
) {
    if *inline_len < 8 {
        inline[*inline_len] = item;
        *inline_len += 1;
    } else {
        overflow.push(item);
    }
}

fn needs_expansion(
    root: &Syntax,
    prelude_macros: &HashMap<Arc<str>, MacroDef>,
    user_macros: Option<&HashMap<Arc<str>, MacroDef>>,
    max_nesting: usize,
) -> bool {
    let mut inline: [(&Syntax, usize); 8] = [(root, 0); 8];
    let mut inline_len = 1usize;
    let mut overflow: Vec<(&Syntax, usize)> = Vec::new();
    while let Some((node, nesting)) = if let Some(top) = overflow.pop() {
        Some(top)
    } else if inline_len > 0 {
        inline_len -= 1;
        Some(inline[inline_len])
    } else {
        None
    } {
        match &node.kind {
            SyntaxKind::Quote(inner) => {
                if nesting >= max_nesting {
                    return true;
                }
                if let SyntaxKind::List(elems) = &inner.kind {
                    for elem in elems.iter().rev() {
                        push_scan_item(
                            (elem, nesting + 1),
                            &mut inline,
                            &mut inline_len,
                            &mut overflow,
                        );
                    }
                } else {
                    push_scan_item(
                        (inner, nesting + 1),
                        &mut inline,
                        &mut inline_len,
                        &mut overflow,
                    );
                }
            }
            SyntaxKind::List(items) => {
                if nesting >= max_nesting {
                    return true;
                }
                if let Some(SyntaxKind::Symbol(head)) = items.first().map(|n| &n.kind) {
                    if matches!(head.as_ref(), "syntax/text" | "syntax/line") {
                        continue;
                    }
                    if prelude_macros.contains_key(head)
                        || user_macros.is_some_and(|m| m.contains_key(head))
                    {
                        return true;
                    }
                }
                for item in items.iter().rev() {
                    push_scan_item(
                        (item, nesting + 1),
                        &mut inline,
                        &mut inline_len,
                        &mut overflow,
                    );
                }
            }
            SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
                if nesting >= max_nesting {
                    return true;
                }
                for item in items.iter().rev() {
                    push_scan_item(
                        (item, nesting + 1),
                        &mut inline,
                        &mut inline_len,
                        &mut overflow,
                    );
                }
            }
            SyntaxKind::Map(entries) => {
                if nesting >= max_nesting {
                    return true;
                }
                for (k, v) in entries.iter().rev() {
                    push_scan_item(
                        (v, nesting + 1),
                        &mut inline,
                        &mut inline_len,
                        &mut overflow,
                    );
                    push_scan_item(
                        (k, nesting + 1),
                        &mut inline,
                        &mut inline_len,
                        &mut overflow,
                    );
                }
            }
            _ => {}
        }
    }
    false
}

fn is_pat_var(name: &str) -> bool {
    name.len() > 1 && name.starts_with('?')
}

fn is_ellipsis(node: &Syntax) -> bool {
    matches!(&node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "...")
}

fn collect_symbols(root: &Syntax, out: &mut HashSet<Arc<str>>) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match &node.kind {
            SyntaxKind::Symbol(s) => {
                out.insert(Arc::clone(s));
            }
            SyntaxKind::Quote(inner) => stack.push(inner),
            SyntaxKind::List(xs) | SyntaxKind::Vector(xs) | SyntaxKind::Set(xs) => {
                stack.extend(xs.iter().rev());
            }
            SyntaxKind::Map(entries) => {
                for (k, v) in entries.iter().rev() {
                    stack.push(v);
                    stack.push(k);
                }
            }
            _ => {}
        }
    }
}

fn parse_defsyntax(form: &Syntax, is_prelude: bool) -> Result<MacroDef, Diagnostic> {
    let SyntaxKind::List(items) = &form.kind else {
        return Err(Diagnostic::new("expected a defsyntax form", form.pos));
    };
    let Some(name_node) = items.get(1) else {
        return Err(Diagnostic::new(
            "defsyntax needs a macro name and at least one rule",
            form.pos,
        ));
    };
    let SyntaxKind::Symbol(name) = &name_node.kind else {
        return Err(Diagnostic::new(
            "defsyntax macro name must be a symbol",
            name_node.pos,
        ));
    };
    let refused_prefix = if is_prelude {
        name.starts_with(crate::syntax::SYNTAX_PREFIX)
            .then_some(crate::syntax::SYNTAX_PREFIX)
    } else {
        crate::syntax::reserved_core_prefix(name)
    };
    if let Some(prefix) = refused_prefix {
        return Err(Diagnostic::new(
            format!("`{name}` uses the reserved `{prefix}` prefix and cannot be defined"),
            name_node.pos,
        ));
    }
    let rule_nodes = &items[2..];
    if rule_nodes.is_empty() {
        return Err(Diagnostic::new(
            format!("defsyntax `{name}` needs at least one rule ([pat ...] template)"),
            form.pos,
        ));
    }
    let def_origin = if is_prelude {
        SymbolOrigin::Prelude
    } else {
        SymbolOrigin::Module
    };
    let mut rules = Vec::with_capacity(rule_nodes.len());
    for rule_node in rule_nodes {
        rules.push(parse_rule(name, rule_node, def_origin)?);
    }
    Ok(MacroDef {
        name: Arc::clone(name),
        rules,
        user_source: None,
        diag_source: None,
    })
}

fn parse_rule(
    macro_name: &str,
    node: &Syntax,
    def_origin: SymbolOrigin,
) -> Result<Rule, Diagnostic> {
    let SyntaxKind::List(parts) = &node.kind else {
        return Err(Diagnostic::new(
            format!("each rule of macro `{macro_name}` must be a list ([pat ...] template)"),
            node.pos,
        ));
    };
    let [pat_node, tmpl_node] = parts.as_slice() else {
        return Err(Diagnostic::new(
            format!("each rule of macro `{macro_name}` takes a pattern vector and one template"),
            node.pos,
        ));
    };
    let SyntaxKind::Vector(pat_elems) = &pat_node.kind else {
        return Err(Diagnostic::new(
            format!("rule pattern of macro `{macro_name}` must be a vector [pat ...]"),
            pat_node.pos,
        ));
    };
    let mut seen = HashSet::new();
    let mut arena = PatArena::new();
    let pattern = compile_seq_pattern(pat_elems, def_origin, &mut seen, &mut arena)?;
    Ok(Rule {
        arena,
        pattern,
        template: tmpl_node.clone(),
    })
}

#[derive(Clone, Copy)]
enum PatSeqWrap {
    Root,
    List,
    Vector,
    Set,
}

enum CompileFrame<'a> {
    Seq {
        wrap: PatSeqWrap,
        nodes: &'a [Syntax],
        idx: usize,
        prefix: Vec<PatId>,
        repeat: Option<PatId>,
        suffix: Vec<PatId>,
    },
    Quote,
    Map {
        entries: &'a [(Syntax, Syntax)],
        idx: usize,
        pending_key: Option<PatId>,
        pairs: Vec<(PatId, PatId)>,
    },
    KeyMap {
        entries: &'a [(Syntax, Syntax)],
        idx: usize,
        pairs: Vec<KeyMapEntry>,
        rest: Option<Arc<str>>,
    },
}

fn enter_tag_origin<'a>(
    mut node: &'a Syntax,
    origin: SymbolOrigin,
    frames: &mut Vec<CloneFrame<'a>>,
) -> Option<Syntax> {
    loop {
        match &node.kind {
            SyntaxKind::Symbol(s) => {
                return Some(Syntax::with_origin(
                    SyntaxKind::Symbol(Arc::clone(s)),
                    node.pos,
                    origin,
                ));
            }
            SyntaxKind::Quote(inner) => {
                frames.push(CloneFrame::Quote {
                    pos: node.pos,
                    origin: node.origin,
                });
                node = inner;
            }
            SyntaxKind::List(xs) => {
                frames.push(CloneFrame::Seq {
                    kind: SeqKind::List,
                    pos: node.pos,
                    origin: node.origin,
                    items: xs,
                    idx: 0,
                    out: Vec::with_capacity(xs.len()),
                });
                return None;
            }
            SyntaxKind::Vector(xs) => {
                frames.push(CloneFrame::Seq {
                    kind: SeqKind::Vector,
                    pos: node.pos,
                    origin: node.origin,
                    items: xs,
                    idx: 0,
                    out: Vec::with_capacity(xs.len()),
                });
                return None;
            }
            SyntaxKind::Set(xs) => {
                frames.push(CloneFrame::Seq {
                    kind: SeqKind::Set,
                    pos: node.pos,
                    origin: node.origin,
                    items: xs,
                    idx: 0,
                    out: Vec::with_capacity(xs.len()),
                });
                return None;
            }
            SyntaxKind::Map(entries) => {
                frames.push(CloneFrame::Map {
                    pos: node.pos,
                    origin: node.origin,
                    entries,
                    idx: 0,
                    pending_key: None,
                    out: Vec::with_capacity(entries.len()),
                });
                return None;
            }
            other => {
                return Some(Syntax::with_origin(other.clone(), node.pos, node.origin));
            }
        }
    }
}

fn tag_syntax_origin(root: &Syntax, origin: SymbolOrigin) -> Syntax {
    let mut frames = Vec::new();
    let mut pending = enter_tag_origin(root, origin, &mut frames);
    loop {
        if let Some(mut syn) = pending.take() {
            loop {
                let Some(top) = frames.last_mut() else {
                    return syn;
                };
                match top {
                    CloneFrame::Quote { pos, origin: o } => {
                        let (p, o) = (*pos, *o);
                        frames.pop();
                        syn = Syntax::with_origin(SyntaxKind::Quote(Box::new(syn)), p, o);
                    }
                    CloneFrame::Seq { out, .. } => {
                        out.push(syn);
                        break;
                    }
                    CloneFrame::Map {
                        pending_key, out, ..
                    } => {
                        if let Some(k) = pending_key.take() {
                            out.push((k, syn));
                        } else {
                            *pending_key = Some(syn);
                        }
                        break;
                    }
                }
            }
        }
        let next = match frames.last_mut().expect("active tag origin frame") {
            CloneFrame::Seq { items, idx, .. } => {
                if *idx < items.len() {
                    let c = &items[*idx];
                    *idx += 1;
                    Some(c)
                } else {
                    None
                }
            }
            CloneFrame::Map {
                entries,
                idx,
                pending_key,
                ..
            } => {
                if *idx < entries.len() {
                    if pending_key.is_some() {
                        let v = &entries[*idx].1;
                        *idx += 1;
                        Some(v)
                    } else {
                        Some(&entries[*idx].0)
                    }
                } else {
                    None
                }
            }
            CloneFrame::Quote { .. } => unreachable!("quote resolves via pending"),
        };
        if let Some(child) = next {
            pending = enter_tag_origin(child, origin, &mut frames);
            continue;
        }
        pending = Some(match frames.pop().expect("finished tag origin frame") {
            CloneFrame::Seq {
                kind,
                pos,
                origin: o,
                out,
                ..
            } => {
                let sk = match kind {
                    SeqKind::List => SyntaxKind::List(out),
                    SeqKind::Vector => SyntaxKind::Vector(out),
                    SeqKind::Set => SyntaxKind::Set(out),
                };
                Syntax::with_origin(sk, pos, o)
            }
            CloneFrame::Map {
                pos,
                origin: o,
                out,
                ..
            } => Syntax::with_origin(SyntaxKind::Map(out), pos, o),
            CloneFrame::Quote { .. } => unreachable!("quote resolves via pending"),
        });
    }
}

struct ParsedOpt<'a> {
    var_node: &'a Syntax,
    var: &'a Arc<str>,
    default: &'a Syntax,
}

fn parse_syntax_opt(node: &Syntax) -> Result<Option<ParsedOpt<'_>>, Diagnostic> {
    let SyntaxKind::List(items) = &node.kind else {
        return Ok(None);
    };
    let Some(SyntaxKind::Symbol(head)) = items.first().map(|n| &n.kind) else {
        return Ok(None);
    };
    if head.as_ref() != "syntax/opt" {
        return Ok(None);
    }
    if items.len() != 3 {
        return Err(Diagnostic::new(
            "syntax/opt expects exactly two arguments: (syntax/opt ?var default)",
            node.pos,
        ));
    }
    let SyntaxKind::Symbol(var) = &items[1].kind else {
        return Err(Diagnostic::new(
            "first argument to syntax/opt must be a pattern variable like ?x",
            items[1].pos,
        ));
    };
    if !is_pat_var(var) {
        return Err(Diagnostic::new(
            "first argument to syntax/opt must be a pattern variable like ?x",
            items[1].pos,
        ));
    }
    Ok(Some(ParsedOpt {
        var_node: &items[1],
        var,
        default: &items[2],
    }))
}

fn insert_key_map_entry(pairs: &mut Vec<KeyMapEntry>, key: Arc<str>, val: KeyMapVal) {
    let pos = pairs
        .binary_search_by(|entry| entry.key.as_ref().cmp(key.as_ref()))
        .unwrap_or_else(|pos| pos);
    pairs.insert(pos, KeyMapEntry { key, val });
}

fn is_rest_key(node: &Syntax) -> bool {
    matches!(&node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "&")
}

fn check_key_map_entries(entries: &[(Syntax, Syntax)]) -> Result<(), Diagnostic> {
    let mut seen: Vec<&str> = Vec::with_capacity(entries.len());
    let mut seen_rest = false;
    for (k, v) in entries {
        if let SyntaxKind::Key(name) = &k.kind {
            match seen.binary_search(&name.as_ref()) {
                Ok(_) => {
                    let display = name.strip_prefix(':').unwrap_or(name);
                    return Err(Diagnostic::new(
                        format!("duplicate key `:{display}` in defsyntax map pattern"),
                        k.pos,
                    ));
                }
                Err(pos) => seen.insert(pos, name.as_ref()),
            }
        } else if is_rest_key(k) {
            if seen_rest {
                return Err(Diagnostic::new(
                    "a defsyntax map pattern may contain at most one `&` rest entry",
                    k.pos,
                ));
            }
            seen_rest = true;
            let SyntaxKind::Symbol(var) = &v.kind else {
                return Err(Diagnostic::new(
                    "`&` in a defsyntax map pattern must be followed by a pattern variable like ?rest",
                    v.pos,
                ));
            };
            if !is_pat_var(var) {
                return Err(Diagnostic::new(
                    "`&` in a defsyntax map pattern must be followed by a pattern variable like ?rest",
                    v.pos,
                ));
            }
        }
    }
    Ok(())
}

fn enter_compile_elem<'a>(
    mut node: &'a Syntax,
    seen: &mut HashSet<Arc<str>>,
    arena: &mut PatArena,
    frames: &mut Vec<CompileFrame<'a>>,
) -> Result<Option<PatId>, Diagnostic> {
    loop {
        let elem = match &node.kind {
            SyntaxKind::Symbol(s) if is_pat_var(s) => {
                if !seen.insert(Arc::clone(s)) {
                    return Err(Diagnostic::new(
                        format!("duplicate pattern variable `{s}` in defsyntax rule"),
                        node.pos,
                    ));
                }
                PatElem::Var(Arc::clone(s))
            }
            SyntaxKind::Symbol(s) => PatElem::Symbol(Arc::clone(s)),
            SyntaxKind::Key(k) => PatElem::Key(Arc::clone(k)),
            SyntaxKind::Int(n) => PatElem::Int(*n),
            SyntaxKind::Float(x) => PatElem::Float(x.to_bits()),
            SyntaxKind::Bool(b) => PatElem::Bool(*b),
            SyntaxKind::Char(c) => PatElem::Char(*c),
            SyntaxKind::Str(s) => PatElem::Str(Arc::clone(s)),
            SyntaxKind::Unit => PatElem::Unit,
            SyntaxKind::Nil => PatElem::Nil,
            SyntaxKind::Quote(inner) => {
                frames.push(CompileFrame::Quote);
                node = inner;
                continue;
            }
            SyntaxKind::List(xs) => {
                frames.push(CompileFrame::Seq {
                    wrap: PatSeqWrap::List,
                    nodes: xs,
                    idx: 0,
                    prefix: Vec::new(),
                    repeat: None,
                    suffix: Vec::new(),
                });
                return Ok(None);
            }
            SyntaxKind::Vector(xs) => {
                frames.push(CompileFrame::Seq {
                    wrap: PatSeqWrap::Vector,
                    nodes: xs,
                    idx: 0,
                    prefix: Vec::new(),
                    repeat: None,
                    suffix: Vec::new(),
                });
                return Ok(None);
            }
            SyntaxKind::Set(xs) => {
                frames.push(CompileFrame::Seq {
                    wrap: PatSeqWrap::Set,
                    nodes: xs,
                    idx: 0,
                    prefix: Vec::new(),
                    repeat: None,
                    suffix: Vec::new(),
                });
                return Ok(None);
            }
            SyntaxKind::Map(entries) => {
                if !entries.is_empty()
                    && entries
                        .iter()
                        .all(|(k, _)| matches!(k.kind, SyntaxKind::Key(_)) || is_rest_key(k))
                {
                    check_key_map_entries(entries)?;
                    frames.push(CompileFrame::KeyMap {
                        entries,
                        idx: 0,
                        pairs: Vec::with_capacity(entries.len()),
                        rest: None,
                    });
                } else {
                    frames.push(CompileFrame::Map {
                        entries,
                        idx: 0,
                        pending_key: None,
                        pairs: Vec::with_capacity(entries.len()),
                    });
                }
                return Ok(None);
            }
            SyntaxKind::Unsupported => {
                return Err(Diagnostic::new(
                    "this literal is not supported in a defsyntax pattern",
                    node.pos,
                ));
            }
        };
        return Ok(Some(arena.alloc_elem(elem)));
    }
}

fn compile_seq_pattern(
    nodes: &[Syntax],
    def_origin: SymbolOrigin,
    seen: &mut HashSet<Arc<str>>,
    arena: &mut PatArena,
) -> Result<SeqId, Diagnostic> {
    let mut frames = vec![CompileFrame::Seq {
        wrap: PatSeqWrap::Root,
        nodes,
        idx: 0,
        prefix: Vec::new(),
        repeat: None,
        suffix: Vec::new(),
    }];
    let mut pending: Option<PatId> = None;

    loop {
        if let Some(mut pat_id) = pending.take() {
            loop {
                match frames.last_mut().expect("parent frame") {
                    CompileFrame::Seq {
                        prefix,
                        repeat,
                        suffix,
                        ..
                    } => {
                        if repeat.is_some() {
                            suffix.push(pat_id);
                        } else {
                            prefix.push(pat_id);
                        }
                        break;
                    }
                    CompileFrame::Quote => {
                        frames.pop();
                        pat_id = arena.alloc_elem(PatElem::Quote(pat_id));
                    }
                    CompileFrame::Map {
                        pending_key,
                        pairs,
                        idx,
                        ..
                    } => {
                        if let Some(key_id) = pending_key.take() {
                            pairs.push((key_id, pat_id));
                            *idx += 1;
                        } else {
                            *pending_key = Some(pat_id);
                        }
                        break;
                    }
                    CompileFrame::KeyMap {
                        entries,
                        idx,
                        pairs,
                        ..
                    } => {
                        let SyntaxKind::Key(k) = &entries[*idx].0.kind else {
                            unreachable!("KeyMap pending value only comes from SyntaxKind::Key");
                        };
                        insert_key_map_entry(pairs, Arc::clone(k), KeyMapVal::Required(pat_id));
                        *idx += 1;
                        break;
                    }
                }
            }
        }

        let mut opt_var_check: Option<&Syntax> = None;
        let next_node = match frames.last_mut().expect("active frame") {
            CompileFrame::Seq {
                nodes,
                idx,
                prefix,
                repeat,
                ..
            } => {
                let mut found = None;
                while *idx < nodes.len() {
                    let node = &nodes[*idx];
                    *idx += 1;
                    if is_ellipsis(node) {
                        if repeat.is_some() {
                            return Err(Diagnostic::new(
                                "a pattern sequence may contain at most one `...`",
                                node.pos,
                            ));
                        }
                        let Some(prev) = prefix.pop() else {
                            return Err(Diagnostic::new(
                                "ellipsis `...` must follow a pattern element",
                                node.pos,
                            ));
                        };
                        *repeat = Some(prev);
                        continue;
                    }
                    found = Some(node);
                    break;
                }
                found
            }
            CompileFrame::Map {
                entries,
                idx,
                pending_key,
                ..
            } => {
                if *idx < entries.len() {
                    if pending_key.is_some() {
                        Some(&entries[*idx].1)
                    } else {
                        Some(&entries[*idx].0)
                    }
                } else {
                    None
                }
            }
            CompileFrame::KeyMap {
                entries,
                idx,
                pairs,
                rest,
            } => {
                if *idx < entries.len() {
                    let (k_node, v_node) = &entries[*idx];
                    if is_rest_key(k_node) {
                        let SyntaxKind::Symbol(var) = &v_node.kind else {
                            unreachable!("check_key_map_entries validates `&` target");
                        };
                        *rest = Some(Arc::clone(var));
                        *idx += 1;
                        opt_var_check = Some(v_node);
                        None
                    } else if let Some(ParsedOpt {
                        var_node,
                        var,
                        default: default_node,
                    }) = parse_syntax_opt(v_node)?
                    {
                        let SyntaxKind::Key(k) = &k_node.kind else {
                            unreachable!("KeyMap frame only holds SyntaxKind::Key or `&` keys");
                        };
                        let default = tag_syntax_origin(default_node, def_origin);
                        insert_key_map_entry(
                            pairs,
                            Arc::clone(k),
                            KeyMapVal::Optional {
                                var: Arc::clone(var),
                                default,
                            },
                        );
                        *idx += 1;
                        opt_var_check = Some(var_node);
                        None
                    } else {
                        Some(v_node)
                    }
                } else {
                    None
                }
            }
            CompileFrame::Quote => unreachable!("quote frames resolve via pending"),
        };

        if let Some(var_node) = opt_var_check {
            enter_compile_elem(var_node, seen, arena, &mut frames)?;
            continue;
        }
        if let Some(cur) = next_node {
            pending = enter_compile_elem(cur, seen, arena, &mut frames)?;
            continue;
        }

        match frames.pop().expect("finished frame") {
            CompileFrame::Seq {
                wrap,
                prefix,
                repeat,
                suffix,
                ..
            } => {
                let seq_id = arena.alloc_seq(SeqPattern {
                    prefix,
                    repeat,
                    suffix,
                });
                let elem = match wrap {
                    PatSeqWrap::Root => return Ok(seq_id),
                    PatSeqWrap::List => PatElem::List(seq_id),
                    PatSeqWrap::Vector => PatElem::Vector(seq_id),
                    PatSeqWrap::Set => PatElem::Set(seq_id),
                };
                pending = Some(arena.alloc_elem(elem));
            }
            CompileFrame::Map { pairs, .. } => {
                pending = Some(arena.alloc_elem(PatElem::Map(pairs)));
            }
            CompileFrame::KeyMap { pairs, rest, .. } => {
                pending = Some(arena.alloc_elem(PatElem::KeyMap {
                    entries: pairs,
                    rest,
                }));
            }
            CompileFrame::Quote => unreachable!("quote frames resolve via pending"),
        }
    }
}

fn collect_pat_vars(arena: &PatArena, root: PatId, out: &mut Vec<Arc<str>>) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        match arena.elem(id) {
            PatElem::Var(v) => out.push(Arc::clone(v)),
            PatElem::Quote(inner) => stack.push(*inner),
            PatElem::List(s) | PatElem::Vector(s) | PatElem::Set(s) => {
                let seq = arena.seq(*s);
                stack.extend(seq.suffix.iter().rev().copied());
                if let Some(rep) = seq.repeat {
                    stack.push(rep);
                }
                stack.extend(seq.prefix.iter().rev().copied());
            }
            PatElem::Map(entries) => {
                for &(k, v) in entries.iter().rev() {
                    stack.push(v);
                    stack.push(k);
                }
            }
            PatElem::KeyMap { entries, rest } => {
                if let Some(var) = rest {
                    out.push(Arc::clone(var));
                }
                for entry in entries.iter().rev() {
                    match &entry.val {
                        KeyMapVal::Required(v) => stack.push(*v),
                        KeyMapVal::Optional { var, .. } => out.push(Arc::clone(var)),
                    }
                }
            }
            _ => {}
        }
    }
}

enum MatchFrame<'a> {
    Pairs {
        pats: &'a [PatId],
        nodes: &'a [Syntax],
        idx: usize,
    },
    MapPairs {
        pats: &'a [(PatId, PatId)],
        nodes: &'a [(Syntax, Syntax)],
        idx: usize,
        val_next: bool,
    },
    KeyMap {
        pats: &'a [KeyMapEntry],
        rest: Option<&'a Arc<str>>,
        nodes: &'a [(Syntax, Syntax)],
        map_pos: Pos,
        idx: usize,
        matched: Vec<bool>,
        rest_entries: Vec<(Syntax, Syntax)>,
        seen_extra_keys: Vec<&'a str>,
    },
    Repeat {
        rep: PatId,
        mid: &'a [Syntax],
        idx: usize,
        vars: Vec<Arc<str>>,
        acc: HashMap<Arc<str>, Vec<BindingId>>,
        parent_env: Option<Bindings>,
    },
}

fn push_match_seq<'a>(
    arena: &'a PatArena,
    seq_id: SeqId,
    nodes: &'a [Syntax],
    frames: &mut Vec<MatchFrame<'a>>,
) -> bool {
    let pat = arena.seq(seq_id);
    let Some(rep) = pat.repeat else {
        if nodes.len() != pat.prefix.len() {
            return false;
        }
        if !pat.prefix.is_empty() {
            frames.push(MatchFrame::Pairs {
                pats: &pat.prefix,
                nodes,
                idx: 0,
            });
        }
        return true;
    };
    let min_len = pat.prefix.len() + pat.suffix.len();
    if nodes.len() < min_len {
        return false;
    }
    let suffix_start = nodes.len() - pat.suffix.len();
    let mid = &nodes[pat.prefix.len()..suffix_start];
    let mut vars = Vec::new();
    collect_pat_vars(arena, rep, &mut vars);
    let mut acc = HashMap::with_capacity(vars.len());
    for v in &vars {
        acc.insert(Arc::clone(v), Vec::with_capacity(mid.len()));
    }
    frames.push(MatchFrame::Repeat {
        rep,
        mid,
        idx: 0,
        vars,
        acc,
        parent_env: None,
    });
    if !pat.suffix.is_empty() {
        frames.push(MatchFrame::Pairs {
            pats: &pat.suffix,
            nodes: &nodes[suffix_start..],
            idx: 0,
        });
    }
    if !pat.prefix.is_empty() {
        frames.push(MatchFrame::Pairs {
            pats: &pat.prefix,
            nodes: &nodes[..pat.prefix.len()],
            idx: 0,
        });
    }
    true
}

fn match_single_elem<'a>(
    arena: &'a PatArena,
    mut pat_id: PatId,
    mut node: &'a Syntax,
    env: &mut Bindings,
    bindings: &mut BindingArena,
    frames: &mut Vec<MatchFrame<'a>>,
) -> bool {
    loop {
        match (arena.elem(pat_id), &node.kind) {
            (PatElem::Var(v), _) => {
                let bid = bindings.alloc(BindingNode::One(node.clone()));
                env.insert(Arc::clone(v), bid);
                return true;
            }
            (PatElem::Symbol(a), SyntaxKind::Symbol(b)) => return a == b,
            (PatElem::Key(a), SyntaxKind::Key(b)) => return a == b,
            (PatElem::Int(a), SyntaxKind::Int(b)) => return a == b,
            (PatElem::Float(a), SyntaxKind::Float(b)) => return *a == b.to_bits(),
            (PatElem::Bool(a), SyntaxKind::Bool(b)) => return a == b,
            (PatElem::Char(a), SyntaxKind::Char(b)) => return a == b,
            (PatElem::Str(a), SyntaxKind::Str(b)) => return a == b,
            (PatElem::Unit, SyntaxKind::Unit) => return true,
            (PatElem::Nil, SyntaxKind::Nil) => return true,
            (PatElem::Quote(p), SyntaxKind::Quote(n)) => {
                pat_id = *p;
                node = n;
            }
            (PatElem::List(p), SyntaxKind::List(n))
            | (PatElem::Vector(p), SyntaxKind::Vector(n))
            | (PatElem::Set(p), SyntaxKind::Set(n)) => {
                return push_match_seq(arena, *p, n, frames);
            }
            (PatElem::Map(pe), SyntaxKind::Map(ne)) => {
                if pe.len() != ne.len() {
                    return false;
                }
                if !pe.is_empty() {
                    frames.push(MatchFrame::MapPairs {
                        pats: pe,
                        nodes: ne,
                        idx: 0,
                        val_next: false,
                    });
                }
                return true;
            }
            (PatElem::KeyMap { entries: pe, rest }, SyntaxKind::Map(ne)) => {
                if rest.is_none() && ne.len() > pe.len() {
                    return false;
                }
                if !pe.is_empty() || rest.is_some() {
                    frames.push(MatchFrame::KeyMap {
                        pats: pe,
                        rest: rest.as_ref(),
                        nodes: ne,
                        map_pos: node.pos,
                        idx: 0,
                        matched: vec![false; pe.len()],
                        rest_entries: Vec::new(),
                        seen_extra_keys: Vec::new(),
                    });
                }
                return true;
            }
            _ => return false,
        }
    }
}

fn match_seq(
    arena: &PatArena,
    seq_id: SeqId,
    nodes: &[Syntax],
    env: &mut Bindings,
    bindings: &mut BindingArena,
) -> bool {
    let mut frames = Vec::new();
    if !push_match_seq(arena, seq_id, nodes, &mut frames) {
        return false;
    }
    while let Some(top) = frames.last_mut() {
        match top {
            MatchFrame::Pairs { pats, nodes, idx } => {
                if *idx >= pats.len() {
                    frames.pop();
                    continue;
                }
                let pat = pats[*idx];
                let node = &nodes[*idx];
                *idx += 1;
                if !match_single_elem(arena, pat, node, env, bindings, &mut frames) {
                    return false;
                }
            }
            MatchFrame::MapPairs {
                pats,
                nodes,
                idx,
                val_next,
            } => {
                if *idx >= pats.len() {
                    frames.pop();
                    continue;
                }
                let (pat, node) = if *val_next {
                    let i = *idx;
                    *idx += 1;
                    *val_next = false;
                    (pats[i].1, &nodes[i].1)
                } else {
                    *val_next = true;
                    (pats[*idx].0, &nodes[*idx].0)
                };
                if !match_single_elem(arena, pat, node, env, bindings, &mut frames) {
                    return false;
                }
            }
            MatchFrame::KeyMap {
                pats,
                rest,
                nodes,
                map_pos,
                idx,
                matched,
                rest_entries,
                seen_extra_keys,
            } => {
                if *idx >= nodes.len() {
                    for (entry, &was_matched) in pats.iter().zip(matched.iter()) {
                        if !was_matched {
                            match &entry.val {
                                KeyMapVal::Required(_) => return false,
                                KeyMapVal::Optional { var, default } => {
                                    let bid = bindings.alloc(BindingNode::One(default.clone()));
                                    env.insert(Arc::clone(var), bid);
                                }
                            }
                        }
                    }
                    if let Some(var) = rest {
                        let map_node =
                            Syntax::new(SyntaxKind::Map(std::mem::take(rest_entries)), *map_pos);
                        let bid = bindings.alloc(BindingNode::One(map_node));
                        env.insert(Arc::clone(var), bid);
                    }
                    frames.pop();
                    continue;
                }
                let (k_node, v_node) = &nodes[*idx];
                *idx += 1;
                let SyntaxKind::Key(k) = &k_node.kind else {
                    if rest.is_some() {
                        rest_entries.push((k_node.clone(), v_node.clone()));
                        continue;
                    }
                    return false;
                };
                match pats.binary_search_by(|entry| entry.key.as_ref().cmp(k.as_ref())) {
                    Ok(pos) => {
                        if matched[pos] {
                            return false;
                        }
                        matched[pos] = true;
                        match &pats[pos].val {
                            KeyMapVal::Required(pat) => {
                                if !match_single_elem(
                                    arena,
                                    *pat,
                                    v_node,
                                    env,
                                    bindings,
                                    &mut frames,
                                ) {
                                    return false;
                                }
                            }
                            KeyMapVal::Optional { var, .. } => {
                                let bid = bindings.alloc(BindingNode::One(v_node.clone()));
                                env.insert(Arc::clone(var), bid);
                            }
                        }
                    }
                    Err(_) => {
                        if rest.is_some() {
                            match seen_extra_keys.binary_search(&k.as_ref()) {
                                Ok(_) => return false,
                                Err(pos) => seen_extra_keys.insert(pos, k.as_ref()),
                            }
                            rest_entries.push((k_node.clone(), v_node.clone()));
                        } else {
                            return false;
                        }
                    }
                }
            }
            MatchFrame::Repeat {
                rep,
                mid,
                idx,
                vars,
                acc,
                parent_env,
            } => {
                if parent_env.is_none() {
                    *parent_env = Some(std::mem::take(env));
                } else {
                    for v in vars.iter() {
                        if let Some(b) = env.remove(v) {
                            acc.get_mut(v).expect("pre-populated").push(b);
                        }
                    }
                    env.clear();
                }
                if *idx < mid.len() {
                    let rep_pat = *rep;
                    let item = &mid[*idx];
                    *idx += 1;
                    if !match_single_elem(arena, rep_pat, item, env, bindings, &mut frames) {
                        return false;
                    }
                } else {
                    let MatchFrame::Repeat {
                        acc, parent_env, ..
                    } = frames.pop().expect("repeat frame")
                    else {
                        unreachable!();
                    };
                    *env = parent_env.expect("saved parent env");
                    for (v, list) in acc {
                        let bid = bindings.alloc(BindingNode::Many(list));
                        env.insert(v, bid);
                    }
                }
            }
        }
    }
    true
}

fn is_hint_prefix(node: &Syntax) -> Option<bool> {
    if let SyntaxKind::Symbol(s) = &node.kind {
        if let Some(rest) = s.strip_prefix('^') {
            return Some(rest.is_empty());
        }
    }
    None
}

type RenameMap = HashMap<Arc<str>, Arc<str>>;
type RenameUndo = Vec<(Arc<str>, Option<Arc<str>>)>;

fn push_rename(renames: &mut RenameMap, undo: &mut RenameUndo, name: Arc<str>, fresh: Arc<str>) {
    let prev = renames.insert(Arc::clone(&name), fresh);
    undo.push((name, prev));
}

fn unwind_renames(renames: &mut RenameMap, undo: &mut RenameUndo, mark: usize) {
    while undo.len() > mark {
        let (name, prev) = undo.pop().expect("undo entry");
        match prev {
            Some(old) => {
                renames.insert(name, old);
            }
            None => {
                renames.remove(&name);
            }
        }
    }
}

enum HygienePatFrame<'a> {
    Vector {
        pos: Pos,
        children: &'a [Syntax],
        idx: usize,
        out: Vec<Syntax>,
    },
    CtorList {
        pos: Pos,
        children: &'a [Syntax],
        idx: usize,
        out: Vec<Syntax>,
    },
    RecordMap {
        pos: Pos,
        entries: &'a [(Syntax, Syntax)],
        idx: usize,
        pending_key: Option<Syntax>,
        out: Vec<(Syntax, Syntax)>,
    },
}

fn enter_hygiene_pat<'a>(
    pat: &'a Syntax,
    renames: &mut RenameMap,
    undo: &mut RenameUndo,
    origin: SymbolOrigin,
    state: &mut Expander,
    frames: &mut Vec<HygienePatFrame<'a>>,
) -> Option<Syntax> {
    match &pat.kind {
        SyntaxKind::Symbol(name) if is_hygiene_binder(name) => {
            let fresh = state.rename_binder(name, pat.pos);
            push_rename(renames, undo, Arc::clone(name), Arc::clone(&fresh));
            Some(Syntax::new(SyntaxKind::Symbol(fresh), pat.pos))
        }
        SyntaxKind::Vector(children) => {
            frames.push(HygienePatFrame::Vector {
                pos: pat.pos,
                children,
                idx: 0,
                out: Vec::with_capacity(children.len()),
            });
            None
        }
        SyntaxKind::List(children)
            if matches!(
                children.first().map(|n| &n.kind),
                Some(SyntaxKind::Symbol(s))
                    if matches!(s.as_ref(), "some" | "cons") || is_qualified_ctor(s)
            ) =>
        {
            let mut out = Vec::with_capacity(children.len());
            out.push(Syntax::with_origin(
                children[0].kind.clone(),
                children[0].pos,
                origin,
            ));
            frames.push(HygienePatFrame::CtorList {
                pos: pat.pos,
                children: &children[1..],
                idx: 0,
                out,
            });
            None
        }
        SyntaxKind::Map(entries) => {
            frames.push(HygienePatFrame::RecordMap {
                pos: pat.pos,
                entries,
                idx: 0,
                pending_key: None,
                out: Vec::with_capacity(entries.len()),
            });
            None
        }
        _ => Some(pat.clone()),
    }
}

fn hygiene_match_pat(
    pat: &Syntax,
    renames: &mut RenameMap,
    undo: &mut RenameUndo,
    origin: SymbolOrigin,
    state: &mut Expander,
) -> Syntax {
    let mut frames = Vec::new();
    let mut pending = enter_hygiene_pat(pat, renames, undo, origin, state, &mut frames);

    loop {
        if let Some(syn) = pending.take() {
            let Some(top) = frames.last_mut() else {
                return syn;
            };
            match top {
                HygienePatFrame::Vector { out, .. } | HygienePatFrame::CtorList { out, .. } => {
                    out.push(syn);
                }
                HygienePatFrame::RecordMap {
                    pending_key, out, ..
                } => {
                    let k = pending_key.take().expect("record pat key");
                    out.push((k, syn));
                }
            }
        }

        let next = match frames.last_mut().expect("active pat frame") {
            HygienePatFrame::Vector { children, idx, .. }
            | HygienePatFrame::CtorList { children, idx, .. } => {
                if *idx < children.len() {
                    let c = &children[*idx];
                    *idx += 1;
                    Some(c)
                } else {
                    None
                }
            }
            HygienePatFrame::RecordMap {
                entries,
                idx,
                pending_key,
                out,
                ..
            } => {
                let mut found = None;
                while *idx < entries.len() {
                    let (k, v) = &entries[*idx];
                    *idx += 1;
                    if is_keys_keyword(k) {
                        if let SyntaxKind::Vector(elems) = &v.kind {
                            let mut kept = Vec::new();
                            let mut rewritten = Vec::new();
                            for elem in elems {
                                if let SyntaxKind::Symbol(name) = &elem.kind {
                                    if is_hygiene_binder(name) {
                                        let fresh = state.rename_binder(name, elem.pos);
                                        push_rename(
                                            renames,
                                            undo,
                                            Arc::clone(name),
                                            Arc::clone(&fresh),
                                        );
                                        rewritten.push((
                                            Syntax::new(
                                                SyntaxKind::Key(Arc::clone(name)),
                                                elem.pos,
                                            ),
                                            Syntax::new(SyntaxKind::Symbol(fresh), elem.pos),
                                        ));
                                        continue;
                                    }
                                }
                                kept.push(elem.clone());
                            }
                            if !kept.is_empty() {
                                out.push((k.clone(), Syntax::new(SyntaxKind::Vector(kept), v.pos)));
                            }
                            out.extend(rewritten);
                            continue;
                        }
                    }
                    *pending_key = Some(k.clone());
                    found = Some(v);
                    break;
                }
                found
            }
        };

        if let Some(child) = next {
            pending = enter_hygiene_pat(child, renames, undo, origin, state, &mut frames);
            continue;
        }

        pending = Some(match frames.pop().expect("finished pat frame") {
            HygienePatFrame::Vector { pos, out, .. } => Syntax::new(SyntaxKind::Vector(out), pos),
            HygienePatFrame::CtorList { pos, out, .. } => Syntax::new(SyntaxKind::List(out), pos),
            HygienePatFrame::RecordMap { pos, out, .. } => Syntax::new(SyntaxKind::Map(out), pos),
        });
    }
}

#[derive(Clone, Copy)]
enum SeqKind {
    List,
    Vector,
    Set,
}

impl SeqKind {
    fn wrap(self, items: Vec<Syntax>, pos: Pos) -> Syntax {
        let kind = match self {
            SeqKind::List => SyntaxKind::List(items),
            SeqKind::Vector => SyntaxKind::Vector(items),
            SeqKind::Set => SyntaxKind::Set(items),
        };
        Syntax::new(kind, pos)
    }
}

enum HygieneFrame<'a> {
    Quote {
        pos: Pos,
    },
    Seq {
        kind: SeqKind,
        pos: Pos,
        items: &'a [Syntax],
        idx: usize,
        out: Vec<Syntax>,
        undo_mark: Option<usize>,
    },
    Map {
        pos: Pos,
        entries: &'a [(Syntax, Syntax)],
        idx: usize,
        pending_key: Option<Syntax>,
        out: Vec<(Syntax, Syntax)>,
    },
    LetBinds {
        pos: Pos,
        binds_pos: Pos,
        binds: &'a [Syntax],
        b_idx: usize,
        pending_pat: Option<&'a Syntax>,
        new_binds: Vec<Syntax>,
        body: &'a [Syntax],
        out: Vec<Syntax>,
        undo_mark: usize,
    },
    Match {
        pos: Pos,
        items: &'a [Syntax],
        idx: usize,
        out: Vec<Syntax>,
        arm_mark: Option<usize>,
    },
}

fn enter_hygiene_list<'a>(
    items: &'a [Syntax],
    pos: Pos,
    renames: &mut RenameMap,
    undo: &mut RenameUndo,
    origin: SymbolOrigin,
    state: &mut Expander,
    frames: &mut Vec<HygieneFrame<'a>>,
) -> Option<Syntax> {
    if let Some(SyntaxKind::Symbol(head)) = items.first().map(|n| &n.kind) {
        match head.as_ref() {
            "fn" => {
                let mut out = Vec::with_capacity(items.len());
                out.push(Syntax::with_origin(
                    items[0].kind.clone(),
                    items[0].pos,
                    origin,
                ));
                let mut idx = 1usize;
                if let Some(node) = items.get(idx) {
                    if let Some(needs_next) = is_hint_prefix(node) {
                        out.push(node.clone());
                        idx += 1;
                        if needs_next {
                            if let Some(hint_arg) = items.get(idx) {
                                out.push(hint_arg.clone());
                                idx += 1;
                            }
                        }
                    }
                }
                let undo_mark = undo.len();
                if let Some(params_node) = items.get(idx) {
                    if let SyntaxKind::Vector(param_elems) = &params_node.kind {
                        let mut new_params = Vec::with_capacity(param_elems.len());
                        let mut p_idx = 0usize;
                        while p_idx < param_elems.len() {
                            let p = &param_elems[p_idx];
                            if let Some(needs_next) = is_hint_prefix(p) {
                                new_params.push(p.clone());
                                p_idx += 1;
                                if needs_next && p_idx < param_elems.len() {
                                    new_params.push(param_elems[p_idx].clone());
                                    p_idx += 1;
                                }
                                continue;
                            }
                            new_params.push(hygiene_match_pat(p, renames, undo, origin, state));
                            p_idx += 1;
                        }
                        out.push(Syntax::new(SyntaxKind::Vector(new_params), params_node.pos));
                        idx += 1;
                    }
                }
                frames.push(HygieneFrame::Seq {
                    kind: SeqKind::List,
                    pos,
                    items: &items[idx..],
                    idx: 0,
                    out,
                    undo_mark: Some(undo_mark),
                });
                return None;
            }
            "let" | "loop" => {
                let mut out = Vec::with_capacity(items.len());
                out.push(Syntax::with_origin(
                    items[0].kind.clone(),
                    items[0].pos,
                    origin,
                ));
                let undo_mark = undo.len();
                if let Some(binds_node) = items.get(1) {
                    if let SyntaxKind::Vector(binds) = &binds_node.kind {
                        frames.push(HygieneFrame::LetBinds {
                            pos,
                            binds_pos: binds_node.pos,
                            binds,
                            b_idx: 0,
                            pending_pat: None,
                            new_binds: Vec::with_capacity(binds.len()),
                            body: &items[2..],
                            out,
                            undo_mark,
                        });
                        return None;
                    }
                }
                frames.push(HygieneFrame::Seq {
                    kind: SeqKind::List,
                    pos,
                    items: &items[1..],
                    idx: 0,
                    out,
                    undo_mark: Some(undo_mark),
                });
                return None;
            }
            "match" | "recover" => {
                let mut out = Vec::with_capacity(items.len());
                out.push(Syntax::with_origin(
                    items[0].kind.clone(),
                    items[0].pos,
                    origin,
                ));
                if items.len() < 2 {
                    return Some(Syntax::new(SyntaxKind::List(out), pos));
                }
                frames.push(HygieneFrame::Match {
                    pos,
                    items,
                    idx: 1,
                    out,
                    arm_mark: None,
                });
                return None;
            }
            _ => {}
        }
    }
    frames.push(HygieneFrame::Seq {
        kind: SeqKind::List,
        pos,
        items,
        idx: 0,
        out: Vec::with_capacity(items.len()),
        undo_mark: None,
    });
    None
}

fn enter_hygiene_node<'a>(
    mut node: &'a Syntax,
    renames: &mut RenameMap,
    undo: &mut RenameUndo,
    origin: SymbolOrigin,
    state: &mut Expander,
    frames: &mut Vec<HygieneFrame<'a>>,
) -> Option<Syntax> {
    loop {
        match &node.kind {
            SyntaxKind::Symbol(s) => {
                return Some(if is_pat_var(s) {
                    node.clone()
                } else if let Some(renamed) = renames.get(s) {
                    Syntax::new(SyntaxKind::Symbol(Arc::clone(renamed)), node.pos)
                } else {
                    Syntax::with_origin(SyntaxKind::Symbol(Arc::clone(s)), node.pos, origin)
                });
            }
            SyntaxKind::Quote(inner) => {
                frames.push(HygieneFrame::Quote { pos: node.pos });
                node = inner;
            }
            SyntaxKind::List(items) => {
                return enter_hygiene_list(items, node.pos, renames, undo, origin, state, frames);
            }
            SyntaxKind::Vector(items) => {
                frames.push(HygieneFrame::Seq {
                    kind: SeqKind::Vector,
                    pos: node.pos,
                    items,
                    idx: 0,
                    out: Vec::with_capacity(items.len()),
                    undo_mark: None,
                });
                return None;
            }
            SyntaxKind::Set(items) => {
                frames.push(HygieneFrame::Seq {
                    kind: SeqKind::Set,
                    pos: node.pos,
                    items,
                    idx: 0,
                    out: Vec::with_capacity(items.len()),
                    undo_mark: None,
                });
                return None;
            }
            SyntaxKind::Map(entries) => {
                frames.push(HygieneFrame::Map {
                    pos: node.pos,
                    entries,
                    idx: 0,
                    pending_key: None,
                    out: Vec::with_capacity(entries.len()),
                });
                return None;
            }
            _ => return Some(node.clone()),
        }
    }
}

fn hygiene_node(root: &Syntax, origin: SymbolOrigin, state: &mut Expander) -> Syntax {
    let mut renames = RenameMap::new();
    let mut undo = RenameUndo::new();
    let mut frames = Vec::new();
    let mut pending = enter_hygiene_node(root, &mut renames, &mut undo, origin, state, &mut frames);

    loop {
        if let Some(mut syn) = pending.take() {
            loop {
                let Some(top) = frames.last_mut() else {
                    return syn;
                };
                match top {
                    HygieneFrame::Quote { pos } => {
                        let p = *pos;
                        frames.pop();
                        syn = Syntax::new(SyntaxKind::Quote(Box::new(syn)), p);
                    }
                    HygieneFrame::Seq { out, .. } => {
                        out.push(syn);
                        break;
                    }
                    HygieneFrame::Map {
                        pending_key,
                        out,
                        idx,
                        ..
                    } => {
                        if let Some(k) = pending_key.take() {
                            out.push((k, syn));
                            *idx += 1;
                        } else {
                            *pending_key = Some(syn);
                        }
                        break;
                    }
                    HygieneFrame::LetBinds {
                        pending_pat,
                        new_binds,
                        ..
                    } => {
                        if let Some(pat) = pending_pat.take() {
                            let renamed_pat =
                                hygiene_match_pat(pat, &mut renames, &mut undo, origin, state);
                            new_binds.push(renamed_pat);
                            new_binds.push(syn);
                        } else {
                            new_binds.push(syn);
                        }
                        break;
                    }
                    HygieneFrame::Match { out, arm_mark, .. } => {
                        out.push(syn);
                        if let Some(mark) = arm_mark.take() {
                            unwind_renames(&mut renames, &mut undo, mark);
                        }
                        break;
                    }
                }
            }
        }

        let next = match frames.last_mut().expect("active hygiene frame") {
            HygieneFrame::Seq { items, idx, .. } => {
                if *idx < items.len() {
                    let n = &items[*idx];
                    *idx += 1;
                    Some(n)
                } else {
                    None
                }
            }
            HygieneFrame::Map {
                entries,
                idx,
                pending_key,
                ..
            } => {
                if *idx < entries.len() {
                    if pending_key.is_some() {
                        Some(&entries[*idx].1)
                    } else {
                        Some(&entries[*idx].0)
                    }
                } else {
                    None
                }
            }
            HygieneFrame::LetBinds {
                binds,
                b_idx,
                pending_pat,
                new_binds,
                ..
            } => {
                let mut found = None;
                while *b_idx < binds.len() {
                    if is_ellipsis(&binds[*b_idx]) {
                        new_binds.push(binds[*b_idx].clone());
                        *b_idx += 1;
                        continue;
                    }
                    if *b_idx + 1 < binds.len() {
                        *pending_pat = Some(&binds[*b_idx]);
                        let val = &binds[*b_idx + 1];
                        *b_idx += 2;
                        found = Some(val);
                        break;
                    }
                    let pat = &binds[*b_idx];
                    *b_idx += 1;
                    found = Some(pat);
                    break;
                }
                found
            }
            HygieneFrame::Match {
                items,
                idx,
                out,
                arm_mark,
                ..
            } => {
                if *idx == 1 {
                    *idx = 2;
                    Some(&items[1])
                } else if *idx < items.len() {
                    if *idx + 1 < items.len() && !is_ellipsis(&items[*idx]) {
                        let mark = undo.len();
                        let pat =
                            hygiene_match_pat(&items[*idx], &mut renames, &mut undo, origin, state);
                        out.push(pat);
                        *arm_mark = Some(mark);
                        let arm = &items[*idx + 1];
                        *idx += 2;
                        Some(arm)
                    } else {
                        let item = &items[*idx];
                        *idx += 1;
                        Some(item)
                    }
                } else {
                    None
                }
            }
            HygieneFrame::Quote { .. } => unreachable!("quote frames resolve via pending"),
        };

        if let Some(child) = next {
            pending =
                enter_hygiene_node(child, &mut renames, &mut undo, origin, state, &mut frames);
            continue;
        }

        match frames.pop().expect("finished hygiene frame") {
            HygieneFrame::Seq {
                kind,
                pos,
                out,
                undo_mark,
                ..
            } => {
                if let Some(mark) = undo_mark {
                    unwind_renames(&mut renames, &mut undo, mark);
                }
                pending = Some(kind.wrap(out, pos));
            }
            HygieneFrame::Map { pos, out, .. } => {
                pending = Some(Syntax::new(SyntaxKind::Map(out), pos));
            }
            HygieneFrame::LetBinds {
                pos,
                binds_pos,
                new_binds,
                body,
                mut out,
                undo_mark,
                ..
            } => {
                out.push(Syntax::new(SyntaxKind::Vector(new_binds), binds_pos));
                frames.push(HygieneFrame::Seq {
                    kind: SeqKind::List,
                    pos,
                    items: body,
                    idx: 0,
                    out,
                    undo_mark: Some(undo_mark),
                });
            }
            HygieneFrame::Match { pos, out, .. } => {
                pending = Some(Syntax::new(SyntaxKind::List(out), pos));
            }
            HygieneFrame::Quote { .. } => unreachable!("quote frames resolve via pending"),
        }
    }
}

fn is_keys_keyword(node: &Syntax) -> bool {
    matches!(&node.kind, SyntaxKind::Key(raw) if raw.strip_prefix(':').unwrap_or(raw) == "keys")
}

fn is_qualified_ctor(name: &str) -> bool {
    !is_pat_var(name) && name.contains('/')
}

fn is_hygiene_binder(name: &str) -> bool {
    !is_pat_var(name) && name != "_" && name != "..." && !is_qualified_ctor(name)
}

enum CloneFrame<'a> {
    Quote {
        pos: Pos,
        origin: SymbolOrigin,
    },
    Seq {
        kind: SeqKind,
        pos: Pos,
        origin: SymbolOrigin,
        items: &'a [Syntax],
        idx: usize,
        out: Vec<Syntax>,
    },
    Map {
        pos: Pos,
        origin: SymbolOrigin,
        entries: &'a [(Syntax, Syntax)],
        idx: usize,
        pending_key: Option<Syntax>,
        out: Vec<(Syntax, Syntax)>,
    },
}

fn enter_clone_charged<'a>(
    mut node: &'a Syntax,
    macro_name: &str,
    call_pos: Pos,
    state: &mut Expander,
    frames: &mut Vec<CloneFrame<'a>>,
) -> Result<Option<Syntax>, Diagnostic> {
    loop {
        state.charge_node(macro_name, call_pos)?;
        match &node.kind {
            SyntaxKind::Quote(inner) => {
                frames.push(CloneFrame::Quote {
                    pos: node.pos,
                    origin: node.origin,
                });
                node = inner;
            }
            SyntaxKind::List(xs) => {
                frames.push(CloneFrame::Seq {
                    kind: SeqKind::List,
                    pos: node.pos,
                    origin: node.origin,
                    items: xs,
                    idx: 0,
                    out: Vec::with_capacity(xs.len()),
                });
                return Ok(None);
            }
            SyntaxKind::Vector(xs) => {
                frames.push(CloneFrame::Seq {
                    kind: SeqKind::Vector,
                    pos: node.pos,
                    origin: node.origin,
                    items: xs,
                    idx: 0,
                    out: Vec::with_capacity(xs.len()),
                });
                return Ok(None);
            }
            SyntaxKind::Set(xs) => {
                frames.push(CloneFrame::Seq {
                    kind: SeqKind::Set,
                    pos: node.pos,
                    origin: node.origin,
                    items: xs,
                    idx: 0,
                    out: Vec::with_capacity(xs.len()),
                });
                return Ok(None);
            }
            SyntaxKind::Map(entries) => {
                frames.push(CloneFrame::Map {
                    pos: node.pos,
                    origin: node.origin,
                    entries,
                    idx: 0,
                    pending_key: None,
                    out: Vec::with_capacity(entries.len()),
                });
                return Ok(None);
            }
            other => {
                return Ok(Some(Syntax::with_origin(
                    other.clone(),
                    node.pos,
                    node.origin,
                )));
            }
        }
    }
}

fn clone_charged(
    root: &Syntax,
    macro_name: &str,
    call_pos: Pos,
    state: &mut Expander,
) -> Result<Syntax, Diagnostic> {
    let mut frames = Vec::new();
    let mut pending = enter_clone_charged(root, macro_name, call_pos, state, &mut frames)?;

    loop {
        if let Some(mut syn) = pending.take() {
            loop {
                let Some(top) = frames.last_mut() else {
                    return Ok(syn);
                };
                match top {
                    CloneFrame::Quote { pos, origin } => {
                        let (p, o) = (*pos, *origin);
                        frames.pop();
                        syn = Syntax::with_origin(SyntaxKind::Quote(Box::new(syn)), p, o);
                    }
                    CloneFrame::Seq { out, .. } => {
                        out.push(syn);
                        break;
                    }
                    CloneFrame::Map {
                        pending_key,
                        out,
                        idx,
                        ..
                    } => {
                        if let Some(k) = pending_key.take() {
                            out.push((k, syn));
                            *idx += 1;
                        } else {
                            *pending_key = Some(syn);
                        }
                        break;
                    }
                }
            }
        }

        let next = match frames.last_mut().expect("active clone frame") {
            CloneFrame::Seq { items, idx, .. } => {
                if *idx < items.len() {
                    let n = &items[*idx];
                    *idx += 1;
                    Some(n)
                } else {
                    None
                }
            }
            CloneFrame::Map {
                entries,
                idx,
                pending_key,
                ..
            } => {
                if *idx < entries.len() {
                    if pending_key.is_some() {
                        Some(&entries[*idx].1)
                    } else {
                        Some(&entries[*idx].0)
                    }
                } else {
                    None
                }
            }
            CloneFrame::Quote { .. } => unreachable!("quote frames resolve via pending"),
        };

        if let Some(child) = next {
            pending = enter_clone_charged(child, macro_name, call_pos, state, &mut frames)?;
            continue;
        }

        pending = Some(match frames.pop().expect("finished clone frame") {
            CloneFrame::Seq {
                kind,
                pos,
                origin,
                out,
                ..
            } => {
                let sk = match kind {
                    SeqKind::List => SyntaxKind::List(out),
                    SeqKind::Vector => SyntaxKind::Vector(out),
                    SeqKind::Set => SyntaxKind::Set(out),
                };
                Syntax::with_origin(sk, pos, origin)
            }
            CloneFrame::Map {
                pos, origin, out, ..
            } => Syntax::with_origin(SyntaxKind::Map(out), pos, origin),
            CloneFrame::Quote { .. } => unreachable!("quote frames resolve via pending"),
        });
    }
}

fn collect_template_many_vars(
    root: &Syntax,
    env: &Bindings,
    bindings: &BindingArena,
    out: &mut HashSet<Arc<str>>,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match &node.kind {
            SyntaxKind::Symbol(s) if is_pat_var(s) => {
                if let Some(&bid) = env.get(s) {
                    if matches!(bindings.get(bid), BindingNode::Many(_)) {
                        out.insert(Arc::clone(s));
                    }
                }
            }
            SyntaxKind::Quote(inner) => stack.push(inner),
            SyntaxKind::List(xs) | SyntaxKind::Vector(xs) | SyntaxKind::Set(xs) => {
                stack.extend(xs.iter().rev());
            }
            SyntaxKind::Map(entries) => {
                for (k, v) in entries.iter().rev() {
                    stack.push(v);
                    stack.push(k);
                }
            }
            _ => {}
        }
    }
}

struct ActiveEllipsis<'a> {
    tmpl: &'a Syntax,
    repeated: Vec<Arc<str>>,
    next_k: usize,
    count: usize,
    env_mark: usize,
}

enum InstFrame<'a> {
    Quote {
        origin: SymbolOrigin,
    },
    Seq {
        kind: SeqKind,
        origin: SymbolOrigin,
        nodes: &'a [Syntax],
        idx: usize,
        active: Option<ActiveEllipsis<'a>>,
        out: Vec<Syntax>,
    },
    Map {
        origin: SymbolOrigin,
        entries: &'a [(Syntax, Syntax)],
        idx: usize,
        pending_key: Option<Syntax>,
        out: Vec<(Syntax, Syntax)>,
    },
}

fn apply_ellipsis_step(
    repeated: &[Arc<str>],
    k: usize,
    env: &mut Bindings,
    env_undo: &mut Vec<(Arc<str>, BindingId)>,
    bindings: &BindingArena,
) {
    for var in repeated {
        if let Some(&old_id) = env.get(var) {
            if let BindingNode::Many(items) = bindings.get(old_id) {
                env_undo.push((Arc::clone(var), old_id));
                env.insert(Arc::clone(var), items[k]);
            }
        }
    }
}

fn unwind_env(env: &mut Bindings, env_undo: &mut Vec<(Arc<str>, BindingId)>, mark: usize) {
    while env_undo.len() > mark {
        let (var, old_id) = env_undo.pop().expect("env undo");
        env.insert(var, old_id);
    }
}

fn enter_instantiate<'a>(
    mut tmpl: &'a Syntax,
    env: &Bindings,
    bindings: &BindingArena,
    macro_name: &str,
    call_pos: Pos,
    state: &mut Expander,
    frames: &mut Vec<InstFrame<'a>>,
) -> Result<Option<Syntax>, Diagnostic> {
    loop {
        if let SyntaxKind::Symbol(s) = &tmpl.kind {
            if is_pat_var(s) {
                return match env.get(s).map(|&id| bindings.get(id)) {
                    Some(BindingNode::One(val)) => {
                        Ok(Some(clone_charged(val, macro_name, call_pos, state)?))
                    }
                    Some(BindingNode::Many(_)) => Err(Diagnostic::new(
                        format!("macro `{macro_name}` uses repeated variable `{s}` without `...`"),
                        call_pos,
                    )),
                    None => Err(Diagnostic::new(
                        format!("macro `{macro_name}` references unbound pattern variable `{s}`"),
                        call_pos,
                    )),
                };
            }
        }
        state.charge_node(macro_name, call_pos)?;
        match &tmpl.kind {
            SyntaxKind::Quote(inner) => {
                frames.push(InstFrame::Quote {
                    origin: tmpl.origin,
                });
                tmpl = inner;
            }
            SyntaxKind::List(xs) => {
                frames.push(InstFrame::Seq {
                    kind: SeqKind::List,
                    origin: tmpl.origin,
                    nodes: xs,
                    idx: 0,
                    active: None,
                    out: Vec::new(),
                });
                return Ok(None);
            }
            SyntaxKind::Vector(xs) => {
                frames.push(InstFrame::Seq {
                    kind: SeqKind::Vector,
                    origin: tmpl.origin,
                    nodes: xs,
                    idx: 0,
                    active: None,
                    out: Vec::new(),
                });
                return Ok(None);
            }
            SyntaxKind::Set(xs) => {
                frames.push(InstFrame::Seq {
                    kind: SeqKind::Set,
                    origin: tmpl.origin,
                    nodes: xs,
                    idx: 0,
                    active: None,
                    out: Vec::new(),
                });
                return Ok(None);
            }
            SyntaxKind::Map(entries) => {
                frames.push(InstFrame::Map {
                    origin: tmpl.origin,
                    entries,
                    idx: 0,
                    pending_key: None,
                    out: Vec::with_capacity(entries.len()),
                });
                return Ok(None);
            }
            other => {
                return Ok(Some(Syntax::with_origin(
                    other.clone(),
                    call_pos,
                    tmpl.origin,
                )));
            }
        }
    }
}

fn instantiate_node(
    root: &Syntax,
    env: &mut Bindings,
    bindings: &BindingArena,
    macro_name: &str,
    call_pos: Pos,
    state: &mut Expander,
) -> Result<Syntax, Diagnostic> {
    let mut env_undo = Vec::new();
    let mut frames = Vec::new();
    let mut pending = enter_instantiate(
        root,
        env,
        bindings,
        macro_name,
        call_pos,
        state,
        &mut frames,
    )?;

    loop {
        if let Some(mut syn) = pending.take() {
            loop {
                let Some(top) = frames.last_mut() else {
                    return Ok(syn);
                };
                match top {
                    InstFrame::Quote { origin } => {
                        let o = *origin;
                        frames.pop();
                        syn = Syntax::with_origin(SyntaxKind::Quote(Box::new(syn)), call_pos, o);
                    }
                    InstFrame::Seq { active, out, .. } => {
                        out.push(syn);
                        if let Some(ell) = active.as_ref() {
                            unwind_env(env, &mut env_undo, ell.env_mark);
                        }
                        break;
                    }
                    InstFrame::Map {
                        pending_key,
                        out,
                        idx,
                        ..
                    } => {
                        if let Some(k) = pending_key.take() {
                            out.push((k, syn));
                            *idx += 1;
                        } else {
                            *pending_key = Some(syn);
                        }
                        break;
                    }
                }
            }
        }

        let next = match frames.last_mut().expect("active inst frame") {
            InstFrame::Seq {
                nodes, idx, active, ..
            } => {
                let mut found = None;
                if let Some(ell) = active.as_mut() {
                    if ell.next_k < ell.count {
                        let k = ell.next_k;
                        ell.next_k += 1;
                        apply_ellipsis_step(&ell.repeated, k, env, &mut env_undo, bindings);
                        found = Some(ell.tmpl);
                    } else {
                        *active = None;
                    }
                }
                if found.is_none() {
                    while *idx < nodes.len() {
                        if *idx + 1 < nodes.len() && is_ellipsis(&nodes[*idx + 1]) {
                            let tmpl = &nodes[*idx];
                            let mut repeated_set = HashSet::new();
                            collect_template_many_vars(tmpl, env, bindings, &mut repeated_set);
                            if repeated_set.is_empty() {
                                return Err(Diagnostic::new(
                                    format!(
                                        "macro `{macro_name}` uses `...` without a repeated pattern variable"
                                    ),
                                    call_pos,
                                ));
                            }
                            let repeated: Vec<Arc<str>> = repeated_set.into_iter().collect();
                            let mut rep_len: Option<usize> = None;
                            for var in &repeated {
                                if let Some(&bid) = env.get(var) {
                                    if let BindingNode::Many(items) = bindings.get(bid) {
                                        match rep_len {
                                            None => rep_len = Some(items.len()),
                                            Some(n) if n != items.len() => {
                                                return Err(Diagnostic::new(
                                                    format!(
                                                        "macro `{macro_name}` has mismatched repetition lengths for `...`"
                                                    ),
                                                    call_pos,
                                                ));
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                            let count = rep_len.unwrap_or(0);
                            *idx += 2;
                            if count == 0 {
                                continue;
                            }
                            let env_mark = env_undo.len();
                            apply_ellipsis_step(&repeated, 0, env, &mut env_undo, bindings);
                            *active = Some(ActiveEllipsis {
                                tmpl,
                                repeated,
                                next_k: 1,
                                count,
                                env_mark,
                            });
                            found = Some(tmpl);
                            break;
                        }
                        if is_ellipsis(&nodes[*idx]) {
                            return Err(Diagnostic::new(
                                format!("macro `{macro_name}` has misplaced `...` in template"),
                                call_pos,
                            ));
                        }
                        let node = &nodes[*idx];
                        *idx += 1;
                        found = Some(node);
                        break;
                    }
                }
                found
            }
            InstFrame::Map {
                entries,
                idx,
                pending_key,
                ..
            } => {
                if *idx < entries.len() {
                    if pending_key.is_some() {
                        Some(&entries[*idx].1)
                    } else {
                        Some(&entries[*idx].0)
                    }
                } else {
                    None
                }
            }
            InstFrame::Quote { .. } => unreachable!("quote frames resolve via pending"),
        };

        if let Some(child) = next {
            pending = enter_instantiate(
                child,
                env,
                bindings,
                macro_name,
                call_pos,
                state,
                &mut frames,
            )?;
            continue;
        }

        pending = Some(match frames.pop().expect("finished inst frame") {
            InstFrame::Seq {
                kind, origin, out, ..
            } => {
                let sk = match kind {
                    SeqKind::List => SyntaxKind::List(out),
                    SeqKind::Vector => SyntaxKind::Vector(out),
                    SeqKind::Set => SyntaxKind::Set(out),
                };
                Syntax::with_origin(sk, call_pos, origin)
            }
            InstFrame::Map { origin, out, .. } => {
                Syntax::with_origin(SyntaxKind::Map(out), call_pos, origin)
            }
            InstFrame::Quote { .. } => unreachable!("quote frames resolve via pending"),
        });
    }
}

type LocalSet = HashSet<(Arc<str>, SymbolOrigin)>;
type LocalUndo = Vec<(Arc<str>, SymbolOrigin)>;

fn insert_local(locals: &mut LocalSet, undo: &mut LocalUndo, key: (Arc<str>, SymbolOrigin)) {
    if locals.insert(key.clone()) {
        undo.push(key);
    }
}

fn unwind_locals(locals: &mut LocalSet, undo: &mut LocalUndo, mark: usize) {
    while undo.len() > mark {
        let key = undo.pop().expect("local undo");
        locals.remove(&key);
    }
}

#[derive(Clone, Copy)]
enum MacroTable {
    Prelude,
    User,
}

fn lookup_macro(
    head: &Arc<str>,
    origin: SymbolOrigin,
    locals: &LocalSet,
    state: &Expander,
) -> Option<MacroTable> {
    if locals.contains(&(Arc::clone(head), origin)) {
        return None;
    }
    match origin {
        SymbolOrigin::Prelude => state
            .prelude_macros
            .contains_key(head)
            .then_some(MacroTable::Prelude),
        SymbolOrigin::Module | SymbolOrigin::User => {
            if state.user_macros.contains_key(head) {
                Some(MacroTable::User)
            } else if state.prelude_macros.contains_key(head) {
                Some(MacroTable::Prelude)
            } else {
                None
            }
        }
    }
}

fn expand_macro_once(
    name: &Arc<str>,
    table: MacroTable,
    args: &[Syntax],
    pos: Pos,
    depth: usize,
    state: &mut Expander,
) -> Result<Syntax, Diagnostic> {
    if depth >= state.limits.max_depth {
        return Err(Diagnostic::new(
            format!(
                "macro `{name}` exceeded the maximum expansion depth of {}",
                state.limits.max_depth
            ),
            pos,
        )
        .with_kind(crate::diag::DiagnosticKind::Limit));
    }
    let (template_origin, matched) = {
        let def = match table {
            MacroTable::Prelude => state.prelude_macros.get(name).expect("checked"),
            MacroTable::User => state.user_macros.get(name).expect("checked"),
        };
        let template_origin = if def.user_source.is_none() {
            SymbolOrigin::Prelude
        } else {
            SymbolOrigin::Module
        };
        state.template_source = def.user_source.clone();
        state.template_diag_source = def.diag_source.clone();
        let mut found = None;
        for rule in &def.rules {
            let mut env = Bindings::new();
            let mut bindings = BindingArena::new();
            if match_seq(&rule.arena, rule.pattern, args, &mut env, &mut bindings) {
                found = Some((rule.template.clone(), env, bindings));
                break;
            }
        }
        (template_origin, found)
    };
    let Some((template, mut env, bindings)) = matched else {
        return Err(Diagnostic::new(
            format!("no rule of macro `{name}` matches this call"),
            pos,
        ));
    };
    let hygienic = hygiene_node(&template, template_origin, state);
    if let Some(refused) = state.reserved_binder.take() {
        return Err(refused);
    }
    instantiate_node(&hygienic, &mut env, &bindings, name, pos, state)
}

enum ExpandFrame {
    MacroResult {
        saved_depth: usize,
    },
    Quote {
        pos: Pos,
    },
    QuotedList {
        pos: Pos,
        inner_pos: Pos,
        inner_origin: SymbolOrigin,
        remaining: std::vec::IntoIter<Syntax>,
        out: Vec<Syntax>,
    },
    Seq {
        kind: SeqKind,
        pos: Pos,
        remaining: std::vec::IntoIter<Syntax>,
        out: Vec<Syntax>,
        locals_mark: Option<usize>,
    },
    Map {
        pos: Pos,
        remaining: std::vec::IntoIter<(Syntax, Syntax)>,
        pending_key: Option<Syntax>,
        pending_val: Option<Syntax>,
        out: Vec<(Syntax, Syntax)>,
    },
    LetBinds {
        pos: Pos,
        bpos: Pos,
        remaining_binds: std::vec::IntoIter<Syntax>,
        pending_pat: Option<Syntax>,
        new_binds: Vec<Syntax>,
        body: std::vec::IntoIter<Syntax>,
        out: Vec<Syntax>,
        locals_mark: usize,
    },
    Match {
        pos: Pos,
        remaining: std::vec::IntoIter<Syntax>,
        out: Vec<Syntax>,
        arm_mark: Option<usize>,
    },
}

enum EnterStep {
    Done(Syntax),
    FramePushed,
    Continue(Syntax),
}

fn enter_expand_list(
    items: Vec<Syntax>,
    pos: Pos,
    locals: &mut LocalSet,
    locals_undo: &mut LocalUndo,
    depth: &mut usize,
    state: &mut Expander,
    frames: &mut Vec<ExpandFrame>,
) -> Result<EnterStep, Diagnostic> {
    if let Some(first) = items.first() {
        if let SyntaxKind::Symbol(head) = &first.kind {
            if matches!(head.as_ref(), "syntax/text" | "syntax/line") {
                state.nesting -= 1;
                return Ok(EnterStep::Done(Syntax::new(SyntaxKind::List(items), pos)));
            }
            let head = Arc::clone(head);
            let origin = first.origin;
            if let Some(table) = lookup_macro(&head, origin, locals, state) {
                state.nesting -= 1;
                let instantiated =
                    expand_macro_once(&head, table, &items[1..], pos, *depth, state)?;
                frames.push(ExpandFrame::MacroResult {
                    saved_depth: *depth,
                });
                *depth += 1;
                return Ok(EnterStep::Continue(instantiated));
            }
            match head.as_ref() {
                "fn" => {
                    let mut out = Vec::with_capacity(items.len());
                    let mut iter = items.into_iter();
                    out.push(iter.next().expect("fn head"));
                    let locals_mark = locals_undo.len();
                    if let Some(next) = iter.next() {
                        if let Some(needs_next) = is_hint_prefix(&next) {
                            out.push(next);
                            if needs_next {
                                if let Some(hint_arg) = iter.next() {
                                    out.push(hint_arg);
                                }
                            }
                            if let Some(params_node) = iter.next() {
                                collect_fn_params(&params_node, locals, locals_undo);
                                out.push(params_node);
                            }
                        } else {
                            collect_fn_params(&next, locals, locals_undo);
                            out.push(next);
                        }
                    }
                    frames.push(ExpandFrame::Seq {
                        kind: SeqKind::List,
                        pos,
                        remaining: iter,
                        out,
                        locals_mark: Some(locals_mark),
                    });
                    return Ok(EnterStep::FramePushed);
                }
                "let" | "loop" => {
                    let mut out = Vec::with_capacity(items.len());
                    let mut iter = items.into_iter();
                    out.push(iter.next().expect("let or loop head"));
                    let locals_mark = locals_undo.len();
                    if let Some(binds_node) = iter.next() {
                        let bpos = binds_node.pos;
                        let borigin = binds_node.origin;
                        match binds_node.into_kind() {
                            SyntaxKind::Vector(binds) => {
                                let len = binds.len();
                                frames.push(ExpandFrame::LetBinds {
                                    pos,
                                    bpos,
                                    remaining_binds: binds.into_iter(),
                                    pending_pat: None,
                                    new_binds: Vec::with_capacity(len),
                                    body: iter,
                                    out,
                                    locals_mark,
                                });
                                return Ok(EnterStep::FramePushed);
                            }
                            other => {
                                let mut remaining = Vec::with_capacity(1 + iter.len());
                                remaining.push(Syntax::with_origin(other, bpos, borigin));
                                remaining.extend(iter);
                                frames.push(ExpandFrame::Seq {
                                    kind: SeqKind::List,
                                    pos,
                                    remaining: remaining.into_iter(),
                                    out,
                                    locals_mark: Some(locals_mark),
                                });
                                return Ok(EnterStep::FramePushed);
                            }
                        }
                    }
                    frames.push(ExpandFrame::Seq {
                        kind: SeqKind::List,
                        pos,
                        remaining: iter,
                        out,
                        locals_mark: Some(locals_mark),
                    });
                    return Ok(EnterStep::FramePushed);
                }
                "match" | "recover" => {
                    let mut out = Vec::with_capacity(items.len());
                    let mut iter = items.into_iter();
                    out.push(iter.next().expect("match head"));
                    if let Some(scrutinee) = iter.next() {
                        frames.push(ExpandFrame::Match {
                            pos,
                            remaining: iter,
                            out,
                            arm_mark: None,
                        });
                        return Ok(EnterStep::Continue(scrutinee));
                    }
                    state.nesting -= 1;
                    return Ok(EnterStep::Done(Syntax::new(SyntaxKind::List(out), pos)));
                }
                _ => {}
            }
        }
    }
    let len = items.len();
    frames.push(ExpandFrame::Seq {
        kind: SeqKind::List,
        pos,
        remaining: items.into_iter(),
        out: Vec::with_capacity(len),
        locals_mark: None,
    });
    Ok(EnterStep::FramePushed)
}

fn enter_expand_node(
    mut node: Syntax,
    locals: &mut LocalSet,
    locals_undo: &mut LocalUndo,
    depth: &mut usize,
    state: &mut Expander,
    frames: &mut Vec<ExpandFrame>,
) -> Result<Option<Syntax>, Diagnostic> {
    loop {
        let compound = matches!(
            node.kind,
            SyntaxKind::Quote(_)
                | SyntaxKind::List(_)
                | SyntaxKind::Vector(_)
                | SyntaxKind::Set(_)
                | SyntaxKind::Map(_)
        );
        if !compound {
            return Ok(Some(node));
        }
        if state.nesting >= state.limits.max_nesting {
            return Err(Diagnostic::new(
                format!(
                    "macro expansion nests deeper than {} levels",
                    state.limits.max_nesting
                ),
                node.pos,
            )
            .with_kind(crate::diag::DiagnosticKind::Limit));
        }
        state.nesting += 1;
        let pos = node.pos;
        match node.into_kind() {
            SyntaxKind::Quote(inner) => {
                let inner_pos = inner.pos;
                let inner_origin = inner.origin;
                match inner.into_kind() {
                    SyntaxKind::List(elems) => {
                        let len = elems.len();
                        frames.push(ExpandFrame::QuotedList {
                            pos,
                            inner_pos,
                            inner_origin,
                            remaining: elems.into_iter(),
                            out: Vec::with_capacity(len),
                        });
                        return Ok(None);
                    }
                    other => {
                        frames.push(ExpandFrame::Quote { pos });
                        node = Syntax::with_origin(other, inner_pos, inner_origin);
                    }
                }
            }
            SyntaxKind::List(items) => {
                match enter_expand_list(items, pos, locals, locals_undo, depth, state, frames)? {
                    EnterStep::Done(syn) => return Ok(Some(syn)),
                    EnterStep::FramePushed => return Ok(None),
                    EnterStep::Continue(next) => node = next,
                }
            }
            SyntaxKind::Vector(items) => {
                let len = items.len();
                frames.push(ExpandFrame::Seq {
                    kind: SeqKind::Vector,
                    pos,
                    remaining: items.into_iter(),
                    out: Vec::with_capacity(len),
                    locals_mark: None,
                });
                return Ok(None);
            }
            SyntaxKind::Set(items) => {
                let len = items.len();
                frames.push(ExpandFrame::Seq {
                    kind: SeqKind::Set,
                    pos,
                    remaining: items.into_iter(),
                    out: Vec::with_capacity(len),
                    locals_mark: None,
                });
                return Ok(None);
            }
            SyntaxKind::Map(entries) => {
                let len = entries.len();
                frames.push(ExpandFrame::Map {
                    pos,
                    remaining: entries.into_iter(),
                    pending_key: None,
                    pending_val: None,
                    out: Vec::with_capacity(len),
                });
                return Ok(None);
            }
            _ => unreachable!("checked compound"),
        }
    }
}

fn expand_root(form: Syntax, state: &mut Expander) -> Result<Syntax, Diagnostic> {
    let mut locals = LocalSet::new();
    let mut locals_undo = LocalUndo::new();
    let mut depth = 0usize;
    let mut frames = Vec::new();
    let mut pending = enter_expand_node(
        form,
        &mut locals,
        &mut locals_undo,
        &mut depth,
        state,
        &mut frames,
    )?;

    loop {
        if let Some(mut syn) = pending.take() {
            loop {
                let Some(top) = frames.last_mut() else {
                    return Ok(syn);
                };
                match top {
                    ExpandFrame::MacroResult { saved_depth } => {
                        depth = *saved_depth;
                        frames.pop();
                    }
                    ExpandFrame::Quote { pos } => {
                        let p = *pos;
                        frames.pop();
                        state.nesting -= 1;
                        syn = Syntax::new(SyntaxKind::Quote(Box::new(syn)), p);
                    }
                    ExpandFrame::QuotedList { out, .. } | ExpandFrame::Seq { out, .. } => {
                        out.push(syn);
                        break;
                    }
                    ExpandFrame::Map {
                        pending_key, out, ..
                    } => {
                        if let Some(k) = pending_key.take() {
                            out.push((k, syn));
                        } else {
                            *pending_key = Some(syn);
                        }
                        break;
                    }
                    ExpandFrame::LetBinds {
                        pending_pat,
                        new_binds,
                        ..
                    } => {
                        if let Some(pat) = pending_pat.take() {
                            collect_match_pat_vars(&pat, &mut locals, &mut locals_undo);
                            new_binds.push(pat);
                            new_binds.push(syn);
                        } else {
                            new_binds.push(syn);
                        }
                        break;
                    }
                    ExpandFrame::Match { out, arm_mark, .. } => {
                        out.push(syn);
                        if let Some(mark) = arm_mark.take() {
                            unwind_locals(&mut locals, &mut locals_undo, mark);
                        }
                        break;
                    }
                }
            }
        }

        let next = match frames.last_mut().expect("active expand frame") {
            ExpandFrame::QuotedList { remaining, .. } | ExpandFrame::Seq { remaining, .. } => {
                remaining.next()
            }
            ExpandFrame::Map {
                remaining,
                pending_val,
                ..
            } => {
                if let Some(v) = pending_val.take() {
                    Some(v)
                } else if let Some((k, v)) = remaining.next() {
                    *pending_val = Some(v);
                    Some(k)
                } else {
                    None
                }
            }
            ExpandFrame::LetBinds {
                remaining_binds,
                pending_pat,
                ..
            } => {
                if let Some(pat) = remaining_binds.next() {
                    if let Some(val) = remaining_binds.next() {
                        *pending_pat = Some(pat);
                        Some(val)
                    } else {
                        Some(pat)
                    }
                } else {
                    None
                }
            }
            ExpandFrame::Match {
                remaining,
                out,
                arm_mark,
                ..
            } => {
                if let Some(pat) = remaining.next() {
                    if let Some(arm) = remaining.next() {
                        let mark = locals_undo.len();
                        collect_match_pat_vars(&pat, &mut locals, &mut locals_undo);
                        out.push(pat);
                        *arm_mark = Some(mark);
                        Some(arm)
                    } else {
                        Some(pat)
                    }
                } else {
                    None
                }
            }
            ExpandFrame::MacroResult { .. } | ExpandFrame::Quote { .. } => {
                unreachable!("resolved via pending")
            }
        };

        if let Some(child) = next {
            pending = enter_expand_node(
                child,
                &mut locals,
                &mut locals_undo,
                &mut depth,
                state,
                &mut frames,
            )?;
            continue;
        }

        match frames.pop().expect("finished expand frame") {
            ExpandFrame::QuotedList {
                pos,
                inner_pos,
                inner_origin,
                out,
                ..
            } => {
                state.nesting -= 1;
                let inner = Syntax::with_origin(SyntaxKind::List(out), inner_pos, inner_origin);
                pending = Some(Syntax::new(SyntaxKind::Quote(Box::new(inner)), pos));
            }
            ExpandFrame::Seq {
                kind,
                pos,
                out,
                locals_mark,
                ..
            } => {
                if let Some(mark) = locals_mark {
                    unwind_locals(&mut locals, &mut locals_undo, mark);
                }
                state.nesting -= 1;
                pending = Some(kind.wrap(out, pos));
            }
            ExpandFrame::Map { pos, out, .. } => {
                state.nesting -= 1;
                pending = Some(Syntax::new(SyntaxKind::Map(out), pos));
            }
            ExpandFrame::LetBinds {
                pos,
                bpos,
                new_binds,
                body,
                mut out,
                locals_mark,
                ..
            } => {
                out.push(Syntax::new(SyntaxKind::Vector(new_binds), bpos));
                frames.push(ExpandFrame::Seq {
                    kind: SeqKind::List,
                    pos,
                    remaining: body,
                    out,
                    locals_mark: Some(locals_mark),
                });
            }
            ExpandFrame::Match { pos, out, .. } => {
                state.nesting -= 1;
                pending = Some(Syntax::new(SyntaxKind::List(out), pos));
            }
            ExpandFrame::MacroResult { .. } | ExpandFrame::Quote { .. } => {
                unreachable!("resolved via pending")
            }
        }
    }
}

fn collect_fn_params(params_node: &Syntax, locals: &mut LocalSet, undo: &mut LocalUndo) {
    let SyntaxKind::Vector(elems) = &params_node.kind else {
        return;
    };
    let mut idx = 0usize;
    while idx < elems.len() {
        if let Some(needs_next) = is_hint_prefix(&elems[idx]) {
            idx += if needs_next { 2 } else { 1 };
            continue;
        }
        collect_match_pat_vars(&elems[idx], locals, undo);
        idx += 1;
    }
}

fn collect_match_pat_vars(root: &Syntax, locals: &mut LocalSet, undo: &mut LocalUndo) {
    let mut stack = vec![root];
    while let Some(pat) = stack.pop() {
        match &pat.kind {
            SyntaxKind::Symbol(name) if name.as_ref() != "_" && !is_qualified_ctor(name) => {
                insert_local(locals, undo, (Arc::clone(name), pat.origin));
            }
            SyntaxKind::Vector(children) => {
                stack.extend(children.iter().rev());
            }
            SyntaxKind::List(children)
                if matches!(
                    children.first().map(|n| &n.kind),
                    Some(SyntaxKind::Symbol(s))
                        if matches!(s.as_ref(), "some" | "cons") || is_qualified_ctor(s)
                ) =>
            {
                stack.extend(children[1..].iter().rev());
            }
            SyntaxKind::Map(entries) => {
                for (k, v) in entries.iter().rev() {
                    if is_keys_keyword(k) {
                        if let SyntaxKind::Vector(elems) = &v.kind {
                            for elem in elems {
                                if let SyntaxKind::Symbol(name) = &elem.kind {
                                    if name.as_ref() != "_" {
                                        insert_local(locals, undo, (Arc::clone(name), elem.origin));
                                    }
                                }
                            }
                            continue;
                        }
                    }
                    stack.push(v);
                }
            }
            _ => {}
        }
    }
}
