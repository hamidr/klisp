use std::ffi::c_char;

use crate::error::klisp_error;
use crate::guard::status_guard;
use crate::out::{fill, fill_text};
use crate::status::klisp_status;

/// Borrows the object behind a handle, refusing null as `{what} is null`.
///
/// # Safety
///
/// `handle` is null or points to a live `H` that stays alive for `'a`.
pub(crate) unsafe fn handle_arg<'a, H>(handle: *const H, what: &str) -> Result<&'a H, klisp_error> {
    unsafe { handle.as_ref() }
        .ok_or_else(|| klisp_error::invalid_argument(format!("{what} is null")))
}

/// Borrows the object behind a handle for a change, refusing null as
/// `{what} is null`.
///
/// # Safety
///
/// `handle` is null or points to a live `H` that no other call uses for `'a`.
pub(crate) unsafe fn handle_arg_mut<'a, H>(
    handle: *mut H,
    what: &str,
) -> Result<&'a mut H, klisp_error> {
    unsafe { handle.as_mut() }
        .ok_or_else(|| klisp_error::invalid_argument(format!("{what} is null")))
}

/// Unwraps item `index` of a sequence of length `len`, refusing an index
/// past the end.
pub(crate) fn at<T>(item: Option<T>, index: usize, len: usize) -> Result<T, klisp_error> {
    item.ok_or_else(|| {
        klisp_error::invalid_argument(format!("index {index} is out of range for length {len}"))
    })
}

/// Reads one output from the object behind `handle` under the status guard.
///
/// # Safety
///
/// `handle` is null or points to a live `H`. `out` and `out_error` are null
/// or valid for one write each.
pub(crate) unsafe fn read<H, T>(
    handle: *const H,
    what: &str,
    out: *mut T,
    cleared: T,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce(&H) -> Result<T, klisp_error>,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out, cleared, || body(handle_arg(handle, what)?))
        })
    }
}

/// Reads a text view borrowed from the object behind `handle`.
///
/// # Safety
///
/// As for [`read`], over both text outputs; the view lives as long as the
/// object.
pub(crate) unsafe fn read_text<'a, H: 'a>(
    handle: *const H,
    what: &str,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce(&'a H) -> Result<&'a str, klisp_error>,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill_text(out_text, out_len, || body(handle_arg(handle, what)?))
        })
    }
}
