---
id: ADR-047
title: Structured DiagnosticKind and public stack-safe ValueFolder traversal
status: implementing
date: 2026-12-11
status_date: 2026-12-11
summary: Categorize Diagnostic via DiagnosticKind and expose heap-backed Value::try_fold_ref for stack-safe host conversion
depends_on: [ADR-032, ADR-038]
supersedes: []
superseded_by: []
---

# ADR-047: Structured DiagnosticKind and public stack-safe ValueFolder traversal

## Context

`Diagnostic` (`src/diag.rs:5-9`) currently carries `{ message: String, pos:
Option<Pos>, source: Option<String> }` with no structured category. Separately,
`ADR-032` introduced an internal heap-backed iterative traversal engine
(`src/traverse.rs:35`, `pub(crate) struct Traversal<N, X>`) that makes `Value`'s
own `Drop`, `PartialEq`, and EDN rendering stack-safe, but leaves `Traversal`
`pub(crate)`.

## Demand

Two host-boundary safety and ergonomics gaps remain in `klisp 0.13.0`:

1. When `declare_with` or `declare_with_resolver` fails, hosts cannot
   distinguish a `SignatureContract` violation from a syntax, macro, reserved
   name, type, resolver, or limit error without brittle substring matching on
   `Diagnostic::message` (`src/diag.rs:6`).
2. Every host converting `klisp::Value` into its own domain value type (such as
   `BoundaryValue::from_klisp_ref`) must either write recursive Rust code that
   can stack-overflow on deep values or re-implement an explicit heap
   work-stack machine duplicating `src/traverse.rs:35`.

Left unmet, host error mapping breaks whenever diagnostic prose changes, and
host value adapters reintroduce stack-overflow risk on untrusted or deep values.

## Objective

Pass condition: `Diagnostic` exposes `pub kind: DiagnosticKind` and `pub fn
kind(&self) -> DiagnosticKind` covering `Syntax`, `Macro`, `ReservedName`,
`Type`, `Contract`, `Resolver`, `Limit`, and `Host` (`#[non_exhaustive]`), and
`Value` exposes `Value::try_fold_ref<F: ValueFolder>(&self, folder: &mut F) ->
Result<F::Out, F::Err>` backed by `src/traverse.rs` so a 50,000-deep nested
`Value` folds on a 256 KiB thread stack without overflowing. This satisfies the
Demand by giving hosts typed diagnostic classification and stack-safe value
conversion without exposing internal traversal state.

## Decision

1. **Structured `DiagnosticKind` on `Diagnostic`.** Add `#[non_exhaustive] pub
   enum DiagnosticKind { Syntax, Macro, ReservedName, Type, Contract, Resolver,
   Limit, Host }`. Add `pub kind: DiagnosticKind` on `Diagnostic` (consistent
   with `pub message`, `pub pos`, `pub source`), `pub fn kind(&self) ->
   DiagnosticKind`, and `pub fn with_kind(mut self, kind: DiagnosticKind) ->
   Diagnostic`. Tag every compile-time diagnostic producer with its exact
   variant (parse/syntax -> `Syntax`, macro expansion/definition -> `Macro`,
   `reserve_names` -> `ReservedName`, type/lowering errors -> `Type`,
   `SignatureContract` -> `Contract`, `declare_with_resolver` lookup/cycle ->
   `Resolver`, source/expansion/type/compile-budget limits -> `Limit`).
2. **Public bottom-up `ValueFolder` trait and `Value::try_fold_ref`.** Expose a
   `ValueFolder` trait with explicit methods (`unit`, `int`, `float`, `bool`,
   `text`, `option`, `list`, `tuple`, `map`, `set`, `record`, `variant(enum_name,
   tag, Option<Out>)`, `pipe`, `other(&Value)`) driven iteratively by
   `src/traverse.rs` on an explicit heap stack. `Value::Char` and `Value::Func`
   route to `other`. All methods are required (no silent defaults) so hosts
   consciously decide how to handle every variant. Errors returned by any
   method short-circuit traversal immediately.

### Rejected alternatives

- Exposing `pub struct Traversal<N, X>` and `Event<N, X>` directly: leaks
  internal stack-machine mechanics and forces every host to manage its own
  intermediate value stack and frame matching.
- Adding a top-down callback visitor instead of a bottom-up folder: does not
  compose naturally with constructing immutable target domain trees (where
  parent nodes need converted child outputs).
- Making `Diagnostic::kind` private: in Rust, adding a private field to an
  all-public struct still breaks struct-literal construction, while hiding the
  field breaks consistency with `pub message`, `pub pos`, and `pub source`.
- Defaulting `ValueFolder::pipe` or `other` to an error or noop: hides
  unhandled variants from hosts implementing conversions.
- Keeping `Diagnostic` untyped and documenting message prefixes: remains
  fragile under wording improvements and localization.

## Consequences

- Hosts can match exhaustively (with a wildcard for `#[non_exhaustive]`) on
  `diag.kind()` without string matching.
- `klisp-capi` tests constructing `Diagnostic` literals must include `kind`.
- `klisp` commits to maintaining `ValueFolder` as a stable host-boundary trait.

## Measurement plan

- G1 `DiagnosticKind` coverage: unit tests verify parse errors report `Syntax`,
  macro errors report `Macro`, `reserve_names` reports `ReservedName`, type
  errors report `Type`, `SignatureContract` failures report `Contract`,
  `declare_with_resolver` lookup/cycle errors report `Resolver`, and source/type/
  expansion limit breaches report `Limit`.
- G2 Stack-safe `Value::try_fold_ref`: a test spawning a thread with a 256 KiB
  stack folds a 50,000-deep nested `Option`/`List`/`Record` `Value` without
  stack overflow, and verifies early `Err` short-circuiting.
- G3 Full gates: `cargo test --all-features`, `cargo test --no-default-features`,
  clippy, fmt, and `scripts/callgraph-gate.sh` pass with zero new cycles.

## Tasks

- [x] T1 Add `DiagnosticKind` to `Diagnostic` and tag all compile-time diagnostic producers with unit tests
- [x] T2 Add `ValueFolder` and stack-safe `Value::try_fold_ref` backed by `Traversal` with unit and deep-stack tests (after: T1)
- [ ] T3 Update `docs/guide/rust-api.md` and `klisp-capi` tests for `DiagnosticKind` and `ValueFolder` (after: T2)
- [ ] G1 Verify `DiagnosticKind` coverage tests pass (after: T1)
- [ ] G2 Verify stack-safe `Value::try_fold_ref` 50,000-deep 256 KiB stack test and short-circuiting pass (after: T2)
- [ ] G3 Verify full test suites (`--all-features`, `--no-default-features`), clippy, fmt, and `scripts/callgraph-gate.sh` pass (after: T3)
