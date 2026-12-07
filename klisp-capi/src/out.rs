use std::ffi::c_char;
use std::ptr;

use crate::error::klisp_error;

pub(crate) unsafe fn write_if_present<T>(out: *mut T, value: T) {
    if !out.is_null() {
        unsafe { out.write(value) };
    }
}

pub(crate) fn null_output() -> klisp_error {
    klisp_error::invalid_argument("an output pointer is null")
}

/// Clears `*out` to `cleared`, then runs `body` and writes its result.
///
/// # Safety
///
/// `out` is null or valid for writing one `T`.
pub(crate) unsafe fn fill<T>(
    out: *mut T,
    cleared: T,
    body: impl FnOnce() -> Result<T, klisp_error>,
) -> Result<(), klisp_error> {
    if out.is_null() {
        return Err(null_output());
    }
    unsafe { out.write(cleared) };
    let value = body()?;
    unsafe { out.write(value) };
    Ok(())
}

/// Clears both non-null outputs, then runs `body` and writes its two results.
///
/// # Safety
///
/// `out_a` and `out_b` are null or valid for writing one value each.
pub(crate) unsafe fn fill_pair<A, B>(
    out_a: *mut A,
    out_b: *mut B,
    cleared: (A, B),
    body: impl FnOnce() -> Result<(A, B), klisp_error>,
) -> Result<(), klisp_error> {
    let (cleared_a, cleared_b) = cleared;
    unsafe {
        write_if_present(out_a, cleared_a);
        write_if_present(out_b, cleared_b);
    }
    if out_a.is_null() || out_b.is_null() {
        return Err(null_output());
    }
    let (a, b) = body()?;
    unsafe {
        out_a.write(a);
        out_b.write(b);
    }
    Ok(())
}

/// Writes a UTF-8 view of the text `body` borrows to `*out_text` and its
/// byte length to `*out_len`, or `NULL` and 0 on failure.
///
/// # Safety
///
/// `out_text` and `out_len` are null or valid for one write each, and the
/// text `body` returns outlives every read the caller makes of the view.
pub(crate) unsafe fn fill_text<'a>(
    out_text: *mut *const c_char,
    out_len: *mut usize,
    body: impl FnOnce() -> Result<&'a str, klisp_error>,
) -> Result<(), klisp_error> {
    unsafe {
        fill_pair(out_text, out_len, (ptr::null(), 0), || {
            body().map(|text| (text.as_ptr().cast(), text.len()))
        })
    }
}
