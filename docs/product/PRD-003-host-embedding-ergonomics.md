---
id: PRD-003
title: Host embedding ergonomics for syntax inspection, helpers, and pipe budgets
status: accepted
date: 2026-12-07
status_date: 2026-12-07
summary: Close five host gaps: free-symbol discovery, syntax spans, prelude/name parity, helper builds, and live pipe budgets
depends_on: [PRD-001]
supersedes: []
superseded_by: []
phases_total: 5
phases_done: 1
---

# PRD-003: Host embedding ergonomics for syntax inspection, helpers, and pipe budgets

## Problem

A Rust host that embeds `klisp` inside a larger DSL or a catalog-backed runtime
(such as a database or workflow engine storing user functions one at a time)
still has to maintain hundreds of lines of duplicate lexing, scope walking,
source splicing, and name tables outside `klisp`. Five host-boundary seams
force hosts to reimplement knowledge that `klisp` already owns:

1. **Dependency discovery requires a duplicate parser and scope walker.** A
   host that stores functions individually in a catalog must know which other
   catalog functions a body calls so it can bundle their transitive closure,
   reject cycles, and block dropping a helper that is still referenced. Without
   a free-symbol query from `klisp`, the host writes its own S-expression
   parser and scope walker, which silently drifts whenever `klisp` adds binding
   or reader forms (`recover`, `#_` discards, `{:keys [...]}`, `defsig`,
   `defdata`).
2. **Pipe execution cannot share a host's live memory arena.** Ordinary
   `klisp` evaluations charge and release heap usage directly against a host's
   live memory budget, whereas `klisp-lazyflow` accepts only a flat per-element
   byte cap. Concurrent pipes inside one host request cannot enforce a shared
   memory ceiling together, and values buffered in `lazyflow` operators
   (`chunks`, `chunks_timeout`, `zip`, `flat_map`, `merge`, `collect`) or
   `klisp-lazyflow` accumulators (`Fold`, effect sub-journals) are not
   accounted for against the host budget.
3. **Cross-function helpers require synthetic source splicing.** Compiling a
   catalog function against other catalog helpers today forces the host to
   concatenate `(def ...)` forms into one synthetic module string and shift
   diagnostic line numbers back by hand. Compile-time errors inside a helper
   or an `include`d source lose accurate source attribution, even though
   runtime errors already report which source failed.
4. **Name collision and reservation checks are incomplete.** Hosts can list
   builtins and special forms, but cannot query the macro names defined by a
   dialect's preludes without parsing prelude text themselves or hardcoding a
   list that goes stale on upgrades. In addition, name reservation is tied to
   the `modules` feature and enforced only for modules, not for single-function
   declarations.
5. **Sub-form slicing requires a second scan.** Parsed syntax nodes carry line
   and column starts but not source byte ranges. A host that embeds `klisp`
   forms inside an outer grammar or inspects role syntax must re-scan the input
   to recover exact source slices for sub-forms.

## Users

- **Catalog-backed host authors** who store and validate user functions one at
  a time, allow functions to call other catalog functions, and enforce drop and
  cycle rules at declaration time.
- **DSL parser authors** who embed `klisp` forms inside a host grammar and
  inspect parsed syntax before compilation.
- **Stream host authors** who run multiple `klisp-lazyflow` pipelines
  concurrently under a shared memory budget.

## Success metrics

- A catalog-backed host can remove its custom S-expression parser, scope
  walker, and sub-form scanner and rely solely on `klisp` for helper dependency
  discovery and sub-form slicing.
- Concurrent `klisp-lazyflow` pipes sharing one host budget enforce the shared
  cap end to end across per-element VM allocations, `lazyflow` buffering
  operators (`chunks`, `chunks_timeout`, `zip`, `flat_map`, `merge`, `collect`),
  and `klisp-lazyflow` accumulators (`Fold` and effect sub-journals), releasing
  every charged byte when a pipe finishes, fails, or drops.
- Compiling a function with named helpers (or compiling a module with
  `include`) reports exact source-relative positions and identifies the
  offending source without synthetic text splicing or manual line offsets.
- A host checking name collisions or reserving host names against a dialect
  maintains zero hardcoded lists of builtins, special forms, or prelude macros,
  and gets identical reservation enforcement for single-function and module
  declarations.
- An embedding parser extracts exact sub-form source slices in a single parse
  pass without re-scanning.

## Scope

### In scope

1. **Dialect-aware free-symbol discovery:** Given a dialect and a function
   source, expand prelude macros and return the deterministic set of free value
   symbols referenced by the body, excluding local bindings across all `klisp`
   binding forms, builtins, special forms, registered host commands and pipe
   sources, in-scope data constructors, and symbols introduced hygienically by
   prelude macros. Self-recursive calls remain in the returned set (hosts
   filter out the function's own catalog name when needed). Unresolved external
   type hints (`^MyType`) must not abort discovery, while malformed syntax or
   macro expansion failures return a diagnostic.
2. **Syntax byte spans:** Expose source byte ranges on parsed syntax nodes
   without breaking zero-feature builds, existing line/column positions, or
   structural equality between forms parsed at different offsets.
3. **Prelude introspection and uniform name reservation:** Let hosts query the
   macro names registered on a dialect (with explicit error reporting if a
   custom prelude is malformed), make name reservation available without
   requiring the `modules` feature, and enforce reserved names in both
   single-function and module declarations, including rejecting a reserved
   top-level function name passed to a single-function declaration as well as
   any local binders inside its body.
4. **Multi-source helper compilation and error attribution:** Let hosts compile
   a target function alongside named in-memory helper sources (each keeping its
   own 1-based coordinates) supplied in arbitrary order under `klisp`'s
   existing module cross-call and mutual-recursion rules (no topological sort
   required from the host), and attach source attribution to compile-time
   diagnostics across both helper compilation and `include`d module sources.
5. **Live shared memory budgets in `klisp-lazyflow`:** Upgrade `klisp-lazyflow`
   to `lazyflow` 0.15 and allow pipe limits to accept a shared host memory
   budget (while keeping the existing flat byte-cap convenience option) wired
   into per-element VM evaluations, `lazyflow`'s operator and `collect` memory
   budgeting (`Pipe::with_memory_budget`), and `klisp-lazyflow` accumulators
   (`Fold` and effect sub-journals), with release on completion, error, or drop.

### Out of scope

- Separate compilation or linking of pre-compiled bytecode artifacts across
  helpers (helpers are compiled together from source).
- Changes to `klisp` language syntax, effect semantics, or the v2 artifact
  wire format.
- Ambient filesystem or network access during single-function declarations.
- Dynamic runtime lookup of helpers outside the compile-time helper set.

## Phases

1. **Phase 1: Syntax spans, prelude introspection, and reservation parity.**
   Expose byte spans on parsed syntax nodes while preserving structural
   equality, add dialect prelude macro-name introspection, and enforce name
   reservation uniformly for single-function and module declarations regardless
   of the `modules` feature.
2. **Phase 2: Free-symbol discovery and multi-source helper compilation.**
   Expose dialect-aware free-symbol discovery over expanded syntax (without
   failing on unresolved external type hints), and add order-independent
   named-helper compilation with per-source compile-time diagnostic attribution
   shared with module `include`s.
3. **Phase 3: Live shared memory budgets in `klisp-lazyflow`.**
   Adopt `lazyflow` 0.15, allow pipe limits to accept a shared host budget,
   wire it through `Pipe::with_memory_budget`, per-element VM evaluations, and
   `Fold`/sub-journal accumulators, and verify concurrent cap enforcement and
   release-on-drop.

## Open questions

1. **Type-name dependencies in free-symbol discovery:** Should free-symbol
   discovery report only value/function references (sufficient for helper
   bundling), or also report referenced type aliases and data types separately
   for hosts with a shared type catalog (which directly couples to how
   unresolved type hints and variant names are handled during discovery)?
2. **Prelude macro-name error handling:** Should querying a dialect's prelude
   macro names parse preludes on demand and return a `Result` (keeping dialect
   builder chaining infallible), or should dialect prelude registration become
   fallible and validate eagerly?
3. **Thread-safety of shared budgets in `klisp-lazyflow`:** Single-threaded
   `klisp` callers can use non-`Sync` budgets today, while async pipes run
   across tasks. Should `klisp-lazyflow` require a `Send + Sync` shared budget
   handle (leaving `klisp`'s core budget trait unchanged) or introduce a
   separate thread-safe budget bound?
4. **Compile-time source attribution shape:** Should `Diagnostic` gain an
   optional source-name field (a minor-version breaking change for hosts that
   construct `Diagnostic` as a struct literal), or should multi-source
   compilation return a wrapper pairing the source name with `Diagnostic`?
5. **Spans on synthetic syntax nodes:** Nodes produced by macro expansion have
   no direct slice in the original source. Returning an optional range (`None`
   for macro-synthesized nodes) avoids misleading zero-length offsets at byte
   0; confirm whether any caller needs a non-optional fallback span.

## Tasks

- [x] T1 Expose source byte spans on Syntax preserving structural equality
- [ ] T2 Add dialect prelude macro-name introspection and enforce reserve_names uniformly in declare_with and declare_module
- [ ] T3 Add dialect-aware free-symbol discovery tolerating unresolved external type hints
- [ ] T4 Add order-independent multi-source helper compilation with per-source Diagnostic attribution
- [ ] T5 Adopt lazyflow 0.15 and wire shared live host Budget across klisp-lazyflow operators, VM calls, and accumulators
