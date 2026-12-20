---
id: ADR-051
title: File-scoped visibility and opaque types via ^:private, ^:opaque, ^:key, and ^:ord metadata
status: implementing
date: 2026-12-19
status_date: 2026-12-20
summary: Add stackable ^:private, ^:opaque, ^:key, and ^:ord metadata prefixes on defn, def, deftype, and defdata
depends_on: [ADR-032, ADR-039, ADR-047, ADR-048, ADR-050]
supersedes: []
superseded_by: []
---

# ADR-051: File-scoped visibility and opaque types via `^:private`, `^:opaque`, `^:key`, and `^:ord` metadata

## Context

`ADR-050-host-bytes-backed-opaque-types` implemented Phase 1 of
`PRD-004-opaque-types`: host-registered bytes-backed opaque types
(`Dialect::opaque_type`, `Value::Opaque`, `TypeNode::Opaque`,
`BoundaryType::Opaque`). Script authors currently have no file-level
accessibility controls across `defn`, `def`, `deftype`, and `defdata`:

- `defn` and `def` in included files are always visible to every file in the
  compilation unit, and every boundary-typed `defn` is exported on `Module`
  (`src/module.rs:328`) with no way to mark a boundary-typed helper private.
- `(deftype Name Type)` (`src/syntax.rs`, `src/ir.rs:317`) is a transparent
  structural alias with no nominal distinction or privacy.
- `(defdata Name Variant...)` (`src/syntax.rs:910`, `src/ir.rs:323`) is always
  public (both type name and `Name/Variant` constructors/`match`), and supports
  `=` but not `Key` (`map`/`set` keys) or `Ord` (`<`/`>`).

`clojure-reader` and `src/lower.rs:1058` already parse `^`-prefixed metadata
symbols (`SyntaxKind::Symbol` with `strip_prefix('^')`) with zero reader
changes. `include` and `declare_module` (`src/module.rs:304,357`) already
record `source_name: String` on each `RawForm` and `source: String` on each
`TypeDefEntry` (`src/ir.rs:321,328`). (`Dialect::prelude`, `src/lib.rs:508`,
contains only `defsyntax` macro definitions.) `recompile_artifact_with`
(`src/artifact.rs:2090`) recompiles `:expanded` as a single flattened text
string without per-file `source_name` tags.

## Demand

`PRD-004-opaque-types` (accepted, Phase 2) requires script authors to define
validated nominal types (both single-type newtypes such as `Email` / `Score`
and multi-variant ADTs such as `PaymentState`) whose representation is private
to the defining file, and a coherent accessibility model so privacy does not
feel ad-hoc:

- Today, a library file cannot hide helper `defn`/`def` bindings or internal
  `deftype`/`defdata` types from callers or `Module::get`, nor can it export a
  public type name (`Email`, `PaymentState`) while keeping its constructors and
  `match` private to the defining file.
- Left unmet, `PRD-004` stays at `1/2` phases and multi-file `klisp` libraries
  have no way to enforce invariants across `include` or `declare_module`.

## Objective

An included file or root declaration can attach stackable `^:<tag>` metadata
prefixes (`^:private`, `^:opaque`, `^:key`, `^:ord`) directly before the name
in `defn`, `def`, `deftype`, and `defdata`, so that:

- `^:private` on `defn`, `def`, `deftype`, or `defdata` hides the definition
  from other `source_name`s (and hides `defn` from `Module::get` /
  `Module::functions`).
- `(deftype ^:opaque Email text)` (with optional `^:key`, `^:ord`) defines a
  zero-repetition file-scoped opaque newtype: `(Email s)` and `(match e [(Email
  s) s])` work inside its defining `source_name` and fail at compile time
  outside. (An opaque multi-variant ADT can be built by wrapping a `^:private`
  `defdata` inside a `^:opaque` `deftype`.)
- Any `defdata` (public or `^:private`) can opt into `^:key` and `^:ord`.
- Hosts inspecting `Signature` / `klisp_signature` see a trusted nominal
  boundary type, and artifacts round-trip and recompile cleanly.

Meeting this satisfies the Demand with one uniform Clojure-native accessibility
mechanism and completes `PRD-004-opaque-types` (`2/2`).

## Decision

1. **Stackable `^:<tag>` metadata prefixes on `defn`, `def`, `deftype`, and
   `defdata`.** Parse zero or more leading `^:<tag>` symbols immediately before
   the definition name (using existing `SyntaxKind::Symbol` `^` handling,
   `src/lower.rs:1058`, with zero reader changes):
   - `(defn ^:private name [params...] body)` and `(def ^:private name expr)`:
     only `^:private` is valid.
   - `(deftype ^:private name Type)`: file-private transparent alias (hidden
     outside its `source_name`).
   - `(deftype ^:opaque name Type)` (plus optional `^:key`, `^:ord` in any
     order): file-scoped opaque newtype. Reject `^:private` combined with
     `^:opaque`, and reject `^:key` or `^:ord` on `deftype` without `^:opaque`.
     Reject recursive or mutually recursive opaque `deftype` in v1.
   - `(defdata ^:private ...)` / `(defdata ^:key ^:ord ...)`: `^:private`,
     `^:key`, and `^:ord` may be combined in any order. `^:opaque` is not valid
     on `defdata` (wrap a `^:private` `defdata` in `(deftype ^:opaque ...)` if
     an opaque multi-variant type is needed).
   - Reject unknown `^:<tag>` names, duplicate tags on the same form, misplaced
     non-tag `^` hints on definition names, and name collisions with built-ins,
     host opaques, `deftype`, or `defdata`.
2. **File-scoped visibility (`source_name`).**
   - For `defn` and `def` in `src/module.rs`: record `private: bool` alongside
     `source_name: String`. References from a form with a different
     `source_name` fail at compile time naming the private binding and its
     defining file; `^:private` `defn`s are also excluded from
     `Module::public_fns`.
   - For `TypeDefEntry` in `src/ir.rs`:
     - `TypeDefEntry::Alias` gains `private: bool` (alongside `source: String`);
       referencing a `^:private` alias from another `source_name` fails at
       compile time.
     - `TypeDefEntry::ScriptOpaque { underlying: HintId, key: bool, ord: bool,
       pos: Pos, source: String }` for `(deftype ^:opaque ...)`. Inside
       `entry.source`, `(Name expr)` constructs and `(Name pat)` matches with
       zero name repetition; outside `entry.source`, both fail at compile time
       naming `Name` and its defining file.
     - `TypeDefEntry::Enum` gains `private: bool, key: bool, ord: bool`
       (alongside `source: String`). When `private` is true, neither the type
       name nor `Name/Variant` constructors/patterns are usable outside
       `entry.source`.
   Custom domain operations are regular `defn` functions in the defining file.
3. **Type system, capabilities, and runtime representation.**
   - Opaque `deftype` uses nominal `TypeNode::Opaque(NameId)` (`src/types.rs`)
     and runtime single-payload `Value::Variant` (`enum_name = Name`, `tag =
     Name`, `payload = Some(inner)`), reusing `Op::MakeVariant`, `match`
     bytecode, stack-safe `DropDrain` (ADR-032), `ValueFolder` (ADR-047),
     `heap_bytes`, and `Journal`/`IoCache` EDN serialization with zero new VM
     opcodes. Wrapping a non-boundary type (function, `pipe`) is allowed inside
     modules (without `^:key`/`^:ord`), keeping exposing functions
     module-private.
   - Opting into `^:key` requires the underlying type (for opaque `deftype`) or
     every variant payload (for `defdata`) to be a valid non-recursive `Key`
     type, checked at compile time. Opting into `^:ord` requires every
     wrapped/payload type to satisfy `Want::Ord`, checked at compile time.
     Extend `Key` with `Key::Variant { enum_name, tag, ordinal, payload:
     Option<Box<Key>> }` where `ordinal: u32` records the variant's declaration
     order (`0` for opaque `deftype`; declaration index for `defdata`, so
     `(defdata ^:key ^:ord Priority Low Medium High)` orders `Low < Medium <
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
   - `defdata` continues using `BoundaryType::Enum` / `Value::Variant` /
     `KLISP_TYPE_KIND_ENUM` (plus `KeyType::Enum` and `KLISP_KEY_KIND_ENUM`
     when `^:key` is opted in).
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
   keyed `Enum` boundary/key types in `:signature`, and emit the metadata
   prefixes (`^:opaque`, `^:key`, `^:ord`) on `deftype` and `defdata` into
   flattened `:expanded`. `recompile_artifact_with` compiles `:expanded` as a
   single already-validated unit (matching how `:expanded` already drops symbol
   origin tags, `src/artifact.rs:2090`) while enforcing exact `Signature`
   equality.

### Rejected alternatives

- **Allowing `^:opaque` directly on `defdata`:** Adds a third visibility state
  to tagged unions when `^:private` on `defdata` plus `(deftype ^:opaque ...)`
  already covers opaque multi-variant types (matching Rust's newtype pattern).
- **New top-level `defopaque` keyword:** Adds a third `def*` type form, only
  covers single-payload wrappers, and leaves `defn`/`def`/`deftype` without
  file-private visibility.
- **Keyword set `#{:opaque :key :ord}` or options map `{:opaque true}`:**
  Less Clojure-idiomatic than stackable `^:private` / `^:opaque` / `^:key` /
  `^:ord` metadata prefixes on the definition name.
- **Go-style capitalization for visibility:** Breaks ADR-048 kebab-case
  functions and collides with PascalCase types and constructors.
- **Auto-inheriting `Key` and `Ord` from the underlying type:** Leaks `<`/`>`
  ordering on unordered IDs/tokens and couples callers to the private
  representation; explicit `^:key`/`^:ord` matches `ADR-050`.
- **Alphabetical tag ordering for `defdata` `^:ord`:** Orders `(defdata ^:key
  ^:ord Priority Low Medium High)` as `High < Low < Medium`, surprising
  authors; declaration-order ordinals match source order naturally.
- **Unifying script and host opaques into `BoundaryType::Opaque { name, inner:
  Option<Box<BoundaryType>> }`:** Breaks `ADR-050`'s `BoundaryType::Opaque(String)`
  and maps one `BoundaryType` variant to two distinct runtime `Value` shapes.
- **Per-kind C API map/set constructors (`*_script_opaque`, `*_enum`):**
  Multiplies C API surface for every new key kind; `klisp_type_new_map_with_key`
  / `klisp_type_new_set_with_key` / `klisp_type_get_key_type` handles all key
  types uniformly.
- **Emitting synthetic source-origin markers in `:expanded`:** Adds non-standard
  syntax and parser complexity to a post-compilation fallback path already
  guarded by `Signature` equality (`src/artifact.rs:2090`).

## Consequences

- File-scoped visibility (`^:private` and `^:opaque`) relies on `source_name`
  provenance; definitions in the same file share access to each other's
  private helpers and opaque constructors.
- Boundary-typed `defn` helpers can now be hidden from `Module::get` with
  `^:private`, and public `defdata` enums gain opt-in `^:key`/`^:ord`.
- `klisp-capi` adds `KLISP_TYPE_KIND_SCRIPT_OPAQUE`,
  `KLISP_KEY_KIND_SCRIPT_OPAQUE`, `KLISP_KEY_KIND_ENUM`, and the unified
  `klisp_type_*_with_key` / `klisp_type_get_key_type` functions within ABI 16
  before `0.16.0` ships.

## Measurement plan

- **G1 File-scoped `^:private` and `^:opaque` encapsulation:** Tests verify
  `^:private` on `defn`, `def`, `deftype`, and `defdata` is usable inside its
  defining file, rejected at compile time from other included files, and
  excluded from `Module::get`; `(deftype ^:opaque ^:key Email text)` constructs
  and matches inside its defining file, passes through other files as an opaque
  nominal type, and fails at compile time on cross-file construction or `match`
  (and `^:opaque` on `defdata` is rejected).
- **G2 Metadata validation, `^:key`/`^:ord`, and ADR-032 stack safety:** Tests
  verify unknown/duplicate tags, `^:private` + `^:opaque`, `^:key`/`^:ord` on
  transparent `deftype` or `defn`/`def`, recursive opaque `deftype` or
  recursive `^:key`/`^:ord` `defdata`, invalid `^:key`/`^:ord` on non-key or
  non-ord payloads, and name collisions all fail at compile time; valid `^:key`
  (`map`/`set`) and declaration-order `^:ord` (`<`/`<=`/`>`/`>=`) work for both
  opaque `deftype` and `defdata`; deep nested `Key`/`KeyType` drops and
  comparisons pass on a 256 KiB thread (ADR-032); wrapping a non-boundary type
  keeps exposing functions module-private.
- **G3 Trusted host boundary and C API:** Rust and `klisp-capi` tests verify
  `Signature` reports `ScriptOpaque` (name + inner `BoundaryType`) and keyed
  `Enum` via `klisp_type_get_key_type` / `klisp_type_new_map_with_key` /
  `klisp_type_new_set_with_key`, and `CompiledFn::call` accepts the nominal
  `Value::Variant` wrapper while rejecting raw underlying values or wrong names.
- **G4 Artifacts and `:expanded` recompilation:** Tests verify
  `to_artifact_text`, `from_artifact_text`, and `recompile_artifact_with`
  round-trip functions using `^:opaque`, `^:key`, and `^:ord` cleanly.
- **G5 Full gates:** `scripts/gates.sh` passes, including `clippy` (all, none,
  `klisp-capi`), `test-all`, `test-none`, `callgraph`, and `klisp-spec`.

## Tasks

- [x] T1 Add iterative stack-safe `Key::Variant` (with declaration `ordinal`), `KeyType::ScriptOpaque`, `KeyType::Enum`, `BoundaryType::ScriptOpaque`, and declaration-order `Value::compare` on `Value::Variant` with 256 KiB deep tests (ADR-032)
- [x] T2 Parse and validate stackable `^:private`, `^:opaque`, `^:key`, and `^:ord` metadata prefixes on `defn`, `def`, `deftype`, and `defdata` in `src/lower.rs`, `src/ir.rs`, and `src/module.rs` with collision and recursion checks (after: T1)
- [x] T3 Wire file-scoped `source_name` visibility (`^:private` + `Module::public_fns` filtering; `^:opaque` `deftype` bare constructor/pattern checks), `^:key`/`^:ord` type-checker enforcement, and `ScriptOpaque`/`Enum` boundary extraction and validation, with end-to-end tests (after: T2)
- [x] T4 Add `Key::Variant`, `BoundaryType::ScriptOpaque`, `KeyType::ScriptOpaque`, and `KeyType::Enum` serialization in `src/edn_codec.rs` and `src/artifact.rs`, emit `^:opaque`/`^:key`/`^:ord` into `:expanded`, and add artifact and `recompile_artifact_with` tests (after: T3)
- [ ] T5 Expose `KLISP_TYPE_KIND_SCRIPT_OPAQUE`, `KLISP_KEY_KIND_SCRIPT_OPAQUE`, `KLISP_KEY_KIND_ENUM`, `klisp_type_new_script_opaque`/`get_script_opaque_*`, and unified `klisp_type_new_map_with_key`/`new_set_with_key`/`get_key_type` in `klisp-capi` (`klisp.h`, `klisp.hpp`, tests, and callgraph baselines) (after: T4)
- [x] G1 File-scoped `^:private` and `^:opaque` encapsulation tests pass across `defn`, `def`, `deftype`, `defdata`, and `Module::get` (after: T3)
- [x] G2 Metadata validation, `^:key`/`^:ord`, declaration-order `Ord`, non-boundary wrapping, and 256 KiB deep `Key`/`KeyType` ADR-032 tests pass (after: T3)
- [ ] G3 Trusted host boundary and `klisp-capi` tests pass (`ScriptOpaque`, keyed `Enum`, `klisp_type_*_with_key`/`get_key_type`, nominal `matches_value`) (after: T5)
- [ ] G4 Artifact and `:expanded` recompilation tests pass (`to_artifact_text`, `from_artifact_text`, `recompile_artifact_with`) (after: T4)
- [ ] G5 Full `scripts/gates.sh` passes (clippy all/none/capi, test-all/none, callgraph, klisp-spec) (after: T5)
