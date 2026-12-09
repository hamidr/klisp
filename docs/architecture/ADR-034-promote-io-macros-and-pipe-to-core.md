---
id: ADR-034
title: Promote io, macros, and pipe to unconditional core features
status: implemented
date: 2026-12-09
status_date: 2026-12-09
summary: Make io, macros, and pipe unconditional in klisp and klisp-capi, keeping only modules, include, and fs-loader gated
depends_on: [ADR-004, ADR-031, ADR-033]
supersedes: []
superseded_by: []
---

# ADR-034: Promote io, macros, and pipe to unconditional core features

## Context

`klisp` currently gates six language and host capabilities behind Cargo
features (`Cargo.toml:12-19`): `macros`, `include`, `io`, `pipe`, `modules`,
and `fs-loader`. None of `io`, `macros`, or `pipe` add external crate
dependencies (`Cargo.toml:21-23` has only `clojure-reader` and `imbl` across
all features). Yet gating them scatters over 1,100 `#[cfg(feature = ...)]`
attributes across `src/`, `tests/`, `klisp-spec/`, and `klisp-capi/`, and
forces C/C++ hosts to regenerate `klisp.h` with `cbindgen` to enable `pipe`
(`klisp-capi/CMakeLists.txt:87-91`).

## Demand

Maintaining `io`, `macros`, and `pipe` as separate feature flags imposes high
conditional-compilation complexity without saving any dependencies, and hides
core language capabilities (`defsyntax`, host commands, `(pipe T)` blueprints)
behind opt-in flags. Evidence:
`rg -c 'feature = "(io|macros|pipe)"' src/ tests/ klisp-capi/ klisp-spec/`
reports over 1,100 gated sites across 75 files while `cargo tree --all-features`
adds zero dependencies over `--no-default-features`. Left unmet, every new
language or C-ABI change must maintain and test redundant feature matrices for
pure-Rust core code.

## Objective

Pass condition: `io`, `macros`, and `pipe` are always compiled in `klisp`,
`klisp-spec`, `klisp-lazyflow`, and `klisp-capi` with zero
`feature = "io"|"macros"|"pipe"` gates remaining in `Cargo.toml` or source
files; only `modules`, `include`, and `fs-loader` remain as Cargo features
(and `KLISP_FEATURE_MODULES`, `KLISP_FEATURE_INCLUDE`,
`KLISP_FEATURE_FS_LOADER` in `klisp-capi`). All Rust tests (`--no-default-features`
and `--all-features`), `klisp-spec`, `klisp-lazyflow`, `klisp-capi` Rust and
C/C++ ctest suites (including `pipe_app_cpp` in default builds), and header
drift checks pass. This satisfies the Demand by making core language features
unconditional while keeping module/filesystem loading optional.

## Decision

1. **Core crate (`klisp`).** Remove `io`, `macros`, and `pipe` from
   `Cargo.toml` `[features]`, keeping only `modules = []`, `include = []`, and
   `fs-loader = ["include"]`. Remove all `#[cfg(feature = "io"|"macros"|"pipe")]`
   attributes and dead `#[cfg(not(...))]` fallback branches across `src/`,
   `tests/`, `benches/`, and `examples/`.
2. **Spec harness (`klisp-spec` and `specs/`).** Remove `io`, `macros`, and
   `pipe` from `klisp-spec/Cargo.toml`, `requires.rs`, and `specs/*.spec.klisp`
   `(requires ...)` headers; keep only `modules`, `include`, and `fs-loader`.
3. **Stream driver (`klisp-lazyflow`) and fuzz crate (`fuzz`).** Drop the
   removed `pipe` / `io` feature requests from their `klisp` path dependencies.
4. **C ABI and C++ wrapper (`klisp-capi`).** Remove `io`, `macros`, and `pipe`
   from `klisp-capi/Cargo.toml`, `cbindgen.toml`, `build_info.rs`
   (`KLISP_FEATURE_BIT_IO`, `_MACROS`, `_PIPE`), `klisp.h`, and `klisp.hpp`.
   `klisp-capi` default features become `["modules", "include", "fs-loader"]`;
   the committed `include/klisp.h` now includes `io`, `macros`, and `pipe`
   unconditionally, and `pipe_app_cpp` builds and runs in default CMake builds.

### Rejected alternatives

- Removing all feature flags including `modules`, `include`, and `fs-loader`:
  keeps filesystem I/O (`fs-loader`) and multi-file module loading optional for
  sandboxed single-expression hosts.
- Keeping `(requires io|macros|pipe)` as no-ops in `klisp-spec`: leaves dead
  feature vocabulary in spec files that contradicts the crate manifest.

## Consequences

- `klisp` remains two runtime dependencies (`clojure-reader`, `imbl`) with no
  Tokio in core or `klisp-capi`.
- `klisp-capi` `klisp_features()` bitmask changes (only `MODULES`, `INCLUDE`,
  `FS_LOADER` bits remain); permissible under 0.x ABI policy.
- `KLISP_FEATURE_IO`, `KLISP_FEATURE_MACROS`, and `KLISP_FEATURE_PIPE` macros
  are removed from `klisp.h`; hosts no longer need `#ifdef` guards or custom
  `KLISP_FEATURES=pipe` builds to use them.

## Measurement plan

- G1 No remaining gates: `rg 'feature = "(io|macros|pipe)"' src/ tests/ benches/ examples/ klisp-capi/ klisp-spec/ klisp-lazyflow/`
  returns no matches.
- G2 Core tests: `cargo test --no-default-features` and
  `cargo test --all-features` pass.
- G3 Workspace crates: `cargo test --manifest-path klisp-spec/Cargo.toml` and
  `cargo test --manifest-path klisp-lazyflow/Cargo.toml` pass.
- G4 C ABI & C++ suite: `cargo test --manifest-path klisp-capi/Cargo.toml`,
  `cargo test --manifest-path klisp-capi/Cargo.toml --no-default-features`,
  `./klisp-capi/scripts/gen-header.sh --check`, and default CMake + ctest
  (including `pipe_app_cpp` and `pipe_app_cpp_noexcept`) all pass.

## Tasks

- [x] T1 Remove `io`, `macros`, and `pipe` features from `Cargo.toml`, `klisp-lazyflow/Cargo.toml`, `klisp-spec/Cargo.toml`, and `fuzz/Cargo.toml`
- [x] T2 Strip `io`, `macros`, and `pipe` `#[cfg]` gates from `src/`, `tests/`, `benches/`, and `examples/`
- [x] T3 Update `klisp-spec` and `specs/*.spec.klisp` to remove `io`, `macros`, and `pipe` from `(requires ...)`
- [x] T4 Remove `io`, `macros`, and `pipe` gates from `klisp-capi` (`src/`, `cbindgen.toml`, `include/klisp.h`, `include/klisp.hpp`, `tests/`, `examples/`, `CMakeLists.txt`, `README.md`)
- [x] G1 Verify zero remaining `feature = "(io|macros|pipe)"` occurrences
- [x] G2 Run `cargo test --no-default-features` and `cargo test --all-features`
- [x] G3 Run `klisp-spec` and `klisp-lazyflow` test suites
- [x] G4 Run `klisp-capi` Rust tests, header drift check, and default CMake + ctest suite
