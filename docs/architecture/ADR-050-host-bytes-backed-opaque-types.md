---
id: ADR-050
title: Host bytes-backed opaque types across core klisp, artifacts, and klisp-capi
status: implementing
date: 2026-12-19
status_date: 2026-12-19
summary: Add nominal host-registered bytes-backed opaque types with =, budgets, redacted display, Journal/EDN, and opt-in Key/Ord
depends_on: [ADR-032, ADR-037, ADR-039, ADR-047]
supersedes: []
superseded_by: []
---

# ADR-050: Host bytes-backed opaque types across core klisp, artifacts, and klisp-capi

## Context

`klisp` exposes a closed set of six scalar types: `Value` (`src/value.rs:1207`),
`BoundaryType` (`src/signature.rs:70`), `TypeNode` (`src/types.rs:471`), and
`KLISP_TYPE_KIND_*` (`klisp-capi/include/klisp.h:837`) cover only `int`,
`float`, `bool`, `text`, `char`, and `unit`. `Key` (`src/value.rs:15`) and
`KeyType` (`src/signature.rs:18`) are closed enums over `int`, `bool`, `char`,
and `text`.

Hosts already extend `klisp` with pure deterministic functions via
`Dialect::pure_fn` (`src/lib.rs:385`, ADR-037), IO commands via
`Dialect::command`, and pipe sources via `Dialect::pipe_source`, all typed with
`CommandSig` / `CommandType` (`src/io.rs:22,909`). Artifacts (`ARTIFACT_VERSION
= 4`, `src/artifact.rs:30`) record host capability signatures and validate them
on load and `:expanded` recompilation (ADR-039). `Value` values obey
stack-safe drop (ADR-032), heap memory accounting (`Value::heap_bytes`,
`src/value.rs:1421`), and stack-safe traversal via `ValueFolder` (ADR-047).

## Demand

`PRD-004-opaque-types` (accepted, Phase 1) requires hosts to register nominal
domain types (such as `Decimal`, `Timestamp`, `Uuid`, or `Inet`) without adding
each one as a core built-in type in `klisp`. Today:

- `Dialect` (`src/lib.rs:182`) and `klisp_dialect_builder`
  (`klisp-capi/include/klisp.h:175`) have no API to declare a host-owned
  nominal type.
- `BoundaryType` (`src/signature.rs:70`) and `CommandType` (`src/io.rs:22`)
  cannot name a host-defined type, so host `pure_fn`s and `command`s must pass
  domain values as untyped `text` or `int`, losing compile-time nominal checks
  (a `Uuid` is indistinguishable from a `Timestamp`).
- Left unmet, every host domain type pressures core `klisp` to add new built-in
  types, blocking `PRD-005-database-host-embedding` (`depends_on: [PRD-001,
  PRD-004]`).

## Objective

A Rust or C host can register named bytes-backed opaque types on a dialect,
pass and return them through `pure_fn` / `command` / `pipe_source` with
compile-time nominal type checking, compare them with `=`, opt them into
`map`/`set` keys (`KeyType`) and ordering, and round-trip them through
`Journal`, `IoCache`, and artifacts under existing memory, decode, and
stack-safety limits. Meeting this satisfies the Demand by keeping core `klisp`
closed to domain-specific scalars while unblocking `PRD-004` Phase 1 and
`PRD-005`.

## Decision

1. **Dialect registration and naming.** Add `Dialect::opaque_type(spec:
   OpaqueTypeSpec)` (carrying `name`, plus capability flags) and matching
   `klisp_dialect_builder_add_opaque_type` in `klisp-capi`. Valid `klisp` type
   symbols are permitted, including namespaced names such as `pg/timestamptz`
   alongside `Timestamp` (type-position only, so they do not conflict with
   `Enum/Variant` constructors). Collisions with built-in type names or
   duplicate registrations are rejected at `Dialect` registration time;
   collisions with `deftype` or `defdata` names are rejected at `declare` time.
   Registered opaque names are available in type annotations (`^Timestamp`,
   `defsig`) and in `BoundaryType::Opaque(String)` /
   `CommandType::Opaque(String)` / `KLISP_TYPE_KIND_OPAQUE`. Scripts cannot
   construct or inspect host opaque values directly.
2. **Bytes-backed `Value` representation.** Add `Value::Opaque(Arc<OpaqueVal>)`
   holding `{ tag: Arc<str>, bytes: Arc<[u8]> }`. Immutable bytes give O(1)
   cloning, stack-safe drop (ADR-032), `ValueFolder` support (ADR-047), exact
   `heap_bytes` accounting against `Limits`, and `SourceLimits`-bounded
   EDN/`Journal`/`IoCache` round-trips encoded as `#klisp/opaque ["Name"
   "<base64>"]` using standard RFC 4648 base64 with `=` padding (implemented
   inline with no new crate dependency, reusable by `PRD-005` Phase 1 `bytes`).
   `Display` and `render` print `#<Name>` and never emit raw bytes, preventing
   secret/token leakage in diagnostics.
3. **Equality, `Key`, and ordering.** Two host opaque values compare equal
   under `=` iff their `tag` and `bytes` are equal; hosts are responsible for
   canonical byte encoding on construction. `OpaqueTypeSpec` carries two
   separate opt-in flags: `key: bool` (allows the type in `Key` / `KeyType` for
   `map` keys and `set` elements, using `Key::Opaque(Arc<OpaqueVal>)` and
   `KeyType::Opaque(String)`) and `ord: bool` (allows `<`/`>`/`<=`/`>=` via
   lexicographic byte comparison in `Value::compare`). This lets canonical
   unordered types like `Uuid` serve as map/set keys (`key: true, ord: false`)
   without exposing meaningless byte-order comparisons.
4. **Type checker and nominal unification.** Add `TypeNode::Opaque(StrId)` to
   `TypeArena` (`src/types.rs:471`). Two opaque types unify iff their names
   match. Opaque types are valid in `BoundaryType` and `CommandType` in both
   parameter and return positions, and in containers (`list`, `option`,
   `tuple`, `record`, `enum`, `map` value, and `map`/`set` key when opted in).
5. **Artifacts and recompilation.** Serialize optional `:opaque_types` (name
   and `Key`/ordering flags, omitted when empty for backwards compatibility
   with existing v4 artifacts) in `src/artifact.rs`, following ADR-037/ADR-039
   `:host_pure_fns` conventions. Loading or recompiling an artifact fails
   closed if the target `Dialect` omits a required opaque type or changes its
   flags.
6. **C API (`klisp-capi`).** Bump `KLISP_ABI_VERSION` from 15 to 16; add
   `KLISP_TYPE_KIND_OPAQUE`, `KLISP_KEY_KIND_OPAQUE`,
   `klisp_dialect_builder_add_opaque_type`, `klisp_type_new_opaque`,
   `klisp_type_get_opaque_name`, `klisp_type_new_map_opaque`,
   `klisp_type_new_set_opaque`, `klisp_type_get_key_opaque_name` (since
   existing `klisp_type_new_map` / `klisp_type_new_set` /
   `klisp_type_get_key_kind` at `klisp-capi/include/klisp.h:3845,4089,4103`
   pass scalar `klisp_key_kind` integers), and `klisp_value_new_opaque` /
   `klisp_value_get_opaque`.

### Rejected alternatives

- **Host-handle representation (`Arc<dyn HostOpaque>` / C `void*` + vtable):**
  Adds custom C finalizer safety risks, manual `heap_bytes` trust boundaries,
  and breaks `Journal` / `IoCache` suspension unless every host supplies a
  codec; bytes-backed covers database and rule-engine domain scalars cleanly.
- **Pass-through-only opaques without `=` or `Key`:** Avoids canonical-byte
  requirements, but makes domain types (`Uuid`, `Decimal`) feel second-class
  because scripts cannot use `=` or `(map Uuid ...)`.
- **Adding `decimal`, `uuid`, and `timestamp` as core built-in types:** Bloats
  `Value`, `TypeNode`, codecs, and C ABI for every new host domain.
- **Restricting host opaque names to unqualified PascalCase only:** Prevents
  multi-extension hosts from namespacing types (`pg/uuid` vs `app/uuid`) without
  manual prefixes, while `/` in type position has no parser ambiguity with
  expression-position `Enum/Variant` constructors.
- **Single combined `ordered_key` flag:** Forces canonical unordered types like
  `Uuid` to either expose meaningless `<`/`>` byte ordering or give up
  `map`/`set` key support.
- **Third `eq: bool` opt-out flag:** Requires adding an `Eq` constraint to `=`
  in `src/typer.rs` (today `=` is polymorphic over all types), widening
  type-checker scope beyond host opaque types.
- **Lowercase hex EDN encoding:** Doubles payload size (100% overhead vs. 33%
  for RFC 4648 base64) in every `Journal` and `IoCache` snapshot.
- **Bundling `PRD-004` Phase 2 (file-scoped script `defopaque`) into this ADR:**
  Phase 2 touches `module.rs` `source_name` visibility and `:expanded`
  recompilation provenance, which are independent of host bytes-backed opaques
  and warrant their own follow-up ADR.

## Consequences

- Hosts must canonicalize byte representations on construction whenever
  semantic equality or byte ordering is expected (for example `Decimal` `1.0`
  and `1.00` must encode to the same bytes to satisfy `=`).
- `KeyType` (`src/signature.rs:18`) changes from `Copy` to `Clone` because
  `KeyType::Opaque(String)` owns a type name; internal call sites and
  `klisp-capi` key accessors update in the same change.
- Non-serializable in-memory host objects (like a compiled `Regex`) cannot be
  stored as raw pointers inside `Value::Opaque`; hosts represent them via
  canonical bytes or host-side IDs.
- `klisp-capi` bumps `KLISP_ABI_VERSION` to 16; C hosts can pair opaque types
  with `io` commands immediately and with pure C host functions once `PRD-005`
  Phase 2 (`klisp_dialect_builder_add_pure_fn`) lands.

## Measurement plan

- **G1 Nominal safety and pure ops:** An end-to-end Rust acceptance test
  registers two host opaque types (`Decimal` and `Uuid`) with `Dialect::pure_fn`
  operations, verifies arithmetic/equality succeeds, and verifies passing `Uuid`
  where `Decimal` is expected fails at compile time with a type mismatch.
- **G2 Value lifecycle, display, and `Key`/ordering:** Unit tests verify
  `heap_bytes` budget rejection on oversized opaque values, `SourceLimits`
  rejection on oversized EDN opaque payloads, `#<Name>` redacted `Display`
  (no raw bytes in output), `map`/`set` key use and `<`/`>` ordering for
  opted-in types, and compile-time rejection of `Key`/ordering for non-opted-in
  types.
- **G3 `Journal`, `IoCache`, and artifact fail-closed:** Tests verify host
  opaque values round-trip through `Journal` replay, `IoCache` snapshots,
  `to_artifact_text` / `from_artifact_text_with_dialect`, and
  `recompile_artifact_with`, and fail closed when a required opaque type or
  `Key` flag is missing or mismatched.
- **G4 C API parity:** `cargo test --manifest-path klisp-capi/Cargo.toml`
  verifies `klisp_dialect_builder_add_opaque_type`, `klisp_type_new_opaque`,
  `klisp_value_new_opaque` / `klisp_value_get_opaque`, signature inspection,
  and `KLISP_ABI_VERSION == 16`.
- **G5 Full gates:** `scripts/gates.sh` passes, including `clippy` (all, none,
  `klisp-capi`), `test-all`, `test-none`, `callgraph`, and `klisp-spec`.

## Tasks

- [x] T1 Add `OpaqueVal`, `Value::Opaque`, `Key::Opaque`, redacted `#<Name>` display, `Value::compare`, `heap_bytes`, stack-safe `DropDrain`, and `ValueFolder` support in `src/value.rs`, with unit tests
- [x] T2 Add `OpaqueTypeSpec`, `Dialect::opaque_type`, `BoundaryType::Opaque`, `KeyType::Opaque` (`Copy` -> `Clone` migration), `CommandType::Opaque`, and `TypeNode::Opaque` with built-in/duplicate/deftype/defdata collision checks (after: T1)
- [ ] T3 Wire host opaque types into `src/typer.rs`, `src/lower.rs`, `src/module.rs`, and `src/lib.rs` for `^Name`/`defsig` annotations, nominal unification, `=`, opt-in `key: bool` (`map`/`set`), and opt-in `ord: bool` (`<`/`>`/`<=`/`>=`), with `Dialect::pure_fn` tests (after: T2)
- [ ] T4 Add inline RFC 4648 base64 `#klisp/opaque` EDN codec under `SourceLimits`, `Journal`/`IoCache` support, and optional `:opaque_types` artifact serialization with fail-closed dialect/flag validation in `src/artifact.rs`, with round-trip and mismatch tests (after: T3)
- [ ] T5 Bump `KLISP_ABI_VERSION` to 16 in `klisp-capi` and expose `KLISP_TYPE_KIND_OPAQUE`, `KLISP_KEY_KIND_OPAQUE`, `klisp_dialect_builder_add_opaque_type`, `klisp_type_new_opaque`, `klisp_type_get_opaque_name`, `klisp_type_new_map_opaque`, `klisp_type_new_set_opaque`, `klisp_type_get_key_opaque_name`, `klisp_value_new_opaque`, and `klisp_value_get_opaque`, with tests and callgraph baseline update (after: T4)
- [ ] G1 Nominal safety and pure ops: end-to-end Rust test with `Decimal` and `Uuid` opaques + `Dialect::pure_fn` passes arithmetic/equality and rejects `Uuid` where `Decimal` is expected at compile time (after: T3)
- [ ] G2 Value lifecycle, display, and `Key`/ordering: unit tests pass `heap_bytes` and `SourceLimits` rejections, `#<Name>` redacted display, opted-in `Key`/`Ord`, and compile-time rejection of non-opted-in `Key`/`Ord` (after: T4)
- [ ] G3 `Journal`, `IoCache`, and artifact fail-closed: tests pass opaque round-trips and fail-closed on missing or flag-mismatched opaque types (after: T4)
- [ ] G4 C API parity: `cargo test --manifest-path klisp-capi/Cargo.toml` passes all opaque type, value, signature, and `KLISP_ABI_VERSION == 16` tests (after: T5)
- [ ] G5 Full gates: `scripts/gates.sh` passes, including `clippy` (all, none, `klisp-capi`), `test-all`, `test-none`, `callgraph`, and `klisp-spec` (after: T5)
