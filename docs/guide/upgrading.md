# Upgrading

This guide lists breaking changes across `klisp` and `klisp-lazyflow` releases
and how to migrate host code.

## Upgrading to `0.10.0`

### `klisp`

- **`Value` implements `Drop` (ADR-032)**: dropping a value nested
  arbitrarily deep no longer recurses, so it cannot overflow the stack. Rust
  forbids moving a field out of a type that implements `Drop`, so a pattern
  that binds a value's payload by move, such as
  `let Value::Text(s) = value else { .. }` or
  `match result { Ok(Value::List(items)) => .., .. }`, no longer compiles
  (`E0509`). To take a collection by value, use the new
  `Value::into_list`, `Value::into_record`, `Value::into_map` and
  `Value::into_set`: each returns `Some(payload)` for its variant and `None`
  for any other, and a list or record the value owned alone stays owned
  alone, so in-place updates on it stay cheap. For any other payload, match
  on a reference (`let Value::Text(s) = &value`, `Value::List(ref items)`)
  and clone what you keep; cloning a payload is a reference-count bump.
  `klisp-lazyflow` has no API change.
- **`Syntax` implements `Drop` (ADR-032)**: dropping a `Syntax` tree nested
  arbitrarily deep no longer recurses, so it cannot overflow the stack.
  Because `Syntax` implements `Drop`, moving `node.kind` out of a `Syntax`
  by value (such as `match node.kind { ... }` or `let Syntax { kind, .. } = node`)
  no longer compiles (`E0509`). Match on `&node.kind`, or take ownership of
  `SyntaxKind` with `Syntax::into_kind` (`SyntaxKind` itself does not
  implement `Drop`). `Syntax` now also implements `std::fmt::Display`
  (matching `format_syntax`).
- **`BoundaryType` and `CommandType` implement `Drop` (ADR-032)**: dropping a
  `BoundaryType` or `CommandType` nested arbitrarily deep no longer recurses,
  so it cannot overflow the stack. Because both types implement `Drop`, moving
  payloads out of them by pattern (such as
  `let BoundaryType::List(inner) = ty` or
  `let CommandType::Record(fields) = ct`) no longer compiles (`E0509`). Match
  on a reference (`let BoundaryType::List(inner) = &ty`) and clone what you
  keep. `CommandType` now also implements `std::fmt::Display`.
- **Stored text has no nesting limit (ADR-032)**: journal, artifact, IO
  cache and value text are read by klisp's own reader for the EDN subset
  klisp writes, in linear time and on a bounded stack, so values nested at
  any depth are read. `ValueTextError::TooDeep`, `JournalError::TooDeep` and
  `ArtifactError::TooDeep` are removed; drop those match arms.
  `SourceLimits::max_nesting` is a source rule now: stored text keeps only
  `max_bytes`, except that until ADR-032 T18 the boundary types,
  command types and patterns of an artifact still nest at most
  `max_nesting` brackets deep, and pipes in an IO cache nest inside one
  another (a pipe in a value or a merge or zip input) at most `max_nesting`
  levels, refused as
  `ArtifactError::InvalidFormat("<boundary type|command type|pattern|pipe>
  nests deeper than N levels")`. **Decoded values may be deeper than
  before: walk them iteratively** (a work list, not recursion), or a value a
  host walks by recursion can overflow its stack.
- **Stored text outside the subset klisp writes is a parse error**: a
  discard (`#_`) or a tag other than `#klisp/key` is now
  `Parse("InvalidTag")` (a discard used to be skipped, and other tags were
  `InvalidFormat("unsupported value form")`); `\return` is
  `Parse("InvalidChar")` (it read as a carriage return); hex (`0x10`), radix
  (`2r101`), ratio (`1/2`) and `+`-signed (`+5`) numbers are
  `Parse("InvalidNumber")` (the first, second and fourth read as integers,
  ratios were `InvalidFormat`). `#klisp/key` must be followed by a string;
  anything else is `Parse("InvalidTag")`. Every other text klisp could read
  reads the same; text that was already invalid is still refused, though
  its error can differ (a radix-looking token is `InvalidNumber`, not
  `InvalidRadix`, and an unsupported tag is reported before any later
  error).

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
