---
id: PRD-002
title: Effects as klisp's unifying abstraction
status: proposed
date: 2026-12-05
status_date: 2026-12-05
summary: One effect-and-handler model for IO, failure, optional values and streams, replacing per-family combinators
depends_on: [PRD-001]
supersedes: []
superseded_by: []
phases_total: 4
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

- **Koka**: algebraic effects with inferred effect rows; the model this
  PRD adopts, including row-polymorphic higher-order functions.
- **OCaml 5 effects**: one-shot continuations in a production runtime,
  untyped at the effect level; shows one-shot resumption suffices for IO,
  generators and async.
- **Unison abilities**: effects as the only IO mechanism, with handlers
  written in the language and the runtime as the outermost handler.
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
- Every declared function's signature names every effect it may perform,
  and the type checker refuses a function that leaves an effect other than
  IO or a typed failure unhandled at the host boundary.
- The upgrade guide shows a before and after for every removed or renamed
  form, and each "after" snippet runs as a doc test.

## Scope

In scope:

- One effect model covering IO, failure, optional short-circuit, stream
  emission, and effects declared by scripts.
- Effects visible in inferred signatures, including through higher-order
  functions and pipe stages.
- Handling effects in the language, with clear rules for which effects may
  reach the host.
- Parallel execution of independent effectful work with deterministic
  replay.
- Streams produced by script code and consumed by host-run pipes.
- Typed failures across the host boundary, including from host commands.
- A consistent accumulator-first fold, under one name per family.
- A migration path documented for every breaking change, shipped as one
  breaking pre-1.0 release.

Out of scope:

- Resuming a handler's continuation more than once (backtracking, list
  nondeterminism).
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
- **R4** An author declares an effect of their own and supplies its
  meaning where the computation is run, so the same logic runs under
  different interpretations.
- **R5** An author produces a stream from ordinary code that the host's
  pipe machinery consumes like any other source.
- **R6** An author runs independent effectful steps in parallel and gets
  every result, whatever their types, or the first failure.
- **R7** A host learns from a function's signature every effect it may
  perform, before running it.
- **R8** A host receives script failures and reports command failures as
  typed values, and journals them so replay reproduces them.
- **R9** A host resumes a suspended function from stored data and replays
  deterministically, including parallel branches and handled effects.
- **R10** An author or host upgrading from the previous release finds
  every breaking change in one guide, and no unmigrated script changes
  behavior without a diagnostic.
- **R11** Every effect operation, handler clause and parallel branch is
  bounded by the same fuel and limits as the rest of the call.

## Phases

Each phase depends only on the ones before it. Decisions land in ADRs that
supersede the affected parts of ADR-001, ADR-005, ADR-008 and ADR-009.

1. **Effect model.** Effects and handlers, inferred effect rows, failure
   with typed values, option short-circuit, effects declared by scripts,
   and the host boundary rule; IO values and their combinators removed.
   Covers R2, R3, R4, R7, R11. Decisions in the umbrella ADR.
2. **Parallel effects.** Parallel branches with deterministic replay and
   fail-fast semantics. Covers R6, R9. Decisions in the `par` ADR.
3. **Streams and effects.** Script-produced streams and effects inside
   pipe stages. Covers R1, R5. Decisions in the `pipe/gen` ADR.
4. **Host API and migration.** Typed failures across the boundary,
   command failure types, the accumulator-first `reduce` rename, and the
   upgrade guide. Covers R8, R10. Decisions in the host-API ADR.

## Decisions from the brainstorm

Settled on 2026-12-05; the ADRs record their rationale.

- Algebraic effects with handlers replace `(io T)` values and every `io/*`
  combinator, `!`, `io/await`, `io/do`, `action` and the `^(io _)` hint.
- Predeclared effects: `io`, `fail` (typed `defdata` payload), `option`
  (`?`, stopping at the enclosing function), `emit`.
- `(defeffect Name (op [types] ret))`, operations called as `Name/op`, and
  a `match`-shaped `(handle expr (Name/op [args] k) body ... (return [x]
  body))`.
- Handlers resume at most once.
- Inferred effect rows on ADR-018's row machinery, row-polymorphic
  everywhere including pipe stage callbacks, displayed as
  `(text) -> int ! {io, fail Err}` and `! {io | e}`.
- `(par a b ...)` returns a tuple and `(par/map f xs)` a list; branches
  fail fast, the leftmost failure wins, and commands already issued are
  journaled and their results discarded.
- `pipe/gen` with `emit` is a VM-run source pulled by klisp-lazyflow; pipe
  terminals stay atomic; handlers travel with the pipe and are re-installed
  per stage callback; stages with an empty row stay fusible.
- Only `io` and `fail E` reach the host; an escaped failure is
  `CallError::Failed(Value)`, replacing `IoError` with no shim;
  `CommandSig::fails` opts a command into typed failures.
- List `fold` becomes `reduce` with an `(acc x)` callback and `pipe/fold`
  becomes `pipe/reduce`, with no aliases.
- `docs/guide/upgrading.md` documents every breaking change.

## Open questions

- Journal and cache compatibility: whether journals and `IoCache`
  snapshots written by the previous release must resume under this one,
  or the release declares them incompatible (PRD-001 promises resumption
  only within a major version).
- Fuel ownership for handler clauses and stage callbacks run inside
  klisp-lazyflow: whose budget they draw from, and how a host bounds them.
- Sandbox limits on script-declared handlers: maximum handler nesting
  depth, and whether a host can forbid `defeffect` as it can forbid user
  macros.
- Effects across modules: whether `defeffect` follows `def` visibility
  and `include` sharing, and how a module exports an effect.
- Interaction with partial application (ADR-017, still unmerged): the
  effect row of a partially applied effectful function.
- Performance budget: the cost of row inference on declare time and of
  performing an effect versus today's direct-style await, against a
  host's per-call budget.
