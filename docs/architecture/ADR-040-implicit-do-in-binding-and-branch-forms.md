---
id: ADR-040
title: Implicit do (multi-expression bodies) in fn, let, loop, and defn
status: implementing
date: 2026-12-10
status_date: 2026-12-10
summary: Allow multi-expression bodies (implicit do) in fn, defn, let, loop, and prelude macros without explicit do wrappers
depends_on: [ADR-002, ADR-008, ADR-016, ADR-022, ADR-032]
supersedes: []
superseded_by: []
---

# ADR-040: Implicit do (multi-expression bodies) in fn, let, loop, and defn

## Context

In `klisp`, `fn`, `let`, and `loop` currently accept only a single body
expression in `src/lower.rs`, and `defn` in `prelude/module.klisp` accepts a
single body expression. Sequencing side-effecting `io` commands (such as
`(log/info "a")` followed by `(db/insert ...)`) requires either wrapping the
body in `(do ...)` (from `STANDARD_PRELUDE`) or writing `(let [_ (log/info
"a")] (db/insert ...))`.

## Demand

Hosts using `klisp` for effectful workflows and triggers (such as `knot`'s
`(trigger [ev] ...)`) write sequential statements routinely. Requiring an
explicit `(do ...)` wrapper inside every `fn`, `let`, `loop`, and `defn`
deviates from Clojure and forces boilerplate even when `STANDARD_PRELUDE` is
not loaded (bare `Dialect::new()`). Left unmet, effectful DSL scripts remain
noisy and break under bare dialects without `do`.

## Objective

Pass condition: `fn`, `let`, and `loop` accept one or more body expressions
(`body1 body2 ... bodyN`) in `src/lower.rs` (desugaring `e1 e2 ... eN` into
sequential `let [_ e1] ... eN` in the IR), `defn` in `prelude/module.klisp`
forwards multiple body expressions, tail-position checking (`recur`) applies
only to the final expression `bodyN`, and zero-body forms are still refused
with a clear `Diagnostic`. This satisfies the Demand by making sequential
bodies work natively everywhere without `(do ...)`.

## Decision

1. **Multi-expression bodies in `src/lower.rs`.** Allow 1 or more body
   expressions in:
   - `(fn [params] e1 e2 ... eN)` (and `(fn ^ret [params] e1 ... eN)`),
   - `(let [bindings...] e1 e2 ... eN)`,
   - `(loop [bindings...] e1 e2 ... eN)`.
   Desugar `e1 e2 ... eN` iteratively during lowering into nested wildcard
   `Let` bindings (`_ = e1`, ..., `eN`), so `typer.rs`, `bytecode.rs`, and
   `eval.rs` need zero new IR or bytecode variants.
2. **Tail position and `recur`.** Because `e1 .. e_{N-1}` sit in binding-value
   position and `eN` sits in the final body position, `recur` is automatically
   valid only in `eN` and rejected in non-tail `e1 .. e_{N-1}`.
3. **Prelude parity.** Update `defn` in `prelude/module.klisp` (and `when` /
   `if-let` / `when-let` where applicable) to accept `?body ...` so multi-form
   bodies work uniformly across core and prelude forms. Keep `(do e1 ... eN)`
   in `STANDARD_PRELUDE` for expression positions such as `if` branches or
   `match` arms.
4. **Type of discarded expressions and `defsyntax` templates.** Non-final
   expressions `e1 .. e_{N-1}` may have any well-typed value (matching Clojure
   and `STANDARD_PRELUDE`'s `do`), while `defsyntax` rule bodies stay
   single-template `([pat...] template)` unchanged because a macro expands to
   one form.

### Rejected alternatives

- Keeping `do` as the only sequencing form: requires `STANDARD_PRELUDE` and
  adds extra nesting to every multi-step `fn`, `let`, and `loop`.
- Adding a new `Expr::Do(Vec<ExprId>)` IR node: duplicates `Let` semantics and
  requires changes across `ir.rs`, `typer.rs`, and `bytecode.rs`.
- Restricting non-final expressions in implicit `do` to `unit`: rejects
  side-effecting host commands that return a value (such as `db/insert -> int`
  or `audit/log -> bool`) unless wrapped in explicit `let [_ ...]`.

## Consequences

- Zero bytecode, VM, or artifact format changes (`ARTIFACT_VERSION = 3`
  unchanged).
- Existing single-expression `fn`, `let`, `loop`, and `defn` forms lower
  identically to before.
- `match` and `recover` arms stay 2-form `(pat expr)` pairs (using `(do ...)`
  when an arm needs multiple statements) to avoid ambiguity between arm
  patterns and body forms.

## Measurement plan

- G1 Core lowering and `recur`: `klisp-spec` cases verify multi-expression
  `fn`, `let`, `loop`, and `defn` evaluate sequentially (both pure and `! {io}`
  commands), enforce `recur` only in final position, and reject empty bodies.
- G2 Bare dialect: unit test confirms multi-expression `fn`/`let`/`loop` work
  under `Dialect::new()` with no prelude.
- G3 Full gates: `cargo test --all-features`, `cargo test --no-default-features`,
  clippy, fmt, and `scripts/callgraph-gate.sh` pass with zero new cycles.

## Tasks

- [x] T1 Allow 1+ body expressions (implicit `do` desugared iteratively to wildcard `Let` bindings) in `fn`, `let`, and `loop` in `src/lower.rs`, update `defn` in `prelude/module.klisp` (and `when`/`when-let` where applicable) to forward multi-form bodies, and add unit tests in `src/lower_tests.rs`
- [ ] T2 Add `klisp-spec` cases verifying multi-expression `fn`, `let`, `loop`, and `defn` (pure, `! {io}`, `recur` tail checks, empty-body refusals) and update `docs/guide/language.md` (after: T1)
- [ ] G1 Run `klisp-spec` verifying multi-expression `fn`, `let`, `loop`, and `defn` sequencing, `recur` tail-only check, and empty-body refusals (after: T2)
- [ ] G2 Run unit test verifying multi-expression `fn`/`let`/`loop` under bare `Dialect::new()` with no prelude (after: T2)
- [ ] G3 Run full tests (`--all-features` and `--no-default-features`), doc-tests, clippy (`-D warnings` both matrices), rustfmt on touched files, and `scripts/callgraph-gate.sh` confirming zero new cycles from ADR-040 (after: T2)
