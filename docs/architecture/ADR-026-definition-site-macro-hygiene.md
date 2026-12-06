---
id: ADR-026
title: Definition-site macro hygiene via origin-tagged template symbols
status: implementing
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
identifier is a plain `SyntaxKind::Symbol(Arc<str>)` (`src/syntax.rs:387`) with
no record of whether it came from the caller, a module `defsyntax`, or a host
prelude. `src/lower.rs` lowers non-special-form symbols to `ast::Kind::Var`
(`src/lower.rs:1027`), and both `src/typer.rs` (`self.var`) and
`src/bytecode.rs` (`emit_expr` on `Kind::Var`) resolve them in the **caller's**
scope (`locals -> globals -> builtins -> commands`). A local `(let [some ...]
...)` or module `(def some ...)` can therefore hijack a prelude macro that
expands to a builtin or value-position name.

This gap forced `klisp-spec` (`ADR-023`) to rely on `Dialect::reserve_names`
for 22 names (10 DSL entry points plus 12 core/builtin names its prelude
templates expand to), and still leaves `STANDARD_PRELUDE` macros (`when_let`,
`if_let`, `as->`, `io/do`) vulnerable to caller shadowing in any dialect that
does not reserve those names.

## Decision

1. **Tag template-introduced symbols with their definition origin.** Carry a
   crate-internal `SymbolOrigin` on `Syntax` (`src/syntax.rs:366`, default
   `User`) and propagate it through `ast::Kind::Var` so `src/lower.rs`,
   `src/typer.rs`, and `src/bytecode.rs` all resolve symbols by origin:
   - `User`: written by the caller or substituted via `?pat`. Resolves as
     today: caller locals -> module `def`s -> builtins, host commands, and
     special forms.
   - `Module`: free symbol introduced by a module's own `defsyntax` template.
     Resolves in module scope (module `def`s -> builtins, host commands, and
     special forms), skipping caller `let`/`fn`/`loop`/`match` locals.
   - `Prelude`: free symbol introduced by a host prelude's `defsyntax`
     template. Resolves only in host scope (special forms -> builtins -> host
     commands -> prelude macros, never user `defsyntax`, user locals, or user
     module `def`s). Macro expansion enforces this too: a `Prelude`-tagged call
     head expands only against prelude `MacroDef`s (`user_source.is_none()`),
     so a user `defsyntax` cannot intercept a helper macro a prelude delegates
     to.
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
   `Dialect::reserve_names` remains `declare_module`-only (unchanged).
5. **Keep `Syntax` API and `expanded()` text clean.** `SymbolOrigin` is
   crate-internal (`pub(crate)`) on `Syntax`, so `SyntaxKind`, `parse_form`,
   and `format_syntax` stay unchanged (`parse_form` produces `Origin::User`;
   external code cannot construct `Syntax { kind, pos }` literally).
   `CompiledFn::expanded()` and `artifact_expanded_text` remain plain klisp
   text without origin markers, with a doc caveat noting that re-declaring
   `:expanded` of a function that shadows a builtin around a prelude macro
   call does not preserve origin tags.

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
- **Resolve `Prelude`-tagged macro calls in the combined macro table:** Leaves
  prelude macros vulnerable to a user `defsyntax` overriding a helper macro
  they delegate to.
- **Apply `Dialect::reserve_names` to `declare_with`:** Expands scope into
  single-function declarations when `reserve_names` is `modules`-gated and
  already documented as `declare_module`-only.
- **Emit synthetic origin markers in `CompiledFn::expanded()`:** Leaks an
  internal compiler concept into user-visible klisp source and would require
  public reader support for origin tags.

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

- **G1 (Zero-feature and all-features quality):** `cargo fmt -- --check`,
  `cargo fmt --manifest-path klisp-spec/Cargo.toml -- --check`,
  `cargo clippy --all-targets -- -D warnings`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and
  `cargo clippy --manifest-path klisp-spec/Cargo.toml --all-targets --all-features -- -D warnings`
  exit 0.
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
  `docs/guide/macros.md` documenting definition-site resolution and
  `CompiledFn::expanded()` / `artifact_expanded_text` documenting the
  plain-text origin caveat.

## Tasks

- [x] T1 Add crate-internal `SymbolOrigin` (`User`, `Module`, `Prelude`) on `Syntax` (`src/syntax.rs`), tag template-introduced free symbols in `src/macros.rs` (preserving `?pat` origins and binder alpha-renaming, and restricting `Prelude`-tagged call heads to prelude `MacroDef`s with `user_source.is_none()`), propagate origin through `ast::Kind::Var` (`src/ast.rs`, `src/lower.rs`), and resolve symbols by origin in `src/typer.rs` and `src/bytecode.rs`, with tests for prelude isolation (`when_let`, `if_let`, `as->`, `io/do`, prelude helper macro delegation) and module macro isolation
- [ ] T2 Narrow `klisp-spec` reservations (`klisp-spec/src/reserved.rs`, `klisp-spec/src/lib.rs`, `klisp-spec/tests/reserved.rs`) to only the 10 DSL entry points (`deftest`, `testing`, `is`, `signature?`, `refused?`, `runtime-error?`, `fails?`, `with-commands`, `with-stubs`, `with-fuel`), dropping the 12 core/builtin names, and add tests including a spec that binds a local `some` around `fails?` and `is` (after: T1)
- [ ] T3 Document definition-site macro resolution in `docs/guide/macros.md` and document the plain-text origin caveat on `CompiledFn::expanded()` and `artifact_expanded_text`, verified by `cargo test --doc --all-features` (after: T1)
- [ ] G1 Zero-feature and all-features quality: `cargo fmt -- --check`, `cargo fmt --manifest-path klisp-spec/Cargo.toml -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo clippy --manifest-path klisp-spec/Cargo.toml --all-targets --all-features -- -D warnings` exit 0 under `nix develop -c` (after: T2, T3)
- [ ] G2 Prelude isolation: `nix develop -c cargo test --all-features` passes tests showing that shadowing `some`, `let`, or `+` in a caller `let` or module `def` does not hijack `STANDARD_PRELUDE` macros (`when_let`, `if_let`, `as->`, `io/do`) (after: T1)
- [ ] G3 Module macro isolation: `nix develop -c cargo test --all-features` passes a test showing a module `defsyntax` calling a module helper `def` is not captured by a caller `let` of the same name, while its `?arg` still sees the caller's local (after: T1)
- [ ] G4 `klisp-spec` narrowed reservations: `nix develop -c cargo test --manifest-path klisp-spec/Cargo.toml --all-features` passes with only DSL entry names in `reserve_names`, including a spec that binds a local `some` around `fails?` and `is` (after: T2)
- [ ] G5 Docs: `nix develop -c cargo test --doc --all-features` passes with `docs/guide/macros.md` documenting definition-site resolution and `CompiledFn::expanded()` / `artifact_expanded_text` documenting the plain-text origin caveat (after: T3)
