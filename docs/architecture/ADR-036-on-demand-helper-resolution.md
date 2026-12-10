---
id: ADR-036
title: On-demand transitive helper resolution in declare_with_resolver
status: proposed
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
   `declare_with_resolver<F>(dialect, name, source, resolver) ->
   Result<ResolvedFn, Diagnostic>` where `resolver: FnMut(&str) ->
   Result<Option<String>, String>` looks up a free symbol in the host catalog.
   Returning `Ok(None)` leaves the symbol unbound (producing the normal
   `unknown symbol` diagnostic); returning `Ok(Some(src))` pulls that helper
   into the compilation unit; returning `Err(msg)` aborts with a `Diagnostic`
   attributed to the referencing source.
2. **Return value.** `ResolvedFn` bundles `compiled: CompiledFn`,
   `direct_deps: Vec<String>`, and `transitive_deps: Vec<String>` so catalog
   hosts can persist dependency edges (for drop/invalidation checks) without
   running a separate `free_symbols` pass.
3. **Single-pass iterative closure and cycle reporting.** Discover free
   symbols iteratively on a worklist, resolving each helper at most once and
   preserving exact `Diagnostic.source` and `pos` on errors. Keep mutual
   recursion support consistent with `declare_with_helpers`, or reject cycles
   when the host opts into `acyclic_helpers(true)` (see Open questions).
4. **Per-source vs total byte limits.** Enforce `SourceLimits::max_bytes` per
   individual source unit and add a dedicated closure limit (for example
   `max_total_source_bytes` and `max_helpers` on `SourceLimits` or a
   `ResolverLimits` struct) so hosts never inflate single-source `max_bytes`
   to fit a multi-helper build.
5. **Keep `declare_with_helpers`.** Retain `declare_with_helpers` as a thin
   wrapper over the same internal pipeline so existing callers stay green.

### Rejected alternatives

- Passing the entire host catalog to `declare_with_helpers`: forces hosts to
  load and parse every unrelated function in the catalog on every declaration.
- Keeping resolution in host code: duplicates iterative DFS, cycle formatting,
  and double-parsing in every catalog host.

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

## Open questions

- Mutual recursion vs strict acyclicity: `declare_with_helpers` currently
  allows mutually recursive helpers, whereas `knot` rejects cycles between
  catalog functions (`knot-lisp/src/helpers.rs:51-55`). Should
  `declare_with_resolver` allow mutual recursion by default with an
  `allow_cycles: bool` option, or reject cycles by default?
- Should `SourceLimits` gain `max_total_bytes` / `max_helpers` (additive
  struct fields would break struct-literal callers unless defaulted or placed
  on a separate `ResolverLimits` type)?
