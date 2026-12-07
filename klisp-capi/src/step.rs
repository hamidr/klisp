use std::ptr;

use klisp::{CallError, ChainLimits};

use crate::compiled_fn::klisp_compiled_fn;
use crate::error::klisp_error;
use crate::guard::status_guard;
use crate::handle::{handle_arg, handle_arg_mut};
use crate::io_cache::klisp_io_cache;
use crate::journal::klisp_journal;
use crate::limits::klisp_limits;
use crate::out::{fill, write_if_present};
use crate::status::klisp_status;
use crate::step_outcome::{klisp_batch_step_outcome, klisp_step_outcome};
use crate::value::{klisp_value, values_arg};

/// Runs one step's `body` under the status guard. `*out_fuel_used` is
/// cleared to 0, then receives the fuel `body` reports; the outcome handle
/// goes to `*out_outcome` on success, and a call error becomes the
/// returned error.
///
/// # Safety
///
/// `out_outcome`, `out_fuel_used` and `out_error` are null or valid for
/// one write each.
unsafe fn step_status<H>(
    out_outcome: *mut *mut H,
    out_fuel_used: *mut u64,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce() -> Result<(Result<*mut H, CallError>, u64), klisp_error>,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            write_if_present(out_fuel_used, 0);
            fill(out_outcome, ptr::null_mut(), || {
                let (result, fuel_used) = body()?;
                write_if_present(out_fuel_used, fuel_used);
                Ok(result?)
            })
        })
    }
}

/// Runs `step` under the chain limits `limits` describes, or the defaults
/// when it is null.
///
/// # Safety
///
/// `limits` is null or a live limits handle no other call changes
/// meanwhile.
unsafe fn chained<R>(
    limits: *const klisp_limits,
    fuel_spent: u64,
    step: impl FnOnce(&ChainLimits<'_>) -> R,
) -> R {
    match unsafe { limits.as_ref() } {
        Some(limits) => limits.apply_chain(fuel_spent, step),
        None => klisp_limits::default().apply_chain(fuel_spent, step),
    }
}

/// Runs an io function with `len` argument values by replaying `journal`
/// from the start, and stops at the next io command the journal does not
/// record or at the function's result (`CompiledFn::step`, `io` feature).
///
/// The host drives a chain of steps: it runs each command a
/// `KLISP_STEP_KIND_COMMAND` outcome names, appends the result with
/// `klisp_journal_push` (or the failure with `klisp_journal_push_failed`
/// or `klisp_journal_push_error`), and steps again with the same function
/// and arguments until the outcome is `KLISP_STEP_KIND_DONE`. A pure
/// function steps as Rust does: done at once with an empty journal, a
/// `JOURNAL` call error with a non-empty one.
///
/// `limits` may be null for `klisp_limits_new`'s defaults; its fuel and
/// `klisp_limits_set_max_steps` bound the whole chain. `fuel_spent` is the
/// fuel the chain's earlier steps used (the sum of their
/// `*out_fuel_used`, 0 for the first step), counted as already used
/// against the limits' fuel. `args`, `journal` and `limits` are borrowed
/// and not kept past the call.
///
/// On success writes the outcome to `*out_outcome` as a new handle the
/// caller frees with `klisp_step_outcome_free`. A failure while running
/// returns `KLISP_STATUS_CALL_ERROR` naming the variant
/// (`klisp_error_get_call_error`) as `klisp_compiled_fn_call` does, plus
/// `JOURNAL` when the journal does not match the commands the function
/// issues, `RESULT_TYPE` when an entry's result does not fit its command,
/// and `STEPS` past the limits' max steps; a `fail` that escapes, including
/// a journal failure no `recover` catches, is `FAILED` with its value
/// through `klisp_error_get_failed_value`.
///
/// `*out_fuel_used` receives the fuel this step used, on success and on a
/// call error alike, when `out_fuel_used` is not null; a step refused
/// before running reports 0. A null `function`, `journal` or
/// `out_outcome`, a null `args` with a non-zero `len` or a null `args[i]`
/// returns `KLISP_STATUS_INVALID_ARGUMENT` naming it. On failure a
/// non-null `out_outcome` receives `NULL`.
///
/// The limits' callbacks run on the calling thread during the step and may
/// re-enter klisp, but must not change `journal`.
///
/// # Safety
///
/// `function` is null or a live compiled function handle. When `len` is
/// not 0, `args` is null or valid for reading `len` pointers, each null or
/// a live value handle. `journal` is null or a live journal handle no
/// other call changes meanwhile. `limits` is null or a live limits handle
/// no other call changes meanwhile, whose callbacks meet their contracts.
/// `out_outcome`, `out_fuel_used` and `out_error` are null or valid for one
/// write each.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_step(
    function: *const klisp_compiled_fn,
    args: *const *const klisp_value,
    len: usize,
    journal: *const klisp_journal,
    limits: *const klisp_limits,
    fuel_spent: u64,
    out_outcome: *mut *mut klisp_step_outcome,
    out_fuel_used: *mut u64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        step_status(out_outcome, out_fuel_used, out_error, || {
            let function = handle_arg(function, "function")?.function();
            let args = values_arg(args, len, "args")?;
            let journal = handle_arg(journal, "journal")?.journal();
            let outcome = chained(limits, fuel_spent, |limits| {
                function.step(&args, journal, limits)
            });
            let result = outcome.result.map(klisp_step_outcome::into_raw);
            Ok((result, outcome.fuel_used))
        })
    }
}

/// `klisp_compiled_fn_step` with a continuation cache
/// (`CompiledFn::step_cached`): when `journal` extends the journal the
/// cache last suspended on by one entry, the step resumes from the cache
/// instead of replaying, and either way the cache is left holding the
/// suspension of this step. A cache restored with
/// `klisp_io_cache_from_text` resumes the same way once its journal is
/// restored with `klisp_journal_from_text`. The outcome, fuel and failures
/// are those of `klisp_compiled_fn_step`, plus `KLISP_STATUS_INVALID_ARGUMENT`
/// for a null `cache`.
///
/// # Safety
///
/// As for `klisp_compiled_fn_step`, and `cache` is null or a live cache
/// handle no other call uses meanwhile.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_step_cached(
    function: *const klisp_compiled_fn,
    args: *const *const klisp_value,
    len: usize,
    journal: *const klisp_journal,
    cache: *mut klisp_io_cache,
    limits: *const klisp_limits,
    fuel_spent: u64,
    out_outcome: *mut *mut klisp_step_outcome,
    out_fuel_used: *mut u64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        step_status(out_outcome, out_fuel_used, out_error, || {
            let function = handle_arg(function, "function")?.function();
            let args = values_arg(args, len, "args")?;
            let journal = handle_arg(journal, "journal")?.journal();
            let cache = handle_arg_mut(cache, "cache")?.cache_mut();
            let outcome = chained(limits, fuel_spent, |limits| {
                function.step_cached(&args, journal, cache, limits)
            });
            let result = outcome.result.map(klisp_step_outcome::into_raw);
            Ok((result, outcome.fuel_used))
        })
    }
}

/// `klisp_compiled_fn_step` that stops at the frontier of io commands the
/// journal does not record and returns them as one batch
/// (`CompiledFn::step_batch`): the outcome is `KLISP_STEP_KIND_DONE` or
/// `KLISP_STEP_KIND_COMMANDS`, written to `*out_outcome` as a new handle
/// the caller frees with `klisp_batch_step_outcome_free`. The host runs
/// the commands and pushes their entries in journal index order. Fuel and
/// failures are those of `klisp_compiled_fn_step`.
///
/// # Safety
///
/// As for `klisp_compiled_fn_step`.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_step_batch(
    function: *const klisp_compiled_fn,
    args: *const *const klisp_value,
    len: usize,
    journal: *const klisp_journal,
    limits: *const klisp_limits,
    fuel_spent: u64,
    out_outcome: *mut *mut klisp_batch_step_outcome,
    out_fuel_used: *mut u64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        step_status(out_outcome, out_fuel_used, out_error, || {
            let function = handle_arg(function, "function")?.function();
            let args = values_arg(args, len, "args")?;
            let journal = handle_arg(journal, "journal")?.journal();
            let outcome = chained(limits, fuel_spent, |limits| {
                function.step_batch(&args, journal, limits)
            });
            let result = outcome.result.map(klisp_batch_step_outcome::into_raw);
            Ok((result, outcome.fuel_used))
        })
    }
}

#[cfg(test)]
#[path = "step_tests.rs"]
mod tests;
