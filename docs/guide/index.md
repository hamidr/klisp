# klisp Guide

klisp is an embeddable, statically typed, pure Clojure-flavored Lisp for Rust
hosts. Scripts are type-checked with Hindley-Milner inference, compiled to stack
bytecode, and executed under explicit fuel, depth, and memory budgets.

## Where to start

- [Language Reference](language.md): types, core forms, compound `^` type
  annotations, `(deftype ...)` aliases, `(defdata ...)` nominal tagged unions
  and exhaustive `match`, structural records, maps and sets, `loop` / `recur`,
  `partial`, and departures from Clojure.
- [Host-Controlled IO](io.md): the `io` effect, host commands, `fail` /
  `recover` / `finally`, `Journal`, `IoCache`, and resumable execution.
- [Lazy Streams (pipe)](pipes.md): pure `(pipe T)` stream blueprints and the
  `klisp-lazyflow` execution driver.
- [Macros and Preludes](macros.md): hygienic `defsyntax` pattern macros,
  `STANDARD_PRELUDE`, `ExpansionLimits`, and `CompiledFn::expanded()`.
- [Modules and Includes](modules.md): multi-function modules with
  `declare_module`, `def` / `defn`, `(deftype ...)` structural aliases,
  `(defdata ...)` tagged unions, mutual recursion, and `include` loaders.
- [Rust API Reference](rust-api.md): `Dialect`, `CompiledFn`, `Limits`,
  `Value`, artifacts, parser composition helpers, and Cargo features.
- [C and C++ API](../../klisp-capi/README.md): C11 ABI (`klisp.h`), C++20
  wrapper (`klisp.hpp`), and CMake integration.
- [Upgrading](upgrading.md): breaking changes and migration notes across
  releases.

## Cargo features

Zero features are enabled by default. Enable only what your host needs:

| Feature | Implies | Provides |
| --- | --- | --- |
| `io` | | `io` effect, host commands (`Dialect::command`), `step` / `step_cached` / `step_batch`, serializable `Journal` and `IoCache`, `ChainLimits`. |
| `pipe` | `io` | Pure `(pipe T)` lazy stream blueprints, host stream sources (`Dialect::pipe_source`), `pipe/*` operators and `io`-effect terminals (`StepResult::Pipe`), and bounded closure invocation for external stream drivers (such as `klisp-lazyflow`). |
| `macros` | | Hygienic `defsyntax` pattern macros, host preludes (`Dialect::prelude`, `STANDARD_PRELUDE`), `Dialect::forbid_user_macros`, `ExpansionLimits`, and `CompiledFn::expanded()`. |
| `include` | | `(include "name")` via `Dialect::with_loader` with cycle detection and cumulative `SourceLimits`. |
| `fs-loader` | `include` | Root-confined file loading via `Dialect::with_fs_loader` and `read_confined_file`. |
| `modules` | | Multi-function modules with `(def name (fn ...))` and mutual recursion via `declare_module` and `Module`. |

## Examples

Explore declarations, IO journals, and artifacts interactively in the REPL:

```sh
cargo run --example repl --features io,macros,modules,fs-loader
```

Run the end-to-end host application example (combining `Dialect`, `include`,
`defsyntax`, `declare_module`, resource budgets, `step_batch`, and durable
workflow resumption):

```sh
cargo run --example host_app --all-features
```

## At a glance

- **Crate version:** 0.10.0
- **MSRV:** Rust 1.90
- **License:** MIT (contains code derived from BLisp 0.4.7)
- **Type system:** Hindley-Milner inference with row-polymorphic records
- **Execution model:** Stack bytecode VM with fuel, depth, and memory budgets
- **Stack guarantee:** 64 KiB minimum host thread stack in release builds (ADR-032)
