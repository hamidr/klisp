---
id: PRD-005
title: Database and high-throughput host embedding capabilities
status: implementing
date: 2026-12-19
status_date: 2026-12-20
summary: Database-host capabilities: bytes, C API pure fns, read/write effects, dynamic decoding, and batch calls
depends_on: [PRD-001, PRD-004]
supersedes: []
superseded_by: []
phases_total: 5
phases_done: 3
---

# PRD-005: Database and high-throughput host embedding capabilities

## Problem

Hosts that embed `klisp` inside a database (such as `pg_klisp` for PostgreSQL)
or a high-throughput row-oriented rule engine hit five capability gaps in
`klisp` 0.16 and `klisp-capi` (`KLISP_ABI_VERSION = 16`) beyond extensible
opaque types (`PRD-004-opaque-types`):

1. **No binary byte-buffer type.** `Value` and `KLISP_TYPE_KIND_*` cover `int`
   (64-bit signed), `float` (64-bit IEEE), `bool`, `text`, `char`, and `unit`,
   but not raw binary byte buffers. While domain scalars such as SQL `numeric`
   (exact decimal), `timestamptz`, and `uuid` belong on host opaque types
   (`PRD-004-opaque-types`), general binary payloads (`bytea`, hashes, wire
   blobs) still need first-class `bytes` support for slicing, length, and
   round-tripping without UTF-8 encoding workarounds.
2. **No C API exposure for pure host functions.** Core Rust `klisp` already
   supports pure host functions via `Dialect::pure_fn` (ADR-037), but
   `klisp_dialect_builder` in `klisp-capi` only lets C hosts register `io`
   commands (`klisp_dialect_builder_add_command`) and `pipe` sources
   (`klisp_dialect_builder_add_pipe_source`), and lacks dialect-bound artifact
   loading (`from_artifact_text_with_dialect`). C hosts exposing deterministic
   helpers (exact decimal ops, regex matching, timestamp/interval arithmetic,
   UUID, or geospatial helpers) must either register them as `io` commands
   (wrongly tainting pure functions with `io` and breaking SQL `IMMUTABLE`
   guarantees) or omit them.
3. **Monolithic `io` effect cannot distinguish reads from writes.** `klisp`
   already has effect rows with typed `fail`, but `EffectRow` tracks a single
   `io` boolean bit and `CommandSig` carries no effect class. Database hosts
   need to separate read-only effects (allowed in `STABLE` functions, read-only
   transactions, and replicas) from mutating effects (restricted to `VOLATILE`
   functions) at compile time rather than failing at runtime.
4. **No first-class dynamic value type or typed decoding.** `CommandType::Any`
   (`KLISP_TYPE_KIND_ANY`) is restricted to command parameter position and
   rejected in return positions, and `BoundaryType` has no general dynamic
   value type. Dynamic inputs such as SQL `jsonb` columns and dynamic SPI query
   rows cannot enter `klisp` as first-class dynamic values or be decoded into
   statically typed records or enums without ad-hoc `defdata` wrappers and
   repetitive manual extraction code.
5. **Per-row call overhead.** `CompiledFn::call` currently delegates pure calls
   to `step` with a fresh `Journal`, `ChainLimits`, and `Machine` on every
   invocation, and `klisp_compiled_fn_call` allocates argument and result
   handles per row across FFI.

## Target Users

- **Database extension authors** (e.g., `pg_klisp`) exposing `klisp` as a
  trusted procedural language and stored-rule evaluator.
- **Data-pipeline and rule-engine hosts** evaluating compiled `klisp` functions
  over large batches of structured or semi-structured records.
- **Rule authors** writing financial, policy, or query-assisted logic in
  `klisp` who expect static checks without boilerplate.

## Success Metrics

- **Lossless binary round-trips and keys:** Byte-buffer values round-trip
  across Rust and `klisp-capi`, work as `map`/`set` keys (`KeyType`), obey
  `Limits` and `SourceLimits`, and support length, slice, and equality without
  UTF-8 encoding workarounds.
- **Zero-IO-taint C host helpers:** A C host can register a thread-safe pure
  function with managed `user_data` lifetime on `klisp_dialect_builder`, load
  dialect-bound artifacts, and invoke a `klisp` function calling it with no
  `io` effect via `klisp_compiled_fn_call` without stepping or journaling.
- **Fail-closed compile-time capability checks:** Untagged commands and pipe
  terminals default to untagged `io` (rejected by capability allowlists),
  `klisp_signature_get_io` stays `true` for any IO, and a host can tag commands
  with host-defined capability labels (e.g. `db/read`, `db/write`) and inspect
  `Signature` / `klisp_signature` or enforce `IoPolicy::AllowedCapabilities` to
  reject disallowed capabilities in `STABLE` or read-only contexts before
  execution.
- **Ergonomic dynamic-to-typed decoding:** A host can pass dynamic structured
  data (such as JSON/JSONB) into `klisp`, and a user can decode it into a
  target built-in record, list, or enum type with structured failure reporting
  in one expression.
- **Benchmarked batch speedup:** On a 10,000-row Criterion benchmark of a pure
  function, the direct pure fast path and batch C API reduce per-row wall-clock
  overhead by at least 30% compared to repeated single-row
  `klisp_compiled_fn_call` invocations.

## Scope Boundaries

### In Scope

- **Phase 1: `bytes` value/type support** in core `klisp`, VM, `KeyType`,
  lexicographic ordering (`<`/`>`/`<=`/`>=`), core `bytes/*` builtins
  (`bytes/len`, `bytes/get`, `bytes/slice`, `bytes/concat`, etc.), codecs
  (sharing RFC 4648 base64 encoding and budget accounting with
  `PRD-004-opaque-types`), and `klisp-capi`.
- **Phase 2: C API bindings for pure host functions** (exposing ADR-037
  `Dialect::pure_fn` and dialect-bound artifact loading on `klisp-capi`, with
  explicit `user_data` drop, thread-safety, an explicit error-return channel so
  hosts can trap C/PostgreSQL errors via `PG_TRY`/`PG_CATCH`, and no-unwind /
  no-`longjmp` contracts).
- **Phase 3: Host-defined IO capability tags** on `CommandSig`, `EffectRow`,
  `Effects`, `defsig`, `SignatureContract` (`IoPolicy::AllowedCapabilities`),
  artifact metadata, and `klisp-capi` (fail-closed untagged `io` default for
  untagged commands and pipe terminals, backward-compatible `Effects.io` /
  `klisp_signature_get_io`).
- **Phase 4: First-class dynamic value representation and compiler-elaborated
  typed decoding** into built-in `klisp` types with structured failure
  reporting.
- **Phase 5: Pure `CompiledFn::call` fast path and reusable-VM / batch call API**
  in Rust and `klisp-capi` (amortizing per-row value passing and allocation
  across FFI as well as VM setup).

### Explicitly Out of Scope

- Core built-in `decimal` or other domain scalar types (hosts provide these via
  `PRD-004-opaque-types` and pure host functions).
- Compact binary artifact format (deferred unless a benchmark shows EDN decode
  latency on cache miss is a real bottleneck over cached `CompiledFn`s and
  database TOAST compression).
- PostgreSQL-specific code, PGXS build files, or SPI bindings (those belong in
  `pg_klisp`).
- Ambient or untracked host IO; pure host functions must remain deterministic
  and obey `klisp` panic/stack-safety and no-`longjmp` rules.
- Removing the existing EDN text artifact format or breaking
  `klisp_artifact_expanded_text` forward compatibility.

## Requirements

1. **Byte-buffer type and keys:** A host and `klisp` user can pass, return,
   compare (`=`, `<`, `>`, `<=`, `>=`), slice, concatenate, and use raw byte
   buffers as `map`/`set` keys (`KeyType`) under `Limits` and `SourceLimits`
   through both the Rust API and `klisp-capi`.
2. **C API pure host extensions:** A C host can register typed pure functions
   on `klisp_dialect_builder` with an optional `user_data` destructor (since
   `CompiledFn` may outlive the builder and dialect) and rebind them when
   loading artifacts. Callbacks must be thread-safe, must not unwind or
   `longjmp` across FFI, and receive an explicit error-return channel so C
   hosts (such as PostgreSQL extensions using `PG_TRY`/`PG_CATCH`) can report
   failures cleanly; `klisp` code calls them with full type checking, no `io`
   effect, and fuel/memory/cancellation accounting.
3. **Fail-closed IO capability classification:** A host can tag registered IO
   commands with host-defined capability labels (such as
   `db/read` vs. `db/write`, defaulting fail-closed to untagged `io` when
   omitted, as do pipe terminals), enforce allowlists via `IoPolicy::AllowedCapabilities` and
   `defsig`, and query inferred capabilities from `Signature` /
   `klisp_signature` while keeping `klisp_signature_get_io` true for any IO,
   with artifact serialization and recompilation updated to match.
4. **Dynamic values and typed decoding:** A host can pass or return dynamic
   structured values (such as JSON/JSONB), and a `klisp` program can decode
   them via a compiler-elaborated form against a static built-in type or record
   schema (handling JSON numbers and extra-key policy predictably), receiving
   either a typed value or a structured decoding failure.
5. **Fast pure calls and batch invocation:** Pure `CompiledFn::call` bypasses
   `step`/`Journal` setup, and a C/Rust host can evaluate one `CompiledFn`
   across a batch of argument tuples reusing VM state and amortizing per-row
   value allocation under explicit per-row or shared limits and a defined
   per-row error policy.

## Open Questions

1. **C pure host callback context:** How should `HostCallContext` fuel, memory
   budget, cancellation checks, and error reporting be exposed to a C callback,
   and must C pure callbacks be forbidden from re-entering `klisp`?
2. **Effect taxonomy:** Should `EffectRow` refine the existing `io` effect into
   a fixed 2-bit split (`io/read` vs. `io/write`, preserving `GLOSSARY.md`'s
   three-effect model) or introduce general host-named effect labels aligned
   with `PRD-002-effects`?
3. **Dynamic value and decode semantics:** Should Phase 4 add a built-in
   `dyn`/`json` type in `BoundaryType` or lift `CommandType::Any`; should
   decode failures raise a typed `fail` effect or return a structured error
   enum; should decoding a dynamic object into a closed record ignore or reject
   extra keys by default; and how should records containing host opaque fields
   (such as `Decimal` or `Uuid`) be decoded?
4. **Batch error, limit, and FFI buffer policy:** When row `k` in a batch fails
   (fuel, memory, body error, or typed `fail`), should
   `klisp_compiled_fn_call_batch` stop fail-fast or record per-row outcomes and
   continue; should limits be applied per row or across the whole batch; and
   should C batch calls reuse value handles or accept flat/arena-backed value
   buffers to avoid per-row heap allocation?
