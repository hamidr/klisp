---
id: ADR-028
title: Dialect-aware free-symbol discovery via permissive lowering
status: implementing
date: 2026-12-07
status_date: 2026-12-07
summary: Add klisp::free_symbols reusing Lower in permissive mode to report unbound value symbols without scope-walker drift
depends_on: [ADR-002, ADR-010, ADR-020, ADR-021, ADR-022, ADR-026]
supersedes: []
superseded_by: []
---

# ADR-028: Dialect-aware free-symbol discovery via permissive lowering

## Context

Catalog-backed hosts that store user functions individually need to know which
other catalog helpers a function references so they can bundle transitive
helper closures, reject cycles, and block dropping referenced helpers
(`PRD-003-host-embedding-ergonomics`). Without a `klisp` query, hosts write
their own S-expression parser and scope walker, which silently drifts whenever
`klisp` adds binding or reader forms (`recover`, `#_` discards, `{:keys [...]}`,
`defdata`, `defsig`, or prelude macros).

Inside `klisp`, `Lower` (`src/lower.rs:1414-1560`) already tracks local scopes
(`locals: Vec<(Arc<str>, SymbolOrigin)>`) across every binding form, lowers
all special forms into dedicated AST nodes (never `Kind::Var`), resolves
in-scope `defdata` constructors into `Kind::Variant`, ignores unevaluated
arguments of `syntax/text` and `syntax/line`, and distinguishes
`SymbolOrigin::Prelude` from user symbols (`ADR-026-definition-site-macro-hygiene`).

However, running `Lower` directly on a single catalog function fails when the
function references a `deftype` or `defdata` defined outside that single source:

- Unknown `^MyType` and compound hints (such as `^(list MyType)`) fail in
  `resolve_alias` (`src/lower.rs:414`) and `resolve_symbol_hint`
  (`src/lower.rs:1125-1152`, called from both `parse_hint` at `:1261` and
  `items` at `:1308`).
- Unknown `ExternalEnum/Tag` patterns in `match` and `recover` fail in
  `pattern` (`src/lower.rs:2235-2285`) and `list_pattern`
  (`src/lower.rs:2451-2498`).

## Decision

Expose `klisp::free_symbols` grounded directly in `klisp`'s own macro expansion
and `Lower` pipeline, adding a permissive type/pattern mode to `Lower` so
discovery reuses the exact binder and hygiene rules without duplicating them:

1. **Public API (`src/lib.rs`, all feature builds).**
   - Expose `pub fn free_symbols(dialect: &Dialect, source: &str) -> Result<BTreeSet<String>, Diagnostic>`.
   - Available in zero-feature builds as well as any combination of `macros`,
     `include`, `io`, `pipe`, and `modules`.
   - Accepts the same single-function declaration input shape as
     `declare_with` (a function or role form plus optional `include` and
     `defsyntax` when those features are enabled).
2. **Dialect policy during discovery.**
   - Enforce `dialect.source_limits`, `dialect.expansion_limits` (`macros`),
     `dialect.forbid_user_macros` (`macros`), and `dialect.loader` (`include`),
     matching `declare_with`.
   - Skip `dialect.reserve_names` enforcement: discovery is read-only analysis,
     not declaration.
3. **Permissive lowering mode (`src/lower.rs`).**
   - Add an internal permissive mode on `HintEnv` and `Lower` used only by
     `free_symbols` (normal `declare_with` and `declare_module` remain strict):
     - Unresolved `^MyType` hints resolve to a placeholder `Hint::Unit` instead
       of returning an error.
     - Unresolved `ExternalEnum/Tag` patterns in `match` / `recover` lower as a
       wildcard (for unit patterns) or lower and bind their inner payload
       pattern (for `(ExternalEnum/Tag pat)` patterns) so variables bound
       inside the payload are tracked in `locals`.
   - Collect every lowered `SyntaxKind::Symbol(name)` that is not bound in
     `locals`, does not have `SymbolOrigin::Prelude`, and was not lowered as an
     in-scope `defdata` constructor (`Kind::Variant`).
4. **Deterministic exclusion set and self-calls.**
   - Subtract `builtin_names()`, `dialect.commands` (`io`), and
     `dialect.pipe_sources` (`pipe`) from the collected symbols. (Special forms
     are already excluded because `Lower` lowers them into AST nodes rather
     than `Kind::Var`.)
   - Keep self-recursive function calls in the returned `BTreeSet<String>` raw;
     catalog hosts filter out the function's own declaration name if desired.
   - Return value/function symbols only; type-name dependency discovery is not
     part of this API.

### Rejected alternatives

- **Separate expanded-`Syntax` scope walker**: duplicates every binding rule in
  `src/lower.rs` (`fn`, `let`, `loop`, `match`, `recover`, `{:keys [...]}`,
  destructuring, `syntax/text`) and will drift as `klisp` evolves.
- **Returning a structured `{ values, types }` result**: adds premature API
  surface when current catalog hosts need value/helper closure discovery only.
- **Accepting multi-`def` module sources**: catalog hosts store and query one
  function at a time; module sources already resolve cross-calls internally.
- **Enforcing `reserve_names` during discovery**: couples read-only dependency
  analysis to declaration-time naming policy.

## Consequences

- Zero scope-walker duplication: every future binding form added to `Lower`
  automatically participates in `free_symbols`.
- Strict compilation (`declare_with`, `declare_module`) is completely unchanged;
  permissive hint/pattern handling is isolated to the internal discovery path.
- In expression position, a bare unknown `ExternalEnum/Tag` symbol (where
  `ExternalEnum` is not in scope via `include`) is indistinguishable from a
  namespaced helper function name like `billing/tax` and is returned in the
  free-symbol set; hosts resolve the set against their function catalog.
- Hosts get exact parse, `include`, and macro-expansion diagnostics on malformed
  input, while unresolved external `^MyType` annotations and external variant
  patterns do not abort discovery.

## Measurement plan

Run from the `klisp` repository root inside `nix develop -c ...`. A
`cargo test <filter>` gate passes only if it runs at least one test.

- **Core discovery and exclusions**: `cargo test free_symbols` (default build)
  and `cargo test --all-features free_symbols` verify:
  - local bindings across `fn`, `let`, `loop`/`recur`, `match`, `recover`,
    destructuring, and `{:keys [...]}` are excluded;
  - `builtin_names()`, `special_forms()`, `Dialect` commands (`io`), `Dialect`
    pipe sources (`pipe`), in-scope `defdata` constructors (`include`),
    unevaluated `syntax/text` / `syntax/line` forms, and `SymbolOrigin::Prelude`
    symbols from hygienic prelude macros (`macros`) are excluded;
  - free helper references and self-recursive calls are returned deterministically;
  - unresolved bare `^MyType` and compound `^(list MyType)` hints as well as
    unknown `ExternalEnum/Tag` / `(ExternalEnum/Tag x)` patterns in `match` /
    `recover` do not fail and still bind `x` locally;
  - `forbid_user_macros` and `source_limits` / `expansion_limits` are enforced
    while `reserve_names` does not block discovery.
- **Feature matrix and docs**: `cargo test --no-default-features`,
  `cargo test --features macros`, `cargo test --features include`,
  `cargo test --all-features`, and `cargo test --doc --all-features` all pass.
- **Static checks**: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and
  `docmeta-check docs` all pass cleanly.

## Tasks

- [x] T1 Add permissive lowering mode to `HintEnv` and `Lower` (`src/lower.rs`) resolving unknown type hints to `Hint::Unit`, lowering unknown `ExternalEnum/Tag` unit/payload patterns while binding payload locals, and collecting unbound non-prelude non-constructor value symbols with unit tests
- [ ] T2 Expose `klisp::free_symbols` in `src/lib.rs` (all feature builds) enforcing dialect limits/macros/loader without `reserve_names`, subtracting builtins/commands/pipe sources while keeping self-calls raw, with feature-matrix tests, rustdoc, and `docs/guide/rust-api.md` updates (after: T1)
- [ ] G1 Core discovery and exclusions: `cargo test free_symbols` and `cargo test --all-features free_symbols` each run at least one test and pass (after: T2)
- [ ] G2 Feature matrix and docs: `cargo test --no-default-features`, `cargo test --features macros`, `cargo test --features include`, `cargo test --all-features`, and `cargo test --doc --all-features` all pass (after: T2)
- [ ] G3 Static checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --all-targets --all-features -- -D warnings`, and `docmeta-check docs` all pass (after: T2)
