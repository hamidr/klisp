---
id: ADR-003
title: Module sources with def, cross-calls and include
status: implemented
date: 2026-11-24
status_date: 2026-11-30
summary: A source is a module of named defs that may call each other; include shares macros and defs through a loader
depends_on: [ADR-002, ADR-004]
supersedes: []
superseded_by: []
---

# ADR-003: Module sources with def, cross-calls and include

## Context

PRD-001 phase 4 asks that users group related functions in one source, and
phase 2 that they share source between files. Today a declaration is
exactly one form (`lower.rs:115`: "a declaration is exactly one form"), a
function has no name of its own (the host names it), and a body may call
only itself (the typer gives its own name one type variable, `self_ty` in
`typer.rs`). Macros (ADR-002) need `defsyntax` and `include` to sit beside
the functions they serve. BLisp separated host-callable functions
(`export`) from helpers (`defun`).

## Decision

1. **Modules.** `declare(dialect, source)` takes a `Dialect` holding the
   host's registered commands, its macro prelude and its loader, and returns
   a module. A source is any number of `include`, `defsyntax` and named
   function forms. The prelude is module source too.
2. **Naming.** A function is named with the one core form
   `(def adult (pred [age] ...))`; kind macros stay anonymous rewrites into
   `fn`, usable as lambdas too.
3. **Calls.** Functions in a module may call each other in any order,
   mutual recursion included: the typer splits the call graph into strongly
   connected groups and infers each group together, in dependency order.
4. **Visibility.** A def whose signature uses only boundary types is
   callable by the host; any other def (a list parameter, a `char` result)
   is a module-private helper.
5. **Include.** `(include "name")` resolves through the `Dialect`'s loader
   (name -> source text). There is no default: without a loader the host
   supplies, `include` is refused. A file loader ships behind the
   non-default `fs-loader` Cargo feature (the REPL enables it) and reads
   only below a root directory, with no `..` escape; an embedding host
   supplies one loading from its own store. Each name is included once,
   and a cycle is refused. An include brings in the other source's macros and defs; a name defined in two
   sources is refused, naming both.

### Rejected alternatives

- **A preamble plus exactly one function per source**: a module of related
  functions would need one declaration each.
- **Macros only in separate prelude sources**: a user could not keep a
  small macro next to the function using it.
- **Kind macros taking the name** (`(pred adult [age] ...)`): every
  user-written kind repeats the naming rule, and anonymous use needs a
  second one.
- **Both `def` and named kinds**: two spellings for one thing.
- **Calls only to earlier definitions**: mutually recursive helpers could
  not be written.
- **Self-calls only inside a module**: a module could not share helpers.
- **An explicit `export` marker** (BLisp's `export` versus `defun`): the
  boundary check already separates what a host can call.
- **Every def public**: helpers over lists or chars would be impossible.
- **`include` sharing macros only**: shared helpers would be copied or
  wrapped in macros.
- **Separate `include` and `use` forms**: two ways to bring in code.
- **A file loader on by default**: a host that forgets to replace it lets
  anyone declaring source read the host's files (PRD-001 R11).
- **A default file loader confined to a root**: a forgetful host still
  exposes everything under that root.
- **klisp reading files only**: hosts that keep source elsewhere could not
  use `include`.

## Consequences

- A helper whose types happen to be boundary types becomes host-callable
  without being meant as public.
- A standalone user enables `fs-loader` before a first file include.

## Measurement plan

Run from the klisp repository root. A `cargo test <filter>` gate passes
only if it runs at least one test.

- **Modules**: `cargo test module_defs` declares a module of three defs,
  one calling another and two mutually recursive, and gets each signature.
- **Visibility**: `cargo test module_visibility` shows a boundary-typed def
  is callable by the host and a def with a list parameter is not.
- **Include**: `cargo test include_loader` includes macros and defs through
  a custom loader, includes a name once, refuses a cycle, and refuses a
  name defined in two sources, naming both.
- **Safe loading**: `cargo test include_without_loader_refused` refuses an
  include with no loader, and
  `cargo test --features fs-loader fs_loader_confined` refuses a path that
  escapes the root.

## Tasks

- [x] T1: Add `(def name (fn ...))` module declarations, `Module`, `declare_module`, and Tarjan SCC mutual-recursion type inference.
- [x] T2: Add boundary-type visibility filtering for `Module` (exposing boundary-typed defs and keeping non-boundary defs module-private).
- [x] T3: Add `(include "name")` resolution via `Dialect::with_loader`, single-inclusion deduplication, cycle refusal, and duplicate-definition refusal naming both sources.
- [x] T4: Add confined `Dialect::with_fs_loader` behind the `fs-loader` feature refusing path traversal outside the root directory.
- [x] G1: Verify `module_defs`, `module_visibility`, `include_loader`, `include_without_loader_refused`, and `fs_loader_confined` under `cargo test --all-features`.
