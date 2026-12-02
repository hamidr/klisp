---
id: ADR-015
title: Clojure prelude macros and immutable map and set builtins
status: implementing
date: 2026-12-02
status_date: 2026-12-02
summary: Add 8 macros to STANDARD_PRELUDE and 20 pure map/set builtins (with variadic assoc/dissoc/merge)
depends_on: [ADR-002, ADR-003, ADR-004, ADR-006, ADR-007, ADR-008]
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
transform maps or sets, round-trip them with lists, thread values through
`pipe/*` or option-returning lookups without deep nesting, bind optional
results concisely, or define module functions with `defn`.

Larger ergonomic additions discussed alongside this work (`loop`/`recur` and
typed records with `:keyword` values and `{:keys [...]}` destructuring) require
VM or `PRD-001` scope changes and are intentionally deferred to separate
follow-up ADRs.

## Decision

1. **Expand `STANDARD_PRELUDE` (`prelude/standard.klisp`, `macros` feature).**
   Add eight hygienic `defsyntax` macros using `snake_case` for multi-word
   names (matching existing `get_or`, `is_nil`, `to_float`, `pipe/*`) and
   Clojure arrow symbols for threading, leaving the zero-feature core and
   macro-free `CompiledFn::expanded()` untouched:
   - Threading: `->`, `->>`, and `as->` (matching both `(?f ?args ...)` list
     steps and bare-symbol `?f` steps via existing `PatElem::List(SeqPattern)`
     support in `src/macros.rs`).
   - Option threading: `some->` and `some->>`, starting from an `(option T)`
     value and threading through steps that each return `(option U)`,
     short-circuiting to `nil` on `nil` without double-wrapping `option`.
   - Option binding: `if_let` (`(if_let [x opt] then else)` expanding to
     `(match opt nil else (some x) then)`) and `when_let`
     (`(when_let [x opt] body)` returning `(option R)`, expanding to
     `(match opt nil nil (some x) (some body))`; authors whose `body` already
     returns `(option R)` use `some->` / `some->>`).
   - Module sugar: `defn` supporting `(defn name [params] body)`, scalar
     return hints `(defn name ^ret [params] body)` (1-token `^type` symbol),
     and `(defn name ^(io _) [params] body)` (2-token `^` + `(io _)` list,
     matching `src/syntax.rs:663` and `src/lower.rs:144-157`), expanding to
     `(def name (fn ...))`. To make top-level `defn` (and other top-level
     macros) work in `declare_module`, `src/module.rs` switches to two-pass
     collection: collect `include`, `defsyntax`, and raw top-level forms
     first, then expand non-`def` top-level forms through the macro expander
     before `lower::parse_def_header`.

2. **Add 20 pure map and set builtins (`src/builtins.rs`, `src/typer.rs`).**
   Use flat Clojure names for maps (the primary collection) and `set/*` for
   sets so names never collide across collection types in klisp's non-overloaded
   Hindley-Milner typer. Every builtin that allocates a new map, set, or list
   charges the call's `Budget`, and list-producing builtins emit elements in
   deterministic `BTreeMap`/`BTreeSet` key order. Following the existing
   variadic-call pattern used by `str` in `src/typer.rs`, direct calls to
   `assoc`, `dissoc`, and `merge` accept multiple keys/maps in one allocation
   while retaining their canonical fixed arity when passed as first-class
   function values:
   - **Maps (12)**:
     - `get`: `(map K V), K -> (option V)`
     - `assoc`: `(map K V), K, V -> (map K V)`; direct calls accept `1 + 2n`
       args (`n >= 1`), inserting pairs left-to-right
     - `dissoc`: `(map K V), K -> (map K V)`; direct calls accept `1 + n` args
       (`n >= 1`)
     - `update`: `(map K V), K, (V -> V) -> (map K V)` (no-op if key is absent)
     - `update_or`: `(map K V), K, V, (V -> V) -> (map K V)` (always runs `f`
       on `(get_or m k default)` and stores the result at `k`, matching
       Clojure's `(update m k (fnil f default))`). Both `update` and
       `update_or` execute their callback through a dedicated
       `CallFrame::UpdateMap` in `src/eval.rs` with an additive `IoCache`
       codec entry in `src/artifact.rs`, matching `map`/`filter`/`fold` so
       `!` / `io/await` works uniformly inside `^(io _)` functions.
     - `merge`: `(map K V), (map K V) -> (map K V)` (right-biased on conflict;
       direct calls accept `>= 2` maps left-to-right)
     - `keys`: `(map K V) -> (list K)`
     - `vals`: `(map K V) -> (list V)`
     - `entries`: `(map K V) -> (list (tuple K V))`
     - `from_entries`: `(list (tuple K V)) -> (map K V)` (last duplicate key
       wins, matching `merge`)
     - `has_key`: `(map K V), K -> bool`
     - `map_len`: `(map K V) -> int` (O(1))
   - **Sets (8)**:
     - `set/conj`: `(set K), K -> (set K)`
     - `set/disj`: `(set K), K -> (set K)`
     - `set/union`: `(set K), (set K) -> (set K)`
     - `set/intersection`: `(set K), (set K) -> (set K)`
     - `set/difference`: `(set K), (set K) -> (set K)`
     - `set/to_list`: `(set K) -> (list K)`
     - `set/from_list`: `(list K) -> (set K)`
     - `set/len`: `(set K) -> int` (O(1))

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
- **Built-in `defn` module form in `src/module.rs` / `src/lower.rs`:** splits
  `defn` out of `STANDARD_PRELUDE` and still prevents other top-level
  `defsyntax` macros from expanding to `(def ...)`.
- **Drop `defn` from ADR-015:** leaves module authors writing verbose
  `(def f (fn [x] ...))` declarations despite having `STANDARD_PRELUDE`.
- **Promote threading/option/defn macros to core syntax:** bloats the
  zero-feature core and duplicates `defsyntax` expansion already owned by
  `STANDARD_PRELUDE`.
- **Kebab-case `if-let` / `when-let` alongside `snake_case` builtins:** forces
  authors to remember which multi-word names use `-` vs `_`; `snake_case`
  stays uniform with `get_or`, `is_nil`, `to_float`, and `pipe/*`.
- **Namespaced `map/*` for maps, or flat `conj`/`union` for sets:** `map/*`
  adds friction to the most common collection, while flat `conj`/`union`
  creates ambiguity with lists and general names without ad-hoc overloading.
- **Single `update` taking `((option V) -> V)`:** forces a `match` inside every
  callback even for simple present-key updates; `update` plus `update_or` keeps
  both cases concise.
- **Pure-callback-only `update` / `update_or` (no `CallFrame::UpdateMap`):**
  avoids an additive `IoCache` frame tag, but makes `update`/`update_or`
  inconsistent with `map`, `filter`, and `fold` inside `^(io _)` functions.
- **Function-local mutable atoms:** would require serializing an aliased
  mutable heap inside `IoCache` continuation snapshots and weakens purity.

## Consequences

- Hosts enabling `STANDARD_PRELUDE` gain idiomatic Clojure threading, option
  threading/binding, and `defn` syntax with no bytecode format or codec changes.
- All hosts (including default zero-feature builds) gain functional map and set
  transformations, list round-trips, O(1) sizes, and variadic `assoc`/`dissoc`/
  `merge` with deterministic ordering and bounded memory accounting.
- `CompiledFn` artifacts, `Journal` logs, and `IoCache` snapshots remain
  backward-compatible: new builtins are referenced by name in bytecode
  constants, and macros expand away before lowering.
- `update` and `update_or` support `!` / `io/await` callbacks inside `^(io _)`
  functions via `CallFrame::UpdateMap` in `src/eval.rs` and an additive
  `IoCache` frame tag in `src/artifact.rs`. Existing `IoCache` snapshots
  decode unchanged; snapshots paused specifically inside an `update` callback
  require a runtime that knows `CallFrame::UpdateMap`.
- `loop`/`recur` (Phase 2) and typed records with `:keyword` values and
  `{:keys [...]}` destructuring (Phase 3) remain follow-up ADRs.

## Measurement plan

- `cargo test` passes with unit tests covering typing, evaluation, edge cases
  (missing keys, key overwrite, variadic `assoc`/`dissoc`/`merge`, duplicate
  keys in `from_entries`, empty maps/sets, deterministic `keys`/`vals`/
  `entries`/`set/to_list` order, O(1) `map_len`/`set/len`), and
  `BudgetExceeded` enforcement for all 20 builtins.
- `cargo test --all-features` passes with macro expansion and execution tests
  for `->`, `->>`, `as->`, `some->`, `some->>`, `if_let`, `when_let`, and
  `defn` (including two-pass top-level `declare_module` expansion,
  `CompiledFn::expanded()` round-trip, and `IoCache` snapshot/resume for
  `!`/`io/await` inside `update` / `update_or` callbacks).
- `cargo test --doc --all-features` and
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with
  updated documentation.
- Existing stored-journal and artifact corpus tests under `tests/` pass
  unchanged, confirming backward compatibility.

## Tasks

- [x] T1 Add 10 non-callback map builtins (`get`, `assoc`, `dissoc`, `merge`, `keys`, `vals`, `entries`, `from_entries`, `has_key`, `map_len`) in `src/builtins.rs` and `src/typer.rs` with variadic direct-call `assoc`/`dissoc`/`merge`, deterministic `BTreeMap` ordering, `Budget` accounting, and unit tests
- [x] T2 Add `update` and `update_or` map builtins with `CallFrame::UpdateMap` in `src/eval.rs`, additive `IoCache` codec entry in `src/artifact.rs`, `Budget` accounting, and tests including `!`/`io/await` snapshot/resume inside `^(io _)` callbacks (after: T1)
- [x] T3 Add 8 set builtins (`set/conj`, `set/disj`, `set/union`, `set/intersection`, `set/difference`, `set/to_list`, `set/from_list`, `set/len`) in `src/builtins.rs` and `src/typer.rs` with deterministic `BTreeSet` ordering, `Budget` accounting, and unit tests
- [x] T4 Switch `declare_module` in `src/module.rs` to two-pass top-level macro collection and expansion before `lower::parse_def_header`, with unit tests
- [x] T5 Add 8 macros (`->`, `->>`, `as->`, `some->`, `some->>`, `if_let`, `when_let`, `defn`) to `prelude/standard.klisp` with expansion, execution, top-level `defn`, and `CompiledFn::expanded()` round-trip tests (after: T4)
- [x] T6 Update user-facing documentation (`README.md` and rustdoc/doc-tests) for the 8 prelude macros and 20 map/set builtins (after: T1, T2, T3, T5)
- [x] G1 `cargo test` passes covering all 20 map/set builtins, edge cases, deterministic ordering, and `BudgetExceeded` enforcement (after: T1, T2, T3)
- [x] G2 `cargo test --all-features` passes covering all 8 prelude macros, two-pass `declare_module`, `CompiledFn::expanded()` round-trip, and `IoCache` snapshot/resume in `update`/`update_or` (after: T2, T4, T5)
- [x] G3 `cargo test --doc --all-features` and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with updated documentation (after: T6)
- [x] G4 Existing stored-journal and artifact corpus tests under `tests/` pass unchanged (after: T1, T2, T3, T4, T5)
