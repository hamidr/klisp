---
id: ADR-022
title: Effects for IO, failure and optional values with inferred effect rows
status: proposed
date: 2026-12-05
status_date: 2026-12-05
summary: Replace (io T) values and io combinators with fixed io, fail and option effects tracked in inferred effect rows
depends_on: [ADR-001, ADR-005, ADR-008, ADR-009, ADR-017, ADR-018, ADR-021]
supersedes: []
superseded_by: []
---

# ADR-022: Effects for IO, failure and optional values with inferred effect rows

Phase 1 of PRD-002-effects.

## Context

IO is an inert `(io T)` value (`Type::Io`, `src/types.rs:22`) that a
function returns under `^(io _)` and the host performs (ADR-001). Scripts
compose it with combinators (`io/then`, `io/map`, `io/all`, `io/both`,
`io/fail`, `io/catch`, ADR-005), the `io/do` macro (`prelude/io.klisp:5`)
or direct-style `!` backed by VM continuation snapshots in `IoCache`
(ADR-008). Pipe terminals return `(io R)` (ADR-009), and stage callbacks
already perform IO through `step_func` with a per-element sub-journal
(`klisp-lazyflow/src/lib.rs:379`).

The combinators disagree on argument order with pipes, failures are text
only (`CallError::IoError(String)`, `src/lib.rs:484`; `JournalEntry.error:
Option<String>`, `src/io.rs:348`), pure code has no failure model, and
optional values have no bind. ADR-018 gave the typer row variables for
records (`Type::Record(_, Option<u32>)`); ADR-021 gave `defdata` variants
that cross the host boundary.

## Decision

1. **Three fixed effects.** `io` is performed by calling a command and is
   answered only by the host; `fail` raises a `defdata` value; `option` is
   raised by `(? e)`, which returns `nil` from the enclosing `fn` when `e`
   is `nil`, so `option` is always handled at that boundary and never
   appears in a signature. Scripts cannot declare effects.
2. **Inferred effect rows.** `Type::Fn` gains an effect row built on
   ADR-018's row variables, inferred without annotations and
   row-polymorphic through higher-order functions, pipe stage callbacks
   and partial application (ADR-017). Signatures display
   `(text) -> int ! {io, fail Err}`, and an open row as `! {io | e}`; a
   pure function displays as today.
3. **Recovery.** `(recover expr pattern body ...)` matches the failure
   value like `match`; success passes through, unmatched failures
   propagate, and recovered failure types leave the row. It never resumes
   the failing code.
4. **IO values removed.** `(io T)`, every `io/*` combinator, `!`,
   `io/await`, `io/do`, `action` and `^(io _)` are removed; a command runs
   when called. Suspension reuses ADR-008's continuation snapshots at each
   command call.
5. **Pipes.** Stage callbacks may perform `io` and `fail`; a stage failure
   fails the terminal, is recoverable around the terminal call, and is
   journaled as the terminal's one outcome. Terminals stay atomic, stages
   with an empty row stay fusible, and each terminal stays bounded by its
   `PipeLimits`.
6. **Host boundary.** Only `io` and `fail E` reach the host; an escaped
   failure is `CallError::Failed(Value)`. A failure type must consist of
   boundary types (ADR-021) or the function fails to declare, and a
   failure value counts against the call's memory limit. Runtime errors
   (fuel, memory, arity, argument type, body) stay `CallError` variants
   outside the rows and cannot be recovered.
7. **Core build.** `fail`, `recover`, `?`, effect rows and
   `CallError::Failed` compile without features; `io` adds only the `io`
   effect, commands, journals and caches.
8. **Diagnostics.** An effect mismatch names the effect and the call that
   introduced it.

Follow-ups: `par` and `par/map` (phase 2 ADR); `CommandSig::fails`, journal
version 2 with a version 1 reader, the `reduce` rename and the upgrade
guide (phase 3 host-API ADR). Phase 1 removes `io/all` and `io/both`, so
it ships in the same release as the `par` ADR.

### Rejected alternatives

- Per-family fixes (`io/for` comprehension, tuple `io/both`, flipped
  `io/map`): each widened the gap with the other families.
- Keep `(io T)` values and add `fail` and `option` on top: IO stays a
  special case with its own combinators.
- Script-declared effects (`defeffect`) and a resumable `handle`: no
  stated need; deferred with `emit` and `pipe/gen`.
- Multi-shot handlers: no use without script handlers; complicates replay.
- General `handle` form for recovery: implies a continuation that never
  resumes; `return` clause is boilerplate.
- `fail/recover` taking a thunk and a handler: lambda noise R1 removes.
- Monad typeclasses or higher-kinded types (`mtl` style): keep combinator
  friction and need a much larger type system.
- Mandatory effect annotations: noise on every function; inference gives
  the host the same signature.
- `?` delimited by a block form instead of the `fn`: a second scoping rule
  for one operator.
- Runtime errors as `fail`: puts `fail` in nearly every row.
- `?` in core but `fail` behind `io`, or a separate `effects` feature:
  breaks failures in pure code for the default build, or grows the feature
  matrix for little code.
- Charging pipe fuel to the call: forces hosts to size every call for its
  largest stream.
- Keyword clause markers (`:let`, `:when`) in any new form.

## Consequences

- Breaking for every script using IO and every host matching on
  `IoError` or on `(io T)` in signatures; acceptable pre-1.0, documented
  by the phase 3 upgrade guide.
- A command now runs where it is called; code that built IO values to run
  later changes meaning and must be migrated by hand.
- `Type::Fn` carries a row everywhere, so the typer, signature display,
  artifacts and `CompiledFn::signature` all change in one phase.
- Without script handlers, IO cannot be mocked inside klisp; tests keep
  answering commands from the host.
- Pipe cost is bounded separately from call cost; hosts keep two budgets.

## Measurement plan

Commands, each run as `nix develop -c <command>`:

```sh
cargo fmt --check
cargo clippy --all-features -- -D warnings
cargo test --all-features
cargo test
cargo test -p klisp-lazyflow
KLISP_RUN_BENCH=1 cargo bench --features io --bench function_cost --bench step_replay -- --baseline v0.7.1
```

- Formatting and lints: the first two exit 0.
- Behaviour: both test runs (all features, default build) pass, including new tests
  that a failure, `recover` and `?` work without features; a pure function
  shows no row; an effectful higher-order call shows `! {io | e}`; a stage
  failure fails its terminal; a non-boundary failure type fails to
  declare; an escaped failure is `CallError::Failed`.
- Removal: `rg -n 'io/(then|map|all|both|done|fail|catch|await|do)\b|\(! |\^\(io' src prelude klisp-lazyflow docs/guide`
  prints nothing.
- Diagnostics: each effect-mismatch test asserts the message names the
  effect and the introducing call.
- Pipe gate: the lazyflow test run passes, including fused empty-row
  stages.
- Performance: the bench run reports every benchmark's change within +3%.

## Open questions

- Supersession links: when to set `supersedes: [ADR-005, ADR-008]` and
  amend ADR-001 and ADR-009, at acceptance or once phases 1 and 2 are
  implemented.
- `step_replay` noise: `chain_16`'s confidence interval at 0.7.1 is about
  3% wide, as wide as the budget; whether the gate compares medians over
  repeated runs.
