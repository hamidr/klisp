use std::ffi::c_char;

use klisp::KeyType;

use crate::args::{names_arg, non_empty, slice_arg, text_arg};
use crate::error::klisp_error;
use crate::status::klisp_status;
use crate::type_node::{Fields, TypeNode, Variants};
use crate::types::{key_type, klisp_key_kind, klisp_type, type_arg, type_status, types_arg};

fn checked(node: Result<TypeNode, String>) -> Result<TypeNode, klisp_error> {
    node.map_err(klisp_error::invalid_argument)
}

/// Builds `int` and writes the new handle to `*out_type`.
///
/// Like every `klisp_type_new_*` constructor: the caller owns the new handle
/// and frees it with `klisp_type_free`; on failure `*out_type` is set to
/// `NULL`. Returns `KLISP_STATUS_INVALID_ARGUMENT` when `out_type` is null.
/// `*out_error` receives a new `klisp_error` on failure and `NULL` on
/// success when `out_error` is not null.
///
/// # Safety
///
/// `out_type` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_int(
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { type_status(out_type, out_error, || Ok(TypeNode::Int)) }
}

/// Builds `float`.
///
/// # Safety
///
/// `out_type` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_float(
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { type_status(out_type, out_error, || Ok(TypeNode::Float)) }
}

/// Builds `bool`.
///
/// # Safety
///
/// `out_type` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_bool(
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { type_status(out_type, out_error, || Ok(TypeNode::Bool)) }
}

/// Builds `text`.
///
/// # Safety
///
/// `out_type` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_text(
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { type_status(out_type, out_error, || Ok(TypeNode::Text)) }
}

/// Builds `bytes`.
///
/// # Safety
///
/// `out_type` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_bytes(
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { type_status(out_type, out_error, || Ok(TypeNode::Bytes)) }
}

/// Builds `dyn`.
///
/// # Safety
///
/// `out_type` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_dyn(
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { type_status(out_type, out_error, || Ok(TypeNode::Dyn)) }
}

/// Builds `unit`, the return type of a fire-and-forget command.
///
/// # Safety
///
/// `out_type` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_unit(
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { type_status(out_type, out_error, || Ok(TypeNode::Unit)) }
}

/// Builds `any`, which accepts every serializable value. Only an io command
/// parameter may use it; it never appears in a signature.
///
/// # Safety
///
/// `out_type` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_any(
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { type_status(out_type, out_error, || Ok(TypeNode::Any)) }
}

/// Builds the any-record `{...}`: an open record with no required fields
/// that accepts any boundary-valid record (including `{}`). Its kind is
/// `KLISP_TYPE_KIND_OPEN_RECORD` with length 0.
///
/// # Safety
///
/// `out_type` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_any_record(
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { type_status(out_type, out_error, || Ok(TypeNode::any_record())) }
}

/// Builds `(option inner)`. `inner` is borrowed. An `inner` that is or
/// holds `any` or an any-record returns `KLISP_STATUS_INVALID_ARGUMENT`:
/// klisp has no such option.
///
/// # Safety
///
/// `inner` is null or a live type handle. `out_type` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_option(
    inner: *const klisp_type,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            checked(TypeNode::option(type_arg(inner, "inner")?))
        })
    }
}

/// Builds `(result ok err)`. `ok` and `err` are borrowed.
///
/// # Safety
///
/// `ok` and `err` are null or live type handles. `out_type` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_result(
    ok: *const klisp_type,
    err: *const klisp_type,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            let ok = type_arg(ok, "ok")?;
            let err = type_arg(err, "err")?;
            Ok(TypeNode::Result(Box::new(ok), Box::new(err)))
        })
    }
}

/// Builds `(list element)`. `element` is borrowed.
///
/// # Safety
///
/// `element` is null or a live type handle. `out_type` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_list(
    element: *const klisp_type,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            Ok(TypeNode::List(Box::new(type_arg(element, "element")?)))
        })
    }
}

/// Builds `(pipe element)` (`pipe` feature). `element` is borrowed.
///
/// # Safety
///
/// `element` is null or a live type handle. `out_type` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_pipe(
    element: *const klisp_type,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            Ok(TypeNode::Pipe(Box::new(type_arg(element, "element")?)))
        })
    }
}

/// Builds `(tuple items...)` from the `len` types at `items`, in order. The
/// handles are borrowed. A tuple has at least two items: a smaller `len` or
/// a null item returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `items` is null or valid for reading `len` pointers, each null or a live
/// type handle. `out_type` and `out_error` are null or valid for one write
/// each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_tuple(
    items: *const *const klisp_type,
    len: usize,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            checked(TypeNode::tuple(types_arg(items, len, "items")?))
        })
    }
}

/// Builds `(map key value)`: keys of the scalar kind `key`, values of the
/// borrowed type `value`. A `key` other than `KLISP_KEY_KIND_INT`, `_BOOL`
/// or `_TEXT` returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `value` is null or a live type handle. `out_type` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_map(
    key: klisp_key_kind,
    value: *const klisp_type,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            let key = key_type(key)?;
            Ok(TypeNode::Map(key, Box::new(type_arg(value, "value")?)))
        })
    }
}

/// Builds a host-registered nominal opaque type named by the `name_len` UTF-8
/// bytes at `name`. An empty or invalid UTF-8 name returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `name` is null or valid for reading `name_len` bytes. `out_type` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_opaque(
    name: *const c_char,
    name_len: usize,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            let name = text_arg(name, name_len, "opaque type name")?;
            checked(TypeNode::opaque(name))
        })
    }
}

/// Builds a script-defined nominal opaque type named by the `name_len` UTF-8
/// bytes at `name` wrapping the borrowed closed boundary type `inner`. An
/// empty or invalid UTF-8 name, a null `inner`, or an `inner` holding `any`,
/// an open record, or a `pipe` returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `name` is null or valid for reading `name_len` bytes. `inner` is null or a
/// live type handle. `out_type` and `out_error` are null or valid for one
/// write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_script_opaque(
    name: *const c_char,
    name_len: usize,
    inner: *const klisp_type,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            let name = text_arg(name, name_len, "script opaque type name")?;
            let inner = type_arg(inner, "inner")?;
            checked(TypeNode::script_opaque(name, inner))
        })
    }
}

/// Builds `(map key value)` for any valid key type `key` (`int`, `bool`,
/// `text`, host `Opaque`, `ScriptOpaque`, or `Enum` whose variants hold valid
/// key payloads) and borrowed value type `value`. A null handle or non-key
/// `key` type returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `key` and `value` are null or live type handles. `out_type` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_map_with_key(
    key: *const klisp_type,
    value: *const klisp_type,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            let key = type_arg(key, "key")?
                .to_key_type()
                .map_err(klisp_error::invalid_argument)?;
            let value = type_arg(value, "value")?;
            Ok(TypeNode::Map(key, Box::new(value)))
        })
    }
}

/// Builds `(set key)` for any valid key type `key` (`int`, `bool`, `text`,
/// host `Opaque`, `ScriptOpaque`, or `Enum` whose variants hold valid key
/// payloads). A null handle or non-key `key` type returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `key` is null or a live type handle. `out_type` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_set_with_key(
    key: *const klisp_type,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            let key = type_arg(key, "key")?
                .to_key_type()
                .map_err(klisp_error::invalid_argument)?;
            Ok(TypeNode::Set(key))
        })
    }
}

/// Builds `(map key_name value)` where keys are the host-registered nominal
/// opaque type named by the `key_name_len` UTF-8 bytes at `key_name` and values
/// have the borrowed type `value`. An empty or invalid UTF-8 name or a null
/// `value` returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `key_name` is null or valid for reading `key_name_len` bytes. `value` is
/// null or a live type handle. `out_type` and `out_error` are null or valid
/// for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_map_opaque(
    key_name: *const c_char,
    key_name_len: usize,
    value: *const klisp_type,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            let key_name = non_empty(text_arg(key_name, key_name_len, "key name")?, "key name")?;
            Ok(TypeNode::Map(
                KeyType::opaque(key_name),
                Box::new(type_arg(value, "value")?),
            ))
        })
    }
}

/// Builds `(set key_name)` where elements are the host-registered nominal
/// opaque type named by the `key_name_len` UTF-8 bytes at `key_name`. An empty
/// or invalid UTF-8 name returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `key_name` is null or valid for reading `key_name_len` bytes. `out_type`
/// and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_set_opaque(
    key_name: *const c_char,
    key_name_len: usize,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            let key_name = non_empty(text_arg(key_name, key_name_len, "key name")?, "key name")?;
            Ok(TypeNode::Set(KeyType::opaque(key_name)))
        })
    }
}

/// Builds `(set key)` of the scalar kind `key`. A `key` other than
/// `KLISP_KEY_KIND_INT`, `_BOOL` or `_TEXT` returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `out_type` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_set(
    key: klisp_key_kind,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { type_status(out_type, out_error, || Ok(TypeNode::Set(key_type(key)?))) }
}

/// Collects `len` named fields, refusing empty, repeated or invalid names.
///
/// # Safety
///
/// As for `klisp_type_new_record`.
unsafe fn fields_arg(
    names: *const *const c_char,
    name_lens: *const usize,
    types: *const *const klisp_type,
    len: usize,
) -> Result<Fields, klisp_error> {
    let names = unsafe { names_arg(names, name_lens, len, "name") }?;
    let types = unsafe { types_arg(types, len, "types") }?;
    let mut fields = Fields::new();
    for (name, ty) in names.zip(types) {
        let (what, name) = name?;
        let name = non_empty(name, &what)?;
        if fields.insert(name.to_string(), ty).is_some() {
            return Err(klisp_error::invalid_argument(format!(
                "{what} repeats the field name `{name}`"
            )));
        }
    }
    Ok(fields)
}

/// Builds the closed record `{:name type ...}` of `len` fields: the field
/// named by the `name_lens[i]` UTF-8 bytes at `names[i]` has the borrowed
/// type `types[i]`. `len` may be 0 for the empty record `{}` (when `len` is
/// 0, `names`, `name_lens`, and `types` may be null). An empty, repeated or
/// invalid UTF-8 name, or a null pointer when `len > 0` returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `names`, `name_lens` and `types` are null or valid for reading `len`
/// items; each `names[i]` is null or valid for reading `name_lens[i]` bytes
/// and each `types[i]` is null or a live type handle. `out_type` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_record(
    names: *const *const c_char,
    name_lens: *const usize,
    types: *const *const klisp_type,
    len: usize,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            checked(TypeNode::record(fields_arg(names, name_lens, types, len)?))
        })
    }
}

/// Builds the open record `{:name type ..., ...}`: a record holding at
/// least these fields, with any extra boundary-valid ones. Arguments and
/// refusals are those of `klisp_type_new_record` (`len == 0` builds `{...}`,
/// equivalent to `klisp_type_new_any_record`). klisp accepts open records
/// only in parameter position, which the call that uses the type checks.
///
/// # Safety
///
/// As for `klisp_type_new_record`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_open_record(
    names: *const *const c_char,
    name_lens: *const usize,
    types: *const *const klisp_type,
    len: usize,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            checked(TypeNode::open_record(fields_arg(
                names, name_lens, types, len,
            )?))
        })
    }
}

/// Builds the nominal enum named by the `name_len` UTF-8 bytes at `name`,
/// as a `defdata` declares it, with `len` variants: variant `i` is tagged by
/// the `tag_lens[i]` bytes at `tags[i]` and carries a payload of the
/// borrowed type `payloads[i]`, or none when that entry is null. `payloads`
/// itself may be null when no variant has a payload.
///
/// An enum has a non-empty name and at least one variant. An empty or
/// repeated tag, invalid UTF-8, or a payload that is not a closed boundary
/// type (one holding `any`, an any-record or an open record) returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `name` is null or valid for reading `name_len` bytes. `tags` and
/// `tag_lens` are null or valid for reading `len` items, each `tags[i]`
/// null or valid for reading `tag_lens[i]` bytes. `payloads` is null or
/// valid for reading `len` pointers, each null or a live type handle.
/// `out_type` and `out_error` are null or valid for one write each.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_new_enum(
    name: *const c_char,
    name_len: usize,
    tags: *const *const c_char,
    tag_lens: *const usize,
    payloads: *const *const klisp_type,
    len: usize,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        type_status(out_type, out_error, || {
            let name = text_arg(name, name_len, "enum name")?;
            let variants = variants_arg(tags, tag_lens, payloads, len)?;
            checked(TypeNode::enum_type(name, variants))
        })
    }
}

/// Collects `len` enum variants, refusing empty, repeated or invalid tags.
///
/// # Safety
///
/// As for `klisp_type_new_enum`.
unsafe fn variants_arg(
    tags: *const *const c_char,
    tag_lens: *const usize,
    payloads: *const *const klisp_type,
    len: usize,
) -> Result<Variants, klisp_error> {
    let tags = unsafe { names_arg(tags, tag_lens, len, "tag") }?;
    let payloads = if payloads.is_null() {
        &[]
    } else {
        unsafe { slice_arg(payloads, len, "payloads") }?
    };
    let mut variants = Variants::new();
    for (index, tag) in tags.enumerate() {
        let (what, tag) = tag?;
        let tag = non_empty(tag, &what)?;
        let payload = match payloads.get(index) {
            Some(payload) if !payload.is_null() => Some(unsafe { type_arg(*payload, "payload") }?),
            _ => None,
        };
        if variants.insert(tag.to_string(), payload).is_some() {
            return Err(klisp_error::invalid_argument(format!(
                "{what} repeats the variant tag `{tag}`"
            )));
        }
    }
    Ok(variants)
}
