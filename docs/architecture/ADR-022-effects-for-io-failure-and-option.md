---
id: ADR-022
title: Effects for IO, failure and optional values with inferred effect rows
status: implementing
date: 2026-12-05
status_date: 2026-12-06
summary: Replace (io T) values and io combinators with fixed io, fail and option effects tracked in inferred effect rows
depends_on: [ADR-001, ADR-002, ADR-005, ADR-008, ADR-009, ADR-015, ADR-017, ADR-018, ADR-020, ADR-021, ADR-023, ADR-025, ADR-026, ADR-027]
supersedes: []
superseded_by: []
---

# ADR-022: Effects for IO, failure and optional values with inferred effect rows

Phase 1 of PRD-002-effects.

## Context

IO is an inert `(io T)` value (`Type::Io`, `src/types.rs:22`) that a
function returns under `^(io T)` or `^(io _)` (ADR-020) and the host
performs (ADR-001). Scripts compose it with combinators (`io/then`,
`io/map`, `io/all`, `io/both`, `io/fail`, `io/catch`, ADR-005), the
prelude macros `action` and `io/do` (ADR-002; `prelude/io.klisp:1`,
`prelude/standard.klisp:5`) or direct-style `!` backed by VM continuation
snapshots in `IoCache` (ADR-008), which already works inside `update`
callbacks (ADR-015). List `map`, `filter` and `fold` run as VM frames
(`CallFrame::MapLoop` and siblings, `src/eval.rs:190`) that `IoCache`
already serializes (`src/artifact.rs:775`), so a callback can suspend
mid-iteration. Pipe terminals return `(io R)` (ADR-009); `pipe/eval_map`
and `pipe/for_each` callbacks perform IO through `step_func` with a
per-element sub-journal (`klisp-lazyflow/src/lib.rs:379`), while other
stage callbacks run pure through `apply_func` (`klisp-lazyflow/src/lib.rs:335`).

The combinators disagree on argument order with pipes, failures are text
only (`CallError::IoError(String)`, `src/lib.rs:552`; `JournalEntry.error:
Option<String>`, `src/io.rs:431`), pure code has no failure model, and
optional values have no bind. ADR-018 gave the typer row variables for
records (`Type::Record(_, Option<u32>)`); ADR-021 gave `defdata` variants
that cross the host boundary; ADR-027 added top-level `(defsig name [P...] -> R)`
module signatures with rigid type variables, rigid open record rows, nested
`(fn [A...] R)` types, and top-level `(io T)` / `(io _)` return types.

## Decision

1. **Three fixed effects.** `io` is performed by calling a command and is
   answered only by the host; `(fail expr)` raises any boundary-typed value
   (`defdata` tagged unions are recommended for structured domain errors, and
   `text` is valid so Phase 1 v1 journal errors need no throwaway wrapper);
   `option` is raised by `(? e)`, which evaluates to `x` when `e` is `(some x)`
   and returns `nil` from the enclosing `fn` when `e` is `nil`, so `option`
   is always handled at that boundary and never appears in a signature.
   Scripts cannot declare effects.
2. **Inferred effect rows.** `Type::Fn` gains an effect row built on
   ADR-018's row variables, inferred without annotations for unannotated
   `def`s, anonymous `fn`s and `declare` (and optionally declared in
   `defsig`, Decision 12), and row-polymorphic through higher-order
   functions, pipe stage callbacks and partial application (ADR-017). A row
   may hold `io` and a set of distinct `fail E` entries, ordered canonically
   by type name. Signatures display `(text) -> int ! {io, fail ErrA, fail ErrB}`,
   and an open row as `! {io | e}`; a pure function displays as today.
3. **Minimal core recovery and cleanup.** Keep core special forms minimal
   with single-expression bodies (matching `let`, `if`, and `match`):
   - `(recover expr pat1 body1 pat2 body2 ...)` matches the failure value
     against one or more `(pattern body)` clauses like `match`: success passes
     through, unmatched failures propagate, and any `fail E` whose type is
     exhaustively handled leaves the row (partial variant matching on a
     `defdata` leaves `fail E` in the row). `recover` never resumes the
     failing code.
   - `(finally expr cleanup)` evaluates `expr`, runs `cleanup` on both normal
     return and `fail` (never on runtime errors), discards `cleanup`'s result,
     and returns `expr`'s value or re-raises `expr`'s failure unchanged. Its
     effect row is the union of `expr`'s and `cleanup`'s rows without needing
     polymorphic failure matching.
4. **Effect ergonomics as `STANDARD_PRELUDE` macros (ADR-026).** Delegate
   sequencing and `option`/`fail` bridging to three hygienic `defsyntax`
   macros in `prelude/standard.klisp` instead of new core forms:
   - `(do e1 e2 ...)` expands to nested `(let [_ e1] (do e2 ...))` for
     direct-style sequencing in `fn`, `let`, `recover`, and `finally` bodies.
   - `(or-fail opt err)` expands to `(match opt (some v) v nil (fail err))`
     for converting `option` to a typed `fail` inside `->` pipelines.
   - `(try-opt expr)` expands to `(recover (some expr) _ nil)` for bridging
     a single-`fail` expression into `(? ...)`.
   Definition-site hygiene (ADR-026) keeps `let`, `match`, `some`, `fail`,
   and `recover` inside these templates isolated from caller shadowing.
5. **IO values removed.** `(io T)`, every `io/*` combinator, `!`,
   `io/await`, the `io/do` and `action` prelude macros, the `^(io T)` and
   `^(io _)` annotations, `(io T)` / `(io _)` in `defsig` and `deftype`,
   and the core `io/` prefix reservation (keeping `pipe/` and `syntax/`) are
   removed; a command runs when called. Suspension reuses ADR-008's
   continuation snapshots at each command call.
6. **Pipes.** Every stage callback may perform `io` and `fail`. The
   driver picks the path from the callback's row: an empty row runs
   through `apply_func` and fuses, a non-empty row runs sequentially
   through `step_func`. `pipe/eval_map` becomes redundant with `pipe/map`
   and is removed. A stage failure fails the terminal, is recoverable around
   the terminal call, and is journaled as the terminal's one outcome.
   Terminals stay atomic, stages with an empty row stay fusible, and each
   terminal stays bounded by its `PipeLimits`.
7. **Host boundary.** Only `io` and `fail E` reach the host; an escaped
   failure is `CallError::Failed(Value)`. A failure type must consist of
   boundary types (ADR-021) or the function fails to declare, and a
   failure value counts against the call's memory limit. `Journal` gains
   `Journal::push_failed(Value)` for typed failures (including pipe-stage
   `defdata` failures) while `Journal::push_error(String)` remains as a
   `fail text` helper for v1 journals until phase 3 adds `CommandSig::fails`.
   Runtime errors (`Arity`, `ArgType`, `Fuel`, `Cancelled`, `Memory`,
   `Steps`, `ResultType`, `Journal`, `Body`) stay `CallError` variants
   outside the rows and cannot be recovered or intercepted by `finally`.
8. **Artifact, `IoCache`, and `Journal` versions (ADR-025).** Bump
   `ARTIFACT_VERSION` from `2` to `3` (compiled-function artifacts now carry
   effect rows in `Type::Fn` and omit `Type::Io`), bump `CACHE_VERSION` from
   `1` to `2` (`IoCache` snapshots carry `recover`/`finally` frames and omit
   `io/catch`/`io/await` frames), and bump `Journal` to version 2 (encoding
   typed `Value` failures) with a version 1 reader that decodes v1 string
   errors as `Value::Text`. Stored v2 artifacts and v1 `IoCache` snapshots
   fail with `ArtifactError::UnsupportedVersion`; `artifact_expanded_text`
   continues to read older artifacts.
9. **`klisp-spec` migration (ADR-023).** Update `klisp-spec/prelude/spec.klisp`,
   the runner, and `specs/**/*.spec.klisp` in the same phase: `deftest` drops
   `^(io _)`, runner commands drop `!`, `testing` / `with-commands` /
   `with-stubs` / `with-fuel` use `finally` and `do` for cleanup, `fails?`
   uses `recover` on a single-`fail` expression (multi-`fail` expressions
   narrow other failure types with `recover` first) and `literal.rs` accepts
   `defdata` variant literals alongside `text`, `specs/pipe/` migrates
   `pipe/eval_map` to `pipe/map`, and `defsig` specs migrate `-> (io T)` to
   `-> T ! #{io}` and cover `defsig` effect rows.
10. **Core build.** `fail`, `recover`, `finally`, `?`, effect rows (including
    `defsig` effect rows with `(fail E)` and row variables) and
    `CallError::Failed` compile without features; `io` adds only the `io`
    effect (including `io` in `defsig` rows), commands, journals and caches;
    `do`, `or-fail`, and `try-opt` live in `STANDARD_PRELUDE` behind `macros`.
11. **Diagnostics.** An effect mismatch names the effect and the call that
    introduced it.
12. **`defsig` effect rows (ADR-027).** Top-level `(defsig name [P...] -> R)`
    and nested `(fn [A...] R)` accept an optional trailing effect clause `! E`,
    where `E` is either a set literal `#{eff...}` / `#{eff... | e}` (using
    `clojure_reader`'s set syntax, since `{...}` requires map key/value pairs)
    or a single lowercase row variable `! e` (shorthand for `! #{| e}`). Each
    `eff` is `io` (behind the `io` feature) or `(fail T)` where `T` is a
    concrete boundary type. Omitting `! ...` on `defsig` or `(fn [A...] R)`
    denotes a pure (empty closed) effect row, so `(defsig id [a] -> a)`
    rejects a body performing `io` or `fail`, while
    `(defsig opt-map [(fn [a] b ! e) (option a)] -> (option b) ! e)` stays
    row-polymorphic over pure and effectful callbacks. While checking an
    annotated `def`'s body, a closed row rejects unlisted effects, and each
    lowercase row variable `e` is instantiated as a rigid effect row variable
    (mirroring ADR-027's rigid `Type::Skolem` and rigid open record rows) that
    cannot unify with concrete effects; a name cannot serve as both a value
    type variable and an effect row variable in the same `defsig`. Pre-SCC
    `Scheme` registration carries the declared effect row for polymorphic
    recursion. `Signature::Display` keeps the human-readable
    `! {io, fail Err}` / `! {io | e}` format from Decision 2.

Follow-ups: `par` and `par/map` (phase 2 ADR); `CommandSig::fails`, the
`reduce` rename and the upgrade guide (phase 3 host-API ADR). Phase 1
removes `io/all` and `io/both`, so it ships in the same release as the `par`
ADR. Once phases 1 and 2 are implemented, this ADR supersedes ADR-005 and
ADR-008, mirrored on both, and ADR-001 and ADR-009 gain a note naming what
changed; until then the links stay empty so the tracker matches the code on
main.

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
- IO only in `pipe/eval_map` and `pipe/for_each`, other stages limited to
  `fail` or kept pure: `pipe/map`'s callback would type differently from
  list `map`, the family friction PRD-002 removes.
- Charging pipe fuel to the call: forces hosts to size every call for its
  largest stream.
- Keyword clause markers (`:let`, `:when`) in any new form.
- Supersession links at acceptance: the tracker would mark ADR-005 and
  ADR-008 superseded while main still runs their code. Amending only,
  never superseding: leaves two ADRs describing removed code as live.
- Median of three bench runs for the 3% gate: triples bench time for a
  noise problem criterion's significance test already handles. A wider
  budget for `step_replay`: loosens the replay path this ADR rewrites.
- Limit pipe-stage `fail` to `text` until phase 3: breaks Decision 5 for
  `defdata` stage failures and adds a phase 1 to phase 3 breaking change.
- Type-directed matching in `klisp-spec` `fails?` for multi-`fail`
  expressions: adds macro/runner complexity when specs can narrow extra
  failure types with `recover`.
- Using `{io, fail Err}` in `defsig` source syntax: `clojure_reader` parses
  `{...}` as maps requiring even key/value pairs; `#{...}` already parses as
  `SyntaxKind::Set` with no reader change.
- Treating omitted `! ...` in `defsig` or `(fn [A...] R)` as an implicit open
  effect row: hides effects in explicit contracts and contradicts ADR-027's
  rigid signature semantics.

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
- Adding a command call to a stage callback un-fuses that stage; the row
  in its signature is the only signal.
- The performance gate trusts criterion's significance test: a real
  regression above 3% on a noisy benchmark such as `step_replay/chain_16`,
  whose interval at 0.7.1 is about 3% wide, can pass as noise.

## Measurement plan

Commands, each run as `nix develop -c <command>`:

```sh
cargo fmt -- --check
cargo fmt --manifest-path klisp-spec/Cargo.toml -- --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --all-features -- -D warnings
cargo clippy --manifest-path klisp-spec/Cargo.toml --all-targets --all-features -- -D warnings
cargo test
cargo test --all-features
cargo test --doc --all-features
cargo test --manifest-path klisp-spec/Cargo.toml --all-features
cargo test --manifest-path klisp-lazyflow/Cargo.toml
KLISP_RUN_BENCH=1 cargo bench --features io --bench function_cost --bench step_replay -- --baseline pre-adr-022
```

- Formatting and lints: the first five exit 0.
- Behaviour: both test runs (all features, default build) pass, including new tests
  that `fail`, `recover`, `finally` and `?` work without features; a pure function
  shows no row; an effectful higher-order call shows `! {io | e}`; multiple
  `fail` types sort canonically and `recover` removes exhaustively handled ones;
  a stage failure fails its terminal; a non-boundary failure type fails to
  declare; an escaped failure is `CallError::Failed`; and `defsig` enforces pure
  rows, closed `! #{...}` rows, rigid effect row variables (`! e`, `! #{io | e}`),
  row-polymorphic higher-order `(fn [a] b ! e)` callbacks, polymorphic recursion
  with effect rows, and `io` refusal in `defsig` without the `io` feature.
- Artifacts, caches, and journals: v2 compiled-function artifacts and v1
  `IoCache` snapshots fail with `ArtifactError::UnsupportedVersion`;
  `artifact_expanded_text` still reads v2 artifacts; v2 journals round-trip
  typed `Value` failures (including pipe-stage `defdata` failures) and the
  v1 journal reader decodes v1 string errors as `Value::Text`.
- Spec suite and docs: `klisp-spec` all-features tests (including coverage of
  `do`, `or-fail`, `try-opt`, `fails?` on `defdata` and `text`, and `defsig`
  effect rows) and `cargo test --doc --all-features` (including updated
  `docs/guide/modules.md` `defsig` examples) pass.
- Removal: `rg -n 'io/(then|map|all|both|done|fail|catch|await|do)\b|\(! |\(io |defsyntax action|pipe/eval_map' src prelude klisp-lazyflow/src klisp-spec specs docs/guide -g '!upgrading.md'`
  prints nothing.
- Replay determinism: the `declare_and_step` fuzz target, extended to
  generate `fail`, `recover`, `finally` and `?`, runs clean under `scripts/fuzz.sh`
  in `nix develop .#nightly`.
- Diagnostics: each effect-mismatch test asserts the message names the
  effect and the introducing call.
- Pipe gate: the lazyflow test run passes, including fused empty-row
  stages.
- Performance: before phase 1 starts, save `--save-baseline pre-adr-022` on
  `main`; the post-phase bench run against `pre-adr-022` fails only when
  criterion reports a benchmark as "Performance has regressed" with an
  estimated change above +3%.

## Tasks

- [x] G1 Save criterion baseline `pre-adr-022` on `main` before phase 1 code lands: `nix develop -c env KLISP_RUN_BENCH=1 cargo bench --features io --bench function_cost --bench step_replay -- --save-baseline pre-adr-022`
- [x] T1 Add core effect rows (`EffectRow` on `Type::Fn` and `Signature` display `! {io, fail Err}` / `! {io | e}`), `fail`, `recover`, `finally`, and `?` special forms (core build, no features required), boundary-type failure checks, `CallError::Failed(Value)` with memory accounting, effect-mismatch diagnostics naming effect and introducing call, `STANDARD_PRELUDE` macros `do`, `or-fail`, and `try-opt`, `Journal` v2 (`push_failed(Value)`) with v1 string-error reader, `ARTIFACT_VERSION` 2 -> 3 and `CACHE_VERSION` 1 -> 2 (preserving `artifact_expanded_text` on v2), and Rust unit tests (after: G1)
- [x] T2 Add `defsig` effect rows (`! #{eff...}`, `! #{eff... | e}`, `! e`) on top-level `defsig` and nested `(fn [A...] R)` types across `src/lower.rs`, `src/module.rs`, and `src/typer.rs`: pure-by-default when `!` is omitted, closed-row enforcement, rigid effect row variables disjoint from value type variables, concrete boundary `T` in `(fail T)`, `io` gated behind the `io` feature, pre-SCC `Scheme` registration with effect rows for polymorphic recursion, and Rust tests (after: T1)
- [x] T3 Replace `(io T)` values with the `io` effect across `src/`, `klisp-lazyflow/`, `klisp-spec/`, `specs/`, and `docs/guide/` doctests: commands perform `io` directly and suspend via `IoCache`; remove `Type::Io`, `Value::Io`, `io/*`, `!`, `io/await`, `io/do`, `action`, `^(io T)`, `^(io _)`, `(io T)` / `(io _)` in `defsig` and `deftype`, `io/` core prefix reservation, `CallError::IoError`, and `pipe/eval_map`; dispatch `klisp-lazyflow` pipe stages by callback effect row (empty row fused via `apply_func`, non-empty row sequential via `step_func`, typed stage failures journaled as terminal outcome); migrate `klisp-spec` runner/prelude (`deftest`, `testing`, `with-commands`, `with-stubs`, `with-fuel`, `fails?` with `recover` and `defdata` literals), existing `specs/**/*.spec.klisp`, and `docs/guide/` doctests (after: T2)
- [x] T4 Add full `klisp-spec` coverage for `fail`, `recover`, `finally`, `?`, `do`, `or-fail`, `try-opt`, `fails?` on `defdata` and `text`, effectful pipe stages, and `defsig` effect rows (clearing any temporary `specs/uncovered.txt` entries), and update `docs/guide/` (`io.md`, `language.md`, `modules.md`, `pipes.md`, `rust-api.md`) with doctested examples (after: T3)
- [x] T5 Extend the `declare_and_step` fuzz target to generate `fail`, `recover`, `finally`, and `?` for replay determinism under `scripts/fuzz.sh` (after: T3)
- [x] G2 Formatting and lints: `cargo fmt -- --check`, `cargo fmt --manifest-path klisp-spec/Cargo.toml -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo clippy --manifest-path klisp-spec/Cargo.toml --all-targets --all-features -- -D warnings` exit 0 under `nix develop -c` (after: T4, T5)
- [x] G3 Behaviour: `nix develop -c cargo test` and `nix develop -c cargo test --all-features` pass, covering core effects without features, pure vs `! {io | e}` rows, canonical `fail` sorting and `recover` removal, stage failures, non-boundary failure refusal, `CallError::Failed`, and `defsig` effect rows (after: T3)
- [x] G4 Artifacts, caches, and journals: `nix develop -c cargo test --all-features` passes tests that v2 artifacts and v1 `IoCache` snapshots fail with `ArtifactError::UnsupportedVersion`, `artifact_expanded_text` still reads v2 artifacts, v2 journals round-trip typed `Value` failures, and the v1 journal reader decodes v1 string errors as `Value::Text` (after: T3)
- [x] G5 Spec suite and docs: `nix develop -c cargo test --manifest-path klisp-spec/Cargo.toml --all-features` and `nix develop -c cargo test --doc --all-features` pass (after: T4)
- [x] G6 Removal: `rg -n 'io/(then|map|all|both|done|fail|catch|await|do)\b|\(! |\(io |defsyntax action|pipe/eval_map' src prelude klisp-lazyflow/src klisp-spec specs docs/guide -g '!upgrading.md'` prints nothing (after: T4)
- [x] G7 Replay determinism: `declare_and_step` fuzz target runs clean under `scripts/fuzz.sh` in `nix develop .#nightly` (after: T5)
- [x] G8 Diagnostics: effect-mismatch tests in `nix develop -c cargo test --all-features` assert each diagnostic names the effect and the introducing call (after: T3)
- [x] G9 Pipe gate: `nix develop -c cargo test --manifest-path klisp-lazyflow/Cargo.toml` passes, including fused empty-row stages (after: T3)
- [ ] G10 Performance: `nix develop -c env KLISP_RUN_BENCH=1 cargo bench --features io --bench function_cost --bench step_replay -- --baseline pre-adr-022` reports no benchmark as "Performance has regressed" above +3% (after: G1, T3)
