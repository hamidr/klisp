---
id: ADR-018
title: Structural typed records with row polymorphism
status: implementing
date: 2026-12-02
status_date: 2026-12-02
summary: Add row-polymorphic structural records {:k v}, :k accessors, {:keys [...]} destructuring, and CommandType::Record
depends_on: [ADR-002, ADR-006, ADR-007, ADR-008, ADR-009, ADR-015, ADR-016]
supersedes: []
superseded_by: []
---

# ADR-018: Structural typed records with row polymorphism

## Context

`klisp` currently offers homogeneous maps `(map K V)` (where all values share
one type) and fixed-arity positional tuples `(tuple T1 .. Tn)` (`ADR-007`).
Authors modeling structured entities (orders, users, events, `loop`/`recur`
state, `pipe` elements) must either pack unrelated fields into positional
tuples (fragile past 2-3 fields) or coerce heterogeneous fields into strings in
a map.

The reader already parses `:keyword` tokens into `SyntaxKind::Key`
(`src/syntax.rs:522`), which lowering currently rejects outside `cond`'s
`:else` (`src/lower.rs:243,506`). Adding structural records with row
polymorphism unlocks idiomatic Clojure data modeling (`{:name "ada" :age 30}`,
`(:age u)`, `{:keys [name age]}`) with static compile-time safety and zero
declaration ceremony across single-function `declare`, `modules`, `io`, and
`pipe`. `PRD-001`'s out-of-scope line is narrowed from all records to nominal
and algebraic user-defined types (`defrecord`, sum types).

## Decision

1. **Structural records with row polymorphism and HM generalization (`src/types.rs`, `src/typer.rs`, `prelude/standard.klisp`).**
   - Add `Type::Record(BTreeMap<Arc<str>, Type>, Option<u32>)` where the
     optional tail is a row unification variable (`None` = closed record,
     `Some(var)` = open row-polymorphic record).
   - Add Hindley-Milner generalization and fresh instantiation (`Scheme`) for
     `let`-bound `Kind::Fn` values (value restriction) and SCC-completed module
     `def` functions in `src/typer.rs` (`self.vars` and `self.defs` currently
     store monomorphic `Type`, `src/typer.rs:103-126,507-517`), so
     row-polymorphic helpers like `(defn adult? [{:keys [age]}] (>= age 18))`
     instantiate a fresh row variable at each call site and work across
     different record shapes. Each `Scheme` carries the `Want` constraints
     (`Num`, `Ord`, `Eq`, `Key`) attached to its generalized variables and
     re-emits them on instantiation so constrained polymorphic helpers stay
     sound. Top-level `Signature` (`src/signature.rs`) still requires concrete
     scalar `BoundaryType`s for host-callable functions.
   - Unifying two records matches common fields pairwise and unifies missing
     fields against the other side's open row tail, with an explicit
     row-variable occurs check in `unify_rows` rejecting cyclic row types.
     Unifying a closed record missing a required field against a record
     requiring that field is a compile-time error naming the missing field.
   - Extend `is_equatable` (`src/typer.rs:426`) for `Type::Record` (equatable
     iff all resolved field types are equatable, and rejecting unresolved open
     rows in `=`); keep `Want::Key` (`src/typer.rs:431`) rejecting records
     (matching `Tuple`, records are not map keys or set members).
   - Diagnostics print closed records as `{:age int :name text}` and open
     records as `{:age int | _}`.
   - Closed record type hints `^{:age int :name text}` (tokenized by
     `clojure-reader` as `^` + `SyntaxKind::Map`, matching `^(io _)` in
     `src/lower.rs:144-162`) are accepted via `Hint::Record` on `fn` params and
     returns; generalize `defn`'s 2-token return-hint clause in
     `prelude/standard.klisp:79-80` from `^(io _)` to `^ ?hint` so
     `(defn f ^{:age int} [x] ...)` expands cleanly too.

2. **Keywords as record field labels and accessors (`src/ast.rs`, `src/lower.rs`).**
   - `:field` is a record label, not a standalone runtime value type.
   - `(:field rec)` accesses field `:field` of `rec` (inferring `{:field T | r} -> T`).
   - A bare `:field` in expression position lowers to a first-class field
     accessor function `({:field T | r} -> T)` so Clojure idioms like
     `(map :name users)` and `(pipe/map p :amount)` work directly.
   - `cond`'s `:else` special case in `src/lower.rs:506` stays unchanged.

3. **Key-driven record literals vs homogeneous maps (`src/lower.rs`).**
   - A non-empty `{...}` literal whose keys are all `:keyword` literals lowers
     to a closed record literal (`Kind::Record(Vec<(Arc<str>, E)>)`). Duplicate
     keys in a record literal are a compile-time error.
   - A `{...}` literal with non-keyword keys continues to lower to a
     homogeneous `(map K V)`. Mixing `:keyword` and non-keyword keys in one
     `{...}` literal is a compile-time error.
   - Empty `{}` remains an empty homogeneous `(map K V)` for backward
     compatibility.

4. **Same-type updates of existing fields (`src/lower.rs`, `src/typer.rs`, `src/eval.rs`).**
   - Updating a record requires every updated `:field` to already exist in the
     record's type and preserves its type (`{:age int | r} -> {:age int | r}`).
     Typos like `(assoc u :nmae "lin")` fail at compile time.
   - `(assoc rec :k1 v1 :k2 v2 ...)` lowers to record field update when all
     key arguments are `:keyword` literals; non-keyword keys continue calling
     the map builtin `assoc`.
   - `(update rec :k f)` lowers to record field update when the key argument is
     a `:keyword` literal, executing `f` via a dedicated
     `CallFrame::UpdateRecord` in `src/eval.rs` (with an additive `IoCache`
     codec entry) so `!` / `io/await` works inside `^(io _)` functions;
     non-keyword keys continue calling the map builtin `update`.
   - `update_or` remains map-only because typed record fields are statically
     guaranteed present.

5. **Destructuring and pattern matching (`src/ast.rs`, `src/lower.rs`, `src/typer.rs`, `src/bytecode.rs`, `src/macros.rs`).**
   - Add record patterns supporting both Clojure `{:keys [name age]}` shorthand
     and explicit `{:name n :age a}` (including nested patterns like
     `{:user {:keys [name]} :ok true}`).
   - Record patterns with irrefutable sub-patterns are irrefutable and work in
     `let`, `fn`/`defn` parameters (desugared cleanly in lowering), `loop`
     bindings, and `match` arms. Refutable nested sub-patterns (literals,
     `(some x)`) work in `match` arms.
   - Extend `src/macros.rs` hygiene (`hygiene_pat` / `collect_pat_vars`) and
     `collect_lambda_captures` (`src/bytecode.rs`) for record patterns and
     record expressions.

6. **Runtime representation, host boundary, and backward-compatible codecs (`src/value.rs`, `src/bytecode.rs`, `src/io.rs`, `src/artifact.rs`, `src/journal.rs`, `src/edn_codec.rs`).**
   - Add `Value::Record(Arc<BTreeMap<Arc<str>, Value>>)` with deterministic
     sorted key order, structural equality, and `Budget` accounting on every
     allocating operation.
   - Add `CommandType::Record(BTreeMap<String, CommandType>)` so IO commands
     and `pipe` sources/sinks can pass and return closed typed records. Keep
     `BoundaryType` (`CompiledFn::call` top-level `Signature`) scalar-only.
   - Add additive bytecode opcodes (`Op::MakeRecord`, `Op::GetField`,
     `Op::SetFields`), additive `PatRule::Record(Vec<(Arc<str>, PatRule)>)`
     for `Op::TryMatch` (`src/bytecode.rs:9-21`), stack-verification rules in
     `verify_chunk_stack` (`src/artifact.rs`), additive
     `CallFrame::UpdateRecord` in `IoCache`, and additive `Value::Record`
     encoding as `{:k v}` in artifact and journal codecs (unambiguous against
     `Value::Map` in `src/artifact.rs:984` and `src/journal.rs:93` because map
     keys are `Int`/`Text`/`Bool`/`Char`, never `:keyword`, and `{}` remains
     an empty map). `ARTIFACT_VERSION = 1` and all existing stored artifacts,
     journals, and `IoCache` snapshots decode unchanged.

### Rejected alternatives

- **Closed structural records only (no row polymorphism):** cannot infer simple
  helpers like `(fn [u] (:age u))` without annotating every other field of `u`.
- **Nominal `defrecord` / host-registered schemas:** requires declaration
  ceremony, breaks single-function `declare` ergonomics, and forces schema
  registries into compiled artifacts and journals.
- **First-class `:keyword` value type in this ADR:** conflates enum tags with
  record field accessors (complicating `(map :name users)`); can be added in a
  separate ADR if needed without breaking record labels.
- **Row extension / field removal on `assoc` / `dissoc`:** requires negative
  `lacks :k` constraints in HM unification and hides field-name typos instead
  of catching them at compile time.
- **Separate `rec/set` / `rec/update` names instead of `assoc` / `update`:**
  diverges unnecessarily from Clojure idioms when `:keyword` literals already
  disambiguate record updates at lowering time.
- **Compiled positional field-slot layouts:** incompatible with row-polymorphic
  functions without runtime offset tables or monomorphization.
- **Expanding `BoundaryType` (`CompiledFn::call` `Signature`) in this ADR:**
  widens the top-level Rust host API surface before `CommandType::Record` and
  internal records prove out; can be layered on later without breaking
  artifacts.

## Consequences

- Authors can write Clojure-idiomatic `{:name "ada" :age 30}`, `(:age u)`,
  `(map :name users)`, `{:keys [name age]}`, `(assoc u :age 31)`, and
  `(update u :age f)` with full Hindley-Milner inference across zero-feature
  `declare`, `modules`, `io`, and `pipe`.
- Hosts can pass and receive typed records through IO commands and `pipe`
  streams via `CommandType::Record` and `Value::Record`.
- Existing `ARTIFACT_VERSION = 1` artifacts, stored journals, and `IoCache`
  snapshots remain backward-compatible; artifacts using the new record opcodes
  or `UpdateRecord` frame require a runtime that knows them.
- `PRD-001` scope is narrowed from excluding all records to excluding nominal
  and algebraic user-defined types (`defrecord`, sum types).

## Measurement plan

- `cargo test` passes with unit tests covering record literals, row-polymorphic
  inference (`(:k r)`, bare `:k` accessor in `map`/`filter`, `{:keys [...]}`
  and `{:k pat}` destructuring in `let`/`fn`/`loop`/`match`), closed `^{...}`
  hints, `assoc`/`update` on existing fields, compile-time errors (missing
  field, wrong field type, mixed map/record keys, duplicate keys, unknown
  update field, row occurs check), `BudgetExceeded` accounting, and compiled
  artifact round-trip (`to_artifact_text` / `from_artifact_text`).
- `cargo test --all-features` passes with `CommandType::Record` IO commands,
  `!` / `io/await` inside `(update rec :k f)` with `IoCache` snapshot/resume,
  `Journal` round-trip replay, threaded `(pipe {:k T})` blueprints, and
  `defsyntax` macro hygiene for record patterns (`{:keys [...]}` / `{:k pat}`).
- `cargo test --doc --all-features` and
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with
  updated documentation.
- Existing stored-journal and artifact corpus tests under `tests/` and
  `klisp-lazyflow` bridge tests (`cargo test --manifest-path
  klisp-lazyflow/Cargo.toml`) pass unchanged.

## Tasks

- [x] T1 Add `Type::Record(BTreeMap<Arc<str>, Type>, Option<u32>)`, row-polymorphic unification (`unify_rows` with row-variable occurs check and missing-field diagnostics), `is_equatable` and `Want::Key` handling, record type formatting, and HM `Scheme` generalization with carried `Want` constraints for `let`-bound `Kind::Fn` and SCC-completed module `def`s in `src/types.rs` and `src/typer.rs` with unit tests
- [x] T2 Add `Value::Record` with sorted keys, structural equality, and `Budget` accounting, additive VM opcodes (`Op::MakeRecord`, `Op::GetField`, `Op::SetFields`), `PatRule::Record`, `CallFrame::UpdateRecord`, `verify_chunk_stack` rules, and backward-compatible artifact, journal, and `IoCache` codecs in `src/value.rs`, `src/bytecode.rs`, `src/eval.rs`, `src/artifact.rs`, `src/journal.rs`, and `src/edn_codec.rs` with unit tests (after: T1)
- [x] T3 Add record literals (`{:k v}` with duplicate/mixed-key errors, `{}` staying empty map), field access (`(:k rec)` and bare `:k` accessor, keeping `cond` `:else`), `assoc` and `update` keyword-key record updates, `Hint::Record` closed `^{...}` hints, and `prelude/standard.klisp` `defn` `^ ?hint` generalization end-to-end across `src/ast.rs`, `src/lower.rs`, `src/typer.rs`, and `src/bytecode.rs` with core unit tests (after: T2)
- [x] T4 Add record destructuring and pattern matching (`{:keys [...]}` and `{:k pat}`, nested irrefutable/refutable patterns in `let`/`fn`/`defn`/`loop`/`match`) and `src/macros.rs` hygiene (`hygiene_pat`/`collect_pat_vars`) end-to-end across `src/ast.rs`, `src/lower.rs`, `src/typer.rs`, `src/bytecode.rs`, and `src/macros.rs` with unit tests (after: T3)
- [x] T5 Add `CommandType::Record` in `src/io.rs` and `src/typer.rs` (keeping `BoundaryType` scalar-only) and `io`, `pipe`, `macros`, and `modules` integration tests (`CommandType::Record` IO commands, `!`/`io/await` inside `(update rec :k f)` with `IoCache` snapshot/resume, `Journal` round-trip replay, threaded `(pipe {:k T})` blueprints, `defsyntax` macro hygiene for record patterns, and row-polymorphic module `def`s) (after: T4)
- [ ] T6 Update user-facing documentation (`README.md` and rustdoc/doc-tests) for structural records, row polymorphism, `:k` accessors, `{:keys [...]}` destructuring, `assoc`/`update`, and `CommandType::Record` (after: T5)
- [x] G1 `cargo test` passes covering record literals, row-polymorphic inference, `:k` accessors, `{:keys [...]}`/`{:k pat}` destructuring, `^{...}` hints, `assoc`/`update`, compile-time errors, `BudgetExceeded`, and artifact round-trip (after: T4)
- [x] G2 `cargo test --all-features` passes covering `CommandType::Record` IO commands, `!`/`io/await` in `(update rec :k f)` with `IoCache` resume, `Journal` replay, threaded `(pipe {:k T})` blueprints, and `defsyntax` macro hygiene (after: T5)
- [ ] G3 `cargo test --doc --all-features` and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with updated documentation (after: T6)
- [x] G4 Existing stored-journal and artifact corpus tests under `tests/` and `klisp-lazyflow` bridge tests (`cargo test --manifest-path klisp-lazyflow/Cargo.toml`) pass unchanged (after: T5)
