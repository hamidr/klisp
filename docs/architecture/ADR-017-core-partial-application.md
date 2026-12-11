---
id: ADR-017
title: Core partial application via compile-time closure desugaring
status: superseded
date: 2026-12-02
status_date: 2026-12-11
summary: Add Clojure-style partial with deferred arity inference and compile-time desugaring to Callable::Closure
depends_on: [ADR-002, ADR-006, ADR-008, ADR-015]
supersedes: []
superseded_by: [ADR-048]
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

1. **Direct-call core form (`partial`).**
   Add `(partial f arg1 ...)` in the default zero-feature core (no Cargo
   feature flag). Using the same shadowing check as `Checker::direct_builtin`
   (`src/typer.rs:1209`, checking `self_name`, `vars`, and module `defs`),
   `partial` is locally shadowable by parameters, `let` bindings, or module
   `def`s (for example `(fn [partial] (partial 1))` calls the parameter).
   Because `partial` desugars at compile time and never exists as a runtime
   `Callable::Builtin`, it is **not** added to `enum Builtin`; `typer::call`
   matches unshadowed `Kind::Var("partial")` directly, and `typer::var`
   rejects bare unshadowed `partial` outside call head position with a
   compile-time diagnostic because its type depends on the target function's
   arity. Because `partial` is a core form rather than a macro,
   `CompiledFn::expanded()` preserves `(partial ...)` verbatim so expanded
   source remains readable and compiles with an empty `Dialect`.

2. **Strict arity and typing rules (`src/typer.rs`).**
   - For `(partial f a1 ... ak)` targeting an `n`-argument function `f` of type
     `(fn (T1 ... Tk Tk+1 ... Tn) R)`, require `1 <= k < n`. Supplying zero
     bound arguments `(partial f)`, all `n` arguments `(partial f a1 ... an)`,
     more than `n` arguments, or targeting a 0-arg or 1-arg function is a
     compile-time type error.
   - Unify `a1 ... ak` with `T1 ... Tk` and type the expression as
     `(fn (Tk+1 ... Tn) R)`.
   - **Deferred arity inference:** When `f`'s type is still an unconstrained
     type variable at the `partial` site (for example
     `(fn [f x xs] (map (partial f x) xs))`), record a deferred constraint in
     `Checker::constraints`. Run a fixpoint loop in `settle()` so resolving one
     `partial` constraint (from either `f` or the expected result type) can
     unblock nested deferred partials such as
     `(fn [f a b xs] (map (partial (partial f a) b) xs))`. If neither side
     fixes the arity by the end of `settle()` (including at the end of a module
     SCC in `check_module_defs`, `src/typer.rs:120`, which rejects standalone
     arity-polymorphic helpers like `(def fix1 (fn [f x] (partial f x)))`),
     report a clear compile-time diagnostic naming the `partial` site.
   - **Variadic builtins:** When `partial` targets a variadic direct-call
     builtin, use its canonical fixed first-class signature (`assoc` 3 args,
     `dissoc` 2 args, `merge` 2 args, `str` 1 arg per `src/typer.rs:581`).
     Under `1 <= k < n`, `assoc`, `dissoc`, and `merge` can be partially
     applied (`(partial assoc m)`, `(partial assoc m k)`, `(partial dissoc m)`,
     `(partial merge m)`), while 1-arg `str` is rejected.

3. **Compile-time desugaring to `Callable::Closure` (`src/bytecode.rs`).**
   The typer records the resolved remaining arity `m = n - k` for each
   unshadowed `partial` call site keyed by AST node pointer identity
   (`*const Expr` as `usize`, never `Pos`, so multiple `partial` forms expanded
   from one macro at the same call-site `Pos` never collide) and passes that
   map to `bytecode::compile_functions`. At each `partial` call site, the
   compiler:
   - Evaluates `f` and `a1 ... ak` eagerly left-to-right once at creation time
     (matching strict klisp and Clojure semantics, including `!` / `io/await`
     expressions in `^(io _)` functions) and stores them into `k + 1` fresh
     temporary local slots via `Op::StoreLocal` (since `Op::MakeClosure` in
     `src/bytecode.rs:39` captures local slots, not operand stack values).
   - Emits a synthetic wrapper `Chunk` (`params_count = m`,
     `locals_count = n + 1`) matching `make_frame`'s `[captures..., args...]`
     layout (`src/eval.rs:370-372`): `LoadLocal(0)` through `LoadLocal(n)`,
     `Op::TailCall(n)`, and `Op::Return` (passing `verify_chunk_stack` in
     `src/artifact.rs:1716-1724`).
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
    `dissoc`, `merge` at canonical arity; 1-arg `str` rejected).
  - Deferred arity inference where `f` is an unconstrained parameter whose
    arity is fixed by `map`, `filter`, `fold`, or another caller, including
    nested deferred partials `(map (partial (partial f a) b) xs)`, plus clear
    compile-time errors when neither `f` nor context fixes the arity.
  - Compile-time rejection of `k = 0`, `k = n`, `k > n`, 0-arg/1-arg targets,
    non-function targets, and bare uncalled `partial`.
  - Local shadowing `(fn [partial] (partial 1))`.
  - Eager once-at-creation evaluation of `f` and bound arguments, `Op::TailCall`
    dispatch, and `BudgetExceeded` enforcement on closure captures.
- `cargo test --all-features` passes with tests covering:
  - `(partial cmd arg)` on host `io` commands and `^(io _)` functions,
    including `!` / `io/await` in bound arguments and `IoCache` snapshot/resume.
  - `(partial ...)` inside `pipe/map`, `pipe/filter`, `pipe/eval_map`, and
    `update` callbacks, plus purity rejection of `!` inside pure pipe callback
    partial arguments.
  - Multiple `partial` calls with different remaining arities expanded from one
    `defsyntax` macro (verifying AST-pointer keying without `Pos` collisions),
    `CompiledFn::expanded()` preserving `(partial ...)` and round-tripping
    through `declare` with an empty `Dialect`, and `CompiledFn` artifact
    serialization round-trip.
  - `declare_module` partial application of module `def`s and SCC rejection of
    standalone arity-polymorphic helpers.
- `cargo test --doc --all-features` and
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with
  updated documentation.
- Existing stored-journal and artifact corpus tests under `tests/` pass
  unchanged.

## Tasks

- [x] T1 Add `partial` typing in `src/typer.rs` (unshadowed `Kind::Var("partial")` dispatch, strict `1 <= k < n` arity check, bare `partial` diagnostic, fixpoint deferred arity constraints in `settle()`, canonical variadic builtin arities, and `*const Expr` remaining-arity side-table) with typing unit tests
- [x] T2 Desugar `partial` in `src/bytecode.rs` (`Op::StoreLocal` temporaries, `Op::MakeClosure`, synthetic `Chunk` with `LoadLocal(0..=n)`, `Op::TailCall(n)`, and `Op::Return`), wire `src/lib.rs` and `src/module.rs`, and add core evaluation, shadowing, eager capture, and `BudgetExceeded` tests (after: T1)
- [x] T3 Add `io`, `pipe`, `macros`, and `modules` integration tests (`(partial cmd arg)` and `!`/`io/await` `IoCache` resume, `pipe/*`/`update` callbacks and purity, macro same-`Pos` dual `partial`, `expanded()` and artifact round-trips, `declare_module` partial and SCC rejection) (after: T2)
- [x] T4 Update user-facing documentation (`README.md` and rustdoc/doc-tests) for `(partial f arg1 ...)` (after: T2)
- [x] G1 `cargo test` passes covering `partial` typing, deferred fixpoint inference, boundary/bare/1-arg `str` rejections, shadowing, eager evaluation, `Op::TailCall`, and `BudgetExceeded` (after: T2)
- [x] G2 `cargo test --all-features` passes covering `io` commands/`IoCache`, `pipe`/`update` callbacks and purity, macro same-`Pos` expansion, `expanded()` and artifact round-trips, and `declare_module` (after: T3)
- [x] G3 `cargo test --doc --all-features` and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with updated documentation (after: T4)
- [x] G4 Existing stored-journal and artifact corpus tests under `tests/` pass unchanged (after: T2, T3)
