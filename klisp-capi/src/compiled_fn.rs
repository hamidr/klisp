use std::ffi::c_char;
use std::ptr;
use std::sync::Arc;

use klisp::CompiledFn;

use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::{at, read, read_text};
use crate::out::fill;
use crate::signature::klisp_signature;
use crate::status::klisp_status;

/// A type-checked function compiled to bytecode by a `klisp_declare*`
/// call or read from a `klisp_module`. Opaque, immutable and
/// reference-counted: the caller owns every handle a call returns and
/// releases it with `klisp_compiled_fn_free`; `klisp_compiled_fn_clone`
/// adds a reference without copying. Threads may read, clone and free
/// handles to the same function concurrently; only freeing a handle must
/// not race with a use of that same handle. Text views borrowed from a
/// handle (its name and expanded source) stay valid until that handle is
/// freed.
#[allow(non_camel_case_types)]
pub struct klisp_compiled_fn {
    function: Arc<CompiledFn>,
}

impl klisp_compiled_fn {
    pub(crate) fn shared(function: CompiledFn) -> Arc<klisp_compiled_fn> {
        Arc::new(klisp_compiled_fn {
            function: Arc::new(function),
        })
    }

    pub(crate) fn into_raw(handle: Arc<klisp_compiled_fn>) -> *mut klisp_compiled_fn {
        Arc::into_raw(handle).cast_mut()
    }

    pub(crate) fn function(&self) -> &CompiledFn {
        &self.function
    }

    #[cfg(feature = "modules")]
    pub(crate) fn arc_function(&self) -> Arc<CompiledFn> {
        Arc::clone(&self.function)
    }
}

/// Runs `body` under the status guard and writes the function it compiles
/// to `*out_fn` as a new handle, or `NULL` on failure.
///
/// # Safety
///
/// `out_fn` and `out_error` are null or valid for one write each.
pub(crate) unsafe fn compiled_status(
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce() -> Result<CompiledFn, klisp_error>,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_fn, ptr::null_mut(), || {
                body().map(|function| {
                    klisp_compiled_fn::into_raw(klisp_compiled_fn::shared(function))
                })
            })
        })
    }
}

/// Writes the function's declared name to `*out_text` and its length in
/// bytes to `*out_len`: UTF-8, borrowed from `function` until that handle
/// is freed, not NUL-terminated. On failure writes `NULL` and 0 to the
/// non-null outputs.
///
/// Like every `klisp_compiled_fn_get_*` accessor: a null argument returns
/// `KLISP_STATUS_INVALID_ARGUMENT`, and `*out_error` receives a new
/// `klisp_error` on failure and `NULL` on success when `out_error` is not
/// null.
///
/// # Safety
///
/// `function` is null or a live compiled function handle. `out_text`,
/// `out_len` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_get_name(
    function: *const klisp_compiled_fn,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(
            function,
            "function",
            out_text,
            out_len,
            out_error,
            |handle| Ok(handle.function.name()),
        )
    }
}

/// Writes a new handle to the function's inferred signature (parameter
/// types, return type and effects row) to `*out_signature`; the caller
/// frees it with `klisp_signature_free`. It outlives `function`.
///
/// # Safety
///
/// `function` is null or a live compiled function handle. `out_signature`
/// and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_get_signature(
    function: *const klisp_compiled_fn,
    out_signature: *mut *mut klisp_signature,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            function,
            "function",
            out_signature,
            ptr::null_mut(),
            out_error,
            |handle| {
                Ok(klisp_signature::into_raw(
                    handle.function.signature().clone(),
                ))
            },
        )
    }
}

/// Writes the function's definition as macro-free klisp source to
/// `*out_text` and its length in bytes to `*out_len`: UTF-8, borrowed from
/// `function` until that handle is freed, not NUL-terminated. Declaring
/// this text again needs no macro prelude and normally yields the same
/// signature and behavior (`CompiledFn::expanded`).
///
/// # Safety
///
/// `function` is null or a live compiled function handle. `out_text`,
/// `out_len` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_get_expanded(
    function: *const klisp_compiled_fn,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(
            function,
            "function",
            out_text,
            out_len,
            out_error,
            |handle| Ok(handle.function.expanded()),
        )
    }
}

/// Returns `true` when `function` has no unresolved external dependencies and
/// is ready to be called (`CompiledFn::is_linked`). Returns `false` when
/// `function` is null.
///
/// # Safety
///
/// `function` is null or a live compiled function handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_is_linked(function: *const klisp_compiled_fn) -> bool {
    value_guard(false, || {
        unsafe { function.as_ref() }.is_some_and(|handle| handle.function.is_linked())
    })
}

/// Writes the number of unresolved external function dependencies of
/// `function` to `*out` (`CompiledFn::externs().len()`).
///
/// # Safety
///
/// `function` is null or a live compiled function handle. `out` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_extern_count(
    function: *const klisp_compiled_fn,
    out: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(function, "function", out, 0, out_error, |handle| {
            Ok(handle.function.externs().len())
        })
    }
}

/// Writes the name of extern dependency `index` to `*out_text` and its length
/// in bytes to `*out_len`: UTF-8, borrowed from `function` until that handle
/// is freed, not NUL-terminated.
///
/// # Safety
///
/// `function` is null or a live compiled function handle. `out_text`,
/// `out_len` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_extern_name(
    function: *const klisp_compiled_fn,
    index: usize,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(
            function,
            "function",
            out_text,
            out_len,
            out_error,
            |handle| {
                let externs = handle.function.externs();
                at(externs.get(index), index, externs.len()).map(|(name, _)| name.as_str())
            },
        )
    }
}

/// Writes a new handle to the signature of extern dependency `index` to
/// `*out_signature`; the caller frees it with `klisp_signature_free`. It
/// outlives `function`.
///
/// # Safety
///
/// `function` is null or a live compiled function handle. `out_signature`
/// and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_extern_signature(
    function: *const klisp_compiled_fn,
    index: usize,
    out_signature: *mut *mut klisp_signature,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            function,
            "function",
            out_signature,
            ptr::null_mut(),
            out_error,
            |handle| {
                let externs = handle.function.externs();
                let (_, sig) = at(externs.get(index), index, externs.len())?;
                Ok(klisp_signature::into_raw(sig.clone()))
            },
        )
    }
}

/// Returns a new handle to the same compiled function, adding a reference
/// without copying; free it with `klisp_compiled_fn_free`. The returned
/// pointer may equal `function`. Returns `NULL` when `function` is null.
///
/// # Safety
///
/// `function` is null or a live handle from this library, not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_clone(
    function: *const klisp_compiled_fn,
) -> *mut klisp_compiled_fn {
    value_guard(ptr::null_mut(), || {
        if function.is_null() {
            return ptr::null_mut();
        }
        unsafe { Arc::increment_strong_count(function) };
        function.cast_mut()
    })
}

/// Releases one handle to a compiled function. The function and the views
/// borrowed from it are freed with its last handle; signatures read from
/// it stay valid. Null is a no-op.
///
/// # Safety
///
/// `function` is null or a handle from this library that is not freed
/// again and not used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_free(function: *mut klisp_compiled_fn) {
    value_guard((), || {
        if !function.is_null() {
            drop(unsafe { Arc::from_raw(function.cast_const()) });
        }
    })
}

#[cfg(test)]
#[path = "compiled_fn_tests.rs"]
pub(crate) mod tests;
