---
id: ADR-057
title: Separate compilation against extern signatures and link-time chunk merging
status: proposed
date: 2026-12-29
status_date: 2026-12-29
summary: Compile functions against extern Signatures with Op::LoadExtern and merge chunks at link time in artifact v5
depends_on: [ADR-006, ADR-036, ADR-037, ADR-039, ADR-049, ADR-055]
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
   - Calling or referencing an extern symbol converts its monomorphic `Signature` (parameters, return type, and `EffectRow`) into `intern_fn(&params, ret, effects)` and records it as a direct extern dependency.
   - Add `declare_with_externs` (under `modules`) accepting `externs: &BTreeMap<String, Signature>` (or a signature resolver callback) and returning a `CompiledFn` carrying `externs: Vec<(String, Signature)>`.

2. **Unlinked bytecode op (`src/bytecode.rs`):**
   - Add `Op::LoadExtern(u32)` (preserving `size_of::<Op>() == 16`), indexing `Program.externs`.
   - Calling an unlinked `CompiledFn` (one with non-empty `externs`) directly via `call`, `call_batch`, `call_batch_all`, or `step` fails immediately with a clear `CallError` naming the unlinked extern.

3. **Artifact v5 (`src/artifact.rs`):**
   - Bump `ARTIFACT_VERSION` from `4` to `5`.
   - Serialize `:externs` (list of `{:name ... :sig ...}`) on `CompiledFn` artifacts and expose `externs: Vec<(String, Signature)>` on `ArtifactFallbackInfo` (`src/artifact.rs:61-76`).
   - Update `recompile_artifact_with` (`ADR-039-effectful-artifact-recompilation`) to supply the recorded `:externs` signatures when recompiling `:expanded`, so version-upgrade fallback works standalone without helper sources.

4. **Load-time chunk merging linker (`src/module.rs`, `src/lib.rs`):**
   - Add `CompiledFn::link<F>(&self, resolver: F) -> Result<CompiledFn, LinkError>` where `F: FnMut(&str) -> Result<Option<Arc<CompiledFn>>, String>` resolves transitive externs from the host's cache or snapshot.
   - `link` walks the transitive `:externs` graph, rejects missing externs, dependency cycles, and `Signature` mismatches, and merges all unique units into one flat `Program`:
     - Appends each dependency's `Chunk`s, `dyn_schemas`, and `host_pure_fns`/`host_pure_handlers` (deduplicating host pure functions by name/signature), enforcing `u32`/`u16` index bounds.
     - Rewrites `Op::LoadExtern(i)` to `Op::LoadGlobal(target_entry_chunk)`.
     - Rebases `Op::LoadGlobal`, `ClosureDesc.chunk_id`, `Op::Decode`/`Op::Encode`, and `Op::CallHostPure`/`Op::TailCallHostPure` for each merged dependency.
     - Sets `Chunk.source` (`src/bytecode.rs:186`) to the dependency name so runtime `Body` errors attribute to the helper's source.
     - Recomputes `ChunkSet::may_create_lazy` and leaves `chunks_digest` to hash the full linked `ChunkSet`.
   - Keep `declare_with_resolver` (`ADR-036-on-demand-helper-resolution`) intact for callers that want single-step source bundling (such as polymorphic helpers).

### Rejected alternatives

- **Multi-program `CallFrame` / `Callable` (`prog_idx` per frame):** Ripples through `eval.rs` hot-path dispatch, `CallFrame::Bytecode`, `Callable::Closure`, `Pipe`/`LazyVal` closures, `CachedSnapshot` EDN codecs, and `chunks_digest` for little gain over link-time merging.
- **Content-addressed artifact chunks with static caller references:** Deduplicates storage bytes, but updating a helper still forces rewriting every transitive caller's hash references in one transaction.
- **Host-side chunked/async caller recompilation:** Avoids `klisp` changes, but breaks atomic helper updates (callers run mixed old/new versions during rollout) and leaves bytecode duplication unsolved.

## Consequences

- **Zero VM or snapshot churn:** `eval.rs`, `CallFrame`, `Callable`, `Pipe`, `LazyVal`, `IoCache`, and `Journal` stay unchanged; `chunks_digest` automatically invalidates snapshots when any linked helper changes.
- **First-class helper values work uniformly:** Rewriting `Op::LoadExtern` to `Op::LoadGlobal` means passing linked helpers to higher-order functions (e.g. `(map helper xs)`) behaves identically to bundled helpers.
- **Monomorphic extern boundary:** Separate compilation requires concrete `Signature`s (matching `CompiledFn::signature()`), so polymorphic helpers continue to use `declare_with_resolver` or `include`.
- **Link-time cloning cost:** Merging rebases `Chunk` vectors once per link (microseconds for typical functions); hosts amortize this via an in-memory cache keyed by `(name, transitive_revision_fingerprint)`.
- **Artifact v4 -> v5 bump:** Existing v4 artifacts trigger `ArtifactError::UnsupportedVersion(4)` and fall back to `:expanded` recompilation via existing host fallback paths.

## Measurement plan

1. **Separate compilation and artifact size:** `cargo test --features modules` includes a test compiling `caller` against `helper`'s `Signature` via `declare_with_externs`, asserting that `caller.to_artifact_text()` contains no bytecode from `helper` and records `:externs` with `helper`'s signature.
2. **Link-time merging and execution:** `cargo test --features modules` verifies direct calls, transitive calls (`A -> B -> C`), diamond dependencies (`A -> B, C -> D`), first-class extern values (`(map helper xs)`), closures inside linked helpers, `host_pure_fns` and `dyn_schemas` rebasing, lazy fast path (`may_create_lazy`), and runtime error `source` attribution.
3. **Link-time safety guards:** `cargo test --features modules` verifies that calling an unlinked `CompiledFn` fails cleanly, and `CompiledFn::link` rejects missing externs, dependency cycles, and `Signature` mismatches with structured `LinkError` variants.
4. **Artifact v5 round-trip and fallback recompile:** `cargo test --features modules` verifies `to_artifact_text` -> `from_artifact_text_with_dialect` -> `link` -> `call`, and verifies `recompile_artifact_with` upgrades an unlinked artifact using `:externs` from `ArtifactFallbackInfo` without helper sources.
5. **No VM regression:** `cargo test --workspace` passes all existing `klisp`, `klisp-spec`, `klisp-lazyflow`, and `klisp-capi` tests, and `scripts/callgraph-gate.sh` stays clean.

## Open questions

1. Should unlinked functions be a distinct Rust type (`UnlinkedFn`) so the type system prevents calling an unlinked function, or a state on `CompiledFn` (simpler API, runtime error if called unlinked)?
2. Should `declare_with_externs` take a static `&BTreeMap<String, Signature>` or a lazy callback `FnMut(&str) -> Result<Option<Signature>, String>` matching `declare_with_resolver`?
3. Does `klisp-capi` need C ABI bindings for `declare_with_externs` and `link` in this ADR, or in a follow-up ADR?
4. Should `Op::LoadExtern` support effectful externs (`io`, `fail`, `pipe`) from day one, or restrict to pure/`fail` helpers first?
