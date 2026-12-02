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
  features enabled and only `clojure-reader` as a runtime dependency.
- ASCII only in code, comments, docs, and commit messages.
- Return `Result` / `Diagnostic` / `CallError`; do not panic on untrusted
  script input or malformed artifacts/journals.

## Testing

- **Unit tests** (`src/*_tests.rs`): test parser, macro expansion, lowering,
  type inference, builtins, VM execution, IO replay, and modules in isolation.
- **Integration tests** (`tests/`): verify end-to-end host workflows, ADR
  examples, and runtime chains.
- **Doc-tests**: `src/lib.rs` embeds `README.md`, so `cargo test --doc
  --all-features` compiles and runs every Rust snippet in `README.md` and
  public rustdoc.
- **Fuzzing**: enter the nightly dev shell (`nix develop .#nightly`) and run
  `scripts/fuzz.sh`.
- **Benchmarks**: run locally with `KLISP_RUN_BENCH=1 cargo bench --bench
  function_cost` (or `--bench step_replay --features io`).
- **`klisp-lazyflow`**: test the bridge crate separately from
  `klisp-lazyflow/` (`cargo test`).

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
