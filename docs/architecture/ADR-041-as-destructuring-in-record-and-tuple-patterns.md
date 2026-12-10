---
id: ADR-041
title: Unified :as destructuring in record and tuple patterns
status: proposed
date: 2026-12-10
status_date: 2026-12-10
summary: Add :as whole-value binding to record and tuple destructuring patterns across fn, let, loop, and match
depends_on: [ADR-007, ADR-018, ADR-021, ADR-032]
supersedes: []
superseded_by: []
---

# ADR-041: Unified :as destructuring in record and tuple patterns

## Context

`klisp` supports record destructuring `{:keys [a b]}` (ADR-018) and tuple
destructuring `[a b]` (ADR-007) in `fn`, `let`, `loop`, and `match`. Neither
pattern form supports `:as whole` to bind the matched record or tuple itself
alongside its destructured fields or elements.

## Demand

In host DSLs (such as `knot` triggers and policy functions), functions
frequently inspect one or two fields of an incoming record while forwarding the
whole record to a helper or host command (for example `(audit/write "signup"
ev)` after checking `(:email ev)`). Without `:as`, authors must either give up
destructuring and repeat `(:field ev)` calls or manually reconstruct the
record. Left unmet, record and tuple destructuring remain incomplete compared
to Clojure and Rust `@` bindings.

## Objective

Pass condition: `{:keys [a b] :as r}` (and `{:a x :as r}`) and `[a b :as pair]`
bind both the destructured components and the whole value `r` / `pair` across
`fn`, `let`, `loop`, `match`, and `recover` patterns, with full type
unification, `Dialect::reserve_names` enforcement, duplicate-binder checks,
artifact round-tripping, and iterative compilation/execution. This satisfies
the Demand by letting scripts destructure and forward whole values in one
pattern.

## Decision

1. **Pattern IR (`Pat::As` or optional `as_bind` on `Pat::Record` / `Pat::Tuple`).**
   Add `Pat::As(StrId, PatId)` in `src/ir.rs` (general, composable: works for
   records, tuples, and nested patterns uniformly).
2. **Surface syntax in `src/lower.rs`.**
   - In record patterns `{:keys [a b] :as whole}` (or `{:a x :b y :as whole}`):
     recognize `:as <symbol>` at any pair position, validate at most one `:as`
     per record pattern and that `<symbol>` is a valid non-reserved binder, and
     wrap the lowered `Pat::Record` in `Pat::As(whole, inner)`.
   - In tuple patterns `[p1 p2 :as whole]`: recognize trailing `:as <symbol>`,
     validate `<symbol>` is a valid non-reserved binder, and wrap the lowered
     `Pat::Tuple` in `Pat::As(whole, inner)`.
   - Enforce `Dialect::reserve_names` and duplicate-binder checks on `whole`.
3. **Typing and bytecode.**
   - In `src/typer.rs`: `Pat::As(whole, inner)` binds `whole` to the same
     `TypeId` as the matched value and checks `inner` against that `TypeId`.
   - In `src/bytecode.rs` / `src/eval.rs` / `src/artifact.rs`: emit
     `Dup` + `StoreLocal(whole)` (or `PatRule::As(slot, inner)` inside `match`
     / `recover`) before destructuring `inner`, keeping `ARTIFACT_VERSION = 3`
     compatible when `PatRule::As` is unused.
4. **Stack safety.** Keep `Pat::As` / `PatRule::As` strictly iterative across
   lowering, typing, bytecode compilation, VM execution, and artifact codecs.

### Rejected alternatives

- Supporting `:as` only on record patterns (not tuples): leaves an arbitrary
  asymmetry between Clojure's `{:keys [...] :as r}` and `[a b :as v]`.
- Desugaring `:as` in a `defsyntax` prelude macro: cannot work inside
  arbitrary nested patterns in `let`, `loop`, `fn`, and `match`.

## Consequences

- Record and tuple destructuring gain idiomatic `:as` bindings everywhere
  patterns are accepted.
- `PatRule::As` adds one variant to `PatRule` in `src/bytecode.rs` and
  `src/artifact.rs` (existing artifacts without `PatRule::As` load unchanged).

## Measurement plan

- G1 Record and tuple `:as`: `klisp-spec` cases verify `{:keys [a b] :as r}`,
  `{:a x :as r}`, `[a b :as p]`, nested `:as`, and `match` / `loop` / `fn`
  bindings, plus refusals for duplicate `:as`, non-symbol target, and reserved
  names.
- G2 Artifact round-trip: unit test verifies `match` with `:as` round-trips
  through `to_artifact_text` / `from_artifact_text`.
- G3 Full gates: `cargo test --all-features`, `cargo test --no-default-features`,
  clippy, fmt, and `scripts/callgraph-gate.sh` pass with zero new cycles.

## Open questions

- Should `{:keys [a b] :or {b 0}}` (default values in record destructuring) be
  included in ADR-041 or kept out of scope (since `klisp` records are
  statically typed and do not have dynamic missing fields unless wrapped in
  `option`)?
- Should `Pat::As` also be exposed for `defdata` variant patterns (or only via
  record/tuple `:as` syntax)?
