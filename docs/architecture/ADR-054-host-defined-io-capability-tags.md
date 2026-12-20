---
id: ADR-054
title: Host-defined IO capability tags in effect rows, contracts, and C ABI
status: implementing
date: 2026-12-20
status_date: 2026-12-20
summary: Add fail-closed host-defined IO capability tags across EffectRow, defsig, contracts, artifacts, and klisp-capi
depends_on: [ADR-022, ADR-032, ADR-038, ADR-039, ADR-045, ADR-053]
supersedes: []
superseded_by: []
---

# ADR-054: Host-defined IO capability tags in effect rows, contracts, and C ABI

## Context

`klisp` currently models host IO as a single boolean across `CommandSig`
(`src/io.rs:1005-1009`), internal `ArenaEffectRow` (`src/types.rs:522-528`),
public `Effects` (`src/signature.rs:2153-2159`), `IoPolicy`
(`src/contract.rs:48-56`), `defsig` effect rows (`src/lower.rs:689`), and
`klisp_signature_get_io` (`klisp-capi/src/signature.rs:152`).

`PRD-005-database-host-embedding` Phase 3 needs compile-time distinction
between different classes of IO (for example, database reads vs. writes for
PostgreSQL `STABLE` vs. `VOLATILE`, or read-only policy checks) without
hardcoding one host's taxonomy into `klisp`'s core type system.

## Demand

Hosts embedding `klisp` need to distinguish categories of IO commands at
compile time and enforce capability allowlists before execution:

- A database host (`pg_klisp`) must classify pure functions as `IMMUTABLE`,
  read-only IO functions (`db/read`) as `STABLE`, and mutating or unclassified
  IO functions (`db/write` or untagged `io`) as `VOLATILE`, and reject writes
  in read-only contexts at declare time.
- A workflow or plugin host may distinguish other axes (`net`, `clock`,
  `fs/read`, `audit`, `payment/charge`) and literal-specialized commands
  (`ADR-045`, e.g. `(db/query "SELECT ...")` vs. `(db/query "DELETE ...")`)
  need per-call-site capability classification on `CommandSig`.
- Today (`src/types.rs:522`, `src/signature.rs:2153`, `src/contract.rs:48`),
  every IO command produces the same boolean `io: true`, making both
  script-level `defsig` checks and host-level capability allowlists impossible.

## Objective

Extend `klisp`'s `io` effect with a fail-closed lattice of host-defined
capability tags (`io_untagged: bool` + `io_caps: BTreeSet<String>`) across
`CommandSig`, `ArenaEffectRow`, `Effects`, `defsig`, `SignatureContract`
(`IoPolicy::AllowedCapabilities`), artifact metadata/recompilation, and
`klisp-capi` (`KLISP_ABI_VERSION = 16`). Meeting this satisfies the Demand
while keeping `Effects.io`, `klisp_signature_get_io`, and `! #{io}` 100%
backward compatible and introducing zero runtime or VM changes.

## Decision

1. **Capability lattice (`io_untagged` + `io_caps`):**
   Every `io` effect row tracks two orthogonal fields:
   - `io_untagged: bool`: true when an untagged IO command, a pipe terminal
     (`pipe/collect`, `pipe/fold`, `pipe/for-each`, `pipe/first`, `pipe/count`
     at `src/typer.rs:5259-5295`), or an unrestricted `! #{io}` annotation is
     present.
   - `io_caps: BTreeSet<String>`: sorted set of host-defined capability labels
     (valid klisp symbol names, e.g. `db/read`, `db/write`, `net`).
   - Derived invariant: `has_io = io_untagged || !io_caps.is_empty()`.
   - Lattice join (union across branches, calls, and row-polymorphic `tail`):
     `io_untagged = a.io_untagged || b.io_untagged`, `io_caps = a.io_caps U b.io_caps`.
   - Why `io_untagged` is required: if a function calls both a tagged command
     (`db/read`) and an untagged command, `io_untagged` stays `true` so it
     cannot slip past a `db/read`-only allowlist.

2. **`CommandSig` capability tagging (`src/io.rs`):**
   Add `pub io_caps: BTreeSet<String>` (default empty -> untagged / fail-closed)
   to `CommandSig`, with builder helpers:
   - `CommandSig::with_io_capability(self, cap: impl Into<String>) -> Self`
   - `CommandSig::with_io_capabilities(self, caps: impl IntoIterator<Item = impl Into<String>>) -> Self`
   Applies to `Dialect::command` and `Dialect::specialized_command` (`ADR-045`).
   `Dialect::pipe_source` (`src/typer.rs:4165-4170`) and `Dialect::pure_fn`
   (`src/typer.rs:4171-4175`) are pure at call time (`EffectRowId::PURE`), so
   non-empty `io_caps` on a `pipe_source` or `pure_fn` is rejected in
   `validate_command_sigs`; pipe terminals continue to emit `io_untagged = true`
   (fail-closed). Invalid or empty capability names are rejected at
   declare/registration time with a diagnostic / `INVALID_ARGUMENT`.

3. **Type system and `defsig` syntax (`src/types.rs`, `src/ir.rs`, `src/lower.rs`, `src/typer.rs`):**
   - Extend `ArenaEffectRow` (`src/types.rs:522`) and `SigEffectRowNode`
     (`src/ir.rs`) with `io_untagged: bool` and `io_caps` (interned/sorted
     host-defined effect names).
   - Extend `defsig` effect-row syntax (`src/lower.rs:636-695`): host-defined
     effects appear directly as bare symbols inside `! #{...}` on the same
     footing as `io` (keeping `#{...}` required for concrete effects, while
     bare `! e` remains an effect row variable):
     - `! #{io}` sets `io_untagged = true` (unrestricted IO; accepts any
       host-defined or untagged IO command; 100% backward compatible).
     - `! #{db/read}` sets `io_untagged = false, io_caps = {"db/read"}`
       (accepts pure code or IO commands whose effects are a subset of
       `{"db/read"}`; rejects untagged IO commands and any other effect).
     - Multiple effects compose in one set:
       `! #{db/read db/write (fail Err) | e}`.
     - Unknown effect symbols in `! #{...}` (not declared by any command or
       `Dialect::io_capability` in the dialect) are rejected at declare time
       with a diagnostic (catching typos such as `! #{db/raed}`).
   - Subsumption in `defsig` checking: declared row `D` accepts inferred row `I`
     for IO iff `D.io_untagged || (!I.io_untagged && I.io_caps.is_subset(&D.io_caps))`.
   - Row-polymorphic HOFs propagate `io_untagged` and `io_caps` through `tail`
     via lattice join.

4. **Public `Signature` and `SignatureContract` (`src/signature.rs`, `src/contract.rs`):**
   - On `Effects` (`src/signature.rs:2153`): keep `pub io: bool` (`true` iff
     `io_untagged || !io_caps.is_empty()`), and add `pub io_untagged: bool` and
     `pub io_caps: BTreeSet<String>`.
   - `Display` for `Effects`:
     - Pure: `""`
     - `io_untagged == true` and `io_caps.is_empty()`: `"! {io}"` (unchanged)
     - `io_untagged == false` and `io_caps == {"db/read"}`: `"! {db/read}"`
     - `io_untagged == true` and `io_caps == {"db/read"}`: `"! {io, db/read}"`
   - On `IoPolicy` (`src/contract.rs:48`): add
     `AllowedCapabilities(BTreeSet<String>)` (dropping `Copy` on `IoPolicy`,
     matching `FailPolicy` at `src/contract.rs:60-68`). Accepts pure functions
     and IO functions where `!effects.io_untagged && effects.io_caps.is_subset(allowed)`.

5. **Artifacts and recompilation (`src/artifact.rs`):**
   - Serialize `:io-untagged` and `:io-caps [...]` in artifact signature
     effects when `io_caps` is non-empty, while continuing to read legacy
     `:io true` artifacts as `io_untagged = true, io_caps = {}` (no artifact
     format version bump).
   - Record each command's `:io-caps` in artifact command metadata so
     `from_artifact_text_with_dialect` / `recompile_artifact` detects capability
     drift when a host reclassifies a command.

6. **C API and C++ wrappers (`klisp-capi`):**
   Keep `KLISP_ABI_VERSION = 16` (unreleased `0.16` cycle, additive symbols):
   - `klisp_dialect_builder_add_command_with_capabilities(builder, name, name_len, params, params_len, ret, caps, cap_lens, caps_len, out_error)`
   - Existing `klisp_dialect_builder_add_command` and
     `klisp_dialect_builder_add_pipe_source` remain unchanged (`add_command`
     registers an untagged IO command, fail-closed; `add_pipe_source` stays pure).
   - `klisp_signature_get_io` stays `true` for any IO; add
     `klisp_signature_get_io_untagged`, `klisp_signature_get_io_capability_count`,
     and `klisp_signature_get_io_capability` (borrowing NUL-terminated UTF-8
     strings owned by `klisp_signature`).
   - Matching methods in `klisp-capi/include/klisp.hpp`.

**Rejected alternatives:**

- *Hardcode a fixed 2-bit split (`io/read` vs. `io/write`):* Lost because it
  bakes PostgreSQL's `STABLE`/`VOLATILE` taxonomy into `klisp`'s core language
  and cannot express other host capability axes (`net`, `fs`, `clock`,
  `idempotent`, `payment`) without repeatedly extending the core effect row.
- *Track only `io: bool` + `io_caps: BTreeSet<String>` without `io_untagged`:*
  Lost because calling both a tagged command (`db/read`) and an untagged
  command would produce `io = true, io_caps = {"db/read"}` and silently bypass
  a `db/read`-only allowlist.
- *Expose only `CompiledFn::commands()` with no effect-system change:* Lost
  because scripts could not enforce capabilities via `defsig` and ADR-045
  literal-specialized commands (`(db/query "SELECT ...")` vs. `(db/query "DELETE ...")`)
  could not carry distinct capabilities per call site.
- *Full user-defined algebraic effect handlers (`handle`/`resume`):* Out of
  scope; all IO stays on the single host `step`/journal runtime.

## Consequences

- `IoPolicy` (`src/contract.rs:48`) loses `Copy` (keeps `Clone, Debug, Default,
  PartialEq, Eq`), matching `FailPolicy`.
- `CommandSig` (`src/io.rs:1005`) and `Effects` (`src/signature.rs:2153`) gain
  new fields; callers constructing them via struct literals must update to
  include the new fields (or use constructors `CommandSig::new` /
  `Effects::default`).
- Zero runtime or VM overhead: capability tags are purely compile-time and
  metadata-level.
- `KLISP_ABI_VERSION` stays `16`; `scripts/callgraph-indirect.txt` gains
  `catch_panic` entries for the new C functions.

## Measurement plan

- **G1 Lattice, inference, and HOF propagation:** `cargo test` verifies
  `io_untagged` + `io_caps` inference across direct calls, branches,
  row-polymorphic HOFs (`map`/`filter`), ADR-045 literal-specialized commands,
  and fail-closed joining of tagged + untagged commands.
- **G2 `defsig` and `SignatureContract`:** `cargo test` and `klisp-spec` verify
  `! #{io}` accepts any IO, `! #{db/read}` accepts pure + `db/read` and
  rejects `db/write`, untagged IO, or unknown effect names, and
  `IoPolicy::AllowedCapabilities` enforces fail-closed allowlists.
- **G3 Artifacts and backward compatibility:** `cargo test` verifies artifact
  round-trips preserve `io_untagged` and `io_caps`, legacy `:io true` artifacts
  decode as `io_untagged = true`, and `recompile_artifact` /
  `from_artifact_text_with_dialect` detect capability drift.
- **G4 C API and C++ parity:** `cargo test --manifest-path klisp-capi/Cargo.toml`
  and C++ `ctest` verify `add_command_with_capabilities`,
  `klisp_signature_get_io` (backward compatible),
  `klisp_signature_get_io_untagged`, and `klisp_signature_get_io_capability*`.
- **G5 Full gates:** `scripts/gates.sh` passes (`fmt`, `clippy` all/none/`capi`,
  `test-all`, `test-none`, `callgraph`, `klisp-spec`).

## Tasks

- [x] T1 Add `io_caps: BTreeSet<String>` and builder helpers to `CommandSig` (`src/io.rs`) and `io_untagged` + `io_caps` to `Effects` (`src/signature.rs`) and `IoPolicy::AllowedCapabilities` (`src/contract.rs`), with validation and unit tests
- [x] T2 Wire `io_untagged` and `io_caps` through `ArenaEffectRow` (`src/types.rs`), `SigEffectRowNode` (`src/ir.rs`), `defsig` lowering (`! #{db/read db/write}`, `src/lower.rs`), and type inference / unification / `defsig` subsumption / unknown-effect diagnostics / contract checking (`src/typer.rs`), including ADR-045 specialized commands and rejecting non-empty `io_caps` on `pipe_source`/`pure_fn` (after: T1)
- [ ] T3 Serialize and validate `:io-untagged` and `:io-caps` in artifact effects and command metadata (`src/artifact.rs`), preserving backward compatibility for legacy `:io true` artifacts (after: T2)
- [ ] T4 Expose `klisp_dialect_builder_add_command_with_capabilities`, `klisp_signature_get_io_untagged`, `klisp_signature_get_io_capability_count`, and `klisp_signature_get_io_capability` in `klisp-capi`, regenerate `klisp.h`, add `klisp.hpp` wrappers, and add Rust/C++ tests (after: T3)
- [ ] G1 Lattice, inference, and HOF propagation: `cargo test` passes capability inference, ADR-045 specialization, and tagged+untagged fail-closed join (after: T2)
- [ ] G2 `defsig` and `SignatureContract`: `cargo test` and `klisp-spec` pass `! #{db/read}` subsumption, unknown-effect rejection, and `IoPolicy::AllowedCapabilities` allowlist enforcement (after: T2)
- [ ] G3 Artifacts: `cargo test` passes `:io-caps` round-trips, legacy `:io true` compatibility, and capability-drift detection (after: T3)
- [ ] G4 C API and C++ parity: `cargo test --manifest-path klisp-capi/Cargo.toml` and C++ `ctest` pass capability registration and signature inspection (after: T4)
- [ ] G5 Full gates: `scripts/gates.sh` passes with updated callgraph baseline (after: T4)
