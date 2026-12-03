---
id: ADR-019
title: Open-record boundary signatures, AnyRecord host commands, and unit type
status: proposed
date: 2026-12-03
status_date: 2026-12-03
summary: Add BoundaryType::OpenRecord, CommandType::AnyRecord, and unit across Type, Value, BoundaryType, and CommandType
depends_on: [ADR-001, ADR-006, ADR-018]
supersedes: []
superseded_by: []
---

# ADR-019: Open-record boundary signatures, `AnyRecord` host commands, and `unit` type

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
   `tail.is_some()`. A function like `(fn [ev] (:email ev))` infers a clean
   row-polymorphic parameter `{:email text, ..r}`, yet cannot be compiled
   without an explicit closed annotation listing every field the host might
   supply.
2. **Host IO commands require one fixed closed record schema.**
   In `src/io.rs`, `CommandType::Record(BTreeMap<String, CommandType>)` fixes
   one field set per command name. A host cannot register a generic structured
   write command such as `(db/insert "audit" {:entity 1 :msg "ok"})` that
   accepts any statically typed record literal at each call site, forcing hosts
   to fall back to string concatenation and escaping.
3. **No `unit` type for fire-and-forget IO commands.**
   Neither `Type`/`Value` nor `BoundaryType`/`CommandType` has a zero-payload
   `unit` type. Side-effect-only host commands (such as `log/info`) and
   multi-step `io/do` workflows must return a dummy `int` (`0`) or `text` value
   just to satisfy the boundary type checker.

## Decision

1. **Add `BoundaryType::OpenRecord(BTreeMap<String, BoundaryType>)` for
   parameter positions.**
   - In `Signature` extraction (`src/signature.rs`), a parameter whose inferred
     type is `Type::Record(fields, Some(_))` converts to
     `BoundaryType::OpenRecord(fields)` provided every accessed field's type
     converts to a concrete `BoundaryType` (an unannotated field whose value
     type is still a `Type::Var` continues to return `BoundaryReject::Open`).
   - Empty open records (an unused parameter whose type is an unconstrained
     `Type::Var`) still reject with `BoundaryReject::Open`, as do open records
     in return position.
   - `BoundaryType::OpenRecord(req).matches_value(v)` accepts any
     `Value::Record` containing every key in `req` with a matching value type;
     extra fields supplied by the host are allowed.
   - `Display` formats open records distinctly from closed records (for example
     `{:email text, ...}` vs `{:email text}`), and artifact serialization
     preserves the open/closed bit.
2. **Add `CommandType::AnyRecord` for host IO command parameter positions.**
   - `CommandSig` accepts `CommandType::AnyRecord` as a parameter type (rejected
     in return position, where callers require a known static return type).
   - At each call site, the type checker instantiates a fresh open record
     constraint `Type::Record(BTreeMap::new(), Some(fresh_row))` and verifies
     after inference that every concrete field value in the passed record is
     boundary-serializable (no closures, pipes, or IO handles).
   - At runtime, `CommandType::AnyRecord.matches_value(v)` accepts any
     `Value::Record` whose field values are valid boundary values, passing the
     `Value::Record` unchanged to the host handler and journal codec.
3. **Add first-class `unit` across `Type`, `Value`, `BoundaryType`, and
   `CommandType`.**
   - Introduce `Type::Unit`, `Value::Unit`, `BoundaryType::Unit`, and
     `CommandType::Unit` with `Display` as `unit`, type hint `^unit`, and
     dedicated bytecode/artifact/journal codec tags.
   - Fire-and-forget host commands (`log/info`, `db/delete`, etc.) and 1-arg
     `io/do` macros can return `(io unit)` without dummy `int` values.

### Rejected alternatives

- **Keep closed-only `BoundaryType::Record` and require host annotations:**
  forces users to repeat boilerplate closed record annotations on every hook
  and prevents hosts from inspecting the minimal inferred field set for
  attach-time schema validation.
- **Introduce a general `Dynamic` / `Any` value type for host commands:**
  weakens `klisp`'s static type checking inside expressions;
  `CommandType::AnyRecord` keeps every record literal statically typed at its
  call site.
- **Allow `CommandType::AnyRecord` in command return position:** breaks static
  type inference for callers reading fields from the returned record.
- **Use `nil` (`(option a)`) instead of `unit`:** `nil` is polymorphic and
  triggers `BoundaryReject::Open` at the host boundary unless explicitly
  annotated (`(io (option int))`), leaking a meaningless element type.

## Consequences

- **Host-side schema validation without boilerplate:** hosts can declare
  functions taking an open record parameter, read `Signature::params()` to get
  the exact inferred required fields, and validate them against a host schema
  before ever invoking the bytecode.
- **Typed structured IO commands:** hosts can expose commands like
  `(db/insert "audit" {:entity (:entity ev) :msg "ok"})` with compile-time
  record checking and zero string interpolation.
- **Codec additions:** artifact and journal serialization gain tags for
  `BoundaryType::OpenRecord` and `Value::Unit` / `BoundaryType::Unit` /
  `CommandType::Unit` (preserving existing tags for backwards compatibility).

## Measurement plan

- **Open-record signatures:** `cargo test` in `klisp` verifies that
  `(fn [ev] (str (:event ev) (:email ev)))` compiles without `^{...}`
  annotations, exports `BoundaryType::OpenRecord({event: Text, email: Text})`,
  accepts host `Value::Record`s with extra fields, rejects records missing a
  required field, and still rejects open records in return position.
- **`CommandType::AnyRecord`:** `cargo test --features io` verifies that a
  command taking `(Text, AnyRecord)` type-checks calls with different closed
  record shapes in the same function, rejects non-record arguments and records
  containing closures, round-trips through `Journal` and `IoCache`, and rejects
  `AnyRecord` in command return position.
- **`unit` type:** `cargo test --all-features` verifies `unit` inference,
  `^unit` type hints, `CommandType::Unit` and `BoundaryType::Unit` round-trips
  through VM, artifact, and journal codecs.

## Open questions

1. **Surface syntax for the `unit` literal:** should the literal be the bare
   symbol `unit` (like `true`/`false`/`nil`) or `()` (checking whether `()`
   currently parses as an empty call or empty list in `klisp`'s parser)?
2. **Nested values inside `CommandType::AnyRecord`:** should v1 allow nested
   records, lists, and options inside `AnyRecord` fields, or restrict fields to
   scalars + options first?
