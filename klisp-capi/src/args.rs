use std::ffi::c_char;
use std::slice;

use crate::error::klisp_error;

/// Borrows `len` items from `items`. `items` may be null when `len` is 0.
///
/// # Safety
///
/// When `len` is not 0, `items` is null or valid for reading `len` items
/// that stay alive and unchanged for `'a`.
pub(crate) unsafe fn slice_arg<'a, T>(
    items: *const T,
    len: usize,
    what: &str,
) -> Result<&'a [T], klisp_error> {
    if len == 0 {
        return Ok(&[]);
    }
    if items.is_null() {
        return Err(klisp_error::invalid_argument(format!(
            "{what} is null but its length is {len}"
        )));
    }
    if len > isize::MAX as usize / size_of::<T>().max(1) {
        return Err(klisp_error::invalid_argument(format!(
            "{what} length {len} is too large"
        )));
    }
    Ok(unsafe { slice::from_raw_parts(items, len) })
}

/// Borrows `len` bytes of UTF-8 text from `text`. `text` may be null when
/// `len` is 0.
///
/// # Safety
///
/// As for [`slice_arg`] over bytes.
pub(crate) unsafe fn text_arg<'a>(
    text: *const c_char,
    len: usize,
    what: &str,
) -> Result<&'a str, klisp_error> {
    let bytes = unsafe { slice_arg(text.cast::<u8>(), len, what) }?;
    std::str::from_utf8(bytes)
        .map_err(|_| klisp_error::invalid_argument(format!("{what} is not valid UTF-8")))
}

pub(crate) fn non_empty<'a>(text: &'a str, what: &str) -> Result<&'a str, klisp_error> {
    if text.is_empty() {
        Err(klisp_error::invalid_argument(format!("{what} is empty")))
    } else {
        Ok(text)
    }
}
