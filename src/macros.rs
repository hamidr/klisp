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

struct Rule {
    pattern: SeqPattern,
    template: Syntax,
}

struct SeqPattern {
    prefix: Vec<PatElem>,
    repeat: Option<Box<PatElem>>,
    suffix: Vec<PatElem>,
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
    Quote(Box<PatElem>),
    List(SeqPattern),
    Vector(SeqPattern),
    Set(SeqPattern),
    Map(Vec<(PatElem, PatElem)>),
}

#[derive(Clone)]
enum Binding {
    One(Syntax),
    Many(Vec<Binding>),
}

type Bindings = HashMap<Arc<str>, Binding>;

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
            ));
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
        self.defs.keys().map(|name| name.to_string()).collect()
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
    let prelude_macros = &prelude_macros.defs;
    let mut user_macros = HashMap::new();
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
        user_macros.insert(Arc::clone(&def.name), def);
    }
    if prelude_macros.is_empty() && user_macros.is_empty() {
        return Ok(form);
    }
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
    let locals = HashSet::new();
    expand_node(form, &locals, 0, &mut state)
}

fn is_pat_var(name: &str) -> bool {
    name.len() > 1 && name.starts_with('?')
}

fn is_ellipsis(node: &Syntax) -> bool {
    matches!(&node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "...")
}

fn collect_symbols(node: &Syntax, out: &mut HashSet<Arc<str>>) {
    match &node.kind {
        SyntaxKind::Symbol(s) => {
            out.insert(Arc::clone(s));
        }
        SyntaxKind::Quote(inner) => collect_symbols(inner, out),
        SyntaxKind::List(xs) | SyntaxKind::Vector(xs) | SyntaxKind::Set(xs) => {
            for x in xs {
                collect_symbols(x, out);
            }
        }
        SyntaxKind::Map(entries) => {
            for (k, v) in entries {
                collect_symbols(k, out);
                collect_symbols(v, out);
            }
        }
        _ => {}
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
    let mut rules = Vec::with_capacity(rule_nodes.len());
    for rule_node in rule_nodes {
        rules.push(parse_rule(name, rule_node)?);
    }
    Ok(MacroDef {
        name: Arc::clone(name),
        rules,
        user_source: None,
        diag_source: None,
    })
}

fn parse_rule(macro_name: &str, node: &Syntax) -> Result<Rule, Diagnostic> {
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
    let pattern = compile_seq_pattern(pat_elems, &mut seen)?;
    Ok(Rule {
        pattern,
        template: tmpl_node.clone(),
    })
}

fn compile_seq_pattern(
    nodes: &[Syntax],
    seen: &mut HashSet<Arc<str>>,
) -> Result<SeqPattern, Diagnostic> {
    let mut prefix = Vec::new();
    let mut repeat: Option<Box<PatElem>> = None;
    let mut suffix = Vec::new();
    for node in nodes {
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
            repeat = Some(Box::new(prev));
            continue;
        }
        let elem = compile_pat_elem(node, seen)?;
        if repeat.is_some() {
            suffix.push(elem);
        } else {
            prefix.push(elem);
        }
    }
    Ok(SeqPattern {
        prefix,
        repeat,
        suffix,
    })
}

fn compile_pat_elem(node: &Syntax, seen: &mut HashSet<Arc<str>>) -> Result<PatElem, Diagnostic> {
    match &node.kind {
        SyntaxKind::Symbol(s) if is_pat_var(s) => {
            if !seen.insert(Arc::clone(s)) {
                return Err(Diagnostic::new(
                    format!("duplicate pattern variable `{s}` in defsyntax rule"),
                    node.pos,
                ));
            }
            Ok(PatElem::Var(Arc::clone(s)))
        }
        SyntaxKind::Symbol(s) => Ok(PatElem::Symbol(Arc::clone(s))),
        SyntaxKind::Key(k) => Ok(PatElem::Key(Arc::clone(k))),
        SyntaxKind::Int(n) => Ok(PatElem::Int(*n)),
        SyntaxKind::Float(x) => Ok(PatElem::Float(x.to_bits())),
        SyntaxKind::Bool(b) => Ok(PatElem::Bool(*b)),
        SyntaxKind::Char(c) => Ok(PatElem::Char(*c)),
        SyntaxKind::Str(s) => Ok(PatElem::Str(Arc::clone(s))),
        SyntaxKind::Unit => Ok(PatElem::Unit),
        SyntaxKind::Nil => Ok(PatElem::Nil),
        SyntaxKind::Quote(inner) => Ok(PatElem::Quote(Box::new(compile_pat_elem(inner, seen)?))),
        SyntaxKind::List(xs) => Ok(PatElem::List(compile_seq_pattern(xs, seen)?)),
        SyntaxKind::Vector(xs) => Ok(PatElem::Vector(compile_seq_pattern(xs, seen)?)),
        SyntaxKind::Set(xs) => Ok(PatElem::Set(compile_seq_pattern(xs, seen)?)),
        SyntaxKind::Map(entries) => {
            let mut pairs = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                pairs.push((compile_pat_elem(k, seen)?, compile_pat_elem(v, seen)?));
            }
            Ok(PatElem::Map(pairs))
        }
        SyntaxKind::Unsupported => Err(Diagnostic::new(
            "this literal is not supported in a defsyntax pattern",
            node.pos,
        )),
    }
}

fn collect_pat_vars(elem: &PatElem, out: &mut Vec<Arc<str>>) {
    match elem {
        PatElem::Var(v) => out.push(Arc::clone(v)),
        PatElem::Quote(inner) => collect_pat_vars(inner, out),
        PatElem::List(s) | PatElem::Vector(s) | PatElem::Set(s) => collect_seq_vars(s, out),
        PatElem::Map(entries) => {
            for (k, v) in entries {
                collect_pat_vars(k, out);
                collect_pat_vars(v, out);
            }
        }
        _ => {}
    }
}

fn collect_seq_vars(seq: &SeqPattern, out: &mut Vec<Arc<str>>) {
    for p in &seq.prefix {
        collect_pat_vars(p, out);
    }
    if let Some(rep) = &seq.repeat {
        collect_pat_vars(rep, out);
    }
    for p in &seq.suffix {
        collect_pat_vars(p, out);
    }
}

fn match_seq(pat: &SeqPattern, nodes: &[Syntax], env: &mut Bindings) -> bool {
    let Some(rep) = &pat.repeat else {
        if nodes.len() != pat.prefix.len() {
            return false;
        }
        return pat
            .prefix
            .iter()
            .zip(nodes)
            .all(|(p, n)| match_elem(p, n, env));
    };
    let min_len = pat.prefix.len() + pat.suffix.len();
    if nodes.len() < min_len {
        return false;
    }
    for (p, n) in pat.prefix.iter().zip(&nodes[..pat.prefix.len()]) {
        if !match_elem(p, n, env) {
            return false;
        }
    }
    let suffix_start = nodes.len() - pat.suffix.len();
    for (p, n) in pat.suffix.iter().zip(&nodes[suffix_start..]) {
        if !match_elem(p, n, env) {
            return false;
        }
    }
    let mid = &nodes[pat.prefix.len()..suffix_start];
    let mut vars = Vec::new();
    collect_pat_vars(rep, &mut vars);
    let mut acc: HashMap<Arc<str>, Vec<Binding>> = vars
        .iter()
        .map(|v| (Arc::clone(v), Vec::with_capacity(mid.len())))
        .collect();
    for item in mid {
        let mut sub = Bindings::new();
        if !match_elem(rep, item, &mut sub) {
            return false;
        }
        for v in &vars {
            if let Some(b) = sub.remove(v) {
                acc.get_mut(v).expect("pre-populated").push(b);
            }
        }
    }
    for (v, list) in acc {
        env.insert(v, Binding::Many(list));
    }
    true
}

fn match_elem(pat: &PatElem, node: &Syntax, env: &mut Bindings) -> bool {
    match (pat, &node.kind) {
        (PatElem::Var(v), _) => {
            env.insert(Arc::clone(v), Binding::One(node.clone()));
            true
        }
        (PatElem::Symbol(a), SyntaxKind::Symbol(b)) => a == b,
        (PatElem::Key(a), SyntaxKind::Key(b)) => a == b,
        (PatElem::Int(a), SyntaxKind::Int(b)) => a == b,
        (PatElem::Float(a), SyntaxKind::Float(b)) => *a == b.to_bits(),
        (PatElem::Bool(a), SyntaxKind::Bool(b)) => a == b,
        (PatElem::Char(a), SyntaxKind::Char(b)) => a == b,
        (PatElem::Str(a), SyntaxKind::Str(b)) => a == b,
        (PatElem::Unit, SyntaxKind::Unit) => true,
        (PatElem::Nil, SyntaxKind::Nil) => true,
        (PatElem::Quote(p), SyntaxKind::Quote(n)) => match_elem(p, n, env),
        (PatElem::List(p), SyntaxKind::List(n)) => match_seq(p, n, env),
        (PatElem::Vector(p), SyntaxKind::Vector(n)) => match_seq(p, n, env),
        (PatElem::Set(p), SyntaxKind::Set(n)) => match_seq(p, n, env),
        (PatElem::Map(pe), SyntaxKind::Map(ne)) => {
            pe.len() == ne.len()
                && pe
                    .iter()
                    .zip(ne)
                    .all(|((pk, pv), (nk, nv))| match_elem(pk, nk, env) && match_elem(pv, nv, env))
        }
        _ => false,
    }
}

fn is_hint_prefix(node: &Syntax) -> Option<bool> {
    if let SyntaxKind::Symbol(s) = &node.kind {
        if let Some(rest) = s.strip_prefix('^') {
            return Some(rest.is_empty());
        }
    }
    None
}

fn hygiene_node(
    node: &Syntax,
    renames: &HashMap<Arc<str>, Arc<str>>,
    origin: SymbolOrigin,
    state: &mut Expander,
) -> Syntax {
    match &node.kind {
        SyntaxKind::Symbol(s) => {
            if is_pat_var(s) {
                node.clone()
            } else if let Some(renamed) = renames.get(s) {
                Syntax::new(SyntaxKind::Symbol(Arc::clone(renamed)), node.pos)
            } else {
                Syntax::with_origin(SyntaxKind::Symbol(Arc::clone(s)), node.pos, origin)
            }
        }
        SyntaxKind::Quote(inner) => Syntax::new(
            SyntaxKind::Quote(Box::new(hygiene_node(inner, renames, origin, state))),
            node.pos,
        ),
        SyntaxKind::List(items) => hygiene_list(items, node.pos, renames, origin, state),
        SyntaxKind::Vector(items) => Syntax::new(
            SyntaxKind::Vector(
                items
                    .iter()
                    .map(|n| hygiene_node(n, renames, origin, state))
                    .collect(),
            ),
            node.pos,
        ),
        SyntaxKind::Set(items) => Syntax::new(
            SyntaxKind::Set(
                items
                    .iter()
                    .map(|n| hygiene_node(n, renames, origin, state))
                    .collect(),
            ),
            node.pos,
        ),
        SyntaxKind::Map(entries) => Syntax::new(
            SyntaxKind::Map(
                entries
                    .iter()
                    .map(|(k, v)| {
                        (
                            hygiene_node(k, renames, origin, state),
                            hygiene_node(v, renames, origin, state),
                        )
                    })
                    .collect(),
            ),
            node.pos,
        ),
        _ => node.clone(),
    }
}

fn hygiene_list(
    items: &[Syntax],
    pos: Pos,
    renames: &HashMap<Arc<str>, Arc<str>>,
    origin: SymbolOrigin,
    state: &mut Expander,
) -> Syntax {
    if let Some(SyntaxKind::Symbol(head)) = items.first().map(|n| &n.kind) {
        match head.as_ref() {
            "fn" => return hygiene_fn(items, pos, renames, origin, state),
            "let" => return hygiene_let(items, pos, renames, origin, state),
            "loop" => return hygiene_loop(items, pos, renames, origin, state),
            "match" | "recover" => return hygiene_match(items, pos, renames, origin, state),
            _ => {}
        }
    }
    Syntax::new(
        SyntaxKind::List(
            items
                .iter()
                .map(|n| hygiene_node(n, renames, origin, state))
                .collect(),
        ),
        pos,
    )
}

fn hygiene_fn(
    items: &[Syntax],
    pos: Pos,
    renames: &HashMap<Arc<str>, Arc<str>>,
    origin: SymbolOrigin,
    state: &mut Expander,
) -> Syntax {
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
    let mut inner = renames.clone();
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
                new_params.push(hygiene_match_pat(p, &mut inner, origin, state));
                p_idx += 1;
            }
            out.push(Syntax::new(SyntaxKind::Vector(new_params), params_node.pos));
            idx += 1;
        }
    }
    for rest in &items[idx..] {
        out.push(hygiene_node(rest, &inner, origin, state));
    }
    Syntax::new(SyntaxKind::List(out), pos)
}

fn hygiene_let(
    items: &[Syntax],
    pos: Pos,
    renames: &HashMap<Arc<str>, Arc<str>>,
    origin: SymbolOrigin,
    state: &mut Expander,
) -> Syntax {
    let mut out = Vec::with_capacity(items.len());
    out.push(Syntax::with_origin(
        items[0].kind.clone(),
        items[0].pos,
        origin,
    ));
    let mut inner = renames.clone();
    let mut idx = 1usize;
    if let Some(binds_node) = items.get(1) {
        if let SyntaxKind::Vector(binds) = &binds_node.kind {
            let mut new_binds = Vec::with_capacity(binds.len());
            let mut b_idx = 0usize;
            while b_idx < binds.len() {
                if is_ellipsis(&binds[b_idx]) {
                    new_binds.push(binds[b_idx].clone());
                    b_idx += 1;
                    continue;
                }
                let pat = &binds[b_idx];
                if b_idx + 1 < binds.len() {
                    let val = hygiene_node(&binds[b_idx + 1], &inner, origin, state);
                    let renamed_pat = hygiene_match_pat(pat, &mut inner, origin, state);
                    new_binds.push(renamed_pat);
                    new_binds.push(val);
                    b_idx += 2;
                } else {
                    new_binds.push(hygiene_node(pat, &inner, origin, state));
                    b_idx += 1;
                }
            }
            out.push(Syntax::new(SyntaxKind::Vector(new_binds), binds_node.pos));
            idx = 2;
        }
    }
    for rest in &items[idx..] {
        out.push(hygiene_node(rest, &inner, origin, state));
    }
    Syntax::new(SyntaxKind::List(out), pos)
}

fn hygiene_loop(
    items: &[Syntax],
    pos: Pos,
    renames: &HashMap<Arc<str>, Arc<str>>,
    origin: SymbolOrigin,
    state: &mut Expander,
) -> Syntax {
    hygiene_let(items, pos, renames, origin, state)
}

fn hygiene_match(
    items: &[Syntax],
    pos: Pos,
    renames: &HashMap<Arc<str>, Arc<str>>,
    origin: SymbolOrigin,
    state: &mut Expander,
) -> Syntax {
    let mut out = Vec::with_capacity(items.len());
    out.push(Syntax::with_origin(
        items[0].kind.clone(),
        items[0].pos,
        origin,
    ));
    if items.len() < 2 {
        return Syntax::new(SyntaxKind::List(out), pos);
    }
    out.push(hygiene_node(&items[1], renames, origin, state));
    let mut idx = 2usize;
    while idx < items.len() {
        if idx + 1 < items.len() && !is_ellipsis(&items[idx]) {
            let mut arm_renames = renames.clone();
            let pat = hygiene_match_pat(&items[idx], &mut arm_renames, origin, state);
            let arm = hygiene_node(&items[idx + 1], &arm_renames, origin, state);
            out.push(pat);
            out.push(arm);
            idx += 2;
        } else {
            out.push(hygiene_node(&items[idx], renames, origin, state));
            idx += 1;
        }
    }
    Syntax::new(SyntaxKind::List(out), pos)
}

fn hygiene_match_pat(
    pat: &Syntax,
    renames: &mut HashMap<Arc<str>, Arc<str>>,
    origin: SymbolOrigin,
    state: &mut Expander,
) -> Syntax {
    match &pat.kind {
        SyntaxKind::Symbol(name) if is_hygiene_binder(name) => {
            let fresh = state.rename_binder(name, pat.pos);
            renames.insert(Arc::clone(name), Arc::clone(&fresh));
            Syntax::new(SyntaxKind::Symbol(fresh), pat.pos)
        }
        SyntaxKind::Vector(children) => {
            let mut out = Vec::with_capacity(children.len());
            for child in children {
                out.push(hygiene_match_pat(child, renames, origin, state));
            }
            Syntax::new(SyntaxKind::Vector(out), pat.pos)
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
            for child in &children[1..] {
                out.push(hygiene_match_pat(child, renames, origin, state));
            }
            Syntax::new(SyntaxKind::List(out), pat.pos)
        }
        SyntaxKind::Map(entries) => hygiene_record_pat(entries, pat.pos, renames, origin, state),
        _ => pat.clone(),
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

fn hygiene_record_pat(
    entries: &[(Syntax, Syntax)],
    pos: Pos,
    renames: &mut HashMap<Arc<str>, Arc<str>>,
    origin: SymbolOrigin,
    state: &mut Expander,
) -> Syntax {
    let mut out = Vec::with_capacity(entries.len());
    for (k, v) in entries {
        if is_keys_keyword(k) {
            if let SyntaxKind::Vector(elems) = &v.kind {
                let mut kept = Vec::new();
                let mut rewritten = Vec::new();
                for elem in elems {
                    if let SyntaxKind::Symbol(name) = &elem.kind {
                        if is_hygiene_binder(name) {
                            let fresh = state.rename_binder(name, elem.pos);
                            renames.insert(Arc::clone(name), Arc::clone(&fresh));
                            rewritten.push((
                                Syntax::new(SyntaxKind::Key(Arc::clone(name)), elem.pos),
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
        out.push((k.clone(), hygiene_match_pat(v, renames, origin, state)));
    }
    Syntax::new(SyntaxKind::Map(out), pos)
}

fn clone_charged(
    node: &Syntax,
    macro_name: &str,
    call_pos: Pos,
    state: &mut Expander,
) -> Result<Syntax, Diagnostic> {
    state.charge_node(macro_name, call_pos)?;
    let kind = match &node.kind {
        SyntaxKind::Quote(inner) => {
            SyntaxKind::Quote(Box::new(clone_charged(inner, macro_name, call_pos, state)?))
        }
        SyntaxKind::List(xs) => SyntaxKind::List(
            xs.iter()
                .map(|x| clone_charged(x, macro_name, call_pos, state))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        SyntaxKind::Vector(xs) => SyntaxKind::Vector(
            xs.iter()
                .map(|x| clone_charged(x, macro_name, call_pos, state))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        SyntaxKind::Set(xs) => SyntaxKind::Set(
            xs.iter()
                .map(|x| clone_charged(x, macro_name, call_pos, state))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        SyntaxKind::Map(entries) => SyntaxKind::Map(
            entries
                .iter()
                .map(|(k, v)| {
                    Ok((
                        clone_charged(k, macro_name, call_pos, state)?,
                        clone_charged(v, macro_name, call_pos, state)?,
                    ))
                })
                .collect::<Result<Vec<_>, Diagnostic>>()?,
        ),
        other => other.clone(),
    };
    Ok(Syntax::with_origin(kind, node.pos, node.origin))
}

fn collect_template_many_vars(node: &Syntax, env: &Bindings, out: &mut HashSet<Arc<str>>) {
    match &node.kind {
        SyntaxKind::Symbol(s) if is_pat_var(s) => {
            if matches!(env.get(s), Some(Binding::Many(_))) {
                out.insert(Arc::clone(s));
            }
        }
        SyntaxKind::Quote(inner) => collect_template_many_vars(inner, env, out),
        SyntaxKind::List(xs) | SyntaxKind::Vector(xs) | SyntaxKind::Set(xs) => {
            for x in xs {
                collect_template_many_vars(x, env, out);
            }
        }
        SyntaxKind::Map(entries) => {
            for (k, v) in entries {
                collect_template_many_vars(k, env, out);
                collect_template_many_vars(v, env, out);
            }
        }
        _ => {}
    }
}

fn instantiate_seq(
    nodes: &[Syntax],
    env: &Bindings,
    macro_name: &str,
    call_pos: Pos,
    state: &mut Expander,
) -> Result<Vec<Syntax>, Diagnostic> {
    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx < nodes.len() {
        if idx + 1 < nodes.len() && is_ellipsis(&nodes[idx + 1]) {
            let tmpl = &nodes[idx];
            let mut repeated = HashSet::new();
            collect_template_many_vars(tmpl, env, &mut repeated);
            if repeated.is_empty() {
                return Err(Diagnostic::new(
                    format!("macro `{macro_name}` uses `...` without a repeated pattern variable"),
                    call_pos,
                ));
            }
            let mut rep_len: Option<usize> = None;
            for var in &repeated {
                if let Some(Binding::Many(items)) = env.get(var) {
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
            let count = rep_len.unwrap_or(0);
            for k in 0..count {
                let mut sub_env = Bindings::with_capacity(env.len());
                for (name, binding) in env {
                    if repeated.contains(name) {
                        if let Binding::Many(items) = binding {
                            sub_env.insert(Arc::clone(name), items[k].clone());
                        }
                    } else {
                        sub_env.insert(Arc::clone(name), binding.clone());
                    }
                }
                out.push(instantiate_node(
                    tmpl, &sub_env, macro_name, call_pos, state,
                )?);
            }
            idx += 2;
            continue;
        }
        if is_ellipsis(&nodes[idx]) {
            return Err(Diagnostic::new(
                format!("macro `{macro_name}` has misplaced `...` in template"),
                call_pos,
            ));
        }
        out.push(instantiate_node(
            &nodes[idx],
            env,
            macro_name,
            call_pos,
            state,
        )?);
        idx += 1;
    }
    Ok(out)
}

fn instantiate_node(
    tmpl: &Syntax,
    env: &Bindings,
    macro_name: &str,
    call_pos: Pos,
    state: &mut Expander,
) -> Result<Syntax, Diagnostic> {
    if let SyntaxKind::Symbol(s) = &tmpl.kind {
        if is_pat_var(s) {
            return match env.get(s) {
                Some(Binding::One(val)) => clone_charged(val, macro_name, call_pos, state),
                Some(Binding::Many(_)) => Err(Diagnostic::new(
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
    let kind = match &tmpl.kind {
        SyntaxKind::Quote(inner) => SyntaxKind::Quote(Box::new(instantiate_node(
            inner, env, macro_name, call_pos, state,
        )?)),
        SyntaxKind::List(xs) => {
            SyntaxKind::List(instantiate_seq(xs, env, macro_name, call_pos, state)?)
        }
        SyntaxKind::Vector(xs) => {
            SyntaxKind::Vector(instantiate_seq(xs, env, macro_name, call_pos, state)?)
        }
        SyntaxKind::Set(xs) => {
            SyntaxKind::Set(instantiate_seq(xs, env, macro_name, call_pos, state)?)
        }
        SyntaxKind::Map(entries) => {
            let mut pairs = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                pairs.push((
                    instantiate_node(k, env, macro_name, call_pos, state)?,
                    instantiate_node(v, env, macro_name, call_pos, state)?,
                ));
            }
            SyntaxKind::Map(pairs)
        }
        other => other.clone(),
    };
    Ok(Syntax::with_origin(kind, call_pos, tmpl.origin))
}

type LocalSet = HashSet<(Arc<str>, SymbolOrigin)>;

fn expand_seq(
    items: Vec<Syntax>,
    locals: &LocalSet,
    depth: usize,
    state: &mut Expander,
) -> Result<Vec<Syntax>, Diagnostic> {
    items
        .into_iter()
        .map(|item| expand_node(item, locals, depth, state))
        .collect()
}

fn expand_node(
    node: Syntax,
    locals: &LocalSet,
    depth: usize,
    state: &mut Expander,
) -> Result<Syntax, Diagnostic> {
    let compound = matches!(
        node.kind,
        SyntaxKind::Quote(_)
            | SyntaxKind::List(_)
            | SyntaxKind::Vector(_)
            | SyntaxKind::Set(_)
            | SyntaxKind::Map(_)
    );
    if !compound {
        return Ok(node);
    }
    if state.nesting >= state.limits.max_nesting {
        return Err(Diagnostic::new(
            format!(
                "macro expansion nests deeper than {} levels",
                state.limits.max_nesting
            ),
            node.pos,
        ));
    }
    state.nesting += 1;
    let out = expand_compound(node, locals, depth, state);
    state.nesting -= 1;
    out
}

fn expand_compound(
    node: Syntax,
    locals: &LocalSet,
    depth: usize,
    state: &mut Expander,
) -> Result<Syntax, Diagnostic> {
    let pos = node.pos;
    let origin = node.origin;
    match node.into_kind() {
        SyntaxKind::Quote(inner) => {
            let inner_pos = inner.pos;
            let inner_origin = inner.origin;
            let expanded_inner = match inner.into_kind() {
                SyntaxKind::List(elems) => Syntax::with_origin(
                    SyntaxKind::List(expand_seq(elems, locals, depth, state)?),
                    inner_pos,
                    inner_origin,
                ),
                other => expand_node(
                    Syntax::with_origin(other, inner_pos, inner_origin),
                    locals,
                    depth,
                    state,
                )?,
            };
            Ok(Syntax::new(
                SyntaxKind::Quote(Box::new(expanded_inner)),
                pos,
            ))
        }
        SyntaxKind::List(items) => expand_list(items, pos, locals, depth, state),
        SyntaxKind::Vector(items) => Ok(Syntax::new(
            SyntaxKind::Vector(expand_seq(items, locals, depth, state)?),
            pos,
        )),
        SyntaxKind::Set(items) => Ok(Syntax::new(
            SyntaxKind::Set(expand_seq(items, locals, depth, state)?),
            pos,
        )),
        SyntaxKind::Map(entries) => {
            let mut pairs = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                pairs.push((
                    expand_node(k, locals, depth, state)?,
                    expand_node(v, locals, depth, state)?,
                ));
            }
            Ok(Syntax::new(SyntaxKind::Map(pairs), pos))
        }
        other => Ok(Syntax::with_origin(other, pos, origin)),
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

fn expand_list(
    items: Vec<Syntax>,
    pos: Pos,
    locals: &LocalSet,
    depth: usize,
    state: &mut Expander,
) -> Result<Syntax, Diagnostic> {
    if let Some(first) = items.first() {
        if let SyntaxKind::Symbol(head) = &first.kind {
            if matches!(head.as_ref(), "syntax/text" | "syntax/line") {
                return Ok(Syntax::new(SyntaxKind::List(items), pos));
            }
            let head = Arc::clone(head);
            let origin = first.origin;
            if let Some(table) = lookup_macro(&head, origin, locals, state) {
                return expand_macro_call(&head, table, &items[1..], pos, locals, depth, state);
            }
            match head.as_ref() {
                "fn" => return expand_fn(items, pos, locals, depth, state),
                "let" | "loop" => return expand_let(items, pos, locals, depth, state),
                "match" | "recover" => return expand_match(items, pos, locals, depth, state),
                _ => {}
            }
        }
    }
    Ok(Syntax::new(
        SyntaxKind::List(expand_seq(items, locals, depth, state)?),
        pos,
    ))
}

fn expand_macro_call(
    name: &Arc<str>,
    table: MacroTable,
    args: &[Syntax],
    pos: Pos,
    locals: &LocalSet,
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
        ));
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
            if match_seq(&rule.pattern, args, &mut env) {
                found = Some((rule.template.clone(), env));
                break;
            }
        }
        (template_origin, found)
    };
    let Some((template, env)) = matched else {
        return Err(Diagnostic::new(
            format!("no rule of macro `{name}` matches this call"),
            pos,
        ));
    };
    let hygienic = hygiene_node(&template, &HashMap::new(), template_origin, state);
    if let Some(refused) = state.reserved_binder.take() {
        return Err(refused);
    }
    let instantiated = instantiate_node(&hygienic, &env, name, pos, state)?;
    state.nesting -= 1;
    let out = expand_node(instantiated, locals, depth + 1, state);
    state.nesting += 1;
    out
}

fn expand_fn(
    items: Vec<Syntax>,
    pos: Pos,
    locals: &LocalSet,
    depth: usize,
    state: &mut Expander,
) -> Result<Syntax, Diagnostic> {
    let mut out = Vec::with_capacity(items.len());
    let mut iter = items.into_iter();
    out.push(iter.next().expect("fn head"));
    let mut inner = locals.clone();
    if let Some(next) = iter.next() {
        if let Some(needs_next) = is_hint_prefix(&next) {
            out.push(next);
            if needs_next {
                if let Some(hint_arg) = iter.next() {
                    out.push(hint_arg);
                }
            }
            if let Some(params_node) = iter.next() {
                collect_fn_params(&params_node, &mut inner);
                out.push(params_node);
            }
        } else {
            collect_fn_params(&next, &mut inner);
            out.push(next);
        }
    }
    for rest in iter {
        out.push(expand_node(rest, &inner, depth, state)?);
    }
    Ok(Syntax::new(SyntaxKind::List(out), pos))
}

fn collect_fn_params(params_node: &Syntax, locals: &mut LocalSet) {
    let SyntaxKind::Vector(elems) = &params_node.kind else {
        return;
    };
    let mut idx = 0usize;
    while idx < elems.len() {
        if let Some(needs_next) = is_hint_prefix(&elems[idx]) {
            idx += if needs_next { 2 } else { 1 };
            continue;
        }
        collect_match_pat_vars(&elems[idx], locals);
        idx += 1;
    }
}

fn expand_let(
    items: Vec<Syntax>,
    pos: Pos,
    locals: &LocalSet,
    depth: usize,
    state: &mut Expander,
) -> Result<Syntax, Diagnostic> {
    let mut out = Vec::with_capacity(items.len());
    let mut iter = items.into_iter();
    out.push(iter.next().expect("let or loop head"));
    let mut inner = locals.clone();
    if let Some(binds_node) = iter.next() {
        let bpos = binds_node.pos;
        let borigin = binds_node.origin;
        match binds_node.into_kind() {
            SyntaxKind::Vector(binds) => {
                let mut new_binds = Vec::with_capacity(binds.len());
                let mut b_iter = binds.into_iter();
                while let Some(pat) = b_iter.next() {
                    if let Some(val) = b_iter.next() {
                        let expanded_val = expand_node(val, &inner, depth, state)?;
                        collect_match_pat_vars(&pat, &mut inner);
                        new_binds.push(pat);
                        new_binds.push(expanded_val);
                    } else {
                        new_binds.push(expand_node(pat, &inner, depth, state)?);
                    }
                }
                out.push(Syntax::new(SyntaxKind::Vector(new_binds), bpos));
            }
            other => out.push(expand_node(
                Syntax::with_origin(other, bpos, borigin),
                &inner,
                depth,
                state,
            )?),
        }
    }
    for rest in iter {
        out.push(expand_node(rest, &inner, depth, state)?);
    }
    Ok(Syntax::new(SyntaxKind::List(out), pos))
}

fn expand_match(
    items: Vec<Syntax>,
    pos: Pos,
    locals: &LocalSet,
    depth: usize,
    state: &mut Expander,
) -> Result<Syntax, Diagnostic> {
    let mut out = Vec::with_capacity(items.len());
    let mut iter = items.into_iter();
    out.push(iter.next().expect("match head"));
    if let Some(scrutinee) = iter.next() {
        out.push(expand_node(scrutinee, locals, depth, state)?);
    }
    while let Some(pat) = iter.next() {
        if let Some(arm) = iter.next() {
            let mut arm_locals = locals.clone();
            collect_match_pat_vars(&pat, &mut arm_locals);
            out.push(pat);
            out.push(expand_node(arm, &arm_locals, depth, state)?);
        } else {
            out.push(expand_node(pat, locals, depth, state)?);
        }
    }
    Ok(Syntax::new(SyntaxKind::List(out), pos))
}

fn collect_match_pat_vars(pat: &Syntax, locals: &mut LocalSet) {
    match &pat.kind {
        SyntaxKind::Symbol(name) if name.as_ref() != "_" && !is_qualified_ctor(name) => {
            locals.insert((Arc::clone(name), pat.origin));
        }
        SyntaxKind::Vector(children) => {
            for child in children {
                collect_match_pat_vars(child, locals);
            }
        }
        SyntaxKind::List(children)
            if matches!(
                children.first().map(|n| &n.kind),
                Some(SyntaxKind::Symbol(s))
                    if matches!(s.as_ref(), "some" | "cons") || is_qualified_ctor(s)
            ) =>
        {
            for child in &children[1..] {
                collect_match_pat_vars(child, locals);
            }
        }
        SyntaxKind::Map(entries) => {
            for (k, v) in entries {
                if is_keys_keyword(k) {
                    if let SyntaxKind::Vector(elems) = &v.kind {
                        for elem in elems {
                            if let SyntaxKind::Symbol(name) = &elem.kind {
                                if name.as_ref() != "_" {
                                    locals.insert((Arc::clone(name), elem.origin));
                                }
                            }
                        }
                        continue;
                    }
                }
                collect_match_pat_vars(v, locals);
            }
        }
        _ => {}
    }
}
