---
id: ADR-055
title: First-class dyn values, Result, typed decode/encode, and opaque dyn codecs
status: implementing
date: 2026-12-21
status_date: 2026-12-21
summary: Add JSON-like dyn type, first-class (result T E), symmetric decode/encode, dyn/* navigation, opaque codecs, and C ABI
depends_on: [ADR-021, ADR-032, ADR-047, ADR-050, ADR-052, ADR-053]
supersedes: []
superseded_by: []
---

# ADR-055: First-class `dyn` values, `Result`, typed `decode`/`encode`, and opaque dyn codecs

## Context

`klisp` supports statically typed boundary values (`int`, `float`, `bool`,
`text`, `bytes`, `unit`, lists, tuples, maps, sets, structural records,
`defdata` enums, and host/script opaque types), with `Value` (`src/value.rs`),
`BoundaryType` (`src/signature.rs`), `TypeNode` (`src/types.rs`), and
`klisp-capi` (`KLISP_ABI_VERSION = 16`).

`PRD-005-database-host-embedding` Phase 4 calls for a first-class dynamic
structured value representation (for JSON/JSONB payloads) and a
compiler-elaborated typed decoding form that decodes a dynamic value into a
static `klisp` type with structured failure reporting.

## Demand

Database and API hosts pass semi-structured payloads (`json` / `jsonb` columns,
webhook bodies, config blobs) into and out of `klisp` scripts. Today:

- `Value` has no dynamic JSON-like tree type (`Null`, `Bool`, `Int`, `Float`,
  `Text`, `Array`, `Object`). Passing JSON as `text` forces scripts to parse
  strings manually without a JSON parser, while `CommandType::Any` is a
  command-parameter wildcard rather than a value type and cannot distinguish
  `null` from `option`, or JSON objects from closed records vs. maps.
- Scripts cannot inspect a dynamic discriminator field, decode a dynamic
  payload into a static `klisp` record, list, tuple, map, enum, or host opaque
  type (`pg/uuid`, `pg/numeric`) with structured field-path error reporting, or
  encode typed values back to `dyn` (`jsonb`) to return to the host.

## Objective

Add:
1. A built-in immutable `dyn` value/type (`Value::Dyn(Arc<DynVal>)`,
   `TypeNode::Dyn`, `BoundaryType::Dyn`, `^dyn`) with a zero-dependency
   iterative RFC 8259 JSON codec under `SourceLimits` and three minimal
   navigation builtins (`dyn/kind`, `dyn/get`, `dyn/at`).
2. A first-class polymorphic `(result T E)` type (`TypeNode::Result`,
   `BoundaryType::Result`, `Value::Result`, `(ok x)` / `(err e)` constructors
   and `match` patterns) and built-in `DecodeError` record alias.
3. Symmetric compiler-elaborated pure `(decode TypeExpr expr)` (`dyn ->
   (result T DecodeError)`) and `(encode expr)` (`T -> dyn`), backed by a
   shared `DynSchema` table and host-registered `HostDynCodec` hooks on
   `Dialect` for opaque types.
4. `#klisp/dyn` and `(ok ...)` / `(err ...)` EDN/artifact codecs and
   `klisp-capi` C/C++ bindings (`KLISP_ABI_VERSION = 16`).

All tree traversals (JSON parse/render, drop, `ValueFolder`, `decode`, and
`encode`) run iteratively for 64 KiB stack safety.

## Decision

1. **`DynVal`, `Value::Dyn`, and `dyn/*` navigation (`src/dyn_val.rs`, `src/value.rs`, `src/builtins.rs`):**
   Add an immutable, `Send + Sync` JSON-model tree `DynVal`:
   - `DynVal::Null`
   - `DynVal::Bool(bool)`
   - `DynVal::Int(i64)`
   - `DynVal::Float(f64)` (finite only; NaN/Inf rejected)
   - `DynVal::Text(Arc<str>)`
   - `DynVal::Array(Vec<DynVal>)`
   - `DynVal::Object(BTreeMap<String, DynVal>)`
   Wrap in `Value::Dyn(Arc<DynVal>)` with:
   - Iterative stack-safe `Drop` (using `DropDrain` like `Value`), iterative
     `PartialEq`, iterative `heap_bytes` accounting, and `#<dyn ...>` `Display`.
   - `ValueFolder::dyn_val(&mut self, value: &DynVal)` (iterative traversal).
   - Zero-dependency iterative RFC 8259 JSON parser `DynVal::from_json(text)` /
     `DynVal::from_json_with(text, limits: SourceLimits)` and iterative
     serializer `DynVal::to_json(&self) -> String` (enforcing `max_bytes` and
     `max_nesting`, rejecting NaN/Inf, parsing integer JSON tokens into `Int(i64)`
     when representable and decimal/exponent tokens into finite `Float(f64)`).
   - `dyn` is NOT a `KeyType` or `Ord` type in v1.
   - Three minimal pure navigation builtins for branching on dynamic
     discriminators (e.g. `"version"`):
     - `(dyn/kind d)` -> `text` (`"null"`, `"bool"`, `"int"`, `"float"`,
       `"text"`, `"array"`, `"object"`)
     - `(dyn/get d key)` -> `(option dyn)` (object field lookup; `nil` if not
       an object or key absent)
     - `(dyn/at d idx)` -> `(option dyn)` (0-based array lookup; `nil` if not
       an array or out of range)

2. **First-class `(result T E)` and `DecodeError` (`src/types.rs`, `src/signature.rs`, `src/value.rs`, `src/ir.rs`, `src/lower.rs`, `src/typer.rs`):**
   - Add `dyn` as a built-in type (`TypeId::DYN = 7`, `TypeNode::Dyn`,
     `BoundaryType::Dyn`, `CommandType::Scalar(BoundaryType::Dyn)`, `^dyn` /
     `defsig`, reserved in `TypeAliases`).
   - Add a first-class polymorphic `Result` type mirroring `Option` 1:1:
     - `TypeNode::Result(TypeId, TypeId)` (8 bytes, preserving
       `size_of::<TypeNode>() <= 16` at `src/types.rs:513`).
     - `BoundaryType::Result(Box<BoundaryType>, Box<BoundaryType>)` (displayed
       as `(result T E)`, preserving nominal enum uniqueness across modules)
       and `CommandType::Result(Box<CommandType>, Box<CommandType>)`.
     - `Value::Result(Result<Box<Value>, Box<Value>>)` with stack-safe
       iterative drop via `DropDrain`, `ValueFolder::result_*`, and EDN
       serialization `(ok v)` / `(err e)` (distinct from `(variant ...)`).
     - Lowercase `(ok expr)` / `(err expr)` constructors and `PatNode::Ok(sub)` /
       `PatNode::Err(sub)` match patterns with exhaustiveness checking
       (avoiding collisions with existing user `(defdata Err ...)` and
       `(defdata Status Ok (Err text))` definitions in `specs/match.spec.klisp:1`,
       `src/effects_tests.rs:771`, `src/module_tests.rs:508,753`).
   - Define `DecodeError` as a built-in type alias for the closed structural
     record `{:path (list text) :expected text :found text}` so scripts can
     write `(defsig parse [dyn] -> (result User DecodeError))`.

3. **Symmetric `(decode TypeExpr expr)` and `(encode expr)` (`src/decode.rs`, `src/ir.rs`, `src/lower.rs`, `src/typer.rs`, `src/bytecode.rs`, `src/eval.rs`):**
   - `(decode TypeExpr expr)`:
     - `expr` must type-check as `dyn`; `TypeExpr` must resolve to a concrete
       monomorphic codec-supported type `T` (no unresolved type variables, no
       `fn`, no `pipe`, no open records).
     - Pure (`EffectRowId::PURE`), typed as `(result T DecodeError)`.
     - Emits `DynSchema` into `Program::dyn_schemas` and `Op::Decode(idx)`.
   - `(encode expr)`:
     - `expr` must type-check to a concrete monomorphic codec-supported type `T`.
     - Pure (`EffectRowId::PURE`), typed as `dyn`.
     - Emits `DynSchema` into `Program::dyn_schemas` and `Op::Encode(idx)`.
   - Shared iterative codec semantics (`src/decode.rs`):
     - `int`: `DynVal::Int(i)` <-> `Value::Int(i)` (decode rejects `Float`,
       never truncates).
     - `float`: `DynVal::Float(f)` <-> `Value::Float(f)` (decode also widens
       `DynVal::Int(i)` to `f64`).
     - `bool`: `DynVal::Bool(b)` <-> `Value::Bool(b)`.
     - `text`: `DynVal::Text(s)` <-> `Value::Text(s)`.
     - `unit`: `DynVal::Null` <-> `Value::Unit`.
     - `dyn`: identity.
     - `(option T)`: `DynVal::Null` <-> `Value::Nil`; non-null <-> `Value::Some`.
     - `(list T)`: `DynVal::Array` <-> `Value::List` (path segment `"[i]"`).
     - `(tuple T1 .. Tn)`: fixed-length `DynVal::Array` <-> `Value::Tuple`
       (path segment `"[i]"`).
     - Closed record `{:k1 T1 ...}`: `DynVal::Object` <-> `Value::Record`.
       On decode, **ignores extra keys** by default; missing key on `(option _)`
       decodes as `Value::Nil`; missing non-optional key returns
       `(err {:path [..., k] :expected "..." :found "missing"})`.
     - `(map text V)`: `DynVal::Object` <-> `Value::Map` (other map key types
       and `set` rejected at compile time in v1).
     - `defdata` `Enum`: unit variant `Tag` <-> `DynVal::Text("Tag")`;
       payload variant `Tag(P)` <-> `DynVal::Object { "tag": "Tag", "value": <P> }`.
     - Host `Opaque(name)`: invokes the dialect's registered `HostDynCodec`
       for `name` (`decode(&DynVal) -> Result<Vec<u8>, String>` on `decode`,
       `encode(&[u8]) -> Result<DynVal, String>` on `encode`). If the dialect
       has no codec for `name`, `(decode ...)` / `(encode ...)` fails at
       **compile time** with a diagnostic.
     - All decoded/encoded allocations charge the VM memory budget (`Limits`);
       decode failures return `(err {:path [...] :expected ... :found ...})`
       without raising a body error (encode codec errors raise `CallError::Body`).

4. **Host opaque dyn codecs and artifacts (`src/lib.rs`, `src/artifact.rs`, `src/edn_codec.rs`, `src/stored_text.rs`):**
   - Add `pub trait HostDynCodec: Send + Sync` (`decode(&self, value: &DynVal) -> Result<Vec<u8>, String>` and `encode(&self, bytes: &[u8]) -> Result<DynVal, String>`) and `Dialect::opaque_dyn_codec` / `Dialect::opaque_dyn_codec_arc`.
   - Validate that the named opaque type is registered on the dialect.
   - Artifacts serialize `:dyn_schemas` and `:opaque_codecs` (opaque type names
     required by `Op::Decode`/`Op::Encode`). `CompiledFn::from_artifact_text_with_dialect*`
     rebinds the dialect's opaque dyn codecs and returns `ArtifactError` if any
     required codec is missing.
   - EDN codec (`src/edn_codec.rs`, `src/stored_text.rs`): serialize
     `Value::Dyn` as `#klisp/dyn "<json-string>"` and `Value::Result` as
     `(ok v)` / `(err e)` under `SourceLimits`.

5. **C API and C++ wrappers (`klisp-capi`):**
   Keep `KLISP_ABI_VERSION = 16` (unreleased `0.16` cycle, additive symbols):
   - `KLISP_TYPE_KIND_DYN = 19`, `KLISP_TYPE_KIND_RESULT = 20`.
   - `KLISP_VALUE_KIND_DYN = 17`, `KLISP_VALUE_KIND_RESULT = 18`.
   - Types: `klisp_type_new_dyn`, `klisp_type_new_result(ok, err, ...)`,
     `klisp_type_get_result_ok`, `klisp_type_get_result_err`.
   - Values: `klisp_value_new_dyn_from_json`, `klisp_value_new_dyn_from_json_with`,
     `klisp_value_dyn_to_json`, `klisp_value_new_ok`, `klisp_value_new_err`,
     `klisp_value_get_is_ok`, `klisp_value_get_result_payload`.
   - Opaque codec: `klisp_dialect_builder_add_opaque_dyn_codec(builder, type_name, type_name_len, decode_cb, encode_cb, user_data, free_user_data, out_error)`
     with opaque `klisp_dyn_decode_result` (`set_bytes` / `set_error`) and
     `klisp_dyn_encode_result` (`set_dyn` / `set_error`).
   - Matching C++ wrappers in `klisp-capi/include/klisp.hpp`.

**Rejected alternatives:**

- *Lower `TypeNode::Result(T, E)` to `BoundaryType::Enum { name: "Result", ... }`:*
  Lost because `BoundaryType::Enum` assumes `name` uniquely identifies variant
  payloads (`Display` prints only `Result`), breaking nominal enum uniqueness
  when two functions return `(result int DecodeError)` and `(result text DecodeError)`.
- *Reserve capitalized `Ok` / `Err` as global constructors:* Lost because
  existing tests and specs define `(defdata Err ...)` and `(defdata Status Ok (Err text))`.
- *Decode-only without `(encode expr)` or `dyn/*` navigation:* Lost because
  database/API hosts also need to return `jsonb` (`dyn`) after transforming
  records and branch on dynamic discriminator keys (`"version"`) before decoding.
- *Raise `fail` effect from `(decode T expr)` instead of returning `Result`:*
  Lost per user decision: returning `(result T DecodeError)` keeps `decode`
  pure and explicit at call sites.
- *Add `serde_json` dependency:* Lost because `serde_json`'s recursive parser
  risks blowing `klisp`'s 64 KiB stack guarantee and failing `callgraph-gate.sh`.

## Consequences

- `ValueFolder` gains `dyn_val`, `result_ok`, and `result_err` methods
  (breaking exhaustive external `ValueFolder` implementations).
- `TypeArena::new()` pre-populates 8 base scalar nodes (`TypeId::DYN = 7`),
  updating `type_arena_tests` node count constants by +1.
- `KLISP_ABI_VERSION` stays `16`; `scripts/callgraph-indirect.txt` and
  `scripts/callgraph-baseline.txt` update for new C entry points and iterative
  `DynVal` drop glue (`drop-glue` class).

## Measurement plan

- **G1 `DynVal`, JSON codec, EDN, `dyn/*`, and stack safety:** `cargo test`
  verifies RFC 8259 JSON round-trips, `SourceLimits` rejections, NaN/Inf
  rejection, `#klisp/dyn` and `(ok ...)`/`(err ...)` EDN/Journal/IoCache
  round-trips, `dyn/kind`/`dyn/get`/`dyn/at`, `heap_bytes` accounting, and
  deep `DynVal` drop/JSON parse on a 256 KiB thread.
- **G2 `(result T E)`, `(decode T expr)`, and `(encode expr)`:** `cargo test`
  and `klisp-spec` verify `(ok x)`/`(err e)` matching and exhaustiveness,
  decoding and encoding all supported types (`int`, `float` widening, `bool`,
  `text`, `unit`, `dyn`, `option`, `list`, `tuple`, closed records with
  extra-key ignore and missing-optional `nil`, `(map text V)`, `defdata` enums),
  structured `DecodeError` paths, and compile-time rejection of non-codec types.
- **G3 Host opaque dyn codecs and artifacts:** `cargo test` verifies
  `Dialect::opaque_dyn_codec` decoding and encoding `pg/uuid`-style opaque
  fields inside records, decode error propagation into `(err DecodeError)`,
  artifact round-trips via `from_artifact_text_with_dialect`, and
  `ArtifactError` when a required codec is missing on reload.
- **G4 C API and C++ parity:** `cargo test --manifest-path klisp-capi/Cargo.toml`
  and C++ `ctest` verify `dyn` and `result` type/value/JSON/opaque-codec APIs,
  `tests/header.rs`, and `klisp.hpp` wrappers.
- **G5 Full gates:** `scripts/gates.sh` passes (`fmt`, `clippy` all/none/`capi`,
  `test-all`, `test-none`, `callgraph`, `klisp-spec`).

## Tasks

- [x] T1 Add `src/dyn_val.rs` (`DynVal`, iterative Drop/PartialEq/`heap_bytes`, iterative RFC 8259 JSON parser/serializer under `SourceLimits`), `Value::Dyn(Arc<DynVal>)`, `Value::Result(Result<Box<Value>, Box<Value>>)`, `ValueFolder` hooks, `#klisp/dyn` and `(ok ...)`/`(err ...)` EDN/Journal/IoCache codecs, and unit + 256 KiB stack-safety tests
- [ ] T2 Add `dyn` (`TypeId::DYN`, `TypeNode::Dyn`, `BoundaryType::Dyn`, `^dyn`), first-class polymorphic `(result T E)` (`TypeNode::Result`, `BoundaryType::Result`, `CommandType::Result`, `(ok x)` / `(err e)` constructors, `PatNode::Ok`/`Err` patterns with exhaustiveness), `DecodeError` alias, and `dyn/kind`, `dyn/get`, `dyn/at` builtins across `src/types.rs`, `src/signature.rs`, `src/io.rs`, `src/ir.rs`, `src/lower.rs`, `src/typer.rs`, `src/builtins.rs`, and `src/eval.rs`, with unit tests (after: T1)
- [ ] T3 Add `(decode TypeExpr expr)` and `(encode expr)` lowering, typechecking, `DynSchema` / `Op::Decode` / `Op::Encode`, iterative VM codec (`src/decode.rs`), `HostDynCodec` / `Dialect::opaque_dyn_codec`, and artifact `:dyn_schemas` / `:opaque_codecs` serialization + dialect reload checks, with unit + `klisp-spec` tests (after: T2)
- [ ] T4 Expose `KLISP_TYPE_KIND_DYN`, `KLISP_TYPE_KIND_RESULT`, `KLISP_VALUE_KIND_DYN`, `KLISP_VALUE_KIND_RESULT`, `dyn` JSON and `result` C APIs, `klisp_dialect_builder_add_opaque_dyn_codec`, regenerated `klisp.h`, and `klisp.hpp` wrappers, with Rust FFI and C++ tests (after: T3)
- [ ] G1 `DynVal`, JSON codec, EDN, `dyn/*`, and stack safety: `cargo test` passes JSON/EDN round-trips, `dyn/*`, `SourceLimits` rejections, and 256 KiB deep drop/parse (after: T2)
- [ ] G2 `(result T E)`, `(decode T expr)`, and `(encode expr)`: `cargo test` and `klisp-spec` pass all codec targets, extra-key/optional/number rules, `Result` exhaustiveness, and structured error paths (after: T3)
- [ ] G3 Opaque dyn codecs and artifacts: `cargo test` passes host opaque decode/encode, artifact round-trips, and missing-codec reload rejection (after: T3)
- [ ] G4 C API and C++ parity: `cargo test --manifest-path klisp-capi/Cargo.toml` and C++ `ctest` pass `dyn`, `result`, JSON, and opaque-codec APIs (after: T4)
- [ ] G5 Full gates: `scripts/gates.sh` passes with updated callgraph baselines (after: T4)
