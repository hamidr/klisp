# klisp

[![crates.io](https://img.shields.io/crates/v/klisp.svg)](https://crates.io/crates/klisp)
[![docs.rs](https://docs.rs/klisp/badge.svg)](https://docs.rs/klisp)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://opensource.org/licenses/MIT)

**A statically typed, sandboxed, Clojure-flavored Lisp you embed in Rust.**

Let users write rules, expressions, plugins, and durable workflows, and run them
inside your Rust program with type checking, deterministic execution, and hard
resource limits.

## Highlights

- **Type-checked before it runs.** Hindley-Milner inference hands your host an
  exact signature such as `(int) -> text`. Annotations, records, and tagged
  unions with exhaustive `match` are there when you want them.
- **Sandboxed by default.** No ambient IO, no mutation. Every call runs on a
  bytecode VM under fuel, depth, and memory budgets.
- **Resumable IO, owned by the host.** Scripts return inert `(io T)` values;
  your host runs the typed commands, batches them, and journals results so a
  workflow can resume after a restart.
- **Compile once, ship as text.** Compiled functions round-trip through a
  plain-text bytecode artifact.
- **Pay for what you use.** The default build is just the pure core.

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
klisp = "0.7"
```

| Feature     | Adds                                             |
| ----------- | ------------------------------------------------ |
| `io`        | `(io T)` effects, host commands, journal, cache  |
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
- [Architecture](docs/ARCHITECTURE.md): pipeline, VM, invariants
- [Contributing](docs/CONTRIBUTING.md): setup and tests

## License

MIT (see `LICENSE`). Contains code derived from BLisp 0.4.7 (see
`LICENSE-BLISP` and `NOTICE`).
