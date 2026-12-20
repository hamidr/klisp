use std::ffi::{c_char, c_void};
use std::ptr;
use std::sync::Arc;

use klisp::{CommandSig, HostCallContext, HostPureError, HostPureFn, Value};

use crate::args::{non_empty, text_arg};
use crate::dialect::{change_builder, klisp_dialect_builder, klisp_user_data_free_fn};
use crate::dialect_set::command_type;
use crate::error::klisp_error;
use crate::guard::status_guard;
use crate::handle::{handle_arg, handle_arg_mut};
use crate::out::fill;
use crate::status::klisp_status;
use crate::types::{klisp_type, type_arg, types_arg};
use crate::value::klisp_value;

/// Execution context passed to one `klisp_pure_fn` invocation. Opaque.
///
/// Valid only during that callback and only on that callback's thread. The
/// callback reports its outcome through `klisp_pure_call_ctx_set_value` or
/// `klisp_pure_call_ctx_set_error` (the last call wins; setting neither fails
/// the evaluation with a body error), and may account for fuel, memory, and
/// cancellation via `klisp_pure_call_ctx_charge_fuel`,
/// `klisp_pure_call_ctx_fuel_remaining`, `klisp_pure_call_ctx_charge_memory`,
/// and `klisp_pure_call_ctx_is_cancelled`.
#[allow(non_camel_case_types)]
pub struct klisp_pure_call_ctx {
    inner: *mut HostCallContext<'static>,
    charged_bytes: usize,
    budget_error: Option<HostPureError>,
    outcome: Option<Result<Value, HostPureError>>,
}

impl klisp_pure_call_ctx {
    unsafe fn inner(&self) -> &HostCallContext<'static> {
        unsafe { &*self.inner }
    }

    unsafe fn inner_mut(&mut self) -> &mut HostCallContext<'static> {
        unsafe { &mut *self.inner }
    }
}

impl Drop for klisp_pure_call_ctx {
    fn drop(&mut self) {
        if self.charged_bytes > 0 {
            unsafe { (*self.inner).budget().release(self.charged_bytes) };
            self.charged_bytes = 0;
        }
    }
}

/// A pure, deterministic host function callback registered on a dialect via
/// `klisp_dialect_builder_add_pure_fn`.
///
/// Called with the `user_data` given at registration, `args_len` borrowed
/// `klisp_value` handles at `args` (null when `args_len` is 0; each handle is
/// valid during the call and safe to pass to `klisp_value_clone`), and an
/// opaque `ctx` valid only during the call on the calling thread.
///
/// klisp may invoke the callback concurrently from any thread that calls a
/// `klisp_compiled_fn` built from the dialect, so it must be thread-safe,
/// deterministic, bounded in stack depth, and must never unwind or `longjmp`
/// across FFI. A C or C++ host that catches an internal error (such as a
/// PostgreSQL `PG_TRY`/`PG_CATCH` trap or a C++ exception) reports it via
/// `klisp_pure_call_ctx_set_error`. The callback may call `klisp_value_*` and
/// `klisp_pure_call_ctx_*`, and must not mutate handles in use by the outer
/// call or recursively invoke `klisp_compiled_fn_call`.
#[allow(non_camel_case_types)]
pub type klisp_pure_fn = Option<
    unsafe extern "C" fn(
        user_data: *mut c_void,
        args: *const *const klisp_value,
        args_len: usize,
        ctx: *mut klisp_pure_call_ctx,
    ),
>;

struct HostPureAdapter {
    callback: klisp_pure_fn,
    user_data: *mut c_void,
    free_user_data: klisp_user_data_free_fn,
}

unsafe impl Send for HostPureAdapter {}

unsafe impl Sync for HostPureAdapter {}

impl HostPureFn for HostPureAdapter {
    fn call(&self, args: &[Value], ctx: &mut HostCallContext<'_>) -> Result<Value, HostPureError> {
        let arg_handles: Vec<Arc<klisp_value>> =
            args.iter().cloned().map(klisp_value::new_arc).collect();
        let arg_ptrs: Vec<*const klisp_value> = arg_handles.iter().map(Arc::as_ptr).collect();
        let args_ptr = if arg_ptrs.is_empty() {
            ptr::null()
        } else {
            arg_ptrs.as_ptr()
        };
        let inner = (ctx as *mut HostCallContext<'_>).cast::<HostCallContext<'static>>();
        let mut call_ctx = klisp_pure_call_ctx {
            inner,
            charged_bytes: 0,
            budget_error: None,
            outcome: None,
        };
        if let Some(callback) = self.callback {
            unsafe { callback(self.user_data, args_ptr, arg_ptrs.len(), &mut call_ctx) };
        }
        let result = if let Some(err) = call_ctx.budget_error.take() {
            Err(err)
        } else {
            call_ctx.outcome.take().unwrap_or_else(|| {
                Err(HostPureError::new(
                    "pure host function set neither a value nor an error",
                ))
            })
        };
        drop(call_ctx);
        result
    }
}

impl Drop for HostPureAdapter {
    fn drop(&mut self) {
        if let Some(free_user_data) = self.free_user_data {
            unsafe { free_user_data(self.user_data) };
        }
    }
}

/// Registers a pure, deterministic host function (`Dialect::pure_fn_arc`):
/// its name is the `name_len` bytes of UTF-8 at `name`, its parameter types
/// the `params_len` types in `params`, and its return type `ret`, all copied.
/// `params` may be null when `params_len` is 0. Functions declared under a
/// dialect built from this builder may call it without incurring the `io`
/// effect.
///
/// On success klisp owns `user_data`: when the builder, every dialect built
/// from it, and every compiled function referencing this pure function are
/// freed, klisp calls `free_user_data(user_data)` once (a null
/// `free_user_data` leaves `user_data` to the host). On failure klisp takes
/// nothing and never calls `callback` or `free_user_data`.
///
/// A null `builder`, `callback`, or `ret`, a null `params` with a non-zero
/// `params_len`, an empty or invalid UTF-8 `name`, or an invalid command type
/// returns `KLISP_STATUS_INVALID_ARGUMENT` and registers nothing.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `name` is null or valid for reading `name_len` bytes. `params` is null or
/// valid for reading `params_len` pointers, each null or a live type handle.
/// `ret` is null or a live type handle. `callback` and `free_user_data` are
/// null or functions meeting the `klisp_pure_fn` contract for as long as
/// klisp holds them. `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_pure_fn(
    builder: *mut klisp_dialect_builder,
    name: *const c_char,
    name_len: usize,
    params: *const *const klisp_type,
    params_len: usize,
    ret: *const klisp_type,
    callback: klisp_pure_fn,
    user_data: *mut c_void,
    free_user_data: klisp_user_data_free_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            if callback.is_none() {
                return Err(klisp_error::invalid_argument("callback is null"));
            }
            let name = non_empty(text_arg(name, name_len, "name")?, "name")?.to_string();
            let params = types_arg(params, params_len, "params")?
                .iter()
                .enumerate()
                .map(|(index, param)| command_type(param, &format!("params[{index}]")))
                .collect::<Result<Vec<_>, klisp_error>>()?;
            let ret = command_type(&type_arg(ret, "ret")?, "ret")?;
            let adapter = Arc::new(HostPureAdapter {
                callback,
                user_data,
                free_user_data,
            });
            builder
                .update(|dialect| dialect.pure_fn_arc(CommandSig::new(name, params, ret), adapter));
            Ok(())
        })
    }
}

/// Sets the return value of the active `klisp_pure_fn` call by cloning
/// `value` (the caller still owns and frees `value`). Replaces any outcome
/// previously set on `ctx`.
///
/// A null `ctx` or `value` returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `ctx` is null or the live context passed to the active `klisp_pure_fn`.
/// `value` is null or a live value handle. `out_error` is null or valid for
/// one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pure_call_ctx_set_value(
    ctx: *mut klisp_pure_call_ctx,
    value: *const klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let ctx = handle_arg_mut(ctx, "ctx")?;
            let value = handle_arg(value, "value")?.value().clone();
            ctx.outcome = Some(Ok(value));
            Ok(())
        })
    }
}

/// Reports a body error from the active `klisp_pure_fn` call with the `len`
/// UTF-8 bytes at `message` (copied). Replaces any outcome previously set on
/// `ctx`.
///
/// A null `ctx`, invalid UTF-8, or a null `message` with a non-zero `len`
/// returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `ctx` is null or the live context passed to the active `klisp_pure_fn`.
/// `message` is null or valid for reading `len` bytes. `out_error` is null or
/// valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pure_call_ctx_set_error(
    ctx: *mut klisp_pure_call_ctx,
    message: *const c_char,
    len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let ctx = handle_arg_mut(ctx, "ctx")?;
            let message = text_arg(message, len, "message")?.to_string();
            ctx.outcome = Some(Err(HostPureError::new(message)));
            Ok(())
        })
    }
}

/// Charges `cost` fuel units against the active evaluation
/// (`HostCallContext::charge_fuel`). Writes `true` to `*out_ok` on success;
/// on exhaustion writes `false` and latches a fuel-exhausted error on `ctx`.
///
/// A null `ctx` or `out_ok` returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `ctx` is null or the live context passed to the active `klisp_pure_fn`.
/// `out_ok` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pure_call_ctx_charge_fuel(
    ctx: *mut klisp_pure_call_ctx,
    cost: u64,
    out_ok: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_ok, false, || {
                let ctx = handle_arg_mut(ctx, "ctx")?;
                match ctx.inner_mut().charge_fuel(cost) {
                    Ok(()) => Ok(true),
                    Err(err) => {
                        ctx.budget_error = Some(HostPureError::from(err));
                        Ok(false)
                    }
                }
            })
        })
    }
}

/// Writes the remaining evaluation fuel units to `*out_fuel`
/// (`HostCallContext::fuel_remaining`).
///
/// A null `ctx` or `out_fuel` returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `ctx` is null or the live context passed to the active `klisp_pure_fn`.
/// `out_fuel` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pure_call_ctx_fuel_remaining(
    ctx: *const klisp_pure_call_ctx,
    out_fuel: *mut u64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_fuel, 0, || {
                let ctx = handle_arg(ctx, "ctx")?;
                Ok(ctx.inner().fuel_remaining())
            })
        })
    }
}

/// Charges `bytes` against the active evaluation's heap memory budget
/// (`Budget::charge`). Charges accumulated on `ctx` are released
/// automatically when the callback returns, before the VM charges the
/// returned value's `heap_bytes`. Writes `true` to `*out_ok` on success; on
/// budget exhaustion writes `false` and latches a memory-budget error on `ctx`.
///
/// A null `ctx` or `out_ok` returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `ctx` is null or the live context passed to the active `klisp_pure_fn`.
/// `out_ok` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pure_call_ctx_charge_memory(
    ctx: *mut klisp_pure_call_ctx,
    bytes: usize,
    out_ok: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_ok, false, || {
                let ctx = handle_arg_mut(ctx, "ctx")?;
                match ctx.inner().budget().charge(bytes) {
                    Ok(()) => {
                        ctx.charged_bytes = ctx.charged_bytes.saturating_add(bytes);
                        Ok(true)
                    }
                    Err(err) => {
                        ctx.budget_error = Some(HostPureError::from(err));
                        Ok(false)
                    }
                }
            })
        })
    }
}

/// Polls the active evaluation's cancellation callback and writes the result
/// to `*out_cancelled` (`HostCallContext::is_cancelled`).
///
/// A null `ctx` or `out_cancelled` returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `ctx` is null or the live context passed to the active `klisp_pure_fn`.
/// `out_cancelled` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pure_call_ctx_is_cancelled(
    ctx: *const klisp_pure_call_ctx,
    out_cancelled: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_cancelled, false, || {
                let ctx = handle_arg(ctx, "ctx")?;
                Ok(ctx.inner().is_cancelled())
            })
        })
    }
}

#[cfg(test)]
#[path = "pure_fn_tests.rs"]
mod tests;
