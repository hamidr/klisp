---
id: ADR-019
title: Open-record boundary signatures, open-record host commands, and unit type
status: implementing
date: 2026-12-03
status_date: 2026-12-03
summary: Add BoundaryType::OpenRecord, CommandType::OpenRecord (with any_record()), and unit across Type, Value, and BoundaryType
depends_on: [ADR-001, ADR-006, ADR-008, ADR-018]
supersedes: []
superseded_by: []
---

# ADR-019: Open-record boundary signatures, open-record host commands, and `unit` type

## Context

ADR-018-structural-typed-records-with-row-polymorphism added row-polymorphic
structural records (`Type::Record(fields, Option<RowVar>)`) to `klisp`'s type
checker and VM, plus closed `BoundaryType::Record` and `CommandType::Record`
for host interop. Three friction points appear when embedding `klisp` in hosts
such as Knot (for post-commit triggers, schema hooks, and structured write
commands):

1. **Open records are rejected at the `Signature` boundary.**
   In `src/signature.rs`, `BoundaryType::from_type` returns
   `Err(BoundaryReject::Open)` whenever `Type::Record(fields, tail)` has
   `tail.is_some()`. A function like `(fn [ev] (:email ev))` or
   `(fn [ev] (:city (:address ev)))` infers a clean row-polymorphic parameter,
   yet cannot be compiled without an explicit closed annotation listing every
   field the host might supply.
2. **Host IO commands require one fixed closed record schema.**
   In `src/io.rs`, `CommandType::Record(BTreeMap<String, CommandType>)` fixes
   one field set per command name. A host cannot register a generic structured
   write command such as `(db/insert "audit" {:entity 1 :msg "ok"})` or a
   partially-typed command requiring `:entity int` plus extra fields, forcing
   hosts to fall back to string concatenation and escaping.
3. **No `unit` type for fire-and-forget IO commands.**
   Neither `Type`/`Value` nor `BoundaryType` has a zero-payload `unit` type.
   Side-effect-only host commands (such as `log/info`), multi-step `io/do`
   workflows, and direct-style `^(io _)` functions must return a dummy `int`
   (`0`) or `text` value just to satisfy the boundary type checker.

## Decision

1. **Add `BoundaryType::OpenRecord(BTreeMap<String, BoundaryType>)` for
   parameter positions (including nested containers).**
   - In `Signature` extraction (`src/signature.rs`), track `Position::Param` vs
     `Position::Return`. In parameter position (at the top level and
     recursively inside `List`, `Option`, `Tuple`, and outer `OpenRecord`), a
     `Type::Record(fields, Some(_))` converts to
     `BoundaryType::OpenRecord(fields)` provided `fields` is non-empty and every
     accessed field's type converts to a concrete `BoundaryType` (an unannotated
     field whose value type is still a `Type::Var` continues to return
     `BoundaryReject::Open`).
   - Empty open records (an unused parameter whose type is an unconstrained
     `Type::Var`) still reject with `BoundaryReject::Open`, as do open records
     anywhere in return position.
   - `BoundaryType::OpenRecord(req).matches_value(v)` accepts any
     `Value::Record` containing every key in `req` with a matching value type,
     provided every extra field supplied by the host is also a valid boundary
     value (same predicate as `CommandType::OpenRecord::matches_value`; no
     `Value::Pipe`, `Value::Fn`, or `Value::Io`).
   - `Display` formats open records distinctly from closed records (for example
     `{:email text, ...}` vs `{:email text}`), and artifact serialization
     preserves the open/closed bit.
2. **Add `CommandType::OpenRecord(BTreeMap<String, CommandType>)` with
   `CommandType::any_record()` for host IO command and pipe-source parameter
   positions.**
   - `CommandType::any_record()` constructs
     `CommandType::OpenRecord(BTreeMap::new())`, unifying `BoundaryType` and
     `CommandType` while also allowing partially-typed host commands that
     require a subset of fields plus arbitrary extra fields.
   - Because `CommandSig::new` is infallible and `CommandSig`'s fields are
     public, validation runs at compile/declare time as a `Diagnostic` for both
     IO `commands` and `Dialect::pipe_source` signatures (`pipe_sources`):
     - Reject `CommandType::OpenRecord` anywhere in `ret` (recursively across
       `List`, `Option`, `Tuple`, `Map`, and `Record`).
     - Reject `BoundaryType::OpenRecord` anywhere inside `CommandType::Scalar`
       or `CommandType::Option` (in both `params` and `ret`), so open records
       in command signatures always go through `CommandType::OpenRecord` and
       cannot smuggle an open record into `ret`.
   - At each call site (and command/pipe-source symbol lookup), the type checker
     instantiates parameter-position `CommandType::OpenRecord(req)` using
     `&mut Infer` to produce `Type::Record(required_fields, Some(fresh_row))`
     (keeping `ret` strictly closed). After inference, it verifies that every
     concrete field value in the passed record is boundary-serializable:
     allowing any concrete boundary-valid `Value` (scalars, options, lists,
     maps, sets, tuples, and nested records), and rejecting closures, pipes, IO
     handles, and unresolved `Type::Var`s (strict, matching
     `BoundaryType::from_type` -> `BoundaryReject::Open`, e.g., bare `nil` or
     `[]` without a concrete element type).
   - At runtime, `CommandType::OpenRecord(req).matches_value(v)` accepts any
     non-empty `Value::Record` containing every key in `req` with a matching
     type whose extra field values are all valid boundary values (rejecting
     empty `Value::Record` for consistency with `BoundaryType::Record` and
     `CommandType::Record`), passing the `Value::Record` unchanged to the host
     handler and journal codec.
3. **Add first-class `unit` across `Type`, `Value`, and `BoundaryType`, with
   `CommandType::unit()`.**
   - Introduce `Type::Unit`, `Value::Unit`, and `BoundaryType::Unit` with
     `Display` as `unit`, bare literal `unit` (consistent with `true`, `false`,
     and `nil`, avoiding `()` list/call parser ambiguity), type hint `^unit`,
     and dedicated bytecode/artifact/journal codec tags.
   - Class rules for `Type::Unit`: equatable (`Want::Eq`, so `(= unit unit)` is
     `true` and `(!= unit unit)` is `false`), and disallowed for `Want::Num`,
     `Want::Ord`, and `KeyType` (map/set keys).
   - Do not add a separate `CommandType::Unit` enum variant: `CommandType::Scalar`
     already wraps `BoundaryType`, so expose `CommandType::unit()` returning
     `CommandType::Scalar(BoundaryType::Unit)`. This avoids duplicate
     representations and an extra artifact codec tag.
   - Fire-and-forget host commands (`log/info`, `db/delete`, etc.), `io/do`
     workflows, and direct-style `^(io _)` functions (ADR-008, where a trailing
     `(! (log/info ...))` evaluates directly to `unit`) return `(io unit)`
     without dummy `int` values.

### Rejected alternatives

- **Keep closed-only `BoundaryType::Record` and require host annotations:**
  forces users to repeat boilerplate closed record annotations on every hook
  and prevents hosts from inspecting the minimal inferred field set for
  attach-time schema validation.
- **Add a separate `CommandType::AnyRecord` variant instead of
  `CommandType::OpenRecord`:** duplicates the open-record concept between
  `BoundaryType` and `CommandType` and cannot express partially-typed host
  commands that require specific fields alongside open extras.
- **Add a separate `CommandType::Unit` variant:** duplicates
  `CommandType::Scalar(BoundaryType::Unit)`, creating two representations for
  the same type and an unnecessary artifact codec tag.
- **Introduce a general `Dynamic` / `Any` value type for host commands:**
  weakens `klisp`'s static type checking inside expressions;
  `CommandType::OpenRecord` keeps every record literal statically typed at its
  call site.
- **Allow `CommandType::OpenRecord` in command return position:** breaks static
  type inference for callers reading fields from the returned record.
- **Use `nil` (`(option a)`) instead of `unit`:** `nil` is polymorphic and
  triggers `BoundaryReject::Open` at the host boundary unless explicitly
  annotated (`(io (option int))`), leaking a meaningless element type.
- **Use `()` as the `unit` literal, or restrict `CommandType::OpenRecord` extra
  fields to scalars and options in v1:** `()` collides with empty call/list
  syntax whereas bare `unit` matches `true`/`false`/`nil`; restricting v1 extra
  fields adds special-case validation that the boundary and journal codecs do
  not need and forces a later breaking change.

## Consequences

- **Host-side schema validation without boilerplate:** hosts can declare
  functions taking open records (including nested in `List`, `Option`, `Tuple`,
  or outer records), read `Signature::params()` to get the exact inferred
  required fields, and validate them against a host schema before invoking
  bytecode.
- **Typed structured IO commands:** hosts can expose generic
  (`CommandType::any_record()`) or partially-typed
  (`CommandType::OpenRecord(req)`) commands like
  `(db/insert "audit" {:entity (:entity ev) :msg "ok"})` with compile-time
  record checking and zero string interpolation.
- **Codec additions:** artifact and journal serialization gain tags for
  `BoundaryType::OpenRecord`, `CommandType::OpenRecord`, and
  `Value::Unit` / `BoundaryType::Unit` (preserving existing tags for backwards
  compatibility; `CommandType::unit()` reuses the existing `scalar` tag).

## Measurement plan

- **Open-record signatures:** `cargo test` in `klisp` verifies that
  `(fn [ev] (str (:event ev) (:email ev)))`,
  `(fn [ev] (:city (:address ev)))`, and `(fn [evs] (map :email evs))` compile
  without `^{...}` annotations, export `BoundaryType::OpenRecord` at top-level
  and nested parameter positions, accept host `Value::Record`s with valid
  boundary extra fields, reject records missing a required field or carrying
  non-boundary extra fields, and reject open records anywhere in return
  position.
- **`CommandType::OpenRecord`:** `cargo test --all-features` verifies that IO
  `commands` and `pipe_sources` taking `(Text, CommandType::any_record())` or a
  partially-typed `CommandType::OpenRecord(req)` type-check calls with
  different record shapes and nested boundary values (lists, options, nested
  records) in the same function, reject non-record arguments, empty
  `Value::Record`, missing required fields, records containing closures, and
  unresolved `Type::Var` fields (`{:note nil}` without a concrete type),
  round-trip through `Journal` and `IoCache`, and emit a `Diagnostic` when
  `CommandType::OpenRecord` appears anywhere in `ret` (including
  `List(any_record())`) or `BoundaryType::OpenRecord` appears inside
  `CommandType::Scalar` or `CommandType::Option`.
- **`unit` type:** `cargo test --all-features` verifies bare `unit` literal
  inference, `^unit` type hints, `(= unit unit)` equality alongside `Num`/`Ord`/
  `KeyType` rejection, `CommandType::unit()`, direct-style
  `(! (log/info ...))` returning `(io unit)`, and `Value::Unit` /
  `BoundaryType::Unit` round-trips through VM, artifact, and journal codecs.

## Tasks

- [ ] T1 Add first-class `unit` across `Type::Unit`, `Value::Unit`, `BoundaryType::Unit`, bare `unit` literal, `^unit` hint, `Want::Eq` (disallowing `Num`, `Ord`, and `KeyType`), `CommandType::unit()` helper over `CommandType::Scalar(BoundaryType::Unit)`, VM/bytecode, and artifact/journal/EDN codecs with unit and round-trip tests
- [ ] T2 Add `BoundaryType::OpenRecord(BTreeMap<String, BoundaryType>)` in `src/signature.rs` and `src/artifact.rs` (tracking `Position::Param` vs `Position::Return` recursively across `List`, `Option`, `Tuple`, and outer `OpenRecord`, rejecting empty and return-position open records, checking extra fields as boundary-valid values in `matches_value`, `Display`, and artifact serialization) with unit tests (after: T1)
- [ ] T3 Add `CommandType::OpenRecord(BTreeMap<String, CommandType>)` and `CommandType::any_record()` across `src/io.rs`, `src/typer.rs`, and `src/artifact.rs`: compile/declare-time `Diagnostic` validation for IO `commands` and `pipe_sources` (rejecting `CommandType::OpenRecord` recursively in `ret` and `BoundaryType::OpenRecord` inside `CommandType::Scalar`/`Option`), `&mut Infer` parameter instantiation, post-inference strict boundary-serializability check (rejecting closures, pipes, IO handles, and unresolved `Type::Var`), non-empty `matches_value`, and `Journal`/`IoCache`/artifact tests (after: T2)
- [ ] T4 Update user-facing documentation (`docs/guide/`, `README.md`, rustdoc/doc-tests) for `BoundaryType::OpenRecord`, `CommandType::OpenRecord` / `any_record()`, and `unit` / `CommandType::unit()` (after: T3)
- [ ] G1 `cargo test` passes verifying top-level and nested `BoundaryType::OpenRecord` inference without `^{...}` annotations, valid boundary extra fields, missing/non-boundary field rejection, and return-position rejection (after: T2)
- [ ] G2 `cargo test --all-features` passes verifying IO `commands` and `pipe_sources` with `CommandType::OpenRecord`/`any_record()`, nested boundary values, empty/closure/unresolved-`Type::Var` rejection, `Journal`/`IoCache` round-trips, `Diagnostic` on `ret` and `Scalar`/`Option` `BoundaryType::OpenRecord`, bare `unit` literal, `^unit` hints, `(= unit unit)` + `Num`/`Ord`/`KeyType` rejection, `CommandType::unit()`, direct-style `(! (log/info ...))` returning `(io unit)`, and VM/artifact/journal round-trips (after: T3)
- [ ] G3 `cargo test --doc --all-features` and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` pass with updated documentation (after: T4)
