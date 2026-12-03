# klisp

[![crates.io](https://img.shields.io/crates/v/klisp.svg)](https://crates.io/crates/klisp)
[![docs.rs](https://docs.rs/klisp/badge.svg)](https://docs.rs/klisp)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://opensource.org/licenses/MIT)

An embeddable, statically typed, pure Clojure-flavored Lisp for Rust hosts.

Embed user-supplied rules, expressions, plugins, and durable workflows in Rust
without giving up static safety, determinism, or resource control.

## Why klisp

- **Static types without ceremony.** Hindley-Milner type inference checks
  scripts at compile time and reports exact typed signatures (including
  row-polymorphic open-record parameters, nominal tagged unions, and
  first-class `unit`) to your Rust host, with optional compound `^` type
  annotations (`^(option T)`, `^(list T)`, `^(open {:k T})`, `^(io T)`),
  top-level `(deftype Name T)` structural aliases, and `(defdata Name
  Variant...)` nominal tagged unions / newtypes with `Enum/Variant`
  constructors and type-directed exhaustive `match`.
- **Pure and sandboxed by default.** No ambient IO, no mutable state, and no
  runaway execution. Every call runs on a stack bytecode VM under explicit
  fuel, depth, and memory budgets.
- **Resumable, host-controlled IO.** With the `io` feature, scripts stay pure
  and return inert `(io T)` values (including fire-and-forget `(io unit)`)
  using direct-style `!` / `io/await` or combinators. Your host registers
  typed commands (including open-record parameters via `CommandType::OpenRecord`
  / `CommandType::any_record()` and nominal enums via `CommandType::enum_type`),
  batches independent effects, and persists `Journal` and `IoCache` snapshots
  to resume across restarts.
- **Compile once, ship as text.** Compiled functions serialize to inspectable
  plain-text bytecode artifacts (`to_artifact_text` / `from_artifact_text`),
  with parser helpers (`scan_balanced_form`, `inspect_form`, offset-framed
  diagnostics) for embedding inside larger host grammars.
- **Pay only for what you use.** Zero feature flags compile a single pure
  function. Opt into `io`, lazy stream blueprints (`pipe`), hygienic pattern
  macros (`macros`), multi-function `modules`, and `include` / `fs-loader` as
  needed.

## Quick example

Compile a function from source, inspect its inferred signature, run it under a
budget, and round-trip it as a serialized artifact:

```rust
use klisp::{declare, CompiledFn, Limits, Value, DEFAULT_FUEL};

let tier = declare(
    "tier",
    r#"(fn [score]
         (cond (>= score 90) "gold"
               (>= score 50) "silver"
               :else         "bronze"))"#,
)
.expect("valid klisp function");

assert_eq!(tier.signature().to_string(), "(int) -> text");

let outcome = tier.call(&[Value::Int(95)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(outcome.result.unwrap(), Value::text("gold"));

let artifact = tier.to_artifact_text();
let restored = CompiledFn::from_artifact_text(&artifact).expect("valid artifact");
assert_eq!(restored.signature(), tier.signature());
```

## Getting started

Add `klisp` to `Cargo.toml` (zero features enabled by default):

```toml
[dependencies]
klisp = "0.7"
```

Enable optional features as needed:

```toml
[dependencies]
klisp = { version = "0.7", features = ["io", "pipe", "macros", "modules", "fs-loader"] }
```

Try it interactively from a clone of the repo (inside `nix develop` for the
pinned toolchain):

```bash
cargo run --example repl --features io,macros,modules,fs-loader
cargo run --example host_app --all-features
cargo test --all-features
```

## Documentation

- [`docs/guide/`](docs/guide/index.md): user guide covering the language,
  records and collections, host-controlled IO, lazy pipes, macros, modules, and
  the Rust embedding API.
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md): developer guide to module
  layout, compilation pipeline, VM execution, and invariants.
- [`docs/CONTRIBUTING.md`](docs/CONTRIBUTING.md): development setup, testing,
  and contribution guidelines.
- [`docs/TRACKER.md`](docs/TRACKER.md): active PRDs and ADRs.

## License

Licensed under the MIT License (see `LICENSE`). Contains code derived from
BLisp 0.4.7 (see `LICENSE-BLISP` and `NOTICE`).
