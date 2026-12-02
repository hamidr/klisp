---
id: ADR-016
title: Tail-recursive loop and recur over existing VM jump opcodes
status: implementing
date: 2026-12-02
status_date: 2026-12-02
summary: Add loop and recur with irrefutable patterns, fn/loop targets, and exit-path checking using StoreLocal and Jump
depends_on: [ADR-002, ADR-006, ADR-007, ADR-008]
supersedes: []
superseded_by: []
---

# ADR-016: Tail-recursive loop and recur over existing VM jump opcodes

## Context

`klisp` currently has no iterative loop form: authors writing stateful
iteration must either use `fold` over a pre-built list or define a named
recursive helper via `def` (`modules` feature). Named recursion is unavailable
in single-function `declare` sources, and anonymous `fn` values cannot call
themselves.

Meanwhile, the stack bytecode VM (`src/bytecode.rs`, `src/eval.rs`) already
has `Op::StoreLocal(u16)` and `Op::Jump(u32)`, and `verify_chunk_stack`
(`src/artifact.rs:1645-1745`) already permits backward jumps (`target <
code_len`). `Op::Jump` charges fuel and polls cancellation on every step,
`Op::MakeClosure` captures local slots by value, and `IoCache` snapshots
record `locals` and `ip` directly. `loop` / `recur` can therefore run in O(1)
stack space without adding any new VM opcodes, `CallFrame` variants, or
artifact format version bumps.

## Decision

1. **Syntax and AST (`src/ast.rs`, `src/lower.rs`).**
   Add `Kind::Loop(Vec<(Pat, E)>, E)` and `Kind::Recur(Vec<E>)`:
   - `(loop [pat1 init1 pat2 init2 ...] body)` binds each init expression
     sequentially (like `let`) using any irrefutable pattern (`_`, `var`, or
     tuple destructuring `[a b]` per `Pat::is_irrefutable` in
     `src/ast.rs:108`).
   - `(recur expr1 expr2 ...)` evaluates its argument expressions in order
     against the current bindings, then simultaneously rebinds the nearest
     enclosing target and jumps back to its loop head.

2. **Targets, tail-position checking, and typing (`src/typer.rs`).**
   - `recur` targets the nearest enclosing `loop`, or if none, the nearest
     enclosing `fn` (Clojure semantics, enabling stack-safe anonymous
     self-recursion).
   - `recur` is a compile-time error outside tail position. Valid tail
     positions are the body of `loop` or `fn`, both branches of `if`, the
     result clauses of `cond` (including lowered `and`/`or`), all arms of
     `match`, and the body of `let`. Calling `recur` inside call arguments,
     binding RHS expressions, or across a nested `fn` boundary is rejected.
   - `recur` checks exact arity (one expression per `loop` binding pair, or
     one per `fn` parameter) and unifies each argument type with the
     corresponding target binding type.
   - `recur` returns a fresh polymorphic type variable so `(if done acc (recur
     ...))` unifies cleanly with `acc`.
   - Every `loop`, and every `fn` body that contains a `recur` targeting that
     `fn`, must have at least one statically reachable non-`recur` exit path;
     a degenerate loop or `fn` whose every branch unconditionally ends in
     `recur` is rejected at compile time.

3. **Bytecode compilation (`src/bytecode.rs`).**
   - For `loop`: compile each `(pat, init)` binding like `let` (recording each
     binding's allocated slot or `PatRule` with its already-allocated target
     slots), record `loop_start = current_ip()`, and compile `body` with the
     loop target on the compiler's target stack.
   - For `fn`: push the function's allocated parameter slots (which start at
     slot `captures.len()` after closure captures per `src/bytecode.rs:150-157`,
     so captured slots are never overwritten) with `target_ip = 0` onto the
     compiler's target stack before compiling the body. `recur` tail-position
     checking is independent of `Op::TailCall`'s `!wrap_io` guard
     (`src/bytecode.rs:163`), and jumping to `ip = 0` precedes `Op::WrapIoDone`
     on `^(io _)` functions so IO results are never double-wrapped.
   - For `recur`: evaluate all argument expressions onto the operand stack
     (preserving old locals during evaluation), then pop in reverse order and
     rebind each into its target slot via `Op::StoreLocal` or its saved
     `PatRule` via `Op::TryMatch` + `Op::Jump` + `Op::NoMatch` (matching
     `Kind::Let` in `src/bytecode.rs:328-342`), followed by `Op::Jump(target_ip)`.
   - Extend `collect_lambda_captures` (`src/bytecode.rs:394`) to walk
     `Kind::Loop` (adding loop-bound pattern variables to `bound`) and
     `Kind::Recur` argument expressions.

4. **Macro hygiene (`src/macros.rs`, `macros` feature).**
   Add `hygiene_loop` alongside `hygiene_let`, `hygiene_fn`, and
   `hygiene_match` so `defsyntax` macros emitting `loop` rename
   template-introduced loop bindings without capturing caller variables.

### Rejected alternatives

- **Desugar `loop` to a recursive local `fn` + `Op::TailCall`:** klisp has no
  self-recursive anonymous `fn` (`letrec`), and desugaring would allocate a
  closure and capture vector on every loop entry.
- **`loop`-only `recur` (excluding `fn` targets):** marginally simpler target
  tracking, but breaks Clojure muscle memory for anonymous self-recursive `fn`
  bodies that compile identically via `StoreLocal` + `Jump(0)`.
- **Plain variable names only in `loop` bindings:** inconsistent with `let`
  and awkward when looping over `[k v]` tuples from `entries`.
- **Allow exit-less loops to compile and rely solely on fuel exhaustion:**
  lets obvious unconditional infinite loops pass declaration-time checking
  when a simple reachability flag catches them at compile time.
- **Skip `hygiene_loop` in `src/macros.rs`:** breaks klisp's hygienic macro
  guarantee for any prelude or user macro that expands to `loop`.

## Consequences

- Authors gain O(1)-stack iterative loops and anonymous `fn` self-recursion
  across all feature combinations, including zero-feature builds.
- Bytecode artifacts (`ARTIFACT_VERSION`), `Journal` logs, and `IoCache`
  snapshots remain 100% backward-compatible with zero new opcodes or
  `CallFrame` variants.
- Every iteration charges fuel and polls cancellation via `Op::Jump`, and
  `!` / `io/await` inside a `loop` suspends and resumes through existing
  `IoCache` local-slot + `ip` snapshots.
- Closures created inside a `loop` capture local slots by value
  (`Op::MakeClosure`), so `recur` rebinding never mutates captured values.
- `CompiledFn::expanded()` remains macro-free and preserves `loop` / `recur`
  directly as core forms.

## Measurement plan

- `cargo test` passes with unit tests covering `loop`/`recur` (scalar and
  tuple-destructured bindings, nested `loop` shadowing, `fn`-targeted `recur`,
  closure capture isolation across iterations, fuel exhaustion on long loops,
  compile-time rejection of non-tail `recur`, arity/type mismatch, and
  exit-less `loop`), plus artifact round-trip (`to_artifact_text` /
  `from_artifact_text`) verifying `verify_chunk_stack` accepts backward jumps.
- `cargo test --all-features` passes with `!` / `io/await` inside `loop` and
  `fn`-targeted `recur` (including `IoCache` snapshot/resume mid-loop) and
  `hygiene_loop` macro tests in `src/macro_tests.rs`.
- `cargo test --doc --all-features` and
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass.
- Existing stored-journal and artifact corpus tests under `tests/` pass
  unchanged.

## Tasks

- [x] T1 Implement `loop` and `recur` across `src/ast.rs`, `src/lower.rs`, `src/typer.rs`, and `src/bytecode.rs` (irrefutable patterns, `loop`/`fn` targets, tail-position/arity/type/exit-path checking, `StoreLocal`/`TryMatch` + `Jump`, `collect_lambda_captures`) with lowering, typing, execution, closure-capture, fuel, and artifact round-trip tests
- [ ] T2 Add `hygiene_loop` in `src/macros.rs` (`macros` feature) so `defsyntax` macros emitting `loop` rename template bindings hygienically, with macro hygiene and `CompiledFn::expanded()` tests in `src/macro_tests.rs` (after: T1)
- [ ] T3 Add `!`/`io/await` and `IoCache` snapshot/resume mid-loop tests for `loop` and `fn`-targeted `recur` in `src/io_tests.rs` (verifying `Op::WrapIoDone` is not double-applied on `^(io _)` `fn`-recur) (after: T1)
- [ ] T4 Update user-facing documentation (`README.md` and rustdoc/doc-tests) for `loop` and `recur` (after: T1, T2)
- [ ] G1 `cargo test` passes covering scalar/tuple `loop`/`recur`, nested loops, `fn`-targeted `recur`, closure capture isolation, fuel exhaustion, compile-time rejections, and artifact round-trip verifying `verify_chunk_stack` accepts backward jumps (after: T1)
- [ ] G2 `cargo test --all-features` passes covering `!`/`io/await` + `IoCache` snapshot/resume inside `loop`/`fn`-`recur` and `hygiene_loop` macro tests (after: T2, T3)
- [ ] G3 `cargo test --doc --all-features` and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with updated documentation (after: T4)
- [ ] G4 Existing stored-journal and artifact corpus tests under `tests/` pass unchanged (after: T1, T2, T3)
