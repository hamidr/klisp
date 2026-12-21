use std::ffi::c_char;
use std::ptr;

use klisp::KeyType;

use crate::error::klisp_error;
use crate::handle::{at, read, read_text};
use crate::status::klisp_status;
use crate::type_node::{Fields, TypeNode, Variants};
use crate::types::{KLISP_KEY_KIND_INVALID, key_kind, klisp_key_kind, klisp_type};

/// Reads one output from the type behind `ty` under the status guard.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out` and `out_error` are null or
/// valid for one write each.
unsafe fn read_node<T>(
    ty: *const klisp_type,
    out: *mut T,
    cleared: T,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce(&TypeNode) -> Result<T, klisp_error>,
) -> klisp_status {
    unsafe { read(ty, "type", out, cleared, out_error, |ty| body(ty.node())) }
}

/// Reads a text view borrowed from the type behind `ty`.
///
/// # Safety
///
/// As for [`read_node`], over both text outputs; the view lives as long as
/// the handle.
unsafe fn read_node_text(
    ty: *const klisp_type,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
    body: impl for<'a> FnOnce(&'a TypeNode) -> Result<&'a str, klisp_error>,
) -> klisp_status {
    unsafe {
        read_text(ty, "type", out_text, out_len, out_error, |ty| {
            body(ty.node())
        })
    }
}

/// Reads a part of the type behind `ty` into a new owned handle.
///
/// # Safety
///
/// As for [`read_node`].
unsafe fn read_child(
    ty: *const klisp_type,
    out: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce(&TypeNode) -> Result<TypeNode, klisp_error>,
) -> klisp_status {
    unsafe {
        read_node(ty, out, ptr::null_mut(), out_error, |node| {
            body(node).map(klisp_type::into_raw)
        })
    }
}

fn wrong_kind(expected: &str, found: &TypeNode) -> klisp_error {
    klisp_error::invalid_argument(format!("expected {expected} type, found {found}"))
}

fn fields(node: &TypeNode) -> Result<&Fields, klisp_error> {
    match node {
        TypeNode::Record(fields) | TypeNode::OpenRecord(fields) => Ok(fields),
        other => Err(wrong_kind("a record or open record", other)),
    }
}

fn variants(node: &TypeNode) -> Result<(&str, &Variants), klisp_error> {
    match node {
        TypeNode::Enum { name, variants } => Ok((name, variants)),
        other => Err(wrong_kind("an enum", other)),
    }
}

fn variant(node: &TypeNode, index: usize) -> Result<(&str, Option<&TypeNode>), klisp_error> {
    let (_, variants) = variants(node)?;
    at(variants.iter().nth(index), index, variants.len())
        .map(|(tag, payload)| (tag.as_str(), payload.as_ref()))
}

/// Writes a new handle to the inner type of an option to `*out_inner`; the
/// caller frees it with `klisp_type_free`.
///
/// Like every `klisp_type_get_*` accessor that returns a status: a null
/// argument, a type of another kind or an index past the end returns
/// `KLISP_STATUS_INVALID_ARGUMENT` and sets the non-null outputs to zero,
/// false, `KLISP_KEY_KIND_INVALID` or `NULL`. `*out_error` receives a new
/// `klisp_error` on failure and `NULL` on success when `out_error` is not
/// null.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_inner` and `out_error` are null
/// or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_inner(
    ty: *const klisp_type,
    out_inner: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_child(ty, out_inner, out_error, |node| match node {
            TypeNode::Option(inner) => Ok((**inner).clone()),
            other => Err(wrong_kind("an option", other)),
        })
    }
}

/// Writes a new handle to the `ok` type of a `(result ok err)` type to
/// `*out_type`; the caller frees it with `klisp_type_free`.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_type` and `out_error` are null
/// or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_result_ok(
    ty: *const klisp_type,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_child(ty, out_type, out_error, |node| match node {
            TypeNode::Result(ok, _) => Ok((**ok).clone()),
            other => Err(wrong_kind("a result", other)),
        })
    }
}

/// Writes a new handle to the `err` type of a `(result ok err)` type to
/// `*out_type`; the caller frees it with `klisp_type_free`.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_type` and `out_error` are null
/// or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_result_err(
    ty: *const klisp_type,
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_child(ty, out_type, out_error, |node| match node {
            TypeNode::Result(_, err) => Ok((**err).clone()),
            other => Err(wrong_kind("a result", other)),
        })
    }
}

/// Writes a new handle to the element type of a list or pipe to `*out_element`;
/// the caller frees it.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_element` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_element(
    ty: *const klisp_type,
    out_element: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_child(ty, out_element, out_error, |node| match node {
            TypeNode::List(element) => Ok((**element).clone()),
            TypeNode::Pipe(element) => Ok((**element).clone()),
            other => Err(wrong_kind("a list or pipe", other)),
        })
    }
}

/// Writes the number of items of a tuple, of fields of a record or open
/// record (0 for an any-record), or of variants of an enum to `*out`.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_length(
    ty: *const klisp_type,
    out: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_node(ty, out, 0, out_error, |node| match node {
            TypeNode::Tuple(items) => Ok(items.len()),
            TypeNode::Record(fields) | TypeNode::OpenRecord(fields) => Ok(fields.len()),
            TypeNode::Enum { variants, .. } => Ok(variants.len()),
            other => Err(wrong_kind("a tuple, record, open record or enum", other)),
        })
    }
}

/// Writes a new handle to item `index` of a tuple to `*out_item`; the
/// caller frees it.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_item` and `out_error` are null
/// or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_item(
    ty: *const klisp_type,
    index: usize,
    out_item: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_child(ty, out_item, out_error, |node| match node {
            TypeNode::Tuple(items) => at(items.get(index).cloned(), index, items.len()),
            other => Err(wrong_kind("a tuple", other)),
        })
    }
}

/// Writes the key kind of a map or the element kind of a set to `*out`.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_key_kind(
    ty: *const klisp_type,
    out: *mut klisp_key_kind,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_node(
            ty,
            out,
            KLISP_KEY_KIND_INVALID,
            out_error,
            |node| match node {
                TypeNode::Map(key, _) | TypeNode::Set(key) => Ok(key_kind(key)),
                other => Err(wrong_kind("a map or set", other)),
            },
        )
    }
}

/// Writes the UTF-8 name of a host-registered opaque type to `*out_name` and
/// `*out_len`, borrowed from `ty` until that handle is freed and not
/// NUL-terminated.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_name`, `out_len` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_opaque_name(
    ty: *const klisp_type,
    out_name: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_node_text(ty, out_name, out_len, out_error, |node| match node {
            TypeNode::Opaque(name) => Ok(name.as_str()),
            other => Err(wrong_kind("an opaque", other)),
        })
    }
}

/// Writes the UTF-8 name of a script-defined opaque type to `*out_name` and
/// `*out_len`, borrowed from `ty` until that handle is freed and not
/// NUL-terminated.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_name`, `out_len` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_script_opaque_name(
    ty: *const klisp_type,
    out_name: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_node_text(ty, out_name, out_len, out_error, |node| match node {
            TypeNode::ScriptOpaque { name, .. } => Ok(name.as_str()),
            other => Err(wrong_kind("a script opaque", other)),
        })
    }
}

/// Writes a new handle to the underlying type of a script-defined opaque type
/// to `*out_inner`; the caller frees it with `klisp_type_free`.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_inner` and `out_error` are null
/// or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_script_opaque_inner(
    ty: *const klisp_type,
    out_inner: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_child(ty, out_inner, out_error, |node| match node {
            TypeNode::ScriptOpaque { inner, .. } => Ok((**inner).clone()),
            other => Err(wrong_kind("a script opaque", other)),
        })
    }
}

/// Writes a new handle to the key type of a map or element type of a set to
/// `*out_key` (`int`, `bool`, `text`, host `Opaque`, `ScriptOpaque`, or
/// `Enum`); the caller frees it with `klisp_type_free`.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_key` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_key_type(
    ty: *const klisp_type,
    out_key: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_child(ty, out_key, out_error, |node| match node {
            TypeNode::Map(key, _) | TypeNode::Set(key) => Ok(TypeNode::from_key_type(key)),
            other => Err(wrong_kind("a map or set", other)),
        })
    }
}

/// Writes the UTF-8 opaque key type name of a map or set with
/// `KLISP_KEY_KIND_OPAQUE` keys to `*out_name` and `*out_len`, borrowed from
/// `ty` until that handle is freed and not NUL-terminated.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_name`, `out_len` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_key_opaque_name(
    ty: *const klisp_type,
    out_name: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_node_text(ty, out_name, out_len, out_error, |node| match node {
            TypeNode::Map(KeyType::Opaque(name), _) | TypeNode::Set(KeyType::Opaque(name)) => {
                Ok(name.as_str())
            }
            other => Err(wrong_kind("a map or set with an opaque key", other)),
        })
    }
}

/// Writes a new handle to the value type of a map to `*out_value`; the
/// caller frees it.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_value` and `out_error` are null
/// or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_value(
    ty: *const klisp_type,
    out_value: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_child(ty, out_value, out_error, |node| match node {
            TypeNode::Map(_, value) => Ok((**value).clone()),
            other => Err(wrong_kind("a map", other)),
        })
    }
}

/// Writes the UTF-8 name of field `index` of a record or open record to
/// `*out_text` and `*out_len`. Fields come sorted by name, bytewise. The
/// name is borrowed from `ty` until that handle is freed and is not
/// NUL-terminated.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_field_name(
    ty: *const klisp_type,
    index: usize,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_node_text(ty, out_text, out_len, out_error, |node| {
            let fields = fields(node)?;
            at(fields.keys().nth(index), index, fields.len()).map(String::as_str)
        })
    }
}

/// Writes a new handle to the type of field `index` of a record or open
/// record, in the order of `klisp_type_get_field_name`, to `*out_field`;
/// the caller frees it.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_field` and `out_error` are null
/// or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_field(
    ty: *const klisp_type,
    index: usize,
    out_field: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_child(ty, out_field, out_error, |node| {
            let fields = fields(node)?;
            at(fields.values().nth(index).cloned(), index, fields.len())
        })
    }
}

/// Writes the UTF-8 name of an enum to `*out_text` and `*out_len`, borrowed
/// from `ty` until that handle is freed and not NUL-terminated.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_enum_name(
    ty: *const klisp_type,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_node_text(ty, out_text, out_len, out_error, |node| {
            variants(node).map(|(name, _)| name)
        })
    }
}

/// Writes the UTF-8 tag of variant `index` of an enum to `*out_text` and
/// `*out_len`. Variants come sorted by tag, bytewise. The tag is borrowed
/// from `ty` until that handle is freed and is not NUL-terminated.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_text`, `out_len` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_tag(
    ty: *const klisp_type,
    index: usize,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_node_text(ty, out_text, out_len, out_error, |node| {
            variant(node, index).map(|(tag, _)| tag)
        })
    }
}

/// Writes whether variant `index` of an enum carries a payload to `*out`.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_has_payload(
    ty: *const klisp_type,
    index: usize,
    out: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_node(ty, out, false, out_error, |node| {
            variant(node, index).map(|(_, payload)| payload.is_some())
        })
    }
}

/// Writes a new handle to the payload type of variant `index` of an enum
/// to `*out_payload`; the caller frees it. A variant without a payload
/// returns `KLISP_STATUS_INVALID_ARGUMENT`: test it first with
/// `klisp_type_get_has_payload`.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_payload` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_payload(
    ty: *const klisp_type,
    index: usize,
    out_payload: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_child(ty, out_payload, out_error, |node| {
            let (tag, payload) = variant(node, index)?;
            payload.cloned().ok_or_else(|| {
                klisp_error::invalid_argument(format!("variant `{tag}` has no payload"))
            })
        })
    }
}
