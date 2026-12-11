---
id: ADR-047
title: Structured DiagnosticKind and public stack-safe ValueFolder traversal
status: proposed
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

Pass condition: `Diagnostic` exposes `pub fn kind(&self) -> DiagnosticKind`
covering `Syntax`, `Macro`, `ReservedName`, `Type`, `Contract`, `Resolver`,
`Limit`, and `Host` (`#[non_exhaustive]`), and `Value` exposes
`Value::try_fold_ref<F: ValueFolder>(&self, folder: &mut F) -> Result<F::Out,
F::Err>` backed by `src/traverse.rs` so a 50,000-deep nested `Value` folds on a
256 KiB thread stack without overflowing. This satisfies the Demand by giving
hosts typed diagnostic classification and stack-safe value conversion without
exposing internal traversal state.

## Decision

1. **Structured `DiagnosticKind` via method.** Add `#[non_exhaustive] pub enum
   DiagnosticKind { Syntax, Macro, ReservedName, Type, Contract, Resolver,
   Limit, Host }` and `pub fn kind(&self) -> DiagnosticKind` on `Diagnostic`.
   Keep `kind` private (or default-initialized in internal constructors) if
   non-breaking struct-literal compatibility is required, and tag every
   compile-time diagnostic producer with its exact variant.
2. **Public bottom-up `ValueFolder` trait and `Value::try_fold_ref`.** Expose a
   `ValueFolder` trait with typed methods (`unit`, `int`, `float`, `bool`,
   `text`, `option`, `list`, `tuple`, `map`, `set`, `record`, `variant`,
   `pipe`, `other`) driven iteratively by `src/traverse.rs` on an explicit heap
   stack. Errors returned by any method short-circuit traversal immediately.

### Rejected alternatives

- Exposing `pub struct Traversal<N, X>` and `Event<N, X>` directly: leaks
  internal stack-machine mechanics and forces every host to manage its own
  intermediate value stack and frame matching.
- Adding a top-down callback visitor instead of a bottom-up folder: does not
  compose naturally with constructing immutable target domain trees (where
  parent nodes need converted child outputs).
- Keeping `Diagnostic` untyped and documenting message prefixes: remains
  fragile under wording improvements and localization.

## Consequences

- Hosts can match exhaustively (with a wildcard for `#[non_exhaustive]`) on
  `diag.kind()` without string matching.
- Adding a new `Value` variant in the future can route through `ValueFolder::other`
  or a new defaulted trait method without breaking existing folders.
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

## Open questions

- Should `Diagnostic::kind` be a private field exposed only via `pub fn kind(&self)`
  (avoiding a breaking struct-literal change) or a public field in the next
  minor release?
- Should `ValueFolder` provide default implementations for non-boundary
  variants (like `pipe` and `other`) so hosts converting pure data values only
  implement the variants they support?
