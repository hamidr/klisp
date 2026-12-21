---
id: ADR-055
title: First-class dyn values, typed (decode T expr), and opaque dyn decoders
status: proposed
date: 2026-12-21
status_date: 2026-12-21
summary: Add JSON-like dyn type, iterative (decode T expr) returning Result, opaque dyn decoders, and klisp-capi bindings
depends_on: [ADR-021, ADR-032, ADR-047, ADR-050, ADR-052, ADR-053]
supersedes: []
superseded_by: []
---

# ADR-055: First-class `dyn` values, typed `(decode T expr)`, and opaque dyn decoders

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
webhook bodies, config blobs) into `klisp` scripts. Today:

- `Value` has no dynamic JSON-like tree type (`Null`, `Bool`, `Int`, `Float`,
  `Text`, `Array`, `Object`). Passing JSON as `text` forces scripts to parse
  strings manually without a JSON parser, while `CommandType::Any` is a
  command-parameter wildcard rather than a value type and cannot distinguish
  `null` from `option`, or JSON objects from closed records vs. maps.
- Scripts cannot decode a dynamic payload into a static `klisp` record, list,
  tuple, map, enum, or host opaque type (`pg/uuid`, `pg/numeric`) with
  structured field-path error reporting.

## Objective

Add a built-in immutable `dyn` value/type (`Value::Dyn(Arc<DynVal>)`,
`TypeNode::Dyn`, `BoundaryType::Dyn`, `^dyn`), a zero-dependency iterative
RFC 8259 JSON codec under `SourceLimits`, a compiler-elaborated pure
`(decode TypeExpr expr)` form returning a built-in polymorphic
`(result T DecodeError)` (`(ok T)` | `(err {:path (list text) :expected text :found text})`),
host-registered `opaque_dyn_decoder` hooks on `Dialect` for decoding host
opaque fields, `#klisp/dyn` EDN / artifact codecs, and `klisp-capi` bindings
(`KLISP_ABI_VERSION = 16`). All tree traversals (JSON parse/render, drop,
`ValueFolder`, and `decode`) run iteratively for 64 KiB stack safety.

## Decision

1. **`DynVal` and `Value::Dyn` (`src/dyn_val.rs`, `src/value.rs`):**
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
   - `dyn` is NOT a `KeyType` or `Ord` type in v1 (avoids arbitrary cross-type
     ordering of dynamic trees).

2. **Type system and built-in `(result T E)` / `DecodeError` (`src/types.rs`, `src/signature.rs`, `src/ir.rs`, `src/lower.rs`, `src/typer.rs`):**
   - Add `dyn` as a built-in type (`TypeId::DYN = 7`, `TypeNode::Dyn`,
     `BoundaryType::Dyn`, `CommandType::Scalar(BoundaryType::Dyn)`, `^dyn` /
     `defsig`, reserved in `TypeAliases`).
   - Add a built-in polymorphic type constructor `TypeNode::Result(TypeId, TypeId)`
     (8 bytes, preserving `size_of::<TypeNode>() <= 16` at `src/types.rs:513`)
     with `(result T E)` type syntax, lowercase `(ok expr)` / `(err expr)`
     constructors, and `PatNode::Ok(sub)` / `PatNode::Err(sub)` match patterns
     with exhaustiveness checking (mirroring `(option T)` / `(some x)` / `nil`).
     Using lowercase `ok` / `err` instead of reserving capitalized `Ok` / `Err`
     avoids colliding with existing user `(defdata Err ...)` and
     `(defdata Status Ok (Err text))` definitions (`specs/match.spec.klisp:1`,
     `src/effects_tests.rs:771`, `src/module_tests.rs:508,753`).
   - At the Rust/C boundary, `TypeNode::Result(T, E)` lowers to
     `BoundaryType::Enum { name: "Result", variants: { "Ok": Some(T), "Err": Some(E) } }`
     and runtime values use `Value::Variant { enum_name: "Result", tag: "Ok" | "Err", payload: Some(...) }`,
     reusing existing `KLISP_TYPE_KIND_ENUM` / `KLISP_VALUE_KIND_VARIANT` with
     zero new C result-handle types.
   - Define `DecodeError` as a built-in type alias for the closed structural
     record `{:path (list text) :expected text :found text}` so scripts can
     write `(defsig parse [dyn] -> (result User DecodeError))`.

3. **Compiler-elaborated `(decode TypeExpr expr)` (`src/ir.rs`, `src/lower.rs`, `src/typer.rs`, `src/bytecode.rs`, `src/eval.rs`):**
   - Add special form `(decode TypeExpr expr)`:
     - `expr` must type-check as `dyn`.
     - `TypeExpr` must resolve to a concrete monomorphic decodable type `T` (no
       unresolved type variables, no `fn`, no `pipe`, no open records).
     - Expression is **pure** (`EffectRowId::PURE`) and has type
       `(result T DecodeError)`.
   - Compiler emits a `DecodeSchema` into `Program::decode_schemas` and a
     `Op::Decode(schema_idx)` instruction.
   - Iterative VM decoder semantics (`src/decode.rs`):
     - `int`: accepts `DynVal::Int(i)` (rejects `Float`, never truncates).
     - `float`: accepts `DynVal::Float(f)` and widens `DynVal::Int(i)` to `f64`.
     - `bool`: accepts `DynVal::Bool(b)`.
     - `text`: accepts `DynVal::Text(s)`.
     - `unit`: accepts `DynVal::Null`.
     - `dyn`: accepts any `DynVal` unchanged.
     - `(option T)`: `DynVal::Null` -> `Value::Nil`; otherwise decodes `T` and
       wraps in `Value::Some`.
     - `(list T)`: accepts `DynVal::Array`, decoding each element with path
       segment `"[i]"`.
     - `(tuple T1 .. Tn)`: accepts `DynVal::Array` of exact length `n`,
       decoding element `i` with path segment `"[i]"`.
     - Closed record `{:k1 T1 ...}`: accepts `DynVal::Object`. **Ignores extra
       keys** by default. For each required field `k`: if missing and `Ti` is
       `(option _)`, decodes as `Value::Nil`; if missing and non-optional,
       returns `(err {:path [..., k] :expected "..." :found "missing"})`;
       otherwise decodes `obj[k]` with path segment `k`.
     - `(map text V)`: accepts `DynVal::Object`, decoding each value with path
       segment `k`. (Other map key types and `set` are rejected at compile time
       in v1 unless requested.)
     - `defdata` `Enum`: unit variant `Tag` accepts `DynVal::Text("Tag")`;
       payload variant `Tag(P)` accepts `DynVal::Object` with `"tag": "Tag"`
       and `"value": <P>` (decoded with path segment `"value"`).
     - Host `Opaque(name)`: invokes the dialect's registered
       `opaque_dyn_decoder` for `name`, wraps returned bytes into
       `Value::opaque(name, bytes)`, and charges VM memory budget. If the
       dialect has no decoder for `name`, `(decode T expr)` fails at **compile
       time** with a diagnostic.
     - Every allocated decoded value charges the VM memory budget (`Limits`),
       and decode failures return `(err {:path [...] :expected ... :found ...})`
       without raising a body error.

4. **Host opaque dyn decoders (`src/lib.rs`, `src/artifact.rs`):**
   - Add `pub trait HostDynDecoder: Send + Sync` (blanket impl for
     `Fn(&DynVal) -> Result<Vec<u8>, String> + Send + Sync`) and
     `Dialect::opaque_dyn_decoder` / `Dialect::opaque_dyn_decoder_arc`.
   - Validate that the named opaque type is registered on the dialect.
   - Artifacts serialize `:decode_schemas` and `:opaque_decoders` (opaque type
     names required by `Op::Decode`). `CompiledFn::from_artifact_text_with_dialect*`
     rebinds the dialect's opaque dyn decoders and returns `ArtifactError` if
     any required decoder is missing.
   - EDN codec (`src/edn_codec.rs`, `src/stored_text.rs`): serialize
     `Value::Dyn` as `#klisp/dyn "<json-string>"` under `SourceLimits` (so
     `Journal`, `IoCache`, and bytecode constants round-trip cleanly).

5. **C API and C++ wrappers (`klisp-capi`):**
   Keep `KLISP_ABI_VERSION = 16` (unreleased `0.16` cycle, additive symbols):
   - `KLISP_TYPE_KIND_DYN = 19`, `KLISP_VALUE_KIND_DYN = 17`.
   - `klisp_type_new_dyn(out_type, out_error)`.
   - `klisp_value_new_dyn_from_json(json, json_len, out_value, out_error)` and
     `klisp_value_new_dyn_from_json_with(json, json_len, max_bytes, max_nesting, out_value, out_error)`.
   - `klisp_value_dyn_to_json(value, out_text, out_error)`.
   - `klisp_dialect_builder_add_opaque_dyn_decoder(builder, type_name, type_name_len, callback, user_data, free_user_data, out_error)` with opaque `klisp_dyn_decode_result` (`set_bytes` / `set_error`) and borrowed `const klisp_value *dyn_val` (safe to read via `klisp_value_dyn_to_json` or `klisp_value_clone`).
   - Matching C++ wrappers in `klisp-capi/include/klisp.hpp` (`Type::dyn`,
     `Value::dyn_from_json`, `Value::dyn_to_json`,
     `DialectBuilder::add_opaque_dyn_decoder`).

**Rejected alternatives:**

- *Lift `CommandType::Any` into `BoundaryType::Any` instead of a dedicated `dyn` type:*
  Lost because `Value` conflates `Null` with `Option::None` and splits objects
  across `Record` vs. `Map`, making JSON/JSONB interop ambiguous.
- *Reserve capitalized `Ok` / `Err` as global constructors and reuse monomorphic `PatNode::Variant`:*
  Lost because `PatNode::Variant` (`src/typer.rs:4092`) requires a monomorphic
  `EnumDef` and cannot match polymorphic `(result T E)` across different `T`s,
  and reserving `Ok` / `Err` would break existing user `(defdata Err ...)` and
  `(defdata Status Ok (Err text))` definitions (`specs/match.spec.klisp:1`,
  `src/effects_tests.rs:771`, `src/module_tests.rs:508`).
- *Raise the `fail` effect from `(decode T expr)` instead of returning `Result`:*
  Lost per user decision: returning `(ok T)` | `(err DecodeError)` keeps
  `decode` pure and explicit at call sites without polluting effect rows.
- *Reject extra keys in closed records by default:* Lost because real JSONB
  and API payloads evolve by adding fields; ignoring extra keys preserves
  forward compatibility.
- *Add `serde_json` dependency:* Lost because `serde_json`'s recursive parser
  risks blowing `klisp`'s 64 KiB stack guarantee and failing `callgraph-gate.sh`,
  while an iterative RFC 8259 parser under `SourceLimits` keeps zero extra deps.
- *Reject host opaque types in `decode` in v1:* Lost per user decision:
  host-registered `opaque_dyn_decoder` hooks let database hosts decode records
  containing `pg/uuid` or `pg/numeric` fields in a single `(decode ...)` form.

## Consequences

- `ValueFolder` gains `dyn_val(&mut self, value: &DynVal)` (breaking exhaustive
  external `ValueFolder` implementations).
- `TypeArena::new()` pre-populates 8 base scalar nodes (`TypeId::DYN = 7`),
  updating `type_arena_tests` node count constants by +1.
- `KLISP_ABI_VERSION` stays `16`; `scripts/callgraph-indirect.txt` and
  `scripts/callgraph-baseline.txt` update for new C entry points and iterative
  `DynVal` drop glue (`drop-glue` class).

## Measurement plan

- **G1 `DynVal`, JSON codec, EDN, and stack safety:** `cargo test` verifies
  RFC 8259 JSON round-trips, `SourceLimits` byte/nesting rejections, NaN/Inf
  rejection, `#klisp/dyn` EDN/Journal/IoCache round-trips, `heap_bytes`
  accounting, and deep `DynVal` drop/JSON parse on a 256 KiB thread.
- **G2 `(decode T expr)`, `Result`, and `DecodeError`:** `cargo test` and
  `klisp-spec` verify decoding all supported types (`int`, `float` widening,
  `bool`, `text`, `unit`, `dyn`, `option`, `list`, `tuple`, closed records with
  extra-key ignore and missing-optional `nil`, `(map text V)`, `defdata` enums),
  structured `DecodeError` paths on failure, and compile-time rejection of
  non-decodable types (`fn`, `pipe`, open records, unregistered opaque types).
- **G3 Host opaque dyn decoders and artifacts:** `cargo test` verifies
  `Dialect::opaque_dyn_decoder` decoding `pg/uuid`-style opaque fields inside
  records, decoder error propagation into `(Err DecodeError)`, artifact
  round-trips via `from_artifact_text_with_dialect`, and `ArtifactError` when a
  required decoder is missing on reload.
- **G4 C API and C++ parity:** `cargo test --manifest-path klisp-capi/Cargo.toml`
  and C++ `ctest` verify `klisp_type_new_dyn`, `klisp_value_new_dyn_from_json*`,
  `klisp_value_dyn_to_json`, `klisp_dialect_builder_add_opaque_dyn_decoder`,
  `tests/header.rs`, and `klisp.hpp` wrappers.
- **G5 Full gates:** `scripts/gates.sh` passes (`fmt`, `clippy` all/none/`capi`,
  `test-all`, `test-none`, `callgraph`, `klisp-spec`).

## Tasks

- [ ] T1 Add `src/dyn_val.rs` (`DynVal`, iterative Drop/PartialEq/`heap_bytes`, iterative RFC 8259 JSON parser/serializer under `SourceLimits`), `Value::Dyn(Arc<DynVal>)`, `ValueFolder::dyn_val`, `#klisp/dyn` EDN/Journal/IoCache codec, and unit + 256 KiB stack-safety tests
- [ ] T2 Add `dyn` (`TypeId::DYN`, `TypeNode::Dyn`, `BoundaryType::Dyn`, `^dyn`), built-in polymorphic `TypeNode::Result(TypeId, TypeId)` (`(result T E)`, `(ok x)` / `(err e)` constructors and `PatNode::Ok`/`Err` patterns lowering to `BoundaryType::Enum("Result")` / `Value::Variant`), and `DecodeError` type alias across `src/types.rs`, `src/signature.rs`, `src/ir.rs`, `src/lower.rs`, and `src/typer.rs`, with unit tests (after: T1)
- [ ] T3 Add `(decode TypeExpr expr)` lowering, typechecking, `DecodeSchema` / `Op::Decode`, iterative VM decoder (`src/decode.rs`), `HostDynDecoder` / `Dialect::opaque_dyn_decoder`, and artifact `:decode_schemas` / `:opaque_decoders` serialization + dialect reload checks, with unit + `klisp-spec` tests (after: T2)
- [ ] T4 Expose `KLISP_TYPE_KIND_DYN`, `KLISP_VALUE_KIND_DYN`, `klisp_type_new_dyn`, `klisp_value_new_dyn_from_json*`, `klisp_value_dyn_to_json`, `klisp_dialect_builder_add_opaque_dyn_decoder`, regenerated `klisp.h`, and `klisp.hpp` wrappers, with Rust FFI and C++ tests (after: T3)
- [ ] G1 `DynVal`, JSON codec, EDN, and stack safety: `cargo test` passes JSON/EDN round-trips, `SourceLimits` rejections, and 256 KiB deep drop/parse (after: T1)
- [ ] G2 `(decode T expr)`, `Result`, and `DecodeError`: `cargo test` and `klisp-spec` pass all supported decode targets, extra-key/optional/number rules, and structured error paths (after: T3)
- [ ] G3 Opaque dyn decoders and artifacts: `cargo test` passes host opaque field decoding, artifact round-trips, and missing-decoder reload rejection (after: T3)
- [ ] G4 C API and C++ parity: `cargo test --manifest-path klisp-capi/Cargo.toml` and C++ `ctest` pass `dyn` value/type/JSON/opaque-decoder APIs (after: T4)
- [ ] G5 Full gates: `scripts/gates.sh` passes with updated callgraph baselines (after: T4)
