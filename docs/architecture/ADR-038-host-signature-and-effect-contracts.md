---
id: ADR-038
title: Host-supplied signature and effect contracts at declare time
status: implementing
date: 2026-12-10
status_date: 2026-12-10
summary: Accept an optional host SignatureContract at declare time to unify parameters, return, and effects directly
depends_on: [ADR-019, ADR-022, ADR-027, ADR-029, ADR-032, ADR-036]
supersedes: []
superseded_by: []
---

# ADR-038: Host-supplied signature and effect contracts at declare time

## Context

When a host compiles a single function with `declare_with` (`src/lib.rs:861`),
`klisp` infers its `Signature` bottom-up without knowing the host's expected
parameter shapes, return type, or allowed effects. Hosts that enforce role
contracts either inject synthetic `defsyntax` type-unification shims or reject
the inferred `Signature` after compilation.

## Demand

Post-hoc signature checks and synthetic `defsyntax` shims produce worse
diagnostics and duplicate type-checking logic in host adapters. Evidence:
in `knot`, `KNOT_PRELUDE` injects an anonymous 4-parameter lambda inside a
dummy `let` (`knot-lisp/src/role.rs:67-74`) solely to constrain a `trigger`'s
first parameter to carry `:event`, `:schema`, `:entity`, and `:tx_id` with
fixed types, and `knot-lisp/src/declare.rs:480-767` spends ~280 lines checking
purity, `fail` handling, `pipe` bans, return types, and record shapes after
compilation, attributing every contract failure to `head_pos` instead of the
offending sub-expression. Left unmet, every host with typed DSL roles writes
fragile prelude hacks and loses source-precise type errors.

## Objective

Pass condition: `klisp` provides a `SignatureContract` builder (covering
optional parameter constraints including `OpenRecord` and `Pipe`, optional
return constraint, and allowed/required `io` and `fail` effect policies)
usable via `Dialect::with_contract(SignatureContract)`. The typer
unifies the function's inferred type and effect row against the contract during
inference so violations report the exact offending expression's `Pos`, and
record/open-record parameter constraints infer without synthetic prelude shims.
This satisfies the Demand by replacing prelude unification hacks and post-hoc
role-shape checks with first-class type-checker contracts.

## Decision

1. **`SignatureContract` type.** Add a builder struct `SignatureContract` with
   independent optional constraints:
   - `arity` (exact or minimum parameter count),
   - per-parameter `ParamConstraint` (any `BoundaryType`, including
     `BoundaryType::OpenRecord` to require base fields while still inferring
     extra fields read by the body, or `Pipe` / scalar-only predicates),
   - optional return type constraint (exact `BoundaryType`, non-optional flag,
     or `Pipe(OpenRecord)` for record streams),
   - `EffectPolicy`: `io` (`Forbid`, `Allow`, `Require`), `fails` (`Forbid`,
     `Allow`, or allowed failure types), and `pipes` (`Forbid`, `Allow`).
2. **Typer unification.** Pass `Option<&SignatureContract>` into the typer
   (`src/typer.rs`). Unify parameter constraints with the function's parameter
   type variables before checking the body so accessing `(:entity ev)` in a
   trigger unifies with `int` directly and flags `(+ (:event ev) 1)` at the
   `+` expression instead of at `(trigger ...)`. For `OpenRecord` parameter
   contracts, standard row unification (`Type::Record(base_fields,
   Some(row_var))`) ensures the final `Signature` always includes the
   contract's base fields plus any additional fields read by the body.
3. **Attachment on `Dialect` and target-only scoping.** Add
   `Dialect::with_contract(SignatureContract)` (and `Dialect::contract() ->
   Option<&SignatureContract>`). `declare_with`, `declare_with_helpers`, and
   ADR-036's `declare_with_resolver` automatically enforce the contract on the
   target function `name` only (never on helpers, which remain polymorphic).
   `declare_module` ignores single-target contracts (documented explicitly).
4. **Effect row diagnostics.** Check `EffectPolicy` after effect-row
   generalization and emit structured `Diagnostic`s naming the disallowed
   effect (`io` or unhandled `fail T`).

### Rejected alternatives

- Relying on `defsig` (ADR-027) in user source: `defsig` is user-written
  module syntax, not a host-enforced role policy, and does not express
  "any arity >= 1 returning float" or "must have `! {io}` with zero unhandled
  `fail`".
- Keeping synthetic `defsyntax` unification shims in host preludes: brittle
  when user parameters use destructuring patterns (`{:keys [...]}`), leaks
  synthetic names into error messages, and cannot express `Require` on `! {io}`.
- Separate `declare_with_contract` / `declare_with_helpers_and_contract` /
  `declare_with_resolver_and_contract` entry points: triples the compilation
  API surface when `Dialect` is already cheap to clone (`Arc`-backed) per role.
- Stripping unread `OpenRecord` contract base fields from the final
  `Signature`: requires separate accessed-field tracking in `typer.rs` and
  skips runtime argument validation on unread base fields.

## Consequences

- `knot-lisp`'s synthetic `trigger` `let` shim (`knot-lisp/src/role.rs:67-74`)
  and most of `check_shape` / `check_failures_handled` / `check_pure`
  (`knot-lisp/src/declare.rs:480-767`) collapse to declarative
  `SignatureContract` values per role.
- Error positions for role-contract violations move from `head_pos` to the
  exact expression that violated the contract; host tests asserting `head_pos`
  will see more accurate spans.
- `klisp-capi` does not need immediate ABI changes; C hosts can continue using
  post-compile signature inspection until a C contract builder is warranted.

## Measurement plan

- G1 Parameter unification: unit tests verify a contract requiring
  `OpenRecord({:event text, :entity int})` on parameter 0 infers additional
  fields read from the record, accepts `{:keys [event email]}` destructuring,
  and reports a type error at the offending expression when `:event` is used
  as `int`.
- G2 Effect policies: unit tests verify `Forbid` / `Allow` / `Require` for
  `io` and `Forbid` for unhandled `fail` accept compliant functions and reject
  non-compliant ones with actionable `Diagnostic` messages.
- G3 Full gates: `scripts/gates.sh` passes, including
  `scripts/callgraph-gate.sh`.

## Tasks

- [x] T1 Add `SignatureContract`, `ArityConstraint`, `ParamConstraint`, `ReturnConstraint`, and `EffectPolicy` in `src/contract.rs` (re-exported in `src/lib.rs`), attach via `Dialect::with_contract` / `contract()`, wire parameter and return unification (including `OpenRecord` row unification and source-precise error spans) into `src/typer.rs` for `declare_with`, with unit tests in `src/contract_tests.rs`
- [x] T2 Enforce `EffectPolicy` (`io`, `fails`, `pipes`) after effect-row generalization in `src/typer.rs`, wire target-only contract enforcement into `declare_with_helpers` and `declare_with_resolver` (`src/module.rs`, leaving helpers polymorphic and `declare_module` unaffected), and add unit tests in `src/contract_tests.rs` (after: T1)
- [x] T3 Document `Dialect::with_contract`, `SignatureContract`, `ParamConstraint`, `ReturnConstraint`, and `EffectPolicy` in `docs/guide/rust-api.md` with runnable doc-tests (after: T2)
- [ ] G1 Run `contract_tests` verifying `OpenRecord` parameter unification infers extra accessed fields, accepts `{:keys [...]}` destructuring, preserves base fields in `Signature`, and reports type errors at the offending expression (after: T3)
- [ ] G2 Run `contract_tests` verifying `io`, `fails`, and `pipes` policies plus target-only scoping in `declare_with_helpers` / `declare_with_resolver` (after: T3)
- [ ] G3 Run full tests (`--all-features` and `--no-default-features`), doc-tests, clippy (`-D warnings` both matrices), rustfmt on touched files, and `scripts/callgraph-gate.sh` confirming zero new cycles or indirect calls from ADR-038 (after: T3)
