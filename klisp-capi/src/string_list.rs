use std::ffi::c_char;
use std::ptr;

use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::{at, read, read_text};
use crate::out::fill;
use crate::status::klisp_status;
use crate::string::NulText;

/// An owned, ordered list of UTF-8 texts returned by a klisp call, such as
/// `klisp_free_symbols` or `klisp_builtin_names`. Opaque and read-only. The
/// caller owns it and frees it with `klisp_string_list_free`; read it with
/// `klisp_string_list_get_count` and `klisp_string_list_get_item`. Threads
/// may read one handle concurrently; freeing it must not race with a read.
#[allow(non_camel_case_types)]
pub struct klisp_string_list {
    items: Vec<NulText>,
}

impl klisp_string_list {
    pub(crate) fn into_raw<S: Into<String>>(
        items: impl IntoIterator<Item = S>,
    ) -> *mut klisp_string_list {
        let items = items.into_iter().map(NulText::new).collect();
        Box::into_raw(Box::new(klisp_string_list { items }))
    }
}

/// Runs `body` under the status guard and writes the texts it lists to
/// `*out_list` as a new handle, or `NULL` on failure.
///
/// # Safety
///
/// `out_list` and `out_error` are null or valid for one write each.
pub(crate) unsafe fn list_status<S: Into<String>, I: IntoIterator<Item = S>>(
    out_list: *mut *mut klisp_string_list,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce() -> Result<I, klisp_error>,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_list, ptr::null_mut(), || {
                body().map(klisp_string_list::into_raw)
            })
        })
    }
}

/// Writes the number of texts in the list to `*out` (0 on failure).
///
/// Like every `klisp_string_list_get_*` accessor: a null argument or an
/// index past the end returns `KLISP_STATUS_INVALID_ARGUMENT` and sets the
/// non-null outputs to zero or `NULL`. `*out_error` receives a new
/// `klisp_error` on failure and `NULL` on success when `out_error` is not
/// null.
///
/// # Safety
///
/// `list` is null or a live string list handle. `out` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_string_list_get_count(
    list: *const klisp_string_list,
    out: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { read(list, "list", out, 0, out_error, |list| Ok(list.items.len())) }
}

/// Writes text `index` of the list to `*out_text` and its length in bytes
/// to `*out_len`: UTF-8, borrowed from `list` until
/// `klisp_string_list_free(list)`. A NUL byte follows the text, so it also
/// reads as a C string, but the length is authoritative.
///
/// # Safety
///
/// `list` is null or a live string list handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_string_list_get_item(
    list: *const klisp_string_list,
    index: usize,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(list, "list", out_text, out_len, out_error, |list| {
            at(list.items.get(index), index, list.items.len()).map(NulText::as_str)
        })
    }
}

/// Frees a string list and every text borrowed from it. Null is a no-op.
///
/// # Safety
///
/// `list` is null or a handle from this library that is not freed again
/// and not read after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_string_list_free(list: *mut klisp_string_list) {
    value_guard((), || {
        if !list.is_null() {
            drop(unsafe { Box::from_raw(list) });
        }
    })
}
