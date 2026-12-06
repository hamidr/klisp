---
id: ADR-026
title: Definition-site macro hygiene via origin-tagged template symbols
status: proposed
date: 2026-12-06
status_date: 2026-12-06
summary: Free symbols in macro templates resolve at their definition origin, preventing caller shadowing from hijacking macros
depends_on: [ADR-002, ADR-003, ADR-023]
supersedes: []
superseded_by: []
---

# ADR-026: Definition-site macro hygiene via origin-tagged template symbols

## Context

`klisp` currently implements one-way macro hygiene (`src/macros.rs`): when a
`defsyntax` template introduces a local binder (`let`, `loop`, `fn`, `match`),
`hygiene_node` renames it to a fresh name (`tmp__m1`) so it cannot capture a
caller variable passed through a `?pat` argument.

Free symbols in a macro template are not protected. After expansion, every
identifier is a plain `SyntaxKind::Symbol(Arc<str>)` with no record of whether
it came from the caller, a module `defsyntax`, or a host prelude. `src/lower.rs`
therefore resolves template-introduced free names (`let`, `fn`, `some`, `+`,
`io/catch`, `io/then`, `spec/is`) in the caller's scope. A local `(let [some
...] ...)` or module `(def some ...)` silently hijacks any prelude macro that
expands to `some`.

This gap forced `klisp-spec` (`ADR-023`) to rely on `Dialect::reserve_names`
for 22 names (10 DSL entry points plus 12 core/builtin names its prelude
templates expand to), and still leaves `STANDARD_PRELUDE` macros (`when_let`,
`if_let`, `as->`, `io/do`) vulnerable to caller shadowing in any dialect that
does not reserve those names.

## Decision

1. **Tag template-introduced symbols with their definition origin.** Carry an
   internal `SymbolOrigin` on `Syntax` (default `User`):
   - `User`: written by the caller or substituted via `?pat`. Resolves as
     today: caller locals -> module `def`s -> builtins, host commands, and
     special forms.
   - `Module`: free symbol introduced by a module's own `defsyntax` template.
     Resolves in module scope (module `def`s -> builtins, host commands, and
     special forms), skipping caller `let`/`fn`/`loop`/`match` locals.
   - `Prelude`: free symbol introduced by a host prelude's `defsyntax`
     template. Resolves only in host scope (special forms -> builtins -> host
     commands -> prelude macros), skipping both caller locals and user module
     `def`s.
2. **Preserve caller syntax untouched.** Substituted `?pat` arguments keep
   their original `SymbolOrigin`, so caller expressions inside a macro call
   still see caller locals and module `def`s.
3. **Keep existing binder renaming.** Template-introduced binders continue to
   be alpha-renamed (`tmp__m1`) so nested expansions cannot collide with each
   other or with caller binders.
4. **Narrow `klisp-spec` reservations.** Once prelude templates resolve free
   names in `Prelude` scope, `klisp-spec` drops the 12 core/builtin names
   (`let`, `fn`, `def`, `!`, `some`, `io/*`, `syntax/*`) from its
   `reserve_names` list, keeping only the DSL entry points (`deftest`,
   `testing`, `is`, `signature?`, `refused?`, `runtime-error?`, `fails?`,
   `with-commands`, `with-stubs`, `with-fuel`) as an opt-in guard against
   adversarial specs overriding DSL keywords at the call site.
5. **Keep `Syntax` API clean.** `SymbolOrigin` is crate-internal (`pub(crate)`)
   so `SyntaxKind`, `parse_form`, and `format_syntax` stay unchanged.

### Rejected alternatives

- **Full sets-of-scopes (Racket model):** Unnecessary complexity because `klisp`
  has no local `let-syntax` or macro-defining-macros; three static origins cover
  every lexical tier in the language.
- **Keep `Dialect::reserve_names` as the only defense:** Forces every host
  prelude to forbid users from binding common local names like `some`, and
  leaves `STANDARD_PRELUDE` unprotected in default dialects.
- **Namespace-qualify prelude symbols in source text (Clojure syntax-quote):**
  `klisp` has no general namespace system for core builtins or special forms,
  and re-parsing qualified text would leak internal prefixes into diagnostics
  and `CompiledFn::expanded()`.

## Consequences

- Prelude macros (`STANDARD_PRELUDE`, `SPEC_PRELUDE`, and any host prelude)
  cannot be broken or hijacked by user `let`, `fn`, `match`, or `def` bindings.
- User `defsyntax` macros can call module helpers reliably even when invoked
  inside a `let` that shadows the helper name.
- Intentional anaphoric macros (referencing an unpassed caller local from a
  template) are not supported; callers must pass values explicitly as `?arg`.
- `CompiledFn::expanded()` prints plain text without origin tags, so
  re-declaring `expanded()` loses origin protection if the source actually
  shadowed a builtin inside a prelude macro call.

## Measurement plan

- **G1 (Zero-feature and all-features quality):** `cargo fmt --all -- --check`,
  `cargo clippy --all-targets -- -D warnings`, and
  `cargo clippy --all-targets --all-features -- -D warnings` exit 0.
- **G2 (Prelude isolation):** `cargo test --all-features` passes tests showing
  that shadowing `some`, `let`, or `+` in a caller `let` or module `def` does
  not hijack `STANDARD_PRELUDE` macros (`when_let`, `if_let`, `as->`, `io/do`).
- **G3 (Module macro isolation):** `cargo test --all-features` passes a test
  showing a module `defsyntax` calling a module helper `def` is not captured by
  a caller `let` of the same name, while its `?arg` still sees the caller's
  local.
- **G4 (`klisp-spec` narrowed reservations):** `cargo test --manifest-path
  klisp-spec/Cargo.toml --all-features` passes with only DSL entry names in
  `reserve_names`, including a spec that binds a local `some` around `fails?`
  and `is`.
- **G5 (Docs):** `cargo test --doc --all-features` passes with
  `docs/guide/macros.md` documenting definition-site resolution.

## Open questions

1. Should a prelude macro template also resolve *nested macro calls* (e.g.
   `SPEC_PRELUDE`'s `deftest` calling `spec/do`) only in prelude macro scope so
   a user `(defsyntax spec/do ...)` cannot intercept it during expansion?
2. Should `Dialect::reserve_names` also apply to `declare_with`, or remain
   `declare_module`-only once core names no longer need reserving?
3. Should `CompiledFn::expanded()` stay plain text (accepting that re-declaring
   `expanded()` of a shadowing program differs), or emit a note in its doc
   comment?
