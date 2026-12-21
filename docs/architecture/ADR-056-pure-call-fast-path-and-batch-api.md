---
id: ADR-056
title: Pure CompiledFn::call fast path and reusable-VM batch call API
status: implementing
date: 2026-12-21
status_date: 2026-12-21
summary: Bypass step/Journal in pure CompiledFn::call and add Rust + klisp-capi batch call APIs with >=30% 10k-row speedup
depends_on: [ADR-006, ADR-031, ADR-032, ADR-049, ADR-053]
supersedes: []
superseded_by: []
---

# ADR-056: Pure `CompiledFn::call` fast path and reusable-VM batch call API

## Context

Today `CompiledFn::call` (`src/lib.rs:1554-1575`) routes every pure function
invocation through `self.step(args, &Journal::new(), &ChainLimits::new(*limits))`:
it allocates a `Journal`, wraps `Limits` in `ChainLimits`, clones `args.to_vec()`,
enters `io::drive_step`, checks `StepResult` variants, and takes/returns
thread-local `VM_SCRATCH` (`src/eval.rs:39-104`) on every call.

In `klisp-capi`, `klisp_compiled_fn_call` (`klisp-capi/src/call.rs:47-72`)
additionally enters `status_guard` (`catch_unwind` + TLS `GUARD_DEPTH` +
`Once::call_once`), allocates a fresh `Vec<Value>` in `values_arg`, and invokes
`klisp_limits::apply` on every single row.

`PRD-005-database-host-embedding` Phase 5 calls for a direct pure fast path and
a reusable-VM / batch call API in Rust and `klisp-capi` that reduces per-row
wall-clock overhead on a 10,000-row Criterion benchmark by at least 30%
compared to repeated single-row `klisp_compiled_fn_call` invocations.

## Demand

Database and rule-engine hosts evaluate one compiled pure `klisp` function
across thousands of rows per query (e.g. a PostgreSQL table scan calling a
pure `klisp` UDF 10,000+ times). Today:

- Every pure `CompiledFn::call` pays `Journal` + `ChainLimits` + `io::drive_step`
  + `args.to_vec()` overhead even though pure functions never emit commands or
  touch a journal.
- Every C FFI row pays `catch_unwind`, TLS `GUARD_DEPTH`, TLS `VM_SCRATCH`,
  `Vec<Value>` argument copying, and `klisp_limits::apply` per row instead of
  once per batch.

## Objective

1. Route pure `CompiledFn::call` directly into `eval::Machine` without
   `Journal`, `ChainLimits`, or `io::drive_step` setup, rejecting IO functions
   up front with the exact existing `CallError::Body("IO function must be run with step")`.
2. Add reusable-VM batch evaluation in Rust (`CompiledFn::call_batch` fail-fast
   and `CompiledFn::call_batch_all` continue-on-error) and in `klisp-capi` /
   `klisp.hpp` (`klisp_compiled_fn_call_batch` and
   `klisp_compiled_fn_call_batch_all`, flat row-major `const klisp_value *const *`
   arrays, `KLISP_ABI_VERSION = 16`), amortizing `status_guard`, `VM_SCRATCH`,
   `klisp_limits::apply`, and argument-slice setup across all rows while
   applying fuel and memory limits per row.
3. Verify >= 30% per-row wall-clock speedup on a 10,000-row Criterion benchmark
   comparing batch calls against repeated single-row calls.

## Decision

1. **Direct pure fast path in `eval.rs` and `CompiledFn::call` (`src/eval.rs`, `src/lib.rs`):**
   - When `self.signature.effects.io` is `true`, `CompiledFn::call` keeps the
     existing `self.step(...)` fallback (preserving 100% identical `fuel_used`
     and conditional-branch behavior for IO functions).
   - When `!self.signature.effects.io` (all pure functions), `CompiledFn::call`
     checks `check_args(args)` and calls `eval::eval_pure(&self.program, args, self.signature.ret_optional, limits)`
     directly:
     - Bypasses `Journal::new()`, `IoCache::new()`, `ChainLimits`,
       `io::drive_step`, and `args.to_vec()` via a new
       `Machine::call_top_slice(&mut self, args: &[Value])` that loads `&[Value]`
       directly into the reused `self.locals` buffer.
     - Applies `wrap_optional(val, ret_optional)` (matching `src/io.rs:1690-1696`),
       enforces `Limits` (fuel, depth, pipe operators, memory budget,
       cancellation), and calls `m.release_all()` on every exit path.
   - Add `Machine::reset_for_next_row(&mut self)` (calls `release_all()`,
     clears `frames`, `stack`, `locals`, resets `used = 0`, preserving
     allocated `Vec` capacities) so a single `Machine` + `ScratchGuard` runs an
     entire batch without per-row TLS round-trips and returns `CallBudget` /
     `ByteCap` (`klisp-capi/src/limits.rs:116`) to 0 live bytes before row
     `k + 1`.

2. **Rust batch API (`src/lib.rs`, `src/eval.rs`):**
   - `pub struct BatchRowError { pub row: usize, pub error: CallError }`
   - `pub struct BatchCallOutcome { pub result: Result<Vec<Value>, BatchRowError>, pub total_fuel_used: u64 }`
   - `CompiledFn::call_batch<R: AsRef<[Value]>>(&self, rows: &[R], limits: &Limits<'_>) -> BatchCallOutcome`:
     - Fail-fast: rejects IO functions immediately (`row: 0`, `CallError::Body("IO function must be run with step")`, `total_fuel_used: 0`).
     - Reuses one `Machine` across all rows; each row gets a fresh fuel budget
       (`limits.fuel`) and releases its temporary VM memory before row `k + 1`;
       the `limits.cancel` callback applies across the whole batch (checked
       before starting each row as well as during evaluation).
     - Stops on the first failing row `k` and returns `Err(BatchRowError { row: k, error })`
       with `total_fuel_used` accumulated through row `k`.
   - `CompiledFn::call_batch_all<R: AsRef<[Value]>>(&self, rows: &[R], limits: &Limits<'_>) -> Vec<CallOutcome>`:
     - Continue-on-error: evaluates every row with per-row fuel and memory
       limits on the same reusable `Machine` and returns one `CallOutcome` per
       row. (If `self.signature.effects.io`, every row returns the IO body error
       with `fuel_used: 0`.)

3. **C API and C++ wrappers (`klisp-capi/src/call.rs`, `klisp-capi/src/limits.rs`, `klisp-capi/include/klisp.hpp`):**
   Keep `KLISP_ABI_VERSION = 16` (additive symbols, zero new handle types):
   - In `klisp_limits::apply` (`klisp-capi/src/limits.rs:114-120`), pass
     `&klisp::Unlimited` directly when `self.memory_cap == usize::MAX && self.budget.is_none()`,
     eliminating `CallBudget` atomic `fetch_add`/`fetch_sub` overhead on
     unbounded calls and batches.
   - Flat row-major input: `args: *const *const klisp_value` of length
     `row_count * arity` (may be null when `row_count == 0 || arity == 0`);
     checked against overflow (`row_count.checked_mul(arity)`) and function
     arity up front.
   - `klisp_compiled_fn_call_batch` (fail-fast):
     ```c
     klisp_status klisp_compiled_fn_call_batch(
         const klisp_compiled_fn *function,
         const klisp_value *const *args,
         size_t row_count,
         size_t arity,
         const klisp_limits *limits,
         klisp_value **out_results,
         size_t *out_failed_row,
         uint64_t *out_total_fuel_used,
         klisp_error **out_error);
     ```
     - Enters `status_guard` ONCE, validates `function`, `arity`, `args`, and
       `out_results` (non-null when `row_count > 0`), applies `limits` ONCE,
       and reuses a single `Vec<Value>` arg buffer + single `Machine` across
       all `row_count` rows.
     - On success writes `row_count` new `klisp_value *` handles into
       `out_results[0..row_count]` (caller frees each with `klisp_value_free`),
       writes `0` to `*out_failed_row` (if non-null), writes total fuel to
       `*out_total_fuel_used` (if non-null), and returns `KLISP_STATUS_OK`.
     - On row `k` failure, frees any handles already produced for `0..k`,
       zeroes `out_results[0..row_count]` to `NULL`, writes `k` to
       `*out_failed_row`, writes total fuel to `*out_total_fuel_used`, writes
       the `klisp_error` to `*out_error`, and returns `KLISP_STATUS_CALL_ERROR`.
   - `klisp_compiled_fn_call_batch_all` (continue-on-error):
     ```c
     klisp_status klisp_compiled_fn_call_batch_all(
         const klisp_compiled_fn *function,
         const klisp_value *const *args,
         size_t row_count,
         size_t arity,
         const klisp_limits *limits,
         klisp_value **out_results,
         klisp_error **out_row_errors,
         uint64_t *out_total_fuel_used,
         klisp_error **out_error);
     ```
     - Evaluates all `row_count` rows; for each row `i`, writes either a new
       `klisp_value *` to `out_results[i]` (and `NULL` to `out_row_errors[i]`)
       or a new `klisp_error *` to `out_row_errors[i]` (and `NULL` to
       `out_results[i]`), returning `KLISP_STATUS_OK`. Invalid API arguments
       return `KLISP_STATUS_INVALID_ARGUMENT` with all output slots zeroed.
   - C++ wrappers in `klisp.hpp`: `CompiledFn::call_batch` and
     `CompiledFn::call_batch_all`.

4. **10,000-row Criterion benchmark (`benches/function_cost.rs` + `klisp-capi` bench or test):**
   - Add a 10,000-row Criterion benchmark group `batch_10k` in
     `benches/function_cost.rs` comparing repeated single-row `CompiledFn::call`
     vs. `CompiledFn::call_batch` (and a C-ABI 10,000-row comparison comparing
     repeated `klisp_compiled_fn_call` vs. `klisp_compiled_fn_call_batch`),
     verifying >= 30% per-row wall-clock overhead reduction.

**Rejected alternatives:**

- *Share one fuel budget across the entire batch:* Lost per user decision:
  per-row fuel and memory limits prevent one expensive row from starving
  unrelated rows and match per-row SQL UDF execution semantics.
- *Dedicated `klisp_batch` / `klisp_vm` opaque handle type:* Lost because flat
  row-major `const klisp_value *const *` arrays reuse existing handles with
  zero extra lifecycle/free calls and zero new C types.
- *Columnar / unboxed primitive C batch buffers (e.g. raw `const int64_t *` columns):*
  Deferred because per-type columnar APIs multiply the C ABI surface; revisit
  only if profiling a real host workload shows `klisp_value` handle allocation
  dominates after ADR-056.
- *Single C function switching fail-fast vs. continue-on-error via a boolean flag:*
  Lost because `out_failed_row` vs. `out_row_errors` have different nullability
  and ownership contracts; two explicit C entry points prevent misuse.

## Consequences

- Pure `CompiledFn::call` becomes faster automatically without changing any
  call site or observable semantics.
- `KLISP_ABI_VERSION` stays `16`; `scripts/callgraph-indirect.txt` gains
  `catch_panic` entries for `klisp_compiled_fn_call_batch` and
  `klisp_compiled_fn_call_batch_all`.
- No new dependencies; `benches/function_cost.rs` remains gated on
  `KLISP_RUN_BENCH=1`.

## Measurement plan

- **G1 Pure fast path parity:** `cargo test --all-features` passes all existing
  tests plus new tests verifying pure `CompiledFn::call` matches `step` on
  results, fuel, `CallError` variants (`Arity`, `ArgType`, `Fuel`, `Memory`,
  `Cancelled`, `Failed`, `Body`), IO-function rejection, and lazy returns.
- **G2 Rust batch API:** `cargo test --all-features` verifies `call_batch`
  (empty batch, 100+ rows, fail-fast stopping at row `k` with `BatchRowError`,
  per-row fuel reset, balanced host memory budget release across rows, batch
  cancellation) and `call_batch_all` (mixed ok/error rows).
- **G3 C API and C++ parity:** `cargo test --manifest-path klisp-capi/Cargo.toml`
  and C++ `ctest` verify `klisp_compiled_fn_call_batch`,
  `klisp_compiled_fn_call_batch_all` (including cleanup of partial results on
  fail-fast, overflow/arity/null refusals, per-row fuel/memory/cancel),
  `tests/header.rs`, and `klisp.hpp` wrappers.
- **G4 10,000-row benchmark (>= 30% speedup):** Running the 10,000-row
  benchmark (`KLISP_RUN_BENCH=1 cargo bench --bench function_cost -- batch_10k`
  and the `klisp-capi` 10,000-row batch vs. single-row comparison) demonstrates
  >= 30% per-row wall-clock overhead reduction.
- **G5 Full gates:** `scripts/gates.sh` passes (`fmt`, `clippy` all/none/`capi`,
  `test-all`, `test-none`, `callgraph`, `klisp-spec`).

## Tasks

- [x] T1 Implement direct pure fast path `eval::eval_pure` + `Machine::reset_for_next_row` in `src/eval.rs`, wire `CompiledFn::call` to bypass `Journal`/`ChainLimits`/`io::drive_step`, and add `CompiledFn::call_batch` (`BatchCallOutcome`, `BatchRowError`) and `CompiledFn::call_batch_all` in `src/lib.rs`, with comprehensive unit tests
- [ ] T2 Expose `klisp_compiled_fn_call_batch` and `klisp_compiled_fn_call_batch_all` in `klisp-capi/src/call.rs` and `klisp-capi/src/lib.rs`, regenerate `klisp-capi/include/klisp.h`, add `CompiledFn::call_batch` and `CompiledFn::call_batch_all` in `klisp-capi/include/klisp.hpp`, and add Rust FFI + C++ tests (after: T1)
- [ ] T3 Add 10,000-row `batch_10k` Criterion benchmark in `benches/function_cost.rs` (and C-ABI 10,000-row batch vs. single-row timing harness) verifying >= 30% per-row speedup (after: T2)
- [x] G1 Pure fast path parity: `cargo test --all-features` passes pure `call` parity, error mapping, and IO rejection tests (after: T1)
- [x] G2 Rust batch API: `cargo test --all-features` passes `call_batch` fail-fast, `call_batch_all` per-row outcomes, per-row fuel/memory reset, and cancellation tests (after: T1)
- [ ] G3 C API and C++ parity: `cargo test --manifest-path klisp-capi/Cargo.toml` and C++ `ctest` pass `call_batch` and `call_batch_all` (after: T2)
- [ ] G4 10,000-row benchmark: `batch_10k` and C-ABI 10k-row comparison measure >= 30% per-row wall-clock overhead reduction (after: T3)
- [ ] G5 Full gates: `scripts/gates.sh` passes with updated callgraph baselines (after: T3)
