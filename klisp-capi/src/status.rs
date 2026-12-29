/// Result code of a fallible klisp call. `KLISP_STATUS_OK` is success; every
/// other value names the failure and equals the `klisp_error_kind` of the
/// error the call reports.
#[allow(non_camel_case_types)]
pub type klisp_status = i32;

/// The call succeeded.
pub const KLISP_STATUS_OK: klisp_status = 0;

/// An argument broke the call's contract, such as a null pointer where a
/// handle is required.
pub const KLISP_STATUS_INVALID_ARGUMENT: klisp_status = 1;

/// The library panicked inside the call. The panic was caught at the C
/// boundary; handles the call was given may be left in an unspecified state.
pub const KLISP_STATUS_PANIC: klisp_status = 2;

/// klisp rejected source text: a parse, type or expansion diagnostic. The
/// error is `KLISP_ERROR_KIND_DIAGNOSTIC`.
pub const KLISP_STATUS_DIAGNOSTIC: klisp_status = 3;

/// A compiled function failed while running. The error is
/// `KLISP_ERROR_KIND_CALL` and names the `klisp_call_error` variant.
pub const KLISP_STATUS_CALL_ERROR: klisp_status = 4;

/// A bytecode artifact or io cache text could not be decoded. The error is
/// `KLISP_ERROR_KIND_ARTIFACT`.
pub const KLISP_STATUS_ARTIFACT_ERROR: klisp_status = 5;

/// A journal text could not be decoded (`io` feature). The error is
/// `KLISP_ERROR_KIND_JOURNAL`.
pub const KLISP_STATUS_JOURNAL_ERROR: klisp_status = 6;

/// A value's EDN text could not be read. The error is
/// `KLISP_ERROR_KIND_VALUE_TEXT`.
pub const KLISP_STATUS_VALUE_TEXT_ERROR: klisp_status = 7;

/// Linking one or more compiled functions against their external dependencies
/// failed (`modules` feature). The error is `KLISP_ERROR_KIND_LINK`.
pub const KLISP_STATUS_LINK_ERROR: klisp_status = 8;
