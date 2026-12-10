---
id: ADR-044
title: Shorthand anonymous lambdas via #fn reader tag
status: proposed
date: 2026-12-10
status_date: 2026-12-10
summary: Add #fn (...) shorthand anonymous lambdas with %, %1..%N placeholders via clojure-reader Tagged forms
depends_on: [ADR-002, ADR-017, ADR-032]
supersedes: []
superseded_by: []
---

# ADR-044: Shorthand anonymous lambdas via #fn reader tag

## Context

`klisp` uses `clojure-reader 0.7.1` (an EDN reader, `src/syntax.rs:7`) whose
`NodeKind` includes `Tagged(&str, Span, Box<Node>)` (`src/syntax.rs:1535`,
currently mapped to `SyntaxKind::Unsupported`) but does not include Clojure's
non-EDN `#(...)` dispatch macro. Today, every inline callback in `map`,
`filter`, `fold`, or `pipe/map` must be written with full `(fn [x] ...)`
syntax (or `(partial ...)` when arguments are purely prefix).

## Demand

Callbacks in `pipe/*` pipelines and collection transforms (`map`, `filter`,
`fold`, `update`) are the most frequent lambdas in `klisp` scripts. Writing
`(pipe/map s (fn [x] (+ (:score x) 1)))` or `(filter (fn [x] (> x 0)) xs)` is
repetitive compared to shorthand lambdas, while adding a custom lexer or
forking `clojure-reader` for `#(...)` would violate `klisp`'s two-dependency
EDN reader design (ADR-004). Using valid EDN tag syntax `#fn (+ (:score %) 1)`
or `#fn (+ %1 %2)` works directly with `clojure-reader 0.7.1` with zero new
dependencies.

## Objective

Pass condition: `#fn <expr>` (for example `#fn (+ % 1)` or `#fn (+ %1 %2)`)
desugars iteratively during syntax conversion / lowering into a standard
`(fn [__arg1 ...] <expr>)` lambda with Hindley-Milner type inference, rejects
nested `#fn` forms and invalid `%` placeholders with clear `Diagnostic`s, and
produces macro-free `(fn ...)` in `CompiledFn::expanded()` (so artifacts and
`recompile_artifact` need zero changes). This satisfies the Demand by making
short callbacks concise while staying 100% valid EDN.

## Decision

1. **EDN tag syntax `#fn <body-form>`.** In `src/syntax.rs:1535`, handle
   `NodeKind::Tagged("fn", span, inner)` by lowering it (either directly in
   `syntax.rs` or via a dedicated `SyntaxKind::AnonFn` lowered in `lower.rs`)
   into an anonymous `(fn [p1 ... pN] body)` form. All other tags remain
   `SyntaxKind::Unsupported`.
2. **Placeholder rules.**
   - `%` and `%1` both refer to parameter 1; `%2`, `%3`, ..., `%N` refer to
     parameters 2..N (arities up to a reasonable cap such as 16; `%0` or
     negative/non-integer `%foo` is rejected with a `Diagnostic`).
   - Parameter count is `max(placeholder indices)` (or `0` when no `%`
     placeholder appears, producing `(fn [] body)`).
   - Nested `#fn` inside `#fn` is rejected with a clear `Diagnostic` (matching
     Clojure's `#(...)` rule, preventing ambiguous `%` capture).
3. **Zero IR/bytecode/artifact impact.** Because `#fn` desugars to a normal
   `fn` form before typing and bytecode generation, `ir.rs`, `typer.rs`,
   `bytecode.rs`, `eval.rs`, and `artifact.rs` need zero new variants, and
   `CompiledFn::expanded()` emits standard `(fn [...] ...)`.
4. **Stack safety.** Scanning the body for `%` placeholders and rewriting them
   runs iteratively on an explicit worklist within `SourceLimits` and the
   ADR-032 call-graph gate.

### Rejected alternatives

- Forking `clojure-reader` to add non-EDN `#(...)`: breaks EDN compatibility
  and adds a custom parser maintenance burden.
- Using a `defsyntax` prelude macro `(f (+ % 1))`: requires loading a prelude
  and cannot inspect arbitrary nested `%1..%N` placeholders hygienically in
  pattern macros.

## Consequences

- Short callbacks work out of the box in bare `Dialect::new()` with zero
  prelude and zero artifact format changes.
- `SourceLimits::max_nesting` already counts `#tag` as one nesting level
  (`src/syntax.rs:17`), so `#fn` respects existing nesting caps automatically.

## Measurement plan

- G1 Shorthand lambdas: `klisp-spec` cases verify `#fn (+ % 1)`, `#fn (+ %1
  %2)`, `#fn 42` (0-arity), `#fn` inside `map`/`filter`/`pipe/map`, and
  refusals for nested `#fn`, `%0`, and invalid `%foo` placeholders.
- G2 Expanded round-trip: unit test confirms `CompiledFn::expanded()` contains
  standard `(fn [...] ...)` and round-trips cleanly through artifacts.
- G3 Full gates: `cargo test --all-features`, `cargo test --no-default-features`,
  clippy, fmt, and `scripts/callgraph-gate.sh` pass with zero new cycles.

## Open questions

- Should `#fn` desugar in `src/syntax.rs` (so macros see a normal `(fn ...)`
  form) or in `src/lower.rs` (so `syntax/text` preserves `#fn (+ % 1)` as
  written)?
- Should `%` be forbidden when `%1` is also used in the same `#fn`, or allowed
  as an alias for `%1` (matching Clojure)?
