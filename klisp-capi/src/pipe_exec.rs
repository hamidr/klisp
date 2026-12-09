use std::ptr;

use klisp::ChainLimits;

use crate::compiled_fn::klisp_compiled_fn;
use crate::error::klisp_error;
use crate::guard::status_guard;
use crate::handle::handle_arg;
use crate::journal::klisp_journal;
use crate::limits::klisp_limits;
use crate::out::{fill, write_if_present};
use crate::pipe::klisp_func;
use crate::status::klisp_status;
use crate::step_outcome::klisp_step_outcome;
use crate::value::{klisp_value, values_arg};

/// Writes `true` to `*out_has_effects` when `func` has a non-empty effect row
/// (`io` or `fail`) under `function` (`CompiledFn::func_has_effects`, `pipe`
/// feature).
///
/// # Safety
///
/// `function` is null or a live `klisp_compiled_fn` handle. `func` is null or
/// a live `klisp_func` handle. `out_has_effects` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_func_has_effects(
    function: *const klisp_compiled_fn,
    func: *const klisp_func,
    out_has_effects: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_has_effects, false, || {
                let function = handle_arg(function, "function")?.function();
                let func = handle_arg(func, "func")?.func();
                Ok(function.func_has_effects(func))
            })
        })
    }
}

/// Invokes a captured pure `klisp_func` with `len` argument values under
/// `limits` (`CompiledFn::apply_func`, `pipe` feature).
///
/// # Safety
///
/// `function` is null or a live `klisp_compiled_fn` handle. `func` is null or
/// a live `klisp_func` handle. When `len` is not 0, `args` is null or valid
/// for reading `len` pointers, each null or a live value handle. `limits` is
/// null or a live limits handle. `out_result`, `out_fuel_used` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_apply_func(
    function: *const klisp_compiled_fn,
    func: *const klisp_func,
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
                let func = handle_arg(func, "func")?.func();
                let args = values_arg(args, len, "args")?;
                let run = |limits: &klisp::Limits<'_>| function.apply_func(func, &args, limits);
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

/// Steps a captured effectful `klisp_func` with `len` argument values against
/// `journal` under `limits` (`CompiledFn::step_func`, `pipe` feature).
///
/// # Safety
///
/// `function`, `func`, and `journal` are null or live handles. When `len` is
/// not 0, `args` is null or valid for reading `len` pointers. `limits` is null
/// or a live limits handle. `out_outcome`, `out_fuel_used` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_step_func(
    function: *const klisp_compiled_fn,
    func: *const klisp_func,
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
        status_guard(out_error, || {
            write_if_present(out_fuel_used, 0);
            fill(out_outcome, ptr::null_mut(), || {
                let function = handle_arg(function, "function")?.function();
                let func = handle_arg(func, "func")?.func();
                let args = values_arg(args, len, "args")?;
                let journal = handle_arg(journal, "journal")?.journal();
                let run =
                    |limits: &ChainLimits<'_>| function.step_func(func, &args, journal, limits);
                let outcome = match limits.as_ref() {
                    Some(limits) => limits.apply_chain(fuel_spent, run),
                    None => klisp_limits::default().apply_chain(fuel_spent, run),
                };
                write_if_present(out_fuel_used, outcome.fuel_used);
                Ok(klisp_step_outcome::into_raw(outcome.result?))
            })
        })
    }
}
