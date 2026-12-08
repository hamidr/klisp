---
id: ADR-032
title: Stack-safe compilation with interned types, one traversal engine and an acyclic call graph
status: proposed
date: 2026-12-08
status_date: 2026-12-08
summary: Intern types, walk values and public trees on one engine, gate the call graph, so no input overflows the stack
depends_on: [ADR-003, ADR-014, ADR-022, ADR-031]
supersedes: []
superseded_by: []
---

# ADR-032: Stack-safe compilation with interned types, one traversal engine and an acyclic call graph

## Context

klisp stores everything the input shapes as owned trees: `Type` holds
`Box<Type>` and derives `Clone`, `PartialEq` and `Debug` (`src/types.rs:172`),
patterns hold `Box<Pat>` (`src/ast.rs:376`), `Syntax` holds `Vec<Syntax>`
(`src/syntax.rs:417`), and `Value` holds `Arc` children. It walks them by
recursion: a scan of `src/*.rs` finds 118 functions that call themselves
directly, before counting mutual recursion and the `drop`, `clone` and `eq`
the compiler generates for recursive types. `Infer::resolve` rebuilds a whole
tree per call (`src/types.rs:680`) and nothing shares subtrees.

Every existing limit measures source text: 64 KiB of bytes and 100 levels of
bracket nesting (`src/syntax.rs:11,16`), macro expansion depth and node count
(`src/macros.rs:10,13`), and call depth 250 for the VM, whose frames already
live on the heap (`src/eval.rs`). No limit or budget covers lowering or type
checking: `rg budget` finds nothing in `lower.rs`, `typer.rs`, `types.rs` or
`module.rs`. Value drop is already partly iterative: closure captures are
freed on a heap worklist (`src/value.rs:133`), and ADR-014 made pipes
stack-safe with trampolines. Only `Pos` and `Syntax` of the compiler are
public (`src/lib.rs:58,82`); `ast`, `lower`, `typer`, `types` and `bytecode`
are private.

## Demand

Untrusted source within every default limit aborts the host process, and
small source exhausts its memory. Shapes (debug build, 2 MiB thread, `main`
at 5325d74, re-run 2026-12-08):

| Source | Size | Result |
| --- | --- | --- |
| `(let [a0 1 a1 [a0 0] ... a600 [a599 0]] a600)` | 8.2 KB | `has overflowed its stack`, exit 134 |
| `(deftype A0 (list A1)) ... (deftype A250 int)` | 6.6 KB | `has overflowed its stack`, exit 134 |
| `(deftype A1 [A0 A0]) ... (deftype A24 [A23 A23])`, release | 592 B | declare 30 s, 16 GB peak RSS |
| `(let [a0 1 a1 [a0 a0] ... a26 [a25 a25]] 0)`, release | 369 B | declare time doubles per binding |

The release build moves the overflow out (a `let` chain of 5000 at 40 KB) but
does not remove it. A stack overflow cannot be caught by `Result`,
`catch_unwind` or a C status. This breaks PRD-001 R12 ("Untrusted source
cannot exhaust the host") for Rust and C hosts alike, and it is why ADR-031
could publish `KLISP_MIN_STACK_BYTES` only as a measured floor that "is not a
bound for arbitrary source". Left unmet, any host that declares source it did
not write can be crashed or stalled by a few kilobytes.

## Objective

Pass condition: for any input within the byte, type-size, fuel and call-depth
limits, no klisp entry point overflows a host thread of
`KLISP_MIN_STACK_BYTES`, and no declaration exceeds its node budget's memory
and time; past a limit the host gets a diagnostic or a call error. The rule
holds by construction: the LLVM-IR call graph of the gated crates has no
cycle that bypasses the stack helper (phase 1) and no cycle at all (phase 3).
This meets the Demand because both crash classes come from input-driven
recursion and unshared types, and the gate rejects any commit that
reintroduces either.

## Decision

1. **Interned types.** Each compilation owns a `TypeArena`; types are
   hash-consed nodes named by `Copy` `TypeId`s, so `[A0 A0]` reuses `A0` and
   the doubling chain is 25 nodes. `resolve`, `substitute` and `unify` work on
   ids with work lists, union-find and memo tables. Whatever outlives the
   declaration (public `Signature`/`BoundaryType`, module exports, artifact
   signatures) is copied out at the boundary; the arena is freed when declare
   returns. No long-lived interner per `Dialect`.
2. **Declaration budget.** `TypeLimits { max_nodes }` (new; set with
   `Dialect::with_type_limits` and `klisp_dialect_builder_set_type_limits`)
   bounds arena nodes per declaration, default 100,000, kept at least 10x
   above the largest arena the test suites produce. A public signature whose
   expansion exceeds `max_nodes` is refused with a diagnostic at its
   definition; diagnostics render shared subtrees with a size cutoff and
   never fail. PRD-001 R12 is reworded to name this budget.
3. **One traversal engine.** An internal engine walks trees on a heap stack
   with enter and exit events. `Value` (drop, equality, ordering, hashing,
   EDN encode and decode, size accounting) and the trees that stay trees
   (`Syntax`, `Expr`, `Pat`, `Hint`, `SigType`, `BoundaryType`) get
   hand-written iterative `Drop`, and `Clone`/`Eq` where they run outside a
   helper region, on that engine.
4. **Stack helper (phase 1 scaffolding).** Every public entry point records
   the address of a local; at each remaining recursion point a helper compares
   it with the current address (safe Rust, stack growing down) and, once more
   than 256 KiB minus a 64 KiB red zone is used, continues the work on a
   scoped thread with an 8 MiB stack, which records its own entry. Hops happen
   only where no host callback runs inside the moved work: declare,
   expansion, lowering, type checking, bytecode generation and artifact load.
   The loader may then run on a helper thread (it is already `Send + Sync`),
   which amends ADR-031 Decision 8 for phase 1. The VM and value charging
   never hop. `KLISP_MIN_STACK_BYTES` becomes this designed 256 KiB.
5. **Stored text drops its nesting check.** Journal, artifact, IO cache and
   value text keep byte limits only; `max_nesting` stays a source-text rule.
   `ValueTextError::TooDeep` and the C `max_nesting` parameter of
   `klisp_value_from_edn_with` go, in the same 0.x minor release, with an
   upgrading entry and a `KLISP_ABI_VERSION` bump.
6. **Call-graph gate.** A script in `scripts/gates.sh` and CI emits LLVM IR
   for `klisp` (all features but `pipe`) and `klisp-capi`, builds the call
   graph after monomorphization, and fails on any cycle that does not pass
   through the stack helper, on any cycle in value and runtime code, and on
   indirect calls outside listed host-callback sites. Deep-input tests run at
   exactly `KLISP_MIN_STACK_BYTES`, and the nightly fuzz job gains a
   deep-shape generator.
7. **Target, reached in phases.** Phase 1 is items 1 to 6. Phase 2 flattens
   the compiler IR (lowered AST, patterns, hints) into per-compilation
   post-order arrays with index children and scope enter/exit events, one pass
   at a time (lowering, inference, bytecode, macros); each pass loses its
   helper calls. Phase 3 deletes the helper, meter and thread hops, flips the
   gate to zero cycles, computes `KLISP_MIN_STACK_BYTES` from the longest
   call-graph path and frame sizes, charges arena bytes to the host `Budget`
   on the caller's thread, and reverts the ADR-031 Decision 8 amendment.

### Rejected alternatives

- Depth limits only: makes deep but honest programs errors; the user chose
  stack safety over new depth errors.
- Rewriting the 118 recursive functions on today's `Box` trees: every new
  walk and every derived trait invites recursion again, and it leaves the
  exponential type size.
- Size limit without sharing: rejects honest repetitive programs and leaves
  the time blow-up for anything that expands types.
- Growing the stack in place (`stacker`, as rustc does): needs `unsafe` and a
  dependency, which PRD-001 R12 and ADR-031 G4 forbid.
- A klisp-owned thread per call: rejected in ADR-031 (spawn cost, callbacks
  would leave the calling thread).
- A run-time meter that returns an error: turns depth back into an error.
- Enforcement by tests only: shapes the tests do not generate slip through.
- Allowlisting the reader's recursive walks as bounded by `max_nesting`: an
  allowlist of "bounded" recursion stops being true unnoticed.
- Keeping nesting checks on stored text: deep but valid types and values
  could not be saved to artifacts or resumed from journals.
- A long-lived interner per `Dialect`: locking and memory that grows over the
  host's lifetime.
- Flat IR first, without phase 1: 4 to 6 weeks before any crash is fixed.

## Consequences

- Phase 1 is about 2 to 3 weeks, phase 2 2 to 3 weeks, phase 3 3 to 4 days;
  the type checker (4,600 lines) changes in nearly every match.
- Phase 1 spawns threads on deep input only, and the loader may run off the
  calling thread until phase 3.
- Breaking 0.x change: stored-text decoders lose `max_nesting` and
  `TooDeep`; C hosts recompile against the new ABI version.
- `pipe` and `klisp-lazyflow` stay outside the gate until a later step.
- ADR-031 resumes after phase 1 and publishes the designed constant.
- Two thread-local counters (`src/macros.rs:153`, `src/lower.rs:19`) must not
  be read across a hop.

## Measurement plan

- G1 Gate: `scripts/gates.sh` runs the call-graph check, which exits 0 on
  `main` and exits 1 when a test fixture adds a recursive function outside
  the helper.
- G2 Deep inputs: a test suite declares, calls, encodes, decodes and drops
  each Demand shape at 100,000 levels (let, alias and include chains, nested
  values, patterns, journal, artifact, cache and value text) on a thread of
  exactly `KLISP_MIN_STACK_BYTES`, in debug and release, with no abort; the
  `.min_stack` ctest runs of ADR-031 pass.
- G3 Exponential shapes: the 592-byte alias doubling and a 64 KiB `let`
  doubling each finish declare in under 1 s and 100 MB peak RSS, compiled or
  refused with the budget or boundary diagnostic.
- G4 Budget: a declaration over `TypeLimits.max_nodes` gets a diagnostic; a
  test prints the largest arena across the suites and asserts the default is
  at least 10x above it.
- G5 Stored text: 100,000-deep journal, artifact, cache and value text round
  trips; `KLISP_ABI_VERSION` is bumped and `docs/guide/upgrading.md` names
  the change.
- G6 No regression: `scripts/gates.sh` (fmt, clippy, tests with all and zero
  features, klisp-spec) and the klisp-capi ctest pass; declare benchmarks in
  `benches/` regress by at most 10%.
- G7 Fuzz: the nightly deep-shape fuzz target runs 300 s without a crash.
- G8 Target: after phase 3 the gate finds zero cycles, the computed
  `KLISP_MIN_STACK_BYTES` passes G2 at exactly that size, and a declaration
  charged to a small host `Budget` is refused.

## Open questions

- Phase 3 computes the constant from `-Z emit-stack-sizes` in the nightly
  shell: do nightly frame sizes match stable builds closely enough to
  publish, or does the constant stay designed and measured?
- The phase 1 budget of 256 KiB with a 64 KiB red zone is a design choice:
  does it hold for the deepest frames between two recursion points in an
  unoptimized ASan build, or must the red zone grow?
