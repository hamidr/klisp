/// Result code of a fallible klisp call. `KLISP_STATUS_OK` is success; every
/// other value names the failure kind.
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
