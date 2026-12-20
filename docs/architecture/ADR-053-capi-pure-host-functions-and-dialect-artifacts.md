---
id: ADR-053
title: C API pure host functions and dialect-bound artifact loading
status: implemented
date: 2026-12-20
status_date: 2026-12-20
summary: Expose Dialect::pure_fn, HostCallContext, and from_artifact_text_with_dialect in klisp-capi and klisp.hpp
depends_on: [ADR-031, ADR-037, ADR-050, ADR-052]
supersedes: []
superseded_by: []
---

# ADR-053: C API pure host functions and dialect-bound artifact loading

## Context

Core Rust `klisp` supports deterministic, zero-`io`-taint pure host functions
via `Dialect::pure_fn` / `Dialect::pure_fn_arc` (`src/lib.rs:452-464`,
`ADR-037-pure-deterministic-host-functions`) with `HostCallContext`
(`src/host_pure.rs:101-151`) for fuel, memory budget, and cancellation
accounting, and reloads artifacts bound to a dialect's pure host functions and
host opaque types via `CompiledFn::from_artifact_text_with_dialect` and
`CompiledFn::from_artifact_text_with_dialect_and_limits` (`src/lib.rs:1334-1344`).

In `klisp-capi`, `klisp_dialect_builder` (`klisp-capi/src/dialect_set.rs`)
exposes `klisp_dialect_builder_add_command`, `klisp_dialect_builder_add_opaque_type`,
and `klisp_dialect_builder_set_loader` (which defines `klisp_user_data_free_fn`
and the opaque callback result pattern `klisp_loader_result` in
`klisp-capi/src/loader.rs:18-47`), while `klisp-capi/src/artifact.rs` only
exposes `klisp_compiled_fn_from_artifact_text` and
`klisp_compiled_fn_from_artifact_text_with`.

`PRD-005-database-host-embedding` Phase 2 calls for exposing pure host
functions and dialect-bound artifact loading across the C ABI and `klisp.hpp`.

## Demand

C and C++ hosts embedding `klisp` (such as `pg_klisp` for PostgreSQL) register
host opaque types (`numeric`, `timestamptz`, `uuid` via `ADR-050`) and need
deterministic helper functions over those types and over `bytes` (`ADR-052`).
Today (`klisp-capi/src/dialect_set.rs:369`, `klisp-capi/src/artifact.rs:71`):

- A C host cannot register a pure host function on `klisp_dialect_builder`.
  Registering deterministic helpers as `io` commands taints every caller with
  `! {io}`, breaking pure `klisp_compiled_fn_call` execution and SQL `IMMUTABLE`
  classification.
- A C host cannot reload serialized artifacts that reference pure host functions
  or host opaque types because `klisp-capi` only exposes dialect-free
  `klisp_compiled_fn_from_artifact_text*`.

## Objective

Expose `Dialect::pure_fn_arc`, `HostCallContext`, and
`CompiledFn::from_artifact_text_with_dialect*` in `klisp-capi` and
`klisp-capi/include/klisp.hpp` (staying on `KLISP_ABI_VERSION = 16` for the
unreleased `0.16` cycle). Meeting this satisfies the Demand by letting C/C++
hosts register thread-safe pure functions with managed `user_data` lifetimes,
fuel/memory/cancellation accounting, and clean error reporting, and reload
dialect-bound artifacts without `io` taint.

## Decision

1. **Pure host function registration (`klisp-capi/src/pure_fn.rs`):**
   Add `klisp_dialect_builder_add_pure_fn`:
   ```c
   typedef struct klisp_pure_call_ctx klisp_pure_call_ctx;

   typedef void (*klisp_pure_fn)(
       void *user_data,
       const klisp_value *const *args,
       size_t args_len,
       klisp_pure_call_ctx *ctx);

   klisp_status klisp_dialect_builder_add_pure_fn(
       klisp_dialect_builder *builder,
       const char *name,
       size_t name_len,
       const klisp_type *const *params,
       size_t params_len,
       const klisp_type *ret,
       klisp_pure_fn callback,
       void *user_data,
       klisp_user_data_free_fn free_user_data,
       klisp_error **out_error);
   ```
   - Mirrors `klisp_dialect_builder_add_command` for signature validation and
     `klisp_dialect_builder_set_loader` for `user_data` ownership.
   - Reuses existing `klisp_user_data_free_fn` (`klisp-capi/src/loader.rs:47`,
     moved to a shared module or re-exported unconditionally so it does not
     depend on the `include` Cargo feature).
   - Refuses null `builder`, null `callback`, empty/invalid UTF-8 `name`, null
     `ret`, null `params` with `params_len > 0`, or invalid command types with
     `KLISP_STATUS_INVALID_ARGUMENT` without taking ownership of `user_data`.
   - On success, wraps `(callback, user_data, free_user_data)` in an
     `Arc<HostPureAdapter>` implementing `klisp::HostPureFn` (`Send + Sync`).
     `free_user_data(user_data)` runs once when the last builder, dialect, or
     `CompiledFn` holding the adapter drops.

2. **Opaque callback context (`klisp_pure_call_ctx`):**
   Valid only for the duration of one `klisp_pure_fn` invocation on that thread.
   Each `args[i]` is a borrowed `Arc`-backed `const klisp_value *` handle
   (`klisp-capi/src/value.rs:90-102`) valid for the duration of the callback,
   so callbacks may both read `args[i]` and safely call `klisp_value_clone`
   without undefined behavior. Expose:
   - `klisp_pure_call_ctx_set_value(ctx, value, out_error)`: clones `value` as
     the callback's return value (the host still owns and frees its `value`
     handle). Last outcome call wins. Return-type conformance and returned
     value `heap_bytes` are checked by the VM (`src/eval.rs:919-933`).
   - `klisp_pure_call_ctx_set_error(ctx, message, message_len, out_error)`:
     records a `HostPureError::new(message)` (maps to `CallError::Body`),
     allowing C hosts (e.g. PostgreSQL `PG_TRY`/`PG_CATCH`) to report failures
     without `longjmp` or unwinding across FFI.
   - `klisp_pure_call_ctx_charge_fuel(ctx, cost, out_ok, out_error)`: delegates
     to `HostCallContext::charge_fuel(cost)`. Writes `true` to `*out_ok` on
     success; on exhaustion writes `false`, latches `HostFuelExhausted` on
     `ctx`, and returns `KLISP_STATUS_OK`.
   - `klisp_pure_call_ctx_fuel_remaining(ctx, out_fuel, out_error)`: delegates
     to `HostCallContext::fuel_remaining()`.
   - `klisp_pure_call_ctx_charge_memory(ctx, bytes, out_ok, out_error)`:
     delegates to `HostCallContext::budget().charge(bytes)`
     (`src/budget.rs:6-9`). On success accumulates `charged_bytes` on `ctx`
     (released via `Budget::release(charged_bytes)` in `Drop` when the callback
     returns, before the VM charges the returned `Value`'s `heap_bytes`) and
     writes `true` to `*out_ok`; on `BudgetExceeded` writes `false`, latches
     `HostPureError::from(BudgetExceeded)` on `ctx`, and returns
     `KLISP_STATUS_OK`.
   - `klisp_pure_call_ctx_is_cancelled(ctx, out_cancelled, out_error)`:
     delegates to `HostCallContext::is_cancelled()`.
   - Outcome precedence when the callback returns: if a fuel or memory budget
     failure was latched on `ctx`, return that `HostPureError` (`Fuel`/`Memory`);
     otherwise return the value or body error set via `set_value`/`set_error`;
     otherwise return a body error (`"pure host function set neither a value nor an error"`).
   - **Callback safety contract:** Callbacks must be thread-safe, deterministic,
     bounded in stack depth, and must never unwind or `longjmp` across FFI.
     Callbacks may call `klisp_value_*` and `klisp_pure_call_ctx_*` (safe under
     `guard.rs`'s re-entrant `GUARD_DEPTH`), and must not mutate handles in use
     by the outer call or recursively invoke `klisp_compiled_fn_call`.

3. **Dialect-bound artifact loading (`klisp-capi/src/artifact.rs`):**
   Add two functions mirroring `klisp_compiled_fn_from_artifact_text*`:
   - `klisp_compiled_fn_from_artifact_text_with_dialect(dialect, text, len, out_fn, out_error)`
     -> `CompiledFn::from_artifact_text_with_dialect`
   - `klisp_compiled_fn_from_artifact_text_with_dialect_and_limits(dialect, text, len, max_bytes, out_fn, out_error)`
     -> `CompiledFn::from_artifact_text_with_dialect_and_limits`
   Null `dialect` returns `KLISP_STATUS_INVALID_ARGUMENT`. Missing pure host
   functions, mismatched signatures, or missing opaque types return
   `KLISP_STATUS_ARTIFACT_ERROR` with the underlying `ArtifactError` message.

4. **C++ wrappers (`klisp-capi/include/klisp.hpp`):**
   - Add `PureCallCtx` (non-owning view wrapping `klisp_pure_call_ctx *` with
     `set_value`, `set_error`, `charge_fuel`, `fuel_remaining`, `charge_memory`,
     `is_cancelled`).
   - Add `DialectBuilder::add_pure_fn` (both raw `klisp_pure_fn` + `user_data`
     and a `std::function<void(const std::vector<Value> &, PureCallCtx &)>`
     overload that owns the functor via `free_user_data`).
   - Add `CompiledFn::from_artifact_text_with_dialect` and
     `CompiledFn::from_artifact_text_with_dialect_and_limits`.

**Rejected alternatives:**

- *Return `klisp_value *` directly from `klisp_pure_fn` and pass separate
  `out_error` / `fuel` / `budget` pointers:* Lost because adding new context
  operations later would break the callback signature, and returning a raw
  `klisp_value *` blurs ownership compared to `klisp_loader_result`.
- *Take ownership of `value` in `klisp_pure_call_ctx_set_value` (consuming the
  handle):* Lost because every other `klisp-capi` API borrows input `klisp_value *`
  handles; consuming a handle in one setter invites double-free bugs in C hosts.
- *Expose manual `release_memory` to C callbacks:* Lost because forgetting to
  call `release_memory` on an early error return in C would permanently leak
  host memory budget; accumulating `charged_bytes` on `klisp_pure_call_ctx` and
  releasing in `Drop` guarantees balanced accounting when the callback returns.
- *Pass stack-allocated `klisp_value` structs in `args`:* Lost because
  `klisp_value_clone` calls `Arc::increment_strong_count` on the pointer;
  `Arc`-backed handles make `klisp_value_clone(args[i])` safe.
- *Enforce a runtime thread-local lock rejecting `klisp_compiled_fn_call` inside
  a pure callback:* Deferred; documenting the contract matches `klisp_loader_fn`
  and `klisp_budget_fn` without adding TLS overhead to every pure call.

## Consequences

- `KLISP_ABI_VERSION` stays `16` (additive symbols in the unreleased `0.16`
  cycle).
- `klisp_user_data_free_fn` becomes unconditionally available in `klisp.h` even
  when `klisp-capi` is compiled with `--no-default-features` (without `include`).
- `scripts/callgraph-indirect.txt` gains `catch_panic` entries for the new C
  entry points; `scripts/callgraph-baseline.txt` gains no new cycles.

## Measurement plan

- **G1 Registration and lifetime:** `cargo test --manifest-path klisp-capi/Cargo.toml`
  verifies `klisp_dialect_builder_add_pure_fn` registration, invocation via
  `klisp_compiled_fn_call` with `klisp_signature_get_io == false`, validation
  refusals without calling `free_user_data`, and `free_user_data` running
  exactly once only after builder, dialect, and `CompiledFn` handles all drop.
- **G2 Context hooks and errors:** `klisp-capi` tests verify `set_value`,
  `set_error` -> `CallError::Body`, `charge_fuel` + `fuel_remaining` ->
  `CallError::Fuel`, `charge_memory` -> `CallError::Memory` with balanced host
  budget release, `is_cancelled`, `klisp_value_clone(args[i])`, missing outcome
  -> `CallError::Body`, and multi-threaded concurrent calls.
- **G3 Dialect-bound artifacts:** `klisp-capi` tests verify
  `klisp_compiled_fn_from_artifact_text_with_dialect` and `*_and_limits`
  round-trip pure host functions and host opaque types, and return
  `KLISP_STATUS_ARTIFACT_ERROR` on missing functions, signature mismatch, or
  byte limit exceeded.
- **G4 C++ wrapper and header parity:** `tests/header.rs` passes, and C++
  `klisp.hpp` tests (`exceptions` and `noexcept`, normal and `min_stack`) pass
  for `DialectBuilder::add_pure_fn` and `CompiledFn::from_artifact_text_with_dialect`.
- **G5 Full gates:** `scripts/gates.sh` passes (`fmt`, `clippy` all/none/`capi`,
  `test-all`, `test-none`, `callgraph`, `klisp-spec`) and `--no-default-features`
  build of `klisp-capi` succeeds.

## Tasks

- [x] T1 Make `klisp_user_data_free_fn` unconditional in `klisp-capi` (not gated on `include`) and add `klisp-capi/src/pure_fn.rs` with `klisp_pure_call_ctx`, `klisp_pure_fn`, `klisp_dialect_builder_add_pure_fn`, and all six `klisp_pure_call_ctx_*` accessors/mutators, wired into `klisp-capi/src/lib.rs`
- [x] T2 Add `klisp_compiled_fn_from_artifact_text_with_dialect` and `klisp_compiled_fn_from_artifact_text_with_dialect_and_limits` in `klisp-capi/src/artifact.rs` and re-export from `klisp-capi/src/lib.rs` (after: T1)
- [x] T3 Regenerate `klisp-capi/include/klisp.h` and add `PureCallCtx`, `DialectBuilder::add_pure_fn`, and `CompiledFn::from_artifact_text_with_dialect*` in `klisp-capi/include/klisp.hpp` (after: T2)
- [x] T4 Add Rust FFI tests (registration, `user_data` drop timing, fuel/memory/cancel/error hooks, multi-threaded calls, dialect-bound artifact reload and failures) and C++ `klisp.hpp` tests (after: T3)
- [x] G1 Registration and `user_data` lifetime: `cargo test --manifest-path klisp-capi/Cargo.toml` passes pure fn calls (`io == false`) and drop timing tests (after: T4)
- [x] G2 Context hooks and errors: `klisp-capi` tests pass `set_value`, `set_error`, `charge_fuel`, `fuel_remaining`, `charge_memory`, `is_cancelled`, `klisp_value_clone(args[i])`, and concurrent calls (after: T4)
- [x] G3 Dialect-bound artifacts: `klisp-capi` tests pass `from_artifact_text_with_dialect*` round-trips and error rejections (after: T4)
- [x] G4 C++ wrapper and header parity: `tests/header.rs` and C++ `ctest` suites pass for `add_pure_fn` and `from_artifact_text_with_dialect` (after: T4)
- [x] G5 Full gates: `scripts/gates.sh` passes (with `callgraph` baseline updated) and `cargo check --manifest-path klisp-capi/Cargo.toml --no-default-features` passes (after: T4)
