---
id: ADR-046
title: Optional-scalar return constraint, meta-driven contracts, and open-record recompile unification
status: implementing
date: 2026-12-11
status_date: 2026-12-11
summary: Add ReturnConstraint::OptionalScalar, Dialect::with_meta_contract, and OpenRecord floor unification in recompile
depends_on: [ADR-019, ADR-038, ADR-039, ADR-043, ADR-047]
supersedes: []
superseded_by: []
---

# ADR-046: Optional-scalar return constraint, meta-driven contracts, and open-record recompile unification

## Context

`ADR-038` added static `SignatureContract` validation at declare time, `ADR-043`
added `(syntax/meta {...} expr)` for compile-time host metadata, and `ADR-039`
added `recompile_artifact_with` for version-fallback artifact loading. Three
gaps remain in `src/contract.rs:30-40`, `src/lib.rs:259`, and
`src/artifact.rs:2022-2050`.

## Demand

Hosts with multi-role DSLs (such as Knot) still keep ad-hoc post-compile checks
and artifact-inspection workarounds for three concrete cases:

1. `ReturnConstraint::Scalar` (`src/contract.rs:39`) rejects `(option T)` where
   `T` is scalar, so hosts allowing nullable scalar returns must omit
   `.with_return(...)` and re-check the compiled signature manually.
2. `Dialect::with_contract` (`src/lib.rs:259`) accepts only one static
   `SignatureContract`, so a prelude macro that emits `syntax/meta` (such as
   `{:streaming true}` vs. `{:streaming false}`) cannot select between a pure
   contract and an `io` + `ParamConstraint::AnyPipe` contract during
   `declare_with`.
3. `recompile_artifact_with` (`src/artifact.rs:2041-2048`) recompiles
   `:expanded` without unifying stored `BoundaryType::OpenRecord` parameter
   fields, causing `ArtifactRecompileError::SignatureMismatch` whenever a
   function body reads only a subset of the original contract's base fields
   unless the host pre-inspects `artifact_fallback_info_with` and reconstructs
   the role contract.

Left unmet, hosts duplicate contract validation outside `declare_with` and
couple artifact fallback loading to role-specific contract reconstruction.

## Objective

Pass condition: `klisp` provides `ReturnConstraint::OptionalScalar`,
`Dialect::with_meta_contract` to select a `SignatureContract` from collected
`syntax/meta` before typechecking, and automatic `OpenRecord` parameter floor
synthesis in `recompile_artifact_with` when no explicit contract is attached on
the dialect while preserving strict `compiled.signature() == &info.signature`
verification. This satisfies the Demand by moving all three checks into
`klisp`'s declare and recompile boundaries.

## Decision

1. **`ReturnConstraint::OptionalScalar`.** Add `OptionalScalar` to
   `ReturnConstraint` (`src/contract.rs:30`), accepting `int`, `float`, `bool`,
   `text`, or `(option T)` where `T` is one of those four scalar types (and
   rejecting anything else with `DiagnosticKind::Contract`).
2. **`Dialect::with_meta_contract`.** Add a builder hook accepting
   `Fn(&BTreeMap<String, Value>) -> Result<Option<SignatureContract>, String> +
   Send + Sync + 'static`. After macro expansion and `syntax/meta` extraction
   (in `declare_with`, `declare_with_helpers`, and `declare_with_resolver`),
   `Dialect::resolve_contract` invokes the resolver:
   - `Err(msg)` fails declaration with `DiagnosticKind::Contract`.
   - `Ok(Some(contract))` overrides any static `with_contract` for that
     declaration.
   - `Ok(None)` falls back to the static `with_contract` (if set), or imposes
     no contract if none was set.
3. **Automatic `OpenRecord` floor in `recompile_artifact_with`.** When
   `dialect.contract()` is `None` and `dialect` has no `with_meta_contract`
   attached, and any `info.signature.params[i]` is
   `BoundaryType::OpenRecord(fields)`, `recompile_artifact_with` synthesizes a
   `SignatureContract` with
   `ParamConstraint::Exact(BoundaryType::OpenRecord(fields))` for each such
   parameter before running `declare_with`. The final
   `compiled.signature() == &info.signature` check remains strictly enforced
   (fail-closed).

### Rejected alternatives

- Adding composable `ReturnConstraint::Optional(Box<ReturnConstraint>)`
  immediately: nests arbitrary constraints (such as `Optional(PipeRecord(...))`)
  whose interaction with `NonOptional` and `Exact(Option(...))` is ambiguous;
  `OptionalScalar` covers the concrete scalar/nullable-scalar demand cleanly.
- Having `Ok(None)` from `with_meta_contract` clear the static `with_contract`:
  prevents hosts from combining a default static contract with selective
  meta-driven overrides.
- Relaxing `compiled.signature() == &info.signature` to a subtype check in
  `recompile_artifact_with`: weakens the fail-closed upgrade guarantee of
  ADR-039 and could silently narrow or widen host-visible record boundaries.
- Requiring hosts to serialize role names into artifacts to reconstruct
  contracts on fallback: couples `klisp`'s artifact loader to host-specific
  role tables.

## Consequences

- Hosts can express nullable scalar return rules and macro-selected streaming
  vs. pure contracts directly in `Dialect`.
- `recompile_artifact_with` handles `OpenRecord` functions out of the box when
  called with a plain capability-bearing `Dialect`, while explicit contracts
  supplied by the caller still take precedence.

## Measurement plan

- G1 `OptionalScalar`: unit tests verify `int` and `(option int)` pass
  `ReturnConstraint::OptionalScalar`, while `(list int)` and `(option (list
  int))` fail with `DiagnosticKind::Contract`.
- G2 `with_meta_contract`: unit tests verify a `defsyntax` macro setting
  `syntax/meta` `{:streaming true}` enforces `IoPolicy::Require` +
  `ParamConstraint::AnyPipe`, `{:streaming false}` enforces
  `EffectPolicy::pure()`, `Ok(None)` falls back to static `with_contract`, and
  `Err(msg)` surfaces with `DiagnosticKind::Contract`.
- G3 `OpenRecord` recompile: unit tests verify `recompile_artifact_with`
  succeeds on an artifact with stored parameter 0
  `OpenRecord({:event text, :id int})` whose body reads only `:id`, without the
  caller re-attaching the original `SignatureContract`, and still rejects
  genuine signature mismatches.
- G4 Full gates: `cargo test --all-features`, `cargo test --no-default-features`,
  clippy, fmt, and `klisp-capi` tests pass with zero new callgraph cycles.

## Tasks

- [x] T1 Add `ReturnConstraint::OptionalScalar` in `contract.rs` and `typer.rs` with unit tests
- [x] T2 Add `Dialect::with_meta_contract` and wire it through `declare_with`, `declare_with_helpers`, and `declare_with_resolver` with unit tests (after: T1)
- [x] T3 Synthesize `OpenRecord` parameter floors in `recompile_artifact_with` with unit tests (after: T2)
- [ ] T4 Update `docs/guide/rust-api.md` for `OptionalScalar`, `with_meta_contract`, and `OpenRecord` fallback recompilation (after: T3)
- [ ] G1 Verify `OptionalScalar` tests pass (after: T1)
- [ ] G2 Verify `with_meta_contract` tests pass (after: T2)
- [ ] G3 Verify `OpenRecord` recompile tests pass (after: T3)
- [ ] G4 Verify full test suites (`--all-features`, `--no-default-features`), clippy, fmt, and `klisp-capi` pass (after: T4)
