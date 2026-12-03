---
id: ADR-020
title: Compound type annotations and structural deftype aliases
status: implementing
date: 2026-12-03
status_date: 2026-12-03
summary: Add full compound ^ type annotations (including io, open records) and top-level structural deftype aliases
depends_on: [ADR-001, ADR-003, ADR-007, ADR-008, ADR-009, ADR-018, ADR-019]
supersedes: []
superseded_by: []
---

# ADR-020: Compound type annotations and structural `deftype` aliases

## Context

`klisp`'s Hindley-Milner type checker and `Signature::Display` already support
compound boundary types (`option`, `list`, `map`, `set`, tuples, `pipe`, `io`,
closed records, and parameter-position open records from
ADR-018-structural-typed-records-with-row-polymorphism and
ADR-019-open-record-signatures-any-record-commands-and-unit). However, surface
`^` type annotations (`Hint` in `src/ast.rs`, lowered in `src/lower.rs`) only
permit flat scalars (`^int`, `^float`, `^text`, `^bool`, `^unit`), closed
records whose fields are scalars or nested closed records (`^{:k T}`), and the
wildcard `^(io _)` return flag.

Two ergonomics gaps follow when writing strongly-typed scripts and modules:

1. **No compound return or parameter annotations.** Authors cannot write
   `^(io unit)`, `^(io text)`, `^(option text)`, `^(list {:id int})`, or
   `^(open {:email text})` directly on `fn`/`defn` signatures. A wrong `io`
   payload type is only caught on the Rust host side via `CompiledFn::signature`
   instead of as a compile-time `Diagnostic` pointing at the offending
   expression.
2. **No named type definitions.** Complex record and compound shapes must be
   repeated verbatim across function signatures and modules because module
   top-level forms (`src/lower.rs`) only include `def`, `defsyntax`, and
   `include`.

## Decision

1. **Extend `Hint` (`src/ast.rs`, `src/lower.rs`, `src/typer.rs`) to cover all
   boundary types, `(io T)`, and `(open {:k T})`.**
   - Surface syntax after `^` matches `Signature::Display` 1:1:
     - Scalars: `int`, `float`, `text`, `bool`, `unit`.
     - Containers: `(option T)`, `(list T)`, `(map K V)` (where `K` resolves
       after alias expansion to a boundary key type: `int`, `bool`, or `text`),
       `(set K)` (same key-type rule), `[T1 T2 ...]` (tuples of length >= 2),
       and `(pipe T)` (under `pipe` feature).
     - Records: `{:k T ...}` (closed, non-empty, where field values may be any
       compound type annotation) and `(open {:k T ...})` (open, non-empty,
       unifying with a fresh `RowVar`, meaning "at least these fields" so the
       body may access additional fields; permitted in parameter positions
       including nested containers, rejected anywhere in return position after
       alias expansion per ADR-019).
     - IO return annotations (under `io` feature): replace `Hint::Io` with
       `Hint::Io(Option<Box<Hint>>)` (updating `src/typer.rs` and
       `src/signature.rs` from `== Some(Hint::Io)` to `matches!(...,
       Some(Hint::Io(_)))`). `(io T)` unifies the body's inner type with `T`
       and enables direct-style `!` / `io/await`, while `(io _)` remains
       supported for inferred inner types; `(io ...)` remains forbidden in
       parameter positions and nested inside containers or records.
     - Named types: any `deftype` (or future `defenum`) name in scope, usable
       both at top level (`^User`) and nested inside any compound annotation
       (`^(io (option User))`, `^(list SignupEvent)`).
   - No `^(fn [T1 T2] R)` higher-order function annotations in v1.
2. **Add top-level structural type aliases via `(deftype Name TypeExpr)`.**
   - `deftype` is a top-level module form alongside `def`, `defsyntax`, and
     `include` (`src/module.rs`, `src/lower.rs`), shareable across modules via
     `include`, and is also accepted in `include`d files under `--features
     include` without `modules` (`parse_declaration_with_includes`) so
     single-function `declare_with` scripts can import shared type libraries.
   - Monomorphic and non-recursive in v1: cyclic aliases, duplicate type names,
     and names shadowing builtin type constructors (`int`, `float`, `text`,
     `bool`, `unit`, `option`, `list`, `map`, `set`, `io`, `pipe`, `open`, `_`)
     are compile-time `Diagnostic` errors.
   - Aliases are purely compile-time structural expansions resolved during
     lowering before `Lambda` validation: a `User` alias expands to its
     underlying `Type`, remains compatible with row-polymorphic open-record
     functions and host `Value::Record`s, and requires zero VM, bytecode,
     `Value`, `BoundaryType`, or artifact/journal codec changes. A `deftype`
     may alias a top-level `(io T)` or `(io _)` (valid only when used as a
     top-level return annotation; still rejected in parameter or nested
     container positions after expansion).

### Rejected alternatives

- **Keep `^(io _)` only and add `^(io T)` without other compound annotations:**
  leaves `^(option T)`, `^(list T)`, and compound record fields unannotatable
  and splits the annotation grammar inconsistently.
- **Allow `^(fn [...] ...)` function-type annotations in v1:** adds parser and
  polymorphism complexity for internal helpers that cannot cross the host
  boundary.
- **Make `deftype` nominal or add a separate `defnewtype`:** breaks structural
  compatibility with row-polymorphic open records and host `Value::Record`s;
  nominal wrappers are provided cleanly by single-variant `defenum` in
  ADR-021-nominal-defenum-tagged-unions-and-host-boundary.
- **Use `{:email text ...}` for open-record annotations:** odd-length maps are
  rejected by `clojure-reader`; `(open {:email text})` is valid EDN and nests
  cleanly inside `(list (open {:email text}))`.
- **Support parameterized or recursive `deftype` in v1:** adds kind checking and
  infinite structural type divergence; monomorphic non-recursive aliases cover
  clear host/script signatures cleanly and leave parameterized syntax open for
  a later ADR.
- **Allow local `deftype` inside single-expression `declare_with`:** requires
  changing `declare_with` from a single `(fn ...)` expression to multi-form
  input; modules and `include` already own multi-form declarations.
- **Disallow `(io ...)` as a top-level `deftype` RHS:** prevents naming
  recurring effect return types (such as `(deftype TriggerResult (io unit))`);
  post-expansion validation already keeps `(io ...)` out of parameters and
  nested containers.
- **Gate `deftype` behind `modules` only:** prevents single-function
  `declare_with` hosts using `--features include` from sharing type libraries
  via `(include "types.klisp")`.

## Consequences

- **Pinpoint compile-time signature errors:** `(fn ^(io text) [x] 42)` fails
  at compile time on `42` (`expected text, found int`) rather than only
  surfacing a mismatched `Signature` on the Rust host.
- **Reusable domain vocabulary across modules:** teams can factor shared record
  and open-record shapes into an `include`d types file (`(deftype User ...)`,
  `(deftype SignupEvent (open {:email text}))`) and reference them in `defn`
  signatures with zero runtime overhead.
- **Zero runtime or codec impact:** bytecode, VM, `Value`, `BoundaryType`,
  `CommandType`, `Artifact`, and `Journal` formats remain unchanged.

## Measurement plan

- **Compound annotations:** `cargo test --all-features` verifies `^(io unit)`,
  `^(io text)`, `^(io _)`, `^(option T)`, `^(list T)`, `^(map K V)`, `^(set K)`,
  `^[T1 T2]`, `^(pipe T)`, `^{:k (list T)}`, and `^(open {:k T})` on `fn` and
  `defn` parameters and returns, plus compile-time `Diagnostic` rejections for
  mismatched `io` payloads, invalid map/set key annotations, `(open ...)` in
  return position, and `(io ...)` in parameter position.
- **Structural `deftype` aliases:** `cargo test --all-features` verifies
  `(deftype ...)` in modules and across `include`, nested alias expansion,
  compatibility between closed aliases and row-polymorphic `(open ...)`
  functions, and compile-time `Diagnostic` errors for cycles, duplicates,
  unknown type names, and builtin-name shadowing.
- **Documentation:** `cargo test --doc --all-features` and
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with
  updated `docs/guide/` and `README.md` documentation.

## Tasks

- [x] T1 Extend `Hint` across `src/ast.rs`, `src/lower.rs`, `src/typer.rs`, and `src/signature.rs` for full compound `^` type annotations (`(option T)`, `(list T)`, `(map K V)`, `(set K)`, `[T1 T2 ...]`, `(pipe T)`, `{:k T ...}` with compound field types, `(open {:k T ...})` in param position only, and `Hint::Io(Option<Box<Hint>>)` for `(io T)` / `(io _)` in return position only) with unit tests
- [x] T2 Add top-level structural `(deftype Name TypeExpr)` aliases across `src/module.rs` and `src/lower.rs` (module forms, `include` sharing with `modules` and under `--features include` without `modules` via `parse_declaration_with_includes`, compile-time expansion before `Lambda` validation including top-level `(io T)` / `(io _)` aliases, post-expansion map/set key and return-position `(open ...)` checks, and cycle/duplicate/unknown/builtin-shadowing `Diagnostic` errors) with unit and integration tests (after: T1)
- [ ] T3 Update user-facing documentation (`docs/guide/`, `README.md`, rustdoc/doc-tests) for compound `^` type annotations, `^(io T)`, `^(open {:k T})`, and `(deftype Name TypeExpr)` (after: T2)
- [x] G1 `cargo test --all-features` passes verifying compound annotations (`^(io unit)`, `^(io text)`, `^(io _)`, `^(option T)`, `^(list T)`, `^(map K V)`, `^(set K)`, `^[T1 T2]`, `^(pipe T)`, `^{:k (list T)}`, `^(open {:k T})`), `(deftype ...)` in modules and `include` (with and without `modules`), and all compile-time `Diagnostic` rejections (after: T2)
- [ ] G2 `cargo test --doc --all-features` and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with updated documentation (after: T3)
