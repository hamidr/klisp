#![doc = include_str!("../README.md")]

mod artifact;
mod ast;
mod budget;
mod builtins;
mod bytecode;
mod contract;
mod decode;
mod diag;
mod dyn_val;
mod edn_codec;
mod eval;
#[cfg(doctest)]
mod guide_doctests;
mod host_pure;
mod io;
mod ir;
mod journal;
#[cfg(feature = "modules")]
mod linker;
mod lower;
mod macros;
#[cfg(any(feature = "modules", feature = "include"))]
mod module;
mod signature;
mod stored_text;
mod syntax;
mod traverse;
mod typer;
mod types;
mod value;

#[cfg(test)]
mod anon_fn_tests;
#[cfg(test)]
mod as_pat_tests;
#[cfg(test)]
mod batch_call_tests;
#[cfg(test)]
mod builtin_tests;
#[cfg(test)]
mod call_tests;
#[cfg(test)]
mod compile_budget_tests;
#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod core_tests;
#[cfg(test)]
mod decode_tests;
#[cfg(test)]
mod dyn_val_tests;
#[cfg(test)]
mod effect_tests;
#[cfg(test)]
mod effects_tests;
#[cfg(test)]
mod extern_tests;
#[cfg(test)]
mod free_symbols_tests;
#[cfg(test)]
mod host_pure_tests;
#[cfg(test)]
mod io_capability_tests;
#[cfg(test)]
mod io_tests;
#[cfg(test)]
mod ir_tests;
#[cfg(test)]
mod lazy_tests;
#[cfg(test)]
mod lower_tests;
#[cfg(test)]
mod macro_tests;
#[cfg(test)]
mod match_guard_or_tests;
#[cfg(all(test, any(feature = "modules", feature = "include")))]
mod module_tests;
#[cfg(test)]
mod names_tests;
#[cfg(test)]
mod opaque_type_tests;
#[cfg(test)]
mod reserve_tests;
#[cfg(test)]
mod specialized_command_tests;
#[cfg(test)]
mod stored_text_tests;
#[cfg(test)]
mod syntax_meta_tests;
#[cfg(test)]
mod testkit;
#[cfg(test)]
mod type_arena_tests;
#[cfg(test)]
mod type_limits_tests;
#[cfg(test)]
mod typing_tests;
#[cfg(test)]
mod value_drop_tests;
#[cfg(test)]
mod value_eq_tests;
#[cfg(test)]
mod value_text_tests;
#[cfg(all(test, any(feature = "modules", feature = "include")))]
mod visibility_tests;
#[cfg(test)]
mod with_handler_tests;

pub use artifact::{
    artifact_expanded_text, artifact_expanded_text_with, artifact_fallback_info,
    artifact_fallback_info_with, recompile_artifact, recompile_artifact_with, ArtifactError,
    ArtifactFallbackInfo, ArtifactRecompileError,
};
pub use ast::Pos;
pub use budget::{
    Budget, BudgetExceeded, Limits, Unlimited, CANCEL_POLL_STEPS, DEFAULT_FUEL, DEFAULT_MAX_DEPTH,
    DEFAULT_MAX_PIPE_OPERATORS,
};
pub use contract::{
    ArityConstraint, EffectPolicy, FailPolicy, IoPolicy, ParamConstraint, PipePolicy,
    ReturnConstraint, SignatureContract,
};
pub use decode::HostDynCodec;
pub use diag::{Diagnostic, DiagnosticKind};
pub use dyn_val::{DynVal, JsonError};
pub use edn_codec::ValueTextError;
pub use host_pure::{HostCallContext, HostFuelExhausted, HostPureError, HostPureFn};
pub use imbl::{OrdMap, OrdSet};
pub use io::{
    ChainLimits, Command, CommandSig, CommandSpecializer, CommandType, IoCache, Journal,
    JournalEntry, LiteralArg, SpecializedCall, StepOutcome, StepResult, DEFAULT_MAX_STEPS,
};
pub use journal::JournalError;
#[cfg(feature = "modules")]
pub use linker::{LinkError, LinkedBundle, Linker};
pub use macros::{ExpansionLimits, DEFAULT_MAX_EXPANSION_DEPTH, DEFAULT_MAX_EXPANSION_NODES};
#[cfg(feature = "fs-loader")]
pub use module::read_confined_file;
#[cfg(feature = "modules")]
pub use module::{
    declare_module, declare_with_externs, declare_with_helpers, declare_with_resolver, Module,
    ResolvedFn, ResolverOptions,
};
pub use signature::{BoundaryType, Effects, KeyType, Signature};
pub use syntax::{
    format_syntax, inspect_form, parse_form, scan_balanced_form, FormInfo, SourceLimits, Syntax,
    SyntaxKind, DEFAULT_MAX_NESTING, DEFAULT_MAX_SOURCE_BYTES,
};
pub use types::{TypeLimits, DEFAULT_MAX_TYPE_NODES};
pub use value::{
    Func, FusableStage, Pipe, PipeHead, PipeStage, PipeTerminal, PipeVal, StagePrefixId,
};
pub use value::{
    Key, LazyVal, ListVal, OpaqueVal, RecordVal, Value, ValueFolder, VariantKey, VariantVal,
};

/// Opt-in predicate role macro (`pred`) expanding to `(fn ^bool [params] body)`.
pub const PRED_PRELUDE: &str = include_str!("../prelude/pred.klisp");

/// Opt-in body macros usable in any dialect with `macros` enabled:
///
/// - Threading: `->`, `->>`, `as->`
/// - Option threading and binding: `some->`, `some->>`, `if-let`, `when-let`
/// - Sequencing and effect-polymorphic control flow: `do`, `when`, `for`
/// - Failure ergonomics: `or-fail`, `try-opt`
///
/// Register it on a [`Dialect`] with [`Dialect::with_core_prelude`] or
/// [`Dialect::prelude`].
pub const CORE_PRELUDE: &str = include_str!("../prelude/core.klisp");

/// Opt-in module definition macro (`defn`) requiring the `modules` feature.
///
/// Register it on a [`Dialect`] with [`Dialect::with_module_prelude`] or
/// [`Dialect::prelude`].
#[cfg(feature = "modules")]
pub const MODULE_PRELUDE: &str = include_str!("../prelude/module.klisp");

/// Full standard prelude source combining `PRED_PRELUDE`, `CORE_PRELUDE`,
/// and `MODULE_PRELUDE`.
///
/// Prefer [`Dialect::with_standard_prelude`] (which registers only the slices
/// matching enabled Cargo features) or [`Dialect::with_core_prelude`] for pure
/// body macros without role or module macros.
pub const STANDARD_PRELUDE: &str = include_str!("../prelude/standard.klisp");

use eval::Program;
use std::sync::Arc;

#[cfg(feature = "include")]
type IncludeLoader = Arc<dyn Fn(&str) -> Result<String, String> + Send + Sync>;

type CompileBudget = Arc<dyn Budget + Send + Sync>;

type MetaContractResolver = Arc<
    dyn Fn(&std::collections::BTreeMap<String, Value>) -> Result<Option<SignatureContract>, String>
        + Send
        + Sync,
>;

/// Host-registered nominal bytes-backed opaque type specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpaqueTypeSpec {
    pub name: String,
    pub key: bool,
    pub ord: bool,
}

impl OpaqueTypeSpec {
    /// Creates an opaque type specification with `key: false` and `ord: false`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            key: false,
            ord: false,
        }
    }

    /// Opts this opaque type into (or out of) `map` keys and `set` elements.
    pub fn with_key(mut self, key: bool) -> Self {
        self.key = key;
        self
    }

    /// Opts this opaque type into (or out of) `<`, `>`, `<=`, `>=` ordering.
    pub fn with_ord(mut self, ord: bool) -> Self {
        self.ord = ord;
        self
    }

    /// Returns the registered nominal type name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns whether this opaque type is allowed as a `map` key or `set` element.
    pub fn is_key(&self) -> bool {
        self.key
    }

    /// Returns whether this opaque type supports ordering comparisons (`<`, `>`, `<=`, `>=`).
    pub fn is_ord(&self) -> bool {
        self.ord
    }
}

#[cfg(test)]
thread_local! {
    static OPAQUE_TYPE_VALIDATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn opaque_type_validations() -> u64 {
    OPAQUE_TYPE_VALIDATIONS.with(std::cell::Cell::get)
}

pub(crate) fn is_valid_opaque_type_name(name: &str) -> bool {
    if name.is_empty() || name.trim() != name || name.contains('^') {
        return false;
    }
    if let Some((ns, local)) = name.split_once('/') {
        if ns.is_empty() || local.is_empty() || local.contains('/') {
            return false;
        }
    }
    match syntax::parse_form(name, SourceLimits::default()) {
        Ok(form) => matches!(&form.kind, SyntaxKind::Symbol(sym) if sym.as_ref() == name),
        Err(_) => false,
    }
}

/// Host configuration passed to [`declare_with`].
///
/// Cloning a [`Dialect`] shares its compiled prelude cache across clones,
/// avoiding re-parsing registered preludes as long as [`Dialect::prelude`]
/// and [`Dialect::with_source_limits`] are not called on the clone. Call
/// [`Dialect::precompile_preludes`] once on a base dialect before cloning to
/// validate and warm the cache eagerly.
#[derive(Clone, Default)]
pub struct Dialect {
    pub(crate) source_limits: SourceLimits,
    pub(crate) type_limits: TypeLimits,
    pub(crate) compile_budget: Option<CompileBudget>,
    commands: Arc<Vec<CommandSig>>,
    pub(crate) specialized_commands: Arc<Vec<io::SpecializedCommand>>,
    pub(crate) pipe_sources: Arc<Vec<CommandSig>>,
    pub(crate) pure_fns: Arc<Vec<CommandSig>>,
    pub(crate) pure_fn_handlers: Arc<Vec<Arc<dyn HostPureFn>>>,
    pub(crate) opaque_types: Arc<Vec<OpaqueTypeSpec>>,
    pub(crate) opaque_dyn_codecs: Arc<Vec<(String, Arc<dyn HostDynCodec>)>>,
    opaque_validation_cache:
        Arc<std::sync::OnceLock<Result<Arc<std::collections::BTreeSet<String>>, Diagnostic>>>,
    pub(crate) io_capabilities: std::collections::BTreeSet<String>,
    io_cap_validation_cache: Arc<std::sync::OnceLock<Result<(), Diagnostic>>>,
    preludes: Vec<String>,
    compiled_preludes: macros::PreludeCache,
    expansion_limits: ExpansionLimits,
    pub(crate) forbid_user_macros: bool,
    #[cfg(feature = "include")]
    loader: Option<IncludeLoader>,
    pub(crate) reserved_names: std::collections::BTreeSet<String>,
    pub(crate) contract: Option<Arc<SignatureContract>>,
    pub(crate) meta_contract: Option<MetaContractResolver>,
}

impl std::fmt::Debug for Dialect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = f.debug_struct("Dialect");
        s.field("source_limits", &self.source_limits);
        s.field("type_limits", &self.type_limits);
        s.field("has_compile_budget", &self.compile_budget.is_some());
        s.field("commands", &self.commands);
        s.field("specialized_commands", &self.specialized_commands);
        s.field("pipe_sources", &self.pipe_sources);
        s.field("pure_fns", &self.pure_fns);
        s.field("opaque_types", &self.opaque_types);
        s.field("opaque_dyn_codecs_len", &self.opaque_dyn_codecs.len());
        s.field("io_capabilities", &self.io_capabilities);
        {
            s.field("preludes", &self.preludes);
            s.field("expansion_limits", &self.expansion_limits);
            s.field("forbid_user_macros", &self.forbid_user_macros);
        }
        #[cfg(feature = "include")]
        s.field("has_loader", &self.loader.is_some());
        s.field("reserved_names", &self.reserved_names);
        s.field("contract", &self.contract);
        s.field("has_meta_contract", &self.meta_contract.is_some());
        s.finish()
    }
}

/// Builder passed to [`Dialect::effect`] for registering operations grouped
/// under one host-defined IO capability label.
///
/// Each operation registered via [`EffectBuilder::op`] or
/// [`EffectBuilder::specialized_op`] keeps its direct registered command name
/// and automatically receives the effect's capability label in its `io_caps`
/// (preserving any additional capabilities already attached to the command).
#[derive(Debug)]
pub struct EffectBuilder {
    dialect: Dialect,
    effect_name: String,
}

impl EffectBuilder {
    /// Registers a host IO command belonging to this effect group.
    ///
    /// Automatically attaches the effect's capability label to `sig.io_caps`
    /// while preserving any extra capabilities already on `sig`.
    pub fn op(mut self, sig: CommandSig) -> Self {
        let sig = sig.with_io_capability(self.effect_name.clone());
        self.dialect = self.dialect.command(sig);
        self
    }

    /// Registers a literal-specialized host IO command belonging to this effect group.
    ///
    /// Wraps `resolver` so every resolved `Ok(sig)` automatically receives the
    /// effect's capability label in `sig.io_caps` while preserving any extra
    /// capabilities returned by `resolver`.
    pub fn specialized_op<F>(mut self, op_name: impl Into<String>, resolver: F) -> Self
    where
        F: Fn(&SpecializedCall<'_>) -> Result<CommandSig, String> + Send + Sync + 'static,
    {
        let effect_name = self.effect_name.clone();
        let mut caps = std::collections::BTreeSet::new();
        caps.insert(effect_name.clone());
        Arc::make_mut(&mut self.dialect.specialized_commands).push(io::SpecializedCommand {
            name: op_name.into(),
            resolver: Arc::new(move |call| {
                resolver(call).map(|sig| sig.with_io_capability(effect_name.clone()))
            }),
            effect_caps: Some(caps),
        });
        self
    }
}

impl Dialect {
    /// Creates an empty dialect with no registered commands or preludes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the maximum source byte length and nesting depth for declarations
    /// and for each registered prelude, where each open delimiter and each
    /// quote, tag or `#_` discard awaiting its form counts one level
    /// (delimiters inside strings, character literals, and comments do not).
    pub fn with_source_limits(mut self, limits: SourceLimits) -> Self {
        self.source_limits = limits;
        {
            self.compiled_preludes = macros::PreludeCache::default();
        }
        self
    }

    /// Returns the active source byte length and nesting bounds (open delimiters
    /// plus quotes, tags and discards awaiting their form).
    pub fn source_limits(&self) -> SourceLimits {
        self.source_limits
    }

    /// Sets the type-arena node budget and signature copy-out node limit for
    /// declarations and modules.
    pub fn with_type_limits(mut self, limits: TypeLimits) -> Self {
        self.type_limits = limits;
        self
    }

    /// Returns the active type-arena and signature copy-out node budget.
    pub fn type_limits(&self) -> TypeLimits {
        self.type_limits
    }

    /// Sets a host memory [`Budget`] to charge for compiler arena allocations
    /// during declarations and module compilation.
    ///
    /// [`Budget::charge`] and [`Budget::release`] run synchronously on the
    /// calling thread, and all charged arena bytes are released before the
    /// declaration call returns (both on success and on error). When unset,
    /// compilation incurs no budget-accounting overhead.
    pub fn with_compile_budget(mut self, budget: Arc<dyn Budget + Send + Sync>) -> Self {
        self.compile_budget = Some(budget);
        self
    }

    /// Returns the active compile-time arena memory [`Budget`], if any.
    pub fn compile_budget(&self) -> Option<&Arc<dyn Budget + Send + Sync>> {
        self.compile_budget.as_ref()
    }

    /// Attaches a host [`SignatureContract`] to enforce on declared target functions.
    pub fn with_contract(mut self, contract: SignatureContract) -> Self {
        self.contract = Some(Arc::new(contract));
        self
    }

    /// Returns the active [`SignatureContract`], if any.
    pub fn contract(&self) -> Option<&SignatureContract> {
        self.contract.as_deref()
    }

    /// Selects a [`SignatureContract`] after macro expansion using the
    /// function's collected `syntax/meta` map.
    ///
    /// Returning `Ok(Some(contract))` overrides any static contract attached
    /// via [`Dialect::with_contract`] for that declaration; returning
    /// `Ok(None)` falls back to the static contract (if set); returning
    /// `Err(msg)` fails declaration with [`DiagnosticKind::Contract`].
    pub fn with_meta_contract<F>(mut self, resolver: F) -> Self
    where
        F: Fn(
                &std::collections::BTreeMap<String, Value>,
            ) -> Result<Option<SignatureContract>, String>
            + Send
            + Sync
            + 'static,
    {
        self.meta_contract = Some(Arc::new(resolver));
        self
    }

    pub(crate) fn resolve_contract(
        &self,
        meta: &std::collections::BTreeMap<String, Value>,
        pos: Pos,
    ) -> Result<Option<std::borrow::Cow<'_, SignatureContract>>, Diagnostic> {
        if let Some(resolver) = &self.meta_contract {
            match resolver(meta) {
                Ok(Some(contract)) => return Ok(Some(std::borrow::Cow::Owned(contract))),
                Ok(None) => {}
                Err(msg) => {
                    return Err(Diagnostic::new(msg, pos).with_kind(DiagnosticKind::Contract));
                }
            }
        }
        Ok(self.contract.as_deref().map(std::borrow::Cow::Borrowed))
    }

    pub(crate) fn compile_budget_ref(&self) -> Option<&dyn Budget> {
        self.compile_budget.as_deref().map(|b| b as &dyn Budget)
    }

    /// Registers a host IO command with its typed signature.
    ///
    /// Signatures are validated at compile/declare time: [`CommandType::OpenRecord`]
    /// (including [`CommandType::any_record`]) and [`CommandType::Any`] are
    /// allowed in parameter positions and rejected in return position.
    pub fn command(mut self, sig: CommandSig) -> Self {
        Arc::make_mut(&mut self.commands).push(sig);
        self
    }

    /// Returns the registered host IO commands.
    pub fn commands(&self) -> &[CommandSig] {
        &self.commands
    }

    /// Registers a host IO command whose signature is resolved per call site
    /// from its compile-time literal arguments during typechecking.
    pub fn specialized_command<F>(mut self, name: impl Into<String>, resolver: F) -> Self
    where
        F: Fn(&SpecializedCall<'_>) -> Result<CommandSig, String> + Send + Sync + 'static,
    {
        Arc::make_mut(&mut self.specialized_commands).push(io::SpecializedCommand {
            name: name.into(),
            resolver: Arc::new(resolver),
            effect_caps: None,
        });
        self
    }

    /// Returns the names of registered literal-specialized host IO commands.
    pub fn specialized_command_names(&self) -> impl Iterator<Item = &str> {
        self.specialized_commands.iter().map(|c| c.name.as_str())
    }

    /// Registers a host stream source with its parameter types and stream element type.
    ///
    /// Signatures are validated at compile/declare time: [`CommandType::OpenRecord`]
    /// and [`CommandType::Any`] are allowed in parameter positions and rejected
    /// in the stream element return type.
    pub fn pipe_source(mut self, sig: CommandSig) -> Self {
        Arc::make_mut(&mut self.pipe_sources).push(sig);
        self
    }

    /// Returns the registered host stream sources.
    pub fn pipe_sources(&self) -> &[CommandSig] {
        &self.pipe_sources
    }

    /// Registers a pure, deterministic host function callable without the `io` effect.
    ///
    /// Signatures are validated at compile/declare time identically to [`Dialect::command`]:
    /// [`CommandType::OpenRecord`] (including [`CommandType::any_record`]) and [`CommandType::Any`]
    /// are allowed in parameter positions and rejected in return position, and
    /// [`BoundaryType::Pipe`] is rejected everywhere.
    pub fn pure_fn<F: HostPureFn + 'static>(self, sig: CommandSig, handler: F) -> Self {
        self.pure_fn_arc(sig, Arc::new(handler))
    }

    /// Registers a pre-shared [`Arc<dyn HostPureFn>`] callable without the `io` effect.
    pub fn pure_fn_arc(mut self, sig: CommandSig, handler: Arc<dyn HostPureFn>) -> Self {
        Arc::make_mut(&mut self.pure_fns).push(sig);
        Arc::make_mut(&mut self.pure_fn_handlers).push(handler);
        self
    }

    /// Returns the registered pure host function signatures.
    pub fn pure_fns(&self) -> &[CommandSig] {
        &self.pure_fns
    }

    /// Registers a host-owned nominal bytes-backed opaque type.
    ///
    /// Names may be unqualified (`Timestamp`) or namespaced (`pg/timestamptz`).
    /// Invalid symbols, built-in type names, and duplicate registrations are
    /// rejected by [`Dialect::validate_opaque_types`] and at compile/declare time.
    pub fn opaque_type(mut self, spec: OpaqueTypeSpec) -> Self {
        Arc::make_mut(&mut self.opaque_types).push(spec);
        self.opaque_validation_cache = Arc::new(std::sync::OnceLock::new());
        self
    }

    /// Returns the registered host opaque type specifications in registration order.
    pub fn opaque_types(&self) -> &[OpaqueTypeSpec] {
        &self.opaque_types
    }

    /// Registers a host [`HostDynCodec`] for a registered nominal opaque type.
    pub fn opaque_dyn_codec<C: HostDynCodec + 'static>(
        self,
        type_name: impl Into<String>,
        codec: C,
    ) -> Self {
        self.opaque_dyn_codec_arc(type_name, Arc::new(codec))
    }

    /// Registers an [`Arc`]-wrapped [`HostDynCodec`] for a registered nominal opaque type.
    pub fn opaque_dyn_codec_arc(
        mut self,
        type_name: impl Into<String>,
        codec: Arc<dyn HostDynCodec>,
    ) -> Self {
        Arc::make_mut(&mut self.opaque_dyn_codecs).push((type_name.into(), codec));
        self.opaque_validation_cache = Arc::new(std::sync::OnceLock::new());
        self
    }

    pub(crate) fn validated_opaque_dyn_codec_names(
        &self,
    ) -> Result<Arc<std::collections::BTreeSet<String>>, Diagnostic> {
        self.opaque_validation_cache
            .get_or_init(|| self.validate_opaque_types_uncached())
            .clone()
    }

    fn validate_opaque_types_uncached(
        &self,
    ) -> Result<Arc<std::collections::BTreeSet<String>>, Diagnostic> {
        #[cfg(test)]
        OPAQUE_TYPE_VALIDATIONS.with(|n| n.set(n.get() + 1));
        if self.opaque_types.is_empty() && self.opaque_dyn_codecs.is_empty() {
            return Ok(Arc::new(std::collections::BTreeSet::new()));
        }
        let mut seen = std::collections::BTreeSet::new();
        for spec in self.opaque_types.iter() {
            let name = spec.name();
            if lower::BUILTIN_TYPE_NAMES.contains(&name) {
                return Err(Diagnostic::unplaced(format!(
                    "opaque type name `{name}` collides with a built-in type"
                )));
            }
            if !is_valid_opaque_type_name(name) {
                return Err(Diagnostic::unplaced(format!(
                    "invalid opaque type name `{name}`"
                )));
            }
            if !seen.insert(name) {
                return Err(Diagnostic::unplaced(format!(
                    "duplicate opaque type `{name}`"
                )));
            }
        }
        let mut seen_codecs = std::collections::BTreeSet::new();
        for (name, _) in self.opaque_dyn_codecs.iter() {
            if !seen.contains(name.as_str()) {
                return Err(Diagnostic::unplaced(format!(
                    "opaque dyn codec `{name}` does not match any registered opaque type"
                )));
            }
            if !seen_codecs.insert(name.clone()) {
                return Err(Diagnostic::unplaced(format!(
                    "duplicate opaque dyn codec for `{name}`"
                )));
            }
        }
        Ok(Arc::new(seen_codecs))
    }

    pub(crate) fn opaque_dyn_codec_handler(&self, name: &str) -> Option<Arc<dyn HostDynCodec>> {
        self.opaque_dyn_codecs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, h)| Arc::clone(h))
    }

    pub(crate) fn resolve_opaque_codec_handlers(
        &self,
        names: &[String],
    ) -> Vec<Arc<dyn HostDynCodec>> {
        names
            .iter()
            .filter_map(|name| self.opaque_dyn_codec_handler(name))
            .collect()
    }

    /// Validates every registered host opaque type specification on this dialect.
    ///
    /// Rejects invalid klisp type symbols, built-in type names, duplicate
    /// registrations, and opaque dyn codecs targeting unregistered or duplicate
    /// opaque types.
    pub fn validate_opaque_types(&self) -> Result<(), Diagnostic> {
        self.validated_opaque_dyn_codec_names().map(|_| ())
    }

    /// Registers a host-defined IO capability label on this dialect.
    ///
    /// Capability names must be valid klisp symbols (unqualified like `net` or
    /// namespaced like `db/read`) and must not collide with reserved effect
    /// tokens (`io`, `fail`, `|`). Invalid names are rejected by
    /// [`Dialect::validate_io_capabilities`] and at compile/declare time.
    pub fn io_capability(mut self, cap: impl Into<String>) -> Self {
        self.io_capabilities.insert(cap.into());
        self.io_cap_validation_cache = Arc::new(std::sync::OnceLock::new());
        self
    }

    /// Registers a named host effect grouping an IO capability label and its
    /// operations.
    ///
    /// Registers `name` in this dialect's IO capabilities (validated by
    /// [`Dialect::validate_io_capabilities`] and at compile/declare time) and
    /// invokes `f` with an [`EffectBuilder`] that attaches `name` to every
    /// registered [`EffectBuilder::op`] and [`EffectBuilder::specialized_op`].
    pub fn effect<F>(self, name: impl Into<String>, f: F) -> Self
    where
        F: FnOnce(EffectBuilder) -> EffectBuilder,
    {
        let effect_name = name.into();
        let dialect = self.io_capability(effect_name.clone());
        f(EffectBuilder {
            dialect,
            effect_name,
        })
        .dialect
    }

    /// Returns the host-defined IO capability labels registered directly on this dialect.
    pub fn io_capabilities(&self) -> &std::collections::BTreeSet<String> {
        &self.io_capabilities
    }

    /// Validates every host-defined IO capability label registered on this dialect.
    pub fn validate_io_capabilities(&self) -> Result<(), Diagnostic> {
        self.io_cap_validation_cache
            .get_or_init(|| {
                for cap in &self.io_capabilities {
                    if !io::is_valid_io_capability_name(cap) {
                        return Err(Diagnostic::unplaced(format!(
                            "invalid IO capability `{cap}`"
                        )));
                    }
                }
                Ok(())
            })
            .clone()
    }

    /// Registers a macro prelude source containing `defsyntax` definitions.
    ///
    /// Mutating preludes resets the compiled prelude cache for this dialect.
    /// Once all preludes are registered, [`Dialect::precompile_preludes`] can
    /// warm the cache so subsequent [`Dialect::clone`] calls share the
    /// compiled macros without re-parsing.
    pub fn prelude(mut self, source: impl Into<String>) -> Self {
        self.preludes.push(source.into());
        self.compiled_preludes = macros::PreludeCache::default();
        self
    }

    /// Registers [`CORE_PRELUDE`] (`->`, `->>`, `as->`, `some->`, `some->>`,
    /// `if-let`, `when-let`, `do`, `when`, `for`, `or-fail`, `try-opt`) without
    /// role or module macros.
    pub fn with_core_prelude(self) -> Self {
        self.prelude(CORE_PRELUDE)
    }

    /// Registers [`MODULE_PRELUDE`] (`defn`).
    #[cfg(feature = "modules")]
    pub fn with_module_prelude(self) -> Self {
        self.prelude(MODULE_PRELUDE)
    }

    /// Registers the opt-in standard prelude slices matching the enabled Cargo
    /// features: [`PRED_PRELUDE`] (`pred`) and [`CORE_PRELUDE`] (`->`, `->>`,
    /// `as->`, `some->`, `some->>`, `if-let`, `when-let`, `do`, `when`, `for`,
    /// `or-fail`, `try-opt`), plus `MODULE_PRELUDE` (`defn`) when `modules` is
    /// enabled.
    ///
    /// The standard prelude is never loaded by default.
    pub fn with_standard_prelude(self) -> Self {
        let dialect = self.prelude(PRED_PRELUDE).with_core_prelude();
        #[cfg(feature = "modules")]
        let dialect = dialect.with_module_prelude();
        dialect
    }

    /// Returns the registered macro prelude sources in registration order.
    pub fn preludes(&self) -> &[String] {
        &self.preludes
    }

    pub(crate) fn without_preludes(&self) -> Self {
        Self {
            source_limits: self.source_limits,
            type_limits: self.type_limits,
            compile_budget: self.compile_budget.clone(),
            commands: Arc::clone(&self.commands),
            specialized_commands: Arc::clone(&self.specialized_commands),
            pipe_sources: Arc::clone(&self.pipe_sources),
            pure_fns: Arc::clone(&self.pure_fns),
            pure_fn_handlers: Arc::clone(&self.pure_fn_handlers),
            opaque_types: Arc::clone(&self.opaque_types),
            opaque_dyn_codecs: Arc::clone(&self.opaque_dyn_codecs),
            opaque_validation_cache: Arc::clone(&self.opaque_validation_cache),
            io_capabilities: self.io_capabilities.clone(),
            io_cap_validation_cache: Arc::clone(&self.io_cap_validation_cache),
            preludes: Vec::new(),
            compiled_preludes: macros::PreludeCache::default(),
            expansion_limits: self.expansion_limits,
            forbid_user_macros: self.forbid_user_macros,
            #[cfg(feature = "include")]
            loader: None,
            reserved_names: self.reserved_names.clone(),
            contract: self.contract.clone(),
            meta_contract: self.meta_contract.clone(),
        }
    }

    /// Parses every registered prelude source (respecting [`Dialect::source_limits`])
    /// and returns the deterministic set of macro names defined by them.
    ///
    /// Returns [`Err`] with a [`Diagnostic`] if any registered prelude is malformed.
    ///
    /// ```
    /// use klisp::Dialect;
    ///
    /// let dialect = Dialect::new()
    ///     .with_core_prelude()
    ///     .prelude("(defsyntax inc ([?x] (+ ?x 1)))");
    /// let names = dialect.prelude_macro_names().expect("valid preludes");
    /// assert!(names.contains("->"));
    /// assert!(names.contains("inc"));
    /// ```
    pub fn prelude_macro_names(&self) -> Result<std::collections::BTreeSet<String>, Diagnostic> {
        Ok(self.prelude_macros()?.names())
    }

    /// Parses and compiles all registered preludes into this dialect's shared
    /// cache immediately.
    ///
    /// Subsequent [`Dialect::clone`] calls inherit the compiled preludes
    /// without re-parsing, provided [`Dialect::prelude`] and
    /// [`Dialect::with_source_limits`] are not called on the clone.
    ///
    /// ```
    /// use klisp::Dialect;
    ///
    /// let base = Dialect::new().with_core_prelude();
    /// base.precompile_preludes().expect("valid preludes");
    /// let derived = base.clone();
    /// assert!(derived.is_reserved_name("->").expect("valid preludes"));
    /// ```
    pub fn precompile_preludes(&self) -> Result<(), Diagnostic> {
        self.prelude_macros().map(|_| ())
    }

    /// Returns `true` if `name` is a klisp builtin, special form, prelude
    /// macro, registered command, pipe source, pure host function, or host
    /// reserved name on this dialect.
    ///
    /// Returns [`Err`] with a [`Diagnostic`] if any registered prelude is malformed.
    ///
    /// ```
    /// use klisp::Dialect;
    ///
    /// let dialect = Dialect::new()
    ///     .with_core_prelude()
    ///     .reserve_names(["host_only"]);
    /// assert!(dialect.is_reserved_name("+").unwrap());
    /// assert!(dialect.is_reserved_name("if").unwrap());
    /// assert!(dialect.is_reserved_name("->").unwrap());
    /// assert!(dialect.is_reserved_name("host_only").unwrap());
    /// assert!(!dialect.is_reserved_name("my_fn").unwrap());
    /// ```
    pub fn is_reserved_name(&self, name: &str) -> Result<bool, Diagnostic> {
        let prelude_macros = self.prelude_macros()?;
        Ok(builtin_names().any(|n| n == name)
            || special_forms().any(|n| n == name)
            || prelude_macros.contains(name)
            || self.commands.iter().any(|c| c.name == name)
            || self.specialized_commands.iter().any(|c| c.name == name)
            || self.pipe_sources.iter().any(|c| c.name == name)
            || self.pure_fns.iter().any(|c| c.name == name)
            || self.reserved_names.contains(name))
    }

    pub(crate) fn prelude_macros(&self) -> Result<&macros::PreludeMacros, Diagnostic> {
        self.compiled_preludes
            .get_or_compile(&self.preludes, self.source_limits)
    }

    /// Sets the nesting depth and node budget for macro expansion.
    pub fn with_expansion_limits(mut self, limits: ExpansionLimits) -> Self {
        self.expansion_limits = limits;
        self
    }

    /// Returns the active macro expansion bounds.
    pub fn expansion_limits(&self) -> ExpansionLimits {
        self.expansion_limits
    }

    /// When set to `true`, refuses `(defsyntax ...)` in user-supplied declaration
    /// and module sources while still expanding macros registered via
    /// [`Dialect::prelude`] or [`Dialect::with_standard_prelude`].
    pub fn forbid_user_macros(mut self, forbid: bool) -> Self {
        self.forbid_user_macros = forbid;
        self
    }

    /// Returns `true` if user-supplied `(defsyntax ...)` forms are forbidden.
    pub fn user_macros_forbidden(&self) -> bool {
        self.forbid_user_macros
    }

    /// Reserves `names` for the host, adding to any reserved before: under
    /// this dialect both [`declare_with`] and `declare_module` (`modules`)
    /// refuse source that defines or binds one, written or produced by a
    /// macro, with a diagnostic naming the name, the source (the declaration,
    /// module, or `include` target) and the line.
    ///
    /// Refused are the top-level `name` passed to [`declare_with`], a
    /// top-level `def` in a module (including one a macro such as `defn`
    /// expands to), a `defsyntax` (`macros`), a `deftype`, a `defdata` type
    /// or constructor (`Type/Variant`), and every local klisp binds: `let`
    /// and `loop` bindings, `fn` parameters, and `match` and `recover`
    /// pattern variables, in every pattern shape and wherever the binding
    /// form is lowered as code (inside a quoted list, behind a type hint or
    /// quote on its head or binding vector, or expanded from `as->`, `if-let`
    /// and `when-let`). A binder of a reserved name that a user macro
    /// template introduces itself (in the declaration, module, or an included
    /// source) is refused too, at the template's line (or the call line for
    /// binders reaching lowering through another macro), when the macro is
    /// used: hygiene would otherwise rename it out of sight. Using a reserved
    /// name, such as calling a builtin, command, or macro of that name, stays
    /// allowed. The dialect's own preludes are exempt: their `defsyntax`
    /// names are not user definitions, and the binders their templates
    /// introduce are renamed by hygiene. No names are reserved by default.
    ///
    /// A host reserves the names its own preludes (queryable via
    /// `Dialect::prelude_macro_names` with `macros`) and commands rely on, so
    /// that user source cannot shadow them; klisp-spec reserves the names its
    /// assertion macros expand to.
    ///
    /// ```
    /// use klisp::{declare_with, Dialect};
    ///
    /// let dialect = Dialect::new().reserve_names(["check"]);
    /// let refused_fn = declare_with(&dialect, "check", "(fn [x] x)")
    ///     .expect_err("declaring a reserved top-level name is refused");
    /// assert_eq!(
    ///     refused_fn.message,
    ///     "`check` is a reserved name: `check` line 1 cannot define or bind it"
    /// );
    /// let refused_local = declare_with(&dialect, "calc", "(fn [check] check)")
    ///     .expect_err("binding a reserved name is refused");
    /// assert_eq!(
    ///     refused_local.message,
    ///     "`check` is a reserved name: `calc` line 1 cannot define or bind it"
    /// );
    /// assert!(declare_with(&dialect, "calc", "(fn [^int x] x)").is_ok());
    /// ```
    pub fn reserve_names<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.reserved_names
            .extend(names.into_iter().map(Into::into));
        self
    }

    /// Registers a custom source loader for `(include "name")` forms.
    #[cfg(feature = "include")]
    pub fn with_loader<F>(mut self, loader: F) -> Self
    where
        F: Fn(&str) -> Result<String, String> + Send + Sync + 'static,
    {
        self.loader = Some(Arc::new(loader));
        self
    }

    /// Registers a confined file-system loader rooted at `root`.
    ///
    /// Relative paths with `..` or absolute paths escaping `root` are refused.
    #[cfg(feature = "fs-loader")]
    pub fn with_fs_loader(self, root: impl Into<std::path::PathBuf>) -> Self {
        let root = root.into();
        self.with_loader(move |name| module::load_confined_file(&root, name))
    }
}

pub(crate) struct Core {
    pub(crate) program: Program,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) ir: ir::IrArena,
    pub(crate) aliases: lower::TypeAliases,
    pub(crate) root: ir::LambdaId,
    pub(crate) inferred: typer::Inferred,
    pub(crate) expanded: String,
    pub(crate) meta: std::collections::BTreeMap<String, Value>,
}

pub(crate) struct Compiled {
    pub(crate) program: Program,
    pub(crate) signature: Signature,
    pub(crate) expanded: String,
    pub(crate) meta: std::collections::BTreeMap<String, Value>,
}

#[cfg(test)]
pub(crate) fn compile_core(name: &str, source: &str) -> Result<Core, Diagnostic> {
    compile_core_with(&Dialect::default(), name, source)
}

#[allow(unused_variables)]
fn expand_declaration(
    dialect: &Dialect,
    name: &str,
    source: &str,
    reserved: &std::collections::BTreeSet<String>,
    permissive_types: bool,
    allow_root_type_defs: bool,
    budget: &mut budget::CompileBudgetGuard<'_>,
) -> Result<(Syntax, lower::TypeAliases, Vec<String>), Diagnostic> {
    #[cfg(feature = "include")]
    {
        let parsed = module::parse_declaration_with_includes(
            dialect,
            name,
            source,
            reserved,
            allow_root_type_defs,
        )?;
        let type_defs_text: Vec<String> = parsed
            .type_defs
            .iter()
            .map(|(_, form)| syntax::format_syntax(form))
            .collect();
        let aliases = if permissive_types {
            lower::resolve_type_aliases_permissive_with_limit(
                &parsed.type_defs,
                dialect.type_limits.max_nodes,
                budget,
            )?
        } else {
            lower::resolve_type_aliases_with_limit(
                &parsed.type_defs,
                reserved,
                dialect.opaque_types(),
                dialect.type_limits.max_nodes,
                budget,
            )?
        };
        let expanded_node = {
            if dialect.forbid_user_macros {
                if let Some((_, diag_src, def)) = parsed.macro_defs.first() {
                    let mut d =
                        Diagnostic::new("defsyntax is not allowed in declarations", def.pos)
                            .with_kind(DiagnosticKind::Macro);
                    if let Some(src) = diag_src {
                        d = d.with_source(src.as_str());
                    }
                    return Err(d);
                }
                if let Some(pos) = parsed.body.contains_defsyntax() {
                    return Err(
                        Diagnostic::new("defsyntax is not allowed in declarations", pos)
                            .with_kind(DiagnosticKind::Macro),
                    );
                }
            }
            macros::expand_reserving(
                dialect.prelude_macros()?,
                parsed
                    .macro_defs
                    .iter()
                    .map(|(s, diag_src, d)| (s.as_str(), diag_src.as_deref(), d)),
                reserved,
                parsed.body,
                dialect.expansion_limits,
            )?
        };
        Ok((expanded_node, aliases, type_defs_text))
    }
    #[cfg(not(feature = "include"))]
    {
        let expanded_node = {
            let (local_defs, body) = syntax::parse_declaration_forms_with(
                source,
                dialect.source_limits,
                dialect.forbid_user_macros,
            )?;
            if dialect.forbid_user_macros {
                if let Some(def) = local_defs.first() {
                    return Err(Diagnostic::new(
                        "defsyntax is not allowed in declarations",
                        def.pos,
                    )
                    .with_kind(DiagnosticKind::Macro));
                }
                if let Some(pos) = body.contains_defsyntax() {
                    return Err(
                        Diagnostic::new("defsyntax is not allowed in declarations", pos)
                            .with_kind(DiagnosticKind::Macro),
                    );
                }
            }
            let reservation = lower::Reservation::new(reserved, name);
            for mform in &local_defs {
                if let syntax::SyntaxKind::List(items) = &mform.kind {
                    if let Some(syntax::SyntaxKind::Symbol(mname)) = items.get(1).map(|n| &n.kind) {
                        reservation.check(mname, mform.pos)?;
                    }
                }
            }
            macros::expand_reserving(
                dialect.prelude_macros()?,
                local_defs.iter().map(|d| (name, None, d)),
                reserved,
                body,
                dialect.expansion_limits,
            )?
        };
        Ok((
            expanded_node,
            lower::TypeAliases::with_opaque_types(dialect.opaque_types()),
            Vec::new(),
        ))
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn compile_core_with(
    dialect: &Dialect,
    name: &str,
    source: &str,
) -> Result<Core, Diagnostic> {
    let mut budget = budget::CompileBudgetGuard::new(dialect.compile_budget_ref());
    compile_core_with_budget(dialect, name, source, false, &[], &mut budget)
}

#[allow(unused_variables)]
fn compile_core_with_budget(
    dialect: &Dialect,
    name: &str,
    source: &str,
    allow_root_type_defs: bool,
    externs: &[(String, Signature)],
    budget: &mut budget::CompileBudgetGuard<'_>,
) -> Result<Core, Diagnostic> {
    #[cfg(test)]
    lower::bump_reads();
    let opaque_codec_names = dialect.validated_opaque_dyn_codec_names()?;
    dialect.validate_io_capabilities()?;
    let reservation = lower::Reservation::new(&dialect.reserved_names, name);
    reservation.check(name, Pos { line: 1, col: 1 })?;
    let (expanded_node, aliases, type_defs_text) = expand_declaration(
        dialect,
        name,
        source,
        &dialect.reserved_names,
        false,
        allow_root_type_defs,
        budget,
    )?;
    let lowered =
        lower::lower_form_to_ir_with_budget(&expanded_node, &aliases, reservation, budget)?;
    let expanded = if type_defs_text.is_empty() {
        syntax::format_syntax_with_capacity(&expanded_node, source.len())
    } else {
        let mut out = type_defs_text.join("\n");
        out.push('\n');
        out.push_str(&syntax::format_syntax(&expanded_node));
        out
    };
    let resolved_contract =
        dialect.resolve_contract(&lowered.meta, lowered.ir.lambda(lowered.root).pos)?;
    let inferred = typer::check_lambda_with_limits(
        &lowered.ir,
        &aliases,
        name,
        lowered.root,
        dialect.type_limits,
        budget,
        &dialect.commands,
        &dialect.specialized_commands,
        &dialect.pipe_sources,
        &dialect.pure_fns,
        externs,
        &dialect.io_capabilities,
        &opaque_codec_names,
        resolved_contract.as_deref(),
    )
    .map_err(|e| Diagnostic::new(e.msg, e.pos).with_kind(e.kind))?;
    let opaque_codec_handlers = dialect.resolve_opaque_codec_handlers(&inferred.used_opaque_codecs);
    let program = Program::new_single(
        Arc::from(name),
        &lowered.ir,
        lowered.root,
        &inferred.recover_pat_types,
        &inferred.effectful_lambdas,
        &inferred.expr_dyn_schemas,
        dialect.commands.clone(),
        inferred.used_specialized_commands.clone(),
        dialect.pipe_sources.clone(),
        dialect.pure_fns.clone(),
        dialect.pure_fn_handlers.clone(),
        externs.to_vec(),
    )?
    .with_opaque_types(dialect.opaque_types.clone())
    .with_dyn_codecs(
        inferred.dyn_schemas.clone(),
        inferred.used_opaque_codecs.clone(),
        opaque_codec_handlers,
    );
    Ok(Core {
        program,
        ir: lowered.ir,
        aliases,
        root: lowered.root,
        inferred,
        expanded,
        meta: lowered.meta,
    })
}

#[cfg(test)]
pub(crate) fn compile(name: &str, source: &str) -> Result<Compiled, Diagnostic> {
    compile_with(&Dialect::default(), name, source)
}

pub(crate) fn compile_with(
    dialect: &Dialect,
    name: &str,
    source: &str,
) -> Result<Compiled, Diagnostic> {
    compile_with_mode(dialect, name, source, false, &[])
}

fn compile_with_mode(
    dialect: &Dialect,
    name: &str,
    source: &str,
    allow_root_type_defs: bool,
    externs: &[(String, Signature)],
) -> Result<Compiled, Diagnostic> {
    let mut budget = budget::CompileBudgetGuard::new(dialect.compile_budget_ref());
    let core = compile_core_with_budget(
        dialect,
        name,
        source,
        allow_root_type_defs,
        externs,
        &mut budget,
    )?;
    let signature =
        signature::from_inferred(&core.inferred, Some(&core.aliases), &core.ir, core.root)?;
    Ok(Compiled {
        program: core.program,
        signature,
        expanded: core.expanded,
        meta: core.meta,
    })
}

pub(crate) fn declare_expanded_with(
    dialect: &Dialect,
    name: &str,
    artifact_name: Option<&str>,
    source: &str,
    externs: &[(String, Signature)],
) -> Result<CompiledFn, Diagnostic> {
    #[cfg(feature = "modules")]
    {
        let forms = syntax::parse_prelude_forms_with(source, dialect.source_limits)?;
        let is_module_expanded = forms.iter().any(|form| {
            matches!(
                &form.kind,
                syntax::SyntaxKind::List(items)
                    if matches!(
                        items.first().map(|n| &n.kind),
                        Some(syntax::SyntaxKind::Symbol(head))
                            if matches!(head.as_ref(), "def" | "defn" | "defsig")
                    )
            )
        });
        if is_module_expanded {
            return module::recompile_expanded_module(
                dialect,
                name,
                artifact_name,
                source,
                externs,
            );
        }
    }
    #[cfg(not(feature = "modules"))]
    let _ = artifact_name;
    let c = compile_with_mode(dialect, name, source, true, externs)?;
    Ok(CompiledFn {
        program: c.program,
        signature: c.signature,
        expanded: c.expanded,
        artifact_expanded: None,
        meta: c.meta,
        linked_from_externs: false,
    })
}

/// A type-checked function compiled to stack bytecode.
#[derive(Debug)]
pub struct CompiledFn {
    program: Program,
    signature: Signature,
    expanded: String,
    artifact_expanded: Option<Arc<str>>,
    meta: std::collections::BTreeMap<String, Value>,
    linked_from_externs: bool,
}

/// Runtime error returned when evaluating a [`CompiledFn`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum CallError {
    Arity {
        expected: usize,
        found: usize,
    },
    ArgType {
        index: usize,
        expected: BoundaryType,
        found: &'static str,
    },
    Fuel,
    Cancelled,
    Memory,
    Failed(Value),
    Steps,
    ResultType {
        index: usize,
        command: String,
    },
    Journal {
        index: usize,
        reason: String,
    },
    Body {
        reason: String,
        pos: Pos,
        source: Option<String>,
    },
}

/// Result and fuel consumed by one [`CompiledFn::call`] invocation.
#[derive(Debug)]
pub struct CallOutcome {
    pub result: Result<Value, CallError>,
    pub fuel_used: u64,
}

/// Row index and runtime error for a failing row in [`CompiledFn::call_batch`].
#[derive(Clone, Debug, PartialEq)]
pub struct BatchRowError {
    pub row: usize,
    pub error: CallError,
}

/// Result and accumulated fuel for a [`CompiledFn::call_batch`] invocation.
#[derive(Debug)]
pub struct BatchCallOutcome {
    pub result: Result<Vec<Value>, BatchRowError>,
    pub total_fuel_used: u64,
}

/// Every builtin function name this build resolves, such as `+`, `car`,
/// `set/conj` or `pipe/map` (`pipe`): only the names the
/// enabled Cargo features compile in. Prelude macros and host commands are
/// not builtins; query a dialect's prelude macro names with
/// `Dialect::prelude_macro_names` (`macros`) and its commands from
/// `Dialect::commands` (`io`).
///
/// ```
/// assert!(klisp::builtin_names().any(|name| name == "car"));
/// ```
pub fn builtin_names() -> impl Iterator<Item = &'static str> {
    builtins::names()
}

/// Every special form this build reads by name instead of calling: the
/// expression forms (`fn`, `let`, `loop`, `recur`, `if`, `cond`, `match`,
/// `fail`, `recover`, `finally`, `?`, `and`, `or`, `hmap`, `tuple`,
/// `syntax/text`, `syntax/line`, `syntax/meta`) and the top-level
/// forms the enabled Cargo features compile in (`def` with `modules`,
/// `deftype` and `defdata` with `modules` or `include`, `include` with
/// `include`, `defsyntax` with `macros`).
///
/// ```
/// assert!(klisp::special_forms().any(|name| name == "if"));
/// ```
pub fn special_forms() -> impl Iterator<Item = &'static str> {
    lower::SPECIAL_FORMS.iter().copied()
}

/// Discovers unbound value/function symbols referenced by a single-function
/// declaration under `dialect`.
///
/// Accepts the same single-function declaration shape as [`declare_with`]
/// (a function or role form plus optional `include` and `defsyntax` when
/// those features are enabled), enforces `dialect`'s `source_limits`,
/// `expansion_limits` (`macros`), `forbid_user_macros` (`macros`), and
/// `loader` (`include`), and skips `reserve_names` enforcement.
///
/// Unresolved external `^MyType` hints and unknown `ExternalEnum/Tag`
/// patterns in `match` / `recover` are lowered permissively so catalog hosts
/// can inspect a single function in isolation while still tracking payload
/// bindings. Local bindings, special forms, [`builtin_names`], registered IO
/// commands (`io`), pipe sources (`pipe`), in-scope `defdata` constructors
/// (`include`), unevaluated `syntax/text` / `syntax/line` forms, and
/// prelude-origin symbols from hygienic prelude macros (`macros`) are
/// excluded. Self-recursive calls remain in the returned set raw.
///
/// ```
/// use std::collections::BTreeSet;
/// use klisp::{free_symbols, Dialect};
///
/// let source = r#"(fn [^Order ord]
///   (let [sub (subtotal (:items ord))]
///     (+ sub (apply_discount sub))))"#;
/// let free = free_symbols(&Dialect::new(), source).expect("valid declaration");
/// assert_eq!(
///     free,
///     BTreeSet::from(["apply_discount".to_string(), "subtotal".to_string()])
/// );
/// ```
pub fn free_symbols(
    dialect: &Dialect,
    source: &str,
) -> Result<std::collections::BTreeSet<String>, Diagnostic> {
    let mut budget = budget::CompileBudgetGuard::new(dialect.compile_budget_ref());
    let empty = std::collections::BTreeSet::new();
    let (expanded_node, aliases, _) = expand_declaration(
        dialect,
        "<source>",
        source,
        &empty,
        true,
        false,
        &mut budget,
    )?;
    let mut free = lower::collect_free_symbols_with_budget(&expanded_node, &aliases, &mut budget)?;
    for builtin in builtin_names() {
        free.remove(builtin);
    }
    for cmd in dialect.commands.iter() {
        free.remove(cmd.name.as_str());
    }
    for cmd in dialect.specialized_commands.iter() {
        free.remove(cmd.name.as_str());
    }
    for src in dialect.pipe_sources.iter() {
        free.remove(src.name.as_str());
    }
    for pf in dialect.pure_fns.iter() {
        free.remove(pf.name.as_str());
    }
    Ok(free)
}

/// Declares a pure function using the default empty [`Dialect`].
pub fn declare(name: &str, source: &str) -> Result<CompiledFn, Diagnostic> {
    declare_with(&Dialect::default(), name, source)
}

/// Declares and type-checks a function against a host [`Dialect`].
///
/// Functions may carry optional compound `^` parameter and return annotations
/// (`^int`, `^unit`, `^(option T)`, `^(list T)`, `^(map K V)`, `^(set K)`,
/// `^[T1 T2]`, `^{:k T}`, and parameter-position `^(open {:k T})`). When the
/// `include` feature is enabled, single-function declarations can also import
/// shared `(deftype Name TypeExpr)` structural aliases via `(include ...)`.
///
/// ```
/// use klisp::{declare_with, Dialect};
///
/// let mailto = declare_with(
///     &Dialect::new(),
///     "mailto",
///     r#"(fn ^(option text) [^(open {:email text}) ev]
///          (if (= (:email ev) "") nil (some (str "mailto:" (:email ev)))))"#,
/// )
/// .expect("valid compound annotations");
///
/// assert_eq!(
///     mailto.signature().to_string(),
///     "({:email text, ...}) -> text?"
/// );
/// ```
///
/// With the `io` and `include` features enabled, `declare_with` can combine
/// `io`-effect commands, `^(open {:k T})`, and shared `(deftype ...)` aliases:
///
/// ```
/// # #[cfg(feature = "include")]
/// # {
/// use klisp::{declare_with, BoundaryType, CommandSig, CommandType, Dialect};
///
/// let dialect = Dialect::new()
///     .command(CommandSig::new(
///         "audit/write",
///         vec![
///             CommandType::Scalar(BoundaryType::Text),
///             CommandType::any_record(),
///         ],
///         CommandType::unit(),
///     ))
///     .with_loader(|name| match name {
///         "types.klisp" => Ok(r#"
///             (deftype SignupEvent (open {:email text}))
///             (deftype AuditResult unit)
///         "#
///         .to_string()),
///         other => Err(format!("unknown include: {other}")),
///     });
///
/// let on_signup = declare_with(
///     &dialect,
///     "on_signup",
///     r#"(include "types.klisp")
///        (fn ^AuditResult [^SignupEvent ev]
///          (audit/write "signup" {:email (:email ev) :ok true}))"#,
/// )
/// .expect("valid io + deftype declaration");
///
/// assert_eq!(
///     on_signup.signature().to_string(),
///     "({:email text, ...}) -> unit ! {io}"
/// );
/// # }
/// ```
pub fn declare_with(dialect: &Dialect, name: &str, source: &str) -> Result<CompiledFn, Diagnostic> {
    let c = compile_with(dialect, name, source)?;
    Ok(CompiledFn {
        program: c.program,
        signature: c.signature,
        expanded: c.expanded,
        artifact_expanded: None,
        meta: c.meta,
        linked_from_externs: false,
    })
}

impl CompiledFn {
    /// Returns the declared name of the function.
    pub fn name(&self) -> &str {
        &self.program.name
    }

    /// Returns the inferred boundary type signature of the function.
    pub fn signature(&self) -> &Signature {
        &self.signature
    }

    /// Returns the external function dependencies required before this function
    /// can be called.
    ///
    /// Empty for standalone functions and for functions that have already been
    /// linked.
    pub fn externs(&self) -> &[(String, Signature)] {
        &self.program.externs
    }

    /// Returns `true` when this function has no unresolved external
    /// dependencies and is ready to be called.
    pub fn is_linked(&self) -> bool {
        self.program.externs.is_empty()
    }

    /// Returns compile-time metadata attached to this function via
    /// `(syntax/meta {:key value ...} (fn ...))`.
    ///
    /// Returns an empty map when no `syntax/meta` wrapper was present.
    pub fn meta(&self) -> &std::collections::BTreeMap<String, Value> {
        &self.meta
    }

    /// Returns the definition as macro-free klisp source.
    ///
    /// Declaring the returned source again requires no macro prelude and
    /// normally produces the same [`Signature`] and evaluation behavior,
    /// allowing hosts to store either the original source or its expansion.
    ///
    /// Caveat: the returned `:expanded` text is plain klisp source without
    /// symbol origin tags. Re-declaring `:expanded` of a function that shadows
    /// a builtin around a prelude macro call does not preserve origin tags, so
    /// the shadowed local can capture names introduced by that prelude macro.
    pub fn expanded(&self) -> &str {
        &self.expanded
    }

    pub(crate) fn artifact_expanded(&self) -> &str {
        self.artifact_expanded.as_deref().unwrap_or(&self.expanded)
    }

    /// Serializes this compiled function (signature, expanded source, and
    /// bytecode chunks) to versioned EDN text.
    pub fn to_artifact_text(&self) -> String {
        artifact::fn_to_text(self)
    }

    /// Serializes this compiled function to versioned EDN text, returning an
    /// error if the function was produced by linking externs.
    ///
    /// Linked outputs cannot be serialized as standalone artifacts because
    /// their `:expanded` source does not include merged helpers' sources.
    pub fn try_to_artifact_text(&self) -> Result<String, ArtifactError> {
        if self.linked_from_externs {
            return Err(ArtifactError::InvalidFormat(
                "cannot serialize a linked function to an artifact".to_string(),
            ));
        }
        Ok(artifact::fn_to_text(self))
    }

    /// Restores a [`CompiledFn`] from versioned EDN text produced by
    /// [`CompiledFn::to_artifact_text`] without re-running macro expansion or
    /// Hindley-Milner type inference.
    ///
    /// Returns [`ArtifactError::InvalidFormat`] if the artifact references pure
    /// host functions; use [`CompiledFn::from_artifact_text_with_dialect`] to
    /// bind them.
    pub fn from_artifact_text(text: &str) -> Result<Self, ArtifactError> {
        artifact::fn_from_text(text, SourceLimits::default())
    }

    /// Restores a [`CompiledFn`] from versioned EDN text under custom
    /// [`SourceLimits`].
    ///
    /// Returns [`ArtifactError::InvalidFormat`] if the artifact references pure
    /// host functions; use
    /// [`CompiledFn::from_artifact_text_with_dialect_and_limits`] to bind them.
    pub fn from_artifact_text_with(
        text: &str,
        limits: SourceLimits,
    ) -> Result<Self, ArtifactError> {
        artifact::fn_from_text(text, limits)
    }

    /// Restores a [`CompiledFn`] from versioned EDN text produced by
    /// [`CompiledFn::to_artifact_text`] and binds any pure host functions
    /// recorded in the artifact against `dialect`.
    pub fn from_artifact_text_with_dialect(
        dialect: &Dialect,
        text: &str,
    ) -> Result<Self, ArtifactError> {
        artifact::fn_from_text_with_dialect(Some(dialect), text, SourceLimits::default())
    }

    /// Restores a [`CompiledFn`] from versioned EDN text under custom
    /// [`SourceLimits`] and binds any pure host functions recorded in the
    /// artifact against `dialect`.
    pub fn from_artifact_text_with_dialect_and_limits(
        dialect: &Dialect,
        text: &str,
        limits: SourceLimits,
    ) -> Result<Self, ArtifactError> {
        artifact::fn_from_text_with_dialect(Some(dialect), text, limits)
    }

    fn check_linked(&self) -> Result<(), CallError> {
        if let Some((name, _)) = self.program.externs.first() {
            return Err(CallError::Body {
                reason: format!("cannot call unlinked function: unresolved extern `{name}`"),
                pos: Pos::default(),
                source: None,
            });
        }
        Ok(())
    }

    fn check_args(&self, args: &[Value]) -> Result<(), CallError> {
        if args.len() != self.signature.params.len() {
            return Err(CallError::Arity {
                expected: self.signature.params.len(),
                found: args.len(),
            });
        }
        for (index, (arg, expected)) in args.iter().zip(&self.signature.params).enumerate() {
            if !expected.matches_value(arg) {
                return Err(CallError::ArgType {
                    index,
                    expected: expected.clone(),
                    found: arg.type_name(),
                });
            }
        }
        Ok(())
    }

    /// Evaluates a function by replaying `journal` and stopping at the next
    /// unrecorded IO command or the final return value.
    pub fn step(&self, args: &[Value], journal: &Journal, limits: &ChainLimits<'_>) -> StepOutcome {
        if let Err(e) = self.check_linked() {
            return StepOutcome {
                result: Err(e),
                fuel_used: 0,
            };
        }
        if let Err(e) = self.check_args(args) {
            return StepOutcome {
                result: Err(e),
                fuel_used: 0,
            };
        }
        io::drive_step(
            &self.program,
            args.to_vec(),
            self.signature.ret_optional,
            self.signature.effects.io,
            journal,
            limits,
        )
    }

    /// Evaluates or resumes an IO function using an in-memory [`IoCache`] to
    /// avoid replaying prior steps when `journal` extends the cached prefix.
    pub fn step_cached(
        &self,
        args: &[Value],
        journal: &Journal,
        cache: &mut IoCache,
        limits: &ChainLimits<'_>,
    ) -> StepOutcome {
        if let Err(e) = self.check_linked() {
            return StepOutcome {
                result: Err(e),
                fuel_used: 0,
            };
        }
        if let Err(e) = self.check_args(args) {
            return StepOutcome {
                result: Err(e),
                fuel_used: 0,
            };
        }
        io::drive_step_cached(
            &self.program,
            args.to_vec(),
            self.signature.ret_optional,
            self.signature.effects.io,
            journal,
            cache,
            limits,
        )
    }

    fn io_function_error() -> CallError {
        CallError::Body {
            reason: "IO function must be run with step".to_string(),
            pos: Pos::default(),
            source: None,
        }
    }

    /// Calls a pure function with `args` under the fuel, stack, cancellation,
    /// and memory `limits`.
    ///
    /// Functions with the `io` effect are rejected immediately with
    /// `CallError::Body("IO function must be run with step")` and `fuel_used: 0`.
    pub fn call(&self, args: &[Value], limits: &Limits<'_>) -> CallOutcome {
        if let Err(e) = self.check_linked() {
            return CallOutcome {
                result: Err(e),
                fuel_used: 0,
            };
        }
        if let Err(e) = self.check_args(args) {
            return CallOutcome {
                result: Err(e),
                fuel_used: 0,
            };
        }
        if self.signature.effects.io {
            return CallOutcome {
                result: Err(Self::io_function_error()),
                fuel_used: 0,
            };
        }
        eval::eval_pure(&self.program, args, self.signature.ret_optional, limits)
    }

    /// Evaluates a pure function over a batch of argument rows on a single
    /// reusable VM, stopping at the first failing row.
    ///
    /// Fuel and memory limits reset between rows; the cancellation callback in
    /// `limits` applies across the batch. IO functions are rejected immediately
    /// at row `0` with `total_fuel_used == 0`.
    pub fn call_batch<R: AsRef<[Value]>>(
        &self,
        rows: &[R],
        limits: &Limits<'_>,
    ) -> BatchCallOutcome {
        if let Err(error) = self.check_linked() {
            return BatchCallOutcome {
                result: Err(BatchRowError { row: 0, error }),
                total_fuel_used: 0,
            };
        }
        if self.signature.effects.io {
            return BatchCallOutcome {
                result: Err(BatchRowError {
                    row: 0,
                    error: Self::io_function_error(),
                }),
                total_fuel_used: 0,
            };
        }
        eval::eval_pure_batch(
            &self.program,
            rows,
            self.signature.ret_optional,
            limits,
            |args| self.check_args(args),
        )
    }

    /// Evaluates a pure function over every row in `rows` on a single reusable
    /// VM, returning one [`CallOutcome`] per row without stopping on errors.
    ///
    /// Fuel and memory limits reset between rows; the cancellation callback in
    /// `limits` applies across the batch. If this function has IO effects,
    /// every row returns an IO body error with `fuel_used == 0`.
    pub fn call_batch_all<R: AsRef<[Value]>>(
        &self,
        rows: &[R],
        limits: &Limits<'_>,
    ) -> Vec<CallOutcome> {
        if let Err(error) = self.check_linked() {
            return (0..rows.len())
                .map(|_| CallOutcome {
                    result: Err(error.clone()),
                    fuel_used: 0,
                })
                .collect();
        }
        if self.signature.effects.io {
            return (0..rows.len())
                .map(|_| CallOutcome {
                    result: Err(Self::io_function_error()),
                    fuel_used: 0,
                })
                .collect();
        }
        eval::eval_pure_batch_all(
            &self.program,
            rows,
            self.signature.ret_optional,
            limits,
            |args| self.check_args(args),
        )
    }

    #[doc(hidden)]
    pub fn with_batch_runner<R>(
        &self,
        limits: &Limits<'_>,
        run: impl FnOnce(&mut BatchRunner<'_, '_>) -> R,
    ) -> R {
        let mut runner = BatchRunner {
            func: self,
            limits,
            machine: eval::Machine::with_used(&self.program, limits, 0),
            scratch: eval::ScratchGuard::take(),
        };
        run(&mut runner)
    }

    /// Invokes a captured pure [`Func`] with `args` under per-element `limits`.
    pub fn apply_func(&self, func: &Func, args: &[Value], limits: &Limits<'_>) -> CallOutcome {
        let mut m = eval::Machine::with_used(&self.program, limits, 0);
        let res = m.apply(&Value::Func(func.clone()), args.to_vec(), Pos::default());
        let fuel_used = m.used;
        m.release_all();
        let result = res.map_err(eval::map_stop);
        CallOutcome { result, fuel_used }
    }

    /// Returns `true` when `func` has a non-empty effect row (`io` or `fail`),
    /// either directly or via captured effectful callables.
    pub fn func_has_effects(&self, func: &Func) -> bool {
        eval::func_has_effects(&self.program, func)
    }

    /// Steps a captured effectful [`Func`] with `args` against `journal` under `limits`.
    pub fn step_func(
        &self,
        func: &Func,
        args: &[Value],
        journal: &Journal,
        limits: &ChainLimits<'_>,
    ) -> StepOutcome {
        io::drive_step_func(&self.program, func, args.to_vec(), journal, limits)
    }
}

#[doc(hidden)]
pub struct BatchRunner<'f, 'l> {
    func: &'f CompiledFn,
    limits: &'l Limits<'l>,
    machine: eval::Machine<'f, 'l>,
    scratch: eval::ScratchGuard,
}

impl<'f, 'l> BatchRunner<'f, 'l> {
    #[inline]
    pub fn is_io(&self) -> bool {
        self.func.signature.effects.io
    }

    #[inline]
    pub fn io_error(&self) -> CallError {
        CompiledFn::io_function_error()
    }

    #[inline]
    pub fn eval_row(&mut self, args: &[Value]) -> CallOutcome {
        if let Err(error) = self.func.check_linked() {
            return CallOutcome {
                result: Err(error),
                fuel_used: 0,
            };
        }
        if self.func.signature.effects.io {
            return CallOutcome {
                result: Err(CompiledFn::io_function_error()),
                fuel_used: 0,
            };
        }
        if self.machine.has_cancel && (self.limits.cancel)() {
            self.machine.reset_for_next_row();
            self.scratch.clear();
            return CallOutcome {
                result: Err(CallError::Cancelled),
                fuel_used: 0,
            };
        }
        if let Err(error) = self.func.check_args(args) {
            self.machine.reset_for_next_row();
            self.scratch.clear();
            return CallOutcome {
                result: Err(error),
                fuel_used: 0,
            };
        }
        let row_res = self.machine.call_top_batch_row(args, &mut self.scratch);
        let fuel_used = self.machine.used;
        self.machine.reset_for_next_row();
        let result = match row_res {
            Ok(val) => Ok(eval::wrap_optional(val, self.func.signature.ret_optional)),
            Err(stop) => Err(eval::map_stop(stop)),
        };
        CallOutcome { result, fuel_used }
    }
}
