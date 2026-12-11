---
id: ADR-048
title: Unified surface syntax v2 and transparent pure lazy expressions
status: proposed
date: 2026-12-11
status_date: 2026-12-11
summary: Unify lists, tuples, #map, ^/defsig, kebab-case, drop partial, and add transparent pure 'expr laziness
depends_on: [ADR-007, ADR-015, ADR-017, ADR-018, ADR-019, ADR-020, ADR-027, ADR-032, ADR-044]
supersedes: []
superseded_by: []
---

# ADR-048: Unified surface syntax v2 and transparent pure lazy expressions

## Context

klisp's surface syntax grew across separate ADRs (`ADR-007`, `ADR-015`,
`ADR-017`, `ADR-018`, `ADR-019`, `ADR-020`, `ADR-027`, `ADR-044`) into several
overlapping conventions:

- `'(a b c)` lowers to an eager list literal rather than a Lisp quote
  (`src/lower.rs:3625-3640`), while `[a b]` denotes a fixed-arity tuple that
  rejects `[]` and `[1]` (`docs/guide/language.md:928-929`).
- `{...}` is overloaded for both structural records (`{:a 1}`) and maps
  (`{"a" 1}`, `{}`), disambiguated by whether the first key is a keyword
  (`src/lower.rs:3914`), while empty records are forbidden.
- Inline `^TypeExpr` annotations cannot express function types or type
  variables, which exist only in top-level `defsig`
  (`docs/guide/language.md:68-99`).
- `partial` (`ADR-017`) duplicates `#fn` (`ADR-044`) with a dedicated IR,
  lowering, and typing path (`docs/guide/language.md:651-730`).
- Builtins and prelude macros mix `snake_case` (`is_nil`, `get_or`,
  `pipe/delay_by` in `src/builtins.rs:91-143`; `if_let`, `when_let` in
  `prelude/core.klisp:48-66`) with `kebab-case` (`or-fail`, `try-opt` in
  `prelude/core.klisp:71-79`).
- Expressions are strictly eager; deferring pure work with memoization is not
  possible because klisp has no mutable cells.

## Demand

Six concrete friction points are visible in the current codebase:

1. `'(+ x 1)` parses as a quoted list (`src/lower.rs:3625-3640`) and eagerly
   evaluates its elements, violating both Lisp quote intuition and Clojure
   `[...]` collection muscle memory.
2. `{...}` disambiguation (`src/lower.rs:3914`) complicates lowering,
   `defsyntax`, and empty-record representation.
3. Separate type grammars for `^` and `defsig` (`docs/guide/language.md:96-99`)
   force users to learn two notations for the same type system.
4. `partial` maintains a separate compiler path whose use cases are subsumed by
   `#fn` (`docs/guide/language.md:701-730`).
5. Mixed `snake_case` and `kebab-case` names (`src/builtins.rs:91-143`,
   `prelude/core.klisp:48-79`) cause constant lookup errors.
6. Scripts have no memoized call-by-need mechanism for expensive pure
   expressions.

Left unmet, every new spec, host dialect, and stored artifact (`ARTIFACT_VERSION
= 3`, `src/artifact.rs:29`) cements these inconsistencies and increases future
migration cost.

## Objective

Pass condition: klisp adopts a single clean-break v2 surface syntax (with
`ARTIFACT_VERSION` bumped to `4` and all legacy syntax/fallbacks removed) where
lists use `[...]`, tuples use `(tuple ...)`, records use `{...}` (including
bare `{}`), maps use `#map {...}`, `^` and `defsig` share one type grammar,
`partial` is removed, all builtins and prelude macros use `kebab-case`, and
`'expr` evaluates as a pure, memoized, transparently auto-forced lazy
expression of static type `T`. Reaching this satisfies the Demand by removing
all five syntax asymmetries in one coordinated breaking cut while adding
ergonomic call-by-need evaluation without extra force syntax.

## Decision

Land all six changes together as a single clean-break release (removing old
syntax with no deprecated aliases and bumping `ARTIFACT_VERSION` from `3` to
`4`):

1. **Lists and tuples.**
   - Expressions: `[1 2 3]` and `[]` build homogeneous lists `(list T)`;
     `(tuple a b ...)` builds fixed-arity heterogeneous tuples (arity >= 2).
   - Patterns (`match`, `let`, `fn`, `loop`): `[]`, `[a b ...]`, and `[h & t]`
     destructure lists; `(tuple a b ...)` destructures tuples.
   - Types: `^(list T)` for lists; `^(tuple T1 T2 ...)` for tuples (replacing
     `^[T1 T2]`).
   - Parameter and binding vectors (`fn [x]`, `let [x 1]`, `loop [x 0]`,
     `defsig f [int] -> int`) keep `[...]` as syntactic delimiters.
2. **Transparent pure memoized lazy expressions (`'expr`).**
   - Repurpose `'` (`SyntaxKind::Quote`) in expression position to construct a
     lazy thunk `Value::Lazy(Arc<...>)` with static type `T` (same type as
     `expr`, no `(lazy T)` wrapper type and no explicit `(force x)` or `@x`
     syntax).
   - **Purity**: the body of `'expr` must be pure (`io` and `fail` effects are
     rejected at compile time).
   - **Evaluation & memoization**: `'expr` is not evaluated when bound in `let`,
     passed as a function argument, or placed inside `[...]`, `(tuple ...)`,
     `{...}`, `#map {...}`, `Enum/Variant`, or `(some ...)`. At any strict
     elimination point (`if`, `cond`, `match`, arithmetic/comparisons,
     builtins, `:k` field access, `=`, call target, host command arguments, and
     deep-forcing at host boundary return), the VM forces the thunk once,
     caches the resulting `Value` in a `Send + Sync` cell, drops the captured
     closure environment, and guards against re-entrant cycles (blackholing).
   - **Stack safety & `IoCache`**: `Value::Lazy` participates in `src/traverse.rs`
     iteratively (preserving the `ADR-032` call-graph gate) and serializes in
     `IoCache` across `!` suspension points.
3. **Records and maps.**
   - `{:a 1}` and bare `{}` are structural records exclusively (relaxing the
     non-empty record restriction so `{}` is a valid empty record).
   - `#map {"a" 1}` and `#map {}` are maps exclusively, removing keyword-vs-key
     disambiguation in `{...}`.
4. **Unified type grammar (`^` and `defsig`) and removal of `partial`.**
   - Share one type-expression parser and lowerer across `^`, `deftype`,
     `defdata`, and `defsig`, allowing function types (`^(fn [int] int)`),
     type variables, and effect rows inline.
   - Remove `partial` as a core form (superseding `ADR-017` upon
     implementation); callers use `#fn`.
5. **Uniform `kebab-case` naming.**
   - Rename all `snake_case` builtins (`src/builtins.rs:91-143`, including
     `is-nil`, `to-float`, `get-or`, `update-or`, `from-entries`, `has-key`,
     `map-len`, `set/to-list`, `set/from-list`, `pipe/from-list`,
     `pipe/filter-map`, `pipe/flat-map`, `pipe/take-while`,
     `pipe/chunks-timeout`, `pipe/delay-by`, `pipe/for-each`) and prelude macros
     (`if-let`, `when-let`) to `kebab-case`.

### Rejected alternatives

- Staged deprecation with dual syntax: doubles parser/lowerer surface and
  violates clean replacement discipline.
- Keeping `'` as eager list literal or dropping `'` entirely: leaves no terse
  syntax for lazy expressions or keeps misleading quote semantics.
- Call-by-name sugar (`'expr` -> `(fn [] expr)`): avoids runtime cell cost on
  0-1 forces, but recomputes expensive expressions when used multiple times.
- Explicit `(force x)` or `@x` deref with a distinct `(lazy T)` type: avoids
  checking `Value::Lazy` on strict eager ops, but adds noisy force syntax at
  every read site.
- Effectful `(lazy T)` allowing `io` and `fail`: complicates `IoCache`
  suspension replay and failure-caching semantics for little gain.
- `(map ...)` constructor for maps: collides with the `map` list-transform
  builtin.
- Keeping bare `{}` forbidden: creates an unnecessary special case once maps
  move to `#map {}`.
- Keeping `partial` as a core form or prelude macro: duplicates `#fn` with a
  narrower feature set.
- Splitting into two separate ADRs: the `'` -> `[...]` -> `(tuple ...)` ->
  `'expr` cut is tightly coupled and lands in one artifact-version bump.

## Consequences

- Breaking change for all existing `.klisp` scripts, `specs/*.spec.klisp`,
  `klisp-capi` tests, docs, and v3 stored artifacts (`ARTIFACT_VERSION` moves
  to `4`).
- Every strict VM operation pays a fast tag check (`Value::Lazy`) on operands,
  even in fully eager scripts, and host-boundary returns must deep-force nested
  `Value::Lazy` values.
- Allowing empty records `{}` requires updating `OpenRecord`,
  `CommandType::any_record()`, and record-empty checks (`ADR-018`, `ADR-019`,
  `ADR-046`).
- `ADR-017` (`partial`) will transition to `superseded` when this ADR is
  accepted and implemented.

## Measurement plan

- G1 Syntax and collections: `cargo test` and `klisp-spec` pass with all specs
  migrated to `[...]` lists, `[]`/`[a b]`/`[h & t]` list patterns,
  `(tuple ...)` exprs/patterns, `^(tuple ...)`, `{}` / `{:k v}` records,
  `#map {}` / `#map {...}` maps, unified `^`/`defsig` types, `kebab-case`
  names, and legacy forms (`'(1 2)`, `partial`, `if_let`, `pipe/delay_by`)
  rejected with `Diagnostic`.
- G2 Transparent pure `'expr` semantics: unit and spec tests verify `'expr` is
  not evaluated when unused, evaluates once and memoizes when forced multiple
  times across strict ops and container extraction, rejects `io`/`fail` inside
  `'expr` at compile time, reports a runtime error on self-referential cycles,
  and deep-forces nested lazy values at the host boundary.
- G3 Budgets, stack safety, and `IoCache`: `scripts/gates.sh` passes including
  `scripts/callgraph-gate.sh` (zero unclassified cycles), deep-stack tests on a
  64 KiB release stack, `IoCache` round-trip tests with live unevaluated and
  forced thunks across `!` suspension points, and `klisp-capi` ABI tests.
- G4 Artifact version and eager-path benchmark: `ARTIFACT_VERSION == 4` rejects
  v3 artifacts cleanly, and `cargo bench --bench function_cost` measures and
  records the eager-path overhead of the `Value::Lazy` strictness check.

## Open questions

1. **Empty record `{}` at host boundaries**: should `BoundaryType::Record` and
   `CommandType::any_record()` accept `{}` everywhere, or should
   `CommandType::OpenRecord` require at least one field?
2. **Cycle/blackhole error behavior**: when a lazy thunk forces itself
   recursively (via recursive `def` or mutual thunks), should it return a
   dedicated `CallError` variant or a runtime error (e.g. `"cyclic lazy
   evaluation"`), and should fuel accounting bound it identically?
3. **Budget exhaustion inside a thunk**: if forcing `'expr` hits `Budget` fuel
   or memory limits mid-evaluation, the thunk must not remain permanently
   blackholed if inspected or dropped; confirm rollback to unevaluated state.
4. **Aliasing in `IoCache`**: if two locals reference the same `Value::Lazy`
   `Arc` across a `!` suspension point, must `IoCache` preserve sharing identity
   on deserialize (via thunk-ID table) or may it duplicate unevaluated thunks?
5. **`syntax/text`, `syntax/line`, and `defsyntax` interaction**: confirm
   whether `'` inside `defsyntax` templates/patterns and `syntax/text` remains
   a plain `SyntaxKind::Quote` node with no special list-only restriction.
