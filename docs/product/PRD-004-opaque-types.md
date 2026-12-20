---
id: PRD-004
title: Extensible opaque types for hosts and scripts
status: accepted
date: 2026-12-19
status_date: 2026-12-19
summary: Host-defined bytes-backed opaque types and file-scoped opaque deftype/defdata so klisp stays small and extensible
depends_on: [PRD-001]
supersedes: []
superseded_by: []
phases_total: 2
phases_done: 1
---

# PRD-004: Extensible opaque types for hosts and scripts

## Problem

`klisp` currently has a closed set of built-in scalar types (`int`, `float`,
`bool`, `text`, `char`, `unit`). Whenever a host needs a domain type such as an
exact decimal, timestamp, UUID, IP address, or interval, there is no way to
introduce a nominal type whose representation stays hidden:

1. **Pressure to bloat core `klisp`.** Hosts cannot register their own opaque
   value types on a `Dialect`, forcing every domain type request (like
   `decimal` or `uuid`) to either become a core language feature or fall back
   to untyped `text`/`int` workarounds that lose static type checking.
2. **No encapsulation for script-defined types.** `klisp` has `deftype`
   (transparent structural alias) and `defdata` (nominal tagged union, but its
   constructors and `match` patterns are always public). A script library
   cannot define a validated nominal type (such as `Email` or `NonEmpty`)
   whose representation is private to the defining file so callers cannot forge
   or unwrap it.

## Target Users

- **Rust and C host authors** who want to extend `klisp` with domain types
  (such as `Decimal`, `Timestamp`, `Uuid`, or `Inet`) backed by host pure
  functions or commands without modifying `klisp`'s core type set.
- **Script and prelude authors** writing multi-file `klisp` libraries who want
  to enforce invariants by keeping a type's representation private to its
  defining file.
- **Rule authors** using host-provided or library-provided domain types who
  expect nominal type checking, equality, and journal replay to work like
  built-in values.

## Success Metrics

- **End-to-end host domain types without core additions:** An acceptance spec
  registers two host opaque types (such as `Decimal` and `Uuid`) with pure host
  functions, verifies compile-time rejection when `Uuid` is passed where
  `Decimal` is expected, and verifies full `Journal` suspension/replay
  round-trips without adding either type to core `klisp`.
- **First-class value behavior:** Host opaque values support `=` (under the
  host canonical-byte contract), memory budget accounting (`heap_bytes`),
  `SourceLimits` decode bounds, stack-safe drop, `ValueFolder` traversal,
  redacted display (`#<Name>`, never raw bytes), and `Journal`/EDN
  serialization out of the box, with opt-in ordering and `map`/`set` key
  support.
- **Enforced script encapsulation:** A `(deftype ^:opaque ^:key Email text)`
  or `(defdata ^:opaque State ...)` declared in an included file can be
  constructed and pattern-matched only inside that same `source_name`; any
  other file attempting to construct or unwrap it fails at compile time, while
  hosts can still inspect and pass it as a trusted nominal wrapper at the
  boundary.
- **C API parity:** C hosts can register host opaque types, construct/read
  opaque `klisp_value` handles, and inspect both host and script opaque types
  in `klisp_signature` (usable with `io` commands immediately, and with pure C
  host functions once `PRD-005-database-host-embedding` Phase 2 lands).

## Scope Boundaries

### In Scope

- **Phase 1: Host-defined bytes-backed opaque types** on `Dialect` and
  `klisp_dialect_builder`, carrying a nominal type tag and canonical immutable
  bytes, with built-in `=`, `heap_bytes` and `SourceLimits` accounting,
  redacted `#<Name>` display, stack-safe drop, `Journal`/EDN serialization, and
  opt-in `Key`/`Ord`. Rust hosts pair these immediately with `Dialect::pure_fn`
  (ADR-037); C hosts pair them with `io` commands immediately and with C pure
  host functions once `PRD-005-database-host-embedding` Phase 2 lands.
- **Phase 2: File-scoped visibility and script opaque types (`^:private`,
  `^:opaque`, `^:key`, `^:ord`)** (`(deftype ^:opaque ^:key Email text)`
  constructing `(Email s)` and matching `(Email s)`, `(defdata ^:opaque State
  ...)` for multi-variant opaque ADTs, and `^:private` on `defn`/`def`/`deftype`/`defdata`),
  non-recursive for opaque `deftype`, scoped to the defining `source_name`
  (included files and root `declare`), with a script-to-script encapsulation
  boundary and a trusted nominal wrapper at the host boundary.

### Explicitly Out of Scope

- Non-serializable host handles (`Arc<dyn HostOpaque>` or C `void*` with custom
  destructors/vtables); hosts with in-memory objects like compiled regexes can
  represent them via canonical bytes or host-managed IDs.
- Operator overloading (`+`, `<`) or custom literal syntax for opaque types.
- Recursive `(defopaque ...)` definitions in v1.
- A general module visibility or `(export ...)` system beyond file-scoped
  `defopaque`.
- Protecting script `defopaque` invariants from a buggy host (the host is
  trusted at the boundary; encapsulation is enforced script-to-script).

## Requirements

1. **Nominal host type registration:** A Rust or C host can declare named
   opaque types on a dialect (optionally marking a type as ordered / usable as
   a `map` or `set` key, extending `KeyType`) and reference them in
   `CommandSig`, `pure_fn`, `command`, `pipe_source`, and `Signature`.
2. **Bytes-backed value lifecycle and safety:** Host opaque values carry
   immutable bytes accounted against `Limits` memory budgets and `SourceLimits`
   EDN/artifact decode limits, drop stack-safely, render as `#<Name>` without
   exposing raw bytes, compare equal by tag and canonical bytes (with hosts
   responsible for canonical encoding on construction), and round-trip through
   `Journal`, `IoCache`, and artifacts.
3. **File-scoped script `defopaque`:** Any prelude, included file, or root
   source can declare non-recursive `(defopaque Name UnderlyingType)`; only
   code with that same `source_name` can construct or pattern-match `Name`,
   while other files treat `Name` as an opaque nominal type. Wrapping a
   non-boundary type is permitted inside modules, keeping functions that expose
   it module-private.
4. **Trusted nominal host boundary for script opaques:** A host inspecting a
   function's `Signature` or calling it with a script-defined opaque type sees
   its nominal name and underlying `BoundaryType`, preventing accidental
   confusion with raw underlying values while trusting the host to construct
   and read values at the boundary.
5. **Artifact and recompile safety:** Artifacts referencing host opaque types
   record their required opaque type names (and `Key`/`Ord` flags) and fail
   closed if loaded or recompiled against a dialect that omits or changes them.
   Artifacts from scripts using `defopaque` recompile cleanly via `:expanded`
   without breaking on flattened source.

## Open Questions

1. **Naming collisions and namespaces:** Should host opaque type names allow
   qualified names like `pg/timestamptz` alongside PascalCase names like
   `Timestamp`, and how should collisions with built-in or `defdata`/`defopaque`
   names be rejected?
2. **Script `defopaque` equality and keys:** Should a script `(defopaque Email
   text)` automatically inherit `=` and `Key` eligibility from its underlying
   type, or require an explicit opt-in?
3. **Ordering and equality opt-out for host opaques:** When a host opts a
   bytes-backed opaque type into `Key`/`Ord`, is lexicographic byte order
   sufficient (requiring order-preserving canonical bytes), should `Key` be
   separable from `<`/`>`, and should hosts also be able to opt out of `=` for
   non-canonical encodings?
4. **`:expanded` recompilation provenance for `defopaque`:** Since `:expanded`
   is flattened plain text without `source_name` tags, should `recompile_artifact`
   treat already-validated `:expanded` source as trusted single-unit source
   (preserving the nominal `Signature` check) or emit explicit source-origin
   markers?
