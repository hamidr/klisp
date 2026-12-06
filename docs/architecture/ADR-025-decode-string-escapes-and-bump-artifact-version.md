---
id: ADR-025
title: Decode string literal escapes at read time and bump the artifact version
status: implementing
date: 2026-12-05
status_date: 2026-12-06
summary: Text literals decode the reader's five escapes when read, and stored artifacts move to version 2
depends_on: [ADR-001, ADR-006, ADR-010, ADR-023, ADR-024]
supersedes: []
superseded_by: []
---

# ADR-025: Decode string literal escapes at read time and bump the artifact version

## Context

klisp has kept string escapes raw since 0.1.0, with no recorded intent and
no test pinning it. `from_node` builds `SyntaxKind::Str` from the reader's
raw slice (`src/syntax.rs:870`) and lowering copies it into values and
patterns (`src/lower.rs:965`, `:1691`), as do macro patterns
(`src/macros.rs:360`, `:470`) and include paths (`src/syntax.rs:468`). So
`"a\"b"` is the 4-character text `a\"b`, `"a\nb"` holds a backslash and
`n`, `(str "a\nb" "x")` keeps both, a script literal never equals host
text with a real newline, and a multi-line literal is the only way to
write a newline. No guide page defines escapes.

Everything else already decodes. clojure-reader 0.7.1 accepts exactly
`\t \r \n \\ \"` and refuses the rest at parse time (`edn.rs:595-604`,
`parse.rs:317`); `edn_codec::write_str` and `unescape_str`
(`src/edn_codec.rs:6-19`, `:202-220`) use the same five for journals and
artifacts; the klisp-spec runner decodes `signature?`, `refused?`, and
`testing` label arguments itself (`klisp-spec/src/literal.rs:22`,
`klisp-spec/src/placement.rs:206`) while `is=` and `closure.rs`
`include_target` read raw text (`klisp-spec/src/closure.rs:111`).
`format_syntax` has its own raw `write_str` (`src/syntax.rs:1048-1052`).
One `ARTIFACT_VERSION` (`src/artifact.rs:32`) gates both compiled-function
artifacts and `IoCache` snapshots (`:1601`, `:2920`).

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
4. **Artifact version 2; separate `CACHE_VERSION = 1`.** `ARTIFACT_VERSION`
   becomes 2 for compiled-function artifacts, so every stored artifact
   fails with `ArtifactError::UnsupportedVersion(1)` and hosts re-declare
   from `artifact_expanded_text`; a stored value and its re-declared source
   can never disagree. `IoCache` snapshots move to their own
   `CACHE_VERSION = 1` constant and stay at version 1: snapshots for
   programs without escaped literals keep resuming cleanly, while snapshots
   for programs with escaped literals already miss on `chunks_digest` and
   fall back to journal replay.
5. **One decoder.** klisp-spec's local decoder in `literal.rs` (and its
   caller in `placement.rs`) is removed, the raw-escape `TODO` in
   `closure.rs` and the raw-vs-decoded caveat in `klisp-spec/src/lib.rs`
   are dropped, and the escaped-include contract test in
   `klisp-spec/tests/deftest.rs` is updated to match decoded paths.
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
- Keep `IoCache` snapshots sharing `ARTIFACT_VERSION = 2`: rejects every
  stored snapshot on upgrade with `UnsupportedVersion(1)` even for programs
  with no string escapes, when `chunks_digest` already guards affected ones.

## Consequences

- Every stored artifact must be re-declared, including those without
  escapes.
- A journal recorded from a program whose command arguments came from an
  escaped literal fails replay against the re-declared program with
  "arguments diverged from journal" (`src/io.rs:1529`, `:1572`).
- A multi-line literal keeps its value, but its `:expanded` text now writes
  the newline as `\n`.
- Scripts that relied on the backslash staying in the text change meaning.
- `Value` display still uses Rust `Debug` (`src/value.rs:1497`), a third
  escaping style; this ADR does not change it.

## Measurement plan

Commands, each run as `nix develop -c <command>`:

```sh
cargo fmt -- --check
cargo fmt --manifest-path klisp-spec/Cargo.toml -- --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --all-features -- -D warnings
cargo clippy --manifest-path klisp-spec/Cargo.toml --all-targets --all-features -- -D warnings
cargo test
cargo test --all-features
cargo test --doc --all-features
cargo test --manifest-path klisp-spec/Cargo.toml --all-features
```

- Formatting and lints: the first five exit 0.
- Decoding: the zero-feature run passes tests that each of the five
  escapes yields its character (`"a\"b"` has length 3, `"\t"` is a tab),
  `\u`, `\b` and `\q` are refused, and a script `"a\nb"` equals host text
  with a real newline.
- Printing: tests show `format_syntax` of each escaped literal re-parses to
  the same value and `syntax/text` of an escaped literal is unchanged from
  its source.
- Artifacts: the all-features run passes tests that a version 1
  compiled-function artifact fails with `UnsupportedVersion(1)`, a version 1
  `IoCache` snapshot continues to load (and falls back to replay on
  `chunks_digest` mismatch), and `artifact_expanded_text` of a version 1
  artifact still returns its source.
- Spec runner: the klisp-spec run passes with `literal.rs` holding no
  decoder (`rg -n 'fn unescape' klisp-spec/src` prints nothing) and an
  `is=` spec comparing an escaped literal.
- Docs: the doctest run passes with the escape table in
  `docs/guide/language.md`.

## Tasks

- [ ] T1 Decode the five reader escapes (`\t`, `\r`, `\n`, `\\`, `\"`) when building `SyntaxKind::Str` in `src/syntax.rs` (keeping `\u`, `\b`, `\f` and octal refused), print strings in `format_syntax` through `edn_codec::write_str` (removing its raw `write_str`), and migrate `klisp-spec` to the single decoder: remove `unescape` from `klisp-spec/src/literal.rs` and its caller in `placement.rs`, drop the raw-escape `TODO` in `closure.rs` and raw-vs-decoded caveats in `klisp-spec/src/lib.rs`, update the escaped-include contract test in `klisp-spec/tests/deftest.rs`, and add decoding, printing and `is=` escaped-literal tests
- [ ] T2 Bump `ARTIFACT_VERSION` from 1 to 2 for compiled-function artifacts and split `IoCache` snapshots onto `CACHE_VERSION = 1` in `src/artifact.rs`, updating v1 corpus tests and adding tests for `UnsupportedVersion(1)` on v1 artifacts, v1 `IoCache` loading and `chunks_digest` fallback, and `artifact_expanded_text` on v1 artifacts
- [ ] T3 Add the string escape table with doctested examples to `docs/guide/language.md` and record the 0.8.0 release note (artifact version bump and journal replay consequence) in the session handoff (after: T1, T2)
- [ ] G1 Formatting and lints: `cargo fmt -- --check`, `cargo fmt --manifest-path klisp-spec/Cargo.toml -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo clippy --manifest-path klisp-spec/Cargo.toml --all-targets --all-features -- -D warnings` all exit 0 under `nix develop -c` (after: T3)
- [ ] G2 Decoding and printing: `nix develop -c cargo test` passes tests that each of the five escapes yields its character (`"a\"b"` has length 3, `"\t"` is a tab), `\u`, `\b` and `\q` are refused, a script `"a\nb"` equals host text with a real newline, `format_syntax` of each escaped literal re-parses to the same value, and `syntax/text` of an escaped literal is unchanged from its source (after: T1)
- [ ] G3 Artifacts: `nix develop -c cargo test --all-features` passes tests that a v1 compiled-function artifact fails with `UnsupportedVersion(1)`, a v1 `IoCache` snapshot continues to load (and falls back to replay on `chunks_digest` mismatch), and `artifact_expanded_text` of a v1 artifact still returns its source (after: T2)
- [ ] G4 Spec runner: `nix develop -c cargo test --manifest-path klisp-spec/Cargo.toml --all-features` passes with `rg -n 'fn unescape' klisp-spec/src` printing nothing and an `is=` spec comparing an escaped literal (after: T1)
- [ ] G5 Docs: `nix develop -c cargo test --doc --all-features` passes with the escape table in `docs/guide/language.md` (after: T3)
