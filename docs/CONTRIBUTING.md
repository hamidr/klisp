# Contributing to klisp

## Setup

klisp uses Nix flakes (`flake.nix`) for its pinned Rust toolchain and tooling.
Never install packages globally.

```bash
nix develop                                   # Enter pinned dev shell
cargo build --all-features                    # Build
cargo test --all-features                     # Run all unit, integration, and doc tests
cargo fmt --all -- --check                    # Check formatting
cargo clippy --all-targets --all-features -- -D warnings
```

Check the Cargo feature powerset (ensuring every feature combination compiles
and passes tests without warnings):

```bash
cargo hack check --feature-powerset --all-targets
```

Run rustdoc with warnings denied:

```bash
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
```

## Code Style

- Pure functions and immutable data by default. Keep side effects at the host
  boundary.
- Deterministic ordering everywhere: use `BTreeMap` / `BTreeSet` for any
  structure that affects iteration order, type output, or serialized text.
- Preserve zero-feature ergonomics: default `klisp` builds with zero Cargo
  features enabled and only `clojure-reader` and `imbl` as runtime dependencies.
- ASCII only in code, comments, docs, and commit messages.
- Return `Result` / `Diagnostic` / `CallError`; do not panic on untrusted
  script input or malformed artifacts/journals.

## Testing

- **Spec suite** (`specs/**/*.spec.klisp`, run by `klisp-spec`): specifies
  language behavior in `clojure.test` style (`deftest`, `testing`, `is`,
  `signature?`, `refused?`, `runtime-error?`, `fails?`, `with-commands`,
  `with-stubs`, `with-fuel`, `(requires pipe)`). Run with
  `cargo test --manifest-path klisp-spec/Cargo.toml` (minimal `io`, `macros`,
  `modules` build) and
  `cargo test --manifest-path klisp-spec/Cargo.toml --all-features` (includes
  `pipe` specs, `docs` fenced-block checks, and the `coverage` check over
  `specs/uncovered.txt`). Point `KLISP_SPEC_DIR=<abs-dir>` or run
  `scripts/spec-probe.sh <dir> [--pipe]` to run ad-hoc spec directories.
- **Unit tests** (`src/*_tests.rs`): test Rust internals (codecs, VM snapshots,
  parser/reader bounds, budget accounting, and host API boundaries).
- **Integration tests** (`tests/`): verify end-to-end host workflows, ADR
  examples, and runtime chains.
- **Doc-tests**: `src/lib.rs` embeds `README.md` and `src/guide_doctests.rs`
  embeds `docs/guide/*.md`, so `cargo test --doc --all-features` compiles and
  runs every Rust snippet in the README, guides, and public rustdoc.
- **Fuzzing**: enter the nightly dev shell (`nix develop .#nightly`) and run
  `scripts/fuzz.sh declare_and_step`.
- **Benchmarks**: run locally with `KLISP_RUN_BENCH=1 cargo bench --bench
  function_cost` (or `--bench step_replay --features io`).
- **`klisp-lazyflow`**: test the bridge crate separately from
  `klisp-lazyflow/` (`cargo test`).

## CI

- **Push / pull request** (`.github/workflows/ci.yml`): runs under Nix for
  formatting, clippy (zero-feature and all-features), `klisp` tests
  (zero-feature and all-features), `klisp-spec` (minimal and `--all-features`,
  including `coverage` and `docs`), `klisp-lazyflow`, and rustdoc/doctests.
- **Nightly** (`.github/workflows/nightly.yml`): runs the `cargo hack` feature
  powerset under the default Nix shell and a time-boxed `declare_and_step` fuzz
  run under `nix develop .#nightly`.

## ADRs and PRDs

Significant design decisions live under `docs/architecture/` (`ADR-NNN-*.md`)
and product requirements under `docs/product/` (`PRD-NNN-*.md`).

- Never hand-edit `docs/TRACKER.md`.
- After adding or updating any ADR/PRD frontmatter, validate and regenerate the
  tracker:

```bash
docmeta-check docs
docmeta-tracker docs
```
