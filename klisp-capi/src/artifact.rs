use std::ffi::c_char;
use std::ptr;

use klisp::CompiledFn;

use crate::args::{stored_limits, text_arg};
use crate::compiled_fn::{compiled_status, klisp_compiled_fn};
use crate::dialect::{dialect_arg, klisp_dialect};
use crate::error::klisp_error;
use crate::guard::status_guard;
use crate::handle::read;
use crate::out::fill;
use crate::status::klisp_status;
use crate::string::klisp_string;
use crate::value_edn::KLISP_DEFAULT_MAX_SOURCE_BYTES;

/// Writes the function as versioned EDN artifact text (its signature,
/// expanded source and bytecode) to `*out_text` as a new `klisp_string`;
/// the caller frees it with `klisp_string_free`
/// (`CompiledFn::to_artifact_text`). `klisp_compiled_fn_from_artifact_text`
/// restores it without expanding macros or inferring types again.
///
/// A null `function` or `out_text` returns `KLISP_STATUS_INVALID_ARGUMENT`;
/// on failure a non-null `out_text` receives `NULL`, and `*out_error`
/// receives a new `klisp_error` on failure and `NULL` on success when
/// `out_error` is not null.
///
/// # Safety
///
/// `function` is null or a live compiled function handle. `out_text` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_to_artifact_text(
    function: *const klisp_compiled_fn,
    out_text: *mut *mut klisp_string,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            function,
            "function",
            out_text,
            ptr::null_mut(),
            out_error,
            |handle| Ok(klisp_string::into_raw(handle.function().to_artifact_text())),
        )
    }
}

/// Writes the function as versioned EDN artifact text to `*out_text` as a new
/// `klisp_string`, returning `KLISP_STATUS_ARTIFACT_ERROR` if `function` was
/// produced by linking external dependencies
/// (`CompiledFn::try_to_artifact_text`). The caller frees `*out_text` with
/// `klisp_string_free`.
///
/// Linked outputs cannot be serialized as standalone artifacts because their
/// `:expanded` source does not include merged helpers' sources.
///
/// # Safety
///
/// `function` is null or a live compiled function handle. `out_text` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_try_to_artifact_text(
    function: *const klisp_compiled_fn,
    out_text: *mut *mut klisp_string,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            function,
            "function",
            out_text,
            ptr::null_mut(),
            out_error,
            |handle| {
                let text = handle.function().try_to_artifact_text()?;
                Ok(klisp_string::into_raw(text))
            },
        )
    }
}

/// Restores a compiled function from `len` bytes of UTF-8 artifact text at
/// `text`, written by `klisp_compiled_fn_to_artifact_text`, under the
/// default byte limit `KLISP_DEFAULT_MAX_SOURCE_BYTES`
/// (`CompiledFn::from_artifact_text`). Writes the new handle to `*out_fn`;
/// the caller frees it with `klisp_compiled_fn_free`. Constants in the
/// artifact are read at any nesting depth; its boundary types, command
/// types and patterns nest at most `KLISP_DEFAULT_MAX_NESTING` levels.
///
/// Text that is too long, is not in the EDN subset klisp writes, has a type
/// or pattern nested too deep, is not well-formed, has another
/// artifact format version or lacks a field returns
/// `KLISP_STATUS_ARTIFACT_ERROR`; after a version mismatch,
/// `klisp_artifact_expanded_text` still reads the source to declare again.
/// Invalid UTF-8, a null `text` with a non-zero `len` or a null `out_fn`
/// returns `KLISP_STATUS_INVALID_ARGUMENT`. On failure a non-null `out_fn`
/// receives `NULL`.
///
/// # Safety
///
/// `text` is null or valid for reading `len` bytes. `out_fn` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_from_artifact_text(
    text: *const c_char,
    len: usize,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        klisp_compiled_fn_from_artifact_text_with(
            text,
            len,
            KLISP_DEFAULT_MAX_SOURCE_BYTES,
            out_fn,
            out_error,
        )
    }
}

/// `klisp_compiled_fn_from_artifact_text` under a custom byte limit
/// (`CompiledFn::from_artifact_text_with`): text longer than `max_bytes`
/// bytes returns `KLISP_STATUS_ARTIFACT_ERROR`. Stored text has no nesting
/// limit for values; the boundary types, command types and patterns in it
/// nest at most `KLISP_DEFAULT_MAX_NESTING` levels.
///
/// # Safety
///
/// As for `klisp_compiled_fn_from_artifact_text`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_from_artifact_text_with(
    text: *const c_char,
    len: usize,
    max_bytes: usize,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        compiled_status(out_fn, out_error, || {
            Ok(CompiledFn::from_artifact_text_with(
                text_arg(text, len, "text")?,
                stored_limits(max_bytes),
            )?)
        })
    }
}

/// Restores a compiled function from `len` bytes of UTF-8 artifact text at
/// `text`, binding any pure host functions and host opaque types against
/// `dialect` under `KLISP_DEFAULT_MAX_SOURCE_BYTES`
/// (`CompiledFn::from_artifact_text_with_dialect`). Writes the new handle to
/// `*out_fn`; the caller frees it with `klisp_compiled_fn_free`.
///
/// A null `dialect` or `out_fn`, invalid UTF-8, or a null `text` with a
/// non-zero `len` returns `KLISP_STATUS_INVALID_ARGUMENT`. Missing pure host
/// functions, signature mismatches, missing opaque types, or malformed
/// artifacts return `KLISP_STATUS_ARTIFACT_ERROR`. On failure a non-null
/// `out_fn` receives `NULL`.
///
/// # Safety
///
/// `dialect` is null or a live dialect handle. `text` is null or valid for
/// reading `len` bytes. `out_fn` and `out_error` are null or valid for one
/// write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_from_artifact_text_with_dialect(
    dialect: *const klisp_dialect,
    text: *const c_char,
    len: usize,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        klisp_compiled_fn_from_artifact_text_with_dialect_and_limits(
            dialect,
            text,
            len,
            KLISP_DEFAULT_MAX_SOURCE_BYTES,
            out_fn,
            out_error,
        )
    }
}

/// `klisp_compiled_fn_from_artifact_text_with_dialect` under a custom byte
/// limit (`CompiledFn::from_artifact_text_with_dialect_and_limits`): text
/// longer than `max_bytes` bytes returns `KLISP_STATUS_ARTIFACT_ERROR`.
///
/// # Safety
///
/// As for `klisp_compiled_fn_from_artifact_text_with_dialect`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_from_artifact_text_with_dialect_and_limits(
    dialect: *const klisp_dialect,
    text: *const c_char,
    len: usize,
    max_bytes: usize,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        compiled_status(out_fn, out_error, || {
            let dialect = dialect_arg(dialect)?;
            Ok(CompiledFn::from_artifact_text_with_dialect_and_limits(
                dialect,
                text_arg(text, len, "text")?,
                stored_limits(max_bytes),
            )?)
        })
    }
}

/// Extracts the macro-free source from `len` bytes of UTF-8 artifact text
/// at `text`, whatever its artifact format version, under the default
/// limits (`klisp::artifact_expanded_text`). Writes it to `*out_text` as a
/// new `klisp_string`; the caller frees it with `klisp_string_free`. A host
/// whose stored artifact a newer klisp refuses with a version mismatch
/// declares this source again.
///
/// The source is plain klisp text: a function that shadows a builtin around
/// a prelude macro call may, declared again, let the shadowed local capture
/// a name the macro introduced.
///
/// Failures and outputs are as for `klisp_compiled_fn_from_artifact_text`;
/// on failure a non-null `out_text` receives `NULL`.
///
/// # Safety
///
/// `text` is null or valid for reading `len` bytes. `out_text` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_artifact_expanded_text(
    text: *const c_char,
    len: usize,
    out_text: *mut *mut klisp_string,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        klisp_artifact_expanded_text_with(
            text,
            len,
            KLISP_DEFAULT_MAX_SOURCE_BYTES,
            out_text,
            out_error,
        )
    }
}

/// `klisp_artifact_expanded_text` under a custom byte limit
/// (`klisp::artifact_expanded_text_with`): text longer than `max_bytes`
/// bytes returns `KLISP_STATUS_ARTIFACT_ERROR`, at any nesting depth.
///
/// # Safety
///
/// As for `klisp_artifact_expanded_text`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_artifact_expanded_text_with(
    text: *const c_char,
    len: usize,
    max_bytes: usize,
    out_text: *mut *mut klisp_string,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_text, ptr::null_mut(), || {
                let expanded = klisp::artifact_expanded_text_with(
                    text_arg(text, len, "text")?,
                    stored_limits(max_bytes),
                )?;
                Ok(klisp_string::into_raw(expanded))
            })
        })
    }
}

#[cfg(test)]
#[path = "artifact_tests.rs"]
mod tests;
