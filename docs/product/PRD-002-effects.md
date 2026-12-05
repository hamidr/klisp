---
id: PRD-002
title: Effects as klisp's unifying abstraction
status: proposed
date: 2026-12-05
status_date: 2026-12-05
summary: One effect model for IO, failure and optional values, replacing per-family combinators
depends_on: [PRD-001]
supersedes: []
superseded_by: []
phases_total: 3
phases_done: 0
---

# PRD-002: Effects as klisp's unifying abstraction

## Problem

klisp scripts work with four families of "values in a context": lists,
optional values, pipes (host-run streams), and IO. Each family grew its own
vocabulary, argument order and error story, so a script that moves data
through more than one of them reads as a series of translations rather than
one pipeline.

Authors writing long pipelines that start in a pipe and finish in IO hurt
most. A chain that reads naturally with one threading macro breaks at the
first step whose arguments come in a different order (`io/map` takes the
function first, `io/then` the action first, pipe stages the pipe first),
and the author stops to wrap that step in a lambda. The same operation has
different names in different families (`pipe/flat_map` and `io/then`,
`pipe/zip` and `io/both`), and some families lack operations others have:
optional values have no map or bind at all, only macros.

Failure is the second hurt. A script can raise and catch failures only
inside IO, only as text, and pure code has no failure model at all. A host
that needs to react differently to a declined card and a timeout must parse
strings, and a script cannot tell those cases apart either.

The third hurt is accidental: parallel IO is typed so both actions must
return the same type, so fetching a user and their order count side by side
needs a workaround, and the guide documented a pair type the code never
had.

Each fix found during exploration (a comprehension macro, a tuple-returning
`io/both`, flipping `io/map`) helped one family and widened the gap with
the others. The underlying problem is the lack of one abstraction that
covers all four.

## Prior art

- **Koka**: algebraic effects with inferred effect rows, including
  row-polymorphic higher-order functions; the model for klisp's rows.
- **Unison abilities**: the runtime as the outermost handler for IO; the
  model for commands answered by the host.
- **Swift typed throws**: a failure's type in the function signature,
  recovered by matching on the value.
- **Haskell `mtl` and Scala `cats-effect`**: monad stacks and typeclasses;
  they unify names but keep combinator-style code and argument-order
  friction, and need higher-kinded types.
- **Rust `?`**: early return from optional and fallible values at the
  function boundary; the model for klisp's option short-circuit.
- **Clojure**: `reduce` with an accumulator-first callback; the naming
  klisp's list fold moves to.

## Users

- **Authors of embedded functions** who write multi-step logic over host
  data: fetch, filter, aggregate, then write, often through a pipe.
- **Rust hosts** that execute commands, journal outcomes, resume
  suspended functions, and need typed failure outcomes to decide what to
  do next.
- **Host authors migrating existing scripts** from the current IO
  combinators to the new model.

## Success metrics

- A pipe-into-IO pipeline of at least six steps reads top to bottom with
  no lambda written only to reorder arguments (checked against a reference
  pipeline in the guide and an end-to-end test).
- Every failure a host sees from a script carries a typed value the host
  can match on; no host-facing error path carries only text.
- Two independent commands of different result types run in one host
  batch, with no workaround in the script.
- An unmigrated script either fails to declare with a diagnostic naming
  the removed form, or behaves exactly as before; no removed or renamed
  form changes behavior silently.
- Replaying a journal under the new model performs nothing and issues the
  same commands in the same order, including inside parallel branches and
  after a failure in one of them.
- Every declared function's signature names whether it performs IO and the
  type of every failure it may raise.
- The upgrade guide shows a before and after for every removed or renamed
  form, and each "after" snippet runs as a doc test.

## Scope

In scope:

- One effect model covering IO, failure and optional short-circuit.
- Effects visible in inferred signatures, including through higher-order
  functions and pipe stage callbacks.
- Recovering from failures in the language, with clear rules for which
  effects may reach the host.
- Parallel execution of independent effectful work with deterministic
  replay.
- Typed failures across the host boundary, including from host commands.
- A consistent accumulator-first fold, under one name per family.
- A migration path documented for every breaking change, shipped as one
  breaking pre-1.0 release.

Out of scope:

- Effects declared by scripts, and script handlers that resume the code
  they handle (dependency injection, mocking IO, backtracking). Reconsider
  when a script needs one.
- Streams produced by script code (generators); pipe sources stay
  host-provided.
- Checkpointing a running pipe mid-stream; pipe terminals stay atomic.
- Automatic parallelization of independent bindings.
- Typeclasses, higher-kinded types, or one generic `map` across families.
- Effects declared by the host beyond its commands and their failures.
- Unstructured concurrency (`fork`/`join` handles).
- Automated rewriting of existing scripts; the guide documents the
  migration by hand.
- Keyword clause markers as syntax (`:let`, `:when`) in any new form.

This PRD overturns PRD-001's exclusion of effect types, which was scoped to
the first release.

## Requirements

- **R1** An author writes a multi-step pipeline across pipes and IO in
  straight-line code or one threading chain, without reordering arguments.
- **R2** An author raises a failure carrying a domain value and recovers
  from it by matching on that value, in pure code and in IO alike.
- **R3** An author stops a computation early when an optional value is
  missing, without nesting conditionals.
- **R4** An author runs independent effectful steps in parallel and gets
  every result, whatever their types, or the first failure.
- **R5** A host learns from a function's signature every effect it may
  perform, before running it.
- **R6** A host receives script failures and reports command failures as
  typed values, and journals them so replay reproduces them.
- **R7** A host resumes a suspended function from stored data and replays
  deterministically, including parallel branches and recovered failures.
- **R8** An author or host upgrading from the previous release finds
  every breaking change in one guide, and no unmigrated script changes
  behavior without a diagnostic.
- **R9** Every effect operation, failure recovery and parallel branch is
  bounded by the same fuel and limits as the rest of the call.

## Phases

Each phase depends only on the ones before it. Decisions land in ADRs that
supersede the affected parts of ADR-001, ADR-005, ADR-008 and ADR-009.

1. **Effect model.** The `io`, `fail` and `option` effects, inferred
   effect rows including through pipe stage callbacks, failure with typed
   values and its recovery form, option short-circuit, and the host
   boundary rule; IO values and their combinators removed. Covers R1, R2,
   R3, R5, R9. Decisions in the umbrella ADR.
2. **Parallel effects.** Parallel branches with deterministic replay and
   fail-fast semantics. Covers R4, R7. Decisions in the `par` ADR.
3. **Host API and migration.** Typed failures across the boundary,
   command failure types, the accumulator-first `reduce` rename, and the
   upgrade guide. Covers R6, R8. Decisions in the host-API ADR.

## Decisions from the brainstorm

Settled on 2026-12-05 and narrowed the same day to the three hurts above;
the ADRs record their rationale.

- Effects replace `(io T)` values and every `io/*` combinator, `!`,
  `io/await`, `io/do`, `action` and the `^(io _)` hint.
- The effects are fixed: `io` (answered only by the host), `fail` (typed
  `defdata` payload, recovered in the script) and `option` (`?`, stopping
  at the enclosing function).
- Inferred effect rows on ADR-018's row machinery, row-polymorphic
  everywhere including pipe stage callbacks, displayed as
  `(text) -> int ! {io, fail Err}` and `! {io | e}`.
- Pipe stage callbacks may perform `io` and `fail`, as stages may perform
  IO today; a failure in a stage fails the terminal, recoverable around
  the terminal call; stages with an empty row stay fusible; pipe
  terminals stay atomic.
- `(par a b ...)` returns a tuple and `(par/map f xs)` a list; branches
  fail fast, the leftmost failure wins, and commands already issued are
  journaled and their results discarded.
- Only `io` and `fail E` reach the host; an escaped failure is
  `CallError::Failed(Value)`, replacing `IoError` with no shim;
  `CommandSig::fails` opts a command into typed failures.
- List `fold` becomes `reduce` with an `(acc x)` callback and `pipe/fold`
  becomes `pipe/reduce`, with no aliases.
- `docs/guide/upgrading.md` documents every breaking change.

Deferred by the narrowing, with no hurt stated behind them: `defeffect`
and `Name/op` operations, a general `handle` form with a resumable
continuation, the `emit` effect and `pipe/gen`, and script handlers
travelling with a pipe into klisp-lazyflow.

## Open questions

- Failure recovery form: a `match`-shaped `(handle expr (fail [e] body)
  (return [x] body))` that leaves room for script-declared effects later,
  or a dedicated form that only recovers failures.
- Journal and cache compatibility: whether journals and `IoCache`
  snapshots written by the previous release must resume under this one,
  or the release declares them incompatible (PRD-001 promises resumption
  only within a major version).
- Fuel ownership for stage callbacks that perform effects inside
  klisp-lazyflow: whose budget they draw from, and how a host bounds them.
- Interaction with partial application (ADR-017, still unmerged): the
  effect row of a partially applied effectful function.
- Performance budget: the cost of row inference on declare time and of
  performing an effect versus today's direct-style await, against a
  host's per-call budget.
