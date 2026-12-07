//! C ABI over klisp for non-Rust hosts.
//!
//! `include/klisp.h` is generated from this crate by cbindgen; regenerate it
//! with `scripts/gen-header.sh`. Every `extern "C"` entry point runs its body
//! under a panic guard, so a panic returns `KLISP_STATUS_PANIC` (or the
//! entry point's documented fallback) instead of unwinding into the host.

mod build_info;
mod guard;
mod status;

pub use build_info::{
    KLISP_ABI_VERSION, KLISP_FEATURE_BIT_FS_LOADER, KLISP_FEATURE_BIT_INCLUDE,
    KLISP_FEATURE_BIT_IO, KLISP_FEATURE_BIT_MACROS, KLISP_FEATURE_BIT_MODULES, klisp_abi_version,
    klisp_features,
};
pub use status::{
    KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK, KLISP_STATUS_PANIC, klisp_status,
};
