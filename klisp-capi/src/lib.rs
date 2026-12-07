//! C ABI over klisp for non-Rust hosts.
//!
//! `include/klisp.h` is generated from this crate by cbindgen; regenerate it
//! with `scripts/gen-header.sh`. Every `extern "C"` entry point runs its body
//! under a panic guard, so a panic returns `KLISP_STATUS_PANIC` (or the
//! entry point's documented fallback) instead of unwinding into the host.
//! Fallible entry points also write a `klisp_error` describing the failure
//! into their optional `klisp_error **` out-parameter.

mod build_info;
mod error;
mod guard;
mod status;

pub use build_info::{
    KLISP_ABI_VERSION, KLISP_FEATURE_BIT_FS_LOADER, KLISP_FEATURE_BIT_INCLUDE,
    KLISP_FEATURE_BIT_IO, KLISP_FEATURE_BIT_MACROS, KLISP_FEATURE_BIT_MODULES, klisp_abi_version,
    klisp_features,
};
pub use error::{
    KLISP_CALL_ERROR_ARG_TYPE, KLISP_CALL_ERROR_ARITY, KLISP_CALL_ERROR_BODY,
    KLISP_CALL_ERROR_CANCELLED, KLISP_CALL_ERROR_FAILED, KLISP_CALL_ERROR_FUEL,
    KLISP_CALL_ERROR_JOURNAL, KLISP_CALL_ERROR_MEMORY, KLISP_CALL_ERROR_NONE,
    KLISP_CALL_ERROR_RESULT_TYPE, KLISP_CALL_ERROR_STEPS, KLISP_CALL_ERROR_UNKNOWN,
    KLISP_ERROR_KIND_ARTIFACT, KLISP_ERROR_KIND_CALL, KLISP_ERROR_KIND_DIAGNOSTIC,
    KLISP_ERROR_KIND_INVALID_ARGUMENT, KLISP_ERROR_KIND_JOURNAL, KLISP_ERROR_KIND_NONE,
    KLISP_ERROR_KIND_PANIC, KLISP_ERROR_KIND_VALUE_TEXT, klisp_call_error, klisp_error,
    klisp_error_free, klisp_error_get_call_error, klisp_error_get_kind, klisp_error_get_message,
    klisp_error_get_position, klisp_error_get_source, klisp_error_kind,
};
pub use status::{
    KLISP_STATUS_ARTIFACT_ERROR, KLISP_STATUS_CALL_ERROR, KLISP_STATUS_DIAGNOSTIC,
    KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_JOURNAL_ERROR, KLISP_STATUS_OK, KLISP_STATUS_PANIC,
    KLISP_STATUS_VALUE_TEXT_ERROR, klisp_status,
};
