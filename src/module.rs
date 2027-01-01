#[cfg(any(feature = "modules", feature = "include"))]
use crate::diag::Diagnostic;
#[cfg(feature = "modules")]
use crate::eval::Program;
#[cfg(any(feature = "modules", feature = "include"))]
use crate::lower;
#[cfg(feature = "modules")]
use crate::signature;
#[cfg(any(feature = "modules", feature = "include"))]
use crate::syntax::{self, Syntax};
#[cfg(feature = "modules")]
use crate::typer;
#[cfg(feature = "modules")]
use crate::CompiledFn;
#[cfg(any(feature = "modules", feature = "include"))]
use crate::Dialect;
#[cfg(feature = "modules")]
use std::collections::VecDeque;
#[cfg(any(feature = "modules", feature = "include"))]
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "fs-loader")]
use std::path::{Component, Path};
#[cfg(any(feature = "modules", feature = "include"))]
use std::sync::Arc;

/// Reads a UTF-8 file at `name` confined under `root`, refusing `..`, absolute
/// paths, symlink escapes outside `root`, or files larger than `max_bytes`.
#[cfg(feature = "fs-loader")]
pub fn read_confined_file(
    root: impl AsRef<Path>,
    name: &str,
    max_bytes: usize,
) -> Result<String, String> {
    let root = root.as_ref();
    let rel = Path::new(name);
    if rel.is_absolute() {
        return Err(format!("include path `{name}` escapes root directory"));
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            _ => return Err(format!("include path `{name}` escapes root directory")),
        }
    }
    let canon_root = root
        .canonicalize()
        .map_err(|e| format!("cannot resolve include root: {e}"))?;
    let candidate = canon_root.join(rel);
    let canon_file = candidate
        .canonicalize()
        .map_err(|e| format!("cannot read `{name}`: {e}"))?;
    if !canon_file.starts_with(&canon_root) {
        return Err(format!("include path `{name}` escapes root directory"));
    }
    let meta = std::fs::metadata(&canon_file)
        .map_err(|e| format!("cannot read metadata for `{name}`: {e}"))?;
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "file `{name}` ({} bytes) exceeds maximum size of {max_bytes} bytes",
            meta.len()
        ));
    }
    std::fs::read_to_string(&canon_file).map_err(|e| format!("cannot read `{name}`: {e}"))
}

#[cfg(feature = "fs-loader")]
pub(crate) fn load_confined_file(root: &Path, name: &str) -> Result<String, String> {
    read_confined_file(root, name, crate::syntax::DEFAULT_MAX_SOURCE_BYTES)
}

#[cfg(feature = "include")]
pub(crate) struct ParsedDeclaration {
    pub(crate) macro_defs: Vec<(String, Option<String>, Syntax)>,
    pub(crate) type_defs: Vec<(String, Syntax)>,
    pub(crate) body: Syntax,
}

#[cfg(feature = "include")]
struct SingleDeclState {
    included: BTreeSet<String>,
    active_set: BTreeSet<String>,
    total_bytes: usize,
    macro_defs: Vec<(String, Option<String>, Syntax)>,
    type_defs: Vec<(String, Syntax)>,
    body_forms: Vec<Syntax>,
}

#[cfg(feature = "include")]
struct SingleDeclFrame {
    source_name: String,
    is_root: bool,
    forms: std::vec::IntoIter<Syntax>,
}

#[cfg(feature = "include")]
fn tag_if_included(d: Diagnostic, source_name: &str, is_root: bool) -> Diagnostic {
    if is_root {
        d
    } else {
        d.with_source_if_none(source_name)
    }
}

#[cfg(feature = "include")]
pub(crate) fn parse_declaration_with_includes(
    dialect: &Dialect,
    name: &str,
    source: &str,
    reserved: &BTreeSet<String>,
    allow_root_type_defs: bool,
) -> Result<ParsedDeclaration, Diagnostic> {
    let mut active_set = BTreeSet::new();
    active_set.insert(name.to_string());
    let mut state = SingleDeclState {
        included: BTreeSet::new(),
        active_set,
        total_bytes: 0,
        macro_defs: Vec::new(),
        type_defs: Vec::new(),
        body_forms: Vec::new(),
    };
    collect_single_decl(dialect, name, source, allow_root_type_defs, &mut state)?;
    if state.body_forms.is_empty() {
        if !state.macro_defs.is_empty() {
            return Err(Diagnostic::unplaced(
                "the declaration has no function form after defsyntax",
            ));
        }
        if !state.type_defs.is_empty() || !state.included.is_empty() {
            return Err(Diagnostic::unplaced(
                "the declaration has no function form after include",
            ));
        }
        return Err(Diagnostic::unplaced("the declaration is empty"));
    }
    if state.body_forms.len() > 1 {
        return Err(Diagnostic::new(
            "a declaration is exactly one form; this starts a second one",
            state.body_forms[1].pos,
        ));
    }
    let out_macros = {
        let mut defined_owners: BTreeMap<Arc<str>, String> = BTreeMap::new();
        let mut out_macros = Vec::with_capacity(state.macro_defs.len());
        for (src_name, diag_src, mform) in state.macro_defs {
            if let syntax::SyntaxKind::List(items) = &mform.kind {
                if let Some(syntax::SyntaxKind::Symbol(mname)) = items.get(1).map(|n| &n.kind) {
                    lower::Reservation::new(reserved, &src_name)
                        .check(mname, mform.pos)
                        .map_err(|d| match &diag_src {
                            Some(src) => d.with_source_if_none(src),
                            None => d,
                        })?;
                    if let Some(prev_src) =
                        defined_owners.insert(Arc::clone(mname), src_name.clone())
                    {
                        let mut d = Diagnostic::new(
                            format!("`{mname}` is defined in both `{prev_src}` and `{src_name}`"),
                            mform.pos,
                        );
                        if let Some(src) = &diag_src {
                            d = d.with_source(src.as_str());
                        }
                        return Err(d);
                    }
                }
            }
            out_macros.push((src_name, diag_src, mform));
        }
        out_macros
    };
    Ok(ParsedDeclaration {
        macro_defs: out_macros,
        type_defs: state.type_defs,
        body: state.body_forms.remove(0),
    })
}

#[cfg(feature = "include")]
fn open_single_decl_frame(
    dialect: &Dialect,
    source_name: &str,
    source: &str,
    is_root: bool,
    state: &mut SingleDeclState,
) -> Result<SingleDeclFrame, Diagnostic> {
    state.total_bytes = state.total_bytes.saturating_add(source.len());
    if state.total_bytes > dialect.source_limits.max_bytes {
        return Err(tag_if_included(
            Diagnostic::unplaced(format!(
                "declaration is larger than {} bytes",
                dialect.source_limits.max_bytes
            ))
            .with_kind(crate::diag::DiagnosticKind::Limit),
            source_name,
            is_root,
        ));
    }
    let forms = syntax::parse_prelude_forms_with(source, dialect.source_limits)
        .map_err(|d| tag_if_included(d, source_name, is_root))?;
    Ok(SingleDeclFrame {
        source_name: source_name.to_string(),
        is_root,
        forms: forms.into_iter(),
    })
}

#[cfg(feature = "include")]
fn collect_single_decl(
    dialect: &Dialect,
    root_name: &str,
    root_source: &str,
    allow_root_type_defs: bool,
    state: &mut SingleDeclState,
) -> Result<(), Diagnostic> {
    let mut frames = vec![open_single_decl_frame(
        dialect,
        root_name,
        root_source,
        true,
        state,
    )?];
    while let Some(frame) = frames.last_mut() {
        let Some(form) = frame.forms.next() else {
            let done = frames.pop().expect("non-empty frame stack");
            state.active_set.remove(&done.source_name);
            continue;
        };
        let is_root = frame.is_root;
        let source_name = frame.source_name.as_str();
        if let Some(inc_res) = form.include_target() {
            if !state.body_forms.is_empty() {
                return Err(tag_if_included(
                    Diagnostic::new(
                        "a declaration is exactly one form; this starts a second one",
                        form.pos,
                    ),
                    source_name,
                    is_root,
                ));
            }
            let target = inc_res.map_err(|d| tag_if_included(d, source_name, is_root))?;
            let Some(loader) = &dialect.loader else {
                return Err(tag_if_included(
                    Diagnostic::new(
                        format!(
                            "cannot include `{target}`: no include loader configured on Dialect"
                        ),
                        form.pos,
                    ),
                    source_name,
                    is_root,
                ));
            };
            if state.active_set.contains(target.as_ref()) {
                return Err(tag_if_included(
                    Diagnostic::new(
                        format!("include cycle detected involving `{target}`"),
                        form.pos,
                    ),
                    source_name,
                    is_root,
                ));
            }
            if state.included.insert(target.to_string()) {
                let loaded = loader(&target).map_err(|e| {
                    tag_if_included(
                        Diagnostic::new(format!("failed to include `{target}`: {e}"), form.pos),
                        source_name,
                        is_root,
                    )
                })?;
                let child = open_single_decl_frame(dialect, &target, &loaded, false, state)?;
                state.active_set.insert(target.to_string());
                frames.push(child);
            }
            continue;
        }
        if form.is_defsyntax() {
            {
                if dialect.forbid_user_macros {
                    return Err(tag_if_included(
                        Diagnostic::new("defsyntax is not allowed in declarations", form.pos)
                            .with_kind(crate::diag::DiagnosticKind::Macro),
                        source_name,
                        is_root,
                    ));
                }
                if !state.body_forms.is_empty() {
                    return Err(tag_if_included(
                        Diagnostic::new(
                            "a declaration is exactly one form; this starts a second one",
                            form.pos,
                        ),
                        source_name,
                        is_root,
                    ));
                }
                let diag_src = (!is_root).then(|| source_name.to_string());
                state
                    .macro_defs
                    .push((source_name.to_string(), diag_src, form));
                continue;
            }
        }
        if (!is_root || allow_root_type_defs) && (form.is_deftype() || form.is_defdata()) {
            if is_root && !state.body_forms.is_empty() {
                return Err(Diagnostic::new(
                    "a declaration is exactly one form; this starts a second one",
                    form.pos,
                ));
            }
            state.type_defs.push((source_name.to_string(), form));
            continue;
        }
        if is_root {
            state.body_forms.push(form);
        } else {
            return Err(Diagnostic::new(
                "included source without `modules` feature may only contain `include`, `deftype`, `defdata`, and `defsyntax`",
                form.pos,
            )
            .with_source(source_name));
        }
    }
    Ok(())
}

/// A compiled module of named functions declared with [`declare_module`].
///
/// Only functions whose parameter and return types are boundary types are
/// exposed to the host through [`Module::get`] and [`Module::functions`];
/// non-boundary functions remain module-private helpers.
#[cfg(feature = "modules")]
#[derive(Debug)]
pub struct Module {
    name: String,
    public_fns: BTreeMap<String, CompiledFn>,
}

#[cfg(feature = "modules")]
impl Module {
    /// Returns the module's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Looks up a public boundary-typed function by name.
    pub fn get(&self, name: &str) -> Option<&CompiledFn> {
        self.public_fns.get(name)
    }

    /// Returns all public boundary-typed functions in the module.
    pub fn functions(&self) -> &BTreeMap<String, CompiledFn> {
        &self.public_fns
    }

    /// Consumes the module and returns its public boundary-typed functions.
    pub fn into_functions(self) -> BTreeMap<String, CompiledFn> {
        self.public_fns
    }
}

#[cfg(feature = "modules")]
struct RawForm {
    source_name: String,
    pre_named: Option<Arc<str>>,
    pre_expanded: bool,
    form: Syntax,
}

#[cfg(feature = "modules")]
struct CollectState {
    #[cfg(feature = "include")]
    included: BTreeSet<String>,
    #[cfg(feature = "include")]
    active_set: BTreeSet<String>,
    total_bytes: usize,
    max_total_bytes: usize,
    macro_defs: Vec<(String, Syntax)>,
    type_defs: Vec<(String, Syntax)>,
    sig_defs: Vec<(String, Syntax)>,
    raw_forms: Vec<RawForm>,
}

#[cfg(feature = "modules")]
impl CollectState {
    fn new(max_total_bytes: usize) -> Self {
        Self {
            #[cfg(feature = "include")]
            included: BTreeSet::new(),
            #[cfg(feature = "include")]
            active_set: BTreeSet::new(),
            total_bytes: 0,
            max_total_bytes,
            macro_defs: Vec::new(),
            type_defs: Vec::new(),
            sig_defs: Vec::new(),
            raw_forms: Vec::new(),
        }
    }
}

#[cfg(feature = "modules")]
struct SourceFrame {
    source_name: String,
    forms: std::vec::IntoIter<Syntax>,
}

/// Declares and type-checks a multi-function module source against `dialect`.
///
/// Top-level forms include `(def name (fn ...))`, `(deftype Name TypeExpr)`
/// structural type aliases, `(defdata Name Variant...)` nominal tagged unions
/// and newtypes, and optional `(defsyntax ...)` / `(include ...)` forms.
/// Function parameters and returns accept full compound `^` type annotations
/// (scalars, `(option T)`, `(list T)`, `(map K V)`, `(set K)`, `[T1 T2]`,
/// `(pipe T)`, `{:k T}`, parameter-position `(open {:k T})`, return-position
/// `deftype` aliases, and `defdata` enum names).
///
/// When the `macros` feature is enabled, top-level macros (such as `defn` from
/// `STANDARD_PRELUDE`, supporting plain `[params]` and any `^` return
/// annotation) are expanded to `(def ...)` forms before module headers are
/// parsed.
///
/// ```
/// use klisp::{declare_module, BoundaryType, Dialect, Limits, Value, DEFAULT_FUEL};
/// use std::collections::BTreeMap;
/// use std::sync::Arc;
///
/// let module = declare_module(
///     &Dialect::new(),
///     "events",
///     r#"(deftype User {:email text :tags (list text)})
///        (deftype EmailEvent (open {:email text}))
///        (defdata Event Pending (Signup {:email text}))
///        (def format_email (fn ^text [^EmailEvent ev] (str "mailto:" (:email ev))))
///        (def make_user (fn ^User [email] {:email email :tags (cons "new" [])}))
///        (def welcome (fn ^text [email] (format_email (make_user email))))
///        (def describe_event (fn ^text [^Event ev]
///          (match ev
///            Event/Pending "waiting"
///            (Event/Signup {:email e}) (str "signup:" e))))"#,
/// )
/// .expect("valid module");
///
/// assert_eq!(
///     module.get("format_email").unwrap().signature().to_string(),
///     "({:email text, ...}) -> text"
/// );
/// assert_eq!(
///     module.get("describe_event").unwrap().signature().to_string(),
///     "(Event) -> text"
/// );
/// assert_eq!(
///     module.get("describe_event").unwrap().signature().params,
///     vec![BoundaryType::enum_type(
///         "Event",
///         BTreeMap::from([
///             ("Pending".to_string(), None),
///             (
///                 "Signup".to_string(),
///                 Some(BoundaryType::record(BTreeMap::from([(
///                     "email".to_string(),
///                     BoundaryType::Text,
///                 )]))),
///             ),
///         ]),
///     )]
/// );
///
/// let out = module
///     .get("welcome")
///     .unwrap()
///     .call(&[Value::text("ada@example.test")], &Limits::unbounded(DEFAULT_FUEL));
/// assert_eq!(out.result.unwrap(), Value::text("mailto:ada@example.test"));
///
/// let signup = Value::variant(
///     "Event",
///     "Signup",
///     Some(Value::record(BTreeMap::from([(
///         Arc::from("email"),
///         Value::text("ada@example.test"),
///     )]))),
/// );
/// let desc = module
///     .get("describe_event")
///     .unwrap()
///     .call(&[signup], &Limits::unbounded(DEFAULT_FUEL));
/// assert_eq!(desc.result.unwrap(), Value::text("signup:ada@example.test"));
/// ```
#[cfg(feature = "modules")]
pub fn declare_module(dialect: &Dialect, name: &str, source: &str) -> Result<Module, Diagnostic> {
    let mut state = CollectState::new(dialect.source_limits.max_bytes);
    #[cfg(feature = "include")]
    state.active_set.insert(name.to_string());
    collect_source(dialect, name, source, &mut state)?;
    compile_collected(dialect, name, state, None)
}

#[cfg(feature = "modules")]
pub(crate) fn recompile_expanded_module(
    dialect: &Dialect,
    target_name: &str,
    artifact_name: Option<&str>,
    source: &str,
    externs: &[(String, crate::Signature)],
) -> Result<CompiledFn, Diagnostic> {
    let mut state = CollectState::new(dialect.source_limits.max_bytes);
    #[cfg(feature = "include")]
    state.active_set.insert(target_name.to_string());
    collect_source(dialect, target_name, source, &mut state)?;
    let lookup_name = artifact_name.unwrap_or(target_name);
    let mut module = compile_collected_with_externs(
        dialect,
        target_name,
        state,
        Some(lookup_name),
        externs.to_vec(),
    )?;
    let mut compiled = module
        .public_fns
        .remove(target_name)
        .or_else(|| artifact_name.and_then(|orig| module.public_fns.remove(orig)))
        .ok_or_else(|| {
            Diagnostic::unplaced(format!(
                "recompiled expanded module does not export `{target_name}`"
            ))
        })?;
    if compiled.program.name.as_ref() != target_name {
        compiled.program.name = Arc::from(target_name);
    }
    Ok(compiled)
}

/// Declares and type-checks a single target function `name` against `dialect`
/// alongside named in-memory helper functions without synthetic `(def ...)`
/// wrapping.
///
/// Both `source` and each `(helper_name, helper_source)` use the single-function
/// declaration shape (a function or role form plus optional `include`, `deftype`,
/// `defdata`, and `defsyntax` forms when enabled) and are parsed in their own
/// 1-based `(line, col)` coordinate frame. Helpers may be supplied in arbitrary
/// order, may call each other or `name` recursively, and may be polymorphic; the
/// target `name` must infer a valid host [`crate::Signature`].
///
/// Compile-time [`Diagnostic`]s carry [`Diagnostic::source`] set to `name`, the
/// offending `helper_name`, or an `include` target, and runtime
/// [`crate::CallError::Body`] errors report the same source attribution.
///
/// ```
/// use klisp::{declare_with_helpers, Dialect, Limits, Value, DEFAULT_FUEL};
///
/// let compiled = declare_with_helpers(
///     &Dialect::new(),
///     "welcome",
///     "(fn ^int [^int n] (id (add_one (double n))))",
///     [
///         ("add_one", "(fn [x] (+ (id x) 1))"),
///         ("double", "(fn [x] (* x 2))"),
///         ("id", "(fn [x] x)"),
///     ],
/// )
/// .expect("valid target and helpers");
///
/// assert_eq!(compiled.signature().to_string(), "(int) -> int");
/// let out = compiled.call(&[Value::Int(20)], &Limits::unbounded(DEFAULT_FUEL));
/// assert_eq!(out.result.unwrap(), Value::Int(41));
/// ```
#[cfg(feature = "modules")]
pub fn declare_with_helpers<'a, I>(
    dialect: &Dialect,
    name: &str,
    source: &str,
    helpers: I,
) -> Result<CompiledFn, Diagnostic>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let (compiled, ()) = compile_single_target(
        dialect,
        name,
        source,
        dialect.source_limits.max_bytes,
        |state, _| {
            for (helper_name, helper_source) in helpers {
                collect_named_single_source(dialect, helper_name, helper_source, state)?;
            }
            Ok(())
        },
    )?;
    Ok(compiled)
}

#[cfg(feature = "modules")]
fn compile_single_target<T, F>(
    dialect: &Dialect,
    name: &str,
    source: &str,
    max_total_bytes: usize,
    collect_helpers: F,
) -> Result<(CompiledFn, T), Diagnostic>
where
    F: FnOnce(&mut CollectState, usize) -> Result<T, Diagnostic>,
{
    let mut state = CollectState::new(max_total_bytes);
    collect_named_single_source(dialect, name, source, &mut state)?;
    let target_form_idx = state.raw_forms.len() - 1;
    let extra = collect_helpers(&mut state, target_form_idx)?;
    let mut module = compile_collected(dialect, name, state, Some(name))?;
    let compiled = module
        .public_fns
        .remove(name)
        .expect("required target export");
    Ok((compiled, extra))
}

/// Configuration for on-demand transitive helper resolution in
/// [`declare_with_resolver`].
#[cfg(feature = "modules")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolverOptions {
    allow_cycles: bool,
    max_total_bytes: usize,
    max_helpers: usize,
}

#[cfg(feature = "modules")]
impl Default for ResolverOptions {
    fn default() -> Self {
        Self {
            allow_cycles: true,
            max_total_bytes: 16 * crate::DEFAULT_MAX_SOURCE_BYTES,
            max_helpers: 256,
        }
    }
}

#[cfg(feature = "modules")]
impl ResolverOptions {
    /// Creates options with the default closure policy (`allow_cycles = true`,
    /// `max_total_bytes = 16 * DEFAULT_MAX_SOURCE_BYTES`, `max_helpers = 256`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures whether mutual recursion cycles between helpers are permitted.
    pub fn with_allow_cycles(mut self, allow: bool) -> Self {
        self.allow_cycles = allow;
        self
    }

    /// Sets the maximum combined source byte length across the target function,
    /// resolved helpers, and any included sources.
    pub fn with_max_total_bytes(mut self, max_total_bytes: usize) -> Self {
        self.max_total_bytes = max_total_bytes;
        self
    }

    /// Sets the maximum number of helpers resolved for a single declaration.
    pub fn with_max_helpers(mut self, max_helpers: usize) -> Self {
        self.max_helpers = max_helpers;
        self
    }

    /// Returns whether helper dependency cycles are permitted.
    pub fn allow_cycles(&self) -> bool {
        self.allow_cycles
    }

    /// Returns the maximum combined source byte length for the closure.
    pub fn max_total_bytes(&self) -> usize {
        self.max_total_bytes
    }

    /// Returns the maximum number of resolved helpers allowed.
    pub fn max_helpers(&self) -> usize {
        self.max_helpers
    }
}

/// Result of [`declare_with_resolver`], bundling the compiled target function
/// with its resolved helper dependency sets.
///
/// Both `direct_deps` and `transitive_deps` are sorted deterministically.
/// `transitive_deps` contains every helper name resolved in the closure,
/// including all entries of `direct_deps`.
#[cfg(feature = "modules")]
#[derive(Debug)]
pub struct ResolvedFn {
    /// The compiled target function.
    pub compiled: CompiledFn,
    /// Sorted helper names directly referenced by the target function.
    pub direct_deps: Vec<String>,
    /// Sorted helper names resolved across the full transitive closure
    /// (including `direct_deps`).
    pub transitive_deps: Vec<String>,
}

#[cfg(feature = "modules")]
struct ResolveWorkItem {
    owner: Option<String>,
    form_idx: usize,
}

/// Declares and type-checks a single target function `name` against `dialect`,
/// resolving referenced helper functions on demand through `resolver`.
///
/// Each free symbol not bound locally, by a builtin, by a registered command or
/// pipe source, or by `name` itself is queried in `resolver` at most once.
/// Returning `Ok(None)` caches the miss (leaving the symbol unbound so type
/// checking reports `unknown symbol`); returning `Ok(Some(helper_source))` adds
/// the helper to the compilation unit and continues resolving its free symbols;
/// returning `Err(msg)` aborts with a [`Diagnostic`] whose [`Diagnostic::source`]
/// is `None` when referenced by `name` or `Some(helper_name)` when referenced by
/// a helper.
///
/// Individual source units are bounded by `dialect.source_limits().max_bytes`,
/// while the combined closure is bounded by `options.max_total_bytes()` and
/// `options.max_helpers()`. When `options.allow_cycles()` is `false`, any
/// multi-function dependency cycle (`a -> b -> a`) is rejected with a
/// `cyclic function dependency: ...` diagnostic while self-recursion remains
/// allowed.
#[cfg(feature = "modules")]
pub fn declare_with_resolver<F>(
    dialect: &Dialect,
    options: &ResolverOptions,
    name: &str,
    source: &str,
    resolver: F,
) -> Result<ResolvedFn, Diagnostic>
where
    F: FnMut(&str) -> Result<Option<String>, String>,
{
    let (compiled, (direct_deps, transitive_deps)) = compile_single_target(
        dialect,
        name,
        source,
        options.max_total_bytes,
        |state, target_form_idx| {
            resolve_helper_closure(dialect, options, name, target_form_idx, state, resolver)
        },
    )?;
    Ok(ResolvedFn {
        compiled,
        direct_deps,
        transitive_deps,
    })
}

/// Declares and type-checks a single target function `name` against `dialect`,
/// resolving referenced external functions on demand to their [`crate::Signature`]
/// without requiring their source code.
///
/// Each free symbol not bound locally, by a builtin, by a registered command,
/// pipe source, or pure host function, by a prelude macro, by an included `def`,
/// or by `name` itself is queried in `resolver` at most once in deterministic
/// sorted order. Returning `Ok(None)` leaves the symbol unbound (producing the
/// standard `unknown symbol` type error); returning `Err(msg)` aborts with a
/// [`Diagnostic`] of kind [`crate::DiagnosticKind::Resolver`]; returning
/// `Ok(Some(sig))` records `(sym, sig)` on the returned [`CompiledFn::externs`]
/// and compiles references to `sym` as `Op::LoadExtern`.
///
/// If no extern symbols are referenced, [`CompiledFn::externs`] is empty and
/// [`CompiledFn::is_linked`] is `true` so the returned function is immediately
/// callable.
#[cfg(feature = "modules")]
pub fn declare_with_externs<F>(
    dialect: &Dialect,
    name: &str,
    source: &str,
    mut resolver: F,
) -> Result<CompiledFn, Diagnostic>
where
    F: FnMut(&str) -> Result<Option<crate::Signature>, String>,
{
    let mut state = CollectState::new(dialect.source_limits.max_bytes);
    collect_named_single_source(dialect, name, source, &mut state)?;
    let target_form_idx = state.raw_forms.len() - 1;
    let mut free = {
        let mut budget = crate::budget::CompileBudgetGuard::new(dialect.compile_budget_ref());
        expand_and_collect_free_symbols(dialect, &mut state, target_form_idx, name, &mut budget)?
    };
    for rf in &state.raw_forms {
        if let Some(ref pre) = rf.pre_named {
            free.remove(pre.as_ref());
        } else if let syntax::SyntaxKind::List(items) = &rf.form.kind {
            if let (Some(syntax::SyntaxKind::Symbol(head)), Some(syntax::SyntaxKind::Symbol(sym))) = (
                items.first().map(|n| &n.kind),
                items.get(1).map(|n| &n.kind),
            ) {
                if head.as_ref() == "def" {
                    free.remove(sym.as_ref());
                }
            }
        }
    }
    let mut externs = Vec::new();
    for sym in free {
        match resolver(&sym) {
            Ok(None) => {}
            Err(msg) => {
                return Err(Diagnostic::unplaced(format!(
                    "failed to resolve extern `{sym}`: {msg}"
                ))
                .with_kind(crate::diag::DiagnosticKind::Resolver));
            }
            Ok(Some(sig)) => {
                externs.push((sym, sig));
            }
        }
    }
    let mut module = compile_collected_with_externs(dialect, name, state, Some(name), externs)?;
    let compiled = module
        .public_fns
        .remove(name)
        .expect("required target export");
    Ok(compiled)
}

#[cfg(feature = "modules")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitState {
    Visiting,
    Done,
}

#[cfg(feature = "modules")]
fn resolve_helper_closure<F>(
    dialect: &Dialect,
    options: &ResolverOptions,
    name: &str,
    target_form_idx: usize,
    state: &mut CollectState,
    mut resolver: F,
) -> Result<(Vec<String>, Vec<String>), Diagnostic>
where
    F: FnMut(&str) -> Result<Option<String>, String>,
{
    let mut resolved: BTreeSet<String> = BTreeSet::new();
    let mut misses: BTreeSet<String> = BTreeSet::new();
    let mut target_free: BTreeSet<String> = BTreeSet::new();
    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut worklist: VecDeque<ResolveWorkItem> = VecDeque::new();
    worklist.push_back(ResolveWorkItem {
        owner: None,
        form_idx: target_form_idx,
    });

    {
        let mut budget = crate::budget::CompileBudgetGuard::new(dialect.compile_budget_ref());
        while let Some(item) = worklist.pop_front() {
            let self_name = item.owner.as_deref().unwrap_or(name);
            let free = expand_and_collect_free_symbols(
                dialect,
                state,
                item.form_idx,
                self_name,
                &mut budget,
            )?;
            if item.owner.is_none() {
                target_free = free.clone();
            }
            let mut node_deps: Vec<String> = Vec::new();
            for sym in free {
                if sym == name || resolved.contains(&sym) {
                    if !options.allow_cycles {
                        node_deps.push(sym);
                    }
                    continue;
                }
                if misses.contains(&sym) {
                    continue;
                }
                match resolver(&sym) {
                    Ok(None) => {
                        misses.insert(sym);
                    }
                    Err(msg) => {
                        let mut d = Diagnostic::unplaced(format!(
                            "failed to resolve helper `{sym}`: {msg}"
                        ))
                        .with_kind(crate::diag::DiagnosticKind::Resolver);
                        if let Some(src) = &item.owner {
                            d = d.with_source(src.as_str());
                        }
                        return Err(d);
                    }
                    Ok(Some(helper_source)) => {
                        if resolved.len() >= options.max_helpers {
                            return Err(Diagnostic::unplaced(format!(
                                "resolved helper count exceeds maximum of {}",
                                options.max_helpers
                            ))
                            .with_kind(crate::diag::DiagnosticKind::Limit)
                            .with_source(sym.as_str()));
                        }
                        collect_named_single_source(dialect, &sym, &helper_source, state)?;
                        let helper_form_idx = state.raw_forms.len() - 1;
                        resolved.insert(sym.clone());
                        if !options.allow_cycles {
                            node_deps.push(sym.clone());
                        }
                        worklist.push_back(ResolveWorkItem {
                            owner: Some(sym),
                            form_idx: helper_form_idx,
                        });
                    }
                }
            }
            if !options.allow_cycles {
                edges.insert(self_name.to_string(), node_deps);
            }
        }
    }

    if !options.allow_cycles {
        if let Some(cycle) = find_dependency_cycle(name, &edges) {
            let mut d = Diagnostic::unplaced(format!(
                "cyclic function dependency: {}",
                cycle.join(" -> ")
            ))
            .with_kind(crate::diag::DiagnosticKind::Resolver);
            if cycle[0] != name {
                d = d.with_source(cycle[0].as_str());
            }
            return Err(d);
        }
    }

    let direct_deps = target_free
        .into_iter()
        .filter(|sym| resolved.contains(sym))
        .collect();
    let transitive_deps = resolved.into_iter().collect();
    Ok((direct_deps, transitive_deps))
}

#[cfg(feature = "modules")]
fn find_dependency_cycle(root: &str, deps: &BTreeMap<String, Vec<String>>) -> Option<Vec<String>> {
    let mut state: BTreeMap<&str, VisitState> = BTreeMap::new();
    let mut path: Vec<&str> = Vec::new();
    let mut stack: Vec<(&str, usize)> = Vec::new();

    state.insert(root, VisitState::Visiting);
    path.push(root);
    stack.push((root, 0));

    while let Some((node, idx)) = stack.last_mut() {
        let children = deps.get(*node).map(Vec::as_slice).unwrap_or(&[]);
        if *idx < children.len() {
            let next = children[*idx].as_str();
            *idx += 1;
            match state.get(next).copied() {
                None => {
                    state.insert(next, VisitState::Visiting);
                    path.push(next);
                    stack.push((next, 0));
                }
                Some(VisitState::Visiting) => {
                    let start = path.iter().position(|&n| n == next).unwrap_or(0);
                    let mut cycle: Vec<String> =
                        path[start..].iter().map(|s| (*s).to_string()).collect();
                    cycle.push(next.to_string());
                    return Some(cycle);
                }
                Some(VisitState::Done) => {}
            }
        } else {
            let (done_node, _) = stack.pop().expect("non-empty DFS stack");
            path.pop();
            state.insert(done_node, VisitState::Done);
        }
    }
    None
}

#[cfg(feature = "modules")]
fn expand_and_collect_free_symbols(
    dialect: &Dialect,
    state: &mut CollectState,
    form_idx: usize,
    self_name: &str,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Result<BTreeSet<String>, Diagnostic> {
    let source_name = state.raw_forms[form_idx].source_name.clone();
    let raw_form = std::mem::replace(
        &mut state.raw_forms[form_idx].form,
        Syntax::new(syntax::SyntaxKind::Nil, crate::ast::Pos::default()),
    );
    let expanded = crate::macros::expand_reserving(
        dialect.prelude_macros()?,
        state
            .macro_defs
            .iter()
            .map(|(s, d)| (s.as_str(), Some(s.as_str()), d)),
        &dialect.reserved_names,
        raw_form,
        dialect.expansion_limits,
    )
    .map_err(|d| d.with_source_if_none(&source_name))?;
    state.raw_forms[form_idx].form = expanded;
    state.raw_forms[form_idx].pre_expanded = true;

    let aliases = lower::resolve_type_aliases_permissive_with_limit(
        &state.type_defs,
        dialect.type_limits.max_nodes,
        budget,
    )?;
    let mut free =
        lower::collect_free_symbols_with_budget(&state.raw_forms[form_idx].form, &aliases, budget)
            .map_err(|d| d.with_source_if_none(&source_name))?;
    for builtin in crate::builtin_names() {
        free.remove(builtin);
    }
    for cmd in dialect.commands.iter() {
        free.remove(cmd.name.as_str());
    }
    for src in dialect.pipe_sources.iter() {
        free.remove(src.name.as_str());
    }
    for pf in dialect.pure_fns.iter() {
        free.remove(pf.name.as_str());
    }
    for cmd in dialect.specialized_commands.iter() {
        free.remove(cmd.name.as_str());
    }
    free.remove(self_name);
    Ok(free)
}

#[cfg(feature = "modules")]
fn collect_named_single_source(
    dialect: &Dialect,
    source_name: &str,
    source: &str,
    state: &mut CollectState,
) -> Result<(), Diagnostic> {
    #[cfg(feature = "include")]
    state.active_set.insert(source_name.to_string());
    let res = collect_single_fn_body(dialect, source_name, source, state);
    #[cfg(feature = "include")]
    state.active_set.remove(source_name);
    res
}

#[cfg(feature = "modules")]
fn collect_single_fn_body(
    dialect: &Dialect,
    source_name: &str,
    source: &str,
    state: &mut CollectState,
) -> Result<(), Diagnostic> {
    lower::Reservation::new(&dialect.reserved_names, source_name)
        .check(source_name, crate::ast::Pos { line: 1, col: 1 })
        .map_err(|d| d.with_source_if_none(source_name))?;
    if source.len() > dialect.source_limits.max_bytes {
        return Err(Diagnostic::unplaced(format!(
            "source is larger than {} bytes",
            dialect.source_limits.max_bytes
        ))
        .with_source(source_name));
    }
    state.total_bytes = state.total_bytes.saturating_add(source.len());
    if state.total_bytes > state.max_total_bytes {
        return Err(Diagnostic::unplaced(format!(
            "total module source exceeds {} bytes",
            state.max_total_bytes
        ))
        .with_source(source_name));
    }
    let forms = syntax::parse_prelude_forms_with(source, dialect.source_limits)
        .map_err(|d| d.with_source_if_none(source_name))?;
    let mut body_form: Option<Syntax> = None;
    let mut saw_macro = false;
    let mut saw_include_or_type = false;
    for form in forms {
        if let Some(inc_res) = form.include_target() {
            if body_form.is_some() {
                return Err(Diagnostic::new(
                    "a declaration is exactly one form; this starts a second one",
                    form.pos,
                )
                .with_source(source_name));
            }
            let target = inc_res.map_err(|d| d.with_source_if_none(source_name))?;
            handle_include(dialect, &target, form.pos, state)
                .map_err(|d| d.with_source_if_none(source_name))?;
            saw_include_or_type = true;
            continue;
        }
        if form.is_defsyntax() {
            {
                if dialect.forbid_user_macros {
                    return Err(Diagnostic::new(
                        "defsyntax is not allowed in declarations",
                        form.pos,
                    )
                    .with_kind(crate::diag::DiagnosticKind::Macro)
                    .with_source(source_name));
                }
                if body_form.is_some() {
                    return Err(Diagnostic::new(
                        "a declaration is exactly one form; this starts a second one",
                        form.pos,
                    )
                    .with_source(source_name));
                }
                state.macro_defs.push((source_name.to_string(), form));
                saw_macro = true;
                continue;
            }
        }
        if form.is_deftype() || form.is_defdata() {
            if body_form.is_some() {
                return Err(Diagnostic::new(
                    "a declaration is exactly one form; this starts a second one",
                    form.pos,
                )
                .with_source(source_name));
            }
            state.type_defs.push((source_name.to_string(), form));
            saw_include_or_type = true;
            continue;
        }
        if dialect.forbid_user_macros {
            if let Some(pos) = form.contains_defsyntax() {
                return Err(
                    Diagnostic::new("defsyntax is not allowed in declarations", pos)
                        .with_kind(crate::diag::DiagnosticKind::Macro)
                        .with_source(source_name),
                );
            }
        }
        if body_form.is_some() {
            return Err(Diagnostic::new(
                "a declaration is exactly one form; this starts a second one",
                form.pos,
            )
            .with_source(source_name));
        }
        body_form = Some(form);
    }
    let Some(body) = body_form else {
        if saw_macro {
            return Err(Diagnostic::unplaced(
                "the declaration has no function form after defsyntax",
            )
            .with_source(source_name));
        }
        if saw_include_or_type {
            return Err(
                Diagnostic::unplaced("the declaration has no function form after include")
                    .with_source(source_name),
            );
        }
        return Err(Diagnostic::unplaced("the declaration is empty").with_source(source_name));
    };
    state.raw_forms.push(RawForm {
        source_name: source_name.to_string(),
        pre_named: Some(Arc::from(source_name)),
        pre_expanded: false,
        form: body,
    });
    Ok(())
}

#[cfg(feature = "modules")]
fn open_source_frame(
    dialect: &Dialect,
    source_name: &str,
    source: &str,
    state: &mut CollectState,
) -> Result<SourceFrame, Diagnostic> {
    if source.len() > dialect.source_limits.max_bytes {
        return Err(Diagnostic::unplaced(format!(
            "source is larger than {} bytes",
            dialect.source_limits.max_bytes
        ))
        .with_source(source_name));
    }
    state.total_bytes = state.total_bytes.saturating_add(source.len());
    if state.total_bytes > state.max_total_bytes {
        return Err(Diagnostic::unplaced(format!(
            "total module source exceeds {} bytes",
            state.max_total_bytes
        ))
        .with_source(source_name));
    }
    let forms = syntax::parse_prelude_forms_with(source, dialect.source_limits)
        .map_err(|d| d.with_source_if_none(source_name))?;
    Ok(SourceFrame {
        source_name: source_name.to_string(),
        forms: forms.into_iter(),
    })
}

#[cfg(feature = "modules")]
fn collect_source(
    dialect: &Dialect,
    source_name: &str,
    source: &str,
    state: &mut CollectState,
) -> Result<(), Diagnostic> {
    let initial = open_source_frame(dialect, source_name, source, state)?;
    collect_source_frames(dialect, initial, state)
}

#[cfg(feature = "modules")]
fn collect_source_frames(
    dialect: &Dialect,
    initial: SourceFrame,
    state: &mut CollectState,
) -> Result<(), Diagnostic> {
    let mut frames = vec![initial];
    while let Some(frame) = frames.last_mut() {
        let Some(form) = frame.forms.next() else {
            let _done = frames.pop().expect("non-empty frame stack");
            #[cfg(feature = "include")]
            state.active_set.remove(&_done.source_name);
            continue;
        };
        let source_name = frame.source_name.as_str();
        if let Some(inc_res) = form.include_target() {
            let target = inc_res.map_err(|d| d.with_source_if_none(source_name))?;
            if let Some(child) = open_include(dialect, &target, form.pos, state)
                .map_err(|d| d.with_source_if_none(source_name))?
            {
                frames.push(child);
            }
            continue;
        }
        if form.is_defsyntax() {
            {
                if dialect.forbid_user_macros {
                    return Err(Diagnostic::new(
                        "defsyntax is not allowed in declarations",
                        form.pos,
                    )
                    .with_kind(crate::diag::DiagnosticKind::Macro)
                    .with_source(source_name));
                }
                state.macro_defs.push((source_name.to_string(), form));
                continue;
            }
        }
        if form.is_deftype() || form.is_defdata() {
            state.type_defs.push((source_name.to_string(), form));
            continue;
        }
        if form.is_defsig() {
            state.sig_defs.push((source_name.to_string(), form));
            continue;
        }
        if dialect.forbid_user_macros {
            if let Some(pos) = form.contains_defsyntax() {
                return Err(
                    Diagnostic::new("defsyntax is not allowed in declarations", pos)
                        .with_kind(crate::diag::DiagnosticKind::Macro)
                        .with_source(source_name),
                );
            }
        }
        state.raw_forms.push(RawForm {
            source_name: source_name.to_string(),
            pre_named: None,
            pre_expanded: false,
            form,
        });
    }
    Ok(())
}

#[cfg(all(feature = "modules", feature = "include"))]
fn open_include(
    dialect: &Dialect,
    target: &str,
    pos: crate::ast::Pos,
    state: &mut CollectState,
) -> Result<Option<SourceFrame>, Diagnostic> {
    let Some(loader) = &dialect.loader else {
        return Err(Diagnostic::new(
            format!("cannot include `{target}`: no include loader configured on Dialect"),
            pos,
        ));
    };
    if state.active_set.contains(target) {
        return Err(Diagnostic::new(
            format!("include cycle detected involving `{target}`"),
            pos,
        ));
    }
    if !state.included.insert(target.to_string()) {
        return Ok(None);
    }
    let loaded = loader(target)
        .map_err(|e| Diagnostic::new(format!("failed to include `{target}`: {e}"), pos))?;
    let frame = open_source_frame(dialect, target, &loaded, state)?;
    state.active_set.insert(target.to_string());
    Ok(Some(frame))
}

#[cfg(all(feature = "modules", not(feature = "include")))]
fn open_include(
    _dialect: &Dialect,
    target: &str,
    pos: crate::ast::Pos,
    _state: &mut CollectState,
) -> Result<Option<SourceFrame>, Diagnostic> {
    Err(Diagnostic::new(
        format!("cannot include `{target}`: the `include` feature is not enabled"),
        pos,
    ))
}

#[cfg(feature = "modules")]
fn handle_include(
    dialect: &Dialect,
    target: &str,
    pos: crate::ast::Pos,
    state: &mut CollectState,
) -> Result<(), Diagnostic> {
    if let Some(frame) = open_include(dialect, target, pos, state)? {
        collect_source_frames(dialect, frame, state)?;
    }
    Ok(())
}

#[cfg(feature = "modules")]
fn is_def_form(node: &Syntax) -> bool {
    matches!(
        &node.kind,
        syntax::SyntaxKind::List(items)
            if matches!(
                items.first().map(|n| &n.kind),
                Some(syntax::SyntaxKind::Symbol(head)) if head.as_ref() == "def"
            )
    )
}

#[cfg(feature = "modules")]
fn expand_top_level_def(
    dialect: &Dialect,
    local_macros: &[(String, Syntax)],
    form: Syntax,
) -> Result<(Arc<str>, bool, Syntax), Diagnostic> {
    {
        if is_def_form(&form) {
            let (def_name, private, body) = lower::parse_def_header(&form)?;
            let expanded_body = crate::macros::expand_reserving(
                dialect.prelude_macros()?,
                local_macros
                    .iter()
                    .map(|(s, d)| (s.as_str(), Some(s.as_str()), d)),
                &dialect.reserved_names,
                body,
                dialect.expansion_limits,
            )?;
            Ok((def_name, private, expanded_body))
        } else {
            let expanded_form = crate::macros::expand_reserving(
                dialect.prelude_macros()?,
                local_macros
                    .iter()
                    .map(|(s, d)| (s.as_str(), Some(s.as_str()), d)),
                &dialect.reserved_names,
                form,
                dialect.expansion_limits,
            )?;
            lower::parse_def_header(&expanded_form)
        }
    }
}

#[cfg(feature = "modules")]
fn compile_collected(
    dialect: &Dialect,
    module_name: &str,
    state: CollectState,
    required_export: Option<&str>,
) -> Result<Module, Diagnostic> {
    compile_collected_with_externs(dialect, module_name, state, required_export, Vec::new())
}

#[cfg(feature = "modules")]
#[allow(unused_variables)]
fn compile_collected_with_externs(
    dialect: &Dialect,
    module_name: &str,
    state: CollectState,
    required_export: Option<&str>,
    externs: Vec<(String, crate::Signature)>,
) -> Result<Module, Diagnostic> {
    #[allow(unused_variables)]
    let CollectState {
        macro_defs,
        type_defs,
        sig_defs,
        raw_forms,
        ..
    } = state;
    dialect.validate_opaque_types()?;
    dialect.validate_io_capabilities()?;
    let mut budget = crate::budget::CompileBudgetGuard::new(dialect.compile_budget_ref());
    let reserved = &dialect.reserved_names;
    let type_aliases = lower::resolve_type_aliases_with_limit(
        &type_defs,
        reserved,
        dialect.opaque_types(),
        dialect.type_limits.max_nodes,
        &mut budget,
    )?;
    let mut expanded_header_forms: Vec<String> =
        Vec::with_capacity(type_defs.len() + sig_defs.len());
    for (_, tform) in &type_defs {
        expanded_header_forms.push(syntax::format_syntax(tform));
    }
    let mut ir = crate::ir::IrArena::new();
    let mut sig_map = BTreeMap::new();
    let mut sig_sources: BTreeMap<Arc<str>, String> = BTreeMap::new();
    for (src_name, sform) in sig_defs {
        expanded_header_forms.push(syntax::format_syntax(&sform));
        let sig = lower::parse_defsig_to_ir_with_budget(
            &sform,
            &mut ir,
            &type_aliases,
            lower::Reservation::new(reserved, &src_name),
            &mut budget,
        )
        .map_err(|d| d.with_source_if_none(&src_name))?;
        let sig_name = ir.str_arc(sig.name);
        if sig_map.contains_key(&sig_name) {
            return Err(
                Diagnostic::new(format!("duplicate `defsig` for `{sig_name}`"), sig.pos)
                    .with_source(src_name.as_str()),
            );
        }
        sig_sources.insert(Arc::clone(&sig_name), src_name);
        sig_map.insert(sig_name, sig);
    }
    let mut defined_owners: BTreeMap<Arc<str>, String> = BTreeMap::new();
    let local_macros: Vec<(String, Syntax)> = {
        let mut out = Vec::with_capacity(macro_defs.len());
        for (src_name, mform) in macro_defs {
            if let syntax::SyntaxKind::List(items) = &mform.kind {
                if let Some(syntax::SyntaxKind::Symbol(mname)) = items.get(1).map(|n| &n.kind) {
                    lower::Reservation::new(reserved, &src_name)
                        .check(mname, mform.pos)
                        .map_err(|d| d.with_source_if_none(&src_name))?;
                    if let Some(prev_src) =
                        defined_owners.insert(Arc::clone(mname), src_name.clone())
                    {
                        return Err(Diagnostic::new(
                            format!("`{mname}` is defined in both `{prev_src}` and `{src_name}`"),
                            mform.pos,
                        )
                        .with_source(src_name.as_str()));
                    }
                }
            }
            out.push((src_name, mform));
        }
        out
    };

    let mut lowered_defs = Vec::with_capacity(raw_forms.len());
    let mut def_sources = Vec::with_capacity(raw_forms.len());
    let mut def_privates = Vec::with_capacity(raw_forms.len());
    let mut expanded_texts = BTreeMap::new();
    let mut def_metas = BTreeMap::new();
    for raw in raw_forms {
        let written_at = raw.form.pos;
        let (def_name, def_private, expanded_body, reserve_pos) =
            if let Some(def_name) = raw.pre_named {
                let expanded_body = if raw.pre_expanded {
                    raw.form
                } else {
                    crate::macros::expand_reserving(
                        dialect.prelude_macros()?,
                        local_macros
                            .iter()
                            .map(|(s, d)| (s.as_str(), Some(s.as_str()), d)),
                        &dialect.reserved_names,
                        raw.form,
                        dialect.expansion_limits,
                    )
                    .map_err(|d| d.with_source_if_none(&raw.source_name))?
                };
                (
                    def_name,
                    false,
                    expanded_body,
                    crate::ast::Pos { line: 1, col: 1 },
                )
            } else {
                let (def_name, def_private, expanded_body) =
                    expand_top_level_def(dialect, &local_macros, raw.form)
                        .map_err(|d| d.with_source_if_none(&raw.source_name))?;
                (def_name, def_private, expanded_body, written_at)
            };
        let reservation = lower::Reservation::new(reserved, &raw.source_name);
        reservation
            .check(&def_name, reserve_pos)
            .map_err(|d| d.with_source_if_none(&raw.source_name))?;
        if let Some(prev_src) =
            defined_owners.insert(Arc::clone(&def_name), raw.source_name.clone())
        {
            return Err(Diagnostic::new(
                format!(
                    "`{def_name}` is defined in both `{prev_src}` and `{}`",
                    raw.source_name
                ),
                expanded_body.pos,
            )
            .with_source(raw.source_name.as_str()));
        }
        let (lam_id, meta) = lower::lower_form_into_ir_with_budget(
            &expanded_body,
            &type_aliases,
            reservation,
            &mut ir,
            &mut budget,
        )
        .map_err(|d| d.with_source_if_none(&raw.source_name))?;
        if let Some(sig) = sig_map.get(&def_name) {
            let sig_src = sig_sources
                .get(&def_name)
                .map_or(module_name, String::as_str);
            if def_private && sig_src != raw.source_name {
                return Err(Diagnostic::new(
                    format!(
                        "`defsig` for private `{def_name}` must be in `{}`",
                        raw.source_name
                    ),
                    sig.pos,
                )
                .with_source(sig_src));
            }
            let lam = ir.lambda(lam_id);
            if sig.params_len != lam.params_len {
                return Err(Diagnostic::new(
                    format!(
                        "`defsig` for `{def_name}` declares {} parameter(s), but `{def_name}` takes {}",
                        sig.params_len,
                        lam.params_len
                    ),
                    sig.pos,
                )
                .with_source(sig_src));
            }
            let has_param_hint = ir
                .param_slice(lam.params_start, lam.params_len)
                .iter()
                .any(|p| p.hint.is_some());
            if lam.ret_hint.is_some() || has_param_hint {
                return Err(Diagnostic::new(
                    format!("cannot mix `defsig` with inline `^` type hints on `{def_name}`"),
                    lam.pos,
                )
                .with_source(raw.source_name.as_str()));
            }
        }
        expanded_texts.insert(Arc::clone(&def_name), syntax::format_syntax(&expanded_body));
        def_metas.insert(Arc::clone(&def_name), meta);
        lowered_defs.push((def_name, lam_id));
        def_sources.push(Some(Arc::from(raw.source_name.as_str())));
        def_privates.push(def_private);
    }

    for (sig_name, sig) in &sig_map {
        if !lowered_defs.iter().any(|(name, _)| name == sig_name) {
            let sig_src = sig_sources
                .get(sig_name)
                .map_or(module_name, String::as_str);
            return Err(Diagnostic::new(
                format!("`defsig` for `{sig_name}` has no matching `def`"),
                sig.pos,
            )
            .with_source(sig_src));
        }
    }

    let empty_meta = BTreeMap::new();
    let resolved_target_contract = match required_export {
        Some(target_name) => {
            let target_meta = def_metas.get(target_name).unwrap_or(&empty_meta);
            let target_pos = lowered_defs
                .iter()
                .find(|(n, _)| n.as_ref() == target_name)
                .map(|(_, lam_id)| ir.lambda(*lam_id).pos)
                .unwrap_or(crate::Pos { line: 1, col: 1 });
            dialect
                .resolve_contract(target_meta, target_pos)?
                .map(|c| (target_name, c))
        }
        None => None,
    };
    let target_contract = resolved_target_contract
        .as_ref()
        .map(|(name, c)| (*name, c.as_ref()));
    let opaque_codec_names = dialect.validated_opaque_dyn_codec_names()?;
    let module_inferred = typer::check_module_defs_with_limits(
        &ir,
        &type_aliases,
        &lowered_defs,
        &def_sources,
        &def_privates,
        &sig_map,
        dialect.type_limits,
        &mut budget,
        &dialect.commands,
        &dialect.specialized_commands,
        &dialect.pipe_sources,
        &dialect.pure_fns,
        &externs,
        &dialect.io_capabilities,
        &opaque_codec_names,
        target_contract,
    )
    .map_err(|e| {
        let src = e
            .def_idx
            .and_then(|idx| def_sources.get(idx))
            .and_then(|s| s.as_deref())
            .unwrap_or(module_name);
        Diagnostic::new(e.msg, e.pos)
            .with_kind(e.kind)
            .with_source(src)
    })?;
    let inferred_map = module_inferred.defs;
    let used_specialized_commands = Arc::new(module_inferred.used_specialized_commands);
    let shared_dyn_schemas = Arc::new(module_inferred.dyn_schemas);
    let shared_opaque_codecs = Arc::new(module_inferred.used_opaque_codecs);
    let shared_opaque_codec_handlers =
        Arc::new(dialect.resolve_opaque_codec_handlers(&shared_opaque_codecs));

    let shared_chunks = Arc::new(crate::bytecode::ChunkSet::new(
        crate::bytecode::compile_functions_with_sources(
            &ir,
            &lowered_defs,
            &def_sources,
            &module_inferred.recover_pat_types,
            &module_inferred.effectful_lambdas,
            &module_inferred.expr_dyn_schemas,
            &dialect.commands,
            &used_specialized_commands,
            &dialect.pipe_sources,
            &dialect.pure_fns,
            &externs,
        )?,
    ));
    let shared_externs = Arc::new(externs);
    let module_expanded: Option<Arc<str>> =
        if expanded_header_forms.is_empty() && lowered_defs.len() == 1 {
            None
        } else {
            let mut parts = expanded_header_forms;
            for (idx, (def_name, _)) in lowered_defs.iter().enumerate() {
                let body = expanded_texts
                    .get(def_name)
                    .map(String::as_str)
                    .unwrap_or_default();
                if def_privates[idx] {
                    parts.push(format!("(def ^:private {def_name} {body})"));
                } else {
                    parts.push(format!("(def {def_name} {body})"));
                }
            }
            Some(Arc::from(parts.join("\n")))
        };
    let mut public_fns = BTreeMap::new();
    let mut copy_memo = vec![0usize; module_inferred.arena.node_count()];
    for (idx, (def_name, lam_id)) in lowered_defs.into_iter().enumerate() {
        if def_privates[idx] {
            continue;
        }
        let inf = inferred_map.get(&def_name).expect("inferred");
        match signature::from_arena_sig_with_memo(
            &module_inferred.arena,
            Some(&type_aliases),
            &inf.params,
            inf.ret,
            inf.effects,
            &ir,
            lam_id,
            dialect.type_limits.max_nodes,
            &mut copy_memo,
        ) {
            Ok(sig) => {
                let expanded = expanded_texts.remove(&def_name).unwrap_or_default();
                let meta = def_metas.remove(&def_name).unwrap_or_default();
                let program = Program {
                    name: Arc::clone(&def_name),
                    commands: dialect.commands.clone(),
                    specialized_commands: Arc::clone(&used_specialized_commands),
                    pipe_sources: dialect.pipe_sources.clone(),
                    host_pure_fns: dialect.pure_fns.clone(),
                    host_pure_handlers: dialect.pure_fn_handlers.clone(),
                    opaque_types: dialect.opaque_types.clone(),
                    dyn_schemas: Arc::clone(&shared_dyn_schemas),
                    opaque_codecs: Arc::clone(&shared_opaque_codecs),
                    opaque_codec_handlers: Arc::clone(&shared_opaque_codec_handlers),
                    externs: Arc::clone(&shared_externs),
                    chunks: Arc::clone(&shared_chunks),
                    chunks_digest: std::sync::atomic::AtomicI64::new(-1),
                    entry_chunk: u32::try_from(idx).unwrap_or(0),
                };
                public_fns.insert(
                    def_name.to_string(),
                    CompiledFn {
                        program,
                        signature: sig,
                        expanded,
                        artifact_expanded: module_expanded.clone(),
                        meta,
                        linked_from_externs: false,
                    },
                );
            }
            Err(signature::SigReject::BudgetExceeded(d)) => {
                let src = def_sources
                    .get(idx)
                    .and_then(|s| s.as_deref())
                    .unwrap_or(module_name);
                return Err(d.with_source_if_none(src));
            }
            Err(signature::SigReject::NonBoundary(d))
                if required_export == Some(def_name.as_ref()) =>
            {
                return Err(d.with_source_if_none(def_name.as_ref()));
            }
            Err(signature::SigReject::NonBoundary(_)) => {}
        }
    }

    Ok(Module {
        name: module_name.to_string(),
        public_fns,
    })
}
