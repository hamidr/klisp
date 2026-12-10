---
id: ADR-042
title: Match guards (:when) and or-patterns in match
status: implementing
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
     pattern variables bound by `pat` in scope). Immediately after a pattern in
     `match`, `:when` is always parsed as the guard marker (analogous to
     `:else` in `cond`).
   - Semantics: if `pat` matches, evaluate `guard`; if `true`, evaluate `body`;
     if `false`, fall through to the next arm.
   - Exhaustiveness (`src/typer/exhaustiveness.rs`): a guarded arm is treated
     as non-covering (the match still requires an unguarded catch-all or
     covering arms), preserving total soundness.
2. **Or-patterns (`(or pat1 pat2 ...)`).**
   - Surface syntax at the top level of a `match` or `recover` arm:
     `(or pat1 pat2 ...)` with at least 2 sub-patterns. Nested `(or ...)`
     inside compound patterns is rejected with a clear diagnostic and deferred.
   - Static checks: every sub-pattern in an `or`-pattern must bind the exact
     same set of variable names, and each shared variable's type unifies across
     all alternatives.
   - Exhaustiveness: an unguarded `(or p1 p2 ...)` arm contributes every `p_i`
     to coverage, so `(match status (or Status/Ok Status/Cached) "hit"
     Status/Miss "miss")` is statically exhaustive.
3. **Bytecode and artifacts.**
   - Guards compile directly using existing `JumpIfFalse` to the next arm's
     label (zero new VM opcodes required).
   - Top-level `or`-patterns pre-allocate one shared local slot per bound
     variable and compile each alternative `p_i` to `Op::TryMatch` jumping to
     the next alternative on failure and to the shared guard/body on success
     (zero new `PatRuleNode` variants, zero new VM opcodes, and
     `ARTIFACT_VERSION = 3` unchanged).
4. **Effect rows in guards.** Guards allow `io` and `fail` effects and
   participate in the enclosing function's effect row (matching `if` and
   `cond` conditions).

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

## Tasks

- [ ] T1 Add `MatchArm` (with optional `guard: Option<ExprId>`) and `PatNode::Or` in `src/ir.rs`, parse `:when` guards in `match` and top-level `(or ...)` patterns in `match`/`recover` in `src/lower.rs` (rejecting nested `(or ...)` and <2 alternatives), type-check guards as `bool` with pattern bindings and effect propagation plus `or`-pattern binding-set and unified-type checks in `src/typer.rs`, exclude guarded arms and expand unguarded `or`-patterns in `src/typer/exhaustiveness.rs`, compile guards (`JumpIfFalse`) and top-level `or`-patterns (shared local slots + jumps) in `src/bytecode.rs` with zero new VM opcodes, update `src/names_tests.rs` if needed, and add unit tests.
- [ ] T2 Add `klisp-spec` cases covering `:when` guards (variable scoping, fallthrough, non-`bool` refusal, non-covering exhaustiveness, effect propagation) and `(or ...)` patterns (unit variants, payload variants with shared bindings, exhaustiveness, mismatched binding sets/types, nested refusal), and document both in `docs/guide/language.md`.
- [ ] G1 Verify `klisp-spec` guard cases pass.
- [ ] G2 Verify `klisp-spec` or-pattern cases pass.
- [ ] G3 Run full tests (`--all-features` and `--no-default-features`), doc-tests, clippy (`-D warnings` both matrices), rustfmt on touched files, and `scripts/callgraph-gate.sh` confirming zero new cycles from ADR-042.

## Open questions

None. Both open questions are resolved in Decision: `:when` guards allow `io`
and `fail` effects propagating into the enclosing effect row, and `(or ...)`
is supported at top-level arm position in `match` and `recover` so VM opcodes
and `ARTIFACT_VERSION = 3` remain unchanged.
