# Audit: architecture, design and performance (2026-12-07)

Scope: the core `klisp` crate at commit 69bb30d (`src/`). Not reviewed in
depth: `src/io.rs` replay, `src/module.rs`, `klisp-lazyflow`, `klisp-capi`.

Method: read-only code reading of the compile pipeline (`lib.rs`,
`macros.rs`, `typer.rs`, `types.rs`, `bytecode.rs`, `artifact.rs`) and the
runtime (`eval.rs`, `value.rs`, `budget.rs`).

Status of the evidence: every finding below is grounded in the cited code.
Task A1 measured the type sizes and the benchmark baseline recorded under
"Baseline" at the end; every performance task is judged against it.

## Summary

The cheapest large wins are in the VM hot loop (fuel polling, per-call
allocation) and in compile-time caching (preludes re-parsed on every
declaration). The deeper wins (record shapes, interned variant tags, a
compact `Op`) are blocked by `Value` exposing its internal representation
in the public API, which ADR-031 (C ABI and C++ wrapper) is about to build
a second public surface on.

## Findings: performance

### P1. Fuel accounting divides twice per instruction

`Machine::spend` (`src/eval.rs:517`) runs before every op and computes
`self.used / CANCEL_POLL_STEPS` before and after the add.
`CANCEL_POLL_STEPS` is `10_000` (`src/budget.rs:28`), not a power of two, so
this is two 64-bit integer divisions per instruction.

Fix: keep a `next_poll` threshold in `Machine`; poll cancellation when
`used >= next_poll`, then advance it. One compare per op, same observable
polling cadence.

Refuted by A3: the threshold version measured within noise of the
baseline (loop dispatch +2%, non-tail calls -1%). Division by a
compile-time constant is already strength-reduced to a multiply and shift,
so the premise of two real divisions per op was wrong. Not changed.

### P2. Every non-tail closure call heap-allocates its locals

Non-tail calls build the frame with a fresh `Vec::new()` for locals
(`src/eval.rs:1863`, `src/eval.rs:1152`, `make_frame` at
`src/eval.rs:600`). `release_frame_owned` (`src/eval.rs:747`) keeps a
single spare buffer, and only when its capacity is at most
`MAX_SCRATCH_CAP` (64), so recursion allocates and frees one `Vec` per
level. Each call also copies the closure's captures into the new locals
(`src/eval.rs:637`).

Fix: one contiguous locals stack owned by the machine, with a per-frame
base offset, the same way the operand stack already uses `stack_base`.
Captures can be read through the closure's `Arc` instead of copied.

Interaction: IO suspension snapshots `Vec<CallFrame>` (`VmStep::Suspend`,
`IoCache`), so frames must still be extractable as owned data at a
suspension point. The artifact text format of cached frames must not
change, or the cache format version must be bumped.

### P3. `Op` is a fat enum

`Op` (`src/bytecode.rs:33`) carries an inline `Value` (`LoadConst`), a full
`PatRule` tree (`TryMatch`), two `Vec`s (`MakeClosure`) and
`Vec<Arc<str>>` (`MakeRecord`, `SetFields`). Measured: `size_of::<Op>()`
is 64 bytes (`PatRule` alone is 56), so every instruction occupies a full
cache line. `Value` is 32 bytes and `CallFrame` 128.

Fix: move payloads into per-chunk side tables (constants, patterns,
closure descriptors, field lists) and keep `Op` at 8 to 16 bytes.

Related: calling a top-level function emits `LoadGlobal` (builds a
`Value::Func` with `empty_captures()`, one `Arc` bump, `src/eval.rs:1506`)
and `Call`, which clones the captures `Arc` again (`src/eval.rs:1845`). A
`CallGlobal(gid, argc)` op skips both. A new opcode changes the artifact
format (ADR-006, bytecode VM and serialization), so it needs a version
bump.

### P4. Records and variants are string-keyed at run time

- `GetField` is a `BTreeMap<Arc<str>, Value>` lookup with string
  comparison (`src/eval.rs:1614`).
- `MakeRecord` allocates B-tree nodes and bumps one `Arc<str>` refcount per
  field per record (`src/eval.rs:1586`).
- A variant `match` compiles to one `TryMatch` per arm, and each compares
  the enum name and tag strings (`match_rule`, `src/eval.rs:1943`), so
  dispatch is linear in arms with string compares.
- A nullary variant allocates a fresh `Arc<VariantVal>` every time
  (`src/eval.rs:1597`).

The typer already knows record shapes and enum definitions. Candidate
design: records as a shared sorted shape (`Arc<[Arc<str>]>`) plus
`Arc<[Value]>`; variants as interned `(enum id, tag index)` with a `Switch`
op over the tag; nullary variants as constants. Open records (row
polymorphism, ADR-018) still need a run-time lookup, but a binary search
over a shared shape with a pointer-equality fast path is cheaper than
B-tree node chasing.

Blocked by D1: `Value::Record` and `Value::Variant` are public.

### P5. Compile path repeats work

- Prelude macros are re-parsed and re-compiled on every declaration:
  `expand_reserving` calls `compile_preludes` (`src/macros.rs:189`) with no
  cache. With `with_standard_prelude` this is about 170 lines of prelude
  per `declare`.
- `generalize_let` (`src/typer.rs`, `fn generalize_let`) calls
  `env_free_vars`, which resolves and scans every scheme in scope, every
  recur target and every pending partial constraint. That is quadratic in
  the length of a `let` chain. Level-based generalization makes it linear.
  Corrected by B4: for monomorphic bindings the quadratic term comes from
  linear scope lookups in three phases, not from generalization.
- `chunks_digest` (`src/artifact.rs:316`) serializes all bytecode to text
  to hash it, on every compile with `io`. Caution: the digest is persisted
  in `IoCache` snapshots, so changing the hash input invalidates every
  stored cache. Only change it together with a cache format bump.
- `compile_core_with` always builds the expanded source text with
  `format_syntax` (`src/lib.rs:515`), even for hosts that never ask for an
  artifact.

## Findings: architecture and design

### D1. `Value` exposes its representation

`pub enum Value` (`src/value.rs:1126`) has public variants
`Record(Arc<BTreeMap<Arc<str>, Value>>)`, `Map(imbl::OrdMap<Key, Value>)`,
`Set(imbl::OrdSet<Key>)` and `Tuple(Arc<Vec<Value>>)`, and is not
`#[non_exhaustive]`. Consequences:

- P4 is a semver-breaking change.
- An `imbl` major upgrade is a `klisp` breaking change.
- ADR-031 (C ABI, currently implementing) builds accessors over this
  surface; every representation baked in there doubles the migration cost.

Recommendation: decide before ADR-031 ships whether `Value` becomes
opaque behind constructors and accessors (several already exist:
`Value::record`, `Value::map`, `Value::variant`), or at least
`#[non_exhaustive]` with representation-neutral accessors.

Corrected by C1: ADR-031 already gives C hosts opaque refcounted
`klisp_value*` handles, and its ABI may break in any 0.x minor, so a Rust
`Value` representation change would touch `klisp-capi` internals, not
the C surface. The urgency above was overstated; the question remains
for the Rust API before 1.0.

### D2. The VM step function is one large state machine

`step_one_frame` (`src/eval.rs:1280`) is about 660 lines, and `push_call`
(`src/eval.rs:864`) repeats the tail-call frame-pop sequence: there are 14
`if is_tail {` sites in `eval.rs`. A `can_await` flag is threaded through
every call path, there are two drivers (`exec_frames` and
`exec_frames_step`), and `eval.rs` has 49 `cfg(feature = "io")` sites.

Seams:

- A `pop_tail_frame` helper for the repeated sequence (well past the third
  case).
- The builtin continuation frames (`MapLoop`, `FilterLoop`, `FoldLoop`,
  `UpdateMap`, `UpdateRecord`) separated from the bytecode interpreter.

### D3. Every new opcode is a three-file edit

`artifact.rs` is 4,406 lines, a hand-written text codec with 175 `Op::`
references that mirror `bytecode.rs` (95) and `eval.rs` (110). A single op
description table that generates the encoder, decoder and mnemonics would
keep the three from drifting and shrink the codec.

### D4. The typer copies nominal enum definitions into every type

`Type::Enum(Arc<str>, BTreeMap<Arc<str>, Option<Type>>)`
(`src/types.rs:173`) carries the full variant map in every occurrence, and
`Infer::resolve` (`src/types.rs:680`) deep-clones it. Nominal enums should
be an id into a type-definition table. Separately, `typer.rs` (4,628 lines)
splits along inference core, effects, exhaustiveness and partial
application.

### D5. Wiring inconsistencies

- `expand_reserving` parses preludes under `SourceLimits::default()`
  (`src/macros.rs:189`), while `prelude_macro_names` honors the dialect's
  limits (`src/macros.rs:175`). A dialect with tighter source limits gets
  them ignored for its preludes at declaration time. Resolved by A2: the
  tested contract of `prelude_macro_names` (`src/names_tests.rs`, strict
  limits reject an oversized prelude) was taken as the intended one, and
  declarations now apply the same limits to preludes.
- Each compile clones the dialect's `commands` and `pipe_sources` vectors
  into the `Program` (`src/lib.rs:532`, `src/module.rs:1012`).
  `Arc<[CommandSig]>` would share them.

## Actionable tasks

Each task is one bounded change. "ADR" marks work whose decision crosses
the artifact format or the public API and needs an ADR first.

### Phase A: baseline and quick wins

- [x] A1. Record a baseline: extend `benches/function_cost.rs` with VM
  hot loops and compile workloads, measure `size_of` for `Op`, `Value` and
  `CallFrame`, and record both under "Baseline". A size-bound test belongs
  with B3, the change that lowers the bound.
- [x] A2. Fix D5 limits: reproduce with a failing test (dialect with tight
  `SourceLimits` and an oversized prelude declares successfully), then pass
  the dialect's limits into `expand_reserving`.
- [x] A3. Replace the per-op division in `Machine::spend` with a `next_poll`
  threshold (P1); cancellation tests stay green; compare with A1. Dropped:
  measured no gain (see P1).
- [x] A4. Cache compiled prelude macros per `Dialect` (P5, first bullet),
  invalidated when a prelude is added; compare compile time with A1.
  Result: `compile/standard_prelude_adult` 34.4 us -> 2.52 us (-92.7%).
- [x] A5. Share `commands` and `pipe_sources` as `Arc<[CommandSig]>` (D5).
  Done as `Arc<Vec<CommandSig>>` so the builders can still push. Result,
  probe declaring `(fn [^int x] (+ x 1))` under a dialect with 50 commands:
  7.52 us -> 5.01 us per declaration (no commands: 2.9 us). The remaining
  cost is per-command setup in the typer and bytecode compiler.

### Phase B: structural changes inside the crate

- [x] B1. Extract `pop_tail_frame` from the 14 tail-call sites in
  `eval.rs` (D2), as a behavior-preserving commit. Done as two helpers:
  `drop_top_frame` (11 pop-and-release sites) and `recycle_top_frame` (4
  sites that also recycle the locals buffer). The surrounding "pop, reset
  depth, return if empty" shape differs in return type per site and was
  left as is.
- [x] B2. Replace per-frame `locals` vectors with one contiguous locals
  stack (P2), keeping `IoCache` snapshot text unchanged; compare with A1.
  Reduced scope after profiling (see "Profile"): non-tail calls now take
  the machine's spare locals buffer instead of allocating, fib -4.7%. A
  buffer pool reached fib -8% but cost every top-level call one pool
  allocation (tiny calls +7 to 13%) and was dropped. The contiguous stack
  is not justified: allocation is about 7% of a call-heavy profile.
- [ ] B3. Move `Op` payloads into per-chunk side tables (P3) without
  changing the artifact text; compare with A1. Deferred: every benchmark
  chunk fits in L1 (fib is about 11 ops, 700 bytes), so op size cannot
  show in them, and the profile cannot attribute time inside
  `step_one_frame`. Precondition: a benchmark over a script larger than
  L1 (a few thousand ops) or a line-level profile showing cache misses
  on `Op` loads. Touches about 380 `Op::` references across `bytecode.rs`,
  `eval.rs` and `artifact.rs`.
- [ ] B4. Level-based let-generalization in the typer (P5, second
  bullet), with a test that compiles a long `let` chain under a time
  bound. Re-diagnosed and deferred. Measured compile time of an `int`
  `let` chain: 400 lets 0.85 ms, 800 2.10 ms, 1600 5.98 ms, 3200 23.2 ms
  (55 KB; the default 64 KiB source limit allows about 3,700, so about
  30 ms worst case). The profile shows the cost is not generalization
  (`int` bindings return before `env_free_vars`) but linear scope
  lookups that miss for every builtin reference: `lower::is_bound_for`,
  `bytecode::Compiler::lookup_local` (via `resolve_direct_builtin`) and
  the typer's `vars` scan, plus the `memcmp` they drive. The fix is one
  shared scope table (entries plus a name index, with mark and truncate)
  replacing the three `Vec` scope stacks; it only changes the worst
  case, since realistic declarations stay near 1 us per binding.
- [ ] B5. Make nominal enums an id into a type-definition table in the
  typer (D4). Deferred: neither compile profile (20-line function, long
  `let` chain) shows enum cost, and the change touches 44 `Type::Enum`
  sites across 7 files. Precondition: a profile of a declaration using a
  large `defdata` showing `resolve` or enum cloning.

### Phase C: decisions that need an ADR

- [ ] C1. ADR: `Value` encapsulation (D1), decided before ADR-031 freezes
  its value accessors. Deferred to before 1.0: ADR-031 values are opaque
  C handles (see D1), klisp is 0.9 so a breaking change is allowed in a
  minor, and its main motivation, C2, has a small payoff. Making `Value`
  opaque or `#[non_exhaustive]` breaks hosts, so it stays the owner's
  call.
- [ ] C2. ADR: record shapes, interned variant tags, `Switch` and constant
  nullary variants (P4); depends on C1. Deferred: a record field read
  costs at most about 11 ns over a plain loop iteration
  (`record_reads` 55 ns against `loop_sum` 44 ns per iteration). A local
  `Arc::ptr_eq` fast path on variant tag comparison needs no ADR and is
  the cheaper first step if variant-heavy matching shows up in a profile.
- [ ] C3. ADR: `CallGlobal` and any other new opcodes, with the artifact
  version bump (P3). Deferred with B3: the `LoadGlobal` closure build and
  `Arc` bumps do not appear separately in the fib profile, and a new
  opcode forces an artifact version bump.
- [ ] C4. ADR: a generated op table for the artifact codec (D3), and a
  digest computed without text serialization together with a cache format
  bump (P5, third bullet). Deferred: no recorded drift between the codec
  and the VM, and the digest change would invalidate every stored
  `IoCache`. Revisit when the next opcode lands (C3 or B3).

### Outcome

Done: A1 baseline, A2 prelude limits, A4 prelude cache (declare under the
standard prelude 34.4 us -> 2.5 us), A5 shared command signatures (50
commands: 7.5 us -> 5.0 us), B1 frame helpers, B2 reduced to spare-buffer
reuse (fib -4.7%). Refuted by measurement: A3. Deferred with a recorded
precondition: B3, B4 (re-diagnosed), B5, C1 to C4.

## Baseline

Measured at commit c66818e on an Apple M4 Max, Rust 1.100 from the flake
dev shell, with
`KLISP_RUN_BENCH=1 cargo bench --bench function_cost --features macros`.
Criterion median of three estimates.

| Benchmark | Median | Per unit |
| --- | --- | --- |
| `call/fn_tier_int_to_text` | 79.8 ns | |
| `call/pred_adult_int_to_bool` | 55.7 ns | |
| `call/fn_bmi_float_arithmetic` | 93.6 ns | |
| `compile/parse_and_typecheck_20_lines` | 29.3 us | |
| `compile/parse_and_typecheck_tier` | 4.55 us | |
| `compile/let_chain_100` | 127.7 us | 1.28 us per `let` |
| `compile/let_chain_400` | 708.8 us | 1.77 us per `let` |
| `compile/standard_prelude_adult` | 34.4 us | |
| `vm/fib_20_non_tail_calls` | 2.044 ms | 93 ns per call (21,891 calls) |
| `vm/loop_sum_10k_dispatch` | 443.7 us | 44 ns per iteration |
| `vm/closure_calls_10k` | 992.9 us | 99 ns per iteration |
| `vm/record_reads_10k` | 548.1 us | 55 ns per iteration |

Type sizes (`size_of`, identical with default and all features): `Op` 64,
`PatRule` 56, `Value` 32, `CallFrame` 128 bytes.

Readings:

- A `let` chain four times longer costs 5.6 times as much: superlinear,
  but far from the quadratic worst case at realistic sizes. This lowers
  the priority of B4.
- Declaring the one-line `adult` predicate under the standard prelude
  takes 34.4 us, against 4.55 us for the larger `tier` declaration with no
  prelude: about 30 us of every `declare` is prelude work. This confirms
  A4.
- A non-tail call costs about 93 ns, and a closure call inside a loop
  about 55 ns over the plain loop iteration. This confirms B2 as the
  largest VM target.

Benchmark noise: later runs in this session shared the machine with other
work (load average above 20), so differences under about 5% are not
reliable unless repeated.

## Profile

`/usr/bin/sample` over a release build (with debug info) running
`(fib 25)` 400 times, after B2's spare-buffer change, 3,306 samples:

| Self time | Samples | Share |
| --- | --- | --- |
| `Machine::step_one_frame` (dispatch loop body, inlined ops) | 1,779 | 54% |
| `Value` drop glue | 296 | 9% |
| `try_builtin_slice` and `checked` (arithmetic fast path) | 335 | 10% |
| malloc, free, `finish_grow` and `reserve` (locals buffers) | about 240 | 7% |
| `release_frame_owned`, `make_frame_reusing`, `CallFrame` push | about 310 | 9% |

Readings:

- The interpreter loop itself dominates. That points at P3 (64-byte
  `Op`, a cache line per instruction) and the per-call return to the
  outer `exec_frames` loop, not at frame allocation.
- `sample` gives no per-line attribution inside `step_one_frame`; a
  line-level profiler (Instruments needs full Xcode, not installed here)
  is the next step before B3.
