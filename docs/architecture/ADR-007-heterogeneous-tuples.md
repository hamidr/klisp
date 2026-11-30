---
id: ADR-007
title: Heterogeneous fixed-arity tuples with vector literals and pattern destructuring
status: implementing
date: 2026-11-30
status_date: 2026-11-30
summary: Add fixed-arity heterogeneous tuples (tuple T1 .. Tn) with [e1 .. en] vector literals, destructuring, and fst/snd
depends_on: [ADR-001, ADR-002, ADR-004, ADR-006]
supersedes: []
superseded_by: []
---

# ADR-007: Heterogeneous fixed-arity tuples with vector literals and pattern destructuring

## Context

`klisp` collections today are strictly homogeneous: `(list T)` (`'(1 2 3)`),
`(set K)` (`#{1 2}`), and `(map K V)` (`{"a" 1}`) in `src/types.rs:11-13`.
Vector syntax `[...]` is currently reserved only for `fn` parameter lists,
`let` binding lists, and `defsyntax` macro pattern headers; writing `[a b]` in
expression position or pattern position is rejected (`src/lower.rs:247`,
`src/lower.rs:370`).

Without a fixed-arity heterogeneous product type, multi-value returns and stream
combinators cannot pair values of different types:

1. **Stream generators and zipping (ADR-008).** `pipe/unfold` needs a step
   function `('s) -> (option (tuple 'a 's))` that yields an emitted element `'a`
   alongside a differently typed state `'s`, `pipe/zip` needs to pair
   `(pipe 'a)` and `(pipe 'b)` into `(pipe (tuple 'a 'b))`, and
   `pipe/enumerate` needs `(pipe (tuple int 'a))`.
2. **Parallel IO and accumulators.** Functions that fold or combine two
   different types (such as a count `int` and a label `text`) cannot return
   both without encoding one into text.

## Decision

1. **Tuple type `(tuple T1 .. Tn)` (`src/types.rs`, `src/typer.rs`).**
   - Add `Type::Tuple(Vec<Type>)` for arity $n \ge 2$, formatted as
     `(tuple T1 T2 .. Tn)`.
   - Two tuple types unify if and only if they have the same arity $n$ and each
     element type unifies positionally (`t1[i]` with `t2[i]`).
   - A tuple is equatable (`=` / `!=`) when all of its element types are
     equatable (`is_equatable` in `src/typer.rs:25`).
2. **Vector literal syntax `[e1 e2 .. en]` (`src/lower.rs`, `src/ast.rs`).**
   - In expression position, a vector `[e1 e2 .. en]` with $n \ge 2$ lowers to
     `Kind::Tuple(Vec<E>)`. A 0-element or 1-element vector in expression
     position is a compile-time diagnostic (`"a tuple needs at least 2 elements"`).
   - `fn` parameter vectors `(fn [x y] ...)`, `let` binding vectors
     `(let [x 1 y 2] ...)`, and `defsyntax` pattern vectors remain syntactic
     positions, so `[e1 e2]` in expression position is unambiguous.
3. **Tuple destructuring in `let` and `match`, plus `fst` / `snd` (`src/lower.rs`, `src/builtins.rs`).**
   - In pattern position (`let` binding left-hand sides and `match` arms), a
     vector `[p1 p2 .. pn]` with $n \ge 2$ lowers to `PatKind::Tuple(Vec<Pat>)`.
   - `Pat::is_irrefutable` holds for `PatKind::Tuple(pats)` when every inner
     pattern `p` is irrefutable, allowing `(let [[a b] pair] ...)` directly,
     and `exhaustive` in `src/typer.rs:807` treats a tuple of exhaustive/irrefutable
     sub-patterns as exhaustive.
   - Built-ins `fst : ((tuple 'a 'b)) -> 'a` and `snd : ((tuple 'a 'b)) -> 'b`
     provide direct projections on 2-tuples; tuples of any arity $n \ge 2$ are
     destructured via `let` or `match`.
4. **Runtime representation, bytecode, and EDN serialization (`src/value.rs`, `src/bytecode.rs`, `src/edn_codec.rs`, `src/journal.rs`, `src/artifact.rs`).**
   - `Value::Tuple(Arc<Vec<Value>>)` stores the evaluated elements, charged to
     the memory budget on construction via `Op::MakeTuple(u16)`.
   - `CommandType::Tuple(Vec<CommandType>)` allows host commands and `Journal`
     entries to pass and record fixed-arity tuples across the host IO boundary.
   - In `edn_codec.rs`, `journal.rs`, and `artifact.rs` (used by
     `Journal::to_text`, `CompiledFn::to_artifact_text`, and `IoCache::to_text`),
     `Value::Tuple` serializes as `(tuple v1 v2 .. vn)` (with $n \ge 2$), which
     is disjoint from v1 journal lists `[...]` (`Value::List`), option values
     `(some x)`, maps `{...}`, and sets `#{...}`, keeping v1 journals and
     artifacts backwards-compatible.

### Rejected alternatives

- **Heterogeneous lists `'(1 "a")`**: destroys Hindley-Milner list element type
  inference (`car`, `cdr`, `map`, `filter`).
- **Using `(tuple a b)` call syntax instead of `[a b]` vectors**: leaves Clojure's
  `[...]` vector literal unused in expressions and cannot destructure symmetrically
  as `[a b]` in `let` and `match` without colliding with call-pattern syntax
  `(some x)` / `(cons h t)`.
- **Allowing 0-tuples `[]` or 1-tuples `[x]`**: a 0-tuple duplicates `nil`/unit
  with no current use, and a 1-tuple `[x]` is visually easily confused with a
  1-element parameter or binding vector.

## Consequences

- Clojure's `[a b]` vector literal gains a clean, statically typed meaning in
  expressions and patterns (fixed-arity heterogeneous tuple) while `'(a b c)`
  remains the variable-length homogeneous list.
- `let` destructuring `(let [[item next_state] pair] ...)` works with zero runtime
  branch overhead because `PatKind::Tuple` is irrefutable when its children are
  irrefutable.

## Measurement plan

Run from the klisp repository root. A `cargo test <filter>` gate passes only if
it runs at least one test.

- **Tuple type inference & diagnostics**: `cargo test tuple_typing` verifies
  `[1 "a"] : (tuple int text)`, nested tuples, arity mismatch errors, 0/1-element
  vector diagnostics, `=` / `!=` equatability checks (refusing tuples containing
  functions or `io`), and `fst` / `snd` on pairs.
- **Destructuring & bytecode execution**: `cargo test tuple_eval_and_patterns`
  verifies `(let [[a b c] [1 "two" true]] ...)`, nested `match` arms over tuples
  and options (`(some [x s])`), and memory-budget accounting on tuple allocation.
- **Boundary & EDN round-trip**: `cargo test --all-features tuple_codec_and_io`
  verifies `Value::Tuple` round-tripping through `Journal::to_text` / `from_text`,
  `IoCache::to_text` / `from_text`, and `CommandType::Tuple` host commands while
  keeping `journal_corpus_v1` green.

## Tasks

- [x] T1 Add `Type::Tuple(Vec<Type>)`, `[e1 .. en]` expression and pattern lowering (`Kind::Tuple`, `PatKind::Tuple`), `fst`/`snd` builtins, and Hindley-Milner tuple type inference and exhaustiveness rules (`tuple_typing` tests).
- [x] T2 Add `Value::Tuple(Arc<Vec<Value>>)`, `Op::MakeTuple` and tuple pattern matching in the bytecode compiler and VM (`src/bytecode.rs`, `src/eval.rs`, `src/artifact.rs`, `src/macros.rs`), and `tuple_eval_and_patterns` tests (after: T1).
- [x] T3 Add `Value::Tuple` EDN `(tuple v1 .. vn)` serialization (`src/edn_codec.rs`, `src/journal.rs`, `src/artifact.rs`), `CommandType::Tuple(Vec<CommandType>)` host IO command boundary support (`src/io.rs`), user-facing README docs, and `tuple_codec_and_io` tests (after: T2).
- [x] G1 Run `cargo test tuple_typing` and verify tuple inference, diagnostics, equatability, and `fst`/`snd` pass (after: T1).
- [x] G2 Run `cargo test tuple_eval_and_patterns` and verify tuple evaluation, destructuring in `let`/`match`, and memory budget accounting pass (after: T2).
- [ ] G3 Run `cargo test --all-features tuple_codec_and_io` and `cargo test --all-features journal_corpus_v1` and verify EDN round-tripping and `CommandType::Tuple` pass (after: T3).

