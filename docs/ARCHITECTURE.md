# klisp Architecture Guide

klisp is an embeddable, statically typed, pure Clojure-flavored Lisp for Rust,
C, and C++ hosts. Source text is parsed with `clojure-reader`, optionally
macro-expanded, lowered to an arena-backed core IR (`ir.rs`), inferred with
Hindley-Milner type inference over an interned `TypeArena` (`types.rs`),
compiled iteratively to stack bytecode, and executed on a bounded VM.

This document is split into three parts:

1. **Map**: crate and module layout, compilation and execution pipeline, and
   Cargo feature boundaries.
2. **Contracts**: purity, determinism, resource budgets, type soundness,
   artifact serialization, and IO replay guarantees.
3. **Reference**: per-module responsibilities, test suites, and design records.

For *why* a decision was made, see the ADRs in [`docs/architecture/`](architecture/)
and [`docs/TRACKER.md`](TRACKER.md). For *what* features exist, see
[`docs/product/PRD-001-klisp.md`](product/PRD-001-klisp.md) and
[`docs/guide/`](guide/index.md).

---

# Part 1: Map

## Compilation and Execution Pipeline

```
source text
  |
  v
syntax.rs       (EDN parsing via clojure-reader, SourceLimits, scan_balanced_form, inspect_form)
  |
  v  [optional: include / fs-loader]
module.rs       (include resolution with cycle detection and cumulative SourceLimits)
  |
  v  [optional: macros]
macros.rs       (hygienic defsyntax expansion under ExpansionLimits -> macro-free source)
  |
  v
lower.rs        (EDN forms -> arena-backed core IR in ir.rs: fn, let, loop/recur, 'expr lazy, match, lists, tuples, records, hmap, sets, deftype, defdata, unified ^ hints)
  |
  v
typer.rs        (Hindley-Milner inference over TypeArena in types.rs, row polymorphism, TypeLimits, boundary Signature validation)
  |
  v
bytecode.rs     (core IR -> stack bytecode chunks, constant pool, jump/tail-call/loop opcodes, u16::MAX local-slot check)
  |
  +--> artifact.rs  (plain-text bytecode + expanded source serialization/deserialization via stored_text.rs)
  |
  v
eval.rs         (stack bytecode VM under budget.rs: fuel, depth, memory, cooperative cancellation)
  |
  v  [optional: io / pipe]
io.rs           (StepResult, Journal replay, IoCache continuation snapshots, PipeTerminal)
```

## Crate and Workspace Structure

- **`klisp`** (root crate): standalone MIT library with two runtime dependencies
  (`clojure-reader` and `imbl`). `io`, `pipe`, and `macros` are always included
  in core; multi-file capabilities (`modules`, `include`, `fs-loader`) are
  gated by Cargo features so hosts pay only for what they enable (ADR-004,
  ADR-034).
- **`klisp-lazyflow/`**: separate companion crate (excluded from the published
  `klisp` crate) that lowers `(pipe T)` `PipeVal` and `PipeTerminal` blueprints
  onto `lazyflow` `Pipe<Value>` streams on Tokio (ADR-009, ADR-011, ADR-014,
  ADR-030).
- **`klisp-capi/`**: separate workspace crate exposing a C11 ABI
  (`include/klisp.h`), header-only C++20 RAII wrapper (`include/klisp.hpp`),
  and CMake package with `KLISP_ABI_VERSION` and panic guards, including `io`,
  `macros`, and `pipe` blueprints/callbacks with zero Tokio dependency
  (ADR-031, ADR-033, ADR-034, ADR-053 .. ADR-056).
- **`klisp-spec/`**: specification test runner for `.klisp` spec suites
  (ADR-023).

## Feature Boundaries

- Core (zero features) includes pure functions (`declare` / `declare_with` ->
  `CompiledFn::call`, `call_batch`, `call_batch_all`), `io` host commands /
  `Journal` / `IoCache` / `step` / `step_cached`, `(pipe T)` stream blueprints
  and `apply_func` / `step_func`, and `defsyntax` pattern macros /
  `STANDARD_PRELUDE` (ADR-034, ADR-056). `CompiledFn::expanded()` (ADR-002,
  ADR-010, ADR-015).
- `include` and `fs-loader` add `(include "name")` via host callbacks or
  root-confined filesystem loading (ADR-003).
- `modules` adds multi-function `declare_module` with mutual recursion and
  boundary-only exports (ADR-003).

---

# Part 2: Contracts

## Purity and Determinism

- Scripts cannot perform ambient IO, read clocks, generate randomness, or
  mutate shared state.
- Collections (`Record`, `Map`, `Set`) use deterministic ordered structures
  (`BTreeMap` for records, persistent `imbl::OrdMap` / `imbl::OrdSet` for maps
  and sets), so iteration (`keys`, `vals`, `entries`, `set/to-list`) and
  serialization produce identical output on every host.
- Floating-point operations reject NaN and infinity at value boundaries.
- Transparent lazy expressions (`'expr`, ADR-048) are pure-only (`io` and
  `fail` effects are rejected at compile time), memoize on first force via
  iterative VM continuation frames (`Value::Lazy`), roll back to unevaluated
  on abnormal exit (`Fuel`, `Memory`, `Cancelled`, or `Body`), and deep-force
  before crossing host or `pipe` boundaries so forcing stays single-threaded.

## Resource Budgets

Every VM execution is bounded by `Limits` / `Budget` (`src/budget.rs`):

- **Fuel**: every bytecode step and loop/jump iteration consumes fuel.
- **Recursion depth**: non-tail calls are capped (`DEFAULT_MAX_DEPTH`); tail
  calls and `loop` / `recur` execute in O(1) stack space.
- **Memory**: allocations (strings, lists, tuples, records, variants, maps,
  sets, closures) are accounted against optional memory limits.
- **Cancellation**: cooperative cancellation is polled every
  `CANCEL_POLL_STEPS` VM steps.
- **Compile-time bounds**: `SourceLimits` bounds source bytes and reader
  nesting; `ExpansionLimits` bounds macro depth and expanded node count;
  `TypeLimits` bounds `TypeArena` node count during inference and alias
  expansion; `Budget` charges compiler arena growth on the caller thread
  (ADR-032); each compiled chunk enforces at most `65,535` (`u16::MAX`)
  simultaneous local slots.

## Stack Safety and Call-Graph Gate

- Every compiler pass, stored-text codec (`stored_text.rs`), and recursive
  runtime/type traversal (`Value`, `Syntax`, `BoundaryType`, `CommandType`
  `Drop`/`Display`/`Clone`/`Eq`) executes iteratively on bounded call stacks
  using `traverse.rs` and arena indices (ADR-032).
- `scripts/callgraph-gate.sh` inspects LLVM IR call graphs for both `klisp`
  and `klisp-capi` in CI, enforcing zero unclassified cycles.
- Release builds guarantee bounded-stack completion on a 64 KiB host thread
  stack (`KLISP_MIN_STACK_BYTES = 65536`, with `3x` debug and `4x` ASan/UBSan
  multipliers).

## Type Soundness and Boundary Signatures

- `typer.rs` performs Hindley-Milner inference with let-polymorphism,
  row-polymorphic structural records (ADR-018), and nominal `Type::Enum`
  tagged unions with type-directed exhaustive `match` (ADR-021).
- Surface `^` type annotations share one grammar with `defsig`, covering all
  boundary types (`int`, `float`, `text`, `bool`, `unit`, `option`, `list`,
  `map`, `set`, `(tuple T1 T2 ...)`, `pipe`, closed records including `{}`,
  parameter-position `open` records, and named `deftype` / `defdata` types)
  plus inline function types (`^(fn [int] int)`), effect rows, and rigid
  `fn`-scoped lowercase type variables (ADR-027, ADR-048). Top-level
  `(deftype Name TypeExpr)` aliases expand structurally during lowering with
  zero runtime or codec impact (ADR-020), while `(defdata Name Variant...)`
  declares nominal tagged unions and newtypes with `Enum/Variant` constructors
  (`Op::MakeVariant`, `PatRule::Variant`) and `Value::Variant` runtime values
  (ADR-021).
- Top-level `CompiledFn` signatures are validated against `BoundaryType`
  (scalars, `unit`, containers, closed `Record`, parameter-position
  `OpenRecord`, nominal `Enum`, optional returns, `(io T)`, and `(pipe T)`);
  internal-only types (closures, `char`, unresolved polymorphic variables,
  open-record returns) are rejected at the top-level boundary and kept private
  in `Module`s.
- Host commands and pipe sources use `CommandType` (`Scalar`,
  `CommandType::unit()`, `CommandType::enum_type(...)`, closed `Record`,
  parameter-position `OpenRecord` / `CommandType::any_record()`, and
  structured collections).

## Artifacts and Fallback

- `CompiledFn::to_artifact_text()` emits plain, inspectable text containing
  the bytecode chunks, signature, capability tables (`:commands`,
  `:pipe_sources`, and optional `:host_pure_fns`), and macro-free expanded
  source (ADR-006, ADR-037).
- `artifact_expanded_text()` extracts the expanded source without decoding
  bytecode (ADR-010); `artifact_fallback_info()` / `artifact_fallback_info_with()`
  additionally decode `:signature`, `:commands`, `:pipe_sources`, and
  `:host_pure_fns`, and `recompile_artifact()` / `recompile_artifact_with()`
  validate dialect capabilities, strip preludes, recompile `:expanded`, and
  fail closed on signature drift (ADR-039).
- Artifacts referencing pure host functions (`Dialect::pure_fn`) load via
  `CompiledFn::from_artifact_text_with_dialect()` /
  `from_artifact_text_with_dialect_and_limits()` (ADR-037).

## IO Journal and Continuation Snapshots

- `Journal` records command names, arguments, and host outcomes (value or
  failure) in deterministic step order.
- `IoCache` snapshots VM call frames and operand stacks at `!` / `io/await`
  suspension points (ADR-008) so `step_cached` resumes without re-executing
  completed prefixes, using a per-snapshot thunk-ID sharing table for
  `Value::Lazy` (ADR-048) to preserve aliasing and fuel parity across resumes.
- Both `Journal` and `IoCache` serialize to plain text (`to_text` /
  `from_text`) using `edn_codec.rs`.

---

# Part 3: Reference

## Module Map (`src/`)

| Module | Responsibility |
| --- | --- |
| `lib.rs` | Public API (`Dialect`, `CompiledFn`, `declare`, `declare_with`), crate re-exports, `STANDARD_PRELUDE`. |
| `syntax.rs` | EDN reader wrapper, `SourceLimits`, `scan_balanced_form`, `inspect_form`. |
| `macros.rs` | Hygienic `defsyntax` matcher/expander (including unordered keyword map patterns, `syntax/opt`, and `& ?rest`) and `ExpansionLimits` (ADR-035). |
| `module.rs` | Multi-function `declare_module`, `Module`, `declare_with_helpers`, `declare_with_resolver` / `ResolverOptions` / `ResolvedFn`, `(include ...)` loader, `read_confined_file` (`modules` / `include` / `fs-loader`; ADR-036). |
| `contract.rs` | Compile-time host `SignatureContract`, `ArityConstraint`, `ParamConstraint`, `ReturnConstraint`, and `EffectPolicy` attached via `Dialect::with_contract` (ADR-038). |
| `host_pure.rs` | Synchronous deterministic host functions (`HostPureFn`, `HostCallContext`, `HostPureError`, `HostFuelExhausted`) registered via `Dialect::pure_fn` (ADR-037). |
| `ast.rs` | Core `Pos`, `SymbolOrigin`, and shared AST/IR metadata types. |
| `ir.rs` | Arena-backed core IR (`IrArena`, `ExprId`, `PatId`, `LambdaId`, `TypeHintId`) used by lowering, typing, and bytecode compilation. |
| `lower.rs` | Iterative EDN-to-IR lowering (including `loop`/`recur`, `'expr` lazy thunks, `[...]` lists and list patterns, `(tuple ...)`, `{...}` records, `(hmap ...)`, unified `^`/`defsig` hints, and `deftype`/`defdata` resolution). |
| `types.rs` | Interned `TypeArena`, type variables, row types, `TypeLimits`, and nominal `Type::Enum`. |
| `typer.rs` | Iterative Hindley-Milner type inference, unification, `SignatureContract` / `EffectPolicy` checks, exhaustiveness/exit-path checks. |
| `signature.rs` | `BoundaryType` and `Signature` validation, iterative `Drop`/`Display`, and formatting. |
| `builtins.rs` | Builtin registry, signatures, and runtime implementations. |
| `bytecode.rs` | Compact 16-byte `Copy` stack bytecode instruction set (`Op`) with per-chunk `ChunkPools` side tables and iterative IR-to-bytecode compiler with `u16::MAX` local-slot enforcement. |
| `eval.rs` | Stack bytecode VM, shared flat pure fast path (`call`, `call_batch`, `call_batch_all`), call frames, tail calls, synchronous `CallHostPure` dispatch, and delimited continuation capture. |
| `dyn_val.rs` | `Arc`-shared `DynVal` JSON-like dynamic values with iterative `Drop`/`Eq` and RFC 8259 JSON parser/serializer under `SourceLimits` (ADR-055). |
| `decode.rs` | Compile-time `DynSchema`, symmetric runtime `decode`/`encode`, and `HostDynCodec` bindings for opaque types (ADR-055). |
| `budget.rs` | `Budget`, `Limits`, `Unlimited`, `BudgetExceeded`, and compiler arena charging. |
| `value.rs` | Runtime `Value` (iterative `Drop`/`Eq`/`Display`), `Key`, `ListVal`, `Func`, `PipeVal`, `PipeStage`, `PipeTerminal`. |
| `traverse.rs` | Shared iterative work-list traversal helpers for bounded-stack walks. |
| `io.rs` | `CommandSig`, `CommandType`, `StepResult`, `IoCache`, `ChainLimits`. |
| `journal.rs` | `Journal`, `JournalEntry`, `JournalError`, text codec. |
| `artifact.rs` | Plain-text bytecode artifact encoder/decoder, `artifact_expanded_text`, `artifact_fallback_info*`, and `recompile_artifact*` (ADR-039). |
| `stored_text.rs` | Iterative, linear-time EDN reader for the subset klisp writes (artifacts, journals, IO caches, value text). |
| `edn_codec.rs` | Shared deterministic EDN text codec used by artifacts, journals, and caches. |
| `diag.rs` | `Diagnostic` error formatting, source attribution, and host offset framing. |

## Tests, Fuzzing, and Benchmarks

- **Unit tests**: `src/*_tests.rs` (`core_tests`, `builtin_tests`,
  `lower_tests`, `typing_tests`, `call_tests`, `io_tests`, `macro_tests`,
  `module_tests`, `ir_tests`, `type_arena_tests`, `type_limits_tests`,
  `compile_budget_tests`, `stored_text_tests`, `value_drop_tests`).
- **Integration tests**: `tests/e2e.rs`, `tests/adr_examples.rs`,
  `tests/clause_chains.rs`, `tests/runtime_chains.rs`, `tests/deep_stack.rs`.
- **Call-graph gate**: `scripts/callgraph-gate.sh` (verifies zero unclassified
  recursive cycles across `klisp` and `klisp-capi`).
- **C/C++ tests**: `cargo test --manifest-path klisp-capi/Cargo.toml` and
  CMake `ctest` in `klisp-capi/`.
- **Doc-tests**: `README.md` (via `#![doc = include_str!("../README.md")]`),
  `src/guide_doctests.rs`, and rustdoc comments across `src/`.
- **Fuzzing**: `fuzz/` targets driven via `scripts/fuzz.sh` (nightly shell).
- **Benchmarks**: `benches/function_cost.rs` and `benches/step_replay.rs`,
  gated on `KLISP_RUN_BENCH=1`.
