use std::ffi::c_char;
use std::ptr;

use klisp::Value;

use crate::args::{stored_limits, text_arg};
use crate::error::klisp_error;
use crate::guard::status_guard;
use crate::out::fill;
use crate::status::klisp_status;
use crate::string::klisp_string;
use crate::value::{klisp_value, value_arg, value_status};

/// The byte length `klisp_value_from_edn` accepts, klisp's default
/// `SourceLimits::max_bytes`.
pub const KLISP_DEFAULT_MAX_SOURCE_BYTES: usize = 65_536;

/// klisp's default `SourceLimits::max_nesting`, the nesting depth source
/// text may reach. Stored value text has no nesting limit.
pub const KLISP_DEFAULT_MAX_NESTING: usize = 100;

/// Reads a value from `len` bytes of UTF-8 EDN text at `text`, the form
/// `klisp_value_to_edn` writes and klisp journals store, under the default
/// byte limit `KLISP_DEFAULT_MAX_SOURCE_BYTES`. Writes the new handle to
/// `*out_value`; the caller frees it.
///
/// The text holds exactly one value form. An empty record has the same text
/// as an empty map, `{}`, and reads back as an empty map.
///
/// The value may nest at any depth: reading, writing, comparing and freeing
/// it use a bounded stack, so walk it with an explicit stack of handles,
/// not recursion.
///
/// Returns `KLISP_STATUS_VALUE_TEXT_ERROR` when the text is too long, is
/// not in the EDN subset klisp writes or is not one value form, and
/// `KLISP_STATUS_INVALID_ARGUMENT` for invalid UTF-8 or a null pointer
/// (`text` may be null when `len` is 0). On failure `*out_value` is `NULL`.
///
/// # Safety
///
/// `text` is null or valid for reading `len` bytes. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_from_edn(
    text: *const c_char,
    len: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        klisp_value_from_edn_with(
            text,
            len,
            KLISP_DEFAULT_MAX_SOURCE_BYTES,
            out_value,
            out_error,
        )
    }
}

/// `klisp_value_from_edn` under a custom byte limit: text longer than
/// `max_bytes` bytes is refused with `KLISP_STATUS_VALUE_TEXT_ERROR` before
/// it is parsed. There is no nesting limit.
///
/// # Safety
///
/// `text` is null or valid for reading `len` bytes. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_from_edn_with(
    text: *const c_char,
    len: usize,
    max_bytes: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            Ok(Value::from_edn_text_with(
                text_arg(text, len, "text")?,
                stored_limits(max_bytes),
            )?)
        })
    }
}

/// Writes the EDN text of `value` to `*out_text` as a new `klisp_string`;
/// the caller frees it with `klisp_string_free`. The text reads back to an
/// equal value with `klisp_value_from_edn`, except that an empty record
/// reads back as an empty map, and that functions and pipes, which are not
/// data, are written as `nil`, so a `KLISP_VALUE_KIND_UNKNOWN` value reads
/// back as `none`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_text` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_to_edn(
    value: *const klisp_value,
    out_text: *mut *mut klisp_string,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_text, ptr::null_mut(), || {
                let value = value_arg(value, "value")?;
                Ok(klisp_string::into_raw(value.value().to_edn_text()))
            })
        })
    }
}
