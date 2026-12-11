---
id: ADR-048
title: Unified surface syntax v2 and transparent pure lazy expressions
status: implementing
date: 2026-12-11
status_date: 2026-12-11
summary: Unify lists, tuples, hmap, ^/defsig, kebab-case, drop partial/#fn, and add transparent pure 'expr laziness
depends_on: [ADR-007, ADR-015, ADR-017, ADR-018, ADR-019, ADR-020, ADR-021, ADR-022, ADR-025, ADR-027, ADR-032, ADR-043, ADR-044, ADR-046, ADR-047]
supersedes: [ADR-017, ADR-044]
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
- `partial` (`ADR-017`) and `#fn` (`ADR-044`) add two extra callable
  shorthands alongside `(fn [...] ...)` (`docs/guide/language.md:651-730`),
  each with its own syntax/lowering/typing path.
- Builtins and prelude macros mix `snake_case` (`is_nil`, `get_or`,
  `pipe/delay_by` in `src/builtins.rs:91-143`; `if_let`, `when_let` in
  `prelude/core.klisp:48-66` and `prelude/standard.klisp:52-66`) with
  `kebab-case` (`or-fail`, `try-opt` in `prelude/core.klisp:71-79` and
  `prelude/standard.klisp:75-83`).
- `syntax/meta` (`src/lower.rs:2781-2800`) accepts both `[...]` and `'(...)` as
  literal lists.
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
4. `partial` and `#fn` maintain extra callable-shorthand compiler paths
   alongside `(fn [...] ...)` (`docs/guide/language.md:651-730`).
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
bare `{}`), maps use `(hmap ...)`, `^` and `defsig` share one type grammar,
`partial` and `#fn` are removed, all builtins and prelude macros use
`kebab-case`, and `'expr` evaluates as a pure, memoized, transparently
auto-forced lazy expression of static type `T`. Reaching this satisfies the
Demand by removing all five syntax asymmetries in one coordinated breaking cut
while adding ergonomic call-by-need evaluation without extra force syntax.

## Decision

Land all six changes together as a single clean-break release (removing old
syntax with no deprecated aliases and bumping `ARTIFACT_VERSION` from `3` to
`4`):

1. **Lists and tuples.**
   - Expressions: `[1 2 3]` and `[]` build homogeneous lists `(list T)`;
     `(tuple a b ...)` builds fixed-arity heterogeneous tuples (arity >= 2).
   - Patterns (`match`, `let`, `fn`, `loop`): `[]`, `[p1 ... pn]`, and
     `[p1 ... pn & rest]` destructure lists, desugaring in `lower.rs` to nested
     `PatNode::Cons` / `EmptyList` so `src/typer/exhaustiveness.rs:147` checks
     length-indexed list arms without new exhaustiveness constructors;
     `(tuple p1 p2 ...)` destructures tuples. `ADR-041` `:as` whole-value
     binding applies to both `(tuple p1 p2 :as w)` and `[p1 ... & rest :as w]`.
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
     `{...}`, `(hmap k v)` (value position), `Enum/Variant`, or `(some ...)`. At any strict
     elimination point (`if`, `cond`, `match`, arithmetic/comparisons,
     builtins, `:k` field access, `=`, `!=`, ordering comparisons, map/set key
     conversion, call target, host command arguments, and deep-forcing at every
     host and `pipe`-stage boundary), the VM forces the thunk once, caches the
     resulting `Value`, drops the captured closure environment, and guards
     against re-entrant cycles (blackholing returns `CallError::Body { reason:
     "cyclic lazy evaluation", pos, source }`, matching division-by-zero and
     overflow without changing `CallError` or `klisp-capi` status codes). On
     any abnormal exit during forcing (`Fuel`, `Memory`, `Cancelled`, or `Body`
     error), the thunk rolls back to `Unevaluated` so no cell is ever left
     poisoned/blackholed. Because `Value::Lazy` is deep-forced before crossing
     any host or `pipe` boundary, it never enters `klisp-lazyflow` and forcing
     is strictly single-threaded within one VM execution.
   - **Iterative forcing & structural equality**: forcing never calls
     `Machine::run` recursively; it pushes an explicit VM continuation frame
     (with a heap work-stack for deep-force and nested structural `=` / `!=`)
     so arbitrarily nested `'('('(...)))` thunks force in O(1) Rust stack space
     under `Budget` (`ADR-032`). `Builtin::Eq` and `Builtin::Ne` force operands
     (including nested container elements) inside the VM rather than delegating
     to Rust `Value::PartialEq`; map/set operations force keys before `Key`
     conversion.
   - **Stack safety, `ValueFolder`, & `IoCache`**: `Value::Lazy` participates
     in `src/traverse.rs` iteratively (preserving the `ADR-032` call-graph
     gate), routes to `ValueFolder::other` (`ADR-047`) if ever inspected
     unforced, and serializes in `IoCache` across `!` suspension points using a
     per-snapshot thunk-ID table so aliased `Arc` thunks preserve sharing
     identity and exact fuel counts on resume.
   - **Macros & `syntax/text`**: drop the `QuotedList` special case in
     `src/macros.rs:3121-3141` so macros (`'(-> x f g)`) expand normally inside
     `'expr`; `defsyntax` patterns and `syntax/text`/`syntax/line` keep
     `SyntaxKind::Quote` as a normal syntax node with no list-only restriction.
   - **`syntax/meta`**: drop `'(...)` list support in `syntax/meta`
     (`src/lower.rs:2787-2800`), keeping `[...]` exclusively.
3. **Records and maps.**
   - `{:a 1}` and bare `{}` are structural records exclusively, accepted
     uniformly across expressions, `BoundaryType::Record`,
     `BoundaryType::OpenRecord`, `CommandType::any_record()`, and `klisp-capi`
     (removing the non-empty record special case from `ADR-018`/`ADR-019`).
   - `(hmap k1 v1 ...)` and `(hmap)` construct maps exclusively (odd argument
     counts are rejected at compile time), removing keyword-vs-key
     disambiguation in `{...}` and leaving zero non-standard `#` reader tags in
     the language.
4. **Unified type grammar (`^` and `defsig`) and removal of `partial` and `#fn`.**
   - Share one type-expression parser and lowerer across `^`, `deftype`,
     `defdata`, and `defsig`, allowing function types (`^(fn [int] int)`),
     type variables, and effect rows inline. Lowercase type variables written
     inline on `fn` (`(fn ^a [^a x ^a y] x)`) are scoped to the enclosing `fn`
     and rigid, matching `defsig` (`ADR-027`) 1-to-1.
   - Remove both `partial` (`ADR-017`) and `#fn` (`ADR-044`), keeping
     `(fn [...] ...)` (and `:kw` record accessors) as the single anonymous
     function syntax.
5. **Uniform `kebab-case` naming.**
   - Rename all `snake_case` builtins (`src/builtins.rs:91-143`, including
     `is-nil`, `to-float`, `get-or`, `update-or`, `from-entries`, `has-key`,
     `map-len`, `set/to-list`, `set/from-list`, `pipe/from-list`,
     `pipe/filter-map`, `pipe/flat-map`, `pipe/take-while`,
     `pipe/chunks-timeout`, `pipe/delay-by`, `pipe/for-each`), their matching
     `PipeStage::tag()` EDN wire names (`src/value.rs:357-375`), and prelude
     macros (`if-let`, `when-let`) to `kebab-case`.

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
  builtin and (if converting a record) cannot express dynamic or non-text keys.
- `#map {...}` reader tag or `(hmap {...})` brace wrapper: adds a `#` tag or a
  special non-record brace form only valid inside `hmap`; `(hmap k v ...)`
  matches `(tuple ...)` cleanly with zero brace special-casing.
- Keeping bare `{}` forbidden or restricting `OpenRecord`/`any_record()` to
  non-empty records: preserves a special case once maps move to `(hmap ...)`.
- Keeping `partial` or `#fn` alongside `(fn [...] ...)`: adds extra lambda
  syntax and desugaring/placeholder rules when `(fn [...] ...)` is already
  clear and concise.
- Allowing `Value::Lazy` across `klisp-lazyflow` pipe stages with thread-aware
  synchronization (`Condvar` + thread-ID cycle checks): adds cross-task lock
  contention and requires a concurrent state-machine protocol across Tokio
  tasks.
- Adding a dedicated `CallError::CyclicLazy` variant: breaks `CallError`
  exhaustiveness and adds a `klisp-capi` status code for an error class already
  covered by `CallError::Body`.
- Leaving a thunk permanently blackholed after abnormal exit (`Fuel`, `Memory`,
  `Cancelled`, `Body`): poisons cells on transient budget/cancellation aborts.
- Serializing `Value::Lazy` inline in `IoCache` without a sharing table: breaks
  memoization and fuel parity between resumed and replayed runs when two locals
  alias one thunk.
- Keeping `QuotedList` inside `'expr`: breaks normal macro calls
  (`'(-> x f g)`) inside lazy expressions.
- Flexible (unifying) inline `^a` type variables: diverges from `defsig`'s
  rigid polymorphism (`ADR-027`) and splits semantics between inline and
  top-level annotations.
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
- `ADR-017` (`partial`) and `ADR-044` (`#fn`) will transition to `superseded`
  when this ADR is accepted and implemented.

## Measurement plan

- G1 Syntax and collections: `cargo test` and `klisp-spec` pass with all specs
  migrated to `[...]` lists, `[]`/`[a b]`/`[h & t]` list patterns,
  `(tuple ...)` exprs/patterns, `^(tuple ...)`, `{}` / `{:k v}` records,
  `(hmap)` / `(hmap k v ...)` maps, unified `^`/`defsig` types, `kebab-case`
  names, and legacy forms (`'(1 2)`, `{"a" 1}`, `partial`, `#fn`, `if_let`,
  `pipe/delay_by`) rejected with `Diagnostic`.
- G2 Transparent pure `'expr` semantics: unit and spec tests verify `'expr` is
  not evaluated when unused, evaluates once and memoizes when forced multiple
  times across strict ops, nested structural equality (`(= ['(+ 1 2)] [3])`),
  map/set keys, and container extraction, rejects `io`/`fail` inside `'expr` at
  compile time, reports `CallError::Body` on self-referential cycles, rolls
  back on abnormal exit, and deep-forces nested lazy values at host and `pipe`
  boundaries.
- G3 Budgets, stack safety, and `IoCache`: `scripts/gates.sh` passes including
  `scripts/callgraph-gate.sh` (zero unclassified cycles), deep-stack tests on a
  64 KiB release stack, `IoCache` round-trip tests with live unevaluated and
  forced thunks across `!` suspension points, and `klisp-capi` ABI tests.
- G4 Artifact version and eager-path benchmark: `ARTIFACT_VERSION == 4` rejects
  v3 artifacts cleanly, and `cargo bench --bench function_cost` shows `<= 5%`
  median regression on pure eager benchmarks from the `Value::Lazy` strictness
  check (exceeding 5% blocks acceptance of transparent forcing and triggers a
  design revisit).

## Tasks

- [x] T1 Bump `ARTIFACT_VERSION` to `4` (`src/artifact.rs`), rename all `snake_case` builtins (`src/builtins.rs`), `PipeStage::tag()` EDN tags (`src/value.rs`), and prelude macros (`if-let`, `when-let` in `prelude/core.klisp` and `prelude/standard.klisp`) to `kebab-case`, and update affected tests/specs
- [x] T2 Remove `partial` (`ADR-017`) and `#fn` (`ADR-044`), and unify inline `^` type annotations with `defsig` (function types, effect rows, rigid `fn`-scoped lowercase type variables) across `src/lower.rs`, `src/typer.rs`, and tests/specs (after: T1)
- [x] T3 Make `{:k v}` and bare `{}` structural records exclusively across expressions, `BoundaryType::Record`, `BoundaryType::OpenRecord`, `CommandType::any_record()`, and `klisp-capi`; add `(hmap k v ...)` / `(hmap)` for maps and reject legacy `{"a" 1}` map literals (after: T2)
- [x] T4 Switch lists to `[...]` / `[]`, list patterns to `[]` / `[p1 ... pn]` / `[p1 ... pn & rest]` (desugaring to `PatNode::Cons` / `EmptyList`), tuples to `(tuple ...)` exprs/patterns and `^(tuple ...)` types with `:as` destructuring, drop `'(...)` in `syntax/meta` and `QuotedList` in `src/macros.rs`, and migrate specs/tests (after: T3)
- [x] T5 Add pure-only `'expr` lowering/typing, `Value::Lazy` with iterative `src/traverse.rs` and `ValueFolder::other`, and iterative VM continuation forcing (strict ops, nested `=`/`!=`, `Key` conversion, host/pipe deep-forcing, `CallError::Body` cycle detection, abnormal-exit rollback) with unit and deep-stack tests (after: T4)
- [x] T6 Add per-snapshot thunk-ID sharing serialization for `Value::Lazy` in `IoCache` (`src/edn_codec.rs`, `src/io.rs`) with round-trip and aliased fuel-parity tests (after: T5)
- [x] T7 Complete `klisp-spec`, `klisp-capi`, `klisp-lazyflow`, and `docs/guide/*.md` / `docs/ARCHITECTURE.md` coverage and doc-tests for v2 syntax and `'expr` laziness, and record `ADR-017`/`ADR-044` supersession links (after: T6)
- [ ] G1 Verify `cargo test` and `klisp-spec` pass with v2 syntax, collections, unified `^`/`defsig`, `kebab-case`, and legacy-form refusals (`'(1 2)`, `{"a" 1}`, `partial`, `#fn`, `if_let`, `pipe/delay_by`) (after: T7)
- [ ] G2 Verify transparent pure `'expr` semantics (unused, memoized, nested `=`, map/set keys, purity refusal, cycles, abnormal-exit rollback, host/pipe deep-forcing) (after: T7)
- [ ] G3 Run `scripts/gates.sh` including `scripts/callgraph-gate.sh` (zero unclassified cycles), 64 KiB deep-stack tests, `IoCache` thunk round-trip tests, and `klisp-capi` ABI tests (after: T7)
- [ ] G4 Verify `ARTIFACT_VERSION == 4` rejects v3 artifacts and `cargo bench --bench function_cost` shows `<= 5%` median eager-path regression (after: T7)
