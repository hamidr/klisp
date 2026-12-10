---
id: ADR-035
title: Unordered map patterns and optional keys in defsyntax
status: proposed
date: 2026-12-10
status_date: 2026-12-10
summary: Match keyword-keyed map patterns in defsyntax regardless of key order and support optional keys with defaults
depends_on: [ADR-002, ADR-010, ADR-026, ADR-032]
supersedes: []
superseded_by: []
---

# ADR-035: Unordered map patterns and optional keys in defsyntax

## Context

`klisp`'s pattern macro expander matches map patterns positionally: in
`src/macros.rs:942-955`, `(PatElem::Map(pe), SyntaxKind::Map(ne))` requires
`pe.len() == ne.len()` and walks `MatchFrame::MapPairs` index by index. A
macro clause such as `([{:class ?c :init ?i :step ?s}] ...)` fails to match
`{:init ... :step ... :class ...}`, and adding an optional key requires
duplicating the entire clause for every subset and permutation.

## Demand

Hosts that build structured DSL forms in a `Dialect::prelude` cannot accept
keyword-keyed configuration maps in arbitrary key order without writing a
second Lisp lexer and source rewriter outside `klisp`. Evidence: in the `knot`
host (`knot-lisp/src/agg.rs:12-333`), a single `(agg {:class ... :monotone ...
:init ... :step ... :merge ... :final ...})` macro forces 333 lines of custom
scanning, validation, and source canonicalization before `klisp` ever sees the
form, alongside duplicated `defsyntax` clauses in `knot-lisp/src/role.rs:15-37`.
Left unmet, every host with map-shaped DSL forms duplicates `klisp`'s reader
rules (strings, comments, char literals, commas, sets) and drifts whenever
`klisp` syntax evolves.

## Objective

Pass condition: a `defsyntax` map pattern whose keys are literal keywords (for
example `{:a ?a :b ?b}`) matches any input map with the same keyword set in any
key order, rejects duplicate or unknown keys cleanly, and supports optional
keys with default syntax (or a single-pass rest binding) without duplicating
clauses. All matching runs iteratively within the ADR-032 call-graph gate.
This satisfies the Demand by eliminating host-side map-reordering scanners and
duplicate macro clauses.

## Decision

1. **Order-independent matching for literal-key maps.** When every key in a
   `PatElem::Map` pattern is a literal keyword (or literal scalar), compile the
   pattern into an unordered key-lookup table instead of positional pair
   matching. At match time, index the input `SyntaxKind::Map` by key, reject
   duplicate keys in the input map, and match each pattern key against its
   corresponding input value regardless of source order. Non-literal key
   patterns (such as `?k ?v`) retain positional matching.
2. **Optional keys in map patterns.** Support optional keyword entries in
   `defsyntax` map patterns using `(:opt :key ?var default-form)` (or
   equivalent literal-key syntax finalized in `/adr-sound`): when `:key` is
   present in the input map, `?var` binds to its value; when absent, `?var`
   binds to `default-form` with definition-site hygiene (ADR-026).
3. **Unknown-key behavior.** Closed map patterns reject extra keys by default
   so typos fail macro matching rather than being silently dropped; an explicit
   rest marker (such as `& ?rest`) may capture remaining entries as a map if
   needed.
4. **Stack safety.** All map-pattern compilation and matching frames stay on
   the explicit `MatchFrame` stack in `src/macros.rs` without adding recursive
   call cycles.

### Rejected alternatives

- Exposing a full public `Syntax` AST so hosts rewrite forms in Rust: shifts
  DSL desugaring out of `defsyntax` preludes into host Rust code and couples
  hosts to internal syntax tree representations.
- Generating all key permutations during `defsyntax` compilation: factorial
  blowup (`6! = 720` clauses for a 6-key map) violates `SourceLimits` and
  `ExpansionLimits`.

## Consequences

- Existing `defsyntax` map patterns with literal keywords automatically accept
  reordered keys without breaking callers; any test relying on positional
  rejection of reordered literal-keyword maps must be updated.
- Duplicate keys in a `defsyntax` map pattern become a compile-time
  `Diagnostic` at macro definition time.
- `klisp-capi` needs no ABI changes because `defsyntax` lives inside prelude
  source text.

## Measurement plan

- G1 Unordered matching: `klisp-spec` cases verify a 6-key literal-keyword map
  pattern matches arbitrary permutations and rejects missing or extra keys.
- G2 Optional keys and hygiene: `klisp-spec` cases verify optional keys bind
  the supplied form when present and the hygienically resolved default when
  absent.
- G3 Stack safety and full gates: `scripts/gates.sh` passes, including
  `scripts/callgraph-gate.sh` with zero new unclassified cycles.

## Open questions

- Concrete surface syntax for optional keys in `defsyntax` map patterns:
  `{:a ?a (:opt :b ?b false)}` vs `{:a ?a :b (?opt ?b false)}` vs a
  `:defaults` clause.
- Whether non-keyword literal keys (ints, strings, bools) should also use
  unordered matching or restrict unordered matching to keywords only.
- Whether hosts still need a small read-only metadata extraction API on
  `inspect_form` (for compile-time host metadata like `agg`'s `:class` and
  `:monotone` that does not appear in the runtime signature).
