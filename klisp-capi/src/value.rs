use std::ptr;
use std::sync::Arc;

use klisp::{Key, Value};

use crate::args::slice_arg;
use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::handle_arg;
use crate::out::fill;
use crate::status::klisp_status;

/// The kind of a `klisp_value`: which variant of klisp's `Value` it holds.
#[allow(non_camel_case_types)]
pub type klisp_value_kind = i32;

/// Not a value: `klisp_value_get_kind` returns it for a null handle.
pub const KLISP_VALUE_KIND_INVALID: klisp_value_kind = 0;

/// A 64-bit signed integer (`klisp_value_get_int`).
pub const KLISP_VALUE_KIND_INT: klisp_value_kind = 1;

/// A finite 64-bit float (`klisp_value_get_float`).
pub const KLISP_VALUE_KIND_FLOAT: klisp_value_kind = 2;

/// A boolean (`klisp_value_get_bool`).
pub const KLISP_VALUE_KIND_BOOL: klisp_value_kind = 3;

/// UTF-8 text (`klisp_value_get_text`).
pub const KLISP_VALUE_KIND_TEXT: klisp_value_kind = 4;

/// One Unicode scalar value (`klisp_value_get_char`). Chars are not a
/// boundary type: a compiled function refuses them as arguments.
pub const KLISP_VALUE_KIND_CHAR: klisp_value_kind = 5;

/// The zero-payload `unit` value.
pub const KLISP_VALUE_KIND_UNIT: klisp_value_kind = 6;

/// A list (`klisp_value_get_length`, `klisp_value_get_item`).
pub const KLISP_VALUE_KIND_LIST: klisp_value_kind = 7;

/// A tuple of two or more items (`klisp_value_get_length`,
/// `klisp_value_get_item`).
pub const KLISP_VALUE_KIND_TUPLE: klisp_value_kind = 8;

/// A map from scalar keys to values (`klisp_value_get_length`,
/// `klisp_value_get_entry`).
pub const KLISP_VALUE_KIND_MAP: klisp_value_kind = 9;

/// A set of scalar keys (`klisp_value_get_length`, `klisp_value_get_item`).
pub const KLISP_VALUE_KIND_SET: klisp_value_kind = 10;

/// A structural record with named fields (`klisp_value_get_length`,
/// `klisp_value_get_field_name`, `klisp_value_get_field`).
pub const KLISP_VALUE_KIND_RECORD: klisp_value_kind = 11;

/// An option, `none` or `some` (`klisp_value_get_is_some`,
/// `klisp_value_get_some`).
pub const KLISP_VALUE_KIND_OPTION: klisp_value_kind = 12;

/// A nominal variant of an enum (`klisp_value_get_enum_name`,
/// `klisp_value_get_tag`, `klisp_value_get_has_payload`,
/// `klisp_value_get_payload`).
pub const KLISP_VALUE_KIND_VARIANT: klisp_value_kind = 13;

/// A lazy stream blueprint (`klisp_value_get_pipe`, `pipe` feature).
pub const KLISP_VALUE_KIND_PIPE: klisp_value_kind = 14;

/// A host-registered nominal bytes-backed opaque value
/// (`klisp_value_get_opaque`).
pub const KLISP_VALUE_KIND_OPAQUE: klisp_value_kind = 15;

/// An immutable raw byte buffer (`klisp_value_get_bytes`).
pub const KLISP_VALUE_KIND_BYTES: klisp_value_kind = 16;

/// An immutable JSON-like dynamic value tree (`klisp_value_dyn_to_json`).
pub const KLISP_VALUE_KIND_DYN: klisp_value_kind = 17;

/// A `(result T E)` value, `(ok v)` or `(err e)` (`klisp_value_get_is_ok`,
/// `klisp_value_get_result_payload`).
pub const KLISP_VALUE_KIND_RESULT: klisp_value_kind = 18;

/// A value this header does not name, such as a function, which never
/// crosses the C boundary in this version, or a variant from a newer klisp.
/// Its value stays apart from the named kinds so new ones never collide.
pub const KLISP_VALUE_KIND_UNKNOWN: klisp_value_kind = 255;

/// An immutable klisp value. Opaque and reference-counted: every handle a
/// call returns is owned by the caller and released with `klisp_value_free`;
/// `klisp_value_clone` adds a reference without copying. Calls borrow the
/// handles they are given and never consume them. A value never changes
/// after it is built, so threads may read, clone and free handles to the
/// same value concurrently; only freeing a handle must not race with a read
/// through that same handle. Views an accessor borrows from a handle (text,
/// field names, enum names and tags) stay valid until that handle is freed.
#[allow(non_camel_case_types)]
pub struct klisp_value {
    value: Value,
    char_utf8: [u8; 4],
}

impl klisp_value {
    pub(crate) fn new_arc(value: Value) -> Arc<klisp_value> {
        let mut char_utf8 = [0; 4];
        if let Value::Char(c) = value {
            c.encode_utf8(&mut char_utf8);
        }
        Arc::new(klisp_value { value, char_utf8 })
    }

    pub(crate) fn into_raw(value: Value) -> *mut klisp_value {
        Arc::into_raw(Self::new_arc(value)).cast_mut()
    }

    pub(crate) fn value(&self) -> &Value {
        &self.value
    }

    pub(crate) fn char_text(&self) -> Option<&str> {
        match self.value {
            Value::Char(c) => std::str::from_utf8(&self.char_utf8[..c.len_utf8()]).ok(),
            _ => None,
        }
    }
}

pub(crate) fn wrong_kind(expected: &str, found: &Value) -> klisp_error {
    klisp_error::invalid_argument(format!("expected {expected}, found {}", found.type_name()))
}

pub(crate) fn key_value(key: &Key) -> Value {
    key.to_value()
}

/// Borrows the value behind a handle.
///
/// # Safety
///
/// `value` is null or a live handle from this library that stays alive for `'a`.
pub(crate) unsafe fn value_arg<'a>(
    value: *const klisp_value,
    what: &str,
) -> Result<&'a klisp_value, klisp_error> {
    unsafe { handle_arg(value, what) }
}

/// Clones the values behind `len` borrowed handles.
///
/// # Safety
///
/// When `len` is not 0, `items` is null or valid for reading `len` pointers,
/// each null or a live handle from this library.
pub(crate) unsafe fn values_arg(
    items: *const *const klisp_value,
    len: usize,
    what: &str,
) -> Result<Vec<Value>, klisp_error> {
    let handles = unsafe { slice_arg(items, len, what) }?;
    let mut out = Vec::with_capacity(handles.len());
    for (index, &handle) in handles.iter().enumerate() {
        match unsafe { handle.as_ref() } {
            Some(value) => out.push(value.value().clone()),
            None => {
                return Err(klisp_error::invalid_argument(format!(
                    "{what}[{index}] is null"
                )));
            }
        }
    }
    Ok(out)
}

/// Runs `body` under the status guard and writes the value it builds to
/// `*out_value` as a new handle, or `NULL` on failure.
///
/// # Safety
///
/// `out_value` and `out_error` are null or valid for one write each.
pub(crate) unsafe fn value_status(
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce() -> Result<Value, klisp_error>,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_value, ptr::null_mut(), || {
                body().map(klisp_value::into_raw)
            })
        })
    }
}

fn kind_of(value: &Value) -> klisp_value_kind {
    match value {
        Value::Int(_) => KLISP_VALUE_KIND_INT,
        Value::Float(_) => KLISP_VALUE_KIND_FLOAT,
        Value::Bool(_) => KLISP_VALUE_KIND_BOOL,
        Value::Text(_) => KLISP_VALUE_KIND_TEXT,
        Value::Bytes(_) => KLISP_VALUE_KIND_BYTES,
        Value::Char(_) => KLISP_VALUE_KIND_CHAR,
        Value::Unit => KLISP_VALUE_KIND_UNIT,
        Value::List(_) => KLISP_VALUE_KIND_LIST,
        Value::Tuple(_) => KLISP_VALUE_KIND_TUPLE,
        Value::Map(_) => KLISP_VALUE_KIND_MAP,
        Value::Set(_) => KLISP_VALUE_KIND_SET,
        Value::Record(_) => KLISP_VALUE_KIND_RECORD,
        Value::Option(_) => KLISP_VALUE_KIND_OPTION,
        Value::Variant(_) => KLISP_VALUE_KIND_VARIANT,
        Value::Pipe(_) => KLISP_VALUE_KIND_PIPE,
        Value::Opaque(_) => KLISP_VALUE_KIND_OPAQUE,
        Value::Dyn(_) => KLISP_VALUE_KIND_DYN,
        Value::Result(_) => KLISP_VALUE_KIND_RESULT,
        _ => KLISP_VALUE_KIND_UNKNOWN,
    }
}

/// The kind of `value`, or `KLISP_VALUE_KIND_INVALID` when `value` is null.
///
/// # Safety
///
/// `value` is null or a live handle from this library, not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_kind(value: *const klisp_value) -> klisp_value_kind {
    value_guard(KLISP_VALUE_KIND_INVALID, || {
        unsafe { value.as_ref() }.map_or(KLISP_VALUE_KIND_INVALID, |value| kind_of(&value.value))
    })
}

/// Returns a new handle to the same value, adding a reference without
/// copying; free it with `klisp_value_free` like any other handle. The
/// returned pointer may equal `value`. Returns `NULL` when `value` is null.
///
/// # Safety
///
/// `value` is null or a live handle from this library, not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_clone(value: *const klisp_value) -> *mut klisp_value {
    value_guard(ptr::null_mut(), || {
        if value.is_null() {
            return ptr::null_mut();
        }
        unsafe { Arc::increment_strong_count(value) };
        value.cast_mut()
    })
}

/// Releases one handle to a value. The value and the views borrowed from it
/// are freed with its last handle. Null is a no-op.
///
/// # Safety
///
/// `value` is null or a handle from this library that is not freed again
/// and not read through after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_free(value: *mut klisp_value) {
    value_guard((), || {
        if !value.is_null() {
            drop(unsafe { Arc::from_raw(value.cast_const()) });
        }
    })
}

#[cfg(test)]
#[path = "value_tests.rs"]
mod tests;
