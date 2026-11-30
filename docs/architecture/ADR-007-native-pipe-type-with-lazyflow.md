---
id: ADR-007
title: Native lazy stream blueprints (pipe T) backed by lazyflow under a pipe feature
status: proposed
date: 2026-11-30
status_date: 2026-11-30
summary: Add a pure (pipe T) stream blueprint type and pipe/* builtins lowered to lazyflow::Pipe under an optional pipe feature
depends_on: [ADR-001, ADR-004, ADR-005, ADR-006]
supersedes: []
superseded_by: []
---

# ADR-007: Native lazy stream blueprints (pipe T) backed by lazyflow under a pipe feature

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
3. **`lazyflow` models streams as pure, cloneable blueprints.** In `lazyflow`, a
   `Pipe<B>` is an inert, cloneable stream blueprint where no data flows until a
   terminal (`collect`, `fold`, `first`, `for_each`) runs on Tokio. That split
   matches klisp's purity boundary: constructing and transforming a stream
   blueprint is pure, while draining a blueprint is an `(io T)` effect.

## Decision

1. **Optional `pipe` Cargo feature (in `klisp`, implying `io`).**
   - A new `pipe = ["io", "dep:lazyflow"]` Cargo feature enables `(pipe T)` and
     pulls in `lazyflow` as an optional dependency.
   - Without `pipe`, `cargo tree --edges normal --depth 1` continues to list
     only `clojure-reader`, preserving ADR-004's single-dependency baseline for
     non-streaming hosts.
2. **Pure `(pipe T)` type and purity rules (`src/types.rs`, `src/typer.rs`).**
   - Add `Type::Pipe(Box<Type>)`, formatted as `(pipe T)`.
   - Building, transforming, and branching a `(pipe T)` value is pure and
     requires no `^(io _)` return hint on intermediate helper functions (inside
     a module, a private `def` may take or return `(pipe T)`).
   - Like `Func` and `Io`, `(pipe T)` is refused by `=` and `!=` at typecheck
     time and is not a top-level boundary parameter or return type; top-level
     functions consume a `(pipe T)` through a terminal returning `(io R)`.
3. **Declarative `PipeVal` AST in runtime values (`src/value.rs`).**
   - `Value::Pipe(Pipe)` wraps `Arc<PipeVal>`, an explicit algebraic tree of
     stream stages rather than an opaque `lazyflow::Pipe<Value>` trait object:
     - **Pure sources**: `FromList(ListVal)`, `Empty`, `Once(Value)`,
       `Iterate { init: Value, step: Func }`,
       `Unfold { seed: Value, step: Func }`.
     - **Host sources**: `Source { name: Arc<str>, args: Vec<Value> }`,
       registered on `Dialect` with `Dialect::pipe_source(CommandSig)` where
       `params` are `CommandType` and `ret` is the stream element `CommandType`
       (typed in klisp as `(P1 .. Pn) -> (pipe R)`).
     - **Pure operators**: `Map(Arc<PipeVal>, Func)`,
       `Filter(Arc<PipeVal>, Func)`, `FilterMap(Arc<PipeVal>, Func)`,
       `FlatMap(Arc<PipeVal>, Func)`, `Take(Arc<PipeVal>, i64)`,
       `Drop(Arc<PipeVal>, i64)`, `TakeWhile(Arc<PipeVal>, Func)`,
       `Chunks(Arc<PipeVal>, i64)`, `Merge(Vec<Arc<PipeVal>>)`,
       `Zip(Arc<PipeVal>, Arc<PipeVal>)`.
     - **Effectful operator**: `EvalMap(Arc<PipeVal>, Func)` where
       `Func : (fn (A) (io B))`.
   - Because `PipeVal` contains only `Value` and `Func` (`chunk_id` +
     `captures` from ADR-006), `PipeVal` is cheaply cloneable (`Arc::clone` for
     fan-out) and serializable in `IoCache::to_text()` / `from_text()`.
4. **Terminals return `(io R)` via `IoVal::PipeTerminal`.**
   - `pipe/fold : ((pipe 'a), 'b, (fn ('b 'a) 'b)) -> (io 'b)`
   - `pipe/collect : ((pipe 'a)) -> (io (list 'a))`
   - `pipe/first : ((pipe 'a)) -> (io (option 'a))`
   - `pipe/count : ((pipe 'a)) -> (io int)`
   - `pipe/for_each : ((pipe 'a), (fn ('a) (io 'b))) -> (io int)` (returns
     element count processed)
5. **`lazyflow` lowering driver and terminal-level `Journal` entries.**
   - Lowering compiles `Arc<PipeVal>` into a `lazyflow::Pipe<Value>`:
     - `Source { name, args }` invokes the host's registered source factory in
       `PipeRegistry`.
     - Closure stages (`Map`, `Filter`, `FilterMap`, `TakeWhile`, `Fold`) clone
       an `Arc<BytecodeProgram>` and evaluate the closure on a fresh `Machine`
       per element under `PipeLimits` (`per_element_fuel`, `max_total_fuel`,
       `max_elements`, `memory_limit`, and a `lazyflow::CancelToken` linked to
       the budget cancellation flag).
     - `Take`, `Drop`, `Chunks`, `Merge`, and `Zip` map directly to their
       `lazyflow::Pipe` counterparts (`take`, `skip`, `chunks`, `Pipe::merge`,
       `zip`).
   - In `Journal`, a completed `IoVal::PipeTerminal` records a **single
     terminal entry** (`command: "pipe/<terminal>"`, canonicalized pipeline
     descriptor and terminal args, and the final reduced `Value` or `:error`).
     Replaying a journaled chain resolves a completed terminal in $O(1)$ from
     the journal without re-running the stream.

### Rejected alternatives

- **External `klisp-lazyflow` bridge crate (Option B) instead of a `pipe`
  feature inside `klisp`**: splits the `(pipe T)` type rules, `PipeVal` AST, and
  `lazyflow` lowering across two repositories, requiring extra public hooks for
  VM closure invocation (`Machine::apply`). An optional `pipe` feature in
  `klisp` keeps VM internals private while leaving default builds
  zero-async.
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

## Consequences

- Hosts that do not enable `pipe` pay zero compile-time or dependency cost;
  `clojure-reader` remains the sole default dependency.
- Hosts that enable `pipe` can let untrusted klisp code compose, branch, and
  reduce lazy `lazyflow` streams while enforcing per-element fuel, cumulative
  stream fuel, element-count caps, and cooperative cancellation.
- Terminal-level journaling keeps `Journal` size proportional to the number of
  stream terminals (bounded by `ChainLimits.max_steps`), at the trade-off that
  if a process crashes mid-stream before a terminal finishes, the terminal
  re-runs from stream start on recovery (matching `lazyflow::Pipe::retry`
  semantics).

## Measurement plan

Run from the klisp repository root. A `cargo test <filter>` gate passes only if
it runs at least one test.

- **Default dependency isolation**: `cargo tree --edges normal --depth 1` lists
  only `clojure-reader` when `pipe` is not enabled.
- **Pipe type rules & purity**: `cargo test --features pipe pipe_type_rules`
  verifies Hindley-Milner inference for `pipe/*` sources, operators, and
  terminals, refuses `=` / `!=` on `(pipe T)`, allows pure helper `def`s to
  return `(pipe T)` without `^(io _)`, and requires `^(io _)` on functions
  returning terminal `(io R)` results.
- **Lazy execution & `lazyflow` lowering**:
  `cargo test --features pipe pipe_lazyflow_execution` verifies that an infinite
  `pipe/iterate` or `pipe/unfold` pipeline followed by `pipe/filter`,
  `pipe/map`, and `pipe/take` terminates and produces the expected result via
  `lazyflow::Pipe`, and that a cloned `(pipe T)` value fans out to two
  independent terminals inside `io/both`.
- **Stream budgets & cancellation**:
  `cargo test --features pipe pipe_budget_limits` verifies `per_element_fuel`,
  `max_total_fuel`, `max_elements`, and `CancelToken` aborting a runaway stream
  with a bounded `CallError`.
- **Journal replay & snapshot serialization**:
  `cargo test --features pipe pipe_journal_and_snapshot` verifies that a
  completed terminal records one `JournalEntry`, replays in $O(1)$ without
  re-invoking the host `PipeRegistry` source, and round-trips a suspended
  `PipeVal` continuation through `IoCache::to_text` / `from_text`.

## Open questions

- Should `pipe/eval_map` and `pipe/for_each` execute inner `(io B)` actions
  against an unjournaled per-element command executor, or record a bounded
  sub-journal keyed by `(terminal_index, element_index)`?
- Should time-windowed `lazyflow` operators (`chunks_timeout`, `debounce`,
  `throttle`, `rate_limit`) be built-in `pipe/*` forms taking integer
  milliseconds, or left to host-registered `Dialect::pipe_source` / transform
  commands?
