---
id: ADR-024
title: syntax/text and syntax/line turn a form into its source text and line
status: implementing
date: 2026-12-05
status_date: 2026-12-05
summary: Two compile-time special forms give a form's canonical source text and start line without evaluating it
depends_on: [ADR-002]
supersedes: []
superseded_by: []
---

# ADR-024: syntax/text and syntax/line turn a form into its source text and line

## Context

ADR-023's spec runner must receive the expected side of
`(is (= <literal> expr))` without klisp evaluating it, so an evaluator bug
cannot approve itself, and it needs each assertion's `file:line` for
failure reports. Neither is possible today:

- `quote` builds a list and evaluates each element (`src/lower.rs:843-853`):
  `'((+ 1 2) 4)` is the list `(3 4)`, and `'x` is refused.
- A `defsyntax` pattern variable matches any form (`src/macros.rs:399-402`),
  so a macro cannot test whether a form is a literal or turn it into text.
- A host command carries only a name and arguments (`Command` in
  `src/io.rs`), no source position.

The parts exist: a form bound by a pattern variable keeps its own position
through expansion (`clone_charged` keeps `node.pos`, `src/macros.rs:769`),
template-built forms take the macro call's position (`instantiate_node`),
and `format_syntax` (`src/syntax.rs:661`, crate-private) already prints a
form canonically. Positions are line and column; the file is known only to
the host.

## Decision

1. **Two special forms.** `(syntax/text X)` is a `text` literal holding X's
   canonical printed form (`format_syntax`). `(syntax/line X)` is an `int`
   literal holding the line where X starts. Each takes exactly one form;
   any other arity is a diagnostic.
2. **Compile time, usable anywhere.** Lowering replaces each form by its
   literal, in ordinary code and in macro templates alike. X is never
   evaluated or type-checked, so `(syntax/text (undefined-thing 1))` is
   just text. Because the literal replaces the form during lowering, X
   adds no reference to the module's dependency analysis, which runs on
   lowered code (`collect_free_refs`, `src/typer.rs:451`).
3. **No expansion inside.** The macro expander does not expand macro calls
   inside X (`expand_list`, which every expansion path reaches through `expand_node` and `expand_compound` in `src/macros.rs`), so the
   text shows what the author wrote.
4. **Reserved prefix.** Names starting `syntax/` are reserved: a `def`,
   `defsyntax` or binding with that prefix is refused.
5. **Core build.** Both forms compile without features; they cost nothing at
   run time.
6. **Positions as today.** A form from the macro call site keeps its own
   line; a form the template builds reports the macro call's line. This is
   documented, not changed.
7. **ADR-023 follows.** On acceptance, ADR-023 decision 2 changes from "the
   macro passes the expected side quoted" to passing
   `(syntax/text ?expected)` and `(syntax/line ?expected)`, every assertion
   command carries its line for T3's `file:line`, and ADR-023 lists this
   ADR in `depends_on`.

### Rejected alternatives

- The spec runner rewriting spec source: text surgery shifts columns, the
  include loader must rewrite too, and an `is` produced by a user macro is
  missed.
- Letting klisp evaluate the literal and only checking its shape: an
  evaluator bug in building literals approves itself.
- An operator valid only inside `defsyntax` templates: more macro-engine
  code, useless outside macros, harder to test alone.
- One form returning `{:text :line :col}`: nothing needs the column yet.
- Verbatim source bytes: the parser keeps no end positions, and canonical
  text re-parses with `parse_form` all the same.

## Consequences

- `syntax/` joins the reserved names of the core language.
- The text is canonical, not verbatim: spacing and number spelling follow
  `format_syntax`.
- A symbol a template introduces may appear under its hygiene rename in the
  text; forms from the call site, which `is` relies on, are unaffected.
- The line of a template-built form is the macro call's line, which can
  surprise a macro author who expects the template's own line.
- `format_syntax` prints a form the reader marks unsupported as `nil`, so
  the text round-trips only for forms klisp can represent; the spec
  runner rejects anything but a literal regardless.

## Measurement plan

Commands, each run as `nix develop -c <command>`:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
cargo test --all-features
cargo test --doc --all-features
```

- Formatting and lints: the first two exit 0.
- Core forms: the zero-feature test run passes, including tests that
  `(syntax/text (+ 1 2))` is `"(+ 1 2)"`, `syntax/line` gives the form's
  start line, an unknown symbol inside X is no error, a wrong arity is a
  diagnostic, and a `let` binding named `syntax/x` is refused.
- Round trip: a property test shows `parse_form` of `(syntax/text X)`
  reproduces X for generated literals (numbers, strings, chars, keywords,
  lists, vectors, sets, maps).
- Macros: the all-features run passes tests that a macro call inside X is
  not expanded, a `?x` bound at the call site reports its own line, and a
  template-built form reports the macro call's line, and a `def` or
  `defsyntax` named `syntax/x` is refused (`def` needs `modules`).
- Docs: the guide's language and macro pages describe both forms, and the
  doctest run passes.

## Tasks

- [x] T1 Add the `syntax/text` and `syntax/line` special forms to lowering (`src/lower.rs`, beside `fn`, `let` and `if`): one form each and any other arity a diagnostic, the form replaced by a `text` or `int` literal built from `format_syntax` and the node's position, never evaluated or type-checked, in the core build
- [x] T2 Stop the macro expander descending into the argument of `syntax/text` and `syntax/line` (`expand_node` and `expand_compound`, `src/macros.rs`), with tests that a call-site form reports its own line and a template-built form the macro call's line (after: T1)
- [x] T3 Refuse `def`, `defsyntax` and `let`, `fn` or pattern bindings named with the reserved `syntax/` prefix (after: T1)
- [x] T4 Add a property test that `parse_form` of `(syntax/text X)` reproduces X for generated literals: numbers, strings, chars, keywords, lists, vectors, sets and maps (after: T1)
- [x] T5 Document both forms in `docs/guide/language.md`, `docs/guide/macros.md` and rustdoc, with doctested examples (after: T2, T3)
- [x] G1 `cargo fmt --all -- --check` and `cargo clippy --all-targets --all-features -- -D warnings` exit 0 (after: T5)
- [x] G2 `cargo test` on the zero-feature build passes, including tests for the text of `(+ 1 2)`, the start line, an unknown symbol inside X, a wrong-arity diagnostic and a refused `let` binding named `syntax/x` (after: T1, T3)
- [x] G3 The round-trip property test passes under `cargo test` (after: T4)
- [x] G4 `cargo test --all-features` passes, including a macro call inside X left unexpanded, a call-site `?x` reporting its own line, a template-built form reporting the macro call's line, and a refused `def` or `defsyntax` named `syntax/x` (after: T2, T3)
- [x] G5 `cargo test --doc --all-features` passes with the guide pages describing both forms (after: T5)
