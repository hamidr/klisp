---
id: ADR-051
title: File-scoped opaque deftype and defdata via optional #{:opaque :key :ord} tag set
status: proposed
date: 2026-12-19
status_date: 2026-12-20
summary: Add optional #{:opaque :key :ord} tag set to deftype and defdata for file-scoped opaque types and keyed/ordered ADTs
depends_on: [ADR-032, ADR-039, ADR-047, ADR-048, ADR-050]
supersedes: []
superseded_by: []
---

# ADR-051: File-scoped opaque deftype and defdata via optional `#{:opaque :key :ord}` tag set

## Context

`ADR-050-host-bytes-backed-opaque-types` implemented Phase 1 of
`PRD-004-opaque-types`: host-registered bytes-backed opaque types
(`Dialect::opaque_type`, `Value::Opaque`, `TypeNode::Opaque`,
`BoundaryType::Opaque`). Script authors currently have two user-defined type
forms:

- `(deftype Name Type)` (`src/syntax.rs`, `src/ir.rs:317`): a transparent
  structural alias with no nominal distinction.
- `(defdata Name Variant...)` (`src/syntax.rs:910`, `src/ir.rs:323`): a nominal
  tagged union whose constructors (`Name/Variant`) and `match` patterns are
  always public to every file in the compilation unit, and which supports `=`
  but not `Key` (`map`/`set` keys) or `Ord` (`<`/`>`).

`SyntaxKind::Set` (`src/syntax.rs:438`) and `SyntaxKind::Key`
(`src/syntax.rs:426`) already parse keyword sets like `#{:opaque :key :ord}`
with zero reader changes. `include` and `declare_module`
(`src/module.rs:304,357`) already record `source_name: String` on each
`RawForm` and `source: String` on each `TypeDefEntry` (`src/ir.rs:321,328`).
(`Dialect::prelude`, `src/lib.rs:508`, contains only `defsyntax` macro
definitions.) `recompile_artifact_with` (`src/artifact.rs:2090`) recompiles
`:expanded` as a single flattened text string without per-file `source_name`
tags.

## Demand

`PRD-004-opaque-types` (accepted, Phase 2) requires script authors to define
validated nominal types (both single-type newtypes such as `Email` / `Score`
and multi-variant ADTs such as `PaymentState`) whose representation is private
to the defining file so callers in other files cannot forge or unwrap them:

- Today, a library file defining `(defdata Email (Email text))` cannot prevent
  calling scripts from writing `(Email/Email "not-an-email")` or unwrapping it
  with `match`, nor can it opt `Email` or `Score` into `map`/`set` keys or
  `<`/`>` comparisons.
- Left unmet, `PRD-004` stays at `1/2` phases and script libraries have no way
  to enforce invariants across `include` or `declare_module`.

## Objective

An included file or root declaration can attach an optional keyword tag set
`#{:opaque :key :ord}` to `deftype` (for zero-repetition single-type opaque
newtypes) and `defdata` (for public or opaque tagged unions), so that:

- `(deftype Name #{:opaque ...} Type)` constructs with `(Name expr)` and
  unwraps with `(match v [(Name x) ...])` inside its defining `source_name`,
  and rejects both at compile time in any other `source_name`.
- `(defdata Name #{:opaque ...} Variant...)` restricts `Name/Variant`
  construction and `match` to its defining `source_name`, while any `defdata`
  (public or opaque) can opt into `:key` and `:ord`.
- Hosts inspecting `Signature` / `klisp_signature` see a trusted nominal
  boundary type, and artifacts round-trip and recompile cleanly.

Meeting this satisfies the Demand without adding a new top-level keyword and
completes `PRD-004-opaque-types` (`2/2`).

## Decision

1. **Optional keyword tag set on `deftype` and `defdata`.** Reuse existing
   `SyntaxKind::Set` of `SyntaxKind::Key` (`#{:opaque :key :ord}`) as an
   optional modifier between `Name` and the body:
   - `(deftype Name Type)`: unchanged transparent structural alias.
   - `(deftype Name #{:opaque ...} Type)`: file-scoped opaque newtype. An empty
     set `#{}` or a `deftype` tag set missing `:opaque` is rejected at compile
     time (transparent aliases inherit their underlying type directly). Unknown
     tags, duplicate tags, non-keyword elements, recursive/mutually recursive
     opaque `deftype` in v1, and collisions with built-ins, host opaques,
     `deftype`, or `defdata` are rejected.
   - `(defdata Name Variant...)`: unchanged public tagged union (`=` only).
   - `(defdata Name #{...} Variant...)`: accepts any non-empty subset of
     `#{:opaque :key :ord}`. Unambiguous because variants are symbols or lists,
     never sets.
2. **File-scoped visibility (`source_name`).** Extend `TypeDefEntry` in
   `src/ir.rs`:
   - `TypeDefEntry::ScriptOpaque { underlying: HintId, key: bool, ord: bool,
     pos: Pos, source: String }` for `(deftype Name #{:opaque ...} Type)`.
     Inside `entry.source`, `(Name expr)` constructs and `(Name pat)` matches
     with zero name repetition; outside `entry.source`, both fail at compile
     time naming `Name` and its defining file.
   - `TypeDefEntry::Enum` gains `opaque: bool, key: bool, ord: bool` (alongside
     its existing `source: String`). When `opaque` is true, `Name/Variant`
     constructors and patterns are allowed only inside `entry.source` and fail
     at compile time elsewhere.
   Custom domain operations are regular `defn` functions in the defining file.
3. **Type system, capabilities, and runtime representation.**
   - Opaque `deftype` uses nominal `TypeNode::Opaque(NameId)` (`src/types.rs`)
     and runtime single-payload `Value::Variant` (`enum_name = Name`, `tag =
     Name`, `payload = Some(inner)`), reusing `Op::MakeVariant`, `match`
     bytecode, stack-safe `DropDrain` (ADR-032), `ValueFolder` (ADR-047),
     `heap_bytes`, and `Journal`/`IoCache` EDN serialization with zero new VM
     opcodes. Wrapping a non-boundary type (function, `pipe`) is allowed inside
     modules (without `:key`/`:ord`), keeping exposing functions module-private.
   - Opting into `:key` requires the underlying type (for opaque `deftype`) or
     every variant payload (for `defdata`) to be a valid non-recursive `Key`
     type, checked at compile time. Opting into `:ord` requires every
     wrapped/payload type to satisfy `Want::Ord`, checked at compile time.
     Extend `Key` with `Key::Variant { enum_name, tag, ordinal, payload:
     Option<Box<Key>> }` where `ordinal: u32` records the variant's declaration
     order (`0` for opaque `deftype`; declaration index for `defdata`, so
     `(defdata Priority #{:key :ord} Low Medium High)` orders `Low < Medium <
     High`). Forward `Value::compare` on matching `enum_name` by declaration
     `ordinal` then payload when `Want::Ord` holds. Implement `Drop`, `Clone`,
     `PartialEq`, and `Ord` iteratively (explicit stacks / `DropDrain`) on both
     `Key` and `KeyType` so `scripts/callgraph-gate.sh` (ADR-032) gains zero
     new recursive drop-glue or comparison cycles.
4. **Trusted nominal host boundary.**
   - Opaque `deftype` exposes a separate `BoundaryType::ScriptOpaque { name:
     String, inner: Box<BoundaryType> }` (and `KeyType::ScriptOpaque { name:
     String, inner: Box<KeyType> }`, plus `KLISP_TYPE_KIND_SCRIPT_OPAQUE` /
     `KLISP_KEY_KIND_SCRIPT_OPAQUE` in `klisp-capi`), leaving `ADR-050`'s
     `BoundaryType::Opaque(String)` and `KLISP_TYPE_KIND_OPAQUE` unchanged.
   - `defdata` (public or opaque) continues using `BoundaryType::Enum` /
     `Value::Variant` / `KLISP_TYPE_KIND_ENUM` (plus `KeyType::Enum` and
     `KLISP_KEY_KIND_ENUM` when `:key` is opted in).
   - In `klisp-capi`, add one general key-type triple --
     `klisp_type_new_map_with_key(const klisp_type *key, const klisp_type
     *value, ...)`, `klisp_type_new_set_with_key(const klisp_type *key, ...)`,
     and `klisp_type_get_key_type(const klisp_type *ty, klisp_type **out_key,
     ...)` -- covering every key type (`int`, `bool`, `text`, `Opaque`,
     `ScriptOpaque`, `Enum`) uniformly alongside existing `klisp_key_kind`
     functions.
   - Hosts are trusted to construct and read nominal `Value::Variant` wrappers
     at the boundary; `BoundaryType::matches_value` rejects raw unwrapped
     values and mismatched names.
5. **Artifacts and `:expanded` recompilation.** Serialize `ScriptOpaque` and
   keyed `Enum` boundary/key types in `:signature`, and emit the full
   `(deftype Name #{...} Type)` and `(defdata Name #{...} ...)` forms into
   flattened `:expanded`. `recompile_artifact_with` compiles `:expanded` as a
   single already-validated unit (matching how `:expanded` already drops symbol
   origin tags, `src/artifact.rs:2090`) while enforcing exact `Signature`
   equality.

### Rejected alternatives

- **New top-level `defopaque` keyword:** Adds a third `def*` type form and
  only covers single-payload wrappers, whereas optional `#{:opaque :key :ord}`
  on `deftype` and `defdata` adds zero keywords, eliminates `Email/Email`
  repetition on newtypes, and supports multi-variant opaque ADTs and
  keyed/ordered public enums.
- **Options map `{:opaque true :key true :ord true}` or trailing `:key :ord`
  flags:** More verbose (`true` boilerplate) or CLI-flag-like compared to
  Clojure's native keyword set `#{:opaque :key :ord}`.
- **Auto-inheriting `Key` and `Ord` from the underlying type:** Leaks `<`/`>`
  ordering on unordered IDs/tokens and couples callers to the private
  representation; explicit `:key`/`:ord` matches `ADR-050`.
- **Unifying script and host opaques into `BoundaryType::Opaque { name, inner:
  Option<Box<BoundaryType>> }`:** Breaks `ADR-050`'s `BoundaryType::Opaque(String)`
  and maps one `BoundaryType` variant to two distinct runtime `Value` shapes.
- **Emitting synthetic source-origin markers in `:expanded`:** Adds non-standard
  syntax and parser complexity to a post-compilation fallback path already
  guarded by `Signature` equality (`src/artifact.rs:2090`).
- **Alphabetical tag ordering for `defdata` `:ord`:** Orders `(defdata Priority
  #{:key :ord} Low Medium High)` as `High < Low < Medium`, surprising authors;
  declaration-order ordinals match source order naturally.
- **Per-kind C API map/set constructors (`*_script_opaque`, `*_enum`):**
  Multiplies C API surface for every new key kind; `klisp_type_new_map_with_key`
  / `klisp_type_new_set_with_key` / `klisp_type_get_key_type` handles all key
  types uniformly.
- **Full module `(export ...)` visibility system:** Out of scope for `PRD-004`
  when `RawForm::source_name` already provides a clean file boundary.

## Consequences

- File-scoped privacy relies on `source_name` provenance; definitions in the
  same file share access to that file's opaque constructors.
- Public `defdata` enums also gain opt-in `#{:key :ord}` for free, sharing the
  exact same `Key::Variant` and `Value::compare` path.
- `klisp-capi` adds `KLISP_TYPE_KIND_SCRIPT_OPAQUE`,
  `KLISP_KEY_KIND_SCRIPT_OPAQUE`, and `KLISP_KEY_KIND_ENUM` (or key-type
  inspection for keyed enums) within ABI 16 before `0.16.0` ships.

## Measurement plan

- **G1 File-scoped encapsulation:** Tests verify `(deftype Email #{:opaque
  :key} text)` and `(defdata PaymentState #{:opaque} ...)` construct and match
  inside their defining included file, pass through another file as opaque
  nominal types, and fail at compile time when another file attempts
  construction or `match`.
- **G2 Tag-set validation, `:key`/`:ord`, and non-boundary wrapping:** Tests
  verify empty `#{}` / unknown tags / `deftype` without `:opaque` / recursive
  opaque `deftype` or recursive `:key`/`:ord` `defdata` / invalid `:key` or
  `:ord` on non-key/non-ord payloads / name collisions all fail at compile
  time; valid `:key` (`map`/`set`) and declaration-order `:ord`
  (`<`/`<=`/`>`/`>=`) work for both opaque `deftype` and `defdata`; deep nested
  `Key`/`KeyType` drops and comparisons pass on a 256 KiB thread (ADR-032);
  wrapping a non-boundary type keeps exposing functions module-private.
- **G3 Trusted host boundary and C API:** Rust and `klisp-capi` tests verify
  `Signature` reports `ScriptOpaque` (name + inner `BoundaryType`) and keyed
  `Enum`, and `CompiledFn::call` accepts the nominal `Value::Variant` wrapper
  while rejecting raw underlying values or wrong names.
- **G4 Artifacts and `:expanded` recompilation:** Tests verify
  `to_artifact_text`, `from_artifact_text`, and `recompile_artifact_with`
  round-trip functions using opaque `deftype` and `defdata` cleanly.
- **G5 Full gates:** `scripts/gates.sh` passes, including `clippy` (all, none,
  `klisp-capi`), `test-all`, `test-none`, `callgraph`, and `klisp-spec`.
