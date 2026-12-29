use std::ffi::c_char;
use std::ptr;

use klisp::{BoundaryType, Signature};

use crate::error::klisp_error;
use crate::guard::value_guard;
use crate::handle::{at, read, read_text};
use crate::status::klisp_status;
use crate::string::{NulText, klisp_string};
use crate::type_node::TypeNode;
use crate::types::klisp_type;

/// The inferred signature of a compiled function: parameter types, return
/// type and effects row (`io`, host-defined IO capability labels, and the
/// types it may `fail` with). Opaque and read-only. The caller owns it and
/// frees it with `klisp_signature_free`; the types read from it are new
/// handles that outlive it. Threads may read one handle concurrently; freeing
/// it must not race with a read.
#[allow(non_camel_case_types)]
pub struct klisp_signature {
    signature: Signature,
    io_caps: Vec<NulText>,
}

impl klisp_signature {
    pub(crate) fn into_raw(signature: Signature) -> *mut klisp_signature {
        let io_caps = signature
            .effects
            .io_caps
            .iter()
            .cloned()
            .map(NulText::new)
            .collect();
        Box::into_raw(Box::new(klisp_signature { signature, io_caps }))
    }

    #[cfg(feature = "modules")]
    pub(crate) fn signature(&self) -> &Signature {
        &self.signature
    }
}

/// Reads one output from the signature behind `signature` under the status
/// guard.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out` and `out_error`
/// are null or valid for one write each.
unsafe fn read_signature<T>(
    signature: *const klisp_signature,
    out: *mut T,
    cleared: T,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce(&Signature) -> Result<T, klisp_error>,
) -> klisp_status {
    unsafe {
        read(signature, "signature", out, cleared, out_error, |handle| {
            body(&handle.signature)
        })
    }
}

/// Reads a boundary type of the signature into a new type handle.
///
/// # Safety
///
/// As for [`read_signature`].
unsafe fn read_type(
    signature: *const klisp_signature,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce(&Signature) -> Result<&BoundaryType, klisp_error>,
) -> klisp_status {
    unsafe {
        read_signature(signature, out_type, ptr::null_mut(), out_error, |sig| {
            body(sig).map(|ty| klisp_type::into_raw(TypeNode::from_boundary(ty)))
        })
    }
}

/// Writes the number of parameters to `*out`.
///
/// Like every `klisp_signature_get_*` accessor: a null argument or an index
/// past the end returns `KLISP_STATUS_INVALID_ARGUMENT` and sets the
/// non-null outputs to zero, false or `NULL`. `*out_error` receives a new
/// `klisp_error` on failure and `NULL` on success when `out_error` is not
/// null.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_get_param_count(
    signature: *const klisp_signature,
    out: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { read_signature(signature, out, 0, out_error, |sig| Ok(sig.params.len())) }
}

/// Writes a new handle to the type of parameter `index` to `*out_type`;
/// the caller frees it with `klisp_type_free`.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out_type` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_get_param(
    signature: *const klisp_signature,
    index: usize,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_type(signature, out_type, out_error, |sig| {
            at(sig.params.get(index), index, sig.params.len())
        })
    }
}

/// Writes a new handle to the return type to `*out_type`; the caller frees
/// it. When the return is optional (`klisp_signature_get_return_optional`)
/// this is the type inside the option, as the text form `T?` shows.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out_type` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_get_return(
    signature: *const klisp_signature,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { read_type(signature, out_type, out_error, |sig| Ok(&sig.ret)) }
}

/// Writes whether the function may return `none`, so that it returns an
/// option of `klisp_signature_get_return`, to `*out`.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_get_return_optional(
    signature: *const klisp_signature,
    out: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { read_signature(signature, out, false, out_error, |sig| Ok(sig.ret_optional)) }
}

/// Writes whether the effects row holds `io`, so the function issues host
/// commands and runs through the step API rather than a plain call, to
/// `*out`.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_get_io(
    signature: *const klisp_signature,
    out: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { read_signature(signature, out, false, out_error, |sig| Ok(sig.effects.io)) }
}

/// Writes whether the effects row carries untagged `io` (an untagged IO
/// command, a pipe terminal, or an unrestricted `! #{io}` annotation) to
/// `*out`.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_get_io_untagged(
    signature: *const klisp_signature,
    out: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_signature(signature, out, false, out_error, |sig| {
            Ok(sig.effects.io_untagged)
        })
    }
}

/// Writes the number of host-defined IO capability labels in the effects row
/// to `*out`.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_get_io_capability_count(
    signature: *const klisp_signature,
    out: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(signature, "signature", out, 0, out_error, |sig| {
            Ok(sig.io_caps.len())
        })
    }
}

/// Writes host-defined IO capability label `index` (sorted bytewise) to
/// `*out_name` and its byte length to `*out_len`: UTF-8, borrowed from
/// `signature` until `klisp_signature_free(signature)`. A NUL byte follows
/// the name, so it also reads as a C string, but the length is authoritative.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out_name`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_get_io_capability(
    signature: *const klisp_signature,
    index: usize,
    out_name: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(
            signature,
            "signature",
            out_name,
            out_len,
            out_error,
            |sig| at(sig.io_caps.get(index), index, sig.io_caps.len()).map(NulText::as_str),
        )
    }
}

/// Writes the number of failure types in the effects row, the distinct
/// types the function may raise with `fail`, to `*out`.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_get_fail_count(
    signature: *const klisp_signature,
    out: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_signature(signature, out, 0, out_error, |sig| {
            Ok(sig.effects.fails.len())
        })
    }
}

/// Writes a new handle to failure type `index` of the effects row to
/// `*out_type`; the caller frees it. Failure types come ordered by their
/// text form, as in `klisp_signature_to_text`.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out_type` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_get_fail(
    signature: *const klisp_signature,
    index: usize,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_type(signature, out_type, out_error, |sig| {
            let fails = &sig.effects.fails;
            at(fails.get(index), index, fails.len())
        })
    }
}

/// Writes klisp's text form of the signature to `*out_text` as a new
/// `klisp_string`; the caller frees it with `klisp_string_free`. The form
/// is `(params) -> ret`, with `?` after an optional return and, unless the
/// function is pure, the effects row, such as `(int) -> text ! {io, fail Err}`.
///
/// # Safety
///
/// `signature` is null or a live signature handle. `out_text` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_to_text(
    signature: *const klisp_signature,
    out_text: *mut *mut klisp_string,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_signature(signature, out_text, ptr::null_mut(), out_error, |sig| {
            Ok(klisp_string::into_raw(sig.to_string()))
        })
    }
}

/// Frees a signature. Types read from it stay valid. Null is a no-op.
///
/// # Safety
///
/// `signature` is null or a handle from this library that is not freed
/// again and not read after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_signature_free(signature: *mut klisp_signature) {
    value_guard((), || {
        if !signature.is_null() {
            drop(unsafe { Box::from_raw(signature) });
        }
    })
}

#[cfg(test)]
#[path = "signature_tests.rs"]
mod tests;
