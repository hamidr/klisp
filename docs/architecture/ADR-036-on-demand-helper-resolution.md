---
id: ADR-036
title: On-demand transitive helper resolution in declare_with_resolver
status: implementing
date: 2026-12-10
status_date: 2026-12-10
summary: Add declare_with_resolver for on-demand transitive helper lookup, cycle diagnostics, and per-source size caps
depends_on: [ADR-028, ADR-029, ADR-032]
supersedes: []
superseded_by: []
---

# ADR-036: On-demand transitive helper resolution in declare_with_resolver

## Context

`declare_with_helpers` (ADR-029, `src/module.rs:517`) compiles a target
function alongside a caller-supplied list of `(helper_name, helper_source)`
pairs. It checks the combined byte size of the target and all helpers against
one `dialect.source_limits.max_bytes` cap (`src/module.rs:574-577`), and it
expects the host to have already discovered which catalog helpers are
transitively referenced.

## Demand

Catalog-backed hosts storing user functions one at a time must still write
their own dependency graph traversal and limit workarounds on top of
`free_symbols` (ADR-028) and `declare_with_helpers` (ADR-029). Evidence:
`knot-lisp/src/helpers.rs:18-93` implements a 75-line DFS (`dfs_helpers`) that
invokes `klisp::free_symbols` repeatedly to collect the transitive closure and
format cycle errors, and `knot-lisp/src/declare.rs:362-380` clones `Dialect`
to raise `SourceLimits::max_bytes` to `ARTIFACT_CAPS.max_bytes` so multi-helper
builds do not trip the single-source byte cap. Left unmet, every catalog host
reimplements transitive resolution, cycle detection, and total-vs-per-source
budget accounting, and parses every helper twice (once in `free_symbols`, once
in `declare_with_helpers`).

## Objective

Pass condition: `klisp` provides `declare_with_resolver` (behind `modules`),
which accepts a host lookup callback `FnMut(&str) -> Result<Option<String>,
String>`, discovers and compiles the transitive helper closure in one pass,
reports dependency cycles and missing/errored helpers with `Diagnostic.source`
attribution, enforces `SourceLimits::max_bytes` per source plus an explicit
total-closure byte cap, and returns both the `CompiledFn` and the resolved
direct/transitive helper names. This satisfies the Demand by deleting host-side
DFS walkers, double-parsing, and `Dialect` limit workarounds.

## Decision

1. **New entry point (`modules` feature).** Add
   `declare_with_resolver<F>(dialect, options, name, source, resolver) ->
   Result<ResolvedFn, Diagnostic>` where `options: &ResolverOptions` and
   `F: FnMut(&str) -> Result<Option<String>, String>` (monomorphized, avoiding
   new indirect-call sites in `scripts/callgraph-gate.sh`) looks up a free
   symbol in the host catalog. Returning `Ok(None)` caches the miss and leaves
   the symbol unbound (producing the normal `unknown symbol` diagnostic);
   returning `Ok(Some(src))` pulls that helper into the compilation unit;
   returning `Err(msg)` aborts with a `Diagnostic` attributed to the
   referencing source (`None` when referenced by `name`, `Some(helper)` when
   referenced by a helper). Self references to `name` or an already-resolved
   helper are never queried in `resolver`.
2. **Return value.** `ResolvedFn` bundles `compiled: CompiledFn`,
   `direct_deps: Vec<String>`, and `transitive_deps: Vec<String>` so catalog
   hosts can persist dependency edges (for drop/invalidation checks) without
   running a separate `free_symbols` pass.
3. **Single-pass iterative closure, compile budget, and cycle reporting.**
   Discover free symbols iteratively on a worklist under the dialect's
   `CompileBudgetGuard` (`dialect.compile_budget_ref()`), resolving each symbol
   at most once and preserving exact `Diagnostic.source` and `pos` on errors.
   Mutual recursion between helpers is allowed by default (matching
   `declare_with_helpers` and `declare_module`), and hosts can opt into strict
   acyclicity via `allow_cycles(false)` to reject helper cycles with a
   `Diagnostic` naming the cycle (`a -> b -> a`).
4. **Per-source vs total byte limits (`ResolverOptions`).** Enforce
   `SourceLimits::max_bytes` per individual source unit and configure closure
   policies on a dedicated `ResolverOptions` builder (`Default`:
   `allow_cycles = true`, `max_total_bytes`, `max_helpers`, with builder
   methods `with_allow_cycles`, `with_max_total_bytes`, `with_max_helpers`).
   `SourceLimits` stays unchanged and backwards-compatible for struct-literal
   callers, and hosts never inflate single-source `max_bytes` to fit a
   multi-helper build.
5. **Keep `declare_with_helpers`.** Retain `declare_with_helpers` as a thin
   wrapper over the same internal pipeline so existing callers stay green.

### Rejected alternatives

- Passing the entire host catalog to `declare_with_helpers`: forces hosts to
  load and parse every unrelated function in the catalog on every declaration.
- Keeping resolution in host code: duplicates iterative DFS, cycle formatting,
  and double-parsing in every catalog host.
- Rejecting helper cycles by default: diverges from `declare_with_helpers`
  (ADR-029) and `declare_module` (ADR-003) defaults.
- Always allowing mutual recursion with no cycle-rejection option: forces
  catalog hosts like `knot` to keep a separate host-side cycle pass instead of
  deleting `helpers.rs`.
- Adding `max_total_bytes` / `max_helpers` / `allow_cycles` directly to
  `SourceLimits`: breaks existing struct-literal callers (`SourceLimits { ...
  }`) and mixes resolver-only knobs into single-expression `SourceLimits`.

## Consequences

- `knot-lisp/src/helpers.rs` and the `module_dialect` `max_bytes` workaround in
  `knot-lisp/src/declare.rs:370-374` can be deleted once `knot` adopts
  `declare_with_resolver`.
- `klisp-capi` can optionally expose a C callback variant later; no existing
  C ABI symbols break.
- Resolver callbacks execute synchronously on the caller thread; re-entering
  `klisp` from inside the resolver uses another stack slice (same contract as
  `with_loader`).

## Measurement plan

- G1 Transitive resolution: tests under `modules` verify multi-hop helper
  chains (`a -> b -> c`) resolve on demand, unreferenced catalog entries are
  never queried, and `direct_deps` / `transitive_deps` match the graph.
- G2 Limits and diagnostics: tests verify per-source `max_bytes` rejects an
  oversized helper without inflating the single-source limit, total closure
  caps bound fan-out, and helper errors report `Diagnostic.source` and exact
  line/column.
- G3 Full gates: `scripts/gates.sh` passes, including
  `scripts/callgraph-gate.sh` (iterative worklist, no new cycles).

## Tasks

- [x] T1 Add `ResolverOptions` (`with_allow_cycles`, `with_max_total_bytes`, `with_max_helpers`), `ResolvedFn` (`compiled`, `direct_deps`, `transitive_deps`), and `declare_with_resolver` in `src/module.rs` (re-exported in `src/lib.rs` behind `modules`) with iterative worklist resolution under `CompileBudgetGuard`, per-source `max_bytes`, closure caps, self-recursion exclusion, miss caching, and `Diagnostic.source` attribution, with unit tests
- [ ] T2 Add iterative cycle detection for `allow_cycles(false)` (`cyclic function dependency: a -> b -> a`), verify mutual recursion under `allow_cycles(true)`, share the internal pipeline with `declare_with_helpers`, and add unit tests (after: T1)
- [ ] T3 Document `declare_with_resolver`, `ResolverOptions`, and `ResolvedFn` in `docs/guide/rust-api.md` and `docs/guide/modules.md` with runnable doc-tests (after: T2)
- [ ] G1 Run `modules` tests verifying multi-hop transitive resolution (`a -> b -> c`), unreferenced catalog entries never queried, and accurate `direct_deps` / `transitive_deps` (after: T3)
- [ ] G2 Run `modules` tests verifying per-source `max_bytes`, closure `max_total_bytes` / `max_helpers`, cycle rejection under `allow_cycles(false)`, and `Diagnostic.source` + line/col attribution (after: T3)
- [ ] G3 Run full tests (`--all-features` and `--no-default-features`), clippy, fmt on touched files, and `scripts/callgraph-gate.sh` confirming zero new cycles or indirect calls from ADR-036 (after: T3)
