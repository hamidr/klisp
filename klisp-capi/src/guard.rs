use std::any::Any;
use std::cell::Cell;
use std::panic::{self, AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::Once;
use std::thread;

use crate::error::klisp_error;
use crate::{KLISP_STATUS_OK, klisp_status};

thread_local! {
    static GUARD_DEPTH: Cell<u32> = const { Cell::new(0) };
}

static QUIET_HOOK: Once = Once::new();

struct GuardScope {
    counted: bool,
}

impl GuardScope {
    fn enter() -> GuardScope {
        install_quiet_hook();
        let counted = GUARD_DEPTH
            .try_with(|depth| depth.set(depth.get() + 1))
            .is_ok();
        GuardScope { counted }
    }
}

impl Drop for GuardScope {
    fn drop(&mut self) {
        if self.counted {
            let _ = GUARD_DEPTH.try_with(|depth| depth.set(depth.get() - 1));
        }
    }
}

fn inside_guard() -> bool {
    GUARD_DEPTH
        .try_with(|depth| depth.get() > 0)
        .unwrap_or(false)
}

fn install_quiet_hook() {
    if !thread::panicking() {
        QUIET_HOOK.call_once(chain_quiet_hook);
    }
}

fn chain_quiet_hook() {
    let host_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if !inside_guard() {
            host_hook(info);
        }
    }));
}

fn panic_text(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| text.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic with a non-text payload".to_string())
}

fn drop_payload(payload: Box<dyn Any + Send>) {
    if let Err(nested) = catch_unwind(AssertUnwindSafe(move || drop(payload))) {
        std::mem::forget(nested);
    }
}

fn catch_panic<T>(body: impl FnOnce() -> T) -> Result<T, String> {
    let _scope = GuardScope::enter();
    catch_unwind(AssertUnwindSafe(body)).map_err(|payload| {
        let text = panic_text(&*payload);
        drop_payload(payload);
        text
    })
}

pub(crate) fn value_guard<T>(on_panic: T, body: impl FnOnce() -> T) -> T {
    catch_panic(body).unwrap_or(on_panic)
}

/// Runs a fallible entry point's body under the panic guard and reports the
/// outcome the C way: returns `KLISP_STATUS_OK`, the failing error's kind, or
/// `KLISP_STATUS_PANIC`, and writes the error (or null on success) to
/// `*out_error` when `out_error` is not null.
///
/// # Safety
///
/// `out_error` is null or valid for writing one pointer.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "first used by the value handle entry points")
)]
pub(crate) unsafe fn status_guard(
    out_error: *mut *mut klisp_error,
    body: impl FnOnce() -> Result<(), klisp_error>,
) -> klisp_status {
    let error = match catch_panic(body) {
        Ok(Ok(())) => None,
        Ok(Err(error)) => Some(error),
        Err(text) => Some(klisp_error::panic(text)),
    };
    let status = error.as_ref().map_or(KLISP_STATUS_OK, klisp_error::status);
    if !out_error.is_null() {
        let handle = error.map_or(ptr::null_mut(), |error| Box::into_raw(Box::new(error)));
        unsafe { out_error.write(handle) };
    }
    status
}

#[cfg(test)]
#[path = "guard_tests.rs"]
mod tests;
