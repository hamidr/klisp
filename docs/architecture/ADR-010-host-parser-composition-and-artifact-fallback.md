---
id: ADR-010
title: Host parser composition, pre-expansion form inspection, and version-agnostic artifact fallback
status: implementing
date: 2026-11-30
status_date: 2026-11-30
summary: Add scan_balanced_form, inspect_form, Dialect::forbid_user_macros, Diagnostic offset framing, and artifact_expanded_text
depends_on: [ADR-002, ADR-004, ADR-006]
supersedes: []
superseded_by: []
---

# ADR-010: Host parser composition, pre-expansion form inspection, and version-agnostic artifact fallback

## Context

`klisp` is designed to be embedded inside host languages and query parsers.
Reviewing embedding host requirements against `klisp`'s public API (`src/lib.rs`,
`src/syntax.rs`, `src/diag.rs`, `src/artifact.rs`) exposes four composition gaps
at the host boundary:

1. **Balanced-form prefix scanning and pre-expansion inspection.** When an outer
   parser (such as a PEG/pest grammar or statement splitter) embeds a `klisp`
   form inside a larger statement (`+#fn tier (fn [score] ...).`), or when a
   host adapter validates a captured slice before macro expansion, the host
   needs to:
   - scan one balanced s-expression prefix from a `&str` (correctly respecting
     klisp string escapes `\"`, character literals `\(` / `\.` / `\space`, and
     `;` line comments) and report actionable unbalanced-delimiter errors with
     exact 1-based `(line, col)` positions, and
   - inspect the top-level form's head symbol (`"fn"`, `"pred"`, reserved role
     heads, or unknown heads) and detect any `defsyntax` before macro expansion
     runs, without depending on `clojure-reader` directly.
2. **Forbidding user macros while keeping host prelude macros.** With the
   `macros` feature enabled, `declare_with` currently allows user declarations
   to define their own `(defsyntax ...)` forms (`src/syntax.rs:266`). Hosts
   that use `macros` only to define role preludes (`pred`, `action`) need a
   `Dialect` switch to refuse `defsyntax` in user-supplied declaration source.
3. **Host coordinate-frame diagnostic offsetting.** `Diagnostic::pos` reports
   1-based `(line, col)` relative to the klisp source slice (`src/diag.rs:5`).
   When a klisp form starts at `(base_line, base_col)` inside a multi-statement
   host request, the host must translate `Pos` into the outer request's line
   and column while still rendering the caret excerpt against the body line.
4. **Version-agnostic `:expanded` extraction from stored artifacts.**
   `CompiledFn::from_artifact_text_with` rejects any `:version` other than
   `ARTIFACT_VERSION` with `ArtifactError::UnsupportedVersion(v)`
   (`src/artifact.rs:696`). When a host upgrades its `klisp` pin across an
   artifact version bump, it needs a public function in `klisp` to extract the
   macro-free `:expanded` source string from the stored artifact text regardless
   of `:version` so it can recompile without parsing `klisp`'s artifact layout
   itself.

## Decision

1. **Balanced prefix scanner and pre-expansion form inspector (`src/syntax.rs`, `src/lib.rs`).**
   - Expose `pub fn scan_balanced_form(input: &str, limits: SourceLimits) -> Result<usize, Diagnostic>`:
     scans one balanced klisp form from the start of `input` (skipping leading
     whitespace and `;` comments, handling `"..."` string escapes and `\c` /
     `\space` character literals, and enforcing `limits.max_bytes` and
     `limits.max_nesting`). Returns the byte index immediately after the first
     balanced form, or a `Diagnostic` with the exact 1-based `Pos` of an
     unclosed opener, an unmatched closer, an unterminated string, or an empty
     input.
   - Expose `pub struct FormInfo { pub head: Option<String>, pub head_pos: Pos, pub form_pos: Pos, pub has_defsyntax: bool, pub byte_len: usize }`
     and `pub fn inspect_form(source: &str, limits: SourceLimits) -> Result<FormInfo, Diagnostic>`:
     parses `source` under `limits` and returns the leading list head symbol (if
     the form is a non-empty list `(head ...)`), its position, whether any top-level or nested list in
     `source` is headed by `defsyntax`, and the consumed byte length.
2. **`Dialect::forbid_user_macros` (`src/lib.rs`, `src/syntax.rs`, `src/module.rs`).**
   - Under `#[cfg(feature = "macros")]`, add `pub fn forbid_user_macros(mut self, forbid: bool) -> Self`
     (and `pub fn user_macros_forbidden(&self) -> bool`) on `Dialect`.
   - When `forbid_user_macros(true)` is set on `Dialect`, `Dialect::prelude`
     macros still expand as usual, but any `(defsyntax ...)` appearing in the
     user declaration source (top-level or nested inside a body) is refused
     before expansion with a placed `Diagnostic` (`"defsyntax is not allowed in
     declarations"`).
3. **Host coordinate-frame offsetting on `Pos` and `Diagnostic` (`src/ast.rs`, `src/diag.rs`).**
   - Add `pub fn offset_by(self, base_line: u32, base_col: u32) -> Pos` on `Pos`:
     - If `self.line <= 1`, returns `Pos { line: base_line.max(1), col: base_col.max(1).saturating_add(self.col.saturating_sub(1)) }`.
     - If `self.line > 1`, returns `Pos { line: base_line.max(1).saturating_add(self.line - 1), col: self.col }`.
   - Add `pub fn with_base_pos(self, base_line: u32, base_col: u32) -> Diagnostic`
     and `pub fn render_with_base(&self, header: &str, source: &str, base_line: u32, base_col: u32) -> String`
     on `Diagnostic`, formatting `<header>, line <L>, col <C>: <message>` at
     the host-offset position `<L>, <C>` while slicing the offending line and
     caret at the body-local `self.pos` in `source`.
4. **Version-agnostic `:expanded` artifact extractor and `IoCache::from_text_with` (`src/artifact.rs`, `src/io.rs`, `src/lib.rs`).**
   - Expose `pub fn artifact_expanded_text(text: &str) -> Result<String, ArtifactError>`
     and `pub fn artifact_expanded_text_with(text: &str, limits: SourceLimits) -> Result<String, ArtifactError>`:
     parses the root artifact EDN map under `limits`, verifies that `:version`
     is an integer (without requiring `:version == ARTIFACT_VERSION`), and
     extracts the `:expanded` string field.
   - Under `#[cfg(feature = "io")]`, expose
     `IoCache::from_text_with(text: &str, limits: SourceLimits) -> Result<Self, ArtifactError>`
     alongside `CompiledFn::from_artifact_text_with` and `Journal::from_text_with`.

### Rejected alternatives

- **Requiring host adapters (`knot-lisp`) to depend on `clojure-reader` directly
  to inspect heads or scan balanced forms**: leaks `klisp`'s internal reader
  pin (`=0.7.1` with `unstable`) into every embedding host crate.
- **Having host adapters regex-parse `:expanded` out of artifact text**: couples
  hosts to `klisp`'s internal EDN field layout and string escaping rules.

## Consequences

- An embedding host such as `knot-lisp` or `knot-parser` can scan balanced
  `klisp` forms, inspect role heads (`fn`, `pred`, reserved/unknown heads),
  forbid user `defsyntax`, offset diagnostics into multi-statement request
  coordinates, and fall back to `:expanded` on artifact version bumps using
  `klisp`'s public API alone.
- `klisp` remains a single-dependency crate (`clojure-reader` only).

## Measurement plan

Run from the klisp repository root. A `cargo test <filter>` gate passes only if
it runs at least one test.

- **Balanced scanning & form inspection**:
  `cargo test --all-features host_parser_composition` verifies
  `scan_balanced_form` (across strings with `\"` and `.`, character literals
  `\(` / `\.` / `\space`, `;` comments, trailing host text like `.`, and
  unbalanced openers/closers) and `inspect_form` (reporting `head`, `head_pos`,
  and `has_defsyntax` on top-level and nested forms).
- **Forbidding user macros & diagnostic coordinate offsetting**:
  `cargo test --all-features host_dialect_and_diagnostics` verifies
  `Dialect::forbid_user_macros(true)` allowing prelude macros (`pred`) while
  refusing top-level and nested `defsyntax` in user source, and verifies
  `Pos::offset_by` / `Diagnostic::render_with_base` producing exact host
  request `(line, col)` headers and body caret excerpts.
- **Version-agnostic artifact `:expanded` fallback**:
  `cargo test --all-features artifact_version_fallback` verifies that an
  artifact with `:version 999` or `:version 0` fails `from_artifact_text_with`
  with `ArtifactError::UnsupportedVersion`, succeeds with
  `artifact_expanded_text_with`, and recompiles via `declare` to an identical
  `Signature` and call outcome.

## Tasks

- [x] T1 Add `scan_balanced_form`, `FormInfo`, `inspect_form`, `Dialect::forbid_user_macros`, `Pos::offset_by`, `Diagnostic::with_base_pos` / `render_with_base`, `artifact_expanded_text` / `artifact_expanded_text_with`, `IoCache::from_text_with`, user-facing `README.md` docs, and unit tests (`src/syntax.rs`, `src/ast.rs`, `src/diag.rs`, `src/artifact.rs`, `src/io.rs`, `src/lib.rs`, `src/module.rs`, `README.md`).
- [ ] G1 Run `cargo test --all-features host_parser_composition`, `cargo test --all-features host_dialect_and_diagnostics`, and `cargo test --all-features artifact_version_fallback` and verify all three gates pass (after: T1).
