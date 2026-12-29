use std::ffi::c_char;
use std::ptr;

use klisp::JournalError;
use klisp::{ArtifactError, CallError, Diagnostic, JsonError, Pos, ValueTextError};

use crate::guard::value_guard;
use crate::out::{fill, write_if_present};
use crate::status::{
    KLISP_STATUS_ARTIFACT_ERROR, KLISP_STATUS_CALL_ERROR, KLISP_STATUS_DIAGNOSTIC,
    KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_JOURNAL_ERROR, KLISP_STATUS_LINK_ERROR,
    KLISP_STATUS_OK, KLISP_STATUS_PANIC, KLISP_STATUS_VALUE_TEXT_ERROR, klisp_status,
};
use crate::string::{NulText, get_text};
use crate::value::klisp_value;

/// What a `klisp_error` reports. Each kind equals the `klisp_status` the
/// failing call returned with it, so a status other than `KLISP_STATUS_OK`
/// is also the kind of the error the call wrote.
#[allow(non_camel_case_types)]
pub type klisp_error_kind = i32;

/// No error. `klisp_error_get_kind` returns it for a null handle; it equals
/// `KLISP_STATUS_OK`.
pub const KLISP_ERROR_KIND_NONE: klisp_error_kind = KLISP_STATUS_OK;

/// An argument broke the call's contract, such as a null pointer.
pub const KLISP_ERROR_KIND_INVALID_ARGUMENT: klisp_error_kind = KLISP_STATUS_INVALID_ARGUMENT;

/// The library panicked inside the call; the message is the panic's text.
pub const KLISP_ERROR_KIND_PANIC: klisp_error_kind = KLISP_STATUS_PANIC;

/// klisp rejected source text. The error may carry a position and a source
/// attribution.
pub const KLISP_ERROR_KIND_DIAGNOSTIC: klisp_error_kind = KLISP_STATUS_DIAGNOSTIC;

/// A compiled function failed while running; `klisp_error_get_call_error`
/// names the variant.
pub const KLISP_ERROR_KIND_CALL: klisp_error_kind = KLISP_STATUS_CALL_ERROR;

/// A bytecode artifact or io cache text could not be decoded.
pub const KLISP_ERROR_KIND_ARTIFACT: klisp_error_kind = KLISP_STATUS_ARTIFACT_ERROR;

/// A journal text could not be decoded (`io` feature).
pub const KLISP_ERROR_KIND_JOURNAL: klisp_error_kind = KLISP_STATUS_JOURNAL_ERROR;

/// A value's EDN text could not be read.
pub const KLISP_ERROR_KIND_VALUE_TEXT: klisp_error_kind = KLISP_STATUS_VALUE_TEXT_ERROR;

/// Linking compiled functions against their external dependencies failed.
pub const KLISP_ERROR_KIND_LINK: klisp_error_kind = KLISP_STATUS_LINK_ERROR;

/// The variant of a runtime call failure, mirroring klisp's `CallError`.
#[allow(non_camel_case_types)]
pub type klisp_call_error = i32;

/// Not a call error: the handle is null or its kind is not
/// `KLISP_ERROR_KIND_CALL`.
pub const KLISP_CALL_ERROR_NONE: klisp_call_error = 0;

/// The function was called with the wrong number of arguments.
pub const KLISP_CALL_ERROR_ARITY: klisp_call_error = 1;

/// An argument does not match its parameter's boundary type.
pub const KLISP_CALL_ERROR_ARG_TYPE: klisp_call_error = 2;

/// The call ran out of fuel.
pub const KLISP_CALL_ERROR_FUEL: klisp_call_error = 3;

/// The cancel callback stopped the call.
pub const KLISP_CALL_ERROR_CANCELLED: klisp_call_error = 4;

/// The memory budget refused an allocation.
pub const KLISP_CALL_ERROR_MEMORY: klisp_call_error = 5;

/// The program called `fail`; the error holds the failed value.
pub const KLISP_CALL_ERROR_FAILED: klisp_call_error = 6;

/// The io step limit was reached (`io` feature).
pub const KLISP_CALL_ERROR_STEPS: klisp_call_error = 7;

/// A journal entry's result has the wrong type for its command (`io` feature).
pub const KLISP_CALL_ERROR_RESULT_TYPE: klisp_call_error = 8;

/// The journal does not match the commands the program issued (`io` feature).
pub const KLISP_CALL_ERROR_JOURNAL: klisp_call_error = 9;

/// The function body failed, such as a too-deep recursion or an `io`
/// function given to `klisp_compiled_fn_call`; the error carries the source
/// position when known and any source attribution.
pub const KLISP_CALL_ERROR_BODY: klisp_call_error = 10;

/// A call error variant this header does not name, from a newer klisp. Its
/// value stays apart from the numbered variants so new ones never collide.
pub const KLISP_CALL_ERROR_UNKNOWN: klisp_call_error = 255;

/// An error reported by a fallible klisp call through its optional
/// `klisp_error **` out-parameter. Opaque. The caller owns it and frees it
/// with `klisp_error_free`. It is immutable, so threads may read one handle
/// concurrently; freeing it must not race with a read.
#[allow(non_camel_case_types)]
pub struct klisp_error {
    kind: klisp_error_kind,
    message: NulText,
    position: Option<Pos>,
    source: Option<NulText>,
    call: Option<Box<CallError>>,
}

impl klisp_error {
    fn new(kind: klisp_error_kind, message: impl Into<String>) -> klisp_error {
        klisp_error {
            kind,
            message: NulText::new(message),
            position: None,
            source: None,
            call: None,
        }
    }

    fn placed(mut self, position: Option<Pos>, source: Option<String>) -> klisp_error {
        self.position = position;
        self.source = source.map(NulText::new);
        self
    }

    pub(crate) fn invalid_argument(message: impl Into<String>) -> klisp_error {
        klisp_error::new(KLISP_ERROR_KIND_INVALID_ARGUMENT, message)
    }

    pub(crate) fn panic(message: impl Into<String>) -> klisp_error {
        klisp_error::new(KLISP_ERROR_KIND_PANIC, message)
    }

    pub(crate) fn status(&self) -> klisp_status {
        self.kind
    }

    #[cfg(any(test, feature = "include", feature = "modules"))]
    pub(crate) fn message_text(&self) -> &str {
        self.message.as_str()
    }

    #[cfg(test)]
    pub(crate) fn call_error(&self) -> Option<&CallError> {
        self.call.as_deref()
    }
}

impl From<Diagnostic> for klisp_error {
    fn from(diagnostic: Diagnostic) -> klisp_error {
        klisp_error::new(KLISP_ERROR_KIND_DIAGNOSTIC, diagnostic.message)
            .placed(diagnostic.pos, diagnostic.source)
    }
}

impl From<CallError> for klisp_error {
    fn from(error: CallError) -> klisp_error {
        let (position, source) = match &error {
            CallError::Body { pos, source, .. } => {
                ((*pos != Pos::default()).then_some(*pos), source.clone())
            }
            _ => (None, None),
        };
        let mut converted = klisp_error::new(KLISP_ERROR_KIND_CALL, call_error_message(&error))
            .placed(position, source);
        converted.call = Some(Box::new(error));
        converted
    }
}

impl From<ArtifactError> for klisp_error {
    fn from(error: ArtifactError) -> klisp_error {
        klisp_error::new(KLISP_ERROR_KIND_ARTIFACT, error.to_string())
    }
}

impl From<JournalError> for klisp_error {
    fn from(error: JournalError) -> klisp_error {
        klisp_error::new(KLISP_ERROR_KIND_JOURNAL, error.to_string())
    }
}

impl From<ValueTextError> for klisp_error {
    fn from(error: ValueTextError) -> klisp_error {
        klisp_error::new(KLISP_ERROR_KIND_VALUE_TEXT, error.to_string())
    }
}

impl From<JsonError> for klisp_error {
    fn from(error: JsonError) -> klisp_error {
        klisp_error::new(KLISP_ERROR_KIND_VALUE_TEXT, error.to_string())
    }
}

#[cfg(feature = "modules")]
impl From<klisp::LinkError> for klisp_error {
    fn from(error: klisp::LinkError) -> klisp_error {
        klisp_error::new(KLISP_ERROR_KIND_LINK, error.to_string())
    }
}

fn call_error_message(error: &CallError) -> String {
    match error {
        CallError::Arity { expected, found } => {
            format!("expected {expected} arguments, found {found}")
        }
        CallError::ArgType {
            index,
            expected,
            found,
        } => format!(
            "argument {} should be {}, found {found}",
            index + 1,
            expected.name()
        ),
        CallError::Fuel => "fuel exhausted".to_string(),
        CallError::Cancelled => "cancelled".to_string(),
        CallError::Memory => "memory budget exceeded".to_string(),
        CallError::Failed(value) => format!("failed with {}", value.to_edn_text()),
        CallError::Steps => "io step limit exceeded".to_string(),
        CallError::ResultType { index, command } => {
            format!("journal entry {index} for `{command}` has the wrong result type")
        }
        CallError::Journal { index, reason } => {
            format!("journal mismatch at step {index}: {reason}")
        }
        CallError::Body { reason, .. } => reason.clone(),
        other => format!("{other:?}"),
    }
}

fn call_error_variant(error: &CallError) -> klisp_call_error {
    match error {
        CallError::Arity { .. } => KLISP_CALL_ERROR_ARITY,
        CallError::ArgType { .. } => KLISP_CALL_ERROR_ARG_TYPE,
        CallError::Fuel => KLISP_CALL_ERROR_FUEL,
        CallError::Cancelled => KLISP_CALL_ERROR_CANCELLED,
        CallError::Memory => KLISP_CALL_ERROR_MEMORY,
        CallError::Failed(_) => KLISP_CALL_ERROR_FAILED,
        CallError::Steps => KLISP_CALL_ERROR_STEPS,
        CallError::ResultType { .. } => KLISP_CALL_ERROR_RESULT_TYPE,
        CallError::Journal { .. } => KLISP_CALL_ERROR_JOURNAL,
        CallError::Body { .. } => KLISP_CALL_ERROR_BODY,
        _ => KLISP_CALL_ERROR_UNKNOWN,
    }
}

/// The kind of `error`, or `KLISP_ERROR_KIND_NONE` when `error` is null.
///
/// # Safety
///
/// `error` is null or a live handle from this library, not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_error_get_kind(error: *const klisp_error) -> klisp_error_kind {
    value_guard(KLISP_ERROR_KIND_NONE, || {
        unsafe { error.as_ref() }.map_or(KLISP_ERROR_KIND_NONE, |error| error.kind)
    })
}

/// Writes the error's UTF-8 message to `*out_text` and its length in bytes
/// to `*out_len`. The text is borrowed from `error` and lives until
/// `klisp_error_free(error)`. A NUL byte follows the text, so it also reads
/// as a C string, but the length is authoritative. Returns
/// `KLISP_STATUS_INVALID_ARGUMENT`, writing `NULL` and 0 to the non-null
/// outputs, when any argument is null.
///
/// # Safety
///
/// `error` is null or a live handle from this library. `out_text` and
/// `out_len` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_error_get_message(
    error: *const klisp_error,
    out_text: *mut *const c_char,
    out_len: *mut usize,
) -> klisp_status {
    value_guard(KLISP_STATUS_PANIC, || unsafe {
        get_text(error, out_text, out_len, |error| Some(&error.message))
    })
}

/// Writes whether the error has a source position to `*out_has_position`,
/// and its 1-based line and column to `*out_line` and `*out_column` (0 and 0
/// when it has none). Returns `KLISP_STATUS_INVALID_ARGUMENT`, writing
/// `false` and zeros to the non-null outputs, when any argument is null.
///
/// # Safety
///
/// `error` is null or a live handle from this library. Each output is null
/// or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_error_get_position(
    error: *const klisp_error,
    out_has_position: *mut bool,
    out_line: *mut u32,
    out_column: *mut u32,
) -> klisp_status {
    value_guard(KLISP_STATUS_PANIC, || {
        let error = unsafe { error.as_ref() };
        let outputs_valid =
            !out_has_position.is_null() && !out_line.is_null() && !out_column.is_null();
        let (status, position) = match error {
            Some(error) if outputs_valid => (KLISP_STATUS_OK, error.position),
            _ => (KLISP_STATUS_INVALID_ARGUMENT, None),
        };
        unsafe {
            write_if_present(out_has_position, position.is_some());
            write_if_present(out_line, position.map_or(0, |pos| pos.line));
            write_if_present(out_column, position.map_or(0, |pos| pos.col));
        }
        status
    })
}

/// Writes the name of the source the error is attributed to, such as a
/// module or included file, to `*out_text` and `*out_len`: UTF-8, borrowed
/// from `error` until `klisp_error_free(error)`, followed by a NUL byte.
/// Writes `NULL` and 0 when the error has no attribution; an attribution
/// that is the empty name has a non-null text and length 0. Returns
/// `KLISP_STATUS_INVALID_ARGUMENT`, writing `NULL` and 0 to the non-null
/// outputs, when any argument is null.
///
/// # Safety
///
/// `error` is null or a live handle from this library. `out_text` and
/// `out_len` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_error_get_source(
    error: *const klisp_error,
    out_text: *mut *const c_char,
    out_len: *mut usize,
) -> klisp_status {
    value_guard(KLISP_STATUS_PANIC, || unsafe {
        get_text(error, out_text, out_len, |error| error.source.as_ref())
    })
}

/// The call error variant of a `KLISP_ERROR_KIND_CALL` error, or
/// `KLISP_CALL_ERROR_NONE` for any other kind or a null handle. A variant
/// this header does not name is `KLISP_CALL_ERROR_UNKNOWN`.
///
/// # Safety
///
/// `error` is null or a live handle from this library, not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_error_get_call_error(error: *const klisp_error) -> klisp_call_error {
    value_guard(KLISP_CALL_ERROR_NONE, || {
        unsafe { error.as_ref() }
            .and_then(|error| error.call.as_deref())
            .map_or(KLISP_CALL_ERROR_NONE, call_error_variant)
    })
}

/// Writes a new handle to the value a program passed to `fail` to
/// `*out_value`, for an error whose call error is `KLISP_CALL_ERROR_FAILED`.
/// The handle is a clone the caller owns and frees with `klisp_value_free`;
/// it outlives `error`. Returns `KLISP_STATUS_INVALID_ARGUMENT`, writing
/// `NULL` to a non-null `out_value`, when an argument is null or the error
/// carries no failed value.
///
/// # Safety
///
/// `error` is null or a live handle from this library. `out_value` is null
/// or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_error_get_failed_value(
    error: *const klisp_error,
    out_value: *mut *mut klisp_value,
) -> klisp_status {
    value_guard(KLISP_STATUS_PANIC, || {
        let failed = unsafe {
            fill(out_value, ptr::null_mut(), || {
                match error.as_ref().and_then(|error| error.call.as_deref()) {
                    Some(CallError::Failed(value)) => Ok(klisp_value::into_raw(value.clone())),
                    _ => Err(klisp_error::invalid_argument("no failed value")),
                }
            })
        };
        failed.map_or_else(|error| error.status(), |()| KLISP_STATUS_OK)
    })
}

/// Frees an error and every view borrowed from it. Null is a no-op.
///
/// # Safety
///
/// `error` is null or a handle from this library that is not freed again
/// and not read after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_error_free(error: *mut klisp_error) {
    value_guard((), || {
        if !error.is_null() {
            drop(unsafe { Box::from_raw(error) });
        }
    })
}

#[cfg(test)]
#[path = "error_tests.rs"]
mod tests;
