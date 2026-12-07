---
id: ADR-029
title: Order-independent helper compilation and compile-time Diagnostic source attribution
status: implementing
date: 2026-12-07
status_date: 2026-12-07
summary: Add declare_with_helpers and Diagnostic.source for order-independent helper builds and include error attribution
depends_on: [ADR-003, ADR-010, ADR-022, ADR-027]
supersedes: []
superseded_by: []
---

# ADR-029: Order-independent helper compilation and compile-time Diagnostic source attribution

## Context

Catalog-backed hosts that store user functions individually currently compile a
function against catalog helpers by concatenating synthetic `(def target ...)`
and `(def helper ...)` forms into one module string for `declare_module` and
manually shifting diagnostic line numbers back (`PRD-003-host-embedding-ergonomics`).
Even `declare_module` with `include` (`ADR-003-modules-def-and-include`) loses
compile-time source attribution today.

Inside `klisp`, `compile_collected` (`src/module.rs:555-720`) already collects
`RawForm { source_name, form }`, compiles definitions in arbitrary order with
mutual recursion via Tarjan SCCs in `typer::check_module_defs`
(`src/typer.rs:641-690`), and attaches `def_sources` to bytecode so runtime
`CallError::Body { source }` reports the failing source. Compile-time
attribution is missing only because:

1. `Diagnostic` (`src/diag.rs:5-8`) carries `pub message: String` and
   `pub pos: Option<Pos>` with no source name.
2. `collect_source`, `compile_collected`, and `typer::check_module_defs`
   (including `TypeError` and deferred `Checker.constraints`) drop
   `source_name` when constructing `Diagnostic`.
3. There is no public entrypoint to compile a single target function alongside
   named in-memory helper functions without wrapping each in `(def ...)`.

## Decision

Extend `Diagnostic` with optional source attribution and expose
`declare_with_helpers` over the existing `compile_collected` pipeline:

1. **Source attribution on `Diagnostic` (`src/diag.rs`, `0.9.0` minor bump).**
   - Add `pub source: Option<String>` to `Diagnostic` (matching
     `CallError::Body { source }`) and
     `pub fn with_source(mut self, source: impl Into<String>) -> Self`
     (matching `Diagnostic::with_base_pos` in `src/diag.rs:44`). Existing
     `render` and `render_with_base` methods stay unchanged.
   - Populate `Diagnostic.source` as:
     - `Some(source_name)` for errors in `declare_with_helpers` (naming `name`,
       `helper_name`, or an `include` target), `declare_module` (naming the
       module or an `include` target), and `include`d files in `declare_with`
       and `free_symbols`.
     - `None` for single-source `declare`, `declare_with` and `free_symbols`
       (error in the main body), `parse_form`, and `scan_balanced_form`.
2. **Public entrypoint (`src/module.rs`, `src/lib.rs`, `#[cfg(feature = "modules")]`).**
   - Expose:
     `pub fn declare_with_helpers<'a, I>(dialect: &Dialect, name: &str, source: &str, helpers: I) -> Result<CompiledFn, Diagnostic>`
     where `I: IntoIterator<Item = (&'a str, &'a str)>`.
   - `source` and each `helper_source` use the same single-function declaration
     shape as `declare_with` (a function/role form plus optional `include`,
     `deftype`, `defdata`, and `defsyntax` when enabled), each parsed in its
     own 1-based `(line, col)` coordinate frame without synthetic `(def ...)`
     wrapping.
   - Helpers may be supplied in arbitrary order and participate in `klisp`'s
     existing module cross-call and mutual-recursion rules (`scc_order`).
   - Polymorphic helpers are permitted (matching private helpers in
     `declare_module`); the target `name` must produce a valid host `Signature`
     (otherwise compilation returns `Err(Diagnostic)` attributed to `name`).
   - Duplicate names (two helpers with the same name, or a helper sharing
     `name`) are rejected with a `Diagnostic`.
   - Enforce `dialect.source_limits` (cumulative byte cap across target,
     helpers, and `include`s), `dialect.expansion_limits`,
     `dialect.forbid_user_macros`, and `dialect.reserve_names` (including
     `name`, every `helper_name`, and all binders). Shared `include`d types and
     macros follow `declare_module`'s deduplication and conflict rules.
3. **End-to-end source propagation (`src/module.rs`, `src/typer.rs`).**
   - Tag parse, `include`, macro-expansion, duplicate-definition, reservation,
     and lowering errors in `collect_source` and `compile_collected` with the
     originating `source_name`.
   - Propagate `source_name` through `typer::check_module_defs` by tagging
     `TypeError`, `ClassConstraint`, and `PartialConstraint` (`src/typer.rs:142-145`)
     with the originating def's index so immediate checks (`:728-735`),
     `generalize_scc` (`:738-744`), and `instantiate_for_export` (`:750`) all
     carry the exact `source_name` and local `pos`.

### Rejected alternatives

- **`declare_module_sources` accepting multi-`def` strings**: still forces
  hosts to wrap every catalog function in synthetic `(def name ...)` text,
  shifting line-1 columns or adding wrapper lines.
- **Separate `SourceDiagnostic` wrapper error**: avoids the `0.9.0` struct-
  literal breaking change on `Diagnostic`, but leaves `declare_module` +
  `include` without compile-time source attribution and splits error types.
- **Requiring topological helper ordering from the host**: duplicates graph
  sorting that `typer::check_module_defs` already performs and prevents mutual
  recursion across helpers.

## Consequences

- Hosts retire synthetic `(def ...)` splicing and manual line-offset shifting;
  diagnostics carry exact 1-based local `(line, col)` and `source` for target,
  helpers, and `include`d files alike.
- `declare_module` + `include` automatically gains compile-time source
  attribution through the same shared path.
- Adding `pub source: Option<String>` to `Diagnostic` is a breaking change for
  downstream code constructing `Diagnostic { message, pos }` as a struct
  literal; it ships in `0.9.0` and will be documented in `docs/guide/upgrading.md`.
- `declare_with_helpers` shares bytecode chunks across target and helpers just
  like `declare_module`, so runtime `CallError::Body { source }` matches
  compile-time `Diagnostic.source`.

## Measurement plan

Run from the `klisp` repository root inside `nix develop -c ...`. A
`cargo test <filter>` gate passes only if it runs at least one test.

- **Helper compilation and attribution**: `cargo test --all-features helper_compilation`
  verifies:
  - arbitrary helper ordering, transitive calls, mutual recursion, and
    polymorphic helpers compile and execute cleanly;
  - parse, macro-expansion, lowering, immediate type, and deferred constraint
    errors in target, helpers, and `include`d files report exact 1-based local
    `pos` and matching `Diagnostic.source`;
  - duplicate names, reserved target/helper names, `forbid_user_macros`, and
    non-boundary target signatures fail with attributed `Diagnostic`s;
  - `declare_module` + `include` type errors also populate `Diagnostic.source`,
    while plain `declare` / `declare_with` errors keep `source == None`.
- **Feature matrix and docs**: `cargo test --no-default-features`,
  `cargo test --features modules`, `cargo test --all-features`,
  `cargo test --doc --all-features`, and
  `cargo test --manifest-path klisp-spec/Cargo.toml --all-features` all pass.
- **Static checks**: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and
  `docmeta-check docs` all pass cleanly.

## Tasks

- [x] T1 Add `pub source: Option<String>` and `with_source` to `Diagnostic` (`src/diag.rs`) and propagate `source_name` through `collect_source`, `parse_declaration_with_includes`, `compile_collected` (`src/module.rs`), and `typer::check_module_defs` (`src/typer.rs`) for `declare_module`, `declare_with`, and `free_symbols` includes with tests
- [x] T2 Expose `klisp::declare_with_helpers` (`src/module.rs`, `src/lib.rs`, `#[cfg(feature = "modules")]`) over `compile_collected` with `helper_compilation` tests, rustdoc, guide docs, and `0.9.0` `Diagnostic.source` note in `docs/guide/upgrading.md` (after: T1)
- [ ] G1 Helper compilation and attribution: `cargo test --all-features helper_compilation` runs at least one test and passes (after: T2)
- [ ] G2 Feature matrix and docs: `cargo test --no-default-features`, `cargo test --features modules`, `cargo test --all-features`, `cargo test --doc --all-features`, and `cargo test --manifest-path klisp-spec/Cargo.toml --all-features` all pass (after: T2)
- [ ] G3 Static checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --all-targets --all-features -- -D warnings`, and `docmeta-check docs` all pass (after: T2)
