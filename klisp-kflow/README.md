# klisp-kflow

Header-only C++20 bridge lowering `klisp` pipe blueprints (`klisp::Pipe`,
`klisp::PipeTerminal` from `klisp-capi`) onto `kflow` (`kflow::Pipe<klisp::Value>`).

## Features

- Full lowering of every `PipeHeadKind`, `PipeStageKind`, and `PipeTerminalKind`
- Pure-stage fusion (`Map`, `Filter`, `FilterMap`) with O(n) planning and
  ABA-safe shared-prefix `FusedSegment` reuse via `stage_prefix_id`
- Iterative lowering for `Merge`/`Zip` trees with `max_pipe_operators` cap
- Host source factories (`Dialect::pipe_source`) and async command handlers
  (`Dialect::command`)
- Typed `fail`/`recover` propagation via `StageFailureError` and configurable
  `DriveOptions` / `PipeErrorPolicy` (`JournalError` or `FailFast`)
- Shared fuel, element, cancellation, and exact `klisp::Value::heap_bytes()`
  memory budgets across `drive()`, stateful stages, and sub-journals

## Build and test

```bash
cmake -S klisp-kflow -B klisp-kflow/build \
  -DKFLOW_SOURCE_DIR=/path/to/kflow
cmake --build klisp-kflow/build
ctest --test-dir klisp-kflow/build --output-on-failure
```

## Example

[examples/stream_app.cpp](examples/stream_app.cpp) runs a full end-to-end C++20
stream host over `kflow::Runtime` (bounded `kflow::Channel` source, fused pure
stages, async command enrichment, `fail`/`recover`, `scan` + `chunks`, fail-fast
memory budget, and `timeout`) and is checked by `ctest` against
[tests/stream_app.expected](tests/stream_app.expected).
