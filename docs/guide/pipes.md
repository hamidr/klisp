# Lazy Streams (`pipe`)

Requires the `pipe` Cargo feature (which implies `io`).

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
- Effectful and time-based stages: `pipe/eval_map`, `pipe/throttle`,
  `pipe/debounce`, `pipe/timeout`, `pipe/delay_by`

### Terminals

Terminals return `(io R)` and yield `StepResult::Pipe` when driven:

- `pipe/fold`
- `pipe/collect`
- `pipe/first`
- `pipe/count`
- `pipe/for_each`

## Blueprints and stage fusion

Linear pipe chains are stored flat (`PipeVal` with a `PipeHead` and a `Vec` of
`PipeStage`s) rather than deeply nested trees, and `FusableStage` lets an
external driver fuse adjacent stateless stages (`map`, `filter`, `filter_map`)
into a single per-element pass. `CompiledFn::apply_func` and
`CompiledFn::step_func` expose bounded closure invocation so drivers can invoke
klisp callbacks per element under explicit fuel, depth, and memory limits.

## Driving pipes with `klisp-lazyflow`

The companion crate `klisp-lazyflow/` lowers `PipeVal` and `PipeTerminal`
blueprints onto `lazyflow` `Pipe<Value>` streams on Tokio:

- **`PipeRegistry`**: registers host stream source factories
  (`with_source` / `register_source`) and async IO command handlers
  (`with_command` / `register_command`).
- **`PipeLimits`**: bounds `per_element_fuel`, `max_total_fuel`,
  `max_elements`, `max_memory_bytes`, `max_depth`, `max_pipe_operators`,
  `max_steps_per_element`, and cooperative cancellation via `CancelToken`.
- **`compile_pipe` / `compile_pipe_with_state`**: lowers a `PipeVal` into a
  `Pipe<Value>` stream with optional `StreamBudgetState` accounting across
  nested streams.
