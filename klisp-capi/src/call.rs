use std::ptr;
use std::slice;
use std::sync::Arc;

use klisp::Value;

use crate::args::slice_arg;
use crate::compiled_fn::klisp_compiled_fn;
use crate::error::klisp_error;
use crate::guard::status_guard;
use crate::handle::handle_arg;
use crate::limits::klisp_limits;
use crate::out::{fill, null_output, write_if_present};
use crate::status::klisp_status;
use crate::value::{klisp_value, values_arg};

unsafe fn clear_out_slice<'a, T>(
    out: *mut *mut T,
    row_count: usize,
    what: &str,
) -> Result<&'a mut [*mut T], klisp_error> {
    if row_count == 0 {
        return Ok(&mut []);
    }
    if out.is_null() {
        return Err(null_output());
    }
    if row_count > isize::MAX as usize / size_of::<*mut T>() {
        return Err(klisp_error::invalid_argument(format!(
            "{what} length {row_count} is too large"
        )));
    }
    let slice = unsafe { slice::from_raw_parts_mut(out, row_count) };
    slice.fill(ptr::null_mut());
    Ok(slice)
}

unsafe fn batch_arg_handles<'a>(
    args: *const *const klisp_value,
    row_count: usize,
    arity: usize,
) -> Result<&'a [*const klisp_value], klisp_error> {
    let total_args = row_count
        .checked_mul(arity)
        .ok_or_else(|| klisp_error::invalid_argument("row_count * arity overflows usize"))?;
    let handles = unsafe { slice_arg(args, total_args, "args") }?;
    for (index, &handle) in handles.iter().enumerate() {
        if handle.is_null() {
            return Err(klisp_error::invalid_argument(format!(
                "args[{index}] is null"
            )));
        }
    }
    Ok(handles)
}

unsafe fn eval_row_handles(
    runner: &mut klisp::BatchRunner<'_, '_>,
    handles: &[*const klisp_value],
    row: usize,
    arity: usize,
    row_buf: &mut Vec<Value>,
) -> klisp::CallOutcome {
    match arity {
        0 => runner.eval_row(&[]),
        1 => {
            let val = unsafe { (&*handles[row]).value() };
            runner.eval_row(slice::from_ref(val))
        }
        _ => {
            let base = row * arity;
            row_buf.clear();
            for &handle in &handles[base..base + arity] {
                row_buf.push(unsafe { (&*handle).value().clone() });
            }
            runner.eval_row(row_buf)
        }
    }
}

unsafe fn free_partial_results(out_results: &mut [*mut klisp_value], produced: usize) {
    for slot in &mut out_results[..produced] {
        if !slot.is_null() {
            drop(unsafe { Arc::from_raw(slot.cast_const()) });
            *slot = ptr::null_mut();
        }
    }
}

unsafe fn with_arg_slice<R>(
    args: *const *const klisp_value,
    len: usize,
    run: impl FnOnce(&[Value]) -> R,
) -> Result<R, klisp_error> {
    if len == 0 {
        let _ = unsafe { slice_arg(args, 0, "args") }?;
        return Ok(run(&[]));
    }
    if len <= 4 {
        let handles = unsafe { slice_arg(args, len, "args") }?;
        for (index, &handle) in handles.iter().enumerate() {
            if handle.is_null() {
                return Err(klisp_error::invalid_argument(format!(
                    "args[{index}] is null"
                )));
            }
        }
        return Ok(match handles {
            [a] => run(slice::from_ref(unsafe { (&**a).value() })),
            [a, b] => {
                let buf = [
                    unsafe { (&**a).value().clone() },
                    unsafe { (&**b).value().clone() },
                ];
                run(&buf)
            }
            [a, b, c] => {
                let buf = [
                    unsafe { (&**a).value().clone() },
                    unsafe { (&**b).value().clone() },
                    unsafe { (&**c).value().clone() },
                ];
                run(&buf)
            }
            [a, b, c, d] => {
                let buf = [
                    unsafe { (&**a).value().clone() },
                    unsafe { (&**b).value().clone() },
                    unsafe { (&**c).value().clone() },
                    unsafe { (&**d).value().clone() },
                ];
                run(&buf)
            }
            _ => unreachable!(),
        });
    }
    let owned = unsafe { values_arg(args, len, "args") }?;
    Ok(run(&owned))
}

unsafe fn apply_limits<R>(
    limits: *const klisp_limits,
    run: impl FnOnce(&klisp::Limits<'_>) -> R,
) -> R {
    match unsafe { limits.as_ref() } {
        Some(limits) => limits.apply(run),
        None => klisp_limits::default().apply(run),
    }
}

/// Calls a pure compiled function with `len` argument values under
/// `limits`, as `CompiledFn::call` does. `args` holds `len` borrowed value
/// handles and may be null when `len` is 0; `limits` may be null for
/// `klisp_limits_new`'s defaults. Neither is kept past the call.
///
/// On success writes the result to `*out_result` as a new handle the
/// caller frees with `klisp_value_free`. A failure while running returns
/// `KLISP_STATUS_CALL_ERROR` with an error naming the variant
/// (`klisp_error_get_call_error`): `ARITY` and `ARG_TYPE` for arguments
/// that do not fit the signature, `FUEL`, `CANCELLED` and `MEMORY` for the
/// limits, `FAILED` for `fail` (its value through
/// `klisp_error_get_failed_value`), and `BODY` for a body failure such as
/// recursion deeper than the limits allow (`recursion too deep`). A
/// function with the `io` effect cannot be called: it fails with `BODY`
/// and the message `IO function must be run with step`.
///
/// `*out_fuel_used` receives the evaluation steps the call took, on success
/// and on a call error alike, when `out_fuel_used` is not null; a call
/// refused before running reports 0. A null `function`, a null `args` with
/// a non-zero `len`, a null `args[i]` or a null `out_result` returns
/// `KLISP_STATUS_INVALID_ARGUMENT` naming it. On failure a non-null
/// `out_result` receives `NULL`.
///
/// The limits' callbacks run on the calling thread during the call and
/// may re-enter klisp. Threads may call one function concurrently.
///
/// # Safety
///
/// `function` is null or a live compiled function handle. When `len` is
/// not 0, `args` is null or valid for reading `len` pointers, each null or
/// a live value handle. `limits` is null or a live limits handle no other
/// call changes meanwhile, whose callbacks meet their contracts.
/// `out_result`, `out_fuel_used` and `out_error` are null or valid for one
/// write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_call(
    function: *const klisp_compiled_fn,
    args: *const *const klisp_value,
    len: usize,
    limits: *const klisp_limits,
    out_result: *mut *mut klisp_value,
    out_fuel_used: *mut u64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            write_if_present(out_fuel_used, 0);
            fill(out_result, ptr::null_mut(), || {
                let function = handle_arg(function, "function")?.function();
                let outcome = with_arg_slice(args, len, |arg_slice| {
                    apply_limits(limits, |l| function.call(arg_slice, l))
                })?;
                write_if_present(out_fuel_used, outcome.fuel_used);
                Ok(klisp_value::into_raw(outcome.result?))
            })
        })
    }
}

/// Calls a pure compiled function over `row_count` argument rows on a single
/// reusable VM, stopping at the first failing row, as `CompiledFn::call_batch`
/// does. `args` is a flat row-major array of `row_count * arity` borrowed value
/// handles and may be null when `row_count == 0` or `arity == 0`. `limits` may
/// be null for `klisp_limits_new`'s defaults; fuel and memory limits reset per
/// row while the cancel callback applies across the batch.
///
/// On success writes `row_count` new value handles to `out_results[0..row_count]`
/// (each freed with `klisp_value_free`), writes `0` to `*out_failed_row` when
/// non-null, writes the total fuel across all rows to `*out_total_fuel_used`
/// when non-null, and returns `KLISP_STATUS_OK`. On failure at row `k`, zeroes
/// `out_results[0..row_count]` to `NULL`, writes `k` to `*out_failed_row`,
/// writes the accumulated fuel through row `k` to `*out_total_fuel_used`,
/// writes the error to `*out_error`, and returns `KLISP_STATUS_CALL_ERROR`.
///
/// # Safety
///
/// `function` is null or a live compiled function handle. When `row_count > 0`
/// and `arity > 0`, `args` is null or valid for reading `row_count * arity`
/// pointers, each null or a live value handle. `limits` is null or a live
/// limits handle no other call changes meanwhile. When `row_count > 0`,
/// `out_results` is null or valid for writing `row_count` pointers.
/// `out_failed_row`, `out_total_fuel_used` and `out_error` are null or valid
/// for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_call_batch(
    function: *const klisp_compiled_fn,
    args: *const *const klisp_value,
    row_count: usize,
    arity: usize,
    limits: *const klisp_limits,
    out_results: *mut *mut klisp_value,
    out_failed_row: *mut usize,
    out_total_fuel_used: *mut u64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            write_if_present(out_failed_row, 0);
            write_if_present(out_total_fuel_used, 0);
            let out_results = clear_out_slice(out_results, row_count, "out_results")?;
            let function = handle_arg(function, "function")?.function();
            let arg_handles = batch_arg_handles(args, row_count, arity)?;
            let mut total_fuel_used: u64 = 0;
            let mut row_buf = if arity > 1 {
                Vec::with_capacity(arity)
            } else {
                Vec::new()
            };
            let result = apply_limits(limits, |l| {
                function.with_batch_runner(l, |runner| {
                    if runner.is_io() {
                        return Err((0usize, runner.io_error()));
                    }
                    for row in 0..row_count {
                        let outcome =
                            eval_row_handles(runner, arg_handles, row, arity, &mut row_buf);
                        total_fuel_used = total_fuel_used.saturating_add(outcome.fuel_used);
                        match outcome.result {
                            Ok(value) => out_results[row] = klisp_value::into_raw(value),
                            Err(error) => {
                                free_partial_results(out_results, row);
                                return Err((row, error));
                            }
                        }
                    }
                    Ok(())
                })
            });
            write_if_present(out_total_fuel_used, total_fuel_used);
            match result {
                Ok(()) => Ok(()),
                Err((row, error)) => {
                    write_if_present(out_failed_row, row);
                    Err(klisp_error::from(error))
                }
            }
        })
    }
}

/// Calls a pure compiled function over all `row_count` argument rows on a
/// single reusable VM without stopping on per-row errors, as
/// `CompiledFn::call_batch_all` does. `args` is a flat row-major array of
/// `row_count * arity` borrowed value handles and may be null when
/// `row_count == 0` or `arity == 0`. `limits` may be null for defaults.
///
/// For each row `i`, writes either a new value handle to `out_results[i]` (and
/// `NULL` to `out_row_errors[i]`) or a new error handle to `out_row_errors[i]`
/// (and `NULL` to `out_results[i]`), sums per-row fuel into
/// `*out_total_fuel_used` when non-null, and returns `KLISP_STATUS_OK`. Each
/// non-null output handle is owned by the caller (`klisp_value_free` or
/// `klisp_error_free`). Invalid API arguments return
/// `KLISP_STATUS_INVALID_ARGUMENT` with all output slots zeroed.
///
/// # Safety
///
/// `function`, `args`, and `limits` follow `klisp_compiled_fn_call_batch`.
/// When `row_count > 0`, `out_results` and `out_row_errors` are null or valid
/// for writing `row_count` pointers each. `out_total_fuel_used` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_call_batch_all(
    function: *const klisp_compiled_fn,
    args: *const *const klisp_value,
    row_count: usize,
    arity: usize,
    limits: *const klisp_limits,
    out_results: *mut *mut klisp_value,
    out_row_errors: *mut *mut klisp_error,
    out_total_fuel_used: *mut u64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            write_if_present(out_total_fuel_used, 0);
            let out_results = clear_out_slice(out_results, row_count, "out_results");
            let out_row_errors = clear_out_slice(out_row_errors, row_count, "out_row_errors");
            let out_results = out_results?;
            let out_row_errors = out_row_errors?;
            let function = handle_arg(function, "function")?.function();
            let arg_handles = batch_arg_handles(args, row_count, arity)?;
            let mut total_fuel_used: u64 = 0;
            let mut row_buf = if arity > 1 {
                Vec::with_capacity(arity)
            } else {
                Vec::new()
            };
            apply_limits(limits, |l| {
                function.with_batch_runner(l, |runner| {
                    for row in 0..row_count {
                        let outcome =
                            eval_row_handles(runner, arg_handles, row, arity, &mut row_buf);
                        total_fuel_used = total_fuel_used.saturating_add(outcome.fuel_used);
                        match outcome.result {
                            Ok(value) => out_results[row] = klisp_value::into_raw(value),
                            Err(error) => {
                                out_row_errors[row] =
                                    Box::into_raw(Box::new(klisp_error::from(error)))
                            }
                        }
                    }
                })
            });
            write_if_present(out_total_fuel_used, total_fuel_used);
            Ok(())
        })
    }
}

#[cfg(test)]
#[path = "call_tests.rs"]
pub(crate) mod tests;
