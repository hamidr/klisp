# klisp

[![crates.io](https://img.shields.io/crates/v/klisp.svg)](https://crates.io/crates/klisp)
[![docs.rs](https://docs.rs/klisp/badge.svg)](https://docs.rs/klisp)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://opensource.org/licenses/MIT)

**A statically typed, sandboxed, Clojure-flavored Lisp you embed in Rust, C, or C++.**

Let users write rules, expressions, plugins, and durable workflows, and run them
inside your host program with type checking, deterministic execution, and hard
resource limits.

## Highlights

- **Type-checked before it runs.** Hindley-Milner inference hands your host an
  exact signature such as `(int) -> text`. Annotations, records, and tagged
  unions with exhaustive `match` are there when you want them.
- **Sandboxed and stack-safe.** No ambient IO, no mutation. Every call runs on a
  bytecode VM under fuel, depth, and memory budgets; compiler passes, codecs,
  and value drops run iteratively on a 64 KiB host stack.
- **Resumable IO, owned by the host.** Commands carry the `io` effect;
  your host runs the typed commands, batches them, and journals results so a
  workflow can resume after a restart.
- **Compile once, ship as text.** Compiled functions round-trip through a
  plain-text bytecode artifact.
- **Rust, C, and C++ hosts.** The default Rust build is just the pure core;
  `klisp-capi/` adds a C ABI (`klisp.h`) and C++20 wrapper (`klisp.hpp`).

## Example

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

## Install

```toml
[dependencies]
klisp = "0.10"
```

| Feature     | Adds                                             |
| ----------- | ------------------------------------------------ |
| `io`        | `io` effect, host commands, journal, cache      |
| `pipe`      | lazy stream blueprints (implies `io`)            |
| `macros`    | hygienic pattern macros                          |
| `modules`   | multi-function modules                           |
| `include`   | `include` of other sources                       |
| `fs-loader` | root-confined file loading (implies `include`)   |

Try it from a clone (use `nix develop` for the pinned toolchain):

```bash
cargo run --example repl --features io,macros,modules,fs-loader
cargo run --example host_app --all-features
```

## Docs

- [User guide](docs/guide/index.md): language, IO, pipes, macros, modules, Rust API
- [C and C++ API](klisp-capi/README.md): C ABI (`klisp.h`), C++20 wrapper (`klisp.hpp`), CMake integration
- [Upgrading](docs/guide/upgrading.md): breaking changes and migration notes
- [Architecture](docs/ARCHITECTURE.md): pipeline, VM, invariants
- [Contributing](docs/CONTRIBUTING.md): setup and tests

## License

MIT (see `LICENSE`). Contains code derived from BLisp 0.4.7 (see
`LICENSE-BLISP` and `NOTICE`).
