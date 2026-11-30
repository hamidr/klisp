---
id: ADR-002
title: Pattern macros, with function kinds defined as macros
status: implemented
date: 2026-11-24
status_date: 2026-11-28
summary: Hygienic pattern macros (defsyntax, ?x) revived from BLisp; function kinds become prelude macros over fn
depends_on: [ADR-001, ADR-004]
supersedes: []
superseded_by: []
---

# ADR-002: Pattern macros, with function kinds defined as macros

## Context

PRD-001 phase 3 asks that hosts define their own function kinds and that
users write and share macros. Today the kinds are fixed in Rust:
`Role { Fn, Pred }` (`signature.rs`) and a list of reserved heads
(`check`, `trigger`, ...) in `lower.rs`, all host-specific vocabulary.

BLisp had hygienic pattern macros (`src/macro.rs`, 638 lines): rules of
pattern and template, first match wins, `$x` pattern variables, `...` for
repetition, and binders introduced by a template renamed so they cannot
capture call-site names. Expansion nesting is capped at 255 levels
(`macro.rs:174`, `macro.rs:200`). The fork dropped the expander because
the original host did not want stored functions to depend on macro definitions. A depth
cap does not bound output size: a macro that duplicates its argument grows
exponentially within it.

## Decision

1. **Pattern macros.** klisp revives BLisp's expander, adapted to
   clojure-reader nodes so source positions survive expansion. Nothing runs
   at compile time. Macros are written
   `(defsyntax add ([?a ?b] (+ ?a ?b)) ([?a ?b ...] (+ ?a (add ?b ...))))`:
   vector patterns, `?x` pattern variables, `...` for repetition.
2. **Expansion bounds.** A nesting cap and a budget on the nodes expansion
   produces, both host-settable with defaults; exceeding either fails the
   declaration, naming the macro.
3. **Scope.** A head bound locally is not expanded: in
   `(fn [add] (add 1 2))` the call goes to the parameter, as lexical scope
   reads.
4. **Function kinds are macros.** A kind such as `pred` or `action` is a
   macro over `fn` that pins the result with a hint, so the `Role` enum and
   the reserved-head list leave the crate. `fn` stays core syntax; a host
   defines `pred`, `trigger` or `check` in its prelude. Type
   hints grow from `^int`, `^float`, `^text`, `^bool` to include `^(io _)`,
   the one way a macro can mark a kind as IO (ADR-001).
5. **Standard prelude.** klisp ships an opt-in `prelude/standard.klisp`
   (`pred`, `action`, `io/do`) that the REPL loads and a host may include
   or ignore.
6. **Authors.** Any klisp user may define macros, keep them in their own
   source, include that source and use them; whether a host lets stored
   definitions share macros is that host's policy.
7. **Stored expansions.** `CompiledFn::expanded()` returns a definition as
   macro-free klisp source; declaring that text again needs no macros and
   gives the same signature, so a host may store either the source or its
   expansion.

### Rejected alternatives

- **Roles as a Rust-side `Dialect` list** (head plus result rule): users
  could not define function kinds in klisp itself.
- **Procedural macros** (`defmacro` with quasiquote): compile-time
  evaluation inside a typed language, an untyped code-as-data value, and
  hygiene by hand; pattern macros cover rewriting a kind into `fn`.
- **BLisp's spelling** (`macro`, `$x`): reads foreign beside Clojure-style
  `fn` and `let`; its examples are ported in the new spelling instead.
- **Plain names plus a literals list** (`syntax-rules`): a reader cannot
  tell variables from literals without the list.
- **A nesting cap alone** (BLisp's): a duplicating macro can hang
  declaration or exhaust memory.
- **Charging expansion to evaluation fuel**: couples the declare-time and
  call-time budgets a host tunes separately.
- **Refusing a binder that names a macro**: including a macro library
  could break a parameter name that was valid before.
- **Expanding a macro head even when locally bound**: a parameter silently
  stops being callable once a same-named macro is in scope.
- **A standard prelude always loaded**: a host could not drop or rename its
  kinds.
- **No prelude**: every new user and host rewrites `pred`, `action` and
  `io/do` before a first program.
- **Macros from the host prelude only**: klisp users could not write and
  share their own; restricting authors is a host policy, not a language
  rule.
- **Keeping expansion internal**: hosts could only re-expand, so a macro
  change would silently alter every stored definition using it.

## Consequences

- The fork's reason for dropping macros comes back as a host concern: a
  host that re-expands stored source lets prelude changes alter old
  definitions; `expanded()` lets it avoid that.
- Hygiene-renamed binders appear as generated names in `expanded()` text.

## Measurement plan

Run from the klisp repository root. A `cargo test <filter>` gate passes
only if it runs at least one test.

- **Macros**: `cargo test pattern_macros` ports BLisp's macro examples into
  the `defsyntax` spelling (`add` with `...`, `with_tmp` hygiene), shows
  `pred` and `action` defined as prelude macros give the signatures the old
  roles gave, and shows an error inside an expanded body reports the call
  site's line.
- **Scope**: `cargo test macro_shadowed_by_local` shows a locally bound
  head is called, not expanded.
- **Expansion bounds**: `cargo test expansion_bounds` shows a
  self-recursive macro fails on the nesting cap and a duplicating macro
  fails on the node budget, each naming the macro, without exhausting
  memory.
- **Expansion round trip**: a proptest over the macro examples shows
  declaring `expanded()` with an empty prelude gives the same signature and
  the same results as the original.
- **`io/do`**: `cargo test --features io,macros io_do_lowering` shows `io/do`
  and the nested `io/then` give the same signature and the same step
  sequence, and an error inside a binding reports that binding's line.

## Tasks

- [x] T1 Add hygienic pattern-macro expander (`defsyntax`, `?x`, `...`, call-site spans, local-binder shadowing, and configurable nesting/node expansion bounds) behind the `macros` feature and wire it into `Dialect` and `declare_with`
- [x] T2 Add `CompiledFn::expanded()` emitting macro-free klisp source with proptest round-trip tests (after: T1)
- [x] T3 Ship opt-in `prelude/standard.klisp` (`pred`, `action`, `io/do`) exposed on the crate API with `io_do_lowering` tests under `--features io,macros` (after: T1)
- [x] T4 Remove `Role` enum and `RESERVED_HEADS`, load `prelude/standard.klisp` in `examples/repl.rs`, and update tests and docs across feature combinations (after: T2, T3)
- [x] G1 Macros gate: `cargo test --features macros pattern_macros` runs at least one test and passes (after: T4)
- [x] G2 Scope gate: `cargo test --features macros macro_shadowed_by_local` runs at least one test and passes (after: T4)
- [x] G3 Expansion bounds gate: `cargo test --features macros expansion_bounds` runs at least one test and passes (after: T4)
- [x] G4 Expansion round-trip gate: `cargo test --features macros expanded_round_trip` runs the proptest over macro examples and passes (after: T4)
- [x] G5 `io/do` gate: `cargo test --features io,macros io_do_lowering` runs at least one test and passes (after: T4)
