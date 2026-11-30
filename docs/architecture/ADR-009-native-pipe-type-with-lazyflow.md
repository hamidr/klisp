---
id: ADR-009
title: Native lazy stream blueprints (pipe T) and external klisp-lazyflow driver
status: implementing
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
`filter`, `fold` in `src/builtins.rs`), fixed-arity heterogeneous tuples
(`[a b] : (tuple A B)` in ADR-007), and journaled `(io T)` actions with
direct-style `!` / `io/await` VM continuation snapshots (ADR-001, ADR-005,
ADR-006, ADR-008). However, it cannot express pull-based, back-pressured,
bounded-memory or infinite stream processing:

1. **In-memory lists materialize eagerly.** `(map f xs)` and `(filter p xs)`
   allocate full intermediate lists in VM memory (`src/eval.rs`), cannot
   represent infinite or async host streams (`iterate`, `unfold`, SSE, TCP, DB
   cursors), and cannot short-circuit upstream production on `(take 10)`.
2. **Host `Dialect::command` signatures only accept data values.** Under
   ADR-001 and ADR-007, command parameters are restricted to `CommandType`
   (`int`, `float`, `bool`, `text`, options, lists, maps, tuples in
   `src/io.rs`). A host cannot register stream combinators as ordinary IO
   commands because `CommandSig` cannot accept first-class klisp closures
   (`(fn [x] ...)`).
3. **`klisp` is strictly synchronous and single-dependency.** Under ADR-004,
   `klisp` depends only on `clojure-reader`, with zero async runtime or Tokio in
   its dependency tree. Meanwhile, `lazyflow` models streams on Tokio as inert,
   cloneable `Pipe<B>` blueprints where no data flows until a terminal
   (`collect`, `fold`, `first`, `count`, `for_each`) runs.

## Decision

1. **Zero-async `pipe` feature in `klisp` + external `klisp-lazyflow` bridge crate.**
   - In `klisp`, an optional `pipe = ["io"]` Cargo feature adds the `(pipe T)`
     type, `pipe/*` built-ins, `PipeVal` / `PipeTerminal` ASTs, and
     `StepResult::Pipe` with zero new crate dependencies (`clojure-reader`
     remains the sole dependency of `klisp` even when `--all-features` is
     enabled).
   - A separate bridge crate (`klisp-lazyflow/`, excluded from the root `klisp`
     package so `cargo tree` in `klisp` stays untouched) depends on `klisp`
     (`features = ["pipe"]`) and `lazyflow`, lowering `klisp::PipeTerminal`
     trees into `lazyflow::Pipe<Value>` pipelines and driving them on Tokio.
2. **Pure `(pipe T)` type and callback purity scope rules (`src/types.rs`, `src/typer.rs`).**
   - Add `Type::Pipe(Box<Type>)`, formatted as `(pipe T)`.
   - Building, transforming, and branching a `(pipe T)` value is pure and
     requires no `^(io _)` return hint on intermediate helper functions (inside
     a module, a private `def` may take or return `(pipe T)`).
   - Like `Func` and `Io`, `(pipe T)` is refused by `=` and `!=` at typecheck
     time and is not a top-level boundary parameter or return type; top-level
     functions consume a `(pipe T)` through a terminal returning `(io R)`
     (typically unwrapped in direct style via `(! (pipe/collect p))` from
     ADR-008).
   - Using ADR-008's `in_io_scope` check, callbacks passed to pure stream
     constructors and operators (`pipe/iterate`, `pipe/unfold`, `pipe/map`,
     `pipe/filter`, `pipe/filter_map`, `pipe/flat_map`, `pipe/take_while`,
     `pipe/scan`, `pipe/fold`) are typechecked with `in_io_scope = false` so the
     typechecker statically refuses `!` / `io/await` inside pure stream stages.
     Effectful callbacks in `pipe/eval_map` (`((pipe 'a), (fn ('a) (io 'b))) -> (pipe 'b)`)
     and `pipe/for_each` (`((pipe 'a), (fn ('a) (io 'b))) -> (io int)`) take
     `(fn ('a) (io 'b))` functions (which may be written with `^(io _)` and
     direct-style `!`).
3. **Public, inspectable `PipeVal` AST (`src/value.rs`).**
   - `Value::Pipe(Pipe)` wraps `Arc<PipeVal>`, an explicit algebraic tree of
     stream stages exposed publicly so external drivers (`klisp-lazyflow`) can
     compile it:
     - **Pure sources**:
       - `FromList(ListVal)` (`pipe/from_list : ((list 'a)) -> (pipe 'a)`),
       - `Empty` (`pipe/empty : () -> (pipe 'a)`),
       - `Once(Value)` (`pipe/once : ('a) -> (pipe 'a)`),
       - `Iterate { init: Value, step: Func }`
         (`pipe/iterate : ('a, (fn ('a) 'a)) -> (pipe 'a)`),
       - `Unfold { seed: Value, step: Func }`
         (`pipe/unfold : ('s, (fn ('s) (option (tuple 'a 's)))) -> (pipe 'a)` via
         ADR-007 tuples).
     - **Host sources**: `Source { name: Arc<str>, args: Vec<Value> }`,
       registered on `Dialect` with `Dialect::pipe_source(CommandSig)` where
       `params` are `CommandType` and `ret` is the stream element `CommandType`
       (typed in klisp as `(P1 .. Pn) -> (pipe R)`).
     - **Pure operators**:
       - `Map(Arc<PipeVal>, Func)` (`pipe/map : ((pipe 'a), (fn ('a) 'b)) -> (pipe 'b)`),
       - `Filter(Arc<PipeVal>, Func)` (`pipe/filter : ((pipe 'a), (fn ('a) bool)) -> (pipe 'a)`),
       - `FilterMap(Arc<PipeVal>, Func)`
         (`pipe/filter_map : ((pipe 'a), (fn ('a) (option 'b))) -> (pipe 'b)`),
       - `FlatMap(Arc<PipeVal>, Func)`
         (`pipe/flat_map : ((pipe 'a), (fn ('a) (pipe 'b))) -> (pipe 'b)`),
       - `Scan { upstream: Arc<PipeVal>, init: Value, step: Func }`
         (`pipe/scan : ((pipe 'a), 's, (fn ('s 'a) 's)) -> (pipe 's)`),
       - `Take(Arc<PipeVal>, i64)` (`pipe/take : ((pipe 'a), int) -> (pipe 'a)`),
       - `Drop(Arc<PipeVal>, i64)` (`pipe/drop : ((pipe 'a), int) -> (pipe 'a)`),
       - `TakeWhile(Arc<PipeVal>, Func)`
         (`pipe/take_while : ((pipe 'a), (fn ('a) bool)) -> (pipe 'a)`),
       - `Chunks(Arc<PipeVal>, i64)`
         (`pipe/chunks : ((pipe 'a), int) -> (pipe (list 'a))`),
       - `Merge(Vec<Arc<PipeVal>>)`
         (`pipe/merge : ((list (pipe 'a))) -> (pipe 'a)`),
       - `Zip(Arc<PipeVal>, Arc<PipeVal>)`
         (`pipe/zip : ((pipe 'a), (pipe 'b)) -> (pipe (tuple 'a 'b))`),
       - `Enumerate(Arc<PipeVal>)`
         (`pipe/enumerate : ((pipe 'a)) -> (pipe (tuple int 'a))`).
     - **Effectful operator**:
       - `EvalMap(Arc<PipeVal>, Func)`
         (`pipe/eval_map : ((pipe 'a), (fn ('a) (io 'b))) -> (pipe 'b)`).
     - **Time-based operators (integer milliseconds)**:
       - `ChunksTimeout { upstream: Arc<PipeVal>, size: i64, timeout_ms: i64 }`,
       - `Throttle { upstream: Arc<PipeVal>, ms: i64 }`,
       - `Debounce { upstream: Arc<PipeVal>, ms: i64 }`,
       - `Timeout { upstream: Arc<PipeVal>, ms: i64 }`,
       - `DelayBy { upstream: Arc<PipeVal>, ms: i64 }`.
   - Because `PipeVal` contains only `Value` and `Func` (`chunk_id` +
     `captures` from ADR-006), `PipeVal` is cheaply cloneable (`Arc::clone` for
     fan-out) and serializable in `IoCache::to_text()` / `from_text()`.
   - `CompiledFn::apply_func(&self, func: &Func, args: &[Value], limits: &Limits) -> CallOutcome`
     and `CompiledFn::step_func(&self, func: &Func, args: &[Value], journal: &Journal, limits: &ChainLimits) -> StepOutcome`
     provide bounded, public entry points for `klisp-lazyflow` to invoke a
     captured pure `Func` or step a captured `^(io _)` `Func` per stream element
     under per-element fuel and memory limits without exposing VM internals.
4. **Terminals return `(io R)` and yield `StepResult::Pipe` to the host.**
   - Built-in terminals construct `IoVal::Pipe(PipeTerminal)`:
     - `pipe/fold : ((pipe 'a), 'b, (fn ('b 'a) 'b)) -> (io 'b)` (supports ADR-007
       heterogeneous tuple accumulators such as `[sum count] : (tuple int int)`),
     - `pipe/collect : ((pipe 'a)) -> (io (list 'a))`,
     - `pipe/first : ((pipe 'a)) -> (io (option 'a))`,
     - `pipe/count : ((pipe 'a)) -> (io int)`,
     - `pipe/for_each : ((pipe 'a), (fn ('a) (io 'b))) -> (io int)` (returns
       count of processed elements).
   - Because terminals return `(io R)`, they compose directly with ADR-008's `!`
     and `io/await` (`(! (pipe/collect p))`), `io/both`, and `io/catch`.
   - When `CompiledFn::step` / `step_cached` / `step_batch` reaches an
     `IoVal::Pipe(terminal)` not yet in `Journal`, it yields
     `StepResult::Pipe { index, terminal }` (or `BatchStepItem::Pipe { index, terminal }`
     in `step_batch`).
   - `PipeTerminal::to_journal_command(&self) -> Command` converts the
     `PipeTerminal` AST (including closure `chunk_id` and `captures` encoded as
     canonical data `Value`s) into `Command { name: "pipe/<terminal>", args: Vec<Value> }`.
     Once `klisp-lazyflow` finishes draining the pipeline, it records a **single
     terminal entry** in `Journal` (`journal.push` or `journal.push_error`)
     using that canonical command and the reduced `Value`. Replaying a journaled
     chain verifies the canonical pipeline descriptor against the journal entry
     and resolves a completed terminal in $O(1)$ without re-running the stream
     or changing the v1 journal text format.
5. **`klisp-lazyflow` lowering driver (`klisp-lazyflow/`).**
   - `klisp-lazyflow` compiles `&PipeVal` + `&CompiledFn` into a
     `lazyflow::Pipe<Value>` and drives `PipeTerminal` to a `Value`:
     - `Source { name, args }` invokes the host's registered async source
       factory in `klisp_lazyflow::PipeRegistry`.
     - Pure closure stages (`Iterate`, `Unfold`, `Map`, `Filter`, `FilterMap`,
       `FlatMap`, `Scan`, `TakeWhile`, `Fold`) call
       `compiled_fn.apply_func(&func, &args, &elem_limits)` per item, tracking
       cumulative fuel and element count against `PipeLimits` and linking
       `lazyflow::CancelToken` to the budget cancellation flag.
     - Effectful closure stages (`EvalMap`, `ForEach`) drive
       `compiled_fn.step_func(&func, &[elem], &sub_journal, &elem_chain_limits)`
       against a host async command handler registered on `PipeRegistry`.
     - `Take`, `Drop`, `Chunks`, `Merge`, `Zip`, `Enumerate`, and the time-based
       operators (`ChunksTimeout`, `Throttle`, `Debounce`, `Timeout`, `DelayBy`
       using `Duration::from_millis(ms.max(0) as u64)`) lower directly to their
       `lazyflow::Pipe` methods.

### Rejected alternatives

- **Pulling `lazyflow` and Tokio directly into `klisp` under the `pipe` Cargo
  feature (Option A)**: brings an async runtime into `klisp`'s `Cargo.lock` and
  `--all-features` builds, breaking ADR-004's single-dependency (`clojure-reader`
  only) invariant and coupling language semantics to a specific async runtime.
- **Storing a live `lazyflow::Pipe<Value>` inside `Value::Pipe`**:
  `lazyflow::Pipe` closures cannot be serialized to EDN text, breaking ADR-006's
  and ADR-008's `IoCache::to_text` continuation snapshots and preventing
  structural inspection of a pipeline before execution.
- **Modelling stream pipelines through `Dialect::command` handles without a
  `(pipe T)` type**: `CommandSig` only accepts `CommandType` data values, so
  per-element klisp closures (`(fn [x] (* x 2))`) cannot be passed to stream
  operators.
- **Per-element outer `Journal` entries**: recording every stream item in the
  outer `Journal` turns a bounded-memory stream of $10^6$ items into an
  unbounded in-memory and on-disk journal, defeating streaming back-pressure.
- **Allowing `!` / `io/await` inside pure stream callbacks (`pipe/map`,
  `pipe/filter`, `pipe/fold`)**: hides per-element side effects inside pure
  operators; enforcing `in_io_scope = false` on pure callbacks and providing
  explicit `pipe/eval_map` and `pipe/for_each` keeps pure and effectful stream
  stages distinct at the type level.
- **Serializing raw `Value::Pipe` and `Value::Func` directly in `Journal`
  entries**: alters the v1 journal text format (`src/journal.rs`), whereas
  `PipeTerminal::to_journal_command` encodes the pipeline AST and closure
  captures as canonical data `Value`s inside the existing v1 `JournalEntry`.

## Consequences

- `klisp` stays 100% synchronous and single-dependency (`clojure-reader` only)
  across all Cargo feature combinations, including `--all-features`.
- `PipeVal` and `PipeTerminal` are pure data blueprints in `klisp` that compose
  directly with ADR-007 tuples (`pipe/unfold`, `pipe/zip`, `pipe/enumerate`,
  tuple `pipe/fold` accumulators) and ADR-008 direct-style `!` / `io/await`
  (`(! (pipe/collect p))`, `pipe/eval_map`, `pipe/for_each`).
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
- **Pipe type rules & callback purity**: `cargo test --features pipe pipe_type_rules`
  verifies Hindley-Milner inference for `pipe/*` sources (including
  `Dialect::pipe_source`), operators (including tuple-based `pipe/unfold`,
  `pipe/zip`, `pipe/enumerate`, `pipe/scan`, and effectful `pipe/eval_map`),
  and terminals (`pipe/fold`, `pipe/collect`, `pipe/first`, `pipe/count`,
  `pipe/for_each`), refuses `=` / `!=` on `(pipe T)`, refuses `!` / `io/await`
  inside pure stream callbacks (`pipe/map`, `pipe/filter`, `pipe/fold`), and
  allows `!` inside `pipe/eval_map` and `pipe/for_each` callbacks.
- **Closure invocation, terminal stepping & snapshot serialization in `klisp`**:
  `cargo test --features pipe pipe_step_and_snapshot` verifies `apply_func` and
  `step_func` on captured closures, `step` / `step_cached` / `step_batch`
  yielding `PipeTerminal` (including via direct-style `(! (pipe/collect p))`),
  $O(1)$ journal replay of a completed terminal via `to_journal_command`, and
  `IoCache::to_text` / `from_text` round-tripping a suspended `PipeVal` and
  `PipeTerminal`.
- **`klisp-lazyflow` execution & budgets**:
  `cargo test --manifest-path klisp-lazyflow/Cargo.toml` verifies lowering
  infinite `pipe/iterate` and `pipe/unfold` pipelines through `pipe/filter`,
  `pipe/map`, `pipe/scan`, `pipe/eval_map`, `pipe/chunks_timeout`, and
  `pipe/take` into `lazyflow::Pipe<Value>`, fan-out of a cloned `(pipe T)`
  inside `(! (io/both ...))`, and `PipeLimits` (`per_element_fuel`,
  `max_total_fuel`, `max_elements`, `CancelToken`) aborting a runaway stream
  with a bounded error.

## Tasks

- [x] T1 Add `pipe = ["io"]` Cargo feature, `Type::Pipe(Box<Type>)`, `Dialect::pipe_source`, `pipe/*` built-in declarations and Hindley-Milner type schemes (with `in_io_scope = false` purity enforcement on pure stream callbacks), and `pipe_type_rules` tests (`Cargo.toml`, `src/types.rs`, `src/builtins.rs`, `src/typer.rs`, `src/lib.rs`, `src/typing_tests.rs`).
- [ ] T2 Add public `PipeVal` and `PipeTerminal` ASTs (`Value::Pipe`, `IoVal::Pipe`), `PipeTerminal::to_journal_command`, `StepResult::Pipe`, `CompiledFn::apply_func` and `CompiledFn::step_func`, `IoCache` / artifact EDN serialization for `PipeVal` and `PipeTerminal`, `README.md` docs, and `pipe_step_and_snapshot` tests (`src/value.rs`, `src/builtins.rs`, `src/io.rs`, `src/artifact.rs`, `src/lib.rs`, `src/io_tests.rs`, `README.md`) (after: T1).
- [ ] T3 Create `klisp-lazyflow` bridge crate (`klisp-lazyflow/Cargo.toml`, `klisp-lazyflow/src/lib.rs`) lowering `PipeVal` and `PipeTerminal` into `lazyflow::Pipe<Value>` with `PipeRegistry`, `PipeLimits` (`per_element_fuel`, `max_total_fuel`, `max_elements`, `CancelToken`), and end-to-end async stream tests (after: T2).
- [ ] G1 Run `cargo tree --all-features --edges normal --depth 1` and verify `clojure-reader` is the sole normal dependency of `klisp` (after: T1, T2).
- [x] G2 Run `cargo test --features pipe pipe_type_rules` and verify `(pipe T)` inference and callback purity rules pass (after: T1).
- [ ] G3 Run `cargo test --features pipe pipe_step_and_snapshot` and verify `apply_func`, `step_func`, `StepResult::Pipe`, `to_journal_command` replay, and `IoCache` serialization pass (after: T2).
- [ ] G4 Run `cargo test --manifest-path klisp-lazyflow/Cargo.toml` and verify end-to-end `lazyflow::Pipe<Value>` execution, fan-out, `pipe/eval_map`, and `PipeLimits` enforcement pass (after: T3).
