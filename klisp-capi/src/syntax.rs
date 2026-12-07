use std::ffi::c_char;
use std::ptr;

use klisp::{FormInfo, Pos};

use crate::args::{source_limits, text_arg};
use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::{handle_arg, read};
use crate::out::{fill, fill_pair};
use crate::status::klisp_status;
use crate::string::NulText;

/// The summary `klisp_inspect_form` reads from a declaration before macro
/// expansion (`klisp::FormInfo`): its head symbol, the positions of the
/// head and the form, whether it uses `defsyntax`, and where the form ends.
/// Opaque and read-only. The caller owns it and frees it with
/// `klisp_form_info_free`. Threads may read one handle concurrently;
/// freeing it must not race with a read.
#[allow(non_camel_case_types)]
pub struct klisp_form_info {
    info: FormInfo,
    head: Option<NulText>,
}

impl klisp_form_info {
    fn into_raw(info: FormInfo) -> *mut klisp_form_info {
        let head = info.head.clone().map(NulText::new);
        Box::into_raw(Box::new(klisp_form_info { info, head }))
    }
}

/// Reads one output from the form info behind `info` under the status
/// guard.
///
/// # Safety
///
/// `info` is null or a live form info handle. `out` and `out_error` are
/// null or valid for one write each.
unsafe fn read_info<T>(
    info: *const klisp_form_info,
    out: *mut T,
    cleared: T,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce(&klisp_form_info) -> T,
) -> klisp_status {
    unsafe { read(info, "info", out, cleared, out_error, |info| Ok(body(info))) }
}

/// Writes the 1-based line and column `pick` selects from the form info.
///
/// # Safety
///
/// `info` is null or a live form info handle. `out_line`, `out_column` and
/// `out_error` are null or valid for one write each.
unsafe fn read_position(
    info: *const klisp_form_info,
    out_line: *mut u32,
    out_column: *mut u32,
    out_error: *mut *mut klisp_error,
    pick: fn(&FormInfo) -> Pos,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill_pair(out_line, out_column, (0, 0), || {
                let pos = pick(&handle_arg(info, "info")?.info);
                Ok((pos.line, pos.col))
            })
        })
    }
}

/// Parses one declaration of `len` bytes of UTF-8 klisp source at `source`
/// before macro expansion and summarizes it (`klisp::inspect_form`) under
/// the given limits: source longer than `max_bytes` bytes or nesting deeper
/// than `max_nesting` levels is refused. `defsyntax` forms before the
/// declaration's main form are allowed. Writes the summary to `*out_info`
/// as a new handle; the caller frees it with `klisp_form_info_free`.
/// `KLISP_DEFAULT_MAX_SOURCE_BYTES` and `KLISP_DEFAULT_MAX_NESTING` are
/// klisp's defaults.
///
/// Malformed or empty source, a second form, or a limit crossed returns
/// `KLISP_STATUS_DIAGNOSTIC` with the message and, when known, its line and
/// column. A null `source` with a non-zero `len`, invalid UTF-8 or a null
/// `out_info` returns `KLISP_STATUS_INVALID_ARGUMENT`. On failure a
/// non-null `out_info` receives `NULL`, and `*out_error` receives a new
/// `klisp_error` on failure and `NULL` on success when `out_error` is not
/// null.
///
/// # Safety
///
/// `source` is null or valid for reading `len` bytes. `out_info` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_inspect_form(
    source: *const c_char,
    len: usize,
    max_bytes: usize,
    max_nesting: usize,
    out_info: *mut *mut klisp_form_info,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_info, ptr::null_mut(), || {
                let source = text_arg(source, len, "source")?;
                let info = klisp::inspect_form(source, source_limits(max_bytes, max_nesting))?;
                Ok(klisp_form_info::into_raw(info))
            })
        })
    }
}

/// Writes the declaration's head symbol, when its main form is a list
/// starting with a symbol such as `fn`, to `*out_text` and its length in
/// bytes to `*out_len`: UTF-8, borrowed from `info` until
/// `klisp_form_info_free(info)`, followed by a NUL byte. Writes `NULL` and
/// 0 when the form has no head symbol.
///
/// Like every `klisp_form_info_get_*` accessor: a null argument returns
/// `KLISP_STATUS_INVALID_ARGUMENT` and sets the non-null outputs to zero,
/// false or `NULL`. `*out_error` receives a new `klisp_error` on failure
/// and `NULL` on success when `out_error` is not null.
///
/// # Safety
///
/// `info` is null or a live form info handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_form_info_get_head(
    info: *const klisp_form_info,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill_pair(out_text, out_len, (ptr::null(), 0), || {
                let head = handle_arg(info, "info")?.head.as_ref();
                Ok(head.map_or((ptr::null(), 0), |head| (head.as_ptr(), head.len())))
            })
        })
    }
}

/// Writes the 1-based line and column of the head symbol, or of the form
/// itself when it has none, to `*out_line` and `*out_column`.
///
/// # Safety
///
/// `info` is null or a live form info handle. `out_line`, `out_column` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_form_info_get_head_position(
    info: *const klisp_form_info,
    out_line: *mut u32,
    out_column: *mut u32,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { read_position(info, out_line, out_column, out_error, |info| info.head_pos) }
}

/// Writes the 1-based line and column of the declaration's main form to
/// `*out_line` and `*out_column`.
///
/// # Safety
///
/// `info` is null or a live form info handle. `out_line`, `out_column` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_form_info_get_form_position(
    info: *const klisp_form_info,
    out_line: *mut u32,
    out_column: *mut u32,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { read_position(info, out_line, out_column, out_error, |info| info.form_pos) }
}

/// Writes whether the source has a list headed by `defsyntax`, at the top
/// level or nested, to `*out`.
///
/// # Safety
///
/// `info` is null or a live form info handle. `out` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_form_info_get_has_defsyntax(
    info: *const klisp_form_info,
    out: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { read_info(info, out, false, out_error, |info| info.info.has_defsyntax) }
}

/// Writes the byte offset in the source just after the declaration's main
/// form to `*out`.
///
/// # Safety
///
/// `info` is null or a live form info handle. `out` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_form_info_get_byte_len(
    info: *const klisp_form_info,
    out: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { read_info(info, out, 0, out_error, |info| info.info.byte_len) }
}

/// Frees a form info and every text borrowed from it. Null is a no-op.
///
/// # Safety
///
/// `info` is null or a handle from this library that is not freed again
/// and not read after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_form_info_free(info: *mut klisp_form_info) {
    value_guard((), || {
        if !info.is_null() {
            drop(unsafe { Box::from_raw(info) });
        }
    })
}

/// Scans one balanced klisp form from the start of `len` bytes of UTF-8 at
/// `input` and writes the byte offset just after it to `*out_end`
/// (`klisp::scan_balanced_form`). Leading whitespace, commas and `;`
/// comments are skipped; strings, character literals, quote and `^`
/// metadata prefixes are respected. Input longer than `max_bytes` bytes or
/// nesting deeper than `max_nesting` levels is refused. Nothing past the
/// form is read, so trailing text may follow it.
///
/// An unclosed opener, an unmatched or mismatched closer, an unterminated
/// string or empty input returns `KLISP_STATUS_DIAGNOSTIC` with the message
/// and, when known, its line and column. A null `input` with a non-zero
/// `len`, invalid UTF-8 or a null `out_end` returns
/// `KLISP_STATUS_INVALID_ARGUMENT`. On failure a non-null `out_end`
/// receives 0, and `*out_error` receives a new `klisp_error` on failure and
/// `NULL` on success when `out_error` is not null.
///
/// # Safety
///
/// `input` is null or valid for reading `len` bytes. `out_end` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_scan_balanced_form(
    input: *const c_char,
    len: usize,
    max_bytes: usize,
    max_nesting: usize,
    out_end: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_end, 0, || {
                let input = text_arg(input, len, "input")?;
                Ok(klisp::scan_balanced_form(
                    input,
                    source_limits(max_bytes, max_nesting),
                )?)
            })
        })
    }
}

#[cfg(test)]
#[path = "syntax_tests.rs"]
mod tests;
