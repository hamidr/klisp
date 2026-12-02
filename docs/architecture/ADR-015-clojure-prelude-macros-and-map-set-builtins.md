---
id: ADR-015
title: Clojure prelude macros and immutable map and set builtins
status: proposed
date: 2026-12-02
status_date: 2026-12-02
summary: Add threading/option/defn macros to STANDARD_PRELUDE and 15 pure map and set builtins without VM or codec changes
depends_on: [ADR-002, ADR-004, ADR-006]
supersedes: []
superseded_by: []
---

# ADR-015: Clojure prelude macros and immutable map and set builtins

## Context

`klisp` already parses and types Clojure-style maps (`{k v}`, backed by
`Arc<BTreeMap<Key, Value>>` in `src/value.rs`) and sets (`#{k}`, backed by
`Arc<BTreeSet<Key>>`), and ships an opt-in `STANDARD_PRELUDE` (`pred`,
`action`, `io/do` in `prelude/standard.klisp`) under the `macros` feature.

In practice, writing everyday functions feels cramped because the standard
library exposes only read-only lookup (`get_or` for maps, `contains` for sets)
and lacks idiomatic Clojure composition macros. Authors cannot functionally
transform maps or sets, thread values through `pipe/*` or list pipelines
without deep nesting, bind optional results concisely, or define module
functions with `defn`.

Larger ergonomic additions discussed alongside this work (`loop`/`recur` and
typed records with `:keyword` values and `{:keys [...]}` destructuring) require
VM or `PRD-001` scope changes and are intentionally deferred to separate
follow-up ADRs.

## Decision

1. **Expand `STANDARD_PRELUDE` (`prelude/standard.klisp`, `macros` feature).**
   Add six hygienic `defsyntax` macros using Clojure kebab-case naming, leaving
   the zero-feature core and macro-free `CompiledFn::expanded()` untouched:
   - Threading: `->`, `->>`, and `as->` (matching both `(?f ?args ...)` list
     steps and bare-symbol `?f` steps via existing `PatElem::List(SeqPattern)`
     support in `src/macros.rs`).
   - Option binding: `if-let` (`(if-let [x opt] then else)` expanding to
     `(match opt nil else (some x) then)`) and `when-let`
     (`(when-let [x opt] body)` returning `(option R)`, expanding to
     `(match opt nil nil (some x) (some body))`).
   - Module sugar: `defn` supporting both `(defn name [params] body)` and
     `(defn name ^ret [params] body)` expanding to `(def name (fn ...))`.

2. **Add 15 pure map and set builtins (`src/builtins.rs`, `src/typer.rs`).**
   Use flat Clojure names for maps (the primary collection) and `set/*` for
   sets so names never collide across collection types in klisp's non-overloaded
   Hindley-Milner typer. Every builtin that allocates a new map, set, or list
   charges the call's `Budget`, and list-producing builtins emit elements in
   deterministic `BTreeMap`/`BTreeSet` key order:
   - **Maps (9)**:
     - `get`: `(map K V), K -> (option V)`
     - `assoc`: `(map K V), K, V -> (map K V)`
     - `dissoc`: `(map K V), K -> (map K V)`
     - `update`: `(map K V), K, (V -> V) -> (map K V)` (no-op if key is absent)
     - `update_or`: `(map K V), K, V, (V -> V) -> (map K V)` (uses default `V`
       when key is absent, then applies callback or inserts transformed value)
     - `merge`: `(map K V), (map K V) -> (map K V)` (right-biased on conflict)
     - `keys`: `(map K V) -> (list K)`
     - `vals`: `(map K V) -> (list V)`
     - `has_key`: `(map K V), K -> bool`
   - **Sets (6)**:
     - `set/conj`: `(set K), K -> (set K)`
     - `set/disj`: `(set K), K -> (set K)`
     - `set/union`: `(set K), (set K) -> (set K)`
     - `set/intersection`: `(set K), (set K) -> (set K)`
     - `set/difference`: `(set K), (set K) -> (set K)`
     - `set/to_list`: `(set K) -> (list K)`

3. **Exclude mutable atoms.** Shared mutable state breaks deterministic replay
   (`PRD-001`) and belongs in host-registered IO commands (`Dialect::command` +
   `Journal`); local accumulation is handled by pure collections and (in a
   future ADR) `loop`/`recur`.

### Rejected alternatives

- **Single monolithic ADR combining macros, map/set builtins, `loop`/`recur`,
  and typed records:** mixes zero-risk stdlib additions with VM changes and a
  `PRD-001` scope revision, delaying immediate ergonomics wins.
- **Records and keywords first before map/set builtins:** blocks quick stdlib
  improvements behind the largest type-system and codec change; klisp has no
  collection-polymorphic overloading, so homogeneous map builtins do not couple
  to record field access.
- **Promote `->`, `->>`, `defn`, `if-let`, `when-let` to core syntax:**
  bloats the zero-feature core and duplicates `defsyntax` expansion already
  owned by `STANDARD_PRELUDE`.
- **Namespaced `map/*` for maps, or flat `conj`/`union` for sets:** `map/*`
  adds friction to the most common collection, while flat `conj`/`union`
  creates ambiguity with lists and general names without ad-hoc overloading.
- **Single `update` taking `((option V) -> V)`:** forces a `match` inside every
  callback even for simple present-key updates; `update` plus `update_or` keeps
  both cases concise.
- **Function-local mutable atoms:** would require serializing an aliased
  mutable heap inside `IoCache` continuation snapshots and weakens purity.

## Consequences

- Hosts enabling `STANDARD_PRELUDE` gain idiomatic Clojure threading, option
  binding, and `defn` syntax with no bytecode format or codec changes.
- All hosts (including default zero-feature builds) gain functional map and set
  transformations with deterministic ordering and bounded memory accounting.
- `CompiledFn` artifacts, `Journal` logs, and `IoCache` snapshots remain
  backward-compatible: new builtins are referenced by name in bytecode
  constants, and macros expand away before lowering.
- `update` and `update_or` invoke a klisp closure from a builtin (like `map`,
  `filter`, and `fold`), so they must work cleanly inside `^(io _)` functions
  with `!` / `io/await` if callbacks perform IO, or follow the same callback
  lowering path used by `map`/`filter`/`fold`.
- `loop`/`recur` (Phase 2) and typed records with `:keyword` values and
  `{:keys [...]}` destructuring (Phase 3) remain follow-up ADRs.

## Measurement plan

- `cargo test` passes with unit tests covering typing, evaluation, edge cases
  (missing keys, key overwrite, empty maps/sets, deterministic `keys`/`vals`/
  `set/to_list` order), and `BudgetExceeded` enforcement for all 15 builtins.
- `cargo test --all-features` passes with macro expansion and execution tests
  for `->`, `->>`, `as->`, `if-let`, `when-let`, and `defn` (including
  `CompiledFn::expanded()` round-trip and `io/await` interaction with `update`
  / `update_or` callbacks).
- `cargo test --doc --all-features` and
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with
  updated documentation.
- Existing stored-journal and artifact corpus tests under `tests/` pass
  unchanged, confirming backward compatibility.
