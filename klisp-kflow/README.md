# klisp-kflow

Header-only C++20 bridge lowering `klisp` pipe blueprints (`klisp::Pipe`,
`klisp::PipeTerminal` from `klisp-capi`) onto `kflow` (`kflow::Pipe<klisp::Value>`).

## Features

- Full lowering of every `PipeHeadKind`, `PipeStageKind`, and `PipeTerminalKind`
- Pure-stage fusion (`Map`, `Filter`, `FilterMap`) with shared-prefix
  `FusedSegment` reuse via `stage_prefix_id`
- Host source factories (`Dialect::pipe_source`) and async command handlers
  (`Dialect::command`)
- Typed `fail`/`recover` propagation via `StageFailureError`
- Shared fuel, element, cancellation, and exact `klisp::Value::heap_bytes()`
  memory budgets

## Build and test

```bash
cmake -S klisp-kflow -B klisp-kflow/build -G Ninja \
  -DKFLOW_SOURCE_DIR=/path/to/kflow
cmake --build klisp-kflow/build
ctest --test-dir klisp-kflow/build --output-on-failure
```
