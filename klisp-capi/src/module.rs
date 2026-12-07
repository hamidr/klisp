use std::ffi::c_char;
use std::ptr;
use std::sync::Arc;

use klisp::Module;

use crate::args::{declaration_arg, text_arg};
use crate::compiled_fn::klisp_compiled_fn;
use crate::dialect::{dialect_arg, klisp_dialect};
use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::{at, read, read_text};
use crate::out::fill;
use crate::status::klisp_status;

/// A compiled module of named functions declared with
/// `klisp_declare_module` (`modules` feature). Opaque, immutable and
/// reference-counted: the caller owns every handle a call returns and
/// releases it with `klisp_module_free`; `klisp_module_clone` adds a
/// reference without copying. Only the module's boundary-typed functions
/// are listed, ordered by name; the functions read from it are new
/// `klisp_compiled_fn` handles that outlive it. Threads may read, clone and
/// free handles to the same module concurrently; only freeing a handle
/// must not race with a use of that same handle. Text views borrowed from
/// a handle stay valid until that handle is freed.
#[allow(non_camel_case_types)]
pub struct klisp_module {
    name: String,
    functions: Vec<(String, Arc<klisp_compiled_fn>)>,
}

impl klisp_module {
    fn into_raw(module: Module) -> *mut klisp_module {
        let name = module.name().to_string();
        let functions = module
            .into_functions()
            .into_iter()
            .map(|(name, function)| (name, klisp_compiled_fn::shared(function)))
            .collect();
        Arc::into_raw(Arc::new(klisp_module { name, functions })).cast_mut()
    }

    fn function_at(&self, index: usize) -> Result<&(String, Arc<klisp_compiled_fn>), klisp_error> {
        at(self.functions.get(index), index, self.functions.len())
    }

    fn function_named(&self, name: &str) -> Result<&Arc<klisp_compiled_fn>, klisp_error> {
        self.functions
            .binary_search_by(|(listed, _)| listed.as_str().cmp(name))
            .map(|index| &self.functions[index].1)
            .map_err(|_| klisp_error::invalid_argument(format!("module has no function `{name}`")))
    }
}

/// Declares a module of named functions from `source` under `dialect`, as
/// `klisp::declare_module` does: `name_len` bytes of UTF-8 at `name` name
/// the module and `source_len` bytes of UTF-8 at `source` hold its `def`
/// forms, both borrowed for the call only. Writes the module to
/// `*out_module`; the caller frees it with `klisp_module_free`.
///
/// Source klisp rejects returns `KLISP_STATUS_DIAGNOSTIC` with an error
/// carrying the message, the line and column when known, and the source it
/// is attributed to: the module name or an include target. A null
/// `dialect` or `out_module`, a null pointer with a non-zero length or
/// invalid UTF-8 returns `KLISP_STATUS_INVALID_ARGUMENT`. On failure a
/// non-null `out_module` receives `NULL`.
///
/// # Safety
///
/// `dialect` is null or a live dialect handle. `name` and `source` are null
/// or valid for reading `name_len` and `source_len` bytes. `out_module` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_declare_module(
    dialect: *const klisp_dialect,
    name: *const c_char,
    name_len: usize,
    source: *const c_char,
    source_len: usize,
    out_module: *mut *mut klisp_module,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_module, ptr::null_mut(), || {
                let dialect = dialect_arg(dialect)?;
                let (name, source) = declaration_arg(name, name_len, source, source_len)?;
                Ok(klisp_module::into_raw(klisp::declare_module(
                    dialect, name, source,
                )?))
            })
        })
    }
}

/// Writes the module's name to `*out_text` and its length in bytes to
/// `*out_len`: UTF-8, borrowed from `module` until that handle is freed,
/// not NUL-terminated. On failure writes `NULL` and 0 to the non-null
/// outputs.
///
/// Like every `klisp_module_get_*` accessor: a null argument or an index
/// past the end returns `KLISP_STATUS_INVALID_ARGUMENT`, and `*out_error`
/// receives a new `klisp_error` on failure and `NULL` on success when
/// `out_error` is not null.
///
/// # Safety
///
/// `module` is null or a live module handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_module_get_name(
    module: *const klisp_module,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(module, "module", out_text, out_len, out_error, |module| {
            Ok(&module.name)
        })
    }
}

/// Writes the number of the module's boundary-typed functions to `*out`
/// (0 on failure).
///
/// # Safety
///
/// `module` is null or a live module handle. `out` and `out_error` are null
/// or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_module_get_function_count(
    module: *const klisp_module,
    out: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(module, "module", out, 0, out_error, |module| {
            Ok(module.functions.len())
        })
    }
}

/// Writes the name of function `index`, in name order, to `*out_text` and
/// its length in bytes to `*out_len`: UTF-8, borrowed from `module` until
/// that handle is freed, not NUL-terminated.
///
/// # Safety
///
/// `module` is null or a live module handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_module_get_function_name(
    module: *const klisp_module,
    index: usize,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(module, "module", out_text, out_len, out_error, |module| {
            module.function_at(index).map(|(name, _)| name.as_str())
        })
    }
}

/// Writes a new handle to function `index`, in name order, to `*out_fn`;
/// the caller frees it with `klisp_compiled_fn_free`. It shares the
/// compiled code with the module and outlives it.
///
/// # Safety
///
/// `module` is null or a live module handle. `out_fn` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_module_get_function(
    module: *const klisp_module,
    index: usize,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            module,
            "module",
            out_fn,
            ptr::null_mut(),
            out_error,
            |module| {
                let (_, function) = module.function_at(index)?;
                Ok(klisp_compiled_fn::into_raw(Arc::clone(function)))
            },
        )
    }
}

/// Writes a new handle to the function named by the `name_len` UTF-8 bytes
/// at `name` to `*out_fn`; the caller frees it with
/// `klisp_compiled_fn_free`. A name the module does not list returns
/// `KLISP_STATUS_INVALID_ARGUMENT`, as do module-private helpers, which
/// are not boundary-typed.
///
/// # Safety
///
/// `module` is null or a live module handle. `name` is null or valid for
/// reading `name_len` bytes. `out_fn` and `out_error` are null or valid for
/// one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_module_get_function_by_name(
    module: *const klisp_module,
    name: *const c_char,
    name_len: usize,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            module,
            "module",
            out_fn,
            ptr::null_mut(),
            out_error,
            |module| {
                let function = module.function_named(text_arg(name, name_len, "name")?)?;
                Ok(klisp_compiled_fn::into_raw(Arc::clone(function)))
            },
        )
    }
}

/// Returns a new handle to the same module, adding a reference without
/// copying; free it with `klisp_module_free`. The returned pointer may
/// equal `module`. Returns `NULL` when `module` is null.
///
/// # Safety
///
/// `module` is null or a live handle from this library, not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_module_clone(module: *const klisp_module) -> *mut klisp_module {
    value_guard(ptr::null_mut(), || {
        if module.is_null() {
            return ptr::null_mut();
        }
        unsafe { Arc::increment_strong_count(module) };
        module.cast_mut()
    })
}

/// Releases one handle to a module. The module and the views borrowed from
/// it are freed with its last handle; functions read from it stay valid.
/// Null is a no-op.
///
/// # Safety
///
/// `module` is null or a handle from this library that is not freed again
/// and not used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_module_free(module: *mut klisp_module) {
    value_guard((), || {
        if !module.is_null() {
            drop(unsafe { Arc::from_raw(module.cast_const()) });
        }
    })
}

#[cfg(test)]
#[path = "module_tests.rs"]
pub(crate) mod tests;
