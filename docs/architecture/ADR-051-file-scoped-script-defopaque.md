---
id: ADR-051
title: File-scoped script opaque types (defopaque) and trusted nominal host boundary
status: proposed
date: 2026-12-19
status_date: 2026-12-19
summary: Add file-scoped (defopaque Name Type) with defdata-style construct/match and a nominal host boundary wrapper
depends_on: [ADR-032, ADR-039, ADR-047, ADR-048, ADR-050]
supersedes: []
superseded_by: []
---

# ADR-051: File-scoped script opaque types (defopaque) and trusted nominal host boundary

## Context

`ADR-050-host-bytes-backed-opaque-types` implemented Phase 1 of
`PRD-004-opaque-types`: host-registered bytes-backed opaque types
(`Dialect::opaque_type`, `Value::Opaque`, `TypeNode::Opaque`,
`BoundaryType::Opaque`). Script authors still have only two user-defined type
forms:

- `(deftype Name Type)` (`src/syntax.rs`, `src/ir.rs:317`): a transparent
  structural alias that provides no nominal distinction.
- `(defdata Name Variant...)` (`src/syntax.rs:910`, `src/ir.rs:323`): a nominal
  tagged union whose constructors and `match` patterns are always public to
  every file in the compilation unit.

`include` and `declare_module` (`src/module.rs:304,357`) flatten included
preludes, files, and root forms into one compilation unit, while already
recording `source_name: String` on each `RawForm` and `source: String` on each
`TypeDefEntry` (`src/ir.rs:321,328`). `recompile_artifact_with`
(`src/artifact.rs`) recompiles `:expanded` as a single flattened text string
without per-file `source_name` tags.

## Demand

`PRD-004-opaque-types` (accepted, Phase 2) requires script and prelude authors
to define validated nominal types (such as `(defopaque Email text)` or
`(defopaque NonEmpty [int])`) whose representation is private to the defining
file so callers in other files cannot forge or unwrap them:

- Today, a library file defining `(defdata Email (Email text))` cannot prevent
  calling scripts from writing `(Email "not-an-email")` or `(match e [(Email s)
  s])` to bypass validation.
- Left unmet, `PRD-004` stays at `1/2` phases and script libraries have no way
  to enforce invariants across `include`, preludes, or `declare_module`.

## Objective

A prelude, included file, or root declaration can define non-recursive
`(defopaque Name UnderlyingType)` so that:

- Code in the defining `source_name` constructs values with `(Name expr)` and
  unwraps them with `(match x [(Name v) ...])`.
- Code in any other `source_name` sees only the nominal type `Name` and fails
  at compile time if it attempts to construct or pattern-match `Name`.
- Hosts inspecting `Signature` / `klisp_signature` or calling a public function
  see a trusted nominal wrapper carrying both `Name` and its underlying
  `BoundaryType`, and artifacts using `defopaque` round-trip and recompile
  cleanly.

Meeting this satisfies the Demand and completes `PRD-004-opaque-types` (`2/2`).

## Decision

1. **Surface syntax.** Add top-level `(defopaque Name UnderlyingType)` in
   `src/syntax.rs` (`Syntax::is_defopaque`), accepted everywhere `deftype` and
   `defdata` are accepted (preludes, included files, root `declare`, and
   `declare_module`, including `--no-default-features` root declarations).
   Reject recursive or mutually recursive `defopaque` definitions in v1, and
   reject collisions with built-in type names, `Dialect` host opaque types,
   `deftype`, `defdata`, or duplicate `defopaque` names.
2. **File-scoped visibility (`source_name`).** Record `TypeDefEntry::ScriptOpaque`
   in `src/ir.rs` carrying `{ underlying: HintId, pos: Pos, source: String }`,
   where `source` is the defining `source_name` (each prelude, included file,
   and root source has a distinct `source_name`). During lowering and type
   checking (`src/lower.rs`, `src/typer.rs`), allow constructor `(Name expr)`
   and pattern `(Name pat)` only when the enclosing form's `source_name` equals
   `entry.source`; emit a compile-time diagnostic naming `Name` and its
   defining source otherwise.
3. **Type system and runtime representation.** Reuse nominal
   `TypeNode::Opaque(NameId)` (`src/types.rs`) for type-checking identity so
   script opaque types never unify with their underlying type or with another
   opaque type. At runtime, represent script opaque values as a nominal
   single-payload `Value::Variant` (`enum_name = Name`, `tag = Name`,
   `payload = Some(inner)`), reusing existing `Op::MakeVariant`, `match`
   bytecode, stack-safe `DropDrain` (ADR-032), `ValueFolder` (ADR-047),
   `heap_bytes`, and `Journal`/`IoCache` EDN serialization with zero new VM
   opcodes. Wrapping a non-boundary type (such as a function or `pipe`) is
   permitted inside modules, keeping functions that expose it module-private.
4. **Trusted nominal host boundary.** Expose script opaque types in
   `BoundaryType` (and `klisp-capi`) as a nominal wrapper carrying both `name`
   and `inner: Box<BoundaryType>`, distinct from host bytes-backed
   `BoundaryType::Opaque(String)` (which has no `klisp` inner type). Hosts are
   trusted to construct and read the underlying value under its nominal name,
   while `BoundaryType::matches_value` rejects raw unwrapped values and
   mismatched opaque names.
5. **Artifacts and `:expanded` recompilation.** Serialize script opaque
   boundary types in `:signature` and preserve `(defopaque ...)` declarations
   in `:expanded` so `to_artifact_text` / `from_artifact_text` and
   `recompile_artifact_with` round-trip cleanly without breaking on flattened
   source.

### Rejected alternatives

- **Generated `Name/wrap` and `Name/unwrap` functions:** Adds two synthetic
  names per `defopaque` instead of reusing `klisp`'s existing single-variant
  constructor and `match` syntax.
- **Zero-cost runtime erasure (no wrapper tag in `Value`):** Loses nominal
  runtime validation at the host boundary (`BoundaryType::matches_value` could
  not distinguish `Email` from plain `text`) and complicates `Value` inspection
  in `klisp-capi`.
- **Blocking hosts from constructing script opaques (`strictly opaque`):**
  Prevents hosts (such as SQL/Rust callers) from passing `Email` inputs into
  functions directly; `PRD-004` explicitly scopes encapsulation to
  script-to-script.
- **Full module `(export ...)` visibility system:** Out of scope for `PRD-004`
  and unnecessary when `RawForm::source_name` already provides a clean file
  boundary.

## Consequences

- File-scoped privacy relies on `source_name` provenance; two definitions in
  the same file share access to that file's `defopaque` constructors.
- Using `Value::Variant` internally means `Display` prints `(Email "...")`
  unless redacted separately; script opaques wrap script-visible data (unlike
  host opaques which hold opaque host bytes).
- `klisp-capi` exposes script opaque boundary inspection/construction (either
  within ABI 16 before `0.16.0` ships or by bumping `KLISP_ABI_VERSION`).

## Measurement plan

- **G1 File-scoped encapsulation:** Tests verify a `(defopaque Email text)` in
  a prelude or included file constructs and matches inside that file, passes
  through another file as an opaque nominal type, and fails at compile time
  when another file attempts `(Email ...)` or `(match e [(Email s) s])`.
- **G2 Non-recursion, collisions, and non-boundary wrapping:** Tests verify
  recursive `defopaque` and collisions with built-ins, host opaques, `deftype`,
  and `defdata` are rejected at compile time, and wrapping a non-boundary type
  keeps exposing functions module-private.
- **G3 Trusted host boundary and C API:** Rust and `klisp-capi` tests verify
  `Signature` reports the nominal name and underlying `BoundaryType`,
  `CompiledFn::call` accepts the nominal wrapper and rejects raw underlying
  values or wrong opaque names.
- **G4 Artifacts and `:expanded` recompilation:** Tests verify
  `to_artifact_text`, `from_artifact_text`, and `recompile_artifact_with`
  round-trip functions using `defopaque` cleanly.
- **G5 Full gates:** `scripts/gates.sh` passes, including `clippy` (all, none,
  `klisp-capi`), `test-all`, `test-none`, `callgraph`, and `klisp-spec`.

## Open questions

1. **Equality, `Key`, and ordering inheritance:** Should `(defopaque Email
   text)` automatically inherit `=` from `Value::Variant`, and should it
   inherit `Key` (`map`/`set` key) and `Ord` (`<`/`>`) from its underlying
   type, or stay non-key/non-ordered unless opted in?
2. **`BoundaryType` representation for script vs. host opaques:** Should
   `BoundaryType` add a separate `BoundaryType::ScriptOpaque { name, inner }`
   variant (preserving `ADR-050`'s `BoundaryType::Opaque(String)` unchanged),
   or unify both into `BoundaryType::Opaque { name: String, inner:
   Option<Box<BoundaryType>> }`?
3. **`:expanded` recompilation provenance:** Since `:expanded` is flattened
   plain text without `source_name` tags, should `recompile_artifact_with`
   treat already-validated `:expanded` source as trusted single-unit source
   (relying on `Signature` verification) or emit explicit source-origin
   markers?
4. **Prelude `source_name` isolation:** Today `Dialect::prelude` strings are
   expanded before user source; should each `Dialect::prelude` entry receive a
   distinct internal `source_name` (for example `<prelude:0>`) so a prelude can
   define `defopaque` types that user scripts cannot forge?
