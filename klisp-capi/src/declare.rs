use std::ffi::c_char;

use crate::args::declaration_arg;
#[cfg(feature = "modules")]
use crate::args::names_arg;
use crate::compiled_fn::{compiled_status, klisp_compiled_fn};
use crate::dialect::{dialect_arg, klisp_dialect};
use crate::error::klisp_error;
use crate::status::klisp_status;

/// Declares and type-checks a pure function under the empty dialect, as
/// `klisp::declare` does: `name_len` bytes of UTF-8 at `name` name it and
/// `source_len` bytes of UTF-8 at `source` hold its definition, both
/// borrowed for the call only. Writes the compiled function to `*out_fn`;
/// the caller frees it with `klisp_compiled_fn_free`.
///
/// Source klisp rejects returns `KLISP_STATUS_DIAGNOSTIC` with an error
/// carrying the message, the 1-based line and column when known, and the
/// source it is attributed to (`klisp_error_get_source`) for errors inside
/// an include or helper. A null pointer with a non-zero length, invalid
/// UTF-8 or a null `out_fn` returns `KLISP_STATUS_INVALID_ARGUMENT`. On
/// failure a non-null `out_fn` receives `NULL`.
///
/// # Safety
///
/// `name` and `source` are null or valid for reading `name_len` and
/// `source_len` bytes. `out_fn` and `out_error` are null or valid for one
/// write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_declare(
    name: *const c_char,
    name_len: usize,
    source: *const c_char,
    source_len: usize,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        compiled_status(out_fn, out_error, || {
            let (name, source) = declaration_arg(name, name_len, source, source_len)?;
            Ok(klisp::declare(name, source)?)
        })
    }
}

/// Declares and type-checks a function under `dialect`, as
/// `klisp::declare_with` does: the dialect's source and expansion limits,
/// macro preludes, reserved names and include loader apply. The loader
/// runs on the calling thread during this call. Arguments, outputs and
/// failures are as for `klisp_declare`; a null `dialect` returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `dialect` is null or a live dialect handle. `name`, `source`, `out_fn`
/// and `out_error` are as for `klisp_declare`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_declare_with(
    dialect: *const klisp_dialect,
    name: *const c_char,
    name_len: usize,
    source: *const c_char,
    source_len: usize,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        compiled_status(out_fn, out_error, || {
            let dialect = dialect_arg(dialect)?;
            let (name, source) = declaration_arg(name, name_len, source, source_len)?;
            Ok(klisp::declare_with(dialect, name, source)?)
        })
    }
}

/// Declares the target function `name` from `source` under `dialect`
/// alongside `helper_count` named helper functions, as
/// `klisp::declare_with_helpers` does (`modules` feature): helper `i` is
/// named by the `helper_name_lens[i]` UTF-8 bytes at `helper_names[i]` and
/// defined by the `helper_source_lens[i]` UTF-8 bytes at
/// `helper_sources[i]`, all borrowed for the call only. Helpers may come
/// in any order, call each other and the target, and stay polymorphic;
/// the target must infer a host signature, and only it is returned.
///
/// A diagnostic inside a helper is attributed to that helper's name
/// (`klisp_error_get_source`), with a line and column within its own
/// source. The arrays may be null when `helper_count` is 0. A null array,
/// a null name or source with a non-zero length, or invalid UTF-8 returns
/// `KLISP_STATUS_INVALID_ARGUMENT` naming it, such as `helper_sources[1]`.
/// Other arguments, outputs and failures are as for `klisp_declare_with`.
///
/// # Safety
///
/// As for `klisp_declare_with`. When `helper_count` is not 0, each of the
/// four arrays is null or valid for reading `helper_count` items, and each
/// `helper_names[i]` and `helper_sources[i]` is null or valid for reading
/// its length in bytes.
#[cfg(feature = "modules")]
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_declare_with_helpers(
    dialect: *const klisp_dialect,
    name: *const c_char,
    name_len: usize,
    source: *const c_char,
    source_len: usize,
    helper_names: *const *const c_char,
    helper_name_lens: *const usize,
    helper_sources: *const *const c_char,
    helper_source_lens: *const usize,
    helper_count: usize,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        compiled_status(out_fn, out_error, || {
            let dialect = dialect_arg(dialect)?;
            let (name, source) = declaration_arg(name, name_len, source, source_len)?;
            let names = names_arg(helper_names, helper_name_lens, helper_count, "helper_name")?;
            let sources = names_arg(
                helper_sources,
                helper_source_lens,
                helper_count,
                "helper_source",
            )?;
            let helpers = names
                .zip(sources)
                .map(|(name, source)| Ok((name?.1, source?.1)))
                .collect::<Result<Vec<_>, klisp_error>>()?;
            Ok(klisp::declare_with_helpers(dialect, name, source, helpers)?)
        })
    }
}

#[cfg(test)]
#[path = "declare_tests.rs"]
pub(crate) mod tests;
