---
id: ADR-057
title: Separate compilation against extern signatures and link-time chunk merging
status: implementing
date: 2026-12-29
status_date: 2026-12-29
summary: Compile functions against extern Signatures with Op::LoadExtern and merge chunks at link time in artifact v5
depends_on: [ADR-006, ADR-022, ADR-031, ADR-036, ADR-037, ADR-039, ADR-049, ADR-050, ADR-053, ADR-054, ADR-055, ADR-056]
supersedes: []
superseded_by: []
---

# ADR-057: Separate compilation against extern signatures and link-time chunk merging

## Context

Today `declare_with_resolver` (`ADR-036-on-demand-helper-resolution`, `src/module.rs:717-820`) compiles a target function by pulling the source of every transitively referenced catalog helper into one compilation unit, emitting a single monolithic `Program` (`src/eval.rs:125-139`) whose `ChunkSet` (`src/bytecode.rs:206-222`) contains the caller and every transitive helper's bytecode, and serializing all of those chunks into the caller's artifact (`ARTIFACT_VERSION = 4`, `src/artifact.rs:31`).

In `src/bytecode.rs:128-177` (`size_of::<Op>() == 16`), every opcode operand is chunk-local (`ChunkPools`) except four `Program`-level table indices:
1. `Op::LoadGlobal(u32)` -> `Program.chunks`
2. `ClosureDesc.chunk_id` -> `Program.chunks`
3. `Op::Decode(u32)` / `Op::Encode(u32)` -> `Program.dyn_schemas`
4. `Op::CallHostPure(u16, u16)` / `Op::TailCallHostPure(u16, u16)` -> `Program.host_pure_handlers`

Meanwhile, `eval.rs` serializes suspended VM frames (`CallFrame::Bytecode`, `Callable::Closure`, and `chunks_digest`) into `CachedSnapshot` for IO suspend/resume (`src/artifact.rs:1292-1528`, `src/eval.rs:407-414`).

## Demand

Catalog-backed database hosts that persist one artifact per user function hit a hard scaling cliff when helpers are bundled into every caller's artifact. Evidence in Knot:
- `knot-engine/src/function_ddl.rs:181-186` caps one catalog commit at `FUNCTION_COMMIT_BYTES = 32 MiB` because TiKV rejects oversized optimistic transactions.
- `knot-engine/src/function_ddl.rs:1112-1188` must load and recompile every direct and transitive caller inside the same transaction whenever a helper is replaced, failing the replacement once `total > cap` (`knot-engine/src/function_ddl.rs:1172-1180`).
- Every caller stores a full duplicate copy of its transitive helpers' bytecode, multiplying storage size, commit write amplification, lock contention, and per-query artifact deserialization cost.

Left unmet, any widely shared helper (such as a `std` or core domain helper) eventually becomes un-updatable in place once its transitive callers exceed 32 MiB, and every helper edit carries O(callers) write amplification even when the helper's signature did not change.

## Objective

Pass condition: `klisp` supports separate compilation of a function against external function `Signature`s (without helper source code), serializes only the function's own chunks plus its `:externs` import table in artifact v5, and links unlinked functions against already-loaded dependencies into a ready-to-run `CompiledFn` with exact signature checking, cycle detection, and zero changes to `eval.rs` VM execution or `CachedSnapshot` format.

Reaching this objective satisfies the Demand because a host can update a helper with an unchanged signature in O(1) writes (touching only the helper row), store each function's bytecode once, and link the transitive dependency closure once at snapshot/load time with zero per-row IO.

## Decision

1. **Extern signature typing (`src/typer.rs`):**
   - Extend the typer with an `externs: &[(String, Signature)]` table alongside `pure_fns` (`src/typer.rs:4415-4419`).
   - Calling or referencing an extern symbol converts its full `Signature` (`src/signature.rs:2299-2304`: `params`, `ret` wrapped in `(option T)` when `ret_optional` is true, `BoundaryType::OpenRecord` instantiated with fresh row variables as in `command_sig_params`, `BoundaryType::Pipe`, and full `Effects` including `io`, `io_untagged`, `io_caps`, and `fails`) into `intern_fn(&params, ret, effects)` and records it as a direct extern dependency. Both pure and effectful (`io`, `io_caps`, `fail`, `pipe`) externs are supported from day one.
   - Add `declare_with_externs<F>(dialect, name, source, resolver) -> Result<CompiledFn, Diagnostic>` (under `modules`), where `F: FnMut(&str) -> Result<Option<Signature>, String>` resolves only the free symbols the body actually references and returns a `CompiledFn` carrying `externs: Vec<(String, Signature)>`.

2. **Unlinked bytecode op and single `CompiledFn` type (`src/bytecode.rs`, `src/lib.rs`):**
   - Keep a single `CompiledFn` type with `externs() -> &[(String, Signature)]` and `is_linked() -> bool` (`externs.is_empty()`).
   - Add `Op::LoadExtern(u32)` (preserving `size_of::<Op>() == 16`), indexing `Program.externs`.
   - Calling an unlinked `CompiledFn` (one with non-empty `externs`) directly via `call`, `call_batch`, `call_batch_all`, or `step` fails immediately with a clear `CallError` naming the unlinked extern.
   - Track a `linked_from_externs: bool` flag on linked outputs and refuse artifact serialization on linked outputs (via `try_to_artifact_text(&self) -> Result<String, ArtifactError>`, keeping `to_artifact_text` for standalone/unlinked units) because a linked output's `:expanded` source does not include its merged helpers' sources.

3. **Artifact v5 (`src/artifact.rs`):**
   - Bump `ARTIFACT_VERSION` from `4` to `5`.
   - Serialize `:externs` (list of `{:name ... :sig ...}`) on `CompiledFn` artifacts and expose `externs: Vec<(String, Signature)>` on `ArtifactFallbackInfo` (`src/artifact.rs:61-76`).
   - Update `recompile_artifact_with` (`ADR-039-effectful-artifact-recompilation`) to supply the recorded `:externs` signatures when recompiling `:expanded`, so version-upgrade fallback works standalone without helper sources.

4. **Load-time chunk merging via `Linker` and `LinkedBundle` (`src/module.rs`, `src/lib.rs`):**
   - Add `Linker` and `LinkedBundle` (under `modules`):
     - `Linker::new()` accepts one or more root entries (`add(name, Arc<CompiledFn>)`) and resolves their transitive `:externs` via `link<F>(resolver: F) -> Result<LinkedBundle, LinkError>`, where `F: FnMut(&str) -> Result<Option<Arc<CompiledFn>>, String>` fetches dependencies from the host's cache or snapshot.
     - `LinkedBundle` owns one shared, deduplicated `Arc<ChunkSet>` and merged capability tables across all linked roots and transitive helpers, and exposes `get(&self, name: &str) -> Option<CompiledFn>` returning lightweight `CompiledFn` handles that each point at their own `entry_chunk` (`src/eval.rs:138`) in the shared `Arc<ChunkSet>`.
     - Keep `CompiledFn::link<F>(&self, resolver: F) -> Result<CompiledFn, LinkError>` as a thin single-entry convenience wrapper over `Linker`.
   - `Linker::link` walks the transitive `:externs` graph across all roots, rejects missing externs, dependency cycles, and `Signature` mismatches, and merges all unique units once into one flat shared `Program`:
     - Appends each unique unit's `Chunk`s, `dyn_schemas`, and `host_pure_fns`/`host_pure_handlers` (deduplicating host pure functions by name/signature), enforcing `u32`/`u16` index bounds.
     - Merges and deduplicates the remaining `Program`-level capability tables (`commands`, `specialized_commands`, `pipe_sources`, `opaque_types`, and `opaque_codecs`/`opaque_codec_handlers`), rejecting conflicting specs for the same name.
     - Rewrites `Op::LoadExtern(i)` to `Op::LoadGlobal(target_entry_chunk)`.
     - Rebases `Op::LoadGlobal`, `ClosureDesc.chunk_id`, `Op::Decode`/`Op::Encode`, and `Op::CallHostPure`/`Op::TailCallHostPure` for each merged unit.
     - Sets `Chunk.source` (`src/bytecode.rs:186`) to the unit's name so runtime `Body` errors attribute to the helper's source.
     - Recomputes `ChunkSet::may_create_lazy` and leaves `chunks_digest` to hash the full linked `ChunkSet`.
   - Keep `declare_with_resolver` (`ADR-036-on-demand-helper-resolution`) intact for callers that want single-step source bundling (such as polymorphic helpers).

5. **C ABI and C++ wrapper (`klisp-capi`, `klisp.h`, `klisp.hpp`):**
   - Bump `KLISP_ABI_VERSION` from `16` to `17` (`klisp-capi/src/build_info.rs:6`, `klisp-capi/include/klisp.h:22`).
   - Expose C entry points and `klisp.hpp` wrappers for `declare_with_externs` (signature resolver callback), `Linker` / `LinkedBundle` (plus single-entry `link`), `is_linked` / `externs` inspection, and fallible artifact serialization (`try_to_artifact_text`).

### Rejected alternatives

- **Registering externs on `Dialect`:** `Dialect` is static host language configuration cached `'static` with precompiled preludes (`knot-lisp/src/declare.rs:394-407`), whereas externs are dynamic per-snapshot catalog state; conflating them would force cloning `Dialect` per snapshot.
- **Multi-program `CallFrame` / `Callable` (`prog_idx` per frame):** Ripples through `eval.rs` hot-path dispatch, `CallFrame::Bytecode`, `Callable::Closure`, `Pipe`/`LazyVal` closures, `CachedSnapshot` EDN codecs, and `chunks_digest` for little gain over link-time merging.
- **Content-addressed artifact chunks with static caller references:** Deduplicates storage bytes, but updating a helper still forces rewriting every transitive caller's hash references in one transaction.
- **Restricting `Op::LoadExtern` to pure/`fail` helpers first:** Artificially rejects valid `Signature`s even though `Signature` already carries full `Effects`/`Pipe` and `link` already merges command/pipe-source tables, forcing a follow-up change for effectful helpers.
- **Deferring `klisp-capi` bindings to a follow-up ADR:** Leaves non-Rust hosts without separate compilation and linking parity with Rust hosts.
- **Static `&BTreeMap<String, Signature>` parameter for `declare_with_externs`:** Forces catalog hosts to materialize every eligible function header up front and cannot return targeted host errors (such as refusing a non-helper role) during lookup.
- **Separate `UnlinkedFn` type:** Enforces link-before-call at compile time, but splits artifact loading and host caches into two types even when a host stores all functions in one catalog table.
- **Host-side chunked/async caller recompilation:** Avoids `klisp` changes, but breaks atomic helper updates (callers run mixed old/new versions during rollout) and leaves bytecode duplication unsolved.

## Consequences

- **Zero VM or snapshot churn:** `eval.rs`, `CallFrame`, `Callable`, `Pipe`, `LazyVal`, `IoCache`, and `Journal` stay unchanged; `chunks_digest` automatically invalidates snapshots when any linked helper changes.
- **First-class helper values work uniformly:** Rewriting `Op::LoadExtern` to `Op::LoadGlobal` means passing linked helpers to higher-order functions (e.g. `(map helper xs)`) behaves identically to bundled helpers.
- **Monomorphic extern boundary:** Separate compilation requires concrete `Signature`s (matching `CompiledFn::signature()`), so polymorphic helpers continue to use `declare_with_resolver` or `include`.
- **Link-time cloning cost:** Merging rebases `Chunk` vectors once per link (microseconds for typical functions); hosts amortize this via an in-memory cache keyed by `(name, transitive_revision_fingerprint)`.
- **Artifact v4 -> v5 bump:** Existing v4 artifacts trigger `ArtifactError::UnsupportedVersion(4)` and fall back to `:expanded` recompilation via existing host fallback paths.

## Measurement plan

1. **Separate compilation and artifact size:** `cargo test --features modules` includes a test compiling `caller` against `helper`'s `Signature` via `declare_with_externs`, asserting that `caller.to_artifact_text()` contains no bytecode from `helper` and records `:externs` with `helper`'s signature.
2. **Link-time merging and `LinkedBundle` sharing:** `cargo test --features modules` verifies multi-entry `Linker` / `LinkedBundle` sharing one `Arc<ChunkSet>` across multiple roots, single-entry `CompiledFn::link`, direct calls, transitive calls (`A -> B -> C`), diamond dependencies (`A -> B, C -> D`), first-class extern values (`(map helper xs)`), closures inside linked helpers, effectful (`io` / `io_caps` / `fail` / `pipe`) externs, `host_pure_fns` and `dyn_schemas` rebasing, lazy fast path (`may_create_lazy`), and runtime error `source` attribution.
3. **Link-time safety guards:** `cargo test --features modules` verifies that calling an unlinked `CompiledFn` fails cleanly, and `CompiledFn::link` rejects missing externs, dependency cycles, and `Signature` mismatches with structured `LinkError` variants.
4. **Artifact v5 round-trip and fallback recompile:** `cargo test --features modules` verifies `to_artifact_text` -> `from_artifact_text_with_dialect` -> `link` -> `call`, and verifies `recompile_artifact_with` upgrades an unlinked artifact using `:externs` from `ArtifactFallbackInfo` without helper sources.
5. **C ABI and C++ parity:** `cargo test -p klisp-capi` verifies `KLISP_ABI_VERSION == 17` and round-trips `declare_with_externs` -> artifact v5 -> `link` -> `call` through both the C ABI and `klisp.hpp`.
6. **No VM regression:** `cargo test --workspace` passes all existing `klisp`, `klisp-spec`, `klisp-lazyflow`, and `klisp-capi` tests, and `scripts/callgraph-gate.sh` stays clean.

## Tasks

- [x] T1 Add `Op::LoadExtern(u32)`, `Program.externs`, `CompiledFn::externs()`/`is_linked()`, unlinked `CallError` guard on `call`/`call_batch`/`call_batch_all`/`step`, and `try_to_artifact_text` refusing linked outputs
- [ ] T2 Extend `typer.rs` with full extern `Signature` typing (`params`, `ret_optional`, `OpenRecord`, `Pipe`, `Effects` including `io_caps`/`fails`) and add `declare_with_externs` under `modules` (after: T1)
- [ ] T3 Bump `ARTIFACT_VERSION` to `5`, serialize/deserialize `:externs` on artifacts and `ArtifactFallbackInfo`, and update `recompile_artifact_with` to supply `:externs` when recompiling `:expanded` (after: T2)
- [ ] T4 Implement `Linker`, `LinkedBundle`, and `CompiledFn::link` (transitive resolution, cycle/missing/signature/conflict checks, shared `Arc<ChunkSet>` + capability table merging, `Op::LoadExtern` rewrite, 4-index rebasing, `Chunk.source`, `may_create_lazy`, `chunks_digest`) (after: T3)
- [ ] T5 Add `klisp-capi` C ABI (`KLISP_ABI_VERSION = 17`), `klisp.h`, and `klisp.hpp` bindings and tests for `declare_with_externs`, `Linker`/`LinkedBundle`, `link`, `is_linked`/`externs`, and `try_to_artifact_text`, plus update `docs/guide/modules.md` and `docs/guide/rust-api.md` (after: T4)
- [ ] G1 Separate compilation and artifact size: `cargo test --features modules` extern compilation tests pass; caller artifact omits helper bytecode and records `:externs` (after: T3)
- [ ] G2 Link-time merging and `LinkedBundle` sharing: `cargo test --features modules` multi-entry `LinkedBundle`, `CompiledFn::link`, transitive/diamond, first-class extern, closure, effectful (`io`/`io_caps`/`fail`/`pipe`), `host_pure_fns`/`dyn_schemas` rebasing, `may_create_lazy`, and `Chunk.source` tests pass (after: T4)
- [ ] G3 Link-time safety guards: `cargo test --features modules` unlinked call rejection and `LinkError` missing/cycle/signature/conflict tests pass (after: T4)
- [ ] G4 Artifact v5 round-trip and fallback recompile: `cargo test --features modules` v5 `to_artifact_text` -> `from_artifact_text_with_dialect` -> `link` -> `call` and `recompile_artifact_with` `:externs` upgrade tests pass (after: T4)
- [ ] G5 C ABI and C++ parity: `cargo test -p klisp-capi` passes with `KLISP_ABI_VERSION == 17` and C/C++ round-trip tests (after: T5)
- [ ] G6 No VM regression: `cargo test --workspace` and `scripts/callgraph-gate.sh` pass cleanly (after: T5)
