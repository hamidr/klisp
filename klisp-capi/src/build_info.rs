use crate::guard::value_guard;

/// The C ABI version this header describes. While klisp is 0.x it equals
/// klisp's minor version, since any minor release may break the ABI. Compare
/// it with `klisp_abi_version()` and refuse to run on a mismatch.
pub const KLISP_ABI_VERSION: u32 = 9;

/// `klisp_features()` bit: the `io` feature (step, journal, io cache).
pub const KLISP_FEATURE_BIT_IO: u32 = 1 << 0;

/// `klisp_features()` bit: the `macros` feature (`defmacro`).
pub const KLISP_FEATURE_BIT_MACROS: u32 = 1 << 1;

/// `klisp_features()` bit: the `modules` feature (`declare_module`).
pub const KLISP_FEATURE_BIT_MODULES: u32 = 1 << 2;

/// `klisp_features()` bit: the `include` feature (include loader).
pub const KLISP_FEATURE_BIT_INCLUDE: u32 = 1 << 3;

/// `klisp_features()` bit: the `fs-loader` feature (filesystem include loader).
pub const KLISP_FEATURE_BIT_FS_LOADER: u32 = 1 << 4;

const fn bit_if(enabled: bool, bit: u32) -> u32 {
    if enabled { bit } else { 0 }
}

const COMPILED_FEATURES: u32 = bit_if(cfg!(feature = "io"), KLISP_FEATURE_BIT_IO)
    | bit_if(cfg!(feature = "macros"), KLISP_FEATURE_BIT_MACROS)
    | bit_if(cfg!(feature = "modules"), KLISP_FEATURE_BIT_MODULES)
    | bit_if(cfg!(feature = "include"), KLISP_FEATURE_BIT_INCLUDE)
    | bit_if(cfg!(feature = "fs-loader"), KLISP_FEATURE_BIT_FS_LOADER);

/// The ABI version of the linked library. A host compares it with
/// `KLISP_ABI_VERSION` from the header it was compiled against. Never 0.
#[unsafe(no_mangle)]
pub extern "C" fn klisp_abi_version() -> u32 {
    value_guard(0, || KLISP_ABI_VERSION)
}

/// The Cargo features the linked library was built with, as a bitwise OR of
/// `KLISP_FEATURE_BIT_*` values. The header defines `KLISP_FEATURE_<NAME>`
/// for each feature of the build it was generated from.
#[unsafe(no_mangle)]
pub extern "C" fn klisp_features() -> u32 {
    value_guard(0, || COMPILED_FEATURES)
}
