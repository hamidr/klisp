---
id: ADR-050
title: Host bytes-backed opaque types across core klisp, artifacts, and klisp-capi
status: proposed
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

1. **Dialect registration.** Add `Dialect::opaque_type(spec: OpaqueTypeSpec)`
   (carrying `name`, plus an opt-in flag for `Key`/ordering) and matching
   `klisp_dialect_builder_add_opaque_type` in `klisp-capi`. Registered opaque
   names are available in type annotations (`^Timestamp`, `defsig`) and in
   `BoundaryType::Opaque(String)` / `CommandType::Opaque(String)` /
   `KLISP_TYPE_KIND_OPAQUE`. Scripts cannot construct or inspect host opaque
   values directly.
2. **Bytes-backed `Value` representation.** Add `Value::Opaque(Arc<OpaqueVal>)`
   holding `{ tag: Arc<str>, bytes: Arc<[u8]> }`. Immutable bytes give O(1)
   cloning, stack-safe drop (ADR-032), `ValueFolder` support (ADR-047), exact
   `heap_bytes` accounting against `Limits`, and `SourceLimits`-bounded
   EDN/`Journal`/`IoCache` round-trips. `Display` and `render` print `#<Name>`
   and never emit raw bytes, preventing secret/token leakage in diagnostics.
3. **Equality, `Key`, and ordering.** Two host opaque values compare equal
   under `=` iff their `tag` and `bytes` are equal; hosts are responsible for
   canonical byte encoding on construction. Extend `Key` (`Key::Opaque(Arc<OpaqueVal>)`)
   and `KeyType` (`KeyType::Opaque(String)`) so host opaque types opted into
   `Key`/ordering work as `map`/`set` keys and in `<`/`>` via lexicographic
   byte comparison.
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
   `KLISP_TYPE_KIND_OPAQUE`, `klisp_dialect_builder_add_opaque_type`,
   `klisp_type_new_opaque`, `klisp_type_get_opaque_name`,
   `klisp_value_new_opaque`, `klisp_value_get_opaque`, and key-type inspection
   updates for `KeyType::Opaque`.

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

## Open questions

1. **Naming syntax and collision rules:** Should host opaque type names permit
   qualified names like `pg/timestamptz` alongside PascalCase names like
   `Timestamp`, and should registration reject collisions with built-in type
   names and `deftype`/`defdata` names at `Dialect` or `declare` time?
2. **Separating `Key` from `<`/`>` ordering and `=` opt-out:** Should
   `OpaqueTypeSpec` use a single `ordered_key: bool` flag, or separate flags
   for `eq`, `key` (map/set membership), and `ord` (`<`/`>` comparison)?
3. **EDN binary encoding for `Journal` and artifacts:** Should opaque bytes
   serialize as hex (simpler, human-readable) or base64 (25% smaller in
   `Journal` and `IoCache` snapshots) inside `#klisp/opaque ["Name" "..."]`?
