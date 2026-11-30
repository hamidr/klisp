---
id: ADR-004
title: Standalone crate, Cargo-feature selection and host adapter boundary
status: implemented
date: 2026-11-24
status_date: 2026-11-30
summary: klisp is its own MIT crate; hosts pick features through Cargo features and wrap klisp in their own adapter crate
depends_on: []
supersedes: []
superseded_by: []
---

# ADR-004: Standalone crate, Cargo-feature selection and host adapter boundary

## Context

PRD-001 asks for klisp as its own crate that any host can
build, with each host choosing its features. The language originated as an
internal workspace crate. It depended on no other host crate, so extracting
it early cost least. Four things still tied it to the original host:

- The boundary type enum (`int`, `float`, `text`, `bool`) carried a
  host-specific name (`src/signature.rs`).
- `Role { Fn, Pred }` and the reserved heads in `src/lower.rs` were
  host-specific vocabulary (they leave the crate under ADR-002).
- Diagnostics named host-specific forms and declaration commands.
- `Cargo.toml` inherited the host workspace's version, license (Apache-2.0),
  repository and `rust-version = "1.98"`.

The reader needs `clojure-reader`'s `unstable` feature: the `parse` module,
whose `Span`s give diagnostics their line and column (`lower.rs:5`), is
public only under it (`clojure-reader` `src/lib.rs:23`), so the exact
`=0.7.1` pin is deliberate. `cargo-hack` 0.6.46 and `cargo-msrv` 0.19.6 are
in nixpkgs.

## Decision

1. **Standalone crate.** `klisp` is its own repository and crate, licensed
   MIT like BLisp, keeping BLisp's `LICENSE-BLISP` and the `NOTICE`. The
   code enters as one import commit, where klisp's history begins.
2. **Neutral boundary.** The boundary type enum is named `BoundaryType` and
   stays fixed (scalars for parameters; scalars or their option for results)
   until a host needs more. Language-level spelling hints (`to-float`
   -> `to_float`) stay; host-specific declaration hints move to the host.
3. **Feature selection by Cargo features.** `modules`, `macros`, `include`,
   `io` and `fs-loader` are Cargo features; a host compiles in only what
   it enables. Without `modules`, a source is exactly one function, as
   today.
4. **Host adapter boundary.** An embedding host keeps its own thin adapter
   crate over klisp: it depends on klisp with `default-features = false`
   plus the features the host uses, maps the host's types, owns the host's
   diagnostics, and refuses forms the host does not allow.
5. **Toolchain.** A `flake.nix` built on flake-parts provides the dev shell
   (stable Rust, nightly for `cargo fuzz`, `cargo-hack`, `cargo-msrv`); the
   crate still builds with plain `cargo`. The docmeta tools are not in the
   public shell: they come from the maintainer's own Nix configuration, and
   the maintainer regenerates `docs/TRACKER.md`.
6. **MSRV.** Measured once with `cargo msrv` and declared in
   `rust-version`; after that, no release requires a compiler newer than
   stable minus two releases.

### Rejected alternatives

- **Making it generic inside the original host workspace, splitting later**:
  the project starts standalone now; a host develops against it with a
  `[patch]` path override when needed.
- **Hosts depending on klisp directly without an adapter**: host-specific
  feature choices and diagnostics would leak into klisp or scatter across
  host crates.
- **Feature switches in the `Dialect` at run time**: every host carries
  code for features it never enables.
- **Cargo features plus `Dialect` switches**: two places to look for one
  choice.
- **Configurable boundary types now**: the axis of variation is not yet
  established.
- **Apache-2.0 or MIT/Apache dual license**: MIT matches the BLisp code it
  derives from.
- **Keeping the internal host crate name**: the crate is host-neutral.
- **Importing with history (subtree split)**: the carried commits cite
  external document numbers, which collide with klisp's own.
- **Nix flake as the only entry point**: contributors would need Nix to
  build an open-source library.
- **rustup only**: leaves the repo outside the flake-managed workflow.
- **Publishing the docmeta tools as a klisp flake input**: puts a personal
  tool under public maintenance.
- **The private Nix configuration as a flake input**: `nix develop` would
  fail for anyone without access.
- **Keeping `rust-version = "1.98"`**: excludes users a few releases
  behind for no measured reason.
- **Tracking the latest stable**: every release can break downstream builds.

## Consequences

- Cargo features are additive and unify across a dependency graph: if any
  other crate in a host's build enables a klisp feature, the host's build has
  it too, so a host adapter's refusals carry the host's policy, not the
  absent feature.
- Every feature combination needs its own build in CI.
- Host-specific language wrappers become thin adapters while the language
  core, tests and fuzz target live in klisp.
- `clojure-reader` stays pinned to `=0.7.1` with `unstable`: an unstable API
  may change in any release, so downstream users inherit the exact pin.
- "klisp" is already used by Andres Navarro's interpreter for the Kernel
  Lisp dialect and by an unrelated Lisp written in Ink
  (`thesephist/klisp`). The crates.io name is free (`/api/v1/crates/klisp`
  returns 404, 2026-11-24), and GitHub repository names are per owner.

## Measurement plan

Run from the klisp repository root. A `cargo test <filter>` gate passes
only if it runs at least one test.

- **Standalone**: `cargo tree --edges normal --depth 1` lists only
  `clojure-reader`; `src/` contains no host-specific references.
- **Ported behavior**: the full language and diagnostic test suite passes:
  `cargo test` exits 0.
- **Feature combinations**: `cargo hack test --feature-powerset` (from the
  dev shell) passes for every combination, and
  `cargo test --no-default-features` accepts exactly one function per
  source.
- **Toolchain**: `nix flake check` passes, and outside the dev shell plain
  `cargo test` passes on the pinned stable toolchain.
- **MSRV**: `cargo msrv verify` (from the dev shell) passes on the declared
  `rust-version`.
- **Packaging**: `cargo package --list` includes `LICENSE`, `LICENSE-BLISP`
  and `NOTICE`; `cargo publish --dry-run` passes (no publish).

## Tasks

- [x] T1: Import standalone crate with MIT license, `LICENSE-BLISP`, `NOTICE`, `BoundaryType`, Cargo feature flags, and `flake.nix`.
- [x] G1: Verify standalone dependencies, absence of host-specific references in `src/`, feature combinations, `nix flake check`, and `cargo publish --dry-run`.
