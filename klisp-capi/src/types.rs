use std::ptr;
use std::sync::Arc;

use klisp::KeyType;

use crate::args::slice_arg;
use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::{handle_arg, read};
use crate::out::fill;
use crate::status::klisp_status;
use crate::string::klisp_string;
use crate::type_node::TypeNode;

/// The kind of a `klisp_type`: which shape of klisp type it describes.
#[allow(non_camel_case_types)]
pub type klisp_type_kind = i32;

/// Not a type: `klisp_type_get_kind` returns it for a null handle.
pub const KLISP_TYPE_KIND_INVALID: klisp_type_kind = 0;

/// `int`.
pub const KLISP_TYPE_KIND_INT: klisp_type_kind = 1;

/// `float`.
pub const KLISP_TYPE_KIND_FLOAT: klisp_type_kind = 2;

/// `bool`.
pub const KLISP_TYPE_KIND_BOOL: klisp_type_kind = 3;

/// `text`.
pub const KLISP_TYPE_KIND_TEXT: klisp_type_kind = 4;

/// `unit`.
pub const KLISP_TYPE_KIND_UNIT: klisp_type_kind = 5;

/// `(option T)` (`klisp_type_get_inner`).
pub const KLISP_TYPE_KIND_OPTION: klisp_type_kind = 6;

/// `(list T)` (`klisp_type_get_element`).
pub const KLISP_TYPE_KIND_LIST: klisp_type_kind = 7;

/// `(tuple T1 T2 ...)` (`klisp_type_get_length`, `klisp_type_get_item`).
pub const KLISP_TYPE_KIND_TUPLE: klisp_type_kind = 8;

/// `(map K V)` (`klisp_type_get_key_kind`, `klisp_type_get_value`).
pub const KLISP_TYPE_KIND_MAP: klisp_type_kind = 9;

/// `(set K)` (`klisp_type_get_key_kind`).
pub const KLISP_TYPE_KIND_SET: klisp_type_kind = 10;

/// A closed record `{:name T ...}` (`klisp_type_get_length`,
/// `klisp_type_get_field_name`, `klisp_type_get_field`).
pub const KLISP_TYPE_KIND_RECORD: klisp_type_kind = 11;

/// An open record `{:name T ..., ...}` that requires its fields and
/// accepts more, read like a closed record. With no required fields it is
/// the command-only any-record `{...}` from `klisp_type_new_any_record`.
pub const KLISP_TYPE_KIND_OPEN_RECORD: klisp_type_kind = 12;

/// A nominal enum from `defdata` (`klisp_type_get_enum_name`,
/// `klisp_type_get_length`, `klisp_type_get_tag`,
/// `klisp_type_get_has_payload`, `klisp_type_get_payload`).
pub const KLISP_TYPE_KIND_ENUM: klisp_type_kind = 13;

/// The command-only `any`, which accepts every serializable value.
pub const KLISP_TYPE_KIND_ANY: klisp_type_kind = 14;

/// `(pipe T)` (`klisp_type_get_element`, `pipe` feature).
pub const KLISP_TYPE_KIND_PIPE: klisp_type_kind = 15;

/// A host-registered nominal opaque type (`klisp_type_get_opaque_name`).
pub const KLISP_TYPE_KIND_OPAQUE: klisp_type_kind = 16;

/// A script-defined nominal opaque type from `(deftype ^:opaque ...)`
/// (`klisp_type_get_script_opaque_name`, `klisp_type_get_script_opaque_inner`).
pub const KLISP_TYPE_KIND_SCRIPT_OPAQUE: klisp_type_kind = 17;

/// `bytes`.
pub const KLISP_TYPE_KIND_BYTES: klisp_type_kind = 18;

/// `dyn`: immutable JSON-like dynamic value tree.
pub const KLISP_TYPE_KIND_DYN: klisp_type_kind = 19;

/// `(result T E)` (`klisp_type_get_result_ok`, `klisp_type_get_result_err`).
pub const KLISP_TYPE_KIND_RESULT: klisp_type_kind = 20;

/// A type this header does not name, from a newer klisp. Its value stays
/// apart from the named kinds so new ones never collide.
pub const KLISP_TYPE_KIND_UNKNOWN: klisp_type_kind = 255;

/// The scalar type of a map key or set element.
#[allow(non_camel_case_types)]
pub type klisp_key_kind = i32;

/// Not a key kind: accessors write it when they fail.
pub const KLISP_KEY_KIND_INVALID: klisp_key_kind = 0;

/// `int` keys.
pub const KLISP_KEY_KIND_INT: klisp_key_kind = 1;

/// `bool` keys.
pub const KLISP_KEY_KIND_BOOL: klisp_key_kind = 2;

/// `text` keys.
pub const KLISP_KEY_KIND_TEXT: klisp_key_kind = 3;

/// Host-registered nominal opaque keys (`klisp_type_get_key_opaque_name`).
pub const KLISP_KEY_KIND_OPAQUE: klisp_key_kind = 4;

/// Script-defined nominal opaque keys (`klisp_type_get_key_type`).
pub const KLISP_KEY_KIND_SCRIPT_OPAQUE: klisp_key_kind = 5;

/// Nominal enum keys (`klisp_type_get_key_type`).
pub const KLISP_KEY_KIND_ENUM: klisp_key_kind = 6;

/// `bytes` keys.
pub const KLISP_KEY_KIND_BYTES: klisp_key_kind = 7;

/// An immutable klisp type, used to declare io command signatures and to
/// read the parameter, return and failure types of a `klisp_signature`.
/// Opaque and reference-counted like `klisp_value`: every handle a call
/// returns is owned by the caller and released with `klisp_type_free`;
/// `klisp_type_clone` adds a reference without copying. Constructors borrow
/// the handles they are given. Threads may read, clone and free handles to
/// the same type concurrently; only freeing a handle must not race with a
/// read through it. Text views an accessor borrows from a handle (field
/// names, enum names and tags) stay valid until that handle is freed.
#[allow(non_camel_case_types)]
pub struct klisp_type {
    node: TypeNode,
}

impl klisp_type {
    pub(crate) fn into_raw(node: TypeNode) -> *mut klisp_type {
        Arc::into_raw(Arc::new(klisp_type { node })).cast_mut()
    }

    pub(crate) fn node(&self) -> &TypeNode {
        &self.node
    }
}

pub(crate) fn key_type(kind: klisp_key_kind) -> Result<KeyType, klisp_error> {
    match kind {
        KLISP_KEY_KIND_INT => Ok(KeyType::Int),
        KLISP_KEY_KIND_BOOL => Ok(KeyType::Bool),
        KLISP_KEY_KIND_TEXT => Ok(KeyType::Text),
        KLISP_KEY_KIND_BYTES => Ok(KeyType::Bytes),
        other => Err(klisp_error::invalid_argument(format!(
            "key kind {other} is not KLISP_KEY_KIND_INT, _BOOL, _TEXT or _BYTES"
        ))),
    }
}

pub(crate) fn key_kind(key: &KeyType) -> klisp_key_kind {
    match key {
        KeyType::Int => KLISP_KEY_KIND_INT,
        KeyType::Bool => KLISP_KEY_KIND_BOOL,
        KeyType::Text => KLISP_KEY_KIND_TEXT,
        KeyType::Bytes => KLISP_KEY_KIND_BYTES,
        KeyType::Opaque(_) => KLISP_KEY_KIND_OPAQUE,
        KeyType::ScriptOpaque { .. } => KLISP_KEY_KIND_SCRIPT_OPAQUE,
        KeyType::Enum { .. } => KLISP_KEY_KIND_ENUM,
    }
}

/// Clones the type behind a borrowed handle.
///
/// # Safety
///
/// `ty` is null or a live type handle.
pub(crate) unsafe fn type_arg(ty: *const klisp_type, what: &str) -> Result<TypeNode, klisp_error> {
    unsafe { handle_arg(ty, what) }.map(|ty| ty.node.clone())
}

/// Clones the types behind `len` borrowed handles.
///
/// # Safety
///
/// When `len` is not 0, `items` is null or valid for reading `len` pointers,
/// each null or a live type handle.
pub(crate) unsafe fn types_arg(
    items: *const *const klisp_type,
    len: usize,
    what: &str,
) -> Result<Vec<TypeNode>, klisp_error> {
    let handles = unsafe { slice_arg(items, len, what) }?;
    handles
        .iter()
        .enumerate()
        .map(|(index, handle)| unsafe { type_arg(*handle, &format!("{what}[{index}]")) })
        .collect()
}

/// Runs `body` under the status guard and writes the type it builds to
/// `*out_type` as a new handle, or `NULL` on failure.
///
/// # Safety
///
/// `out_type` and `out_error` are null or valid for one write each.
pub(crate) unsafe fn type_status(
    out_type: *mut *mut klisp_type,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce() -> Result<TypeNode, klisp_error>,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_type, ptr::null_mut(), || {
                body().map(klisp_type::into_raw)
            })
        })
    }
}

fn kind_of(node: &TypeNode) -> klisp_type_kind {
    match node {
        TypeNode::Int => KLISP_TYPE_KIND_INT,
        TypeNode::Float => KLISP_TYPE_KIND_FLOAT,
        TypeNode::Bool => KLISP_TYPE_KIND_BOOL,
        TypeNode::Text => KLISP_TYPE_KIND_TEXT,
        TypeNode::Unit => KLISP_TYPE_KIND_UNIT,
        TypeNode::Option(_) => KLISP_TYPE_KIND_OPTION,
        TypeNode::List(_) => KLISP_TYPE_KIND_LIST,
        TypeNode::Tuple(_) => KLISP_TYPE_KIND_TUPLE,
        TypeNode::Map(..) => KLISP_TYPE_KIND_MAP,
        TypeNode::Set(_) => KLISP_TYPE_KIND_SET,
        TypeNode::Record(_) => KLISP_TYPE_KIND_RECORD,
        TypeNode::OpenRecord(_) => KLISP_TYPE_KIND_OPEN_RECORD,
        TypeNode::Enum { .. } => KLISP_TYPE_KIND_ENUM,
        TypeNode::Any => KLISP_TYPE_KIND_ANY,
        TypeNode::Pipe(_) => KLISP_TYPE_KIND_PIPE,
        TypeNode::Opaque(_) => KLISP_TYPE_KIND_OPAQUE,
        TypeNode::ScriptOpaque { .. } => KLISP_TYPE_KIND_SCRIPT_OPAQUE,
        TypeNode::Bytes => KLISP_TYPE_KIND_BYTES,
        TypeNode::Dyn => KLISP_TYPE_KIND_DYN,
        TypeNode::Result(_, _) => KLISP_TYPE_KIND_RESULT,
    }
}

/// The kind of `ty`, or `KLISP_TYPE_KIND_INVALID` when `ty` is null.
///
/// # Safety
///
/// `ty` is null or a live handle from this library, not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_get_kind(ty: *const klisp_type) -> klisp_type_kind {
    value_guard(KLISP_TYPE_KIND_INVALID, || {
        unsafe { ty.as_ref() }.map_or(KLISP_TYPE_KIND_INVALID, |ty| kind_of(&ty.node))
    })
}

/// Writes klisp's text form of `ty` to `*out_text` as a new `klisp_string`;
/// the caller frees it with `klisp_string_free`. The text is the one klisp
/// prints in signatures, such as `(list {:id int :name text})`; an enum
/// prints as its name, `any` as `any` and an any-record as `{...}`.
///
/// # Safety
///
/// `ty` is null or a live type handle. `out_text` and `out_error` are null
/// or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_to_text(
    ty: *const klisp_type,
    out_text: *mut *mut klisp_string,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(ty, "type", out_text, ptr::null_mut(), out_error, |ty| {
            Ok(klisp_string::into_raw(ty.node.to_string()))
        })
    }
}

/// Returns a new handle to the same type, adding a reference without
/// copying; free it with `klisp_type_free`. The returned pointer may equal
/// `ty`. Returns `NULL` when `ty` is null.
///
/// # Safety
///
/// `ty` is null or a live handle from this library, not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_clone(ty: *const klisp_type) -> *mut klisp_type {
    value_guard(ptr::null_mut(), || {
        if ty.is_null() {
            return ptr::null_mut();
        }
        unsafe { Arc::increment_strong_count(ty) };
        ty.cast_mut()
    })
}

/// Releases one handle to a type. The type and the views borrowed from it
/// are freed with its last handle. Null is a no-op.
///
/// # Safety
///
/// `ty` is null or a handle from this library that is not freed again and
/// not read through after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_type_free(ty: *mut klisp_type) {
    value_guard((), || {
        if !ty.is_null() {
            drop(unsafe { Arc::from_raw(ty.cast_const()) });
        }
    })
}

#[cfg(test)]
#[path = "types_tests.rs"]
pub(crate) mod tests;
