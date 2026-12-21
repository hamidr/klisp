use std::collections::BTreeMap;
use std::ffi::c_char;
use std::sync::Arc;

use klisp::{DynVal, Key, OrdMap, Value};

use crate::args::{names_arg, non_empty, slice_arg, source_limits, text_arg};
use crate::error::klisp_error;
use crate::status::klisp_status;
use crate::value::{klisp_value, value_arg, value_status, values_arg};
use crate::value_edn::{KLISP_DEFAULT_MAX_NESTING, KLISP_DEFAULT_MAX_SOURCE_BYTES};

fn scalar_key(value: &Value, what: &str) -> Result<Key, klisp_error> {
    value.key().ok_or_else(|| {
        klisp_error::invalid_argument(format!(
            "{what} must be an int, bool, text or char, found {}",
            value.type_name()
        ))
    })
}

fn single_char(text: &str) -> Result<char, klisp_error> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Ok(c),
        _ => Err(klisp_error::invalid_argument(
            "char text must hold exactly one Unicode scalar value",
        )),
    }
}

/// Builds an int value and writes the new handle to `*out_value`.
///
/// Like every `klisp_value_new_*` constructor: the caller owns the new
/// handle and frees it with `klisp_value_free`; on failure `*out_value` is
/// set to `NULL`. Returns `KLISP_STATUS_INVALID_ARGUMENT` when `out_value`
/// is null. The status and the optional error out-parameter follow
/// `klisp_status`: `*out_error` receives a new `klisp_error` on failure and
/// `NULL` on success when `out_error` is not null.
///
/// # Safety
///
/// `out_value` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_int(
    value: i64,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { value_status(out_value, out_error, || Ok(Value::Int(value))) }
}

/// Builds a float value. A NaN or infinite `value` returns
/// `KLISP_STATUS_INVALID_ARGUMENT`: klisp floats are finite.
///
/// # Safety
///
/// `out_value` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_float(
    value: f64,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            if value.is_finite() {
                Ok(Value::Float(value))
            } else {
                Err(klisp_error::invalid_argument("float is not finite"))
            }
        })
    }
}

/// Builds a bool value.
///
/// # Safety
///
/// `out_value` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_bool(
    value: bool,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { value_status(out_value, out_error, || Ok(Value::Bool(value))) }
}

/// Builds a text value from `len` bytes of UTF-8 at `text`, copying them.
/// `text` may be null when `len` is 0. Invalid UTF-8 returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `text` is null or valid for reading `len` bytes. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_text(
    text: *const c_char,
    len: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            text_arg(text, len, "text").map(Value::text)
        })
    }
}

/// Builds a char value from `len` bytes of UTF-8 at `text` that encode
/// exactly one Unicode scalar value. Anything else, including invalid
/// UTF-8, returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `text` is null or valid for reading `len` bytes. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_char(
    text: *const c_char,
    len: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            single_char(text_arg(text, len, "char text")?).map(Value::Char)
        })
    }
}

/// Builds the `unit` value.
///
/// # Safety
///
/// `out_value` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_unit(
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { value_status(out_value, out_error, || Ok(Value::Unit)) }
}

/// Builds the empty option, `none`.
///
/// # Safety
///
/// `out_value` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_none(
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { value_status(out_value, out_error, || Ok(Value::nil())) }
}

/// Builds the option `(some inner)`. `inner` is borrowed.
///
/// # Safety
///
/// `inner` is null or a live value handle. `out_value` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_some(
    inner: *const klisp_value,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            value_arg(inner, "inner").map(|inner| Value::some(inner.value().clone()))
        })
    }
}

/// Builds a list of the `len` values at `items`, in order. The handles are
/// borrowed; `items` may be null when `len` is 0. A null item returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `items` is null or valid for reading `len` pointers, each null or a live
/// value handle. `out_value` and `out_error` are null or valid for one write
/// each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_list(
    items: *const *const klisp_value,
    len: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            values_arg(items, len, "items").map(Value::list)
        })
    }
}

/// Builds a tuple of the `len` values at `items`, in order. The handles are
/// borrowed. A tuple has at least two items: a smaller `len` or a null item
/// returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `items` is null or valid for reading `len` pointers, each null or a live
/// value handle. `out_value` and `out_error` are null or valid for one write
/// each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_tuple(
    items: *const *const klisp_value,
    len: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            if len < 2 {
                return Err(klisp_error::invalid_argument(format!(
                    "a tuple needs at least 2 items, found {len}"
                )));
            }
            values_arg(items, len, "items").map(Value::tuple)
        })
    }
}

/// Builds a map from `len` entries: `keys[i]` maps to `values[i]`. The
/// handles are borrowed; both arrays may be null when `len` is 0. Each key
/// must be an int, bool, text, char, host opaque, or key-capable variant
/// value. A key of another kind, a repeated key or a null handle returns
/// `KLISP_STATUS_INVALID_ARGUMENT`. Only int, bool, text, opt-in opaque, and
/// keyed enum/script-opaque keys cross a compiled function's boundary.
///
/// # Safety
///
/// `keys` and `values` are null or valid for reading `len` pointers, each
/// null or a live value handle. `out_value` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_map(
    keys: *const *const klisp_value,
    values: *const *const klisp_value,
    len: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            let keys = values_arg(keys, len, "keys")?;
            let values = values_arg(values, len, "values")?;
            let mut map = OrdMap::new();
            for (index, (key, value)) in keys.iter().zip(values).enumerate() {
                let what = format!("keys[{index}]");
                if map.insert(scalar_key(key, &what)?, value).is_some() {
                    return Err(klisp_error::invalid_argument(format!(
                        "{what} repeats an earlier key"
                    )));
                }
            }
            Ok(Value::Map(map))
        })
    }
}

/// Builds a set of the `len` values at `items`. The handles are borrowed;
/// `items` may be null when `len` is 0. Each item must be an int, bool,
/// text, char, host opaque, or key-capable variant value; repeated items
/// collapse into one. An item of another kind or a null handle returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `items` is null or valid for reading `len` pointers, each null or a live
/// value handle. `out_value` and `out_error` are null or valid for one write
/// each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_set(
    items: *const *const klisp_value,
    len: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            let items = values_arg(items, len, "items")?;
            let keys = items
                .iter()
                .enumerate()
                .map(|(index, item)| scalar_key(item, &format!("items[{index}]")))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::set(keys))
        })
    }
}

/// Builds a record of `len` fields: the field named by the `name_lens[i]`
/// UTF-8 bytes at `names[i]` holds `values[i]`. Names and handles are
/// borrowed; the arrays may be null when `len` is 0. Invalid UTF-8, a
/// repeated name or a null pointer returns `KLISP_STATUS_INVALID_ARGUMENT`.
/// A record with no fields is allowed, but its EDN text reads back as an
/// empty map.
///
/// # Safety
///
/// `names`, `name_lens` and `values` are null or valid for reading `len`
/// items; each `names[i]` is null or valid for reading `name_lens[i]` bytes
/// and each `values[i]` is null or a live value handle. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_record(
    names: *const *const c_char,
    name_lens: *const usize,
    values: *const *const klisp_value,
    len: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            let names = names_arg(names, name_lens, len, "name")?;
            let values = values_arg(values, len, "values")?;
            let mut fields = BTreeMap::new();
            for (name, value) in names.zip(values) {
                let (what, name) = name?;
                if fields.insert(Arc::from(name), value).is_some() {
                    return Err(klisp_error::invalid_argument(format!(
                        "{what} repeats the field name `{name}`"
                    )));
                }
            }
            Ok(Value::record(fields))
        })
    }
}

/// Builds the variant `tag` of the enum `enum_name`, both given as UTF-8
/// pointer plus length, carrying `payload` when it is not null (borrowed)
/// and no payload when it is null. An empty or invalid UTF-8 name or tag
/// returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `enum_name` and `tag` are null or valid for reading `enum_name_len` and
/// `tag_len` bytes. `payload` is null or a live value handle. `out_value`
/// and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_variant(
    enum_name: *const c_char,
    enum_name_len: usize,
    tag: *const c_char,
    tag_len: usize,
    payload: *const klisp_value,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            let enum_name = non_empty(
                text_arg(enum_name, enum_name_len, "enum name")?,
                "enum name",
            )?;
            let tag = non_empty(text_arg(tag, tag_len, "tag")?, "tag")?;
            let payload = payload.as_ref().map(|payload| payload.value().clone());
            Ok(Value::variant(enum_name, tag, payload))
        })
    }
}

/// Builds a `KLISP_VALUE_KIND_BYTES` value by copying `bytes_len` raw bytes
/// from `bytes`. `bytes` may be null when `bytes_len` is 0. A null `bytes`
/// with non-zero `bytes_len` returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `bytes` is null or valid for reading `bytes_len` bytes. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_bytes(
    bytes: *const u8,
    bytes_len: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            let bytes = slice_arg(bytes, bytes_len, "bytes")?;
            Ok(Value::bytes(bytes))
        })
    }
}

/// Builds a host-registered nominal bytes-backed opaque value with nominal
/// type tag `tag` (`tag_len` UTF-8 bytes) and raw payload `bytes`
/// (`bytes_len` bytes), copying both. `bytes` may be null when `bytes_len` is
/// 0. An empty or invalid UTF-8 tag, or a null `bytes` with non-zero
/// `bytes_len`, returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `tag` is null or valid for reading `tag_len` bytes. `bytes` is null or
/// valid for reading `bytes_len` bytes. `out_value` and `out_error` are null
/// or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_opaque(
    tag: *const c_char,
    tag_len: usize,
    bytes: *const u8,
    bytes_len: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            let tag = non_empty(text_arg(tag, tag_len, "tag")?, "tag")?;
            let bytes = slice_arg(bytes, bytes_len, "bytes")?;
            Ok(Value::opaque_bytes(tag, bytes))
        })
    }
}

/// Builds a `KLISP_VALUE_KIND_PIPE` value wrapping `pipe` (`pipe` feature).
/// `pipe` is borrowed.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_value` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_pipe(
    pipe: *const crate::pipe::klisp_pipe,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            let pipe = crate::handle::handle_arg(pipe, "pipe")?.pipe();
            Ok(Value::Pipe(klisp::Pipe(std::sync::Arc::clone(pipe))))
        })
    }
}

/// Parses RFC 8259 JSON text (`json_len` UTF-8 bytes at `json`) into a
/// `KLISP_VALUE_KIND_DYN` value under default `SourceLimits`
/// (`KLISP_DEFAULT_MAX_SOURCE_BYTES`, `KLISP_DEFAULT_MAX_NESTING`).
///
/// Malformed JSON or a limit violation returns `KLISP_STATUS_VALUE_TEXT_ERROR`.
/// Invalid UTF-8 or a null `json` with a non-zero `json_len` returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `json` is null or valid for reading `json_len` bytes. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_dyn_from_json(
    json: *const c_char,
    json_len: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        klisp_value_new_dyn_from_json_with(
            json,
            json_len,
            KLISP_DEFAULT_MAX_SOURCE_BYTES,
            KLISP_DEFAULT_MAX_NESTING,
            out_value,
            out_error,
        )
    }
}

/// Parses RFC 8259 JSON text (`json_len` UTF-8 bytes at `json`) into a
/// `KLISP_VALUE_KIND_DYN` value under custom `max_bytes` and `max_nesting`
/// limits.
///
/// Malformed JSON or a limit violation returns `KLISP_STATUS_VALUE_TEXT_ERROR`.
/// Invalid UTF-8 or a null `json` with a non-zero `json_len` returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `json` is null or valid for reading `json_len` bytes. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_dyn_from_json_with(
    json: *const c_char,
    json_len: usize,
    max_bytes: usize,
    max_nesting: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            let text = text_arg(json, json_len, "json")?;
            let dyn_val = DynVal::from_json_with(text, source_limits(max_bytes, max_nesting))?;
            Ok(Value::dyn_val(dyn_val))
        })
    }
}

/// Builds the result `(ok value)`. `value` is borrowed.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_value` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_ok(
    value: *const klisp_value,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            value_arg(value, "value").map(|v| Value::ok(v.value().clone()))
        })
    }
}

/// Builds the result `(err value)`. `value` is borrowed.
///
/// # Safety
///
/// `value` is null or a live value handle. `out_value` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_value_new_err(
    value: *const klisp_value,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        value_status(out_value, out_error, || {
            value_arg(value, "value").map(|v| Value::err(v.value().clone()))
        })
    }
}
