---
id: ADR-032
title: Stack-safe klisp with arena compiler structures, interned types and classified call-graph cycles
status: implementing
date: 2026-12-08
status_date: 2026-12-08
summary: Move compiler trees to arenas, intern types, walk public trees on one engine, classify the remaining cycles
depends_on: [ADR-003, ADR-014, ADR-018, ADR-022, ADR-031]
supersedes: []
superseded_by: []
---

# ADR-032: Stack-safe klisp with arena compiler structures, interned types and classified call-graph cycles

## Context

As of 5325d74, before this ADR's tasks, klisp stores everything the input shapes as owned trees: `Type` holds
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

Pass condition: every input within the byte, type-size, fuel and call-depth
limits either completes, or is refused with a diagnostic or a call error,
within resource bounds the host controls: no klisp entry point overflows a
host thread of `KLISP_MIN_STACK_BYTES`, and no declaration exceeds its node
budget's memory and time. G2 (deep inputs at exactly that stack), G3
(exponential shapes) and G7 (fuzz) check it at run time. The call-graph gate
keeps it from regressing: every remaining cycle belongs to a class with a
proven bound, and every other cycle fails the build. Type inference with
`let` polymorphism stays exponential in the worst case even with sharing,
so the node budget, not interning alone, bounds it. This meets the Demand
because both crash classes come from input-driven recursion over owned
trees and from unshared types, and both are removed at their source.

## Decision

The root cause is an abstraction: klisp represents everything as owned
recursive Rust trees, so drop, clone, equality, hashing and formatting are
recursive without anyone writing a recursive function. The decision changes
the representation of everything internal and keeps it only where hosts
depend on it.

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
3. **Arena-based compiler structures.** The internal compile-time trees
   (`Expr`, `Pat`, `Hint`, `SigType`) become per-compilation post-order
   arrays with index children and scope enter and exit events. Lowering
   writes them from `Syntax` iteratively, alias and hint resolution run on
   the type arena with memoized aliases, and inference and bytecode
   generation walk the arrays without recursion. Macro expansion, include
   chains, module loading and artifact load run on explicit work lists.
   Arenas are freed whole, so no compiler-generated drop of an internal
   structure recurses.
4. **Public trees on one traversal engine.** `Value`, `Syntax` and
   `BoundaryType` stay trees, because hosts build and match them. An internal
   engine (`src/traverse.rs`) walks them on a heap stack with enter and exit
   events. Their `Drop` hands uniquely owned children to a per-thread drain
   on that engine, with a frame-local walk when the drain is gone at thread
   exit; `Clone`, equality, `Display`, `Debug`, EDN encode and decode and
   size accounting run on it too (none of these types implements `Ord` or
   `Hash`). The reader and every walk
   reachable from `call`, `step*` or the value API are iterative: runtime
   pattern matching and value sizing (`src/eval.rs`), argument checks
   (`src/signature.rs`) and io checks (`src/io.rs`). The public `CommandType`
   (`src/io.rs:21`, children in `Box` and `Vec`) is the same kind of tree and
   gets the same treatment, and `klisp-capi`'s internal `TypeNode`
   (`klisp-capi/src/type_node.rs:17`), which cannot reach the core's private
   engine, frees and renders on its own work list. `Value` implementing
   `Drop` forbids moving payloads out by pattern, so `into_list`,
   `into_record`, `into_map` and `into_set` give hosts a by-value path.
5. **Stored text drops its nesting check.** Journal, artifact, IO cache and
   value text keep byte limits only; `max_nesting` stays a source-text rule.
   ADR-011's flat pipe encoding no longer leans on the 100-level read cap.
   Stored text is read by klisp's own iterative reader for the EDN subset
   klisp writes, not by `clojure-reader`: on a parse error that crate frees
   an already-parsed deep child recursively inside its own code, and it
   closes each map or set by scanning its whole context stack, so deep
   stored text would overflow the stack or take quadratic time. Source code
   keeps `clojure-reader` under its 100-level `max_nesting` limit.
   `ValueTextError::TooDeep` and the C `max_nesting` parameter of
   `klisp_value_from_edn_with` go, in the same 0.x minor release, with an
   upgrading entry and a `KLISP_ABI_VERSION` bump, which comes with the
  0.10.0 crate bump because the ABI version tracks the 0.x minor. Decoded values may now be
   deeper than a host's own walker expects, so the upgrading entry and the
   C guide tell hosts to walk decoded values iteratively.
6. **Call-graph gate with classified cycles.** A script in `scripts/gates.sh`
   and CI builds the call graph of `klisp` (all features but `pipe`, and
   none) and `klisp-capi` from LLVM IR after monomorphization, with an edge
   for every call and every handed-out function address. Safe Rust cannot
   free a buffer of a recursive type without its generated drop code naming
   itself, so a cycle is allowed only in a named class with a proven bound:
   **drop-glue**, the generated drop of a public tree whose `Drop` empties
   uniquely owned children onto the engine (`Value`, `Syntax`,
   `BoundaryType`, `CommandType`); and **std-log**, std sort and `imbl` B-tree recursion,
   whose depth is logarithmic in the input. Each class names the deep test
   that proves its bound. The gate fails on any unclassified cycle, on a new
   member joining a classified cycle, on new indirect-call sites and on new
   address-taken functions.
7. **A designed stack constant.** With no unbounded recursion left, the
   stack a call needs is the longest call chain plus the classified bounds.
   `KLISP_MIN_STACK_BYTES` covers release builds, which hosts ship: it is the
   peak measured across the deep-input shapes in a release build, found by
   bisecting thread stack sizes as ADR-031 T15 did, doubled, and published
   only if the full suite and G2 pass at exactly that size. Debug and ASan
   builds need larger stacks (ASan frames run about 7x larger); their
   multipliers are measured the same way and published beside the constant
   in `klisp.h` and the guides, and G2 runs them at the constant times their
   multiplier. The change that ships it amends ADR-031 Decision 4 and the
   constant's doc comment, so ADR-031 never describes behaviour that is not
   built.

### Rejected alternatives

- A stack helper that hops to a scoped thread with a fresh stack, as
  scaffolding until the passes are flat: compile-side crashes would be fixed
  about 3 weeks sooner, but it is built then deleted, C loaders run off the
  calling thread meanwhile, and ADR-031 Decision 8 is amended then reverted.
  The user chose no helper on 2026-12-08.
- Iterative `Drop` on `Expr`, `Pat`, `Hint` and `SigType` as trees: work
  thrown away once they become arrays.
- An acyclic call graph (zero cycles): unreachable in safe Rust for public
  recursive types, whose generated drop code always names itself.
- Deferred frees to reach zero cycles: frees happen late and whatever is
  queued at thread exit leaks.
- `Drop` on wrapper types instead of on `Value`: breaks every `Option`,
  `Tuple`, `Record` and `Map` pattern and constructor (217 sites in this
  repository, 35 outside core) and the static cycle stays.
- A runtime heap with handles and garbage collection for `Value`: breaks
  every host and takes months.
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
- Allowlisting recursion as bounded by an input limit such as
  `max_nesting`: such a bound stops being true unnoticed. The cycle classes
  above are bounded by construction and each has its own deep test.
- Keeping nesting checks on stored text: deep but valid types and values
  could not be saved to artifacts or resumed from journals.
- Reading stored text with `clojure-reader` under a raised, measured cap:
  the same objection, and the quadratic map case stays bounded only by the
  cap.
- Fixing `clojure-reader` upstream or vendoring a patched copy: the
  timeline depends on upstream, and a fork in core must be maintained.
- A long-lived interner per `Dialect`: locking and memory that grows over the
  host's lifetime.
- Superseding ADR-031: docmeta supersedes whole documents, and its C ABI
  decisions still stand.
- Frame sizes from stable object code, or from nightly
  `-Z emit-stack-sizes`: a per-architecture analyzer that breaks across LLVM
  versions, or a nightly dependency, for a constant that measurement already
  sets with a margin.
- One constant valid for every build, set by the ASan peak: release hosts
  would reserve several times what they need, likely above the 512 KiB
  macOS secondary-thread default.
- Separate constants per build: more API, and a C host would have to know
  how its `libklisp` was built to pick one.

## Consequences

- About 5 to 6 weeks from 2026-12-08. Value and runtime crashes are fixed
  first (about 1 to 1.5 weeks); the compile-side crashes (let and alias
  chains) remain until lowering, inference, bytecode, macros and includes
  run on the arenas. The type checker (4,600 lines) changes in nearly every
  match.
- Breaking 0.x changes: `Value` implements `Drop` (payloads leave by
  reference or through `into_*`), and stored-text decoders lose
  `max_nesting` and `TooDeep`; C hosts recompile against the new ABI
  version.
- Drop-glue cycles of `Value`, `Syntax`, `BoundaryType` and `CommandType` stay in the call
  graph permanently; their safety rests on their deep tests, with G7 fuzzing
  as the backstop. The gate keeps their membership from growing.
- Everything runs on the calling thread; the include loader keeps ADR-031
  Decision 8's calling-thread rule.
- `pipe` and `klisp-lazyflow` stay outside the gate until a later step.
- ADR-031 resumes after the value tasks (T4, T5, T6, T9, T10) with its
  measured-floor wording and publishes the designed constant after T19.
- Hash-consing must keep distinct row variables of open records (ADR-018)
  distinct; they are ids, not structure.
- `Value` equality no longer skips map entries in leaves or nodes that two
  maps share below a different root (imbl exposes only root sharing), so
  `=` on a large map and an updated copy of it costs O(n), not O(changed),
  and a host-made NaN, function or pipe in such an entry now compares
  unequal. klisp programs cannot observe the result change.
- Arena bytes are bounded by `max_nodes`; charging them to the host `Budget`
  is a separate, lower-priority task.

## Measurement plan

- G1 Gate: `scripts/gates.sh` runs the call-graph check, which exits 0 on
  `main` with every cycle classified, and exits 1 when a fixture adds a
  recursive function or a new member to a classified cycle.
- G2 Deep inputs: a test suite declares, calls, encodes, decodes and drops
  each Demand shape at 100,000 levels (let, alias and include chains, nested
  values, patterns, journal, artifact, cache and value text) on a thread of
  exactly `KLISP_MIN_STACK_BYTES` in release, and of exactly that times the
  published multiplier in debug and ASan, with no abort;
  the `.min_stack` ctest runs of ADR-031 pass.
- G3 Exponential shapes: the 592-byte alias doubling and a 64 KiB `let`
  doubling each finish declare in under 1 s and 100 MB peak RSS, compiled or
  refused with the budget or boundary diagnostic.
- G4 Budget: a declaration over `TypeLimits.max_nodes` gets a diagnostic; a
  public signature, a module export and an artifact signature whose tree
  expansion exceeds it (a doubling alias chain) are each refused within 1 s
  and 100 MB peak RSS; a test prints the largest arena across the suites and
  asserts the default is at least 10x above it.
- G5 Stored text: 100,000-deep journal, artifact, cache and value text round
  trips; `KLISP_ABI_VERSION` is bumped and `docs/guide/upgrading.md` names
  the change.
- G6 No regression: `scripts/gates.sh` (fmt, clippy, tests with all and zero
  features, klisp-spec) and the klisp-capi ctest pass; the declare cases in
  `benches/function_cost.rs` (extended with type-heavy declarations), and the
  `step_replay` bench, regress by at most 10% against the criterion baseline
  `adr032-before`, saved on `main` after T1 and before T3 with
  `cargo bench --bench function_cost --features macros,modules` and
  `cargo bench --bench step_replay --features io` (compare with the same
  features: `io` alone makes the call/ cases 25 to 37% slower).
- G7 Fuzz: the nightly deep-shape fuzz target runs 300 s without a crash.
- G8 Budget charge: a declaration charged to a small host `Budget` is
  refused.

## Tasks

- [x] T1 Extend the declare cases in benches/function_cost.rs with type-heavy declarations (alias chains, records, modules) for the G6 baseline
- [x] T2 Add the call-graph gate in ratchet mode: scripts/callgraph-gate.sh with a committed baseline of today's cycles, wired into scripts/gates.sh and CI, with a fixture self-test
- [x] T3 Add the traversal engine and make Value's drop iterative on it (after: T2)
- [x] T4 Move Value equality onto the engine (Value has no ordering or hashing) (after: T3)
- [x] T5 Move EDN encode and decode, heap_bytes, value sizing and Value's Display and Debug onto the engine (after: T4)
- [x] T6 Read stored text (journal, artifact, IO cache, value text) with klisp's own iterative reader for the EDN subset klisp writes, checked against clojure-reader on every text klisp writes, drop its nesting check, remove TooDeep and the C max_nesting parameter, bump KLISP_ABI_VERSION, update docs/guide/upgrading.md and the C guide to tell hosts to walk decoded values iteratively (after: T5)
- [x] T7 Classify every baseline cycle as drop-glue, std-log or to-remove, name each class's deep test, and make the gate print classes and fail on unclassified cycles outside the to-remove list (after: T3)
- [x] T8 Give Syntax an iterative Drop, Clone, Eq and Display on the engine and make the reader iterative (after: T3)
- [x] T9 Make the runtime walks in eval.rs iterative: match_rule, value_bytes, value_has_effectful_func (after: T3)
- [x] T10 Make the boundary walks in signature.rs and the io.rs checks iterative, with Drop, Clone, Eq, Display and Debug of BoundaryType and CommandType on the engine, and klisp-capi TypeNode's drop and Display on a work list (after: T3)
- [x] T11 Spike: port one inference path onto a TypeArena over a flat-IR prototype and report arena size, copy-out cost and speed against the ADR's claims (after: T3)
- [x] T12 Add TypeArena with hash-consed TypeId and port types.rs (unify, resolve, substitute, occurs, free_vars) and type rendering onto it (after: T1, T11)
- [x] T13 Lower Syntax iteratively into per-compilation post-order arrays for Expr, Pat, Hint and SigType, with alias and hint resolution on the type arena and memoized aliases (after: T8, T12)
- [x] T14 Run type inference over the arrays on TypeId, copy types out at the declare boundary and free the arenas on return (after: T13)
- [x] T15 Add TypeLimits max_nodes, Dialect::with_type_limits, klisp_dialect_builder_set_type_limits, the size-counted copy-out refusal for public signatures, module exports and artifact signatures, and the diagnostic cutoff, and reword PRD-001 R12 (after: T14)
- [x] T16 Generate bytecode from the arrays without recursion (after: T14)
- [x] T17 Make macro expansion iterative on explicit work lists (after: T8)
- [x] T18 Make include chains, module loading and artifact load iterative (after: T6, T14)
- [x] T19 Measure the release peak stack across the deep-input shapes by bisection, publish KLISP_MIN_STACK_BYTES at twice that peak with measured debug and ASan multipliers, and amend ADR-031 Decision 4 and the constant's doc (after: T9, T10, T16, T17, T18)
- [x] T20 Add the deep-input suite at exactly KLISP_MIN_STACK_BYTES (times the published multiplier in debug and ASan) to the Rust tests and the C++ ctest min_stack runs (after: T6, T19)
- [ ] T21 Add the deep-shape generator to the nightly fuzz job (after: T20)
- [x] T22 Empty the to-remove class: the gate passes with every cycle drop-glue or std-log (after: T5, T7, T16, T17, T18)
- [x] T24 Write nested pipe heads once in pipe_node_table so IO-cache text is linear in pipe nesting (after: T6)
- [ ] T23 Charge arena bytes to the host Budget on the caller's thread (after: T14)
- [ ] G1 Run the call-graph gate: exit 0 on main with every cycle classified, exit 1 when a fixture adds a recursive function or a new member to a classified cycle (after: T22)
- [ ] G2 Run the deep-input suite at 100,000 levels on a thread of exactly KLISP_MIN_STACK_BYTES in release, and that times the published multiplier in debug and ASan, with no abort, and the ADR-031 min_stack ctest runs (after: T20)
- [ ] G3 Declare the 592-byte alias doubling and a 64 KiB let doubling in under 1 s and 100 MB peak RSS (after: T15)
- [ ] G4 Check that a declaration over TypeLimits.max_nodes gets a diagnostic, a public signature, module export and artifact signature over it by expansion are refused within 1 s and 100 MB, and the default is at least 10x the largest arena across the suites (after: T15)
- [ ] G5 Round-trip 100,000-deep journal, artifact, cache and value text; check the KLISP_ABI_VERSION bump and the upgrading entry (after: T6)
- [ ] G6 Run scripts/gates.sh and the klisp-capi ctest, and check the declare, function_cost and step_replay benches regress by at most 10% (after: T21)
- [ ] G7 Run the nightly deep-shape fuzz target for 300 s without a crash (after: T21)
- [ ] G8 Check that a declaration charged to a small host Budget is refused (after: T23)
- [ ] I1 Set ADR-032 implemented once every item is ticked and the last /adr-review passed (after: G1, G2, G3, G4, G5, G6, G7, G8)
