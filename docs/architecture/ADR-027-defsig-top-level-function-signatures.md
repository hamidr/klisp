---
id: ADR-027
title: Top-level defsig function signatures with rigid type variables
status: implementing
date: 2026-12-06
status_date: 2026-12-06
summary: Add Haskell-style top-level (defsig name [P...] -> R) signatures with function types and rigid type variables
depends_on: [ADR-003, ADR-018, ADR-019, ADR-020, ADR-021, ADR-023]
supersedes: []
superseded_by: []
---

# ADR-027: Top-level `defsig` function signatures with rigid type variables

## Context

`klisp`'s Hindley-Milner type checker already infers polymorphic higher-order
function types (`Type::Fn`, `Scheme` in `src/typer.rs:49`, `generalize_scc`
in `src/typer.rs:1009`), open record rows (ADR-018, ADR-019), and `(io T)`
return types. Written `^` type annotations (`Hint` in `src/lower.rs:737`,
ADR-020), however, only cover concrete boundary data types plus `(open ...)`
and `(io ...)`:

- Authors cannot annotate higher-order function parameters (such as `f` in
  `opt-map` or `flat-map`), polymorphic type variables (`a`, `b`), or `char`
  scalars.
- A function without a signature can be ambiguous at the host boundary (for
  example `(defn no-user [] nil)`) or silently over-specialized inside a
  module (for example `(defn id [x] (+ x 1))` when `id` was meant to stay
  polymorphic).
- Inline `^` hints on `fn` and `defn` get crowded when signatures grow, and
  cannot express shared type variables across parameters and return types.

## Decision

1. **Top-level `(defsig name [P1 P2 ...] -> R)` form.** Add `defsig` as a
   top-level module form alongside `def`, `deftype`, `defdata`, `defsyntax`,
   and `include` (`src/module.rs:435`, `src/syntax.rs:457`), list `defsig`
   in `SPECIAL_FORMS` (`src/lower.rs:77`) so `klisp-spec` coverage tracks it,
   and skip `defsig` bodies in `klisp-spec/src/written.rs:162` alongside
   `deftype` and `defdata` so type expressions do not count as covered
   runtime calls.
   - Supported types in `defsig`: every current `Hint` type (`int`, `float`,
     `text`, `bool`, `unit`, `(option T)`, `(list T)`, `(map K V)`, `(set K)`,
     `[T1 T2 ...]`, `{:k T ...}`, `(open {:k T ...})`, `(pipe T)`, `(io T)`,
     `(io _)`, `deftype` aliases, and `defdata` enums), plus `char` (also
     added as `^char` in `Hint` for consistency), nested function types
     `(fn [A B ...] R)`, and polymorphic type variables.
   - `(open {:k T ...})` remains allowed in parameter positions and refused
     in return position (ADR-019); `(io T)` / `(io _)` remains allowed only
     at the top level of the return type (ADR-020), where it enables
     direct-style `!` / `io/await` and `wrap_io` (`src/typer.rs:2473`,
     `src/bytecode.rs:445`, `src/signature.rs:614`) just like `^(io T)`.
   - `(map K V)` and `(set K)` require `K` to resolve to a concrete key type
     (`int`, `bool`, or `text`), refusing type variables in key position.
2. **Haskell-style rigid type variables and rigid open rows.**
   - Any lowercase-initial symbol in `defsig` that is not a builtin type
     (`int`, `float`, `text`, `bool`, `char`, `unit`, `_`) or an in-scope
     `deftype`/`defdata` name is implicitly quantified as a rigid (skolem)
     type variable (`a`, `b`, `elem`).
   - Any uppercase-initial symbol must resolve to an in-scope `deftype` or
     `defdata` (typos such as `Usre` are compile-time diagnostics).
   - While checking the annotated `def`'s body in `src/typer.rs`, each
     quantified type variable is instantiated as a rigid type (`Type::Skolem`)
     that unifies only with itself, never with concrete types or other rigid
     variables; `(defsig id [a] -> a)` therefore rejects `(defn id [x] (+ x 1))`,
     while `(defsig id-int [int] -> int)` specializes `(defn id-int [x] x)`
     and `(defsig no-user [] -> (option int))` disambiguates `(defn no-user [] nil)`.
   - Each `(open {:k T ...})` in a `defsig` parameter gets a **rigid row**
     so the body may only access fields promised in the signature (callers
     may still pass wider records).
3. **Scope, placement, and `^` hint interaction.**
   - `defsig` is `modules`-only (refused in single-function `declare_with`
     and non-module `include`d files, like `def`).
   - Order-independent within a module (may appear before or after its `def`,
     and inside `include`d module files alongside its `def`).
   - An orphan `defsig` (no matching `def`), duplicate `defsig` for the same
     name, arity mismatch against the `def`'s parameter list, or `defsig`
     naming a reserved name (`Dialect::reserve_names`) is a compile-time
     `Diagnostic`.
   - Mixing `defsig` with inline parameter or return `^` hints on the same
     `def` is refused (single source of truth); inline `^` hints remain
     unchanged for unannotated `def`s, anonymous `fn`s, and `declare`.
4. **Polymorphic recursion via pre-SCC schemes.**
   - Before checking a module's SCCs in `src/typer.rs`, every `def` with a
     `defsig` is entered into the environment with its declared polymorphic
     `Scheme`. Recursive and mutually recursive calls therefore type-check
     against the declared polymorphic scheme (enabling polymorphic recursion)
     while each annotated `def`'s own body is checked against its rigid
     skolem instantiation. `def`s without `defsig` continue to infer as today.
5. **Compile-time only.** `defsig` requires no VM, bytecode, `Value`,
   `BoundaryType`, `Artifact`, or `Journal` changes.

### Rejected alternatives

- **Unification-only `defsig` (flexible type variables, no skolems):**
  silently accepts `(defsig id [a] -> a)` with `(defn id [x] (+ x 1))` by
  unifying `a = int`, violating Haskell-style polymorphism enforcement.
- **Replace inline `^` hints with `defsig`:** breaks existing scripts and
  guide doctests, and cannot annotate anonymous `fn`s or single-function
  `declare` (which have no `def` name).
- **Prefix-only `(defsig name [P...] R)` or infix `([A B] -> R)` everywhere:**
  top-level `[P...] -> R` matches `Signature::Display` and Haskell, while
  `(fn [A B] R)` avoids `->` ambiguity inside nested type expressions.
- **Explicit `(forall [a b] ...)` quantifier syntax:** adds boilerplate to
  every polymorphic signature; implicit lowercase quantification matches
  Haskell while uppercase resolution still catches named-type typos.
- **Flexible `RowVar` on `(open {:k T})` in `defsig` (ADR-020 style):**
  allows a function body to secretly require fields absent from its `defsig`,
  breaking the caller contract.
- **Check `defsig` only after monomorphic SCC inference:** prevents
  polymorphic recursion and defers mismatch diagnostics until after the SCC.

## Consequences

- Module authors can disambiguate `nil`/polymorphic functions and enforce
  polymorphic higher-order contracts without touching runtime codecs or
  breaking existing `^` hints.
- `Type` gains a crate-internal rigid skolem representation (`Type::Skolem`
  and rigid open-record row) that must never escape generalization into
  `Signature` or `BoundaryType`.
- `defsig` covers klisp's current type system; when ADR-022 (effects) lands,
  `defsig` extends naturally with effect rows (`! #{...}`) and replaces
  `(io T)` in signatures.

## Measurement plan

Commands, each run as `nix develop -c <command>`:

```sh
cargo fmt -- --check
cargo fmt --manifest-path klisp-spec/Cargo.toml -- --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --all-features -- -D warnings
cargo clippy --manifest-path klisp-spec/Cargo.toml --all-targets --all-features -- -D warnings
cargo test
cargo test --all-features
cargo test --doc --all-features
cargo test --manifest-path klisp-spec/Cargo.toml --all-features
```

- **G1 (Formatting and lints):** the first five commands exit 0.
- **G2 (Disambiguation and concrete signatures):** `cargo test --all-features`
  passes tests that `(defsig no-user [] -> (option int))` disambiguates `nil`,
  `(defsig id-int [int] -> int)` specializes `(fn [x] x)`, `(defsig ... -> (io T))`
  enables `!` / `io/await`, `char` works in `defsig` and `^char`, and
  order-independent / `include`d `defsig`s work.
- **G3 (Rigid polymorphism, higher-order, and rigid open rows):**
  `cargo test --all-features` passes tests that `(defsig id [a] -> a)` rejects
  `(+ x 1)`, `(defsig opt-map [(fn [a] b) (option a)] -> (option b))`
  type-checks and rejects body over-specialization, `(defsig f [(open {:email text})] -> text)`
  rejects accessing `:age`, polymorphic recursion succeeds with `defsig`, and
  rigid type variables are refused in `(map K V)` / `(set K)` key positions.
- **G4 (Diagnostics and error cases):** `cargo test --all-features` passes
  tests refusing orphan `defsig`, duplicate `defsig`, arity mismatch,
  mixing `defsig` with inline `^` hints, uppercase typo (`Usre`), `defsig`
  in `declare_with`, and `defsig` naming a reserved name.
- **G5 (Zero-feature build, specs, and docs):** `cargo test`,
  `cargo test --doc --all-features`, and
  `cargo test --manifest-path klisp-spec/Cargo.toml --all-features` pass
  with `defsig` in `SPECIAL_FORMS`, covered by `klisp-spec` specs, and
  documented in `docs/guide/modules.md` (or `docs/guide/language.md`) with
  doctested examples.

## Tasks

- [x] T1 Add `Hint::Char` (`^char`) and top-level `(defsig name [P...] -> R)` support across `src/ast.rs`, `src/syntax.rs`, `src/lower.rs`, `src/module.rs`, and `src/typer.rs`: `modules`-only and order-independent (including `include`d module files), all `Hint` types plus `char`, nested `(fn [A...] R)`, implicit lowercase rigid type variables (`Type::Skolem`), uppercase `deftype`/`defdata` resolution, parameter-only rigid `(open {:k T ...})` rows, top-level return-only `(io T)` / `(io _)` enabling `!` / `io/await` and `wrap_io`, concrete `(map K V)` / `(set K)` keys, pre-SCC polymorphic `Scheme` registration for polymorphic recursion, compile-time diagnostics (orphan, duplicate, arity mismatch, reserved name, mixing with inline `^` hints, uppercase typo, `declare_with`/non-module refusal), and Rust tests covering concrete disambiguation, rigid polymorphism, higher-order functions, rigid open rows, polymorphic recursion, and all error cases
- [x] T2 List `"defsig"` in `SPECIAL_FORMS` (`src/lower.rs`), skip `defsig` bodies in `klisp-spec/src/written.rs` alongside `deftype` and `defdata`, and add `klisp-spec` specs covering `defsig` (disambiguation, concrete, `(io T)`, `char`, rigid polymorphism, higher-order, rigid open rows, polymorphic recursion, and `refused?` error cases) (after: T1)
- [x] T3 Document `defsig` and `^char` in `docs/guide/modules.md` (and/or `docs/guide/language.md`) with doctested examples verified by `cargo test --doc --all-features` and `klisp-spec` doc-block checks (after: T1)
- [ ] G1 Formatting and lints: `cargo fmt -- --check`, `cargo fmt --manifest-path klisp-spec/Cargo.toml -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo clippy --manifest-path klisp-spec/Cargo.toml --all-targets --all-features -- -D warnings` exit 0 under `nix develop -c` (after: T2, T3)
- [ ] G2 Disambiguation and concrete signatures: `nix develop -c cargo test --all-features` passes tests for `(defsig no-user [] -> (option int))` disambiguating `nil`, `(defsig id-int [int] -> int)` specializing `(fn [x] x)`, `(defsig ... -> (io T))` enabling `!` / `io/await`, `char` in `defsig` and `^char`, and order-independent / `include`d `defsig`s (after: T1)
- [ ] G3 Rigid polymorphism, higher-order, and rigid open rows: `nix develop -c cargo test --all-features` passes tests that `(defsig id [a] -> a)` rejects `(+ x 1)`, `(defsig opt-map [(fn [a] b) (option a)] -> (option b))` type-checks and rejects body over-specialization, `(defsig f [(open {:email text})] -> text)` rejects accessing `:age`, polymorphic recursion succeeds with `defsig`, and rigid type variables are refused in `(map K V)` / `(set K)` key positions (after: T1)
- [ ] G4 Diagnostics and error cases: `nix develop -c cargo test --all-features` passes tests refusing orphan `defsig`, duplicate `defsig`, arity mismatch, mixing `defsig` with inline `^` hints, uppercase typo (`Usre`), `defsig` in `declare_with`, and `defsig` naming a reserved name (after: T1)
- [ ] G5 Zero-feature build, specs, and docs: `nix develop -c cargo test`, `nix develop -c cargo test --doc --all-features`, and `nix develop -c cargo test --manifest-path klisp-spec/Cargo.toml --all-features` pass with `defsig` in `SPECIAL_FORMS`, covered by `klisp-spec` specs, and documented in `docs/guide/modules.md` (or `docs/guide/language.md`) with doctested examples (after: T2, T3)
