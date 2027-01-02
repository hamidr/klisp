# Upgrading

This guide lists breaking changes across `klisp`, `klisp-capi`, and
`klisp-lazyflow` releases and how to migrate host code.

## Upgrading to `0.19.0`

### `klisp`

- **`Value` container representation changes**:
  - `Value::Record` now wraps a shape-backed `RecordVal` (re-exported at the
    crate root) instead of `BTreeMap<Arc<str>, Value>`, sharing a sorted
    `Arc<[Arc<str>]>` field shape and flat `Box<[Value]>` values. Update host
    code matching `Value::Record(map)` to use `RecordVal` methods (`get`,
    `contains_key`, `len`, `is_empty`, `iter`, `keys`, `values`,
    `from_btree_map`, `to_btree_map`).
  - `Value::Tuple` now wraps `Arc<[Value]>` instead of `Arc<Vec<Value>>`.
  - `Value::Result` now wraps `Result<Arc<Value>, Arc<Value>>` instead of
    `Result<Box<Value>, Box<Value>>`, matching `Value::Option` for O(1)
    cloning.
- **Artifact format bumped to version 7 (`ARTIFACT_VERSION = 7`)**:
  - Artifacts now serialize fused `Op::CallGlobal` and `Op::TailCallGlobal`
    opcodes (`CACHE_VERSION` remains `3`).
  - Stored v6 artifacts fail `from_artifact_text*` with
    `ArtifactError::UnsupportedVersion(6)` and upgrade automatically through
    `recompile_artifact` / `recompile_artifact_with`.

### `klisp-capi`

- **`KLISP_ABI_VERSION` bumped from `18` to `19`** (tracking the `0.19.0` minor
  release and `ARTIFACT_VERSION = 7`; no C ABI or `klisp.hpp` signature
  changes).

## Upgrading to `0.18.0`

### `klisp`

- **Host-named effects, scoped `with` handlers, and core `when`/`for` (ADR-058)**:
  - New `Dialect::effect` and `EffectBuilder` (`op`, `specialized_op`) group an
    IO capability label and its operations in one builder call, automatically
    attaching the capability to every operation in the group.
  - New `(with [op fn-expr ...] body...)` scoped one-shot tail-resumptive
    handler form intercepts handled commands across pure `call`/`call_batch`,
    HOFs, tail calls, `lazy`, and stepped IO while unhandled commands fall back
    to `StepResult`.
  - `ArenaEffectRow` tracks invoked operations per capability so `with`
    discharges handled operations (and removes a capability once all its
    invoked operations are handled), failing closed across opaque `defsig` /
    `extern` boundaries and preserving escaped closure/`lazy` effects.
  - Promoted `unit`-returning, effect-polymorphic `when` and `for` macros to
    `CORE_PRELUDE` (`prelude/core.klisp`) and `prelude/standard.klisp`.
- **Artifact format bumped to version 6 (`ARTIFACT_VERSION = 6`) and `IoCache`
  bumped to version 3 (`CACHE_VERSION = 3`)**:
  - Artifacts now serialize `Op::PushWith` / `Op::PopWith`, and `IoCache`
    snapshots preserve active `HandlerFrame::With` and `CallFrame::WithScope`
    frames across host `StepResult` yields.
  - Stored v5 artifacts fail `from_artifact_text*` with
    `ArtifactError::UnsupportedVersion(5)` and upgrade automatically through
    `recompile_artifact` / `recompile_artifact_with`; stored v2 `IoCache`
    snapshots fail `IoCache::from_text` with
    `ArtifactError::UnsupportedVersion(2)` and fall back to journal replay.

### `klisp-capi`

- **`KLISP_ABI_VERSION` bumped from `17` to `18`**:
  - Added `klisp_dialect_builder_add_effect` and
    `klisp_dialect_builder_add_effect_op`, plus `-fno-exceptions`-safe
    `klisp::EffectBuilder`, `DialectBuilder::effect`, and
    `DialectBuilder::effect_op` in `klisp.hpp`.

## Upgrading to `0.17.0`

### `klisp`

- **Separate compilation and link-time chunk merging (ADR-057)**:
  - New `declare_with_externs` (`modules` feature) compiles a function against
    external `Signature`s via a lazy resolver callback (`Op::LoadExtern(u32)`).
  - New `Linker`, `LinkedBundle`, `LinkError`, and `CompiledFn::link` merge and
    rebase transitive extern dependencies into a shared deduplicated
    `Arc<ChunkSet>` at load time.
  - New `CompiledFn::externs()`, `CompiledFn::is_linked()`, and fallible
    `CompiledFn::try_to_artifact_text()` (which refuses serializing linked
    outputs whose `:expanded` source omits merged helpers).
  - Calling an unlinked `CompiledFn` fails immediately with `CallError::Body`
    naming the unresolved extern (`fuel_used == 0`).
- **Artifact format bumped to version 5 (`ARTIFACT_VERSION = 5`)**:
  - Artifacts now serialize `:externs` and `ArtifactFallbackInfo` gains
    `pub externs: Vec<(String, Signature)>`.
  - Stored v4 artifacts fail `from_artifact_text*` with
    `ArtifactError::UnsupportedVersion(4)` and upgrade automatically through
    `recompile_artifact` / `recompile_artifact_with` using `:expanded`.

### `klisp-capi`

- **`KLISP_ABI_VERSION` bumped from `16` to `17`**:
  - Added `KLISP_STATUS_LINK_ERROR` / `KLISP_ERROR_KIND_LINK`,
    `klisp_compiled_fn_is_linked`, `klisp_compiled_fn_extern_*`,
    `klisp_compiled_fn_try_to_artifact_text`, `klisp_declare_with_externs`,
    `klisp_compiled_fn_link`, and `klisp_linker_*` / `klisp_linked_bundle_*`,
    plus matching `-fno-exceptions`-safe wrappers in `klisp.hpp`.

## Upgrading to `0.16.0`

### `klisp`

- **Database and high-throughput host capabilities (ADR-050 .. ADR-056)**:
  - Host bytes-backed opaque types (ADR-050) and file-scoped visibility /
    opaque metadata `^:private`, `^:opaque`, `^:key`, `^:ord` (ADR-051).
  - First-class `bytes` type, `bytes/*` builtins, `Key::Bytes`, and
    `#klisp/bytes` EDN codec (ADR-052).
  - Host-defined IO capability tags (`CommandSig::with_io_capability`,
    `Dialect::io_capability`, `! #{cap}` in `defsig`, and
    `IoPolicy::AllowedCapabilities`; ADR-054). `Effects` now carries
    `io_untagged: bool` and `io_caps: BTreeSet<String>` alongside `io: bool`.
  - First-class `dyn`, `(result T E)`, symmetric `decode` / `encode`,
    `dyn/*` navigation, and `Dialect::opaque_dyn_codec` (ADR-055).
  - Direct flat VM fast path for pure `CompiledFn::call` and reusable-VM
    `CompiledFn::call_batch` / `call_batch_all` (ADR-056), backed by compact
    16-byte `Copy` `Op` instructions with per-chunk `ChunkPools`.
- **Breaking removals and representation changes**:
  - Removed the single-item `CompiledFn::step_batch` / `StepBatchResult` shim
    (use `step` or `step_cached`).
  - Removed the legacy journal v1 decoder, `JournalEntry.error`, and
    `Journal::push_error` (use `Journal::push_failed` with typed `Value`
    failures).
  - Removed the `step` fallback from `CompiledFn::call`: pure functions run
    directly on the flat VM fast path, and `io`-effect functions return
    `CallError::Body`.
  - `DynVal::Array` and `DynVal::Object` now store `Arc<Vec<Arc<DynVal>>>` and
    `Arc<BTreeMap<Arc<str>, Arc<DynVal>>>` so `dyn/get` and `dyn/at` run in
    O(1) without deep-cloning subtrees. Prefer `DynVal::array` /
    `DynVal::object` constructors or wrap child elements in `Arc::new`.

### `klisp-capi`

- **ABI version bumped to `16`**: `KLISP_ABI_VERSION` is now `16`, adding
  `bytes` (ADR-052), pure host functions and dialect-bound artifact loading
  (ADR-053), IO capability tags (ADR-054), `dyn` / `result` / opaque dyn
  codecs (ADR-055), and `klisp_compiled_fn_call_batch` /
  `klisp_compiled_fn_call_batch_all` (ADR-056).
- **Breaking removals**:
  - Removed `klisp_compiled_fn_step_batch`,
    `klisp_compiled_fn_step_batch_cached`, `klisp_step_batch_result*`, and the
    matching `klisp.hpp` `step_batch` wrappers (use `klisp_compiled_fn_step` /
    `step_cached`).
  - Removed `klisp_journal_push_error`, `klisp_journal_push_pipe_error`, and
    the matching `klisp.hpp` wrappers (use `klisp_journal_push_failed` /
    `Journal::push_failed`).
  - Removed superseded `klisp_type_new_map_opaque`,
    `klisp_type_new_set_opaque`, and `Type::map_opaque` / `Type::set_opaque`
    (use `klisp_type_new_map_with_key` / `klisp_type_new_set_with_key` and
    `Type::map(KeyType::...)` / `Type::set(KeyType::...)`).

## Upgrading to `0.15.0`

### `klisp`

- **Unified surface syntax v2 and `ARTIFACT_VERSION = 4` (ADR-048)**:
  - **Lists and tuples**: homogeneous lists are now written `[1 2 3]` and `[]`
    (patterns: `[]`, `[p1 ... pn]`, `[p1 ... pn & rest]` with optional `:as w`);
    fixed-arity tuples (arity >= 2) are written `(tuple a b ...)` in
    expressions and patterns (with optional `:as w`) and `^(tuple T1 T2 ...)`
    in type annotations. Legacy `'(1 2)`, `'()` / `(cons h t)` patterns, and
    `^[T1 T2]` type annotations are rejected with a `Diagnostic`.
  - **Records and maps**: `{:k v}` and bare `{}` are structural records
    exclusively, accepted uniformly across expressions, `BoundaryType::Record`,
    `BoundaryType::OpenRecord`, and `CommandType::any_record()`. Maps are
    constructed with `(hmap k1 v1 ...)` and `(hmap)`. Legacy `{"a" 1}` map
    literals are rejected with a `Diagnostic`.
  - **Transparent pure lazy expressions (`'expr`)**: `'` in expression position
    constructs a pure, memoized, transparently auto-forced lazy thunk of static
    type `T` (`Value::Lazy`), deep-forced at host and `pipe`-stage boundaries,
    with iterative VM forcing, cycle detection (`CallError::Body`), abnormal-exit
    rollback, and per-snapshot thunk-ID sharing (`:thunks`) in `IoCache`.
  - **Unified `^` / `defsig` types and removed shorthands**: inline `^`
    annotations now share `defsig`'s type grammar (function types, effect rows,
    and rigid `fn`-scoped lowercase type variables). `partial` (ADR-017) and
    `#fn` (ADR-044) are removed in favor of `(fn [...] ...)`.
  - **Uniform `kebab-case` naming**: all 16 `snake_case` builtins (`is-nil`,
    `to-float`, `get-or`, `update-or`, `from-entries`, `has-key`, `map-len`,
    `set/to-list`, `set/from-list`, `pipe/from-list`, `pipe/filter-map`,
    `pipe/flat-map`, `pipe/take-while`, `pipe/chunks-timeout`, `pipe/delay-by`,
    `pipe/for-each`), matching `PipeStage` EDN wire tags, and prelude macros
    (`if-let`, `when-let`) now use `kebab-case`.
  - **Stored artifacts**: `ARTIFACT_VERSION` moved from `3` to `4`; v3
    artifacts fail to load with `ArtifactError::UnsupportedVersion(3)` and must
    be recompiled from updated v2 source.
- **Call-graph cleanliness**: eliminated remaining recursive cycles in
  `src/io.rs` and `src/artifact.rs` (`0` unclassified cycles in
  `scripts/callgraph-gate.sh`).

### `klisp-capi`

- **ABI version bumped to `15`**: `KLISP_ABI_VERSION` is now `15` to match
  `0.15.0`. Record and open-record type/value builders now accept 0-field `{}`
  records, and lazy returns are deep-forced before crossing the C ABI boundary.

### `klisp-lazyflow`

- **Pipe boundary deep-forcing**: lazy values emitted by pipe sources or stages
  are deep-forced at the pipe boundary before entering `klisp-lazyflow`.

## Upgrading to `0.14.0`

### `klisp`

- **Breaking struct-literal fields on `Diagnostic` and `ArtifactFallbackInfo`**:
  - `Diagnostic` now carries `pub kind: DiagnosticKind` (plus `Diagnostic::kind()`
    and `Diagnostic::with_kind(...)`), covering `Syntax`, `Macro`, `ReservedName`,
    `Type`, `Contract`, `Resolver`, `Limit`, and `Host` (`#[non_exhaustive]`,
    ADR-047). Update any direct `Diagnostic { message, pos, source }` struct
    literals to include `kind`.
  - `ArtifactFallbackInfo` now carries `pub specialized_commands: Vec<String>`
    (ADR-045).
- **Compile-time literal-specialized host IO commands (ADR-045)**:
  `Dialect::specialized_command(name, resolver)` resolves a `CommandSig` per
  call site from compile-time `LiteralArg` values (`Int`, `Float`, `Bool`,
  `Text`, `Dynamic`) via `SpecializedCall`, emitting `DiagnosticKind::Host` on
  resolver errors, keeping runtime `Command` dispatch unchanged, and storing
  optional `:specialized_commands` in `ARTIFACT_VERSION = 3` artifacts (omitted
  when empty; validated by `from_artifact_text_with_dialect` and
  `recompile_artifact_with`).
- **Contract and fallback recompilation improvements (ADR-046)**:
  - `ReturnConstraint::OptionalScalar` accepts scalar types (`int`, `float`,
    `bool`, `text`) and `(option T)` for those four scalar types.
  - `Dialect::with_meta_contract(resolver)` selects a `SignatureContract` after
    macro expansion from `syntax/meta` (`Ok(Some(c))` overrides static
    `with_contract`, `Ok(None)` falls back, `Err(msg)` emits
    `DiagnosticKind::Contract`).
  - `recompile_artifact_with` automatically synthesizes `OpenRecord` parameter
    floors from stored `:signature` when no explicit contract or meta-contract
    is attached on the dialect, while keeping strict signature equality
    fail-closed.
- **Stack-safe iterative `Value` folding (ADR-047)**:
  `Value::try_fold_ref(&self, folder: &mut impl ValueFolder)` folds arbitrarily
  deep `Value` trees bottom-up on a heap stack without growing the call stack.
- **`Dialect::precompile_preludes` and `Dialect::is_reserved_name`**:
  Warm and validate a base dialect's shared prelude cache before cloning, and
  check whether a candidate name collides with any builtin, special form,
  prelude macro, registered command/source/pure function/specialized command,
  or `reserve_names` entry in one call.

### `klisp-lazyflow`

- **`Send`-safe `drive_pipe_io` driver**:
  Added `drive_pipe_io`, `DriveOptions`, and `PipeErrorPolicy::{JournalError,
  FailFast}` for driving pipe-IO `CompiledFn`s inside `Send` futures (such as
  `tokio::spawn`) with fail-fast structured `PipeError` propagation.

### `klisp-capi`

- **ABI version bumped to `14`**: `KLISP_ABI_VERSION` is now `14` to match the
  `0.14.0` release line; no existing C symbols were removed or changed.

## Upgrading to `0.13.0`

### `klisp`

- **Implicit `do` in binding and branch forms (ADR-040)**:
  `fn`, `defn`, `let`, `loop`, and prelude macros (`when`, `unless`, `with`,
  `try`) now accept multiple body expressions, evaluating all expressions in
  order and returning the last.
- **Unified `:as` destructuring in record and tuple patterns (ADR-041)**:
  Record patterns `{:a a :as whole}` and tuple patterns `[a b :as pair]` bind
  the whole matched value alongside destructured elements across `fn`, `let`,
  `loop`, and `match`.
- **Match `:when` guards and top-level `(or ...)` patterns (ADR-042)**:
  `match` supports `pat :when guard body` (with `io`/`fail` effect propagation
  and sound non-covering exhaustiveness) and top-level `(or pat1 pat2 ...)`
  arms in `match` and `recover` (requiring identical variable sets and unified
  types). Immediately after a pattern in `match`, `:when` is now reserved as
  the guard marker (analogous to `:else` in `cond`).
- **Compile-time host metadata via `syntax/meta` (ADR-043)**:
  Top-level `(syntax/meta {:k lit ...} fn-form)` attaches validated literal
  metadata to `CompiledFn::meta() -> &BTreeMap<String, Value>` with zero
  runtime overhead and optional `:meta {...}` serialization in
  `ARTIFACT_VERSION = 3` (omitted when empty; preserved by
  `recompile_artifact`).
- **Shorthand anonymous lambdas via `#fn` (ADR-044)**:
  Valid EDN `#fn (+ % 1)` / `#fn (+ %1 %2)` desugars in the syntax reader to
  standard `(fn [__arg1 ...] ...)` lambdas with `%` and `%1`..`%16`
  placeholders (rejecting nested `#fn` and invalid placeholders).

### `klisp-capi`

- **ABI version bumped to `13`**: `KLISP_ABI_VERSION` is now `13` to match the
  `0.13.0` release line; no existing C symbols were removed or changed.

## Upgrading to `0.12.0`

### `klisp`

- **Unordered literal-keyword map patterns in `defsyntax` (ADR-035)**:
  `defsyntax` map patterns whose keys are all literal keywords (plus an
  optional `& ?rest` pair) now match input maps in any key order, reject
  duplicate keys in map patterns at macro-definition time with a `Diagnostic`,
  and support `{:key (syntax/opt ?var default-form)}` optional keys with
  definition-site hygiene. Non-keyword map patterns retain positional matching.
- **Additive host-embedding APIs (ADR-036 through ADR-039)**:
  - `declare_with_resolver`, `ResolverOptions`, and `ResolvedFn` (`modules`
    feature) for single-pass on-demand transitive helper resolution with
    per-source `max_bytes`, closure caps, and optional `allow_cycles(false)`.
  - `Dialect::pure_fn` / `pure_fn_arc` / `pure_fns`, `HostPureFn`,
    `HostCallContext`, `HostPureError`, `HostFuelExhausted`, and
    `CompiledFn::from_artifact_text_with_dialect*` for synchronous pure
    deterministic host functions. Existing `ARTIFACT_VERSION = 3` pure and `io`
    artifacts remain compatible (omitting `:host_pure_fns` when empty).
  - `Dialect::with_contract`, `SignatureContract`, `ArityConstraint`,
    `ParamConstraint`, `ReturnConstraint`, and `EffectPolicy` for compile-time
    target-function contract unification and effect enforcement.
  - `ArtifactFallbackInfo`, `artifact_fallback_info*`,
    `ArtifactRecompileError`, and `recompile_artifact*` for version-agnostic
    metadata inspection and fail-closed effectful artifact recompilation.

### `klisp-capi`

- **ABI version bumped to `12`**: `KLISP_ABI_VERSION` is now `12` to match the
  `0.12.0` release line; no existing C symbols were removed or changed.

## Upgrading to `0.11.0`

### `klisp`

- **`io`, `macros`, and `pipe` promoted to core (ADR-034)**: remove `"io"`,
  `"macros"`, and `"pipe"` from your `klisp` dependency's `features = [...]`
  list in `Cargo.toml`. They are now always compiled with zero extra
  dependencies. Only `"modules"`, `"include"`, and `"fs-loader"` remain
  optional features.

### `klisp-capi`

- **ABI version bumped to `11`**: `KLISP_ABI_VERSION` is now `11`.
- **`io`, `macros`, and `pipe` always enabled (ADR-033, ADR-034)**:
  `KLISP_FEATURE_IO`, `KLISP_FEATURE_MACROS`, and `KLISP_FEATURE_PIPE` (and
  their `KLISP_FEATURE_BIT_*` constants) are removed because those APIs are
  always present in default builds. Remove `#ifdef KLISP_FEATURE_IO`,
  `KLISP_FEATURE_MACROS`, and `KLISP_FEATURE_PIPE` guards from host C/C++ code
  and drop `io`/`macros`/`pipe` from `KLISP_FEATURES` in CMake.

## Upgrading to `0.10.0`

### `klisp`

- **`Value` implements `Drop` (ADR-032)**: dropping a value nested
  arbitrarily deep no longer recurses, so it cannot overflow the stack. Rust
  forbids moving a field out of a type that implements `Drop`, so a pattern
  that binds a value's payload by move, such as
  `let Value::Text(s) = value else { .. }` or
  `match result { Ok(Value::List(items)) => .., .. }`, no longer compiles
  (`E0509`). To take a collection by value, use the new
  `Value::into_list`, `Value::into_record`, `Value::into_map` and
  `Value::into_set`: each returns `Some(payload)` for its variant and `None`
  for any other, and a list or record the value owned alone stays owned
  alone, so in-place updates on it stay cheap. For any other payload, match
  on a reference (`let Value::Text(s) = &value`, `Value::List(ref items)`)
  and clone what you keep; cloning a payload is a reference-count bump.
  `klisp-lazyflow` has no API change.
- **`Syntax` implements `Drop` (ADR-032)**: dropping a `Syntax` tree nested
  arbitrarily deep no longer recurses, so it cannot overflow the stack.
  Because `Syntax` implements `Drop`, moving `node.kind` out of a `Syntax`
  by value (such as `match node.kind { ... }` or `let Syntax { kind, .. } = node`)
  no longer compiles (`E0509`). Match on `&node.kind`, or take ownership of
  `SyntaxKind` with `Syntax::into_kind` (`SyntaxKind` itself does not
  implement `Drop`). `Syntax` now also implements `std::fmt::Display`
  (matching `format_syntax`).
- **`BoundaryType` and `CommandType` implement `Drop` (ADR-032)**: dropping a
  `BoundaryType` or `CommandType` nested arbitrarily deep no longer recurses,
  so it cannot overflow the stack. Because both types implement `Drop`, moving
  payloads out of them by pattern (such as
  `let BoundaryType::List(inner) = ty` or
  `let CommandType::Record(fields) = ct`) no longer compiles (`E0509`). Match
  on a reference (`let BoundaryType::List(inner) = &ty`) and clone what you
  keep. `CommandType` now also implements `std::fmt::Display`.
- **Stored text has no nesting limit (ADR-032)**: journal, artifact, IO
  cache and value text are read by klisp's own reader for the EDN subset
  klisp writes, in linear time and on a bounded stack, so values nested at
  any depth are read. `ValueTextError::TooDeep`, `JournalError::TooDeep` and
  `ArtifactError::TooDeep` are removed; drop those match arms.
  `SourceLimits::max_nesting` is a source rule now: stored text keeps only
  `max_bytes`. **Decoded values may be deeper than
  before: walk them iteratively** (a work list, not recursion), or a value a
  host walks by recursion can overflow its stack.
- **Stored text outside the subset klisp writes is a parse error**: a
  discard (`#_`) or a tag other than `#klisp/key` is now
  `Parse("InvalidTag")` (a discard used to be skipped, and other tags were
  `InvalidFormat("unsupported value form")`); `\return` is
  `Parse("InvalidChar")` (it read as a carriage return); hex (`0x10`), radix
  (`2r101`), ratio (`1/2`) and `+`-signed (`+5`) numbers are
  `Parse("InvalidNumber")` (the first, second and fourth read as integers,
  ratios were `InvalidFormat`). `#klisp/key` must be followed by a string;
  anything else is `Parse("InvalidTag")`. Every other text klisp could read
  reads the same; text that was already invalid is still refused, though
  its error can differ (a radix-looking token is `InvalidNumber`, not
  `InvalidRadix`, and an unsupported tag is reported before any later
  error).
- **Compile-time local-slot limit (`65,535` simultaneous locals)**: a single
  compiled function (or partial wrapper) exceeding `u16::MAX` simultaneous
  local slots now returns a compile-time `Diagnostic` instead of saturating
  slot indices. Sequential scopes continue to reuse slots.

## Upgrading to `0.9.0`

### `klisp`

- **`Diagnostic.source` field added (ADR-029)**: `Diagnostic` now carries a
  public `source: Option<String>` field (alongside `Diagnostic::with_source`)
  for compile-time source attribution across `declare_with_helpers`,
  `declare_module`, and `include`d files in `declare_with` / `free_symbols`.
  Downstream code constructing `Diagnostic { message, pos }` as a struct
  literal must supply `source: None` (or `source: Some(...)`); destructuring
  patterns must match `source` or use `..`.

### `klisp-lazyflow`

- **`PipeLimits.budget` field added (ADR-030)**: `PipeLimits` now carries a
  public `budget: Option<Arc<dyn Budget + Send + Sync>>` field for attaching a
  shared host memory budget. Struct-literal callers must supply `budget: None`
  or spread `..PipeLimits::new()` / `..PipeLimits::default()`. Prefer builder
  methods (`PipeLimits::new().with_budget(...)` or
  `PipeLimits::new().with_max_memory_bytes(...)`).
- **`with_max_memory_bytes` is now pipe-wide**: previously `max_memory_bytes`
  allocated an isolated `ByteCapBudget` per element evaluation. It now enforces
  a single pipe-wide budget across `lazyflow` buffering operators, `collect`,
  per-element VM allocations, `Fold`/`Scan` accumulators, and `eval_io_func`
  sub-journals.
- **`CallError::Memory` now maps to `PipeError::MemoryExceeded`**: previously
  VM memory exhaustion in a pipe stage returned a string `PipeError::Custom`.
  All memory-exhaustion paths, including VM (`CallError::Memory`), `lazyflow`
  0.15 operators and `collect`, and accumulator/sub-journal (`BudgetGuard`)
  accounting, now return `PipeError::MemoryExceeded`, with VM and
  accumulator/sub-journal exhaustion also cancelling `PipeLimits::cancel`.
  Update any callers or tests that matched the old custom error string to match
  `PipeError::MemoryExceeded`.
