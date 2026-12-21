use std::ffi::{c_char, c_void};
use std::ptr;
use std::sync::Arc;

use klisp::{DynVal, HostDynCodec, Value};

use crate::args::{non_empty, slice_arg, text_arg};
use crate::dialect::{change_builder, klisp_dialect_builder, klisp_user_data_free_fn};
use crate::error::klisp_error;
use crate::guard::status_guard;
use crate::handle::handle_arg_mut;
use crate::status::klisp_status;
use crate::value::{klisp_value, value_arg, wrong_kind};

/// Where a `klisp_dyn_decode_fn` callback puts its answer for one opaque
/// `(decode ...)` step. Opaque.
///
/// Valid only during that callback and only on that callback's thread. The
/// callback answers with `klisp_dyn_decode_result_set_bytes` or
/// `klisp_dyn_decode_result_set_error` (the last call wins; setting neither
/// fails the decode with an error message).
#[allow(non_camel_case_types)]
pub struct klisp_dyn_decode_result {
    outcome: Option<Result<Vec<u8>, String>>,
}

/// Where a `klisp_dyn_encode_fn` callback puts its answer for one opaque
/// `(encode ...)` step. Opaque.
///
/// Valid only during that callback and only on that callback's thread. The
/// callback answers with `klisp_dyn_encode_result_set_dyn` or
/// `klisp_dyn_encode_result_set_error` (the last call wins; setting neither
/// fails the encode with a body error).
#[allow(non_camel_case_types)]
pub struct klisp_dyn_encode_result {
    outcome: Option<Result<DynVal, String>>,
}

/// Host callback that decodes a `KLISP_VALUE_KIND_DYN` value into the raw byte
/// payload of a registered nominal opaque type.
///
/// Called with the `user_data` given at registration, a borrowed
/// `KLISP_VALUE_KIND_DYN` handle `dyn_val` (valid during the call and safe to
/// pass to `klisp_value_dyn_to_json` and `klisp_value_clone`), and an opaque
/// `result` valid only during the call on the calling thread.
///
/// klisp may invoke the callback concurrently from any thread that calls a
/// `klisp_compiled_fn` built from the dialect, so it must be thread-safe,
/// deterministic, bounded in stack depth, and must never unwind or `longjmp`
/// across FFI.
#[allow(non_camel_case_types)]
pub type klisp_dyn_decode_fn = Option<
    unsafe extern "C" fn(
        user_data: *mut c_void,
        dyn_val: *const klisp_value,
        result: *mut klisp_dyn_decode_result,
    ),
>;

/// Host callback that encodes the raw byte payload of a registered nominal
/// opaque type into a `KLISP_VALUE_KIND_DYN` value.
///
/// Called with the `user_data` given at registration, `bytes_len` raw bytes at
/// `bytes` (null when `bytes_len` is 0), and an opaque `result` valid only
/// during the call on the calling thread.
///
/// klisp may invoke the callback concurrently from any thread that calls a
/// `klisp_compiled_fn` built from the dialect, so it must be thread-safe,
/// deterministic, bounded in stack depth, and must never unwind or `longjmp`
/// across FFI.
#[allow(non_camel_case_types)]
pub type klisp_dyn_encode_fn = Option<
    unsafe extern "C" fn(
        user_data: *mut c_void,
        bytes: *const u8,
        bytes_len: usize,
        result: *mut klisp_dyn_encode_result,
    ),
>;

struct HostDynCodecAdapter {
    decode_cb: klisp_dyn_decode_fn,
    encode_cb: klisp_dyn_encode_fn,
    user_data: *mut c_void,
    free_user_data: klisp_user_data_free_fn,
}

unsafe impl Send for HostDynCodecAdapter {}

unsafe impl Sync for HostDynCodecAdapter {}

impl HostDynCodec for HostDynCodecAdapter {
    fn decode(&self, value: &DynVal) -> Result<Vec<u8>, String> {
        let dyn_handle = klisp_value::new_arc(Value::dyn_val(value.clone()));
        let mut result = klisp_dyn_decode_result { outcome: None };
        if let Some(decode_cb) = self.decode_cb {
            unsafe { decode_cb(self.user_data, Arc::as_ptr(&dyn_handle), &mut result) };
        }
        result.outcome.unwrap_or_else(|| {
            Err("opaque dyn decode callback set neither bytes nor an error".to_string())
        })
    }

    fn encode(&self, bytes: &[u8]) -> Result<DynVal, String> {
        let bytes_ptr = if bytes.is_empty() {
            ptr::null()
        } else {
            bytes.as_ptr()
        };
        let mut result = klisp_dyn_encode_result { outcome: None };
        if let Some(encode_cb) = self.encode_cb {
            unsafe { encode_cb(self.user_data, bytes_ptr, bytes.len(), &mut result) };
        }
        result.outcome.unwrap_or_else(|| {
            Err("opaque dyn encode callback set neither a dyn value nor an error".to_string())
        })
    }
}

impl Drop for HostDynCodecAdapter {
    fn drop(&mut self) {
        if let Some(free_user_data) = self.free_user_data {
            unsafe { free_user_data(self.user_data) };
        }
    }
}

struct ValidationCodec;

impl HostDynCodec for ValidationCodec {
    fn decode(&self, _value: &DynVal) -> Result<Vec<u8>, String> {
        unreachable!("validation codec is never invoked")
    }

    fn encode(&self, _bytes: &[u8]) -> Result<DynVal, String> {
        unreachable!("validation codec is never invoked")
    }
}

/// Registers a host dynamic codec (`Dialect::opaque_dyn_codec_arc`) for the
/// registered nominal opaque type named by `type_name` (`type_name_len` UTF-8
/// bytes).
///
/// On success klisp owns `user_data`: when the builder, every dialect built
/// from it, and every compiled function referencing this codec are freed,
/// klisp calls `free_user_data(user_data)` once (a null `free_user_data`
/// leaves `user_data` to the host). On failure klisp takes nothing and never
/// calls `decode_cb`, `encode_cb`, or `free_user_data`.
///
/// A null `builder`, `decode_cb`, or `encode_cb`, an empty or invalid UTF-8
/// `type_name`, an unregistered opaque type, or a duplicate codec returns
/// `KLISP_STATUS_INVALID_ARGUMENT` and leaves the builder unchanged.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `type_name` is null or valid for reading `type_name_len` bytes. `decode_cb`,
/// `encode_cb`, and `free_user_data` are null or functions meeting their
/// callback contracts for as long as klisp holds them. `out_error` is null or
/// valid for one write.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_opaque_dyn_codec(
    builder: *mut klisp_dialect_builder,
    type_name: *const c_char,
    type_name_len: usize,
    decode_cb: klisp_dyn_decode_fn,
    encode_cb: klisp_dyn_encode_fn,
    user_data: *mut c_void,
    free_user_data: klisp_user_data_free_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            if decode_cb.is_none() {
                return Err(klisp_error::invalid_argument("decode_cb is null"));
            }
            if encode_cb.is_none() {
                return Err(klisp_error::invalid_argument("encode_cb is null"));
            }
            let type_name = non_empty(
                text_arg(type_name, type_name_len, "type_name")?,
                "type_name",
            )?
            .to_string();
            builder.try_update(|dialect| {
                let candidate = dialect
                    .clone()
                    .opaque_dyn_codec(type_name.clone(), ValidationCodec);
                candidate
                    .validate_opaque_types()
                    .map_err(|diag| klisp_error::invalid_argument(diag.message))?;
                let adapter = Arc::new(HostDynCodecAdapter {
                    decode_cb,
                    encode_cb,
                    user_data,
                    free_user_data,
                });
                Ok(dialect.opaque_dyn_codec_arc(type_name, adapter))
            })
        })
    }
}

/// Sets the decoded opaque byte payload of the active `klisp_dyn_decode_fn`
/// call by copying `len` bytes from `bytes` (`bytes` may be null when `len` is
/// 0). Replaces any outcome previously set on `result`.
///
/// A null `result`, or a null `bytes` with a non-zero `len`, returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `result` is null or the live result handle passed to the active
/// `klisp_dyn_decode_fn`. `bytes` is null or valid for reading `len` bytes.
/// `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dyn_decode_result_set_bytes(
    result: *mut klisp_dyn_decode_result,
    bytes: *const u8,
    len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let result = handle_arg_mut(result, "result")?;
            let bytes = slice_arg(bytes, len, "bytes")?;
            result.outcome = Some(Ok(bytes.to_vec()));
            Ok(())
        })
    }
}

/// Reports a decode failure from the active `klisp_dyn_decode_fn` call with
/// the `len` UTF-8 bytes at `message` (copied). Replaces any outcome
/// previously set on `result`.
///
/// A null `result`, invalid UTF-8, or a null `message` with a non-zero `len`
/// returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `result` is null or the live result handle passed to the active
/// `klisp_dyn_decode_fn`. `message` is null or valid for reading `len` bytes.
/// `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dyn_decode_result_set_error(
    result: *mut klisp_dyn_decode_result,
    message: *const c_char,
    len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let result = handle_arg_mut(result, "result")?;
            let message = text_arg(message, len, "message")?.to_string();
            result.outcome = Some(Err(message));
            Ok(())
        })
    }
}

/// Sets the encoded `KLISP_VALUE_KIND_DYN` value of the active
/// `klisp_dyn_encode_fn` call by borrowing and cloning `dyn_val` (the caller
/// still owns and frees `dyn_val`). Replaces any outcome previously set on
/// `result`.
///
/// A null `result` or `dyn_val`, or a `dyn_val` whose kind is not
/// `KLISP_VALUE_KIND_DYN`, returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `result` is null or the live result handle passed to the active
/// `klisp_dyn_encode_fn`. `dyn_val` is null or a live value handle. `out_error`
/// is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dyn_encode_result_set_dyn(
    result: *mut klisp_dyn_encode_result,
    dyn_val: *const klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let result = handle_arg_mut(result, "result")?;
            let val = value_arg(dyn_val, "dyn_val")?;
            match val.value() {
                Value::Dyn(d) => {
                    result.outcome = Some(Ok((**d).clone()));
                    Ok(())
                }
                other => Err(wrong_kind("dyn", other)),
            }
        })
    }
}

/// Reports an encode failure from the active `klisp_dyn_encode_fn` call with
/// the `len` UTF-8 bytes at `message` (copied). Replaces any outcome
/// previously set on `result`.
///
/// A null `result`, invalid UTF-8, or a null `message` with a non-zero `len`
/// returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `result` is null or the live result handle passed to the active
/// `klisp_dyn_encode_fn`. `message` is null or valid for reading `len` bytes.
/// `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dyn_encode_result_set_error(
    result: *mut klisp_dyn_encode_result,
    message: *const c_char,
    len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let result = handle_arg_mut(result, "result")?;
            let message = text_arg(message, len, "message")?.to_string();
            result.outcome = Some(Err(message));
            Ok(())
        })
    }
}

#[cfg(test)]
#[path = "dyn_codec_tests.rs"]
mod tests;
