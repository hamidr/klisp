use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;

use klisp::ChainLimits;
use klisp::{Budget, BudgetExceeded, Limits};

use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::handle_arg_mut;
use crate::out::fill;
use crate::status::klisp_status;

/// The fuel a new `klisp_limits` grants a call, klisp's `DEFAULT_FUEL`.
pub const KLISP_DEFAULT_FUEL: u64 = 1_000_000;

/// The non-tail recursion depth a new `klisp_limits` allows, klisp's
/// `DEFAULT_MAX_DEPTH`.
pub const KLISP_DEFAULT_MAX_DEPTH: usize = 250;

/// The io commands a new `klisp_limits` lets one chain of steps issue,
/// klisp's `DEFAULT_MAX_STEPS` (`io` feature).
pub const KLISP_DEFAULT_MAX_STEPS: usize = 16;

/// The expanded pipe operator cap a new `klisp_limits` enforces, klisp's
/// `DEFAULT_MAX_PIPE_OPERATORS` (`pipe` feature).
pub const KLISP_DEFAULT_MAX_PIPE_OPERATORS: usize = 16_384;

/// A cancel check: called with the `user_data` given to
/// `klisp_limits_set_cancel` every few thousand evaluation steps of a call;
/// returning `true` stops the call with `KLISP_CALL_ERROR_CANCELLED`. It
/// runs only on the thread that called `klisp_compiled_fn_call` or a
/// `klisp_compiled_fn_step*` call, during that call, and must not unwind. It may call klisp functions, including
/// `klisp_compiled_fn_call` under other limits, but must not change the
/// limits the outer call uses.
#[allow(non_camel_case_types)]
pub type klisp_cancel_fn = Option<unsafe extern "C" fn(user_data: *mut c_void) -> bool>;

/// A memory budget's charge: called with the budget's `user_data` before a
/// call allocates `bytes` of heap; returning `true` grants them and `false`
/// stops the call with `KLISP_CALL_ERROR_MEMORY`. A refused charge is not
/// released later. Same thread and reentry rules as `klisp_cancel_fn`.
#[allow(non_camel_case_types)]
pub type klisp_budget_charge_fn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, bytes: usize) -> bool>;

/// A memory budget's release: called with the budget's `user_data` when a
/// call gives back `bytes` it was granted. By the time a call or step
/// returns, every granted byte has been released.
/// Same thread and reentry rules as `klisp_cancel_fn`.
#[allow(non_camel_case_types)]
pub type klisp_budget_release_fn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, bytes: usize)>;

#[derive(Clone, Copy)]
struct HostCancel {
    cancel: unsafe extern "C" fn(*mut c_void) -> bool,
    user_data: *mut c_void,
}

#[derive(Clone, Copy)]
struct HostBudget {
    charge: unsafe extern "C" fn(*mut c_void, usize) -> bool,
    release: unsafe extern "C" fn(*mut c_void, usize),
    user_data: *mut c_void,
}

/// What `klisp_compiled_fn_call` and the `klisp_compiled_fn_step*` calls
/// run under: fuel, recursion depth, a built-in memory cap, optional cancel
/// and memory budget callbacks, and for steps the io command limit of a
/// chain (`klisp_limits_set_max_steps`). Opaque and mutable. Create one with `klisp_limits_new`, change it with
/// the `klisp_limits_set_*` setters, pass it to any number of calls and
/// free it with `klisp_limits_free`.
///
/// Thread rules: a setter or `klisp_limits_free` must not race with any
/// other use of the same handle. Calls and steps only read the handle,
/// and each counts its memory cap afresh, so calls on several
/// threads may share one handle when its callbacks are safe to run
/// concurrently with the same `user_data`; otherwise use one handle per
/// thread. Callbacks run only on the thread that made the call or step,
/// during it.
///
/// The limits borrow each callback's `user_data`: klisp never frees it, so
/// it needs no destructor; the host keeps it valid while a call may use it
/// and releases it after the last such call returns.
#[allow(non_camel_case_types)]
pub struct klisp_limits {
    fuel: u64,
    max_depth: usize,
    max_pipe_operators: usize,
    memory_cap: usize,
    cancel: Option<HostCancel>,
    budget: Option<HostBudget>,
    max_steps: usize,
}

impl Default for klisp_limits {
    fn default() -> klisp_limits {
        klisp_limits {
            fuel: KLISP_DEFAULT_FUEL,
            max_depth: KLISP_DEFAULT_MAX_DEPTH,
            max_pipe_operators: KLISP_DEFAULT_MAX_PIPE_OPERATORS,
            memory_cap: usize::MAX,
            cancel: None,
            budget: None,
            max_steps: KLISP_DEFAULT_MAX_STEPS,
        }
    }
}

impl klisp_limits {
    /// Runs `call` under klisp `Limits` built from these settings, with a
    /// fresh memory cap count.
    pub(crate) fn apply<R>(&self, call: impl FnOnce(&Limits<'_>) -> R) -> R {
        let cancel = || self.cancel.is_some_and(|host| host.cancelled());
        let mut limits = Limits::unbounded(self.fuel)
            .with_max_depth(self.max_depth)
            .with_max_pipe_operators(self.max_pipe_operators);
        if self.cancel.is_some() {
            limits = limits.with_cancel(&cancel);
        }
        let budget;
        if self.memory_cap != usize::MAX || self.budget.is_some() {
            budget = CallBudget {
                cap: ByteCap::new(self.memory_cap),
                host: self.budget,
            };
            limits = limits.with_budget(&budget);
        }
        call(&limits)
    }

    /// Runs `step` under klisp `ChainLimits` built from these settings,
    /// with `fuel_spent` counted against the fuel as already used by the
    /// chain's earlier steps.
    pub(crate) fn apply_chain<R>(
        &self,
        fuel_spent: u64,
        step: impl FnOnce(&ChainLimits<'_>) -> R,
    ) -> R {
        self.apply(|limits| {
            step(
                &ChainLimits::new(*limits)
                    .with_max_steps(self.max_steps)
                    .with_fuel_spent(fuel_spent),
            )
        })
    }
}

impl HostCancel {
    fn cancelled(self) -> bool {
        unsafe { (self.cancel)(self.user_data) }
    }
}

impl Budget for HostBudget {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        if unsafe { (self.charge)(self.user_data, bytes) } {
            Ok(())
        } else {
            Err(BudgetExceeded)
        }
    }

    fn release(&self, bytes: usize) {
        unsafe { (self.release)(self.user_data, bytes) }
    }
}

struct ByteCap {
    cap: usize,
    used: Cell<usize>,
}

impl ByteCap {
    fn new(cap: usize) -> ByteCap {
        ByteCap {
            cap,
            used: Cell::new(0),
        }
    }
}

impl Budget for ByteCap {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        let next = self.used.get().saturating_add(bytes);
        if next > self.cap {
            return Err(BudgetExceeded);
        }
        self.used.set(next);
        Ok(())
    }

    fn release(&self, bytes: usize) {
        self.used.set(self.used.get().saturating_sub(bytes));
    }
}

/// One call's memory accounting: the built-in cap first, then the host
/// budget for the bytes the cap grants.
struct CallBudget {
    cap: ByteCap,
    host: Option<HostBudget>,
}

impl Budget for CallBudget {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        self.cap.charge(bytes)?;
        let host = self.host.as_ref().map_or(Ok(()), |host| host.charge(bytes));
        if host.is_err() {
            self.cap.release(bytes);
        }
        host
    }

    fn release(&self, bytes: usize) {
        self.cap.release(bytes);
        if let Some(host) = &self.host {
            host.release(bytes);
        }
    }
}

/// Borrows the limits behind a handle for a change, refusing null.
///
/// # Safety
///
/// `limits` is null or points to live limits no other call uses meanwhile.
unsafe fn change_limits(
    limits: *mut klisp_limits,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce(&mut klisp_limits) -> Result<(), klisp_error>,
) -> klisp_status {
    unsafe { status_guard(out_error, || body(handle_arg_mut(limits, "limits")?)) }
}

/// Creates limits with `KLISP_DEFAULT_FUEL`, `KLISP_DEFAULT_MAX_DEPTH`, no
/// memory cap, no cancel check, no memory budget and, with `io`,
/// `KLISP_DEFAULT_MAX_STEPS`: what `klisp_compiled_fn_call` and the
/// `klisp_compiled_fn_step*` calls use when given `NULL` limits. Writes them to
/// `*out_limits`; the caller frees them with `klisp_limits_free`.
///
/// # Safety
///
/// `out_limits` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_limits_new(
    out_limits: *mut *mut klisp_limits,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_limits, ptr::null_mut(), || {
                Ok(Box::into_raw(Box::new(klisp_limits::default())))
            })
        })
    }
}

/// Frees limits. Callback `user_data` stays with the host. Null is a no-op.
///
/// # Safety
///
/// `limits` is null or a handle from this library that is not freed again
/// and not used after this call, nor by a call still running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_limits_free(limits: *mut klisp_limits) {
    value_guard((), || {
        if !limits.is_null() {
            drop(unsafe { Box::from_raw(limits) });
        }
    })
}

/// Sets the evaluation steps a call may take; a call that runs out fails
/// with `KLISP_CALL_ERROR_FUEL`. Zero is accepted and stops every call
/// that takes a step. Like every `klisp_limits_set_*` setter: a null
/// `limits` returns `KLISP_STATUS_INVALID_ARGUMENT`, and `*out_error`
/// receives a new `klisp_error` on failure and `NULL` on success when
/// `out_error` is not null.
///
/// # Safety
///
/// `limits` is null or a live limits handle no other call uses meanwhile.
/// `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_limits_set_fuel(
    limits: *mut klisp_limits,
    fuel: u64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_limits(limits, out_error, |limits| {
            limits.fuel = fuel;
            Ok(())
        })
    }
}

/// Sets the deepest non-tail recursion a call may reach; a deeper call
/// fails with `KLISP_CALL_ERROR_BODY` and the message `recursion too deep`.
/// Tail calls do not count.
///
/// # Safety
///
/// As for `klisp_limits_set_fuel`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_limits_set_max_depth(
    limits: *mut klisp_limits,
    max_depth: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_limits(limits, out_error, |limits| {
            limits.max_depth = max_depth;
            Ok(())
        })
    }
}

/// Sets the maximum expanded pipe operator count permitted while building
/// pipes during a call or step.
///
/// # Safety
///
/// As for `klisp_limits_set_fuel`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_limits_set_max_pipe_operators(
    limits: *mut klisp_limits,
    max_operators: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_limits(limits, out_error, |limits| {
            limits.max_pipe_operators = max_operators;
            Ok(())
        })
    }
}

/// Sets the built-in memory cap: a call may hold at most `bytes` of heap
/// its evaluation allocates at once, counted by klisp without calling the
/// host; past it the call fails with `KLISP_CALL_ERROR_MEMORY`. Each call
/// counts from zero. `SIZE_MAX`, the value of new limits, means no cap. The
/// cap and a memory budget callback both apply: an allocation must fit
/// the cap first, and the budget is charged only for bytes the cap grants.
///
/// # Safety
///
/// As for `klisp_limits_set_fuel`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_limits_set_memory_cap(
    limits: *mut klisp_limits,
    bytes: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_limits(limits, out_error, |limits| {
            limits.memory_cap = bytes;
            Ok(())
        })
    }
}

/// Sets the io commands one chain of steps may issue, counted by journal
/// index: a step that reaches command `max_steps` fails with
/// `KLISP_CALL_ERROR_STEPS`. New limits hold `KLISP_DEFAULT_MAX_STEPS`;
/// `klisp_compiled_fn_call` ignores it (`io` feature).
///
/// # Safety
///
/// As for `klisp_limits_set_fuel`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_limits_set_max_steps(
    limits: *mut klisp_limits,
    max_steps: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_limits(limits, out_error, |limits| {
            limits.max_steps = max_steps;
            Ok(())
        })
    }
}

/// Sets the cancel check (see `klisp_cancel_fn`), replacing any set
/// before; a null `cancel` removes it. klisp borrows `user_data` and never
/// frees it.
///
/// # Safety
///
/// As for `klisp_limits_set_fuel`. `cancel` is null or a function meeting
/// the `klisp_cancel_fn` contract with `user_data` for as long as these
/// limits are used.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_limits_set_cancel(
    limits: *mut klisp_limits,
    cancel: klisp_cancel_fn,
    user_data: *mut c_void,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_limits(limits, out_error, |limits| {
            limits.cancel = cancel.map(|cancel| HostCancel { cancel, user_data });
            Ok(())
        })
    }
}

/// Sets the memory budget callbacks (see `klisp_budget_charge_fn` and
/// `klisp_budget_release_fn`), replacing any set before; both null removes
/// it. Exactly one null returns `KLISP_STATUS_INVALID_ARGUMENT` and leaves
/// the limits unchanged. The budget applies with the built-in memory cap
/// (see `klisp_limits_set_memory_cap`). klisp borrows `user_data` and never
/// frees it.
///
/// # Safety
///
/// As for `klisp_limits_set_fuel`. `charge` and `release` are null or
/// functions meeting their contracts with `user_data` for as long as these
/// limits are used.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_limits_set_budget(
    limits: *mut klisp_limits,
    charge: klisp_budget_charge_fn,
    release: klisp_budget_release_fn,
    user_data: *mut c_void,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_limits(limits, out_error, |limits| {
            limits.budget = match (charge, release) {
                (Some(charge), Some(release)) => Some(HostBudget {
                    charge,
                    release,
                    user_data,
                }),
                (None, None) => None,
                _ => {
                    return Err(klisp_error::invalid_argument(
                        "charge and release must both be set or both be null",
                    ));
                }
            };
            Ok(())
        })
    }
}

#[cfg(test)]
#[path = "limits_tests.rs"]
pub(crate) mod tests;
