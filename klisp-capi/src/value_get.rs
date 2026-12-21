use std::ffi::c_char;
use std::ptr;

use klisp::{Value, VariantVal};

use crate::args::text_arg;
use crate::error::klisp_error;
use crate::guard::status_guard;
use crate::handle::{at, read, read_text};
use crate::out::{fill_pair, null_output, write_if_present};
use crate::status::klisp_status;
use crate::string::klisp_string;
use crate::value::{key_value, klisp_value, value_arg, wrong_kind};

/// Reads a part of the value behind `value` into a new owned handle.
///
/// # Safety
///
/// As for [`read`].
unsafe fn read_value(
    value: *const klisp_value,
    out: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce(&klisp_value) -> Result<Value, klisp_error>,
) -> klisp_status {
    unsafe {
        read(value, "value", out, ptr::null_mut(), out_error, |handle| {
            body(handle).map(klisp_value::into_raw)
        })
    }
}

fn variant(handle: &klisp_value) -> Result<&VariantVal, klisp_error> {
    match handle.value() {
        Value::Variant(variant) => Ok(variant),
        other => Err(wrong_kind("variant", other)),
    }
}

/// Writes the estimated heap byte size of `value` to `*out`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_heap_bytes(
    value: *const klisp_value,
    out: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(value, "value", out, 0, out_error, |handle| {
            Ok(handle.value().heap_bytes())
        })
    }
}

/// Writes the int held by `value` to `*out`.
///
/// Like every `klisp_value_get_*` accessor that returns a status: a null
/// argument, or a value of another kind, returns
/// `KLISP_STATUS_INVALID_ARGUMENT` and sets the non-null outputs to zero,
/// false or `NULL`. `*out_error` receives a new `klisp_error` on failure and
/// `NULL` on success when `out_error` is not null.
///
/// # Safety
///
/// `value` is null or a live value handle. `out` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_int(
    value: *const klisp_value,
    out: *mut i64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(value, "value", out, 0, out_error, |handle| {
            match handle.value() {
                Value::Int(n) => Ok(*n),
                other => Err(wrong_kind("int", other)),
            }
        })
    }
}

/// Writes the float held by `value` to `*out`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_float(
    value: *const klisp_value,
    out: *mut f64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(value, "value", out, 0.0, out_error, |handle| {
            match handle.value() {
                Value::Float(x) => Ok(*x),
                other => Err(wrong_kind("float", other)),
            }
        })
    }
}

/// Writes the bool held by `value` to `*out`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_bool(
    value: *const klisp_value,
    out: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            value,
            "value",
            out,
            false,
            out_error,
            |handle| match handle.value() {
                Value::Bool(b) => Ok(*b),
                other => Err(wrong_kind("bool", other)),
            },
        )
    }
}

/// Writes the UTF-8 text held by a text value to `*out_text` and its length
/// in bytes to `*out_len`. The text is borrowed from `value` and stays valid
/// until that handle is freed. It is not NUL-terminated.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_text(
    value: *const klisp_value,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(
            value,
            "value",
            out_text,
            out_len,
            out_error,
            |handle| match handle.value() {
                Value::Text(text) => Ok(&**text),
                other => Err(wrong_kind("text", other)),
            },
        )
    }
}

/// Writes the UTF-8 encoding of the char held by `value` (1 to 4 bytes) to
/// `*out_text` and `*out_len`. The bytes are borrowed from `value` and stay
/// valid until that handle is freed. They are not NUL-terminated.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_char(
    value: *const klisp_value,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(value, "value", out_text, out_len, out_error, |handle| {
            handle
                .char_text()
                .ok_or_else(|| wrong_kind("char", handle.value()))
        })
    }
}

/// Writes the number of items of a list, tuple or set, of entries of a map,
/// or of fields of a record to `*out`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_length(
    value: *const klisp_value,
    out: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(value, "value", out, 0, out_error, |handle| {
            match handle.value() {
                Value::List(items) => Ok(items.len()),
                Value::Tuple(items) => Ok(items.len()),
                Value::Map(entries) => Ok(entries.len()),
                Value::Set(items) => Ok(items.len()),
                Value::Record(fields) => Ok(fields.len()),
                other => Err(wrong_kind("list, tuple, map, set or record", other)),
            }
        })
    }
}

/// Writes a new handle to item `index` of a list, tuple or set to
/// `*out_item`; the caller frees it with `klisp_value_free`. Set items come
/// in klisp's key order: ints, then bools, then chars, then texts, each
/// ascending. An `index` at or past the length returns
/// `KLISP_STATUS_INVALID_ARGUMENT`. A list or tuple item is reached in
/// constant time; a set item in time linear in `index`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_item` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_item(
    value: *const klisp_value,
    index: usize,
    out_item: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_value(value, out_item, out_error, |handle| match handle.value() {
            Value::List(items) => at(items.as_slice().get(index).cloned(), index, items.len()),
            Value::Tuple(items) => at(items.get(index).cloned(), index, items.len()),
            Value::Set(items) => at(items.iter().nth(index).map(key_value), index, items.len()),
            other => Err(wrong_kind("list, tuple or set", other)),
        })
    }
}

/// Writes new handles to the key and the value of entry `index` of a map to
/// `*out_key` and `*out_value`; the caller frees both. Entries come in the
/// key order `klisp_value_get_item` uses for sets. An `index` at or past the
/// length returns `KLISP_STATUS_INVALID_ARGUMENT`. An entry is reached in
/// time linear in `index`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_key`, `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_entry(
    value: *const klisp_value,
    index: usize,
    out_key: *mut *mut klisp_value,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill_pair(
                out_key,
                out_value,
                (ptr::null_mut(), ptr::null_mut()),
                || {
                    let (key, entry) = match value_arg(value, "value")?.value() {
                        Value::Map(entries) => at(entries.iter().nth(index), index, entries.len()),
                        other => Err(wrong_kind("map", other)),
                    }?;
                    Ok((
                        klisp_value::into_raw(key_value(key)),
                        klisp_value::into_raw(entry.clone()),
                    ))
                },
            )
        })
    }
}

/// Writes the UTF-8 name of field `index` of a record to `*out_text` and
/// `*out_len`. Fields come sorted by name, bytewise. The name is borrowed
/// from `value` and stays valid until that handle is freed; it is not
/// NUL-terminated. An `index` at or past the field count returns
/// `KLISP_STATUS_INVALID_ARGUMENT`. A name is reached in time linear in
/// `index`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_field_name(
    value: *const klisp_value,
    index: usize,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(
            value,
            "value",
            out_text,
            out_len,
            out_error,
            |handle| match handle.value() {
                Value::Record(fields) => {
                    at(fields.keys().nth(index), index, fields.len()).map(|name| &**name)
                }
                other => Err(wrong_kind("record", other)),
            },
        )
    }
}

/// Writes a new handle to the record field named by the `name_len` UTF-8
/// bytes at `name` to `*out_field`; the caller frees it. A record without
/// that field returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `value` is null or a live value handle. `name` is null or valid for
/// reading `name_len` bytes. `out_field` and `out_error` are null or valid
/// for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_field(
    value: *const klisp_value,
    name: *const c_char,
    name_len: usize,
    out_field: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_value(value, out_field, out_error, |handle| {
            let Value::Record(fields) = handle.value() else {
                return Err(wrong_kind("record", handle.value()));
            };
            let name = text_arg(name, name_len, "name")?;
            fields.get(name).cloned().ok_or_else(|| {
                klisp_error::invalid_argument(format!("record has no field `{name}`"))
            })
        })
    }
}

/// Writes whether an option value is `some` to `*out`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_is_some(
    value: *const klisp_value,
    out: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            value,
            "value",
            out,
            false,
            out_error,
            |handle| match handle.value() {
                Value::Option(inner) => Ok(inner.is_some()),
                other => Err(wrong_kind("option", other)),
            },
        )
    }
}

/// Writes a new handle to the value inside a `some` option to `*out_inner`;
/// the caller frees it. A `none` option returns
/// `KLISP_STATUS_INVALID_ARGUMENT`: test it first with
/// `klisp_value_get_is_some`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_inner` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_some(
    value: *const klisp_value,
    out_inner: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_value(value, out_inner, out_error, |handle| match handle.value() {
            Value::Option(Some(inner)) => Ok((**inner).clone()),
            Value::Option(None) => Err(klisp_error::invalid_argument("option is none")),
            other => Err(wrong_kind("option", other)),
        })
    }
}

/// Writes the UTF-8 enum name of a variant value to `*out_text` and
/// `*out_len`, borrowed from `value` until that handle is freed and not
/// NUL-terminated.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_enum_name(
    value: *const klisp_value,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(value, "value", out_text, out_len, out_error, |handle| {
            variant(handle).map(|variant| &*variant.enum_name)
        })
    }
}

/// Writes the UTF-8 tag of a variant value to `*out_text` and `*out_len`,
/// borrowed from `value` until that handle is freed and not NUL-terminated.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_tag(
    value: *const klisp_value,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(value, "value", out_text, out_len, out_error, |handle| {
            variant(handle).map(|variant| &*variant.tag)
        })
    }
}

/// Writes whether a variant value carries a payload to `*out`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_has_payload(
    value: *const klisp_value,
    out: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(value, "value", out, false, out_error, |handle| {
            variant(handle).map(|variant| variant.payload.is_some())
        })
    }
}

/// Writes a new handle to the payload of a variant value to `*out_payload`;
/// the caller frees it. A variant without a payload returns
/// `KLISP_STATUS_INVALID_ARGUMENT`: test it first with
/// `klisp_value_get_has_payload`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_payload` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_payload(
    value: *const klisp_value,
    out_payload: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_value(value, out_payload, out_error, |handle| {
            variant(handle)?
                .payload
                .clone()
                .ok_or_else(|| klisp_error::invalid_argument("variant has no payload"))
        })
    }
}

/// Writes the UTF-8 nominal type tag and raw byte payload of a
/// `KLISP_VALUE_KIND_OPAQUE` value to `*out_tag`/`*out_tag_len` and
/// `*out_bytes`/`*out_bytes_len`. Both views are borrowed from `value` and
/// stay valid until that handle is freed; the tag is not NUL-terminated.
/// On failure every non-null output is cleared to `NULL` or `0`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_tag`, `out_tag_len`,
/// `out_bytes`, `out_bytes_len` and `out_error` are null or valid for one
/// write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_opaque(
    value: *const klisp_value,
    out_tag: *mut *const c_char,
    out_tag_len: *mut usize,
    out_bytes: *mut *const u8,
    out_bytes_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            write_if_present(out_tag, ptr::null());
            write_if_present(out_tag_len, 0);
            write_if_present(out_bytes, ptr::null());
            write_if_present(out_bytes_len, 0);
            if out_tag.is_null()
                || out_tag_len.is_null()
                || out_bytes.is_null()
                || out_bytes_len.is_null()
            {
                return Err(null_output());
            }
            let Value::Opaque(opaque) = value_arg(value, "value")?.value() else {
                return Err(wrong_kind("opaque", value_arg(value, "value")?.value()));
            };
            let tag = opaque.tag();
            let bytes = opaque.bytes();
            out_tag.write(tag.as_ptr().cast::<c_char>());
            out_tag_len.write(tag.len());
            out_bytes.write(bytes.as_ptr());
            out_bytes_len.write(bytes.len());
            Ok(())
        })
    }
}

/// Writes the raw byte payload of a `KLISP_VALUE_KIND_BYTES` value to
/// `*out_bytes` and `*out_bytes_len`. The view is borrowed from `value` and
/// stays valid until that handle is freed. On failure every non-null output
/// is cleared to `NULL` or `0`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_bytes`, `out_bytes_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_bytes(
    value: *const klisp_value,
    out_bytes: *mut *const u8,
    out_bytes_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            write_if_present(out_bytes, ptr::null());
            write_if_present(out_bytes_len, 0);
            if out_bytes.is_null() || out_bytes_len.is_null() {
                return Err(null_output());
            }
            let Value::Bytes(bytes) = value_arg(value, "value")?.value() else {
                return Err(wrong_kind("bytes", value_arg(value, "value")?.value()));
            };
            out_bytes.write(bytes.as_ptr());
            out_bytes_len.write(bytes.len());
            Ok(())
        })
    }
}

/// Writes a new handle to the pipe blueprint of a `KLISP_VALUE_KIND_PIPE`
/// value to `*out_pipe`; the caller frees it with `klisp_pipe_free` (`pipe`
/// feature).
///
/// # Safety
///
/// `value` is null or a live value handle. `out_pipe` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_pipe(
    value: *const klisp_value,
    out_pipe: *mut *mut crate::pipe::klisp_pipe,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            value,
            "value",
            out_pipe,
            ptr::null_mut(),
            out_error,
            |handle| match handle.value() {
                Value::Pipe(pipe) => Ok(crate::pipe::klisp_pipe::into_raw(std::sync::Arc::clone(
                    &pipe.0,
                ))),
                other => Err(wrong_kind("a pipe", other)),
            },
        )
    }
}

/// Renders a `KLISP_VALUE_KIND_DYN` value as canonical RFC 8259 JSON text and
/// writes it to `*out_text` as a new `klisp_string`; the caller frees it with
/// `klisp_string_free`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_text` and `out_error` are null
/// or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_dyn_to_json(
    value: *const klisp_value,
    out_text: *mut *mut klisp_string,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            value,
            "value",
            out_text,
            ptr::null_mut(),
            out_error,
            |handle| match handle.value() {
                Value::Dyn(dyn_val) => Ok(klisp_string::into_raw(dyn_val.to_json())),
                other => Err(wrong_kind("dyn", other)),
            },
        )
    }
}

/// Writes whether a `KLISP_VALUE_KIND_RESULT` value is `(ok ...)` to
/// `*out_is_ok`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_is_ok` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_is_ok(
    value: *const klisp_value,
    out_is_ok: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            value,
            "value",
            out_is_ok,
            false,
            out_error,
            |handle| match handle.value() {
                Value::Result(res) => Ok(res.is_ok()),
                other => Err(wrong_kind("result", other)),
            },
        )
    }
}

/// Writes a new handle to the inner value of a `KLISP_VALUE_KIND_RESULT` value
/// (whether `ok` or `err`) to `*out_payload`; the caller frees it with
/// `klisp_value_free`.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_payload` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_get_result_payload(
    value: *const klisp_value,
    out_payload: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_value(value, out_payload, out_error, |handle| {
            match handle.value() {
                Value::Result(Ok(inner) | Err(inner)) => Ok((**inner).clone()),
                other => Err(wrong_kind("result", other)),
            }
        })
    }
}
