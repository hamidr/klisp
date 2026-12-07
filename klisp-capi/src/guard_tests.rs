use std::panic::{self, AssertUnwindSafe, catch_unwind, panic_any};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use super::*;
use crate::error::{KLISP_ERROR_KIND_INVALID_ARGUMENT, KLISP_ERROR_KIND_PANIC, klisp_error_free};
use crate::{KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_PANIC};

struct PanicsOnDrop;

impl Drop for PanicsOnDrop {
    fn drop(&mut self) {
        panic!("payload drop panicked");
    }
}

struct GuardsOnDrop(Arc<AtomicUsize>);

impl Drop for GuardsOnDrop {
    fn drop(&mut self) {
        let ran = value_guard(false, || thread::panicking() && inside_guard());
        if ran {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn take_error(out_error: *mut klisp_error) -> Box<klisp_error> {
    assert!(!out_error.is_null(), "expected an error handle");
    unsafe { Box::from_raw(out_error) }
}

#[test]
fn given_a_thread_that_is_unwinding_when_a_guard_is_entered_then_it_runs_its_body() {
    let ran = Arc::new(AtomicUsize::new(0));
    let guard_on_drop = GuardsOnDrop(Arc::clone(&ran));
    let unwound = catch_unwind(AssertUnwindSafe(move || {
        let _held = guard_on_drop;
        panic!("unwinding");
    }));
    assert!(unwound.is_err());
    assert_eq!(ran.load(Ordering::SeqCst), 1);
    assert!(!inside_guard());
}

#[test]
fn given_a_panicking_body_when_value_guarded_then_the_fallback_is_returned() {
    assert_eq!(value_guard(7_u32, || panic!("forced panic")), 7);
}

#[test]
fn given_a_returning_body_when_value_guarded_then_its_value_is_returned() {
    assert_eq!(value_guard(7_u32, || 3), 3);
}

#[test]
fn given_a_panic_payload_whose_drop_panics_when_value_guarded_then_the_fallback_is_returned() {
    let escaped = catch_unwind(|| value_guard(7_u32, || panic_any(PanicsOnDrop)));
    assert_eq!(escaped.ok(), Some(7));
}

#[test]
fn given_an_ok_body_when_status_guarded_then_ok_is_returned_and_null_is_written() {
    let mut out_error = ptr::dangling_mut::<klisp_error>();
    let status = unsafe { status_guard(&mut out_error, || Ok(())) };
    assert_eq!(status, KLISP_STATUS_OK);
    assert!(out_error.is_null());
}

#[test]
fn given_a_failing_body_when_status_guarded_then_the_kind_status_and_the_error_are_returned() {
    let mut out_error = ptr::null_mut();
    let status = unsafe {
        status_guard(&mut out_error, || {
            Err(klisp_error::invalid_argument("dialect is null"))
        })
    };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    let error = take_error(out_error);
    assert_eq!(error.status(), KLISP_ERROR_KIND_INVALID_ARGUMENT);
}

#[test]
fn given_a_null_out_param_when_a_status_guarded_body_fails_then_only_the_status_is_returned() {
    let status = unsafe {
        status_guard(ptr::null_mut(), || {
            Err(klisp_error::invalid_argument("dialect is null"))
        })
    };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
}

#[test]
fn given_a_panicking_body_when_status_guarded_then_a_panic_error_carries_the_panic_text() {
    let mut out_error = ptr::null_mut();
    let status = unsafe {
        status_guard(&mut out_error, || -> Result<(), klisp_error> {
            panic!("forced {}", "panic")
        })
    };
    assert_eq!(status, KLISP_STATUS_PANIC);
    let error = take_error(out_error);
    assert_eq!(error.status(), KLISP_ERROR_KIND_PANIC);
    assert_eq!(error.message_text(), "forced panic");
}

#[test]
fn given_a_static_text_panic_when_status_guarded_then_the_error_carries_that_text() {
    let mut out_error = ptr::null_mut();
    unsafe {
        status_guard(&mut out_error, || -> Result<(), klisp_error> {
            panic!("static text")
        })
    };
    assert_eq!(take_error(out_error).message_text(), "static text");
}

#[test]
fn given_a_non_text_panic_payload_when_status_guarded_then_the_error_says_so() {
    let mut out_error = ptr::null_mut();
    let status = unsafe {
        status_guard(&mut out_error, || -> Result<(), klisp_error> {
            panic_any(42_u8)
        })
    };
    assert_eq!(status, KLISP_STATUS_PANIC);
    assert_eq!(
        take_error(out_error).message_text(),
        "panic with a non-text payload"
    );
}

#[test]
fn given_a_null_out_param_when_a_status_guarded_body_panics_then_panic_is_returned() {
    let status = unsafe {
        status_guard(ptr::null_mut(), || -> Result<(), klisp_error> {
            panic!("forced panic")
        })
    };
    assert_eq!(status, KLISP_STATUS_PANIC);
}

#[test]
fn given_a_written_error_when_freed_through_the_c_api_then_it_is_released() {
    let mut out_error = ptr::null_mut();
    unsafe {
        status_guard(&mut out_error, || Err(klisp_error::invalid_argument("x")));
        klisp_error_free(out_error);
    }
}

#[test]
fn given_nested_guards_when_each_returns_then_the_thread_is_inside_a_guard_only_meanwhile() {
    assert!(!inside_guard());
    let depths = value_guard((false, false, false), || {
        let outer = inside_guard();
        let inner = value_guard(false, inside_guard);
        (outer, inner, inside_guard())
    });
    assert_eq!(depths, (true, true, true));
    assert!(!inside_guard());
}

#[test]
fn given_a_guarded_panic_when_the_guard_returns_then_the_thread_is_no_longer_inside_a_guard() {
    value_guard((), || panic!("forced panic"));
    assert!(!inside_guard());
}

#[test]
fn given_a_host_panic_hook_when_panics_happen_outside_and_inside_a_guard_then_only_the_outside_one_reaches_it()
 {
    install_quiet_hook();
    let this_thread = thread::current().id();
    let seen = Arc::new(AtomicUsize::new(0));
    let previous: Arc<dyn Fn(&panic::PanicHookInfo<'_>) + Send + Sync> =
        Arc::from(panic::take_hook());
    let host_previous = Arc::clone(&previous);
    let host_seen = Arc::clone(&seen);
    panic::set_hook(Box::new(move |info| {
        if thread::current().id() == this_thread {
            host_seen.fetch_add(1, Ordering::SeqCst);
        } else {
            host_previous(info);
        }
    }));
    chain_quiet_hook();

    let _ = catch_unwind(AssertUnwindSafe(|| panic!("host panic")));
    let after_host_panic = seen.load(Ordering::SeqCst);
    value_guard((), || panic!("klisp panic"));
    let after_klisp_panic = seen.load(Ordering::SeqCst);

    panic::set_hook(Box::new(move |info| previous(info)));
    assert_eq!((after_host_panic, after_klisp_panic), (1, 1));
}
