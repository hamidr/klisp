---
id: ADR-025
title: Decode string literal escapes at read time and bump the artifact version
status: proposed
date: 2026-12-05
status_date: 2026-12-05
summary: Text literals decode the reader's five escapes when read, and stored artifacts move to version 2
depends_on: [ADR-001, ADR-006, ADR-010, ADR-024]
supersedes: []
superseded_by: []
---

# ADR-025: Decode string literal escapes at read time and bump the artifact version

## Context

klisp has kept string escapes raw since 0.1.0, with no recorded intent and
no test pinning it. `from_node` builds `SyntaxKind::Str` from the reader's
raw slice (`src/syntax.rs:856`) and lowering copies it into values and
patterns (`src/lower.rs:895`, `:1614`), as do macro patterns
(`src/macros.rs:299`, `:409`) and include paths (`src/syntax.rs:458`). So
`"a\"b"` is the 4-character text `a\"b`, `"a\nb"` holds a backslash and
`n`, `(str "a\nb" "x")` keeps both, a script literal never equals host
text with a real newline, and a multi-line literal is the only way to
write a newline. No guide page defines escapes.

Everything else already decodes. clojure-reader 0.7.1 accepts exactly
`\t \r \n \\ \"` and refuses the rest at parse time (`edn.rs:595-604`,
`parse.rs:317`); `edn_codec::write_str` and `unescape_str`
(`src/edn_codec.rs:6-19`, `:156-174`) use the same five for journals and
artifacts; the klisp-spec runner decodes `signature?` and `refused?`
arguments itself while `is=` compares raw text. `format_syntax` has its own
raw `write_str` (`src/syntax.rs:1033-1037`). One `ARTIFACT_VERSION`
(`src/artifact.rs:32`) gates both compiled-function artifacts and `IoCache`
snapshots (`:1600`, `:2917`).

An experiment (session task S89) decoded at `from_node`: every klisp and
klisp-spec test passed, `syntax/text` and `:expanded` stayed byte-identical,
and programs without escapes kept identical bytecode and `chunks_digest`.

## Decision

1. **Decode at read time.** Building `SyntaxKind::Str` decodes the reader's
   five escapes, so `parse_form`, values, patterns, macro patterns, include
   paths and the spec runner's `is=` all see decoded text.
2. **Print re-escaped.** `format_syntax` writes text through
   `edn_codec::write_str` and its raw `write_str` is removed, so
   `syntax/text` and `:expanded` of a given source are unchanged and still
   re-parse to the same value.
3. **Other escapes stay refused.** `\u`, `\b`, `\f` and octal stay reader
   errors until the reader supports them; adding them later breaks nothing.
4. **Artifact version 2.** `ARTIFACT_VERSION` becomes 2, so every stored
   artifact fails with `ArtifactError::UnsupportedVersion` and hosts
   re-declare from `artifact_expanded_text`; a stored value and its
   re-declared source can never disagree.
5. **One decoder.** klisp-spec's local decoder in `literal.rs` is removed.
6. **Docs.** `docs/guide/language.md` gets an escape table, and the 0.8.0
   release note names the version bump and the journal consequence.

### Rejected alternatives

- Decode with only a compatibility note: old artifacts keep raw values and
  silently disagree with their re-declared `:expanded`, since loading does
  not compare `:expanded` with the chunks.
- Keep raw and document it: diverges from Clojure and every klisp codec,
  scripts cannot write a newline in one line, and the spec runner keeps two
  escape rules.
- Decode in lowering only: `SyntaxKind::Str` from the public `parse_form`,
  macro patterns, include paths and the runner's `is=` would disagree with
  values.
- Add `\u` and octal now: needs a reader fork or an upstream change.

## Consequences

- Every stored artifact must be re-declared, including those without
  escapes.
- A journal recorded from a program whose command arguments came from an
  escaped literal fails replay against the re-declared program with
  "arguments diverged from journal" (`src/io.rs:1379-1383`).
- A multi-line literal keeps its value, but its `:expanded` text now writes
  the newline as `\n`.
- Scripts that relied on the backslash staying in the text change meaning.
- `Value` display still uses Rust `Debug` (`src/value.rs:1497`), a third
  escaping style; this ADR does not change it.

## Measurement plan

Commands, each run as `nix develop -c <command>`:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
cargo test --all-features
cargo test --doc --all-features
cargo test --manifest-path klisp-spec/Cargo.toml --all-features
```

- Formatting and lints: the first two exit 0.
- Decoding: the zero-feature run passes tests that each of the five
  escapes yields its character (`"a\"b"` has length 3, `"\t"` is a tab),
  `\u`, `\b` and `\q` are refused, and a script `"a\nb"` equals host text
  with a real newline.
- Printing: tests show `format_syntax` of each escaped literal re-parses to
  the same value and `syntax/text` of an escaped literal is unchanged from
  its source.
- Artifacts: the all-features run passes tests that a version 1 artifact
  and a version 1 `IoCache` snapshot fail with `UnsupportedVersion(1)`, and
  that `artifact_expanded_text` of a version 1 artifact still returns its
  source.
- Spec runner: the klisp-spec run passes with `literal.rs` holding no
  decoder (`rg -n 'fn unescape' klisp-spec/src` prints nothing) and an
  `is=` spec comparing an escaped literal.
- Docs: the doctest run passes with the escape table in
  `docs/guide/language.md`.

## Open questions

- `IoCache` snapshots share `ARTIFACT_VERSION`. A snapshot of a program
  with escaped literals already misses on its changed `chunks_digest` and
  falls back to journal replay; bumping the shared version also turns
  every other snapshot into `UnsupportedVersion`. Should snapshots get
  their own version and stay at 1?
