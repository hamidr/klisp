---
id: ADR-035
title: Unordered map patterns and optional keys in defsyntax
status: implementing
date: 2026-12-10
status_date: 2026-12-10
summary: Match keyword-keyed map patterns in defsyntax regardless of key order and support optional keys with defaults
depends_on: [ADR-002, ADR-010, ADR-018, ADR-026, ADR-032]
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

1. **Order-independent matching for literal-keyword maps.** When every key in a
   `PatElem::Map` pattern is a literal keyword (`SyntaxKind::Key`, plus an
   optional `& ?rest` pair), compile the pattern into an unordered sorted
   key-lookup table (avoiding per-match `HashMap` allocation on small DSL maps)
   instead of positional pair matching. At match time, match each pattern key
   against its corresponding input value regardless of source order and reject
   duplicate keys in the input map. Maps with non-keyword keys (such as `?k ?v`
   or integer keys) retain positional matching.
2. **Optional keys with `(syntax/opt ?var default-form)`.** Support optional
   keyword entries as valid key-value pairs `{:key (syntax/opt ?var
   default-form)}` inside `{...}` (since `clojure-reader` requires
   even-numbered pairs in `NodeKind::Map`, `src/syntax.rs:1517`, and `syntax/`
   is already a reserved core prefix at `src/syntax.rs:22-23`). When `:key` is
   present in the input map, `?var` binds to its value; when absent, `?var`
   binds to `default-form` origin-tagged at macro-definition time (ADR-026)
   so free symbols in defaults resolve at the macro's definition origin rather
   than the call site.
3. **Unknown-key behavior.** Closed map patterns reject extra keys by default
   so typos fail macro matching rather than being silently dropped; an explicit
   rest pair (`& ?rest`) may capture remaining entries as a `SyntaxKind::Map`
   if needed.
4. **Stack safety and `...` repeats.** All map-pattern compilation and
   matching frames stay on the explicit `MatchFrame` stack in `src/macros.rs`
   without adding recursive call cycles, and `collect_pat_vars`
   (`src/macros.rs:805-828`) collects variables from optional and rest entries
   so unordered map patterns compose inside `...` repeating sequences.

### Rejected alternatives

- Exposing a full public `Syntax` AST so hosts rewrite forms in Rust: shifts
  DSL desugaring out of `defsyntax` preludes into host Rust code and couples
  hosts to internal syntax tree representations.
- Generating all key permutations during `defsyntax` compilation: factorial
  blowup (`6! = 720` clauses for a 6-key map) violates `SourceLimits` and
  `ExpansionLimits`.
- `(?opt ?var default)` for optional keys: reserves a `?`-prefixed name inside
  `is_pat_var` (`src/macros.rs:589`), colliding with user pattern variables.
- Omitting optional-key syntax: forces `2^k` duplicated macro clauses and
  linear clause backtracking for `k` optional keys.
- Unordered matching for all literal scalar keys (`Int`, `Float`, `Str`, etc.):
  adds polymorphic key hashing and float-equality edge cases for non-DSL maps.
- Bundling compile-time host metadata extraction (`syntax/meta` or richer
  `inspect_form`) into ADR-035: touches `CompiledFn` and artifact serialization
  and belongs in its own ADR.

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

## Tasks

- [x] T1 Compile literal-keyword `defsyntax` map patterns into a sorted lookup table, reject duplicate pattern/input keys and extra keys, match regardless of key order on the iterative `MatchFrame` stack (keeping non-keyword maps positional), and add unit tests
- [x] T2 Add optional keyword entries `{:key (syntax/opt ?var default-form)}` with macro-definition-site origin tagging (ADR-026) and `collect_pat_vars` support for `...` repeats, with unit tests (after: T1)
- [ ] T3 Add optional rest pair `& ?rest` to unordered keyword map patterns capturing unmatched entries as `SyntaxKind::Map` with `collect_pat_vars` support for `...` repeats, with unit tests (after: T2)
- [ ] T4 Add `klisp-spec` cases for 6-key permutations, missing/extra/duplicate keys, `(syntax/opt ?var default)` hygiene, and `& ?rest`, and document the feature in `docs/guide/macros.md` (after: T3)
- [ ] G1 Run `klisp-spec` verifying 6-key literal-keyword map permutations and missing/duplicate/extra key rejection (after: T4)
- [ ] G2 Run `klisp-spec` verifying optional keys bind supplied forms when present and hygienically resolved defaults when absent (after: T4)
- [ ] G3 Run `scripts/gates.sh` including `scripts/callgraph-gate.sh` with zero new unclassified cycles (after: T4)
