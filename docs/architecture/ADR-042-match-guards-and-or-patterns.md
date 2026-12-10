---
id: ADR-042
title: Match guards (:when) and or-patterns in match
status: proposed
date: 2026-12-10
status_date: 2026-12-10
summary: Add :when boolean guards and multi-pattern or-arms to match while preserving exhaustiveness checking
depends_on: [ADR-007, ADR-018, ADR-021, ADR-032]
supersedes: []
superseded_by: []
---

# ADR-042: Match guards (:when) and or-patterns in match

## Context

`klisp`'s `match` form (`src/lower.rs`, `src/typer/exhaustiveness.rs`,
`src/bytecode.rs`) matches each arm as a single `(pattern body)` pair and
checks exhaustiveness statically over `bool`, `option`, `defdata` enums,
tuples, and records. Expressing a conditional branch on a bound pattern
variable or matching multiple variants with the same body requires nesting
`if` / `cond` inside arms or duplicating the arm body.

## Demand

Policy rules and event handlers routinely combine structural matching with
numeric or predicate checks (for example matching `(Event/Order {:amount n})`
only when `(> n 1000)`) or handle several enum variants identically (`Status/Ok`
and `Status/Cached`). Without guards and `or`-patterns, authors either repeat
arm bodies or fall back to nested `if` chains that obscure the match structure
and lose clean exhaustiveness feedback.

## Objective

Pass condition: `match` supports optional boolean guards (`pat :when guard-expr
body`) and multi-pattern `or`-arms (`(or pat1 pat2 ...) body`), with static
`bool` checking on guards, identical bound-variable-set and unified-type checks
on `or`-patterns, sound exhaustiveness checking (guarded arms never count as
unconditionally covering their pattern, while unguarded `or`-patterns cover the
union of their alternatives), and iterative bytecode/artifact support. This
satisfies the Demand by unifying structural dispatch and predicate conditions
in `match`.

## Decision

1. **Guards (`:when expr`).**
   - Surface syntax inside `match`: `pat :when guard body` (between `pat` and
     `body`, `:when` followed by a `bool`-typed guard expression that has all
     pattern variables bound by `pat` in scope).
   - Semantics: if `pat` matches, evaluate `guard`; if `true`, evaluate `body`;
     if `false`, fall through to the next arm.
   - Exhaustiveness (`src/typer/exhaustiveness.rs`): a guarded arm is treated
     as non-covering (the match still requires an unguarded catch-all or
     covering arms), preserving total soundness.
2. **Or-patterns (`(or pat1 pat2 ...)`).**
   - Surface syntax inside `match` (and `recover`): `(or pat1 pat2 ...)` with
     at least 2 sub-patterns.
   - Static checks: every sub-pattern in an `or`-pattern must bind the exact
     same set of variable names, and each shared variable's type unifies across
     all alternatives.
   - Exhaustiveness: an unguarded `(or p1 p2 ...)` arm contributes every `p_i`
     to coverage, so `(match status (or Status/Ok Status/Cached) "hit"
     Status/Miss "miss")` is statically exhaustive.
3. **Bytecode and artifacts.**
   - Guards compile directly using existing `JumpIfFalse` to the next arm's
     label (zero new VM opcodes required!).
   - `or`-patterns compile either by emitting one `PatRule::Or(Vec<PatRule>)`
     or by compiling each alternative to jump to the shared arm body (zero new
     VM opcodes when compiled as jump targets to a shared body!).
4. **Effect rows in guards.** Guards participate in the enclosing function's
   effect row (if a guard performs `io` or `fail`, the effect propagates
   normally).

### Rejected alternatives

- Treating guarded arms as covering in exhaustiveness: unsound, because a false
  guard at runtime would hit `Op::NoMatch`.
- Using `(| p1 p2)` instead of `(or p1 p2)`: `|` is not a Clojure/klisp
  operator, whereas `or` is already familiar and unambiguous in pattern
  position.

## Consequences

- Compiling both guards and `or`-patterns to existing jump instructions keeps
  the VM instruction set and `ARTIFACT_VERSION = 3` completely unchanged.
- Existing `match` expressions with no `:when` or `(or ...)` behave
  identically.

## Measurement plan

- G1 Guards: `klisp-spec` cases verify `:when` guards bind pattern variables,
  fall through on `false`, require `bool` guard type, and do not satisfy
  exhaustiveness without an unguarded fallback.
- G2 Or-patterns: `klisp-spec` cases verify `(or ...)` over unit variants,
  payload variants with matching bindings, exhaustiveness coverage, and
  refusals for mismatched variable sets or types.
- G3 Full gates: `cargo test --all-features`, `cargo test --no-default-features`,
  clippy, fmt, and `scripts/callgraph-gate.sh` pass with zero new cycles.

## Open questions

- Should `:when` guards be pure-only or allow `io` / `fail` effects (propagating
  into the enclosing function's effect row)?
- Should `(or pat1 pat2)` also be allowed nested inside compound patterns (for
  example `(Event/State (or Status/Ok Status/Cached))`) or only at top-level
  arm position in the first pass?
