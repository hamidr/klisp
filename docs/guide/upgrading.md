# Upgrading

This guide lists breaking changes across `klisp` and `klisp-lazyflow` releases
and how to migrate host code.

## Upgrading to `0.9.0`

### `klisp`

- **`Diagnostic.source` field added (ADR-029)**: `Diagnostic` now carries a
  public `source: Option<String>` field (alongside `Diagnostic::with_source`)
  for compile-time source attribution across `declare_with_helpers`,
  `declare_module`, and `include`d files in `declare_with` / `free_symbols`.
  Downstream code constructing `Diagnostic { message, pos }` as a struct
  literal must supply `source: None` (or `source: Some(...)`); destructuring
  patterns must match `source` or use `..`.

### `klisp-lazyflow`

- **`PipeLimits.budget` field added (ADR-030)**: `PipeLimits` now carries a
  public `budget: Option<Arc<dyn Budget + Send + Sync>>` field for attaching a
  shared host memory budget. Struct-literal callers must supply `budget: None`
  or spread `..PipeLimits::new()` / `..PipeLimits::default()`. Prefer builder
  methods (`PipeLimits::new().with_budget(...)` or
  `PipeLimits::new().with_max_memory_bytes(...)`).
- **`with_max_memory_bytes` is now pipe-wide**: previously `max_memory_bytes`
  allocated an isolated `ByteCapBudget` per element evaluation. It now enforces
  a single pipe-wide budget across `lazyflow` buffering operators, `collect`,
  per-element VM allocations, `Fold`/`Scan` accumulators, and `eval_io_func`
  sub-journals.
- **`CallError::Memory` now maps to `PipeError::MemoryExceeded`**: previously
  VM memory exhaustion in a pipe stage returned a string `PipeError::Custom`.
  All memory-exhaustion paths, including VM (`CallError::Memory`), `lazyflow`
  0.15 operators and `collect`, and accumulator/sub-journal (`BudgetGuard`)
  accounting, now return `PipeError::MemoryExceeded`, with VM and
  accumulator/sub-journal exhaustion also cancelling `PipeLimits::cancel`.
  Update any callers or tests that matched the old custom error string to match
  `PipeError::MemoryExceeded`.
