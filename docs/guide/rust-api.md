# Rust API Reference

This page summarizes the public Rust API for embedding `klisp` in a host
application. For full type signatures and rustdoc comments, run
`cargo doc --all-features --open` or visit [docs.rs/klisp](https://docs.rs/klisp).

## Compilation entry points

- `declare(name, source) -> Result<CompiledFn, Diagnostic>`: compile a single
  function with the default empty `Dialect`.
- `declare_with(dialect, name, source) -> Result<CompiledFn, Diagnostic>`:
  compile a single function using a configured `Dialect`.
- `declare_module(dialect, name, source) -> Result<Module, Diagnostic>`
  (`modules` feature): compile a multi-function module and return its exported
  boundary functions.
- `declare_with_helpers(dialect, name, source, helpers) -> Result<CompiledFn, Diagnostic>`
  (`modules` feature): compile a single target function `name` alongside
  arbitrary-order `(helper_name, helper_source)` single-function declarations
  without synthetic `(def ...)` wrapping. Helpers may cross-call, mutually
  recurse, and remain polymorphic; `name` must infer a valid host `Signature`.
  Compile-time `Diagnostic.source` and runtime `CallError::Body { source }`
  both report `name`, the offending `helper_name`, or an `include` target.
- `declare_with_resolver(dialect, options, name, source, resolver) -> Result<ResolvedFn, Diagnostic>`
  (`modules` feature): compile a single target function `name` while resolving
  free-symbol helper dependencies on demand via
  `resolver: FnMut(&str) -> Result<Option<String>, String>`. Each free symbol
  (excluding locals, builtins, registered commands, pipe sources, pure host
  functions, `name` itself,
  and already-resolved helpers) is queried at most once: `Ok(Some(src))` pulls
  the helper into the compilation unit, `Ok(None)` caches the miss so type
  checking reports `unknown symbol`, and `Err(msg)` aborts with a `Diagnostic`
  whose `Diagnostic.source` is `None` when referenced by `name` or
  `Some(helper_name)` when referenced by a helper. Individual source units are
  bounded by `dialect.source_limits().max_bytes`, while the combined closure is
  configured with `ResolverOptions` (`Default`: `allow_cycles = true`,
  `max_total_bytes = 16 * DEFAULT_MAX_SOURCE_BYTES`, `max_helpers = 256`;
  builders `with_allow_cycles(bool)`, `with_max_total_bytes(usize)`,
  `with_max_helpers(usize)`). With `with_allow_cycles(false)`, multi-function
  cycles fail with `cyclic function dependency: a -> b -> a` (`Diagnostic.source`
  set to `None` when the cycle starts at `name` or `Some(first_helper)`
  otherwise) while self-recursion remains allowed. Returns `ResolvedFn {
  compiled: CompiledFn, direct_deps: Vec<String>, transitive_deps: Vec<String>
  }` with deterministically sorted dependency lists (`transitive_deps` includes
  `direct_deps`). Compile-time diagnostics in any source unit preserve its
  `Diagnostic.source` (`name`, `helper_name`, or `include` target) and local
  `(line, col)` position.
- `declare_with_externs(dialect, name, source, resolver) -> Result<CompiledFn, Diagnostic>`
  (`modules` feature): compile a single function `name` against external
  function `Signature`s via `resolver: FnMut(&str) -> Result<Option<Signature>, String>`
  without helper source code. Referenced externs are recorded in
  `CompiledFn::externs()` and compiled as `Op::LoadExtern`; if any externs are
  referenced, `CompiledFn::is_linked()` returns `false` until linked via
  `Linker` or `CompiledFn::link`.
- `Linker` / `LinkedBundle` / `LinkError` (`modules` feature): merge one or
  more root `Arc<CompiledFn>` units (`Linker::new()`, `add(name, unit)`,
  `link(resolver)`) and their transitive `:externs` into a `LinkedBundle`
  sharing one deduplicated `Arc<ChunkSet>` and merged capability tables
  (`LinkedBundle::get(name)`, `names()`, `len()`, `is_empty()`). `LinkError`
  (`#[non_exhaustive]`) reports `MissingExtern`, `Resolver`, `Cycle`,
  `SignatureMismatch`, `CapabilityConflict`, `DuplicateRoot`, and
  `LimitExceeded`.

## Language names

- `builtin_names()`: every builtin function name this build resolves (including
  `pipe/*` builtins).
- `special_forms()`: every special form this build reads by name (`fn`,
  `let`, `if`, `match`, `defsyntax`, ... and, per feature, `def`, `defsig`,
  `deftype`, `defdata`, `include`).
- `free_symbols(dialect, source) -> Result<BTreeSet<String>, Diagnostic>`:
  discovers unbound value/function symbols referenced by a single-function
  declaration under `dialect`. Enforces `source_limits`, `expansion_limits`,
  `forbid_user_macros`, and `loader` (`include`) while skipping
  `reserve_names`. Excludes locals, special forms, `builtin_names()`,
  registered commands, pipe sources, pure host functions, in-scope `defdata` constructors
  (`include`), unevaluated `syntax/text` / `syntax/line` forms, and
  prelude-origin macro symbols, while tolerating unresolved external type hints
  and variant patterns and keeping self-recursive calls raw.

Prelude macros are not listed there: query them from
`Dialect::prelude_macro_names()`, or check whether a user-chosen name collides
with any builtin, special form, prelude macro, registered host command/source/
pure function, or `reserve_names` entry via `Dialect::is_reserved_name(name)`.

## Configuring a `Dialect`

`Dialect::new()` starts with zero commands, zero preludes, and default source
limits. Builder methods:

- `with_source_limits(SourceLimits)`: cap source byte size and nesting depth
  (`DEFAULT_MAX_SOURCE_BYTES`, `DEFAULT_MAX_NESTING`). Each open `(`, `[`,
  `{`, `#{` and each `'`, `#tag` or `#_` discard still waiting for its form
  counts one nesting level, so `''(1)` and `#_ #a (1)` are three levels deep.
  Delimiters inside strings, character literals (`\(`), and comments do not
  count. The nesting error names the line and column of the delimiter, quote,
  tag or discard that crosses the limit. The same limits bound each
  registered prelude (`macros`), so a declaration under a prelude larger
  than `max_bytes` fails with the diagnostic `prelude_macro_names` reports.
- `with_type_limits(TypeLimits)`: cap the type-arena node budget and the
  expanded tree node count copied out for public signatures, module exports
  and artifact signatures (`DEFAULT_MAX_TYPE_NODES`, default `100_000`;
  query with `Dialect::type_limits()`).
- `with_compile_budget(Arc<dyn Budget + Send + Sync>)`: charge compiler arena
  allocations (`IrArena` and `TypeArena`) during `declare_with`,
  `declare_module`, `declare_with_helpers`, `declare_with_resolver`, and
  `free_symbols` to a host
  `Budget` synchronously on the calling thread, releasing all charged bytes
  before the call returns (both on success and on error; query with
  `Dialect::compile_budget()`). Unset by default for zero accounting overhead.
- `command(CommandSig)` (`io`): register an IO command callable from klisp
  functions, introducing the `io` effect.
- `specialized_command(name, resolver)` / `specialized_command_names()`:
  register a host IO command whose `CommandSig` is resolved per call site from
  compile-time literal arguments (`SpecializedCall` with `LiteralArg::{Int,
  Float, Bool, Text, Dynamic}`). Returning `Err(msg)` emits a diagnostic at
  `call.pos` with `DiagnosticKind::Host`; returned signatures follow the same
  validation rules as `command`. Specialized commands must be called directly
  (not used as first-class values), emit the original command name at runtime,
  and are excluded from `free_symbols` and reported by `is_reserved_name`.
- `pipe_source(CommandSig)` (`pipe`): register a host stream source.
- `pure_fn(CommandSig, F)` / `pure_fn_arc(CommandSig, Arc<dyn HostPureFn>)` /
  `pure_fns() -> &[CommandSig]`: register a pure, deterministic Rust function
  callable synchronously from `CompiledFn::call` without introducing the `io`
  or `fail` effect (`Effects::is_pure()` stays true). `HostPureFn` requires
  `Send + Sync` (implemented for any
  `Fn(&[Value], &mut HostCallContext<'_>) -> Result<Value, HostPureError> + Send + Sync`).
  `CommandSig` rules match `command` (`OpenRecord` and `Any` allowed in
  parameter positions, rejected in return position; `Pipe` rejected
  everywhere), and registered names support first-class value position and
  first-class closures. Each call passes a `HostCallContext` with
  `charge_fuel(u64) -> Result<(), HostFuelExhausted>`, `fuel_remaining()`,
  `budget() -> &dyn Budget`, and `is_cancelled() -> bool`. Returning
  `HostPureError` maps to `CallError::Body` (not catchable by `recover`; hosts
  wanting recoverable errors return `Option` or a `defdata` tagged union),
  while `HostFuelExhausted` and `BudgetExceeded` convert via `From` into
  `CallError::Fuel` and `CallError::Memory`. Return values are always validated
  iteratively against the declared return `CommandType` in both debug and
  release builds, returning `CallError::Body` on mismatch. **Determinism and
  stack-safety contract:** registered `HostPureFn` implementations sit on the
  same trust boundary as `with_loader` and `Budget`; they must be pure and
  deterministic and must not recurse unboundedly on the caller's 64 KiB thread
  stack.
- `prelude(source)` / `with_core_prelude()` / `with_standard_prelude()`
  (`macros`) and `with_module_prelude()` (`modules`): register `defsyntax`
  preludes. `with_standard_prelude()` registers only the slices matching
  enabled Cargo features. Call `precompile_preludes()` once on a base dialect
  to validate and warm the compiled prelude cache; subsequent `Dialect::clone()`
  calls share that cache without re-parsing as long as `prelude()` and
  `with_source_limits()` are not called on the clone.
- `with_expansion_limits(ExpansionLimits)` (`macros`): bound macro expansion
  depth and node count (`DEFAULT_MAX_EXPANSION_DEPTH`,
  `DEFAULT_MAX_EXPANSION_NODES`).
- `forbid_user_macros(bool)` (`macros`): reject `defsyntax` in user source while
  still allowing host preludes.
- `reserve_names(names)`: `declare_with`, `declare_module` (`modules`),
  `declare_with_helpers` (`modules`), and `declare_with_resolver` (`modules`)
  refuse source that defines one of `names`
  (the top-level `name` or `helper_name`, a module `def`, `defsyntax`,
  `deftype`, `defdata` type or `Type/Variant` constructor) or binds one as a local (`let`, `loop`, `fn`
  parameter, `match` or `recover` pattern, in any pattern shape and wherever
  klisp lowers the binding form as code), written or produced by a macro. A
  binder of a reserved name that a user macro template introduces itself is
  refused too, at the template's line (or the call line for binders reaching
  lowering through another macro), when the macro is used. The diagnostic
  names the name, the source (declaration, module, or `include` target) and
  the line. Calling or passing a reserved name stays allowed, and the
  dialect's own preludes are exempt. Nothing is reserved by default.
- `with_loader(F)` (`include`) / `with_fs_loader(root)` (`fs-loader`): resolve
  `(include "name")` forms (including shared `(deftype ...)` and `(defdata ...)`
  type libraries in both `declare_module` and single-function `declare_with`
  declarations).
- `with_contract(SignatureContract)` / `contract() -> Option<&SignatureContract>`:
  attach a host signature and effect contract enforced at declare time across
  `declare_with`, `declare_with_helpers`, and `declare_with_resolver` on the
  target function `name` only (helpers remain polymorphic; `declare_module`
  ignores single-target contracts). Build a `SignatureContract::new()` with any
  combination of:
  - `with_arity(ArityConstraint)`: `Exact(usize)` or `AtLeast(usize)`.
  - `with_param(index, ParamConstraint)` / `with_all_params(ParamConstraint)`:
    `Exact(BoundaryType)`, `AnyPipe`, or `Scalar` (per-index constraints
    override `with_all_params`). Using `BoundaryType::OpenRecord` unifies as an
    open structural record row, so `{:keys [...]}` destructuring and extra field
    reads infer additional fields while preserving the contract's base fields in
    the final `Signature`.
  - `with_return(ReturnConstraint)`: `Exact(BoundaryType)`,
    `NonOptional(BoundaryType)`, `PipeRecord(BTreeMap<String, BoundaryType>)`,
    `Scalar`, or `OptionalScalar` (accepting `int`, `float`, `bool`, `text`, or
    `(option T)` for those four scalar types).
  - `with_effects(EffectPolicy)`: defaults to `EffectPolicy::new()` (allowing
    all effects; `EffectPolicy::pure()` forbids all three) with builders
    `with_io(IoPolicy::{Forbid, Allow, Require, AllowedCapabilities(BTreeSet<String>)})`,
    `with_fails(FailPolicy::{Forbid, Allow, Allowed(Vec<BoundaryType>)})`, and
    `with_pipes(PipePolicy::{Forbid, Allow})`.
    `IoPolicy::AllowedCapabilities` is fail-closed: it allows pure functions
    and IO functions where `!effects.io_untagged` and every capability in
    `effects.io_caps` is in the allowlist.
- `io_capability(name)` / `CommandSig::with_io_capability(name)`: registers
  host-defined IO capability tags (validated as klisp symbols; rejected on
  `pipe_source` and `pure_fn`).
- `effect(name, |e| e.op(...).specialized_op(...))`: registers a named host
  effect grouping an IO capability tag (`name`) and its operations via
  `EffectBuilder`. Automatically registers `name` in `io_capabilities` and
  attaches `name` to every operation registered through `EffectBuilder::op` and
  `EffectBuilder::specialized_op` (preserving any extra capabilities).
  Operations remain directly addressable by their registered names in scripts,
  `(with [op fn-expr ...] body...)` handlers, `StepResult`, and `Journal`.
  Parameter and return constraints unify during type inference so mismatches
  report source-precise `Diagnostic` positions at the offending expression;
  effect policies check after effect-row generalization.
- `with_meta_contract(F)`: select a `SignatureContract` dynamically after macro
  expansion from the target function's collected `syntax/meta` map
  (`Fn(&BTreeMap<String, Value>) -> Result<Option<SignatureContract>, String> +
  Send + Sync + 'static`). Returning `Ok(Some(c))` overrides any static
  `with_contract`, `Ok(None)` falls back to `with_contract`, and `Err(msg)`
  fails declaration with `DiagnosticKind::Contract`.

```rust
use klisp::{
    declare_with, ArityConstraint, BoundaryType, CommandSig, CommandType, Dialect, EffectPolicy,
    FailPolicy, IoPolicy, ParamConstraint, PipePolicy, ReturnConstraint, SignatureContract,
};
use std::collections::BTreeMap;

let event_base = BoundaryType::open_record(BTreeMap::from([
    ("entity".to_string(), BoundaryType::Int),
    ("event".to_string(), BoundaryType::Text),
]));
let contract = SignatureContract::new()
    .with_arity(ArityConstraint::Exact(1))
    .with_param(0, ParamConstraint::Exact(event_base))
    .with_return(ReturnConstraint::Exact(BoundaryType::Unit))
    .with_effects(
        EffectPolicy::new()
            .with_io(IoPolicy::Require)
            .with_fails(FailPolicy::Forbid)
            .with_pipes(PipePolicy::Forbid),
    );

let dialect = Dialect::new()
    .command(CommandSig::new(
        "log!",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::unit(),
    ))
    .with_contract(contract);
assert!(dialect.contract().is_some());

let compiled = declare_with(
    &dialect,
    "on_signup",
    r#"(fn [{:keys [event email]}] (log! (str event ":" email)))"#,
)
.expect("trigger satisfies contract");
assert_eq!(
    compiled.signature().params,
    vec![BoundaryType::open_record(BTreeMap::from([
        ("email".to_string(), BoundaryType::Text),
        ("entity".to_string(), BoundaryType::Int),
        ("event".to_string(), BoundaryType::Text),
    ]))]
);
assert!(compiled.signature().effects.io);

let pure_err = declare_with(&dialect, "noop", "(fn [ev] unit)").unwrap_err();
assert!(pure_err.message.contains("io"));

let type_err = declare_with(&dialect, "bad_event", "(fn [ev]\n  (log! (+ (:event ev) 1)))")
    .unwrap_err();
assert_eq!(type_err.pos.map(|p| p.line), Some(2));
```

## Running compiled functions

`CompiledFn` exposes:

- `name() -> &str` and `signature() -> &Signature` (where `Signature::effects`
  is an `Effects { io: bool, io_untagged: bool, io_caps: BTreeSet<String>,
  fails: Vec<BoundaryType> }` with `Effects::is_pure()` and
  `Signature::effects_text()`)
- `externs() -> &[(String, Signature)]`, `is_linked() -> bool`, and
  `link(resolver) -> Result<CompiledFn, LinkError>` (`modules` feature):
  inspect unresolved extern dependencies from `declare_with_externs` and link
  a single function against its transitive dependencies. Calling an unlinked
  function fails immediately with `CallError::Body`.
- `meta() -> &BTreeMap<String, Value>`: compile-time literal metadata attached
  by a top-level `(syntax/meta {:k lit ...} (fn ...))` wrapper (empty when
  absent). Keyword keys are stored without the leading `:`, keyword values are
  stored as `Value::Text` without `:`, and the wrapper is stripped before
  bytecode emission with zero runtime overhead.
- `call(args: &[Value], limits: &Limits) -> CallOutcome`: run a function without
  `io` under fuel, recursion depth, memory, and cooperative cancellation
  (`Budget` / `Unlimited`). An unhandled `fail` value returns
  `Err(CallError::Failed(Value))`; runtime errors (`Arity`, `ArgType`, `Fuel`,
  `Cancelled`, `Memory`, `Steps`, `ResultType`, `Journal`, `Body`) stay
  separate `CallError` variants outside effect rows and cannot be caught by
  `recover` or intercepted by `finally`. Pure functions execute directly on the
  shared flat VM fast path without `Journal`/`IoCache` setup or `step`
  fallback.
- `call_batch(rows, limits) -> BatchCallOutcome` (fail-fast, returning
  `Result<Vec<Value>, BatchRowError>` and `total_fuel_used`) and
  `call_batch_all(rows, limits) -> Vec<CallOutcome>` (continue-on-error):
  evaluate a pure function across a batch of rows on one reusable VM, resetting
  fuel and memory per row while checking `limits.cancel` across the batch.
- `step`, `step_cached` (`io`): drive `io`-effect workflows under
  `ChainLimits` with `Journal` and `IoCache`. Hosts record successful command
  results with `Journal::push(command, args, value)` and typed failures (such as
  `defdata` `Value::Variant` values, `text` messages, or pipe-stage failures) with
  `Journal::push_failed(command, args, value)`.
- `apply_func` and `step_func`: invoke first-class `Func` callbacks
  captured inside `(pipe T)` blueprints under explicit limits.

## Thread stack size

All compiler passes, stored-text codecs, and runtime/value walks (outside
`pipe` runtime drivers) run iteratively on bounded call stacks, enforced by the
call-graph gate (ADR-032). In release builds, any input within the configured
`SourceLimits`, `TypeLimits`, fuel, and call-depth limits completes or returns
a `Diagnostic` or `CallError` on a host thread stack of **64 KiB**
(`KLISP_MIN_STACK_BYTES = 65536` in `klisp-capi`, measured on macOS arm64 at a
16 KiB release peak, doubled and rounded up to a whole 64 KiB page).

Unoptimized and sanitizer builds need larger frames:

- **Debug builds:** `3x` (`192 KiB`, `KLISP_MIN_STACK_DEBUG_MULTIPLIER = 3`;
  measured debug peak `80 KiB`).
- **ASan/UBSan builds:** `4x` (`256 KiB`, `KLISP_MIN_STACK_ASAN_MULTIPLIER = 4`;
  measured Release+ASan peak `48 KiB`, Debug+ASan peak `96 KiB`).

Each level of callback re-entry (a loader, resolver, cancel, budget, or pure
host function callback that re-enters klisp on the same thread) needs another
stack slice of that size.
Raising `SourceLimits::max_nesting` beyond `DEFAULT_MAX_NESTING` deepens source
parsing in `clojure-reader` and voids this bound.

## Values and types

- `Value`: runtime values (`Int`, `Float`, `Bool`, `Text`, `Bytes`, `Dyn`,
  `Unit`, `Nil`, `Some`, `Result` via `Value::ok`/`Value::err`, `List`,
  `Tuple`, `Record`, `Variant` via `Value::variant`, `Opaque`, `Map`, `Set`,
  `Func`, `Pipe`, etc.). `DynVal::from_json` / `from_json_with` / `to_json`
  provide iterative RFC 8259 JSON parsing and serialization under `SourceLimits`.
- `Value::to_edn_text() -> String`,
  `Value::from_edn_text(text) -> Result<Value, ValueTextError>` and
  `Value::from_edn_text_with(text, limits)`: the EDN text form of a value,
  the same text a `Journal` stores for command arguments and results, so
  hosts and journals share one form. Records are `{:field v}` (or `{}` when
  empty), maps `(hmap k v ...)` (or `(hmap)` when empty), sets `#{...}`,
  options `nil` and `(some v)`, tuples `(tuple a b)`, variants
  `(variant "Enum" "Tag" payload)`, byte buffers `#klisp/bytes "<base64>"`,
  host opaque values `#klisp/opaque ["Tag" "<base64>"]`, and unit `unit`.
  Functions and pipes are
  written as `nil`; non-finite floats are refused on read. Reading takes
  exactly one value form and refuses oversized (`SourceLimits::max_bytes`),
  malformed, or non-value text with a `#[non_exhaustive]` `ValueTextError`.
- **Compile-time local-slot limit**: each compiled function supports at most
  `65,535` (`u16::MAX`) simultaneous local slots; sequential scopes reuse slots,
  and exceeding the limit returns a compile-time `Diagnostic`.
- `BoundaryType`: boundary types for `Signature` (`Int`, `Float`, `Bool`,
  `Text`, `Bytes`, `Dyn`, `Unit`, `Option`, `Result`, `List`, `Tuple`, `Map`,
  `Set`, closed `Record`, parameter-position `OpenRecord`, nominal tagged union
  `Enum` via `BoundaryType::enum_type`, host `Opaque`, script `ScriptOpaque`,
  and `Pipe`).
- `Dialect::opaque_dyn_codec` / `opaque_dyn_codec_arc`: registers a
  `HostDynCodec` (`decode(&DynVal)` + `encode(&[u8])`) for a registered host
  opaque type so `(decode ...)` and `(encode ...)` handle records with opaque
  fields and rebind cleanly in `from_artifact_text_with_dialect*`.
- `KeyType`: scalar and nominal key types (`Int`, `Bool`, `Text`, `Bytes`,
  `Opaque`, `ScriptOpaque`, `Enum`) for `BoundaryType::Map`,
  `BoundaryType::Set`, and `CommandType::Map`.
- `CommandType` (`io`): command parameter and return types (`Scalar`,
  `CommandType::unit()`, `CommandType::enum_type(name, variants)`, closed
  `Record`, parameter-position `OpenRecord` / `CommandType::any_record()`,
  parameter-position `Any`, lists, maps, options, tuples).

```rust
use klisp::{Key, Value};

let v = Value::map([(Key::Int(1), Value::some(Value::text("a")))]);
let text = v.to_edn_text();
assert_eq!(text, r#"(hmap 1 (some "a"))"#);
assert_eq!(Value::from_edn_text(&text), Ok(v));
```

## Artifacts and version-agnostic fallback

Compiled functions serialize to inspectable plain-text bytecode artifacts:

- `CompiledFn::to_artifact_text() -> String`
- `CompiledFn::try_to_artifact_text() -> Result<String, ArtifactError>`:
  serialize a standalone or unlinked function to artifact v5 (including
  `:externs` when present), returning `ArtifactError::InvalidFormat` on linked
  outputs whose `:expanded` source omits merged helpers.
- `CompiledFn::from_artifact_text(text) -> Result<CompiledFn, ArtifactError>`
- `CompiledFn::from_artifact_text_with(text, limits) -> Result<CompiledFn, ArtifactError>`
- `CompiledFn::from_artifact_text_with_dialect(dialect, text) -> Result<CompiledFn, ArtifactError>`
- `CompiledFn::from_artifact_text_with_dialect_and_limits(dialect, text, limits) -> Result<CompiledFn, ArtifactError>`:
  bind pure host functions and host opaque types from `dialect` and verify that
  recorded command signatures (including IO capability tags) still match
  `dialect`.
- `artifact_expanded_text(text)` / `artifact_expanded_text_with(text, limits)`:
  extract the embedded macro-free expanded source from an artifact without
  decoding bytecode, allowing hosts to recompile stored artifacts across
  bytecode format upgrades.
- `artifact_fallback_info(text) -> Result<ArtifactFallbackInfo, ArtifactError>`
  / `artifact_fallback_info_with(text, limits) -> Result<ArtifactFallbackInfo, ArtifactError>`:
  extract `ArtifactFallbackInfo { expanded, signature, commands, pipe_sources,
  host_pure_fns, externs }` without decoding bytecode chunks or enforcing the current
  artifact `:version`, so hosts can inspect a stale-version artifact's required
  capabilities and extern signatures before recompiling.
- `recompile_artifact(dialect, name, text) -> Result<CompiledFn, ArtifactRecompileError>`
  / `recompile_artifact_with(dialect, name, text, limits) -> Result<CompiledFn, ArtifactRecompileError>`:
  recompile a stored artifact across bytecode versions by extracting
  `ArtifactFallbackInfo`, validating up front that `dialect` supplies every
  recorded entry in `commands`, `pipe_sources`, and `host_pure_fns` with an
  identical `CommandSig` (plus every name in `specialized_commands`), compiling
  `:expanded` (supplying any recorded `:externs` signatures standalone without
  helper sources when `modules` is enabled) against a clone of `dialect`
  with preludes stripped and `forbid_user_macros(true)` applied (so prelude
  edits since declaration cannot alter `:expanded`), automatically synthesizing
  `ParamConstraint::Exact(BoundaryType::OpenRecord(..))` floors from stored
  `OpenRecord` parameters when `dialect` has no explicit contract or
  meta-contract attached, and failing closed if the recompiled `Signature`
  differs from the stored `:signature`.
- `ArtifactRecompileError` (`#[non_exhaustive]`): `Artifact(ArtifactError)`,
  `MissingCapability { kind, name }`,
  `CapabilityMismatch { kind, name, expected, found }`, `Compile(Diagnostic)`,
  and `SignatureMismatch { stored, recompiled }`. Hosts that intentionally
  accept signature changes can compose `artifact_fallback_info_with` and
  `declare_with` directly.

Artifacts omit `:host_pure_fns` and `:specialized_commands` when empty
(preserving backwards compatibility with existing v3 artifacts) and serialize
them when non-empty. Loading an artifact that references pure host functions or
specialized commands with `from_artifact_text` or `from_artifact_text_with` fails
with `ArtifactError::InvalidFormat`; use `from_artifact_text_with_dialect` or
`from_artifact_text_with_dialect_and_limits` to validate every required
capability against `dialect`.

Similarly, artifacts omit `:meta` when `CompiledFn::meta()` is empty and
serialize `:meta {...}` when non-empty. `CompiledFn::from_artifact_text`
restores `meta()` directly, and `recompile_artifact` preserves `meta()` across
bytecode versions because `:expanded` retains the top-level `(syntax/meta ...)`
wrapper.

```rust
use klisp::{declare, declare_with, recompile_artifact, CompiledFn, Dialect, Value};

let dialect = Dialect::new().prelude(
    r#"(defsyntax role-fn
         ([{:role ?r :monotone (syntax/opt ?m false) :fn ?f}]
          (syntax/meta {:role ?r :monotone ?m} ?f)))"#,
);

let tagged = declare_with(
    &dialect,
    "inc",
    "(role-fn {:role :agg :fn (fn [x] (+ x 1))})",
)
.expect("tagged function compiles");
assert_eq!(tagged.meta().get("role"), Some(&Value::text("agg")));
assert_eq!(tagged.meta().get("monotone"), Some(&Value::Bool(false)));

let text = tagged.to_artifact_text();
assert!(text.contains(":meta "));

let restored = CompiledFn::from_artifact_text(&text).expect("restores :meta");
assert_eq!(restored.meta(), tagged.meta());

let stale = text.replacen(":version 6", ":version 3", 1);
let recompiled = recompile_artifact(&Dialect::new(), "inc", &stale)
    .expect("recompiles with preserved metadata");
assert_eq!(recompiled.meta(), tagged.meta());
assert_eq!(recompiled.signature(), tagged.signature());

let plain = declare("id", "(fn [x] (+ x 1))").expect("plain function compiles");
assert!(plain.meta().is_empty());
assert!(!plain.to_artifact_text().contains(":meta"));
```

```rust
use klisp::{
    declare_with, ArtifactError, BoundaryType, CommandSig, CommandType, CompiledFn, Dialect,
    HostCallContext, HostPureError, Limits, Value, DEFAULT_FUEL,
};

let sig = CommandSig::new(
    "text/byte_len",
    vec![CommandType::Scalar(BoundaryType::Text)],
    CommandType::Scalar(BoundaryType::Int),
);
let dialect = Dialect::new().pure_fn(
    sig,
    |args: &[Value], ctx: &mut HostCallContext<'_>| {
        ctx.charge_fuel(1)?;
        match args {
            [Value::Text(s)] => Ok(Value::Int(s.len() as i64)),
            _ => Err(HostPureError::new("expected text")),
        }
    },
);

let compiled = declare_with(&dialect, "measure", "(fn [s] (+ 1 (text/byte_len s)))")
    .expect("pure host function compiles");
assert!(compiled.signature().effects.is_pure());

let limits = Limits::unbounded(DEFAULT_FUEL);
let out = compiled
    .call(&[Value::text("klisp")], &limits)
    .result
    .expect("pure call succeeds");
assert_eq!(out, Value::Int(6));

let artifact = compiled.to_artifact_text();
assert!(matches!(
    CompiledFn::from_artifact_text(&artifact),
    Err(ArtifactError::InvalidFormat(_))
));
let reloaded = CompiledFn::from_artifact_text_with_dialect(&dialect, &artifact)
    .expect("reloads with matching dialect");
assert_eq!(
    reloaded.call(&[Value::text("klisp")], &limits).result,
    Ok(Value::Int(6))
);
```

When a bytecode format upgrade causes `CompiledFn::from_artifact_text` to
return `ArtifactError::UnsupportedVersion`, inspect the artifact's recorded
capabilities with `artifact_fallback_info` and recompile it against the current
host `Dialect` with `recompile_artifact`:

```rust
use klisp::{
    artifact_fallback_info, declare_with, recompile_artifact, ArtifactError,
    ArtifactRecompileError, BoundaryType, CommandSig, CommandType, CompiledFn, Dialect,
};

let dialect = Dialect::new().command(CommandSig::new(
    "log!",
    vec![CommandType::Scalar(BoundaryType::Text)],
    CommandType::unit(),
));

let compiled = declare_with(&dialect, "notify", r#"(fn [msg] (log! msg))"#)
    .expect("effectful function compiles");
let stale = compiled.to_artifact_text().replacen(":version 6", ":version 3", 1);

assert_eq!(
    CompiledFn::from_artifact_text(&stale).unwrap_err(),
    ArtifactError::UnsupportedVersion(3)
);

let info = artifact_fallback_info(&stale).expect("fallback metadata parses across versions");
assert!(info.signature.effects.io);
assert_eq!(info.commands.len(), 1);
assert_eq!(info.commands[0].name, "log!");

let recompiled = recompile_artifact(&dialect, "notify", &stale)
    .expect("recompiles against matching dialect");
assert_eq!(recompiled.signature(), compiled.signature());

let missing = recompile_artifact(&Dialect::new(), "notify", &stale).unwrap_err();
assert!(matches!(
    missing,
    ArtifactRecompileError::MissingCapability { kind: "command", ref name } if name == "log!"
));
```

Artifact, `Journal`, `IoCache` and `Value` text loaders (the `from_text`,
`from_artifact_text`, `artifact_expanded_text`, `artifact_fallback_info` and
`from_edn_text` families) read the EDN subset klisp writes with klisp's own reader, on a
bounded stack and in linear time. They apply `SourceLimits::max_bytes`, and
values in stored text are read at any depth: walk the values you get back
iteratively, since a value may nest deeper than a recursive walker in your
host can follow. Until ADR-032 T9, T10 and T18 land, the boundary types, command
types and patterns of an artifact still nest at most
`SourceLimits::max_nesting` brackets deep, and pipes in an IO cache nest
inside one another at most that many levels. Text outside the subset (a
discard `#_`, a tag other than `#klisp/key`, `\return`, a hex, radix, ratio
or `+`-signed number) is a `Parse` error.

## Host parser composition

For hosts that embed klisp forms inside a larger grammar (for example a schema
or query language):

- `scan_balanced_form(input, start, limits)`: locate the balanced end of a
  klisp form in a larger buffer without running the full compiler.
- `inspect_form(source, limits) -> Result<FormInfo, Diagnostic>`: inspect a
  form's head and shape before macro expansion.
- `Diagnostic`: structured compile error carrying `message`, optional local
  source position (`pos: Option<Pos>`), optional source attribution
  (`source: Option<String>`, settable with `Diagnostic::with_source`), and
  structured category (`kind: DiagnosticKind`, readable via `Diagnostic::kind()`
  and settable with `Diagnostic::with_kind`, covering `Syntax`, `Macro`,
  `ReservedName`, `Type`, `Contract`, `Resolver`, `Limit`, and `Host`), plus
  offset framing helpers (`with_base_pos`, `render_with_base`) so host parsers
  can map klisp spans back to the outer document. `source` is `Some(...)` for
  errors in `declare_with_helpers`, `declare_with_resolver` (except resolver
  errors or cycles originating in the target function itself), `declare_module`,
  and `include`d files in `declare_with` / `free_symbols`, and `None` for
  single-source main-body errors.
- `Value::try_fold_ref(&self, folder: &mut impl ValueFolder) -> Result<F::Out, F::Err>`:
  iteratively folds any `Value` bottom-up on a heap stack (backed by the crate's
  internal traversal engine) so hosts can convert arbitrarily deep values into
  domain types on small thread stacks without recursion or stack overflow.
  Returning `Err` from any `ValueFolder` method aborts traversal immediately.

## Spec suite for hosts (`klisp-spec`)

Hosts that embed klisp can add `klisp-spec` as a dev-dependency (in its own
workspace under `klisp-spec/`) to test their own `*.spec.klisp` files against
their host `Dialect`:

- `klisp_spec::run(&dialect, dir) -> io::Result<Report>`: discovers
  `**/*.spec.klisp`, runs every `deftest` under default fuel and memory limits,
  and returns structured `FileReport` / `TestReport` / `Failure` results.
- `klisp_spec::harness(&dialect, dir) -> ExitCode`: drop-in `main()` for a
  `harness = false` Cargo integration test (one `cargo test` entry per
  `deftest`, named `file::deftest`, supporting `--list`, `--exact`, `--skip`).
- `klisp_spec::run_docs(&dialect, path)` / `docs_harness(&dialect, path)`:
  checks `klisp` fenced code blocks in Markdown files (`deftest` blocks run,
  other blocks declare as modules, `klisp no-run` skips).
- `klisp_spec::coverage(&dialect, dir)` / `coverage_harness(&dialect, dir)`:
  checks that every builtin, special form, and prelude macro is written in a
  spec or listed with a reason in `uncovered.txt`.
- Spec authoring notes: `(is (= <literal> expr))` compares expected literals
  built in Rust (including `char`, `(some <literal>)`, and polymorphic empties
  `nil`, `[]`, `{}`, `#{}`) against `Value` equality without calling klisp's
  `=`; `(refused? "<substring>" "<source>")` matches diagnostic containment
  (prefer specific phrases over short substrings); `(requires pipe)` at the
  top of a file skips it on builds without `pipe`.
