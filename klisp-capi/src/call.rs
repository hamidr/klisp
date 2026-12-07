use std::ptr;

use crate::compiled_fn::klisp_compiled_fn;
use crate::error::klisp_error;
use crate::guard::status_guard;
use crate::handle::handle_arg;
use crate::limits::klisp_limits;
use crate::out::{fill, write_if_present};
use crate::status::klisp_status;
use crate::value::{klisp_value, values_arg};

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
                let args = values_arg(args, len, "args")?;
                let run = |limits: &klisp::Limits<'_>| function.call(&args, limits);
                let outcome = match limits.as_ref() {
                    Some(limits) => limits.apply(run),
                    None => klisp_limits::default().apply(run),
                };
                write_if_present(out_fuel_used, outcome.fuel_used);
                Ok(klisp_value::into_raw(outcome.result?))
            })
        })
    }
}

#[cfg(test)]
#[path = "call_tests.rs"]
pub(crate) mod tests;
