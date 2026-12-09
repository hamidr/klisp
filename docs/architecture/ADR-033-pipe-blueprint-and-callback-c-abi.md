---
id: ADR-033
title: Optional pipe blueprint and callback FFI in klisp-capi
status: implemented
date: 2026-12-09
status_date: 2026-12-09
summary: Expose pipe blueprints, terminals, and Func callbacks behind an optional pipe feature in klisp-capi without Tokio
depends_on: [ADR-009, ADR-011, ADR-031]
supersedes: []
superseded_by: []
---

# ADR-033: Optional pipe blueprint and callback FFI in klisp-capi

## Context

`klisp` provides lazy stream blueprints (`(pipe T)`, `PipeVal`, `PipeHead`,
`PipeStage`, `PipeTerminal`, `Dialect::pipe_source`, `CompiledFn::apply_func`,
`CompiledFn::step_func`, and `CompiledFn::func_has_effects`) behind its `pipe`
Cargo feature (`src/value.rs:241`, `src/lib.rs:277`, `src/lib.rs:1078`).
ADR-031 added `klisp-capi/` and `klisp.hpp` for non-Rust hosts, covering every
entry point except `pipe` and `klisp-spec`. `klisp-capi/Cargo.toml:16-22`
forwards only `io`, `macros`, `modules`, `include`, and `fs-loader`. Because
`StepResult::Pipe` is mapped to `KLISP_STEP_KIND_UNKNOWN` and `Value::Pipe` /
`Value::Func` are not exposed, a C or C++ host cannot declare `pipe_source`
streams, inspect yielded `PipeTerminal` blueprints, or invoke captured `Func`
stage callbacks.

## Demand

A C++ host needs to compile and drive klisp `pipe` programs without pulling
Tokio or `klisp-lazyflow` into the host binary. Evidence:
`rg -n 'pipe' klisp-capi/Cargo.toml` prints nothing, and
`klisp-capi/src/step_outcome.rs:106` maps `StepResult::Pipe` to
`KLISP_STEP_KIND_UNKNOWN`. Left unmet, non-Rust hosts that already have their
own event loop, scheduler, or synchronous runner cannot use klisp's `(pipe T)`
type, sources, operators, or stage fusion at all.

## Objective

Pass condition: a C++17 host built with CMake and `-DKLISP_FEATURES=pipe`
registers a `pipe_source` on `DialectBuilder`, compiles a klisp function that
builds a `(pipe T)` pipeline with pure and effectful stages and a terminal,
steps it to `StepKind::Pipe`, inspects the `PipeTerminal` and `Pipe` blueprint
(`PipeHead` and `PipeStage` sequence), evaluates stage callbacks via
`CompiledFn::apply_func` and `CompiledFn::step_func`, journals the terminal
result via `Journal::push_pipe` (and failure via `Journal::push_pipe_failed`),
and resumes the outer function to completion with no ASan or UBSan report.
Default `klisp-capi` builds remain unchanged with no `pipe` symbols and zero
Tokio or `klisp-lazyflow` dependency. This satisfies the Demand because C and
C++ hosts can drive `pipe` blueprints on their own runtime using the same
opaque-handle ABI as the rest of `klisp-capi`.

## Decision

Add an optional `pipe = ["io", "klisp/pipe"]` Cargo feature to `klisp-capi`,
disabled by default, guarded by `KLISP_FEATURE_PIPE` in `klisp.h` and
`klisp.hpp` and reported by `KLISP_FEATURE_BIT_PIPE = 1 << 5` in
`klisp_features()`.

1. **Dialect and types.** Add `klisp_dialect_builder_add_pipe_source` (mirroring
   `klisp_dialect_builder_add_command`, calling `Dialect::pipe_source`) and
   `KLISP_TYPE_KIND_PIPE = 15` with `klisp_type_new_pipe` (using
   `klisp_type_get_element` to read the element type).
2. **Values and opaque handles.** Add `KLISP_VALUE_KIND_PIPE = 14` with
   `klisp_value_get_pipe` and `klisp_value_new_pipe`. Add three opaque,
   refcounted (`Arc`-backed) immutable handles behind `pipe`:
   - `klisp_func`: wraps `klisp::Func` (`_clone`, `_free`).
   - `klisp_pipe`: wraps `Arc<klisp::PipeVal>` (`_clone`, `_free`), exposing
     head kind (`klisp_pipe_head_kind`) and head payload accessors
     (`FromList`, `Empty`, `Once`, `Iterate`, `Unfold`, `Source`, `Merge`,
     `Zip`), plus stage count and per-stage accessors (`klisp_pipe_stage_kind`
     and payload accessors for all 15 `PipeStage` variants).
   - `klisp_pipe_terminal`: wraps `klisp::PipeTerminal` (`_clone`, `_free`),
     exposing terminal kind (`Fold`, `Collect`, `First`, `Count`, `ForEach`),
     the pipe handle, `Fold`'s `init` value and `step` func, and `ForEach`'s
     `action` func.
3. **Callback execution.** Add `klisp_compiled_fn_func_has_effects`,
   `klisp_compiled_fn_apply_func`, and `klisp_compiled_fn_step_func`, mirroring
   `klisp_compiled_fn_call` and `klisp_compiled_fn_step` with the same
   `klisp_limits`, `klisp_journal`, `spent_fuel`, and `out_fuel_used` contract.
4. **Stepping and journaling.** Extend `klisp_step_kind` with
   `KLISP_STEP_KIND_PIPE = 4` (for `klisp_step_outcome`) and
   `KLISP_STEP_KIND_PIPES = 5` (for `klisp_batch_step_outcome`), with
   `klisp_step_outcome_get_pipe_index` / `_get_pipe_terminal` and
   `klisp_batch_step_outcome_get_pipe_count` / `_get_pipe_index` /
   `_get_pipe_terminal`. Add `klisp_journal_push_pipe`,
   `klisp_journal_push_pipe_failed`, and `klisp_journal_push_pipe_error`, which
   encode the terminal via `PipeTerminal::to_journal_command()` internally.
5. **C++17 wrapper and example.** Guard `klisp::Func`, `klisp::Pipe`,
   `klisp::PipeTerminal`, `PipeHeadKind`, `PipeStageKind`, `PipeTerminalKind`,
   and the new methods on `DialectBuilder`, `Type`, `Value`, `CompiledFn`,
   `Journal`, and `StepResult` / `BatchStepResult` with
   `#if defined(KLISP_FEATURE_PIPE)` in `klisp.hpp`. Ship a runnable C++17
   example (`klisp-capi/examples/pipe_app.cpp`) showing a custom C++ stream
   runner driving pure and effectful stages, host sources, and `recover`.

### Rejected alternatives

- Embedded Tokio + `klisp-lazyflow` runner in `klisp-capi`: pulls Tokio and an
  async thread pool into C/C++ hosts that want to run pipelines on their own
  scheduler; can still be added later as a separate crate or feature without
  breaking this blueprint ABI.
- Separate `klisp-lazyflow-capi` crate for blueprint inspection: forces two
  headers and libraries even when only `klisp`'s own `pipe` AST is needed and
  duplicates `klisp_value` / `klisp_compiled_fn` / `klisp_journal` handles.
- Enabling `pipe` in default `klisp-capi` features: widens default compile and
  stack surface for hosts that do not use streams.

## Consequences

- `klisp-capi` stays Tokio-free; `pipe` adds zero crates beyond `klisp/pipe`.
- C and C++ hosts that enable `pipe` write or plug in their own operator loop
  over `klisp_pipe` / `klisp_pipe_terminal` (full freedom over scheduling,
  timers, and threading, at the cost of implementing the operators they use).
- New `PipeHead`, `PipeStage`, or `PipeTerminal` variants in `klisp` require
  matching C enum constants and accessors in `klisp-capi`.
- The committed `include/klisp.h` continues to describe default features; hosts
  enabling `KLISP_FEATURES=pipe` generate the header via `cbindgen` during the
  CMake build (as `CMakeLists.txt` already requires for non-default features).

## Measurement plan

- G1 Rust C-ABI tests: `cargo test --manifest-path klisp-capi/Cargo.toml --features pipe`
  and `cargo test --manifest-path klisp-capi/Cargo.toml` and
  `cargo test --manifest-path klisp-capi/Cargo.toml --no-default-features` all
  pass.
- G2 Header drift: `./klisp-capi/scripts/gen-header.sh --check` exits 0 for the
  default build, and `./klisp-capi/scripts/gen-header.sh --out ./tmp/klisp-pipe.h --features pipe`
  generates a valid header with `KLISP_FEATURE_PIPE`.
- G3 C++17 pipe example and tests: `cmake -S klisp-capi -B tmp/capi-pipe -DKLISP_FEATURES=pipe -DKLISP_SANITIZE=ON && cmake --build tmp/capi-pipe && ctest --test-dir tmp/capi-pipe --output-on-failure`
  passes (both exceptions and `-fno-exceptions`), including `pipe_app_cpp`
  driving a host source, pure + effectful stages, `apply_func`, `step_func`,
  and `Journal::push_pipe` / `push_pipe_failed` with no ASan/UBSan report.
- G4 Zero Tokio dependency: `cargo tree --manifest-path klisp-capi/Cargo.toml --features pipe`
  contains neither `tokio` nor `klisp-lazyflow`.

## Tasks

- [x] T1 Add optional `pipe` feature to `klisp-capi/Cargo.toml`, `cbindgen.toml`, `CMakeLists.txt`, and `KLISP_FEATURE_BIT_PIPE` in `build_info.rs`
- [x] T2 Add `KLISP_TYPE_KIND_PIPE`, `klisp_type_new_pipe`, `klisp_dialect_builder_add_pipe_source`, `KLISP_VALUE_KIND_PIPE`, `klisp_value_get_pipe`, and `klisp_value_new_pipe`
- [x] T3 Add `klisp_func`, `klisp_pipe` (head + stage accessors), and `klisp_pipe_terminal` opaque handles
- [x] T4 Add `klisp_compiled_fn_func_has_effects`, `klisp_compiled_fn_apply_func`, `klisp_compiled_fn_step_func`, `KLISP_STEP_KIND_PIPE`/`PIPES` outcome accessors, and `klisp_journal_push_pipe*`
- [x] T5 Add Rust unit tests for all `pipe` C ABI functions and regenerate `include/klisp.h`
- [x] T6 Add `KLISP_FEATURE_PIPE` C++17 RAII wrapper in `include/klisp.hpp`, C++ unit tests, and `examples/pipe_app.cpp`
- [x] G1 Run Rust tests for `--features pipe`, default features, and `--no-default-features`
- [x] G2 Verify `gen-header.sh --check` and `--features pipe` header generation
- [x] G3 Run CMake + ctest with `KLISP_FEATURES=pipe` and `KLISP_SANITIZE=ON` (exceptions and `-fno-exceptions`)
- [x] G4 Verify `cargo tree --manifest-path klisp-capi/Cargo.toml --features pipe` has no `tokio` or `klisp-lazyflow`
