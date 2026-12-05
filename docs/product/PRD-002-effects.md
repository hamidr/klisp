---
id: PRD-002
title: Effects for IO, failure and optional values
status: proposed
date: 2026-12-05
status_date: 2026-12-05
summary: One effect model for IO, typed failure and optional short-circuit, replacing IO values and their combinators
depends_on: [PRD-001]
supersedes: []
superseded_by: []
phases_total: 3
phases_done: 0
---

# PRD-002: Effects for IO, failure and optional values

## Problem

klisp scripts work with four families of "values in a context": lists,
optional values, pipes (host-run streams), and IO. Three of them, IO,
optional values and the failures IO can raise, each wrap a result in a
value the script must unwrap with family-specific combinators, and that is
where scripts hurt. Lists and pipes are collections with their own
conventions, and this PRD leaves them as they are apart from one rename.

Authors writing long pipelines that start in a pipe and finish in IO hurt
most. A chain that reads naturally with one threading macro breaks at the
first IO step whose arguments come in a different order (`io/map` takes the
function first, `io/then` the action first, pipe stages the pipe first),
and the author stops to wrap that step in a lambda. The same operation has
different names in different families (`pipe/flat_map` and `io/then`,
`pipe/zip` and `io/both`), optional values have no map or bind at all, only
macros, and folding takes `(x acc)` over a list but `(acc x)` over a pipe,
while the type checker steers `reduce` to `fold`.

Failure is the second hurt. A script can raise and catch failures only
inside IO, only as text, and pure code has no failure model at all. A host
that needs to react differently to a declined card and a timeout must parse
strings, and a script cannot tell those cases apart either.

The third hurt is accidental: parallel IO is typed so both actions must
return the same type, so fetching a user and their order count side by side
needs a workaround, and the guide documented a pair type the code never
had.

Each fix found during exploration (a comprehension macro, a tuple-returning
`io/both`, flipping `io/map`) helped one wrapper and widened the gap with
the others. The underlying problem is that IO, failure and optional values
are three separate wrappers with three combinator sets, where one effect
model would let scripts use plain values throughout.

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
- **Rust hosts that run IO** (the `io` feature): they execute commands,
  journal outcomes, resume suspended functions, and need typed failure
  outcomes to decide what to do next.
- **Rust hosts that embed only pure functions** (no `io` feature): they
  call functions for a value and gain typed failures and optional
  short-circuit.
- **Host authors migrating** existing scripts and host code, including
  hosts holding suspended calls journaled by the previous release.

## Success metrics

- A pipe-into-IO pipeline of at least six steps reads top to bottom with
  no lambda written only to reorder arguments, checked by an end-to-end
  test of the reference pipeline in the guide, written before phase 1
  starts.
- Every failure a script raises or a command reports reaches the host as a
  typed value the host can match on; only runtime errors (fuel, memory,
  arity, argument type, body errors) keep their existing `CallError`
  variants.
- Two independent commands of different result types run in one host
  batch, with no workaround in the script.
- An unmigrated script either fails to declare with a diagnostic naming
  the removed form, or behaves exactly as before; no removed or renamed
  form changes behavior silently.
- A host holding a call suspended by the previous release either resumes
  it correctly or gets a typed incompatibility error; it never resumes
  with wrong results.
- Replaying a journal under the new model performs nothing and issues the
  same commands in the same order, including inside parallel branches and
  after a failure in one of them.
- Every declared function's signature names whether it performs IO and the
  type of every failure it may raise.
- Every effect or failure-type mismatch in the test suite's diagnostics
  names the effect and the call that introduced it.
- Every benchmark in `function_cost` (pure calls and declare time) and
  `step_replay` stays within 3% of a 0.7.1 baseline saved with criterion
  before phase 1 starts.
- The upgrade guide shows a before and after for every removed or renamed
  form and host API change, and each "after" snippet runs as a doc test.

## Scope

In scope:

- One effect model covering IO, failure and optional short-circuit.
- Effects visible in inferred signatures, including through higher-order
  functions, partial application and pipe stage callbacks.
- Recovering from failures in the language, with clear rules for which
  effects may reach the host.
- Parallel execution of independent effectful work with deterministic
  replay.
- Typed failures across the host boundary, including from host commands.
- An accumulator-first fold named `reduce` for lists and pipes.
- A migration path documented for every breaking change to scripts and
  host code, shipped as one breaking pre-1.0 release.

Out of scope:

- Argument order and names of list and pipe operations, apart from the
  `reduce` rename; a chain that mixes list steps and pipe steps still
  switches between `->>` and `->`.
- Effects declared by scripts, and script handlers that resume the code
  they handle (dependency injection, mocking IO, backtracking). Reconsider
  when a script needs one.
- Streams produced by script code (generators); pipe sources stay
  host-provided.
- Checkpointing a running pipe mid-stream; pipe terminals stay atomic.
- Telling a script which commands ran in a parallel branch whose result
  was discarded; the journal records them for the host.
- Runtime errors as script-catchable failures.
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

- **R1** An author writes a multi-step pipeline that starts in a pipe and
  continues in IO as straight-line code or one `->` chain, without
  reordering arguments.
- **R2** An author raises a failure carrying a domain value and recovers
  from it by matching on that value, in pure code and in IO alike.
- **R3** A failure's value can always be journaled and handed to the host;
  a function whose failure type could not be is rejected when declared,
  and a failure value is bounded by the call's memory limit.
- **R4** An author stops a function early when an optional value is
  missing, without nesting conditionals, and the guide shows where the
  stop lands when written inside a lambda.
- **R5** An author runs independent effectful steps in parallel and gets
  every result, whatever their types, or the failure of the leftmost
  failing branch; once any branch fails, no branch issues a new command.
- **R6** A host learns from a function's signature whether it performs IO
  and every failure type it may raise, before running it, including for
  partially applied and higher-order functions.
- **R7** A host receives script failures and reports command failures as
  typed values, and journals them so replay reproduces them.
- **R8** A host resumes a suspended function from stored data and replays
  deterministically, including parallel branches, failed pipe terminals
  and recovered failures.
- **R9** An author or host upgrading from the previous release finds every
  breaking change in one guide, including commands that ran only when
  awaited before and run when called now, and no unmigrated script changes
  behavior without a diagnostic.
- **R10** A host bounds a call, parallel branches and failure recovery
  included, with one fuel budget and the same limits as today; each pipe
  terminal, effectful stage callbacks included, stays bounded by its own
  `PipeLimits` budget.
- **R11** An author who misuses an effect gets a diagnostic naming the
  effect and the call that introduced it.

## Phases

Each phase depends only on the ones before it. Decisions land in ADRs that
supersede the affected parts of ADR-001, ADR-005, ADR-008 and ADR-009.

1. **Effect model.** The `io`, `fail` and `option` effects, inferred
   effect rows including through pipe stage callbacks and partial
   application, failure with typed values and its recovery form, option
   short-circuit, effect diagnostics, and the host boundary rule; IO
   values and their combinators removed. Covers R1, R2, R3, R4, R6, R10,
   R11. Decisions in the umbrella ADR.
2. **Parallel effects.** Parallel branches with deterministic replay and
   fail-fast semantics. Covers R5, R8. Decisions in the `par` ADR.
3. **Host API and migration.** Typed failures across the boundary,
   command failure types, journal compatibility, the `reduce` rename, and
   the upgrade guide. Covers R7, R9. Decisions in the host-API ADR.

## Decisions from the brainstorm

Settled on 2026-12-05, narrowed the same day to the three hurts above,
adjusted after review, and completed by answering every open question;
the ADRs record their rationale.

- Effects replace `(io T)` values and every `io/*` combinator, `!`,
  `io/await`, `io/do`, `action` and the `^(io _)` hint.
- The effects are fixed: `io` (answered only by the host), `fail` (typed
  `defdata` payload of boundary types, recovered in the script) and
  `option` (`?`, always stopping at the enclosing function, so it never
  appears in a signature).
- Failures are recovered with a dedicated `match`-shaped form,
  `(recover expr pattern body ...)`: success passes through, unmatched
  failures keep propagating, and recovered failure types leave the row.
  Script-declared effects, if they come later, get their own form.
- `fail`, `recover`, `?`, effect rows and `CallError::Failed` are in the
  core, available in the default build; the `io` feature adds only the
  `io` effect, commands, journals and caches.
- Runtime errors stay `CallError` variants outside effect rows; a script
  cannot recover from them.
- Inferred effect rows on ADR-018's row machinery, row-polymorphic
  everywhere including pipe stage callbacks, displayed as
  `(text) -> int ! {io, fail Err}` and `! {io | e}`.
- Pipe stage callbacks may perform `io` and `fail`, as stages perform IO
  today; a failure in a stage fails the terminal, recoverable around the
  terminal call, and is journaled as the terminal's one outcome; stages
  with an empty row stay fusible; pipe terminals stay atomic.
- `(par a b ...)` returns a tuple and `(par/map f xs)` a list. Fail fast
  means no branch issues a new command once one fails; the leftmost
  failing branch's failure wins, so `par` waits for the branches to its
  left; commands already issued are journaled and their results
  discarded.
- Only `io` and `fail E` reach the host; an escaped failure is
  `CallError::Failed(Value)`, replacing `IoError` with no shim;
  `CommandSig::fails` opts a command into typed failures.
- List `fold` becomes `reduce` with an `(acc x)` callback and `pipe/fold`
  becomes `pipe/reduce`, with no aliases; the type checker's hint now
  steers `fold` to `reduce`.
- Journals from the previous release still resume. The journal format
  moves to version 2 with typed failures and the reader keeps accepting
  version 1: success entries replay unchanged, and a version 1 text error
  replays as a failure whose payload is that text. If the command's
  declared failure type is not text, or the migrated function issues
  different commands, replay stops with a typed error at that index
  naming the old format. `IoCache` snapshots and compiled artifacts from
  the previous release miss or fail with the existing typed version
  error, since resumption already checks the program digest. `par`
  journals its branches in the order `io/all` and `io/both` did.
- `docs/guide/upgrading.md` documents every breaking change to scripts
  and host code.

Deferred by the narrowing, with no hurt stated behind them: `defeffect`
and `Name/op` operations, a general `handle` form with a resumable
continuation, the `emit` effect and `pipe/gen`, and script handlers
travelling with a pipe into klisp-lazyflow.

## Open questions

None. Recovery form, journal compatibility, the default build, pipe fuel
and the performance budget were settled on 2026-12-05 and are recorded
under Decisions and Success metrics.
