use std::ffi::c_char;

use crate::args::text_arg;
use crate::dialect::{dialect_arg, klisp_dialect};
use crate::error::klisp_error;
use crate::status::klisp_status;
use crate::string_list::{klisp_string_list, list_status};

/// Lists the unbound value and function symbols a single-function
/// declaration refers to under `dialect`, in sorted order
/// (`klisp::free_symbols`): `len` bytes of UTF-8 klisp source at `source`,
/// borrowed for the call only. Writes the names to `*out_list` as a new
/// `klisp_string_list`; the caller frees it with `klisp_string_list_free`.
///
/// The dialect's source and expansion limits, macro preludes, user macro
/// ban and include loader apply; its reserved names do not. Local bindings,
/// special forms, builtins, the dialect's commands, in-scope `defdata`
/// constructors and names a prelude macro introduces are left out; a
/// self-recursive call stays in. Unknown `^Type` hints and `Enum/Tag`
/// patterns are accepted, so one function can be inspected alone.
///
/// Source klisp rejects returns `KLISP_STATUS_DIAGNOSTIC` with the message
/// and, when known, its line and column. A null `dialect` or `out_list`, a
/// null `source` with a non-zero `len` or invalid UTF-8 returns
/// `KLISP_STATUS_INVALID_ARGUMENT`. On failure a non-null `out_list`
/// receives `NULL`, and `*out_error` receives a new `klisp_error` on failure
/// and `NULL` on success when `out_error` is not null.
///
/// # Safety
///
/// `dialect` is null or a live dialect handle. `source` is null or valid
/// for reading `len` bytes. `out_list` and `out_error` are null or valid
/// for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_free_symbols(
    dialect: *const klisp_dialect,
    source: *const c_char,
    len: usize,
    out_list: *mut *mut klisp_string_list,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        list_status(out_list, out_error, || {
            let dialect = dialect_arg(dialect)?;
            let source = text_arg(source, len, "source")?;
            Ok(klisp::free_symbols(dialect, source)?)
        })
    }
}

/// Writes every builtin function name this build resolves, such as `+`,
/// `car` or `set/conj`, in klisp's order to `*out_list` as a new
/// `klisp_string_list` (`klisp::builtin_names`); the caller frees it with
/// `klisp_string_list_free`. Only the names the build's features compile
/// in are listed; prelude macros and host commands are not builtins.
///
/// A null `out_list` returns `KLISP_STATUS_INVALID_ARGUMENT`; `*out_error`
/// receives a new `klisp_error` on failure and `NULL` on success when
/// `out_error` is not null.
///
/// # Safety
///
/// `out_list` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_builtin_names(
    out_list: *mut *mut klisp_string_list,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { list_status(out_list, out_error, || Ok(klisp::builtin_names())) }
}

/// Writes every special form this build reads by name instead of calling,
/// in klisp's order, to `*out_list` as a new `klisp_string_list`
/// (`klisp::special_forms`): the expression forms such as `fn`, `let` and
/// `if`, and the top-level forms the build's features compile in (`def`
/// with `modules`, `deftype` and `defdata` with `modules` or `include`,
/// `include` with `include`, `defsyntax` with `macros`). The caller frees
/// it with `klisp_string_list_free`. Outputs are as for
/// `klisp_builtin_names`.
///
/// # Safety
///
/// `out_list` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_special_forms(
    out_list: *mut *mut klisp_string_list,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { list_status(out_list, out_error, || Ok(klisp::special_forms())) }
}

#[cfg(test)]
#[path = "names_tests.rs"]
mod tests;
