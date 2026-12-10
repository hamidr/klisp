---
id: ADR-041
title: Unified :as destructuring in record and tuple patterns
status: implementing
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

1. **Pattern IR (`PatNode::As`).** Add `PatNode::As(StrId, SymbolOrigin, PatId)`
   in `src/ir.rs` (general, composable, preserving ADR-026 `SymbolOrigin`
   hygiene across records, tuples, and nested patterns).
2. **Surface syntax in `src/lower.rs`.**
   - In record patterns `{:keys [a b] :as whole}` (or `{:a x :b y :as whole}`):
     recognize `:as <symbol>` at any pair position, validate at most one `:as`
     per record pattern and that `<symbol>` is a valid non-reserved binder, and
     wrap the lowered `PatNode::Record` in `PatNode::As(whole, origin, inner)`.
   - In tuple patterns `[p1 p2 :as whole]`: recognize trailing `:as <symbol>`,
     validate `<symbol>` is a valid non-reserved binder, and wrap the lowered
     `PatNode::Tuple` in `PatNode::As(whole, origin, inner)`.
   - Enforce `Dialect::reserve_names` and duplicate-binder checks on `whole`.
   - Note: `:as` is exposed on record and tuple patterns (not `defdata`
     variants directly, which already wrap inner record/tuple payloads); `:or`
     defaults are kept out of scope because `klisp` records are statically
     typed with no dynamic missing fields.
3. **Typing, exhaustiveness, and bytecode.**
   - In `src/typer.rs` and `src/typer/exhaustiveness.rs`: `PatNode::As(whole,
     _, inner)` binds `whole` to the same `TypeId` as the matched value, checks
     `inner` against that `TypeId`, and delegates exhaustiveness coverage to
     `inner`.
   - In `src/bytecode.rs` / `src/eval.rs` / `src/artifact.rs`: emit
     `Dup` + `StoreLocal(whole)` for irrefutable bindings and
     `PatRuleNode::As(slot, inner)` inside `match` / `recover` (matching
     `inner` and storing the matched value in `slot` on match), keeping
     `ARTIFACT_VERSION = 3` compatible when `PatRuleNode::As` is unused.
4. **Stack safety.** Keep `PatNode::As` / `PatRuleNode::As` strictly iterative
   across lowering, typing, exhaustiveness, bytecode compilation, VM execution,
   and artifact codecs.

### Rejected alternatives

- Supporting `:as` only on record patterns (not tuples): leaves an arbitrary
  asymmetry between Clojure's `{:keys [...] :as r}` and `[a b :as v]`.
- Desugaring `:as` in a `defsyntax` prelude macro: cannot work inside
  arbitrary nested patterns in `let`, `loop`, `fn`, and `match`.
- Including `:or` defaults in record destructuring: `klisp` records are
  statically typed without dynamic missing fields (optional fields use
  `option`).
- Adding separate `:as` syntax to `defdata` variant patterns: variants with
  record/tuple payloads already compose with `{... :as r}` / `[... :as p]`.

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

## Tasks

- [ ] T1 Add `PatNode::As` (`src/ir.rs`), `:as` parsing and validation in record/tuple patterns (`src/lower.rs`, including `reserve_names` and duplicate-binder checks), typing and exhaustiveness (`src/typer.rs`, `src/typer/exhaustiveness.rs`), `PatRuleNode::As` bytecode/VM/artifact codecs (`src/bytecode.rs`, `src/eval.rs`, `src/artifact.rs`), and unit tests
- [ ] T2 Add `klisp-spec` cases verifying record/tuple `:as` across `fn`/`let`/`loop`/`match` and refusals, and update `docs/guide/language.md` (after: T1)
- [ ] G1 Run `klisp-spec` verifying `{:keys [a b] :as r}`, `{:a x :as r}`, `[a b :as p]`, nested `:as`, and refusals (after: T2)
- [ ] G2 Run artifact round-trip test verifying `match` with `:as` round-trips through `to_artifact_text` / `from_artifact_text` (after: T2)
- [ ] G3 Run full tests (`--all-features` and `--no-default-features`), doc-tests, clippy (`-D warnings` both matrices), rustfmt on touched files, and `scripts/callgraph-gate.sh` confirming zero new cycles from ADR-041 (after: T2)
