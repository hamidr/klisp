---
id: ADR-032
title: Stack-safe compilation with interned types, one traversal engine and an acyclic call graph
status: implementing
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
patterns hold `Box<Pat>` (`src/ast.rs:376`), `Syntax` holds `Box<Syntax>`
and `Vec<Syntax>` (`src/syntax.rs:417-423`), and `Value` holds `Arc`
children. It walks them by recursion: a name-based scan of the non-test
`src/*.rs` matches 118 functions that call their own name, about a dozen of
them other types' methods (`new`, `len`, `get`), so roughly 105 recurse
directly. That is before mutual recursion and the `drop`, `clone` and `eq`
the compiler generates for recursive types. The recursion is not confined to
compilation: the VM's pattern matching and value sizing (`match_rule`,
`value_bytes` in `src/eval.rs`), argument checks (`matches_value` in
`src/signature.rs`) and io checks in `src/io.rs` recurse at call time. `Infer::resolve` rebuilds a whole
tree per call (`src/types.rs:680`) and nothing shares subtrees.

Every existing limit measures source text: 64 KiB of bytes and 100 levels of
bracket nesting (`src/syntax.rs:11,16`), macro expansion depth and node count
(`src/macros.rs:10,13`), and call depth 250 (`src/budget.rs:32`) for the VM,
whose call frames already live on the heap (`Vec<CallFrame>`, `src/eval.rs`). No limit or budget covers lowering or type
checking: `rg budget` finds nothing in `lower.rs`, `typer.rs`, `types.rs` or
`module.rs`. Value drop is already partly iterative: closure captures are
freed on a heap worklist (`src/value.rs:133`), and ADR-014 made pipes
stack-safe with trampolines. Of the compiler, only `Pos` and the reader's
types (`Syntax`, `SyntaxKind`, `FormInfo`, `SourceLimits` and the
`parse_form` family) are public (`src/lib.rs:58,82-85`); `ast`, `lower`,
`typer`, `types` and `bytecode` are private. The include loader is already
`Send + Sync` (`src/lib.rs:128`).

## Demand

Untrusted source within every default limit aborts the host process, and
small source exhausts its memory. Shapes, run 2026-12-08 against `main`
(core unchanged since 5325d74) through `declare_module` with the default
dialect:

| Source | Build, thread | Size | Result |
| --- | --- | --- | --- |
| `(let [a0 1 a1 [a0 0] ... a600 [a599 0]] a600)` | debug, 2 MiB | 8.2 KB | `has overflowed its stack`, exit 134 |
| `(deftype A0 (list A1)) ... (deftype A250 int)` | debug, 2 MiB | 6.6 KB | `has overflowed its stack`, exit 134 |
| `(let [a 1 a [a 0] ... ] a)`, 5000 bindings | release, 2 MiB | 40 KB | `has overflowed its stack` |
| `(deftype A1 [A0 A0]) ... (deftype A24 [A23 A23])` | release, 64 MiB | 592 B | declare 30 s, 16 GB peak RSS |
| `(let [a0 1 a1 [a0 a0] ... a26 [a25 a25]] 0)` | release, 64 MiB | 369 B | declare 658 ms, doubling per binding |

An optimized build only moves the overflow out. A stack overflow cannot be caught by `Result`,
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
   above the largest arena the test suites produce. Every copy-out from the
   arena (public `Signature`/`BoundaryType`, module exports, artifact
   signatures) first counts the tree nodes it would build, on the shared
   graph with memoized subtree sizes so the count never expands anything,
   and is refused with a diagnostic at its definition when the count
   exceeds `max_nodes`: a 25-node doubling chain must not become 16 million
   tree nodes on its way out. Diagnostics render shared subtrees with a
   size cutoff and never fail. PRD-001 R12 is reworded to name this budget.
3. **One traversal engine.** An internal engine walks trees on a heap stack
   with enter and exit events. `Value` (drop, equality, ordering, hashing,
   EDN encode and decode, size accounting) and the trees that stay trees
   (`Syntax`, `Expr`, `Pat`, `Hint`, `SigType`, `BoundaryType`) get
   hand-written iterative `Drop`, and `Clone`/`Eq` where they run outside a
   helper region, on that engine. Every walk reachable from `call`, `step*`
   or the value API is iterative on the engine in phase 1, since those paths
   run host callbacks and never hop: runtime pattern matching and value
   sizing (`src/eval.rs`), argument checks (`src/signature.rs`) and io
   checks (`src/io.rs`).
4. **Stack helper (phase 1 scaffolding).** Every public entry point records
   the address of a local; at each remaining recursion point a helper compares
   it with the current address (safe Rust, stack growing down) and, once the
   budget minus a red zone is used, continues the work on a scoped thread
   with an 8 MiB stack, which records its own entry. Hops nest at most
   `max_hops` deep per entry call; past it the work stops with a depth
   diagnostic instead of spawning, so a deep input costs a bounded number
   of threads and stack bytes, not as many as its depth asks for. The
   numbers start as a
   256 KiB budget and a 64 KiB red zone and are then set by measurement: the
   helper's reporting mode records the largest stack used between two
   consecutive checks across the G2 deep inputs in debug, release and ASan
   builds; the red zone is at least twice that gap, the budget stays at
   or under 512 KiB, the macOS secondary-thread default, and `max_hops`
   (starting at 64) is at least twice the deepest nesting G2 needs in ASan. Hops happen
   only where no host callback runs inside the moved work: declare,
   expansion, lowering, type checking, bytecode generation and artifact load.
   The loader may then run on a helper thread (it is already `Send + Sync`),
   which amends ADR-031 Decision 8 for phase 1; the C loader callback's doc
   in `klisp.h` says so, since C hosts with thread-bound runtimes must not
   assume the calling thread, and a ctest runs a C loader during a hop. The VM and value charging
   never hop. A panic on a helper thread is re-raised on the calling thread
   with `resume_unwind`, so `klisp-capi`'s panic guard and quiet hook see it
   where they expect it; a failed thread spawn is a diagnostic, never a
   panic. `KLISP_MIN_STACK_BYTES` becomes this designed budget. The change
   that ships this also amends ADR-031 Decisions 4 and 8 and the
   `KLISP_MIN_STACK_BYTES` doc comment, so ADR-031 never describes behaviour
   that is not built.
5. **Stored text drops its nesting check.** Journal, artifact, IO cache and
   value text keep byte limits only; `max_nesting` stays a source-text rule.
   `ValueTextError::TooDeep` and the C `max_nesting` parameter of
   `klisp_value_from_edn_with` go, in the same 0.x minor release, with an
   upgrading entry and a `KLISP_ABI_VERSION` bump. Decoded values may now be
   deeper than a host's own walker expects, so the upgrading entry and the
   C guide tell hosts to walk decoded values iteratively.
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
   call-graph path and nightly `-Z emit-stack-sizes` frame sizes plus a
   red-zone margin, and publishes it only if the full suite and G2 pass at
   exactly that size in stable debug, release and ASan builds (otherwise the
   designed value stays), charges arena bytes to the host `Budget`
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
- Amending ADR-031 now: it would describe unbuilt behaviour while paused.
- Superseding ADR-031: docmeta supersedes whole documents, and its C ABI
  decisions still stand.
- A designed and measured constant forever: tested, not derived, so a new
  deep frame chain is caught only if a test reaches it.
- Frame sizes from stable object code: a per-architecture analyzer that
  breaks across LLVM versions.
- Fixing 256 KiB and 64 KiB untested: an untested frame chain could outgrow
  the red zone, and ASan frames run about 7x larger (ADR-031 T15).
- A 1 MiB budget: above the 512 KiB macOS secondary-thread default, so hosts
  on default threads would break the contract.

## Consequences

- Phase 1 is about 2 to 3 weeks, phase 2 2 to 3 weeks, phase 3 3 to 4 days;
  the type checker (4,600 lines) changes in nearly every match.
- Phase 1 spawns threads on deep input only, and the loader may run off the
  calling thread until phase 3.
- Breaking 0.x change: stored-text decoders lose `max_nesting` and
  `TooDeep`; C hosts recompile against the new ABI version.
- `pipe` and `klisp-lazyflow` stay outside the gate until a later step.
- ADR-031 resumes after phase 1 and publishes the designed constant.
- Two test-only thread-local counters (`#[cfg(test)]`, `src/macros.rs:153`,
  `src/lower.rs:19`) undercount once work hops threads; the tests that read
  them must run below the hop threshold.
- Hops are fork-join scoped threads that borrow the caller's state, so the
  borrow checker rules out data races; no formal model is needed, and G2 and
  G7 can falsify stack safety.
- Hash-consing must keep distinct row variables of open records (ADR-018)
  distinct; they are ids, not structure.

## Measurement plan

- G1 Gate: `scripts/gates.sh` runs the call-graph check, which exits 0 on
  `main` and exits 1 when a test fixture adds a recursive function outside
  the helper.
- G2 Deep inputs: a test suite declares, calls, encodes, decodes and drops
  each Demand shape at 100,000 levels (let, alias and include chains, nested
  values, patterns, journal, artifact, cache and value text) on a thread of
  exactly `KLISP_MIN_STACK_BYTES`, in debug and release, with no abort; the
  `.min_stack` ctest runs of ADR-031 pass; an input deeper than `max_hops`
  allows gets the depth diagnostic, with no abort and no spawn past the cap.
- G3 Exponential shapes: the 592-byte alias doubling and a 64 KiB `let`
  doubling each finish declare in under 1 s and 100 MB peak RSS, compiled or
  refused with the budget or boundary diagnostic.
- G4 Budget: a declaration over `TypeLimits.max_nodes` gets a diagnostic; a
  public signature, a module export and an artifact signature whose tree
  expansion exceeds it (a doubling alias chain) are each refused within 1 s
  and 100 MB peak RSS; a test prints the largest arena across the suites and asserts the default is
  at least 10x above it.
- G5 Stored text: 100,000-deep journal, artifact, cache and value text round
  trips; `KLISP_ABI_VERSION` is bumped and `docs/guide/upgrading.md` names
  the change.
- G6 No regression: `scripts/gates.sh` (fmt, clippy, tests with all and zero
  features, klisp-spec) and the klisp-capi ctest pass; the declare cases in
  `benches/function_cost.rs` (extended with type-heavy declarations), and the
  `step_replay` bench, regress by at most 10% against a criterion baseline
  saved on `main` before the type port.
- G7 Fuzz: the nightly deep-shape fuzz target runs 300 s without a crash.
- G8 Target: after phase 3 the gate finds zero cycles, the computed
  `KLISP_MIN_STACK_BYTES` passes G2 at exactly that size, and a declaration
  charged to a small host `Budget` is refused.

## Tasks

- [x] T1 Extend the declare cases in benches/function_cost.rs with type-heavy declarations (alias chains, records, modules) for the G6 baseline
- [x] T2 Add the call-graph gate in ratchet mode: scripts/callgraph-gate.sh with a committed baseline of today's cycles, wired into scripts/gates.sh and CI, with a fixture self-test
- [ ] T3 Add the traversal engine and make Value's drop iterative on it (after: T2)
- [ ] T4 Move Value equality, ordering and hashing onto the engine (after: T3)
- [ ] T5 Move EDN encode and decode, heap_bytes and value sizing onto the engine (after: T4)
- [ ] T6 Drop the nesting check from stored text (journal, artifact, IO cache, value text), remove TooDeep and the C max_nesting parameter, bump KLISP_ABI_VERSION, update docs/guide/upgrading.md and the C guide to tell hosts to walk decoded values iteratively (after: T5)
- [ ] T7 Give Syntax an iterative Drop, Clone and Eq and make the reader walks iterative (after: T3)
- [ ] T8 Give Expr, Pat, Hint and SigType an iterative Drop (after: T3)
- [ ] T9 Make the runtime walks in eval.rs iterative: match_rule, value_bytes, value_has_effectful_func (after: T3)
- [ ] T10 Make the boundary walks in signature.rs and the io.rs checks iterative (after: T3)
- [ ] T11 Add TypeArena with hash-consed TypeId and port types.rs (unify, resolve, substitute, occurs, free_vars) onto it (after: T1, T3)
- [ ] T12 Port typer.rs to TypeId, copy types out at the declare boundary and free the arena on return (after: T11)
- [ ] T13 Port alias and hint resolution in lower.rs to the arena with memoized aliases (after: T12)
- [ ] T14 Add TypeLimits max_nodes, Dialect::with_type_limits, klisp_dialect_builder_set_type_limits, the size-counted copy-out refusal for public signatures, module exports and artifact signatures, and the diagnostic cutoff, and reword PRD-001 R12 (after: T13)
- [ ] T15 Add the stack helper (entry address, red-zone check, scoped-thread hop, panic re-raise, spawn-failure diagnostic, max_hops cap with its depth diagnostic, reporting mode) and wire it into the reader and macro expansion (after: T7, T8)
- [ ] T16 Wire the stack helper into lowering, the AST walks and the typer (after: T13, T15)
- [ ] T17 Wire the stack helper into bytecode generation, include chains (klisp.h loader doc on helper threads, ctest of a C loader during a hop) and artifact load, and shrink the gate baseline to cycles through the helper (after: T9, T10, T16)
- [ ] T18 Measure the gap between helper checks, set the budget, red zone and max_hops, publish the designed KLISP_MIN_STACK_BYTES, and amend ADR-031 Decisions 4 and 8 and the constant's doc (after: T17)
- [ ] T19 Add the deep-input suite at exactly KLISP_MIN_STACK_BYTES to the Rust tests and the C++ ctest min_stack runs, in debug, release and ASan (after: T6, T18)
- [ ] T20 Add the deep-shape generator to the nightly fuzz job (after: T19)
- [ ] T21 Flatten lowering, Expr, Pat and Hint into per-compilation post-order arrays and remove their helper calls (after: T20)
- [ ] T22 Run type inference over the flat IR and remove the typer's helper calls (after: T21)
- [ ] T23 Generate bytecode from the flat IR and remove its helper calls (after: T22)
- [ ] T24 Make macro expansion iterative and remove its helper calls (after: T20)
- [ ] T25 Delete the stack helper, flip the gate to zero cycles and revert the ADR-031 Decision 8 amendment (after: T23, T24)
- [ ] T26 Compute KLISP_MIN_STACK_BYTES from the call graph and nightly frame sizes, and publish it only if it passes at that size in stable builds (after: T25)
- [ ] T27 Charge arena bytes to the host Budget on the caller's thread (after: T25)
- [ ] G1 Run the call-graph gate: exit 0 on main, exit 1 when a fixture adds a recursive function outside the helper (after: T17)
- [ ] G2 Run the deep-input suite at 100,000 levels on a thread of exactly KLISP_MIN_STACK_BYTES in debug and release with no abort, an input past max_hops gets the depth diagnostic, and the ADR-031 min_stack ctest runs (after: T19)
- [ ] G3 Declare the 592-byte alias doubling and a 64 KiB let doubling in under 1 s and 100 MB peak RSS (after: T14)
- [ ] G4 Check that a declaration over TypeLimits.max_nodes gets a diagnostic, a public signature, module export and artifact signature over it by expansion are refused within 1 s and 100 MB, and the default is at least 10x the largest arena across the suites (after: T14)
- [ ] G5 Round-trip 100,000-deep journal, artifact, cache and value text; check the KLISP_ABI_VERSION bump and the upgrading entry (after: T6)
- [ ] G6 Run scripts/gates.sh and the klisp-capi ctest, and check the declare, function_cost and step_replay benches regress by at most 10% (after: T20)
- [ ] G7 Run the nightly deep-shape fuzz target for 300 s without a crash (after: T20)
- [ ] G8 After phase 3: the gate finds zero cycles, the computed KLISP_MIN_STACK_BYTES passes G2 at exactly that size, and a declaration charged to a small host Budget is refused (after: T26, T27)
- [ ] I1 Set ADR-032 implemented once every item is ticked and the last /adr-review passed (after: G1, G2, G3, G4, G5, G6, G7, G8)
