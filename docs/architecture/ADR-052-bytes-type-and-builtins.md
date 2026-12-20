---
id: ADR-052
title: First-class bytes type, builtins, keys, codecs, and C ABI
status: proposed
date: 2026-12-20
status_date: 2026-12-20
summary: Add immutable bytes type with Key/Ord, core bytes/* builtins, #klisp/bytes EDN codec, and klisp-capi bindings
depends_on: [ADR-032, ADR-047, ADR-050]
supersedes: []
superseded_by: []
---

# ADR-052: First-class `bytes` type, builtins, keys, codecs, and C ABI

## Context

`klisp` currently has six built-in scalar types (`int`, `float`, `bool`, `text`,
`char`, `unit`) in `Value` (`src/value.rs:1508`), `KeyType`
(`src/signature.rs:18`), and `CommandType` (`src/io.rs:22`), plus host-defined
nominal opaque types (`Value::Opaque(Arc<OpaqueVal>)`, `src/value.rs:18`) added
by `ADR-050-host-bytes-backed-opaque-types`. `ADR-050` also introduced inline
RFC 4648 base64 EDN encoding (`#klisp/opaque`) under `SourceLimits`, heap
memory accounting (`heap_bytes`), and `KLISP_ABI_VERSION = 16`
(`klisp-capi/include/klisp.h:22`).

`PRD-005-database-host-embedding` Phase 1 calls for a first-class immutable
`bytes` type for general binary payloads (`bytea`, hashes, wire blobs) that
scripts can inspect, slice, concatenate, order, and use as `map`/`set` keys.

## Demand

Database and rule-engine hosts pass arbitrary binary buffers (`bytea`, SHA-256
digests, wire frames) into `klisp` scripts. Today (`src/value.rs:1508`,
`src/builtins.rs:8`, `klisp-capi/include/klisp.h:22`):

- `Value` has no raw byte-buffer variant; hosts must either hex/base64-encode
  buffers into `text` (inflating memory by 1.33x to 2x and losing static
  distinction from strings) or register a host opaque type that scripts cannot
  inspect, slice, or concatenate without host-specific pure functions on every
  dialect.
- Leaving this unmet forces every host that handles binary payloads to rebuild
  the same byte-manipulation dialect surface and pay UTF-8 encoding overhead on
  every FFI boundary crossing.

## Objective

Add an immutable built-in `bytes` type (`Value::Bytes(Arc<[u8]>)`,
`Key::Bytes(Arc<[u8]>)`, `TypeNode::Bytes`, `BoundaryType::Bytes`,
`KeyType::Bytes`) with `=`, lexicographic `<`/`>`/`<=`/`>=`, `map`/`set` key
support, core `bytes/*` builtins, `#klisp/bytes` EDN serialization under
`SourceLimits`, memory budget accounting under `Limits`, and `klisp-capi`
bindings (`KLISP_ABI_VERSION = 17`). Meeting this satisfies the Demand by
giving every Rust and C host lossless, statically typed binary buffers with
standard script operations and zero UTF-8 encoding overhead.

## Decision

1. **Runtime representation and keys:** Add `Value::Bytes(Arc<[u8]>)` and
   `Key::Bytes(Arc<[u8]>)` in `src/value.rs`. Cloning is O(1); `heap_bytes`
   charges `bytes.len()`; equality (`=`) and ordering (`<`, `>`, `<=`, `>=`)
   are lexicographic over `&[u8]`; `Display` renders `#<bytes len=N>` (avoiding
   raw binary noise in logs and diagnostics); `ValueFolder` (`ADR-047`) visits
   `Bytes(&[u8])`.
2. **Type system and boundaries:** Add `bytes` as a built-in scalar across
   `TypeNode::Bytes`, `BoundaryType::Bytes`, `KeyType::Bytes`,
   `CommandType::Scalar(BoundaryType::Bytes)`, `^bytes` / `defsig` annotations,
   and `TypeAliases` collision checks (reserving `bytes` as a built-in name).
3. **Core `bytes/*` builtins:** Add pure builtins in `src/builtins.rs`:
   - `bytes/len` (`(bytes) -> int`)
   - `bytes/get` (`(bytes int) -> (option int)` returning `0..=255` or `nil`
     when out of range)
   - `bytes/slice` (`(bytes int int) -> bytes` clamping/validating bounds and
     charging memory budget for the new buffer)
   - `bytes/concat` (`(bytes bytes) -> bytes`, charging memory budget)
   - `bytes/from-list` (`((list int)) -> bytes`, failing with a body error if
     any element is outside `0..=255`)
   - `bytes/to-list` (`(bytes) -> (list int)`, charging memory budget)
   - `bytes/from-utf8` (`(text) -> bytes`) and `bytes/to-utf8`
     (`(bytes) -> (option text)` returning `nil` on invalid UTF-8)
4. **EDN, Journal, and Artifact codecs:** Reuse `ADR-050`'s RFC 4648 base64
   encoder/decoder in `src/edn_codec.rs` with tagged literal
   `#klisp/bytes "base64..."`, enforcing `SourceLimits` on decode. No artifact
   format version bump is needed if `:expanded` uses `^bytes` and `#klisp/bytes`
   only appears in journals/values; bytecode constants carry `Value::Bytes` via
   the existing value codec.
5. **C ABI parity:** Bump `KLISP_ABI_VERSION` to `17` in `klisp-capi` and add
   `KLISP_TYPE_KIND_BYTES`, `KLISP_KEY_KIND_BYTES`, `klisp_type_new_bytes`,
   `klisp_value_new_bytes`, `klisp_value_get_bytes`, and C++ wrapper helpers in
   `klisp.hpp`.

**Rejected alternatives:**

- *Use a standard-prelude host opaque type (`Bytes`) instead of a core type:*
  Lost because scripts would lose `bytes/*` builtins unless every dialect
  registered pure host functions, defeating portability across hosts.
- *Represent `bytes` as `(list int)` in the VM:* Lost because 8+ bytes per list
  node plus `Value::Int` overhead wastes >16x memory and breaks O(1) FFI slice
  copies.
- *Add reader literal syntax (e.g. `#b"deadbeef"`) in v1:* Lost because reader
  syntax changes `clojure-reader` surface grammar for a rare script-authored
  case; `bytes/from-list` and `bytes/from-utf8` cover script construction
  without syntax changes.

## Consequences

- `KLISP_ABI_VERSION` increments from 16 to 17 (additive enum variants and
  functions, breaking ABI version check by design for 0.x).
- `ValueFolder` gains a `visit_bytes(&mut self, bytes: &[u8])` method (or
  defaulted trait method), requiring host folders that match `Value` exhaustively
  to handle `Value::Bytes`.
- Every `bytes` allocation (`bytes/slice`, `bytes/concat`, `bytes/from-list`,
  `bytes/from-utf8`) must charge the VM memory budget before allocating to
  preserve `Limits` DoS bounds.

## Measurement plan

- **G1 Value, `Key`, `Ord`, and budgets:** `cargo test` verifies `Value::Bytes`
  equality, lexicographic `<`/`>`/`<=`/`>=`, `map`/`set` key use, `heap_bytes`
  budget rejection on oversized `bytes/concat` and `bytes/from-list`, and
  `#<bytes len=N>` display.
- **G2 Builtins and UTF-8 / bounds behavior:** `klisp-spec` and unit tests
  verify `bytes/len`, `bytes/get`, `bytes/slice`, `bytes/concat`,
  `bytes/from-list` (rejecting `<0` and `>255`), `bytes/to-list`,
  `bytes/from-utf8`, and `bytes/to-utf8` (valid UTF-8 vs. invalid UTF-8 -> `nil`).
- **G3 EDN, `Journal`, `IoCache`, and artifacts:** `cargo test` verifies
  `#klisp/bytes` round-trips through `Value::to_text`/`from_text`, `Journal`,
  `IoCache`, and compiled artifacts, and rejects oversized or malformed base64
  under `SourceLimits`.
- **G4 C API parity:** `cargo test --manifest-path klisp-capi/Cargo.toml`
  verifies `KLISP_ABI_VERSION == 17`, `klisp_type_new_bytes`,
  `klisp_value_new_bytes`/`klisp_value_get_bytes` (including zero-length
  buffers), `map`/`set` with `bytes` keys, and C++ wrapper bindings.
- **G5 Full gates:** `scripts/gates.sh` passes (`clippy` all/none/`klisp-capi`,
  `test-all`, `test-none`, `callgraph`, `klisp-spec`).

## Open questions

1. **`bytes/slice` out-of-bounds semantics:** Should `(bytes/slice b start end)`
   clamp indices like Rust/Clojure helpers, return `(option bytes)`, or raise a
   body error when `start > end` or `end > len`?
2. **`bytes/slice` sharing vs. copying:** Should `bytes/slice` copy into a new
   `Arc<[u8]>` (simple, no memory retention of a large parent buffer) or share
   a `(Arc<[u8]>, Range<usize>)` slice view?
3. **Hex / base64 script builtins:** Should `bytes/to-hex` / `bytes/from-hex`
   or `bytes/to-base64` / `bytes/from-base64` ship in `ADR-052` or wait for a
   concrete host demand?
