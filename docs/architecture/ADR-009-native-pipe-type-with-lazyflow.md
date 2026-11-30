---
id: ADR-009
title: Native lazy stream blueprints (pipe T) and external klisp-lazyflow driver
status: accepted
date: 2026-11-30
status_date: 2026-11-30
summary: Add a pure (pipe T) stream blueprint type and PipeVal AST in klisp, executed externally by a klisp-lazyflow bridge crate
depends_on: [ADR-001, ADR-004, ADR-005, ADR-006, ADR-007, ADR-008]
supersedes: []
superseded_by: []
---

# ADR-009: Native lazy stream blueprints (pipe T) and external klisp-lazyflow driver

## Context

`klisp` today supports eager in-memory homogeneous lists (`(list T)` with `map`,
`filter`, `fold` in `src/builtins.rs`) and discrete journaled IO commands
(`(io T)` with `io/done`, `io/then`, `io/map`, `io/all`, `io/both`, `io/fail`,
`io/catch` in `src/io.rs`). Neither construct can express pull-based,
back-pressured, bounded-memory or infinite stream processing:

1. **In-memory lists materialize eagerly.** `(map f xs)` and `(filter p xs)`
   allocate full intermediate lists in VM memory (`src/eval.rs`), cannot
   represent infinite or async host streams (`iterate`, `unfold`, SSE, TCP, DB
   cursors), and cannot short-circuit upstream production on `(take 10)`.
2. **Host `Dialect::command` signatures only accept data values.** Under
   ADR-001, command parameters are restricted to `CommandType` (`int`, `float`,
   `bool`, `text`, options, lists, maps in `src/io.rs:43`). A host cannot
   register stream combinators as ordinary IO commands because `CommandSig`
   cannot accept first-class klisp closures (`(fn [x] ...)`).
3. **`klisp` is strictly synchronous and single-dependency.** Under ADR-004,
   `klisp` depends only on `clojure-reader`, with zero async runtime or Tokio in
   its dependency tree. Meanwhile, `lazyflow` models streams on Tokio as inert,
   cloneable `Pipe<B>` blueprints where no data flows until a terminal
   (`collect`, `fold`, `first`, `for_each`) runs.

## Decision

1. **Zero-async `pipe` feature in `klisp` + external `klisp-lazyflow` bridge crate.**
   - In `klisp`, an optional `pipe = ["io"]` Cargo feature adds the `(pipe T)`
     type, `pipe/*` built-ins, `PipeVal` AST, and `StepResult::Pipe` with zero
     new crate dependencies (`clojure-reader` remains the sole dependency of
     `klisp` even when `--all-features` is enabled).
   - A separate adapter crate (`klisp-lazyflow`) depends on `klisp` (with
     `features = ["pipe"]`) and `lazyflow`, lowering `klisp::PipeTerminal` trees
     into `lazyflow::Pipe<Value>` pipelines and driving them on Tokio.
2. **Pure `(pipe T)` type and purity rules (`src/types.rs`, `src/typer.rs`).**
   - Add `Type::Pipe(Box<Type>)`, formatted as `(pipe T)`.
   - Building, transforming, and branching a `(pipe T)` value is pure and
     requires no `^(io _)` return hint on intermediate helper functions (inside
     a module, a private `def` may take or return `(pipe T)`).
   - Like `Func` and `Io`, `(pipe T)` is refused by `=` and `!=` at typecheck
     time and is not a top-level boundary parameter or return type; top-level
     functions consume a `(pipe T)` through a terminal returning `(io R)`.
3. **Public, inspectable `PipeVal` AST (`src/value.rs`).**
   - `Value::Pipe(Pipe)` wraps `Arc<PipeVal>`, an explicit algebraic tree of
     stream stages exposed publicly so external drivers (`klisp-lazyflow`) can
     compile it:
     - **Pure sources**: `FromList(ListVal)`, `Empty`, `Once(Value)`,
       `Iterate { init: Value, step: Func }` (`('a, (fn ('a) 'a)) -> (pipe 'a)`),
       `Unfold { seed: Value, step: Func }`
       (`('s, (fn ('s) (option (tuple 'a 's)))) -> (pipe 'a)` via ADR-007 tuples).
     - **Host sources**: `Source { name: Arc<str>, args: Vec<Value> }`,
       registered on `Dialect` with `Dialect::pipe_source(CommandSig)` where
       `params` are `CommandType` and `ret` is the stream element `CommandType`
       (typed in klisp as `(P1 .. Pn) -> (pipe R)`).
     - **Pure operators**: `Map(Arc<PipeVal>, Func)`,
       `Filter(Arc<PipeVal>, Func)`, `FilterMap(Arc<PipeVal>, Func)`,
       `FlatMap(Arc<PipeVal>, Func)`, `Take(Arc<PipeVal>, i64)`,
       `Drop(Arc<PipeVal>, i64)`, `TakeWhile(Arc<PipeVal>, Func)`,
       `Chunks(Arc<PipeVal>, i64)`, `Merge(Vec<Arc<PipeVal>>)`,
       `Zip(Arc<PipeVal>, Arc<PipeVal>)`
       (`((pipe 'a), (pipe 'b)) -> (pipe (tuple 'a 'b))`),
       `Enumerate(Arc<PipeVal>)` (`((pipe 'a)) -> (pipe (tuple int 'a))`).
     - **Time-based operators (integer milliseconds)**:
       `ChunksTimeout { upstream: Arc<PipeVal>, size: i64, timeout_ms: i64 }`,
       `Throttle { upstream: Arc<PipeVal>, ms: i64 }`,
       `Debounce { upstream: Arc<PipeVal>, ms: i64 }`,
       `Timeout { upstream: Arc<PipeVal>, ms: i64 }`,
       `DelayBy { upstream: Arc<PipeVal>, ms: i64 }`.
   - Because `PipeVal` contains only `Value` and `Func` (`chunk_id` +
     `captures` from ADR-006), `PipeVal` is cheaply cloneable (`Arc::clone` for
     fan-out) and serializable in `IoCache::to_text()` / `from_text()`.
   - `CompiledFn::apply_func(&self, func: &Func, args: &[Value], limits: &Limits) -> CallOutcome`
     provides a bounded, public entry point for `klisp-lazyflow` (or any host
     stream driver) to invoke a captured pure `Func` per stream element under
     per-element fuel and memory limits without exposing VM internals.
4. **Terminals return `(io R)` and yield `StepResult::Pipe` to the host.**
   - Built-in terminals construct `IoVal::Pipe(PipeTerminal)`:
     - `pipe/fold : ((pipe 'a), 'b, (fn ('b 'a) 'b)) -> (io 'b)`
     - `pipe/collect : ((pipe 'a)) -> (io (list 'a))`
     - `pipe/first : ((pipe 'a)) -> (io (option 'a))`
     - `pipe/count : ((pipe 'a)) -> (io int)`
   - When `CompiledFn::step` / `step_cached` / `step_batch` reaches an
     `IoVal::Pipe(terminal)` not yet in `Journal`, it yields the terminal to
     the host (or batch frontier) alongside its step `index`.
   - `PipeTerminal::to_journal_command(&self) -> Command` converts the
     `PipeTerminal` AST (including closure `chunk_id` and `captures` encoded as
     EDN maps/lists) into a canonical data `Command { name: "pipe/<terminal>",
     args: Vec<Value> }`. Once the host (via `klisp-lazyflow`) finishes draining
     the pipeline, it records a **single terminal entry** in `Journal`
     (`journal.push` or `journal.push_error`) using that canonical command and
     the reduced `Value`. Replaying a journaled chain verifies the canonical
     pipeline descriptor against the journal entry and resolves a completed
     terminal in $O(1)$ without re-running the stream or changing the v1 journal
     text format.
5. **`klisp-lazyflow` lowering driver.**
   - `klisp-lazyflow` compiles `&PipeVal` + `&CompiledFn` into a
     `lazyflow::Pipe<Value>`:
     - `Source { name, args }` invokes the host's registered async source
       factory in `klisp_lazyflow::PipeRegistry`.
     - Pure closure stages (`Map`, `Filter`, `FilterMap`, `TakeWhile`, `Fold`)
       call `compiled_fn.apply_func(&func, &[elem], &elem_limits)` per item,
       tracking cumulative fuel and element count against `PipeLimits` and
       linking `lazyflow::CancelToken` to the budget cancellation flag.
     - `Take`, `Drop`, `Chunks`, `Merge`, `Zip`, and the time-based operators
       (`ChunksTimeout`, `Throttle`, `Debounce`, `Timeout`, `DelayBy` using
       `Duration::from_millis(ms.max(0) as u64)`) lower directly to their
       `lazyflow::Pipe` methods.

### Rejected alternatives

- **Pulling `lazyflow` and Tokio directly into `klisp` under the `pipe` Cargo
  feature (Option A)**: brings an async runtime into `klisp`'s `Cargo.lock` and
  `--all-features` builds, breaking ADR-004's single-dependency (`clojure-reader`
  only) invariant and coupling language semantics to a specific async runtime.
- **Storing a live `lazyflow::Pipe<Value>` inside `Value::Pipe`**:
  `lazyflow::Pipe` closures cannot be serialized to EDN text, breaking ADR-006's
  `IoCache::to_text` continuation snapshots and preventing structural inspection
  of a pipeline before execution.
- **Modelling stream pipelines through `Dialect::command` handles without a
  `(pipe T)` type**: `CommandSig` only accepts `CommandType` data values, so
  per-element klisp closures (`(fn [x] (* x 2))`) cannot be passed to stream
  operators.
- **Per-element `Journal` entries**: recording every stream item in `Journal`
  turns a bounded-memory stream of $10^6$ items into an unbounded in-memory and
  on-disk journal, defeating streaming back-pressure.
- **Effectful per-element callbacks (`pipe/eval_map`, `pipe/for_each` taking
  `(fn (A) (io B))`) in ADR-009**: either requires an unjournaled side-effect
  runner that breaks ADR-001's replay guarantee or a per-element sub-journal
  that breaks streaming memory bounds; keeping stream callbacks pure keeps all
  IO at the stream source and terminal boundaries.
- **Deferring time-based operators (`chunks_timeout`, `throttle`, `debounce`,
  `timeout`, `delay_by`) to host-only `PipeRegistry` sources**: prevents klisp
  authors from expressing micro-batching and rate-limiting policies directly in
  klisp pipeline definitions.
- **Serializing raw `Value::Pipe` and `Value::Func` directly in `Journal`
  entries**: alters the v1 journal text format (`src/journal.rs`), whereas
  `PipeTerminal::to_journal_command` encodes the pipeline AST and closure
  captures as canonical data `Value`s inside the existing v1 `JournalEntry`.

## Consequences

- `klisp` stays 100% synchronous and single-dependency (`clojure-reader` only)
  across all Cargo feature combinations, including `--all-features`.
- `PipeVal` and `PipeTerminal` are pure data blueprints in `klisp`, so any host
  can inspect, optimize, serialize (`IoCache::to_text`), or test them without
  starting a Tokio runtime, while `klisp-lazyflow` provides the production
  `lazyflow::Pipe<Value>` execution engine.
- Terminal-level journaling keeps `Journal` size proportional to the number of
  stream terminals (bounded by `ChainLimits.max_steps`), at the trade-off that
  if a process crashes mid-stream before a terminal finishes, the terminal
  re-runs from stream start on recovery (matching `lazyflow::Pipe::retry`
  semantics).

## Measurement plan

Run from the klisp repository root. A `cargo test <filter>` gate passes only if
it runs at least one test.

- **Single-dependency invariant under `--all-features`**:
  `cargo tree --all-features --edges normal --depth 1` in `klisp` lists only
  `clojure-reader`.
- **Pipe type rules & purity**: `cargo test --features pipe pipe_type_rules`
  verifies Hindley-Milner inference for `pipe/*` sources, operators, and
  terminals, refuses `=` / `!=` on `(pipe T)`, allows pure helper `def`s to
  return `(pipe T)` without `^(io _)`, and requires `^(io _)` on functions
  returning terminal `(io R)` results.
- **Closure invocation & terminal stepping in `klisp`**:
  `cargo test --features pipe pipe_step_and_snapshot` verifies `apply_func` on
  captured closures, `step` / `step_cached` yielding `PipeTerminal`, $O(1)$
  journal replay of a completed terminal, and `IoCache::to_text` / `from_text`
  round-tripping a suspended `PipeVal`.
- **`klisp-lazyflow` execution & budgets**:
  `cargo test` in `klisp-lazyflow` verifies lowering an infinite `pipe/iterate`
  or `pipe/unfold` pipeline through `pipe/filter`, `pipe/map`, and `pipe/take`
  into `lazyflow::Pipe<Value>`, fan-out of a cloned `(pipe T)` inside
  `io/both`, and `PipeLimits` (`per_element_fuel`, `max_total_fuel`,
  `max_elements`, `CancelToken`) aborting a runaway stream with a bounded error.
