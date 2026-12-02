---
id: ADR-017
title: Core partial application via compile-time closure desugaring
status: proposed
date: 2026-12-02
status_date: 2026-12-02
summary: Add Clojure-style partial with deferred arity inference and compile-time desugaring to Callable::Closure
depends_on: [ADR-002, ADR-006, ADR-008, ADR-015]
supersedes: []
superseded_by: []
---

# ADR-017: Core partial application via compile-time closure desugaring

## Context

`klisp` represents functions with multi-argument types
`Type::Fn(Vec<Type>, Box<Type>)` (`src/types.rs`) and enforces exact arity at
compile time (`src/typer.rs`). Authors passing specialized callbacks to
higher-order builtins such as `map`, `filter`, `fold`, `update`, `io/map`, or
`pipe/map` must write explicit wrapper lambdas such as `(fn [x] (+ 1 x))` or
`(fn [b c] (f a b c))` even when only fixing leading arguments.

Clojure addresses this ergonomically with `(partial f arg1 ...)` (matching
`PRD-001` R13). A `defsyntax` macro in `prelude/standard.klisp` cannot express
general `partial` because pattern macros do not know the target function's
arity. Meanwhile, the bytecode VM (`src/bytecode.rs`, `src/eval.rs`) already
supports closures (`Callable::Closure`, `Op::MakeClosure`) and tail-call
dispatch (`Op::TailCall(u16)`) across closures, builtins, `io` commands, and
`pipe` sources, with `Budget` capture accounting and `IoCache` continuation
serialization (`src/artifact.rs`).

## Decision

1. **Direct-call core builtin (`partial`).**
   Add `(partial f arg1 ...)` in the default zero-feature core (no Cargo
   feature flag). Like `str`, `assoc`, `dissoc`, and `merge`
   (`Checker::direct_builtin` in `src/typer.rs`), `partial` is locally
   shadowable by parameters or `let` bindings (for example `(fn [partial]
   (partial 1))` calls the parameter). Referencing `partial` bare as a
   first-class value without call arguments is rejected with a compile-time
   diagnostic because its type depends on the target function's arity.
   Because `partial` is a core form rather than a macro,
   `CompiledFn::expanded()` preserves `(partial ...)` verbatim so expanded
   source remains readable and compiles with an empty `Dialect`.

2. **Strict arity and typing rules (`src/typer.rs`).**
   - For `(partial f a1 ... ak)` targeting an `n`-argument function `f` of type
     `(fn (T1 ... Tk Tk+1 ... Tn) R)`, require `1 <= k < n`. Supplying zero
     bound arguments `(partial f)` or all `n` arguments `(partial f a1 ... an)`
     or more than `n` arguments is a compile-time type error.
   - Unify `a1 ... ak` with `T1 ... Tk` and type the expression as
     `(fn (Tk+1 ... Tn) R)`.
   - **Deferred arity inference:** When `f`'s type is still an unconstrained
     type variable at the `partial` site (for example
     `(fn [f x xs] (map (partial f x) xs))`), record a deferred constraint in
     `Checker::constraints` and resolve it in `settle()` once either `f` or the
     expected result type unifies with a concrete `Type::Fn`. If neither fixes
     the arity by the end of `settle()`, report a clear compile-time diagnostic
     naming the `partial` site.
   - **Variadic builtins:** When `partial` targets a variadic direct-call
     builtin (`assoc`, `dissoc`, `merge`, `str`), use its canonical fixed
     first-class signature (`assoc` 3 args, `dissoc` 2 args, `merge` 2 args,
     `str` 1 arg).

3. **Compile-time desugaring to `Callable::Closure` (`src/bytecode.rs`).**
   The typer records the resolved remaining arity `m = n - k` for each
   `partial` call site and passes that map to `bytecode::compile_functions`.
   At each `partial` call site, the compiler:
   - Evaluates `f` and `a1 ... ak` eagerly left-to-right once at creation time
     (matching strict klisp and Clojure semantics, including `!` / `io/await`
     expressions in `^(io _)` functions).
   - Emits a synthetic wrapper `Chunk` taking `m` parameters that loads the
     captured `[f, a1, ..., ak]` followed by parameters `0 .. m-1` and
     executes `Op::TailCall(n)`.
   - Materializes the result with `Op::MakeClosure`, reusing existing closure
     `Budget` accounting, `Func::drop` iterative capture unlinking, `IoCache`
     serialization, and `CompiledFn` artifact text with zero new VM opcodes,
     zero new `Callable` variants, and zero format changes.

### Rejected alternatives

- **Automatic ML-style currying of all functions:** Weakens strict compile-time
  arity errors (turning a forgotten argument into a distant type mismatch),
  clashes with multi-argument host `Signature`s and variadic builtins, and
  would rewrite `Type::Fn`, `eval.rs`, `bytecode.rs`, and `IoCache`.
- **Strict 1-arg-at-a-time `(curry f)`:** Produces noisy nested parentheses in
  prefix Lisp (`(((curry f) a) b) c)`), departs from Clojure vocabulary
  (`PRD-001` R13), and allocates one closure per argument stage.
- **Prelude-only placeholder macro (`cut` / `partial1` in `STANDARD_PRELUDE`):**
  Requires the `macros` feature and explicit `_` slots (or fixed-arity
  variants) because pattern macros cannot inspect `f`'s arity. Can still be
  added later as an independent prelude macro if trailing-argument binding is
  needed.
- **Reserved special form for `partial`:** Forbids `partial` as a parameter or
  local variable name, risking breakage in existing scripts where
  `direct_builtin` shadowing avoids it.
- **Allowing `k = 0` or `k = n` boundary arities (Clojure behavior):** Lets
  no-op `(partial f)` and accidental full application `(partial f a b)` pass
  silently; explicit `(fn [] (f a b))` is clearer for 0-arg thunks in a
  statically typed language.
- **Requiring `f`'s arity to be known immediately (no deferred constraint):**
  Rejects idiomatic higher-order helpers like
  `(fn [f x xs] (map (partial f x) xs))` even though `map` constrains the
  partial result's arity.
- **Runtime `Callable::Partial` variant:** Avoids passing a typer arity map to
  `bytecode.rs` and could flatten nested partials at runtime, but requires a
  new `Callable` variant, dispatch branches in `eval.rs`, `Func::drop`
  handling, and an additive `IoCache` codec tag.

## Consequences

- Authors gain Clojure-style `(partial f a1 ...)` across all feature
  combinations (including zero-feature core, `io`, `pipe`, `macros`, and
  `modules`), with higher-order inference working in both directions.
- `CompiledFn` artifacts, `Journal` logs, and `IoCache` snapshots stay 100%
  backward-compatible with no new opcodes or codec tags.
- `partial` binds leading arguments only; binding trailing or middle arguments
  still uses `(fn [x] ...)` (or a future prelude macro).
- `bytecode::compile_functions` receives a small side-table of resolved
  remaining arities from the typer for `partial` call sites.
- Nested `(partial (partial f a) b)` compiles to two thin `Op::TailCall`
  wrapper closures rather than flattening into one capture vector.

## Measurement plan

- `cargo test` passes with unit tests covering:
  - Typing and evaluation of `(partial f a1 ...)` on builtins, closures,
    recursive functions, nested partials, and variadic builtins (`assoc`,
    `dissoc`, `merge`, `str` at canonical arity).
  - Deferred arity inference where `f` is an unconstrained parameter whose
    arity is fixed by `map`, `filter`, `fold`, or another caller, plus clear
    compile-time errors when neither `f` nor context fixes the arity.
  - Compile-time rejection of `k = 0`, `k = n`, `k > n`, non-function targets,
    and bare uncalled `partial`.
  - Local shadowing `(fn [partial] (partial 1))`.
  - Eager once-at-creation evaluation of `f` and bound arguments, `Op::TailCall`
    dispatch, and `BudgetExceeded` enforcement on closure captures.
- `cargo test --all-features` passes with tests covering:
  - `(partial cmd arg)` on host `io` commands and `^(io _)` functions,
    including `!` / `io/await` in bound arguments and `IoCache` snapshot/resume.
  - `(partial ...)` inside `pipe/map`, `pipe/filter`, `pipe/eval_map`, and
    `update` callbacks, plus purity rejection of `!` inside pure pipe callback
    partial arguments.
  - `CompiledFn::expanded()` preserving `(partial ...)` and round-tripping
    through `declare` with an empty `Dialect`, and `CompiledFn` artifact
    serialization round-trip.
  - `declare_module` partial application of module `def`s.
- `cargo test --doc --all-features` and
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with
  updated documentation.
- Existing stored-journal and artifact corpus tests under `tests/` pass
  unchanged.
