use std::ffi::c_void;
use std::ptr;

use super::*;
use crate::dialect::tests::{refused, succeeds};

pub(crate) struct OwnedLimits(pub(crate) *mut klisp_limits);

unsafe impl Send for OwnedLimits {}

unsafe impl Sync for OwnedLimits {}

impl OwnedLimits {
    pub(crate) fn new() -> OwnedLimits {
        let mut limits = ptr::dangling_mut();
        succeeds(|error| unsafe { klisp_limits_new(&mut limits, error) });
        assert!(!limits.is_null());
        OwnedLimits(limits)
    }

    pub(crate) fn ptr(&self) -> *mut klisp_limits {
        self.0
    }

    pub(crate) fn fuel(self, fuel: u64) -> OwnedLimits {
        succeeds(|error| unsafe { klisp_limits_set_fuel(self.0, fuel, error) });
        self
    }

    pub(crate) fn max_depth(self, max_depth: usize) -> OwnedLimits {
        succeeds(|error| unsafe { klisp_limits_set_max_depth(self.0, max_depth, error) });
        self
    }

    pub(crate) fn memory_cap(self, bytes: usize) -> OwnedLimits {
        succeeds(|error| unsafe { klisp_limits_set_memory_cap(self.0, bytes, error) });
        self
    }

    pub(crate) fn cancel(self, cancel: klisp_cancel_fn, user_data: *mut c_void) -> OwnedLimits {
        succeeds(|error| unsafe { klisp_limits_set_cancel(self.0, cancel, user_data, error) });
        self
    }

    pub(crate) fn max_steps(self, max_steps: usize) -> OwnedLimits {
        succeeds(|error| unsafe { klisp_limits_set_max_steps(self.0, max_steps, error) });
        self
    }

    pub(crate) fn budget(
        self,
        charge: klisp_budget_charge_fn,
        release: klisp_budget_release_fn,
        user_data: *mut c_void,
    ) -> OwnedLimits {
        succeeds(|error| unsafe {
            klisp_limits_set_budget(self.0, charge, release, user_data, error)
        });
        self
    }

    fn get(&self) -> &klisp_limits {
        unsafe { &*self.0 }
    }
}

impl Drop for OwnedLimits {
    fn drop(&mut self) {
        unsafe { klisp_limits_free(self.0) };
    }
}

unsafe extern "C" fn never(_: *mut c_void) -> bool {
    false
}

unsafe extern "C" fn grant(_: *mut c_void, _: usize) -> bool {
    true
}

unsafe extern "C" fn give_back(_: *mut c_void, _: usize) {}

#[test]
fn given_the_default_limit_constants_then_they_equal_klisps_defaults() {
    assert_eq!(KLISP_DEFAULT_FUEL, klisp::DEFAULT_FUEL);
    assert_eq!(KLISP_DEFAULT_MAX_DEPTH, klisp::DEFAULT_MAX_DEPTH);
}

#[test]
fn given_the_default_max_steps_constant_then_it_equals_klisps_and_new_limits_hold_it() {
    assert_eq!(KLISP_DEFAULT_MAX_STEPS, klisp::DEFAULT_MAX_STEPS);
    assert_eq!(KLISP_DEFAULT_MAX_STEPS, 16);
    assert_eq!(OwnedLimits::new().get().max_steps, KLISP_DEFAULT_MAX_STEPS);
}

#[test]
fn given_limits_when_max_steps_is_set_then_they_hold_it_and_null_limits_are_refused() {
    assert_eq!(OwnedLimits::new().max_steps(3).get().max_steps, 3);
    let message = refused(|error| unsafe { klisp_limits_set_max_steps(ptr::null_mut(), 1, error) });
    assert_eq!(message, "limits is null");
}

#[test]
fn given_new_limits_then_they_hold_the_defaults_no_cap_and_no_callbacks() {
    let limits = OwnedLimits::new();
    let held = limits.get();
    assert_eq!(held.fuel, KLISP_DEFAULT_FUEL);
    assert_eq!(held.max_depth, KLISP_DEFAULT_MAX_DEPTH);
    assert_eq!(held.memory_cap, usize::MAX);
    assert!(held.cancel.is_none());
    assert!(held.budget.is_none());
}

#[test]
fn given_limits_when_each_setter_runs_then_the_limits_hold_the_new_settings() {
    let mut data = 7u8;
    let user_data: *mut c_void = (&raw mut data).cast();
    let limits = OwnedLimits::new()
        .fuel(42)
        .max_depth(9)
        .memory_cap(4_096)
        .cancel(Some(never), user_data)
        .budget(Some(grant), Some(give_back), user_data);
    let held = limits.get();
    assert_eq!((held.fuel, held.max_depth, held.memory_cap), (42, 9, 4_096));
    assert_eq!(held.cancel.map(|cancel| cancel.user_data), Some(user_data));
    assert_eq!(held.budget.map(|budget| budget.user_data), Some(user_data));
}

#[test]
fn given_callbacks_when_set_to_null_then_they_are_removed() {
    let limits = OwnedLimits::new()
        .cancel(Some(never), ptr::null_mut())
        .budget(Some(grant), Some(give_back), ptr::null_mut())
        .cancel(None, ptr::null_mut())
        .budget(None, None, ptr::null_mut());
    assert!(limits.get().cancel.is_none());
    assert!(limits.get().budget.is_none());
}

#[test]
fn given_a_budget_with_only_one_callback_when_set_then_it_is_refused_and_the_old_budget_stays() {
    let mut data = 1u8;
    let user_data: *mut c_void = (&raw mut data).cast();
    let limits = OwnedLimits::new().budget(Some(grant), Some(give_back), user_data);
    let message = refused(|error| unsafe {
        klisp_limits_set_budget(limits.ptr(), Some(grant), None, ptr::null_mut(), error)
    });
    assert_eq!(
        message,
        "charge and release must both be set or both be null"
    );
    let message = refused(|error| unsafe {
        klisp_limits_set_budget(limits.ptr(), None, Some(give_back), ptr::null_mut(), error)
    });
    assert_eq!(
        message,
        "charge and release must both be set or both be null"
    );
    assert_eq!(
        limits.get().budget.map(|budget| budget.user_data),
        Some(user_data)
    );
}

#[test]
fn given_null_limits_when_each_setter_runs_then_it_is_refused() {
    let null = ptr::null_mut();
    let messages = [
        refused(|error| unsafe { klisp_limits_set_fuel(null, 1, error) }),
        refused(|error| unsafe { klisp_limits_set_max_depth(null, 1, error) }),
        refused(|error| unsafe { klisp_limits_set_max_pipe_operators(null, 1, error) }),
        refused(|error| unsafe { klisp_limits_set_memory_cap(null, 1, error) }),
        refused(|error| unsafe { klisp_limits_set_cancel(null, Some(never), null.cast(), error) }),
        refused(|error| unsafe {
            klisp_limits_set_budget(null, Some(grant), Some(give_back), null.cast(), error)
        }),
    ];
    assert!(messages.iter().all(|message| message == "limits is null"));
}

#[test]
fn given_limits_when_max_pipe_operators_is_set_then_it_updates_the_limit() {
    let limits = OwnedLimits::new();
    assert_eq!(
        limits.get().max_pipe_operators,
        KLISP_DEFAULT_MAX_PIPE_OPERATORS
    );
    succeeds(|error| unsafe { klisp_limits_set_max_pipe_operators(limits.ptr(), 32, error) });
    assert_eq!(limits.get().max_pipe_operators, 32);
}

#[test]
fn given_a_null_output_when_creating_limits_then_it_is_refused_and_null_frees_nothing() {
    let message = refused(|error| unsafe { klisp_limits_new(ptr::null_mut(), error) });
    assert_eq!(message, "an output pointer is null");
    unsafe { klisp_limits_free(ptr::null_mut()) };
}
