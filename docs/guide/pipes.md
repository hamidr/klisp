# Lazy Streams (`pipe`)

Included in core `klisp` (and `klisp-capi` / `klisp.hpp` for C/C++ hosts).

klisp represents lazy streams as pure, inspectable `(pipe T)` blueprints
(annotatable with `^(pipe T)` in `fn` / `defn` parameter and return positions
and in `deftype` aliases). Scripts construct and compose pipelines without
running any async runtime inside the VM; terminals yield a `StepResult::Pipe`
(`PipeTerminal`) that an external stream driver executes under explicit
resource limits.

## Constructing and transforming pipes

### Sources

- Host sources registered via `Dialect::pipe_source(CommandSig)` (parameters
  may use `CommandType::OpenRecord` / `CommandType::any_record()`; stream
  element return types must remain closed)
- Pure constructors: `pipe/from_list`, `pipe/empty`, `pipe/once`,
  `pipe/iterate`, `pipe/unfold`

### Operators

- Element transforms: `pipe/map`, `pipe/filter`, `pipe/filter_map`,
  `pipe/flat_map`, `pipe/scan`, `pipe/enumerate`
- Slicing and batching: `pipe/take`, `pipe/drop`, `pipe/take_while`,
  `pipe/chunks`, `pipe/chunks_timeout`
- Combining streams: `pipe/merge`, `pipe/zip`
- Time-based stages: `pipe/throttle`,
  `pipe/debounce`, `pipe/timeout`, `pipe/delay_by`

### Terminals

Terminals perform the `io` effect and yield `StepResult::Pipe` when driven:

- `pipe/fold`
- `pipe/collect`
- `pipe/first`
- `pipe/count`
- `pipe/for_each`

## Effectful stages, fusion, and recoverable stage failures

Every stage callback (`pipe/map`, `pipe/filter`, `pipe/filter_map`,
`pipe/flat_map`, `pipe/scan`, `pipe/take_while`, and so on) may perform `io`
and `fail`. The stream driver picks the execution path from the callback's
inferred effect row:

- **Pure stages (empty effect row)**: adjacent stateless stages (`map`,
  `filter`, `filter_map`) fuse into a single per-element pass via
  `FusableStage` and execute through `CompiledFn::apply_func`.
- **Effectful stages (non-empty effect row)**: stages whose callbacks perform
  `io` or `fail` run sequentially through `CompiledFn::step_func`, with host
  commands answered by the driver.
- **Stage failures**: a `fail` raised inside any stage callback fails the
  terminal, is recoverable around the terminal call via `recover`, and is
  journaled as the terminal's single outcome (supporting both `text` and
  `defdata` failures via `Journal::push_failed`). Terminals stay atomic and
  bounded by `PipeLimits`.

Linear pipe chains are stored flat (`PipeVal` with a `PipeHead` and a `Vec` of
`PipeStage`s) rather than deeply nested trees, and `CompiledFn::apply_func` and
`CompiledFn::step_func` expose bounded closure invocation so drivers can invoke
klisp callbacks per element under explicit fuel, depth, and memory limits.

```klisp
(requires pipe)

(defdata ItemErr Negative)

(defn double_positive [xs]
  (pipe/collect
    (pipe/map (pipe/from_list xs)
              (fn [x]
                (if (< x 0)
                  (fail ItemErr/Negative)
                  (* x 2))))))

(defn safe_double [xs]
  (recover (double_positive xs)
    ItemErr/Negative '()))

(deftest pipe-stage-failure-behaviour
  (signature? "((list int)) -> (list int) ! {io, fail ItemErr}" double_positive)
  (signature? "((list int)) -> (list int) ! {io}" safe_double)
  (is (= '(2 4 6) (double_positive '(1 2 3))))
  (fails? ItemErr/Negative (double_positive '(1 -2 3)))
  (is (= '() (safe_double '(1 -2 3)))))
```

## Driving pipes with `klisp-lazyflow`

The companion crate `klisp-lazyflow/` lowers `PipeVal` and `PipeTerminal`
blueprints onto `lazyflow` 0.15 `Pipe<Value>` streams on Tokio:

- **`PipeRegistry`**: registers host stream source factories
  (`with_source` / `register_source`) and async IO command handlers
  (`with_command` / `register_command`).
- **`PipeLimits`**: bounds `per_element_fuel`, `max_total_fuel`,
  `max_elements`, `max_memory_bytes`, `budget`, `max_depth`,
  `max_pipe_operators`, `max_steps_per_element`, and cooperative cancellation
  via `CancelToken`.
- **`compile_pipe` / `compile_pipe_with_state`**: lowers a `PipeVal` into a
  `Pipe<Value>` stream with optional `StreamBudgetState` accounting across
  nested streams.
- **`drive_pipe_io`**: `Send`-safe async driver for `tokio::spawn` and `Send`
  futures that derives per-step `Limits` / `ChainLimits` locally from
  `PipeLimits` and `DriveOptions` (never holding non-`Send` references across
  `.await`), with configurable `PipeErrorPolicy::{JournalError, FailFast}` for
  propagating structured `PipeError` values directly.

### Live shared memory budgets

`PipeLimits::with_budget(Arc<dyn Budget + Send + Sync>)` wires a single host
memory budget end to end across `lazyflow` 0.15 buffering operators (`chunks`,
`chunks_timeout`, `zip`, `flat_map`, `merge`, `collect`), per-element VM
allocations, `pipe/fold` and `pipe/scan` accumulators, and effectful
`eval_io_func` sub-journals. Multiple concurrent pipes can share the same
atomic `Budget` handle to enforce one live host arena cap, with all charged
bytes released on completion, error, cancellation, early `take`, or future
drop.

`PipeLimits::with_max_memory_bytes(n)` is a convenience wrapper that creates a
single pipe-wide `ByteCapBudget` of `n` bytes shared across every stage and
nested pipe in that execution. Calling `with_budget` clears `max_memory_bytes`,
and calling `with_max_memory_bytes` clears `budget`. All memory-exhaustion
paths (VM `CallError::Memory`, `lazyflow` 0.15 operators and `collect`, and
accumulator or sub-journal `BudgetGuard` charges) return
`PipeError::MemoryExceeded`; VM (`CallError::Memory`) and accumulator/sub-journal
(`BudgetGuard`) exhaustion also cancel `PipeLimits::cancel`.
