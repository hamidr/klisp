---
id: ADR-043
title: Compile-time host metadata via syntax/meta on CompiledFn
status: implementing
date: 2026-12-10
status_date: 2026-12-10
summary: Add (syntax/meta {:k v} expr) to attach validated literal metadata to CompiledFn::meta() and serialize it in artifacts
depends_on: [ADR-002, ADR-006, ADR-024, ADR-035, ADR-039]
supersedes: []
superseded_by: []
---

# ADR-043: Compile-time host metadata via syntax/meta on CompiledFn

## Context

`ADR-035` added unordered keyword map patterns and `(syntax/opt ?var default)`
to `defsyntax`, eliminating host-side key-reordering scanners for map-shaped
DSL macros. However, when a host prelude macro such as `knot`'s `(agg {:class
:distributive :monotone true :init ... :step ... :merge ... :final ...})`
expands to `(fn [xs] ...)`, compile-time configuration keys like `:class` and
`:monotone` disappear after macro expansion unless the host runs a second
pre-expansion parser (`knot-lisp/src/agg.rs:12-333`) to extract them.

## Demand

Hosts that embed role-based DSLs in `klisp` need a way for prelude macros to
pass static, validated metadata (such as algebraic class, monotonicity, or
scheduling hints) through compilation to the host without writing a second
Lisp lexer. Evidence: even after ADR-035, `knot-lisp/src/agg.rs` cannot be
deleted because `RoleMeta::Agg { class, monotone, streaming }` has no channel
from `defsyntax` to `CompiledFn`. Left unmet, hosts still maintain duplicate
scanners just to read literal metadata from macro arguments.

## Objective

Pass condition: `klisp` supports a top-level special form `(syntax/meta {:k
lit ...} fn-form)` that validates the metadata map contains only literal
boundary values (keywords as text, strings, ints, floats, bools, nil, lists,
or nested literal maps), strips the wrapper before bytecode emission (zero
runtime cost), exposes the map via `CompiledFn::meta() -> &BTreeMap<String,
Value>`, and serializes optional `:meta {...}` in artifacts (omitted when
empty for `ARTIFACT_VERSION = 3` compatibility). This satisfies the Demand by
unifying DSL macro expansion and host metadata extraction into one pass.

## Decision

1. **Special form `(syntax/meta { ... } body)`.** Recognized in the already
   reserved `syntax/` namespace (`src/syntax.rs:22-23`) at top-level function
   position (wrapping `(fn ...)` in `declare_with`, `declare_with_helpers`,
   `declare_with_resolver`, and top-level `def` values in `declare_module`).
   Nested or non-top-level `syntax/meta` is rejected with a clear `Diagnostic`.
2. **Literal metadata values.** Keys must be literal keywords (`SyntaxKind::Key`,
   stored without leading `:`, rejecting duplicates). Values must be compile-time
   literals (`Int`, `Float`, `Bool`, `Text`, `Nil`, `Unit`, literal keywords
   mapped to `Value::Text`, or literal lists/records of literals); arbitrary
   expressions or variables are rejected at compile time.
3. **Host API and artifact persistence.**
   - Add `CompiledFn::meta(&self) -> &BTreeMap<String, Value>` (empty map when
     no `syntax/meta` was emitted).
   - Serialize `:meta {...}` in `src/artifact.rs` ONLY when non-empty (preserving
     full backwards compatibility with `ARTIFACT_VERSION = 3` artifacts) and
     preserve `:expanded` (which still contains `(syntax/meta ...)` so
     `recompile_artifact` restores identical metadata!).
4. **Zero runtime overhead.** `syntax/meta` is stripped before IR/bytecode
   generation; it emits zero instructions and does not affect `Signature` or
   `Effects`.

### Rejected alternatives

- Adding a public parsed-AST map inspector to `inspect_form`: forces a second
  host pass before macro expansion and cannot see defaults filled in by
  `defsyntax`'s `(syntax/opt ?var default)`.
- Encoding metadata as unused dummy arguments or dead `let` bindings inside
  `fn`: pollutes bytecode, cannot be read back cleanly by the host, and does
  not survive optimization.

## Consequences

- Hosts like `knot` can replace `knot-lisp/src/agg.rs` completely with one
  `defsyntax agg` clause emitting `(syntax/meta {:class ?c :monotone ?m} (fn
  [xs] ...))` and reading `compiled.meta()`.
- `syntax/meta` works in both `Dialect::prelude` macros and user source (unless
  the host rejects unexpected keys on `compiled.meta()`).

## Measurement plan

- G1 Metadata extraction: unit and `klisp-spec` tests verify a `defsyntax`
  macro using ADR-035 unordered maps + `(syntax/opt ?m false)` + `(syntax/meta
  {:class ?c :monotone ?m} (fn ...))` exposes `:class` and `:monotone` on
  `CompiledFn::meta()`, rejects non-literal values and non-top-level placement,
  and has zero effect on `Signature` or runtime behavior.
- G2 Artifact and recompile round-trip: tests verify `to_artifact_text` /
  `from_artifact_text` and `recompile_artifact` preserve `CompiledFn::meta()`,
  and artifacts without metadata omit `:meta`.
- G3 Full gates: `cargo test --all-features`, `cargo test --no-default-features`,
  clippy, fmt, and `scripts/callgraph-gate.sh` pass with zero new cycles.

## Tasks

- [x] T1 Add `(syntax/meta {:k lit ...} fn-form)` parsing and iterative literal-value validation in `src/lower.rs` (mapping keyword values to `Value::Text` without leading `:`, supporting `Int`/`Float`/`Bool`/`Text`/`Char`/`Nil`/`Unit`/lists/records/maps of literals, rejecting duplicate keys, non-literal values, wrong arity, and nested/non-top-level placement), wire `meta: BTreeMap<String, Value>` through `CompiledFn::meta()` (`src/lib.rs`, `src/module.rs`), serialize/deserialize optional `:meta {...}` in `src/artifact.rs` (omitted when empty, preserving `ARTIFACT_VERSION = 3` and `recompile_artifact`), register `"syntax/meta"` in `src/lower.rs`/`src/names_tests.rs`, and add unit tests.
- [x] T2 Add `klisp-spec` / integration tests verifying `defsyntax` + ADR-035 unordered map + `syntax/opt` + `syntax/meta` extraction, refusals, and artifact/recompile round-trip, and document `syntax/meta` and `CompiledFn::meta()` in `docs/guide/macros.md` and `docs/guide/rust-api.md` (with runnable doc-tests).
- [ ] G1 Verify metadata extraction, literal validation, and refusals pass.
- [ ] G2 Verify artifact and `recompile_artifact` round-trip preserve `CompiledFn::meta()` and omit `:meta` when empty.
- [ ] G3 Run full tests (`--all-features` and `--no-default-features`), doc-tests, clippy (`-D warnings` both matrices), rustfmt on touched files, and `scripts/callgraph-gate.sh` confirming zero new cycles from ADR-043.

## Open questions

None. Both open questions are resolved: literal keyword values are stored as
`Value::Text` without a leading colon (matching record key conventions), and
`syntax/meta` is allowed in both prelude macros and user source (hosts validate
expected keys on `CompiledFn::meta()`).
