---
id: ADR-001
title: IO as values, performed by the host through journaled steps
status: implemented
date: 2026-11-24
status_date: 2026-11-28
summary: IO is an inert (io T) value the host performs; functions resume through a replayed journal under chain limits
depends_on: [ADR-004]
supersedes: []
superseded_by: []
---

# ADR-001: IO as values, performed by the host through journaled steps

## Context

PRD-001 phase 2 asks for functions that request IO while the host decides
whether, where and when it happens. The inherited language core
has no IO at all: the BLisp fork deleted BLisp's `IO`/`Pure` effect system
with its FFI. BLisp marked a function `IO` and let it act during
evaluation. A host that reorders, repeats or replays evaluation (such as a
query planner or commit replay) cannot let IO run there: a replayed
body would send twice.

Two facts of the current code bear on this. `=` carries no type constraint,
so `(= f f)` on two functions type-checks and evaluates to `false`
(`Value`'s `PartialEq` falls through to `false` for functions). The default
call fuel is `DEFAULT_FUEL = 1_000_000` (`budget.rs`).

## Decision

1. **IO as values.** New type `(io T)`. IO commands are generic: the host
   registers each with a typed signature (`post : (text, text) -> io int`);
   klisp never knows what one does and never performs it.
   - `(io/done e) : io T` when `e : T`.
   - `(io/then m k) : io B` when `m : io A` and `k : (A) -> io B`.
   - `(c e1 .. en) : io R` for a registered `c : (P1..Pn) -> R`.
   - No eliminator: no builtin has type `io T -> T`.
   - `=` and `!=` gain a constraint refusing `io` and functions.
2. **Pure by default.** Parameters are boundary types, so `io` cannot be
   passed in. A function whose result is not hinted `^(io _)` refuses an
   `io` result through the existing boundary check; `^(io _)` may be written
   directly on `fn`, and ADR-002 later lets host/prelude kind macros (such as
   `action`) add that hint.
3. **IO only through the host.** A body cannot call IO; it returns commands,
   and only the host's driver executes them, in whatever execution context
   the host provides (such as a commit, a trigger or a query).
4. **Journal step API.** `step(args, journal, limits)` returns `Done(value)`
   or `Command { index, command }`. The host executes the command, appends
   an entry to the journal and calls again. Each step replays the body from
   the start, answering commands from the journal, so a step is a pure
   function of `(args, journal)` and `(name, args, index)` is a natural
   idempotency key. Each entry is the command's name, its arguments and its
   result; replay compares the command it reaches with the entry, so a
   function redefined mid-chain fails with `Journal` rather than consuming
   another command's result. `step` serves every function kind; `call`
   becomes one `step` expecting `Done`. New errors: `Steps` (cap reached),
   `ResultType` (an entry does not match its command's result type),
   `Journal` (replay diverged from the journal).
5. **Chain limits.** One fuel budget across the whole chain, replay
   included, so fuel bounds the CPU a chain actually spends; a cap on the
   number of commands (default 16, settable per call through
   `ChainLimits.max_steps`); the host's deadline through `limits.cancel`.
6. **`io/do` sugar (deferred to ADR-002).** `(io/do [x m1 y m2] body)` is a
   standard-prelude macro expanding to nested `io/then`, added once pattern
   macros land in ADR-002; `io/then` is available directly here.
7. **Strict evaluation.** Everything evaluates where written; only commands
   are deferred, as inert values, and a continuation runs only when `step`
   reaches it.
8. **Command boundary.** Command arguments and results may be boundary
   scalars, their option, or lists and maps of them. Function parameters
   and the final result of an IO kind stay scalar, so commands and
   functions have separate boundary types.
9. **Stored journal form.** A journal prints and reads back as klisp data
   text through the existing reader, headed by a format version; every
   later release of the same major version reads it (PRD-001 R7).

### Rejected alternatives

- **Effect types (BLisp or Koka style)**: IO still runs during evaluation,
  so host reordering and replay repeat it; also roughly doubles the typer.
- **Capabilities** (`^http h` arguments): same evaluation-time problem; kept
  as a possible per-command permission layer over IO values later.
- **Stay pure, defer IO**: leaves the host with no IO route at all.
- **Commands built into klisp** (e.g. `http/post`): ties the crate to one
  host's needs.
- **Held in-memory continuations** instead of a journal: closures cannot be
  persisted, which would close off a durable outbox on the host side; a
  continuation cache may still be added behind the same API.
- **Journal of bare results**: a same-typed divergence goes unnoticed.
- **Journal entries with a digest of the command**: makes a hash over
  `Value` part of the format, and hosts cannot audit the journal.
- **Pinning the journal to a source hash**: aborts chains on harmless
  redefinitions and misses divergence within one version.
- **`io/then` only**: chains near the step cap nest too deeply to read.
- **`io/do` only**: loses passing a continuation as a value.
- **`io/do` as a special form in `lower.rs`**: with macros it is ordinary
  sugar, not core syntax.
- **Lazy evaluation by default**: errors fire late or never, thunks leak,
  fuel blame moves, and the evaluator needs a rewrite, for no gain in small
  total bodies.
- **Opt-in `delay`/`force`**: a concept with no current use.
- **Scalar-only command results**: hosts would encode collections as text,
  and the language has no parser builtins.
- **Scalar-only command arguments**: a batch of n items becomes n commands,
  hitting the step cap.
- **Host-defined record types**: records are a large addition to the type
  system; lists and maps come first.
- **A default cap of 64 commands**: about 2,080 replayed evaluations per
  chain by default, before any measurement.
- **No default cap**: every user picks a number before a first chain.
- **Charging only new work, not replay**: replay cost would escape fuel,
  bounded only by the step cap.
- **Per-step fuel only**: an endless fetch-then-fetch chain never stops.
- **Single command per IO kind**: functions could not react to IO results.
- **An optional `serde` feature for journals**: derived shapes change with
  refactors, and klisp would take a dependency for a format it can print
  itself.
- **Leaving journal storage to each host**: every host would re-solve
  versioning, and R7 would stop being a klisp promise.

## Consequences

- Purity is structural: no effect annotation to check, and no body can act.
- n chained commands cost O(n^2) re-evaluation under replay, bounded by the
  step cap.
- When a command runs relative to a host transaction, and what delivery
  guarantee holds, are host decisions; the journal keeps a durable outbox
  possible but klisp does not choose.

## Measurement plan

Run from the klisp repository root. A `cargo test <filter>` gate passes
only if it runs at least one test: a filter that matches nothing exits 0,
so zero tests run is a failure.

- **Purity**: `cargo test io_result_refused_without_io_hint` and
  `cargo test io_parameter_refused` pass.
- **Type rules**: `cargo test io_type_rules` covers Done, Then, Cmd, the
  absent eliminator, and `=` refusing `io` and functions.
- **Step API**: `cargo test journal_step` drives the `post` example to
  `Command { index: 0 }`, then `Done(true)`; a proptest shows equal
  `(args, journal)` give an equal step.
- **Errors**: `cargo test chain_limits` hits `Steps`, the chain's fuel total
  (replay charged), `ResultType` and `Journal`.
- **Command containers**: `cargo test command_containers` passes a list
  argument to a command, resumes with a list and a map result, and refuses
  a mismatched element type in either direction.
- **Robustness**: `scripts/fuzz.sh declare_and_step 300` (a wrapper over
  `cargo fuzz run` with libFuzzer's `max_total_time`) finds no panic in a
  five-minute run.
- **Stored journals**: a proptest prints and reads back journals with every
  value shape, and `cargo test journal_corpus` resumes the stored journals
  of every earlier release of the current major version.
- **Replay cost**: `KLISP_RUN_BENCH=1 cargo bench --bench step_replay`
  records chains of 1, 4 and 16 commands; the 16-command chain completes
  within default fuel.

## Tasks

- [x] T1: Add `(io T)` type, `^(io _)` return hint, `io/done`, `io/then`, and `=`/`!=` refusal for `io` and functions.
- [x] T2: Add host command registration (`Dialect`), command container boundary types, and iterative journaled `step` replay with chain fuel and step caps.
- [x] T3: Add versioned EDN text journal codec, v1 journal corpus, `step_replay` benchmark, and `declare_and_step` fuzz target.
- [x] G1: Verify purity, type rules, step API, chain limits, command containers, and stored journal tests under `cargo test --features io`.
