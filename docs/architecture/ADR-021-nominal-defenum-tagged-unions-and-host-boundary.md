---
id: ADR-021
title: Nominal defdata tagged unions with exhaustive match and host boundary
status: implementing
date: 2026-12-03
status_date: 2026-12-03
summary: Add nominal defdata tagged unions (Enum/Variant), exhaustive match, Value::Variant, BoundaryType::Enum, and codecs
depends_on: [ADR-003, ADR-006, ADR-018, ADR-019, ADR-020]
supersedes: []
superseded_by: []
---

# ADR-021: Nominal `defdata` tagged unions with exhaustive `match` and host boundary

## Context

ADR-020-compound-type-annotations-and-deftype-aliases adds full compound `^`
type annotations and compile-time structural `deftype` aliases. Two modeling
capabilities remain missing for expressive domain logic in `klisp` scripts and
Rust host boundaries:

1. **No user-defined sum types (tagged unions).** Only the built-in `option`
   type (`some` / `nil`) supports tagged branching in `match`. Scripts cannot
   model multi-variant domain events, state machines, or typed error outcomes
   with compiler-enforced exhaustiveness.
2. **No nominal wrapper types.** Because `deftype` is structural, two aliases
   over the same underlying representation (such as `UserId` and `OrderId` over
   `int`) are interchangeable.

## Decision

1. **Add top-level `(defdata Name Variant...)` declarations.**
   - `defdata` is a top-level module form alongside `def`, `defsyntax`,
     `deftype`, and `include` (`src/module.rs`, `src/lower.rs`), shareable
     across modules via `include`, and is also accepted in `include`d files
     under `--features include` without `modules`
     (`parse_declaration_with_includes`, matching ADR-020's `deftype` rule) so
     single-function `declare_with` scripts can import shared ADT libraries.
   - Monomorphic and non-recursive in v1: duplicate enum names, duplicate
     variant tags within an enum, names shadowing builtin types or `deftype`
     aliases, empty variant lists, and cyclic definitions (including mutual
     cycles between `deftype` and `defdata`, resolved in one unified
     cycle-checked pass in `src/lower.rs`) are compile-time `Diagnostic`
     errors.
   - Each variant carries **zero or one payload** (using ADR-020's compound
     type annotation grammar, forbidding `(io ...)`, `(open ...)`, and
     `(pipe ...)` directly or through a `deftype` alias so open records, IO
     handles, and pipes cannot be smuggled into enum values, return positions,
     or journals):
     - Unit variant: `Pending`
     - Payload variant: `(Signup {:email text})` or `(Err text)`
     - A single-variant `defdata` (for example `(defdata UserId (UserId int))`)
       serves as a nominal newtype distinct from `int` and other wrappers.
2. **Namespaced `Enum/Variant` constructors and `match` patterns.**
   - Constructors and patterns use the enum name as a namespace:
     `Event/Pending`, `(Event/Signup {:email "a@example.test"})`, and in
     `match`:
     ```clojure
     (match ev
       Event/Pending        "waiting"
       (Event/Signup {:email e}) e
       (Event/Deleted {:id id})  (str "deleted:" id))
     ```
   - `Enum/Variant` prevents variant-name collisions across enums and
     `include`d modules and matches `klisp`'s `io/done` and `set/union` naming
     conventions.
   - Payload constructors are first-class functions `(PayloadType) -> Enum`
     (usable in `map`, `partial`, etc.); unit variants are values of type
     `Enum`.
3. **Nominal typing, exhaustive `match`, macro hygiene, and equality rules.**
   - Add `Type::Enum(Arc<str>, BTreeMap<Arc<str>, Option<Type>>)` (nominal by
     enum name; two distinct `defdata` declarations never unify even if their
     variants have identical shapes).
   - `match` on a `Type::Enum` uses type-directed exhaustiveness checking
     (`exhaustive` in `src/typer.rs` takes the resolved scrutinee `Type`),
     verifying every variant is covered (and recursively checking each
     variant's payload sub-patterns) unless a wildcard `_` / binding arm is
     present, and rejecting duplicate or unreachable variant arms and
     wrong-enum patterns at compile time.
   - `src/macros.rs` treats qualified `Enum/Variant` symbols (containing `/`)
     in pattern positions as constructor/tag heads rather than alpha-renamed
     pattern variables.
   - `=` / `!=` (`Want::Eq`) is permitted on a `Type::Enum` iff every variant's
     payload type is equatable (matching closed `Type::Record`). `Type::Enum`
     is disallowed for `Want::Num`, `Want::Ord`, and `KeyType` (map/set keys).
4. **Full host boundary, VM, and codec support.**
   - Add `Value::Variant { enum_name: Arc<str>, tag: Arc<str>, payload: Option<Arc<Value>> }`
     (matching `Value::Option`'s `Arc<Value>` for O(1) cloning), handled in
     `Value`'s iterative `Drop` worklist (`src/value.rs`), `Budget` heap
     accounting, and structural equality (comparing `enum_name`, `tag`, and
     `payload`).
   - Add `BoundaryType::Enum { name: String, variants: BTreeMap<String, Option<BoundaryType>> }`
     (non-recursive finite tree) with `matches_value` checking enum name,
     variant tag, and payload presence/type, plus `is_boundary_value` support
     so variants can also appear inside `BoundaryType::OpenRecord` /
     `CommandType::OpenRecord` extra fields.
   - Do not add a separate `CommandType::Enum` enum variant:
     `CommandType::Scalar` and `CommandType::Option` already wrap
     `BoundaryType`, so expose `CommandType::enum_type(name, variants)`
     returning `CommandType::Scalar(BoundaryType::Enum { .. })` (matching
     `CommandType::unit()` from ADR-019, avoiding duplicate representations and
     an extra artifact codec tag).
   - Add additive VM opcodes (`Op::MakeVariant`) and `PatRule::Variant` with
     `verify_chunk_stack` validation, plus backward-compatible artifact,
     `IoCache`, and journal EDN codecs (preserving all existing tags).

### Rejected alternatives

- **Use `defenum` instead of `defdata`:** familiar to Rust hosts, but
  connotes bare tag-only enums to C/Java/TS readers and reads awkwardly for
  single-variant nominal newtypes (`(defdata UserId (UserId int))`); `defdata`
  pairs cleanly with `deftype` (structural alias vs nominal ADT).
- **Bare `Variant` constructor names instead of `Enum/Variant`:** shorter at
  call sites, but collides whenever two enums in a module or `include` share
  common tag names like `Pending` or `Active`.
- **Multi-field positional variant payloads `(Move int int)`:** adds extra
  arity and destructuring syntax; zero-or-one payload (using `{:x int :y int}`
  or `[int int]`) is uniform across `Value::Variant`, `match`, and host codecs.
- **Script-internal enums only (no host boundary):** prevents hosts from
  passing typed event enums or receiving `Result`-like enum outcomes across
  `Signature` and `CommandSig`.
- **Recursive `defdata` or parameterized `(defdata Result [t e] ...)` in v1:**
  recursive enums require a type-table indirection in `Signature` and artifact
  codecs, and generics add monomorphized boundary export; keeping v1
  monomorphic and non-recursive keeps `BoundaryType::Enum` a finite tree and
  leaves syntax open for a later extension.
- **Disallow `=` / `!=` on enums:** forces boilerplate `match` expressions in
  tests and scripts even for pure data enums.
- **Gate `defdata` behind `modules` only:** prevents single-function
  `declare_with` hosts using `--features include` from sharing `defdata`
  libraries via `(include "types.klisp")` (inconsistent with ADR-020's
  `deftype`).

## Consequences

- **Full ML-style domain modeling across host and script:** Rust hosts and
  `klisp` modules can share typed sum types (`Event`, `Outcome`, nominal
  newtypes like `UserId`) with compile-time exhaustiveness and pre-run host
  boundary validation.
- **Additive VM and codec surface:** introduces `Value::Variant`,
  `BoundaryType::Enum` (with `CommandType::enum_type(...)` reusing
  `CommandType::Scalar`), `Op::MakeVariant`, `PatRule::Variant`, and new
  artifact/journal tags while keeping existing v1 artifacts and journals
  backward-compatible.
- **Finite enum trees in v1:** recursive ADTs (such as JSON or AST trees) are
  deferred until a future ADR adds a type-environment table to `Signature` and
  artifacts.

## Measurement plan

- **Core `defdata`, `match`, and equality:** `cargo test` verifies unit and
  payload variants, single-variant nominal newtypes (`UserId` vs `OrderId`
  rejection), `Enum/Variant` constructors as first-class values, type-directed
  exhaustive `match` (missing variant, non-exhaustive payload sub-patterns,
  duplicate arm, wrong-enum pattern diagnostics), `=`/`!=` on equatable enums
  and rejection on non-equatable payloads / `Num` / `Ord` / `KeyType`, mutual
  `deftype`/`defdata` cycle, duplicate, builtin-shadowing, and forbidden
  `(io ...)`/`(open ...)`/`(pipe ...)` payload diagnostics, `BudgetExceeded`
  and iterative `Drop` stack safety, and artifact round-trips.
- **Host boundary, IO, modules, and codecs:** `cargo test --all-features`
  verifies `defdata` shared across `include`, `BoundaryType::Enum` and
  `CommandType::enum_type(...)` in IO `commands` and `pipe_sources`,
  `Value::Variant` inside `OpenRecord` extra fields, `Journal` and `IoCache`
  round-trips, and `defsyntax` macro hygiene for `Enum/Variant` patterns.
- **Documentation:** `cargo test --doc --all-features` and
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with
  updated `docs/guide/`, `README.md`, and rustdoc.

## Tasks

- [x] T1 Add `Value::Variant` (`src/value.rs` with iterative `Drop`, `Budget` accounting, structural equality, and `is_boundary_value`), `Type::Enum` (`src/types.rs` nominal typing, `Want::Eq` on equatable payloads, rejection for `Num`/`Ord`/`KeyType`), `BoundaryType::Enum` (`src/signature.rs`), `CommandType::enum_type` (`src/io.rs`), and backward-compatible `Value::Variant`/`BoundaryType::Enum` artifact, `IoCache`, and journal EDN codecs (`src/artifact.rs`, `src/journal.rs`, `src/edn_codec.rs`) with unit tests
- [ ] T2 Add `Op::MakeVariant` and `PatRule::Variant` (`src/bytecode.rs` with `verify_chunk_stack`, `src/eval.rs`, `src/artifact.rs`), extend `src/ast.rs` (`Hint`, `Expr`, `PatKind`), and update `src/macros.rs` so qualified `Enum/Variant` symbols in pattern positions stay constructor heads rather than alpha-renamed pattern variables, with unit tests (after: T1)
- [ ] T3 Add top-level `(defdata Name Variant...)` in `src/module.rs` and `src/lower.rs` (module forms and `include` with and without `modules` via `parse_declaration_with_includes`), unified cycle-checked `deftype`/`defdata` resolution (duplicate enum/variant, builtin/deftype shadowing, empty variants, mutual cycles, forbidden `io`/`open`/`pipe` payloads), and `Enum/Variant` unit/payload constructor and pattern lowering with unit and integration tests (after: T2)
- [ ] T4 Implement type-directed exhaustive `match` on `Type::Enum` (`exhaustive` in `src/typer.rs` taking resolved scrutinee `Type`, recursive payload sub-patterns, duplicate/unreachable/wrong-enum diagnostics), first-class `(PayloadType) -> Enum` constructor typing, nominal newtype and equality typing, and end-to-end host/IO/pipe_sources/OpenRecord tests (after: T3)
- [ ] T5 Update user-facing documentation (`docs/guide/`, `README.md`, rustdoc and doc-tests) for `defdata`, `Enum/Variant`, exhaustive `match`, `Value::Variant`, `BoundaryType::Enum`, and `CommandType::enum_type` (after: T4)
- [ ] G1 `cargo test` passes verifying core `defdata`, `match`, equality, diagnostics, `BudgetExceeded`, iterative `Drop` stack safety, and artifact round-trips (after: T4)
- [ ] G2 `cargo test --all-features` passes verifying `defdata` across `include`, `BoundaryType::Enum` and `CommandType::enum_type` in IO `commands` and `pipe_sources`, `Value::Variant` in `OpenRecord` extra fields, `Journal`/`IoCache` round-trips, and `defsyntax` macro hygiene (after: T4)
- [ ] G3 `cargo test --doc --all-features` and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with updated documentation (after: T5)
