use std::ffi::c_char;
use std::ptr;

use crate::guard::value_guard;
use crate::out::write_if_present;
use crate::status::{
    KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK, KLISP_STATUS_PANIC, klisp_status,
};

pub(crate) struct NulText(String);

impl NulText {
    pub(crate) fn new(text: impl Into<String>) -> NulText {
        let mut text = text.into();
        text.push('\0');
        NulText(text)
    }

    pub(crate) fn as_ptr(&self) -> *const c_char {
        self.0.as_ptr().cast()
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len() - 1
    }

    #[cfg(any(test, feature = "include"))]
    pub(crate) fn as_str(&self) -> &str {
        &self.0[..self.len()]
    }
}

/// Writes the view of the text `pick` selects from `*handle` to `*out_text`
/// and `*out_len`, or `NULL` and 0 when it selects none. Returns
/// `KLISP_STATUS_INVALID_ARGUMENT`, clearing the non-null outputs, when any
/// argument is null.
///
/// # Safety
///
/// `handle` is null or points to a live `T`. `out_text` and `out_len` are
/// null or valid for one write each.
pub(crate) unsafe fn get_text<T>(
    handle: *const T,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    pick: fn(&T) -> Option<&NulText>,
) -> klisp_status {
    let handle = unsafe { handle.as_ref() };
    let (status, text) = match handle {
        Some(handle) if !out_text.is_null() && !out_len.is_null() => {
            (KLISP_STATUS_OK, pick(handle))
        }
        _ => (KLISP_STATUS_INVALID_ARGUMENT, None),
    };
    unsafe {
        write_if_present(out_text, text.map_or(ptr::null(), NulText::as_ptr));
        write_if_present(out_len, text.map_or(0, NulText::len));
    }
    status
}

/// Owned UTF-8 text returned by a klisp call, such as `klisp_value_to_edn`.
/// Opaque. The caller owns it and frees it with `klisp_string_free`; read it
/// with `klisp_string_get_text`. It is immutable, so threads may read one
/// handle concurrently; freeing it must not race with a read.
#[allow(non_camel_case_types)]
pub struct klisp_string(NulText);

impl klisp_string {
    pub(crate) fn into_raw(text: String) -> *mut klisp_string {
        Box::into_raw(Box::new(klisp_string(NulText::new(text))))
    }
}

/// Writes the string's UTF-8 text to `*out_text` and its length in bytes to
/// `*out_len`. The text is borrowed from `string` and lives until
/// `klisp_string_free(string)`. A NUL byte follows the text, so it also
/// reads as a C string, but the length is authoritative. Returns
/// `KLISP_STATUS_INVALID_ARGUMENT`, writing `NULL` and 0 to the non-null
/// outputs, when any argument is null.
///
/// # Safety
///
/// `string` is null or a live handle from this library. `out_text` and
/// `out_len` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_string_get_text(
    string: *const klisp_string,
    out_text: *mut *const c_char,
    out_len: *mut usize,
) -> klisp_status {
    value_guard(KLISP_STATUS_PANIC, || unsafe {
        get_text(string, out_text, out_len, |string| Some(&string.0))
    })
}

/// Frees a string and the text borrowed from it. Null is a no-op.
///
/// # Safety
///
/// `string` is null or a handle from this library that is not freed again
/// and not read after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_string_free(string: *mut klisp_string) {
    value_guard((), || {
        if !string.is_null() {
            drop(unsafe { Box::from_raw(string) });
        }
    })
}
