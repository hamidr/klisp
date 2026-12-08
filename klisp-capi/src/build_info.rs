use crate::guard::value_guard;

/// The C ABI version this header describes. While klisp is 0.x it equals
/// klisp's minor version, since any minor release may break the ABI. Compare
/// it with `klisp_abi_version()` and refuse to run on a mismatch.
pub const KLISP_ABI_VERSION: u32 = 9;

/// The measured stack floor, in bytes, for a host thread that calls klisp:
/// the smallest host thread stack on which klisp's own C++ test suite passes,
/// including its cases at the default nesting and depth limits
/// (`KLISP_DEFAULT_MAX_NESTING`, `KLISP_DEFAULT_MAX_DEPTH`). It was measured
/// on macOS arm64 by bisecting the thread stack size: the suite needed
/// 240 KiB in an optimized build and 1840 KiB in an unoptimized build with
/// AddressSanitizer; the larger figure was rounded up to a power of two.
/// Linux was not measured. macOS secondary threads default to 512 KiB, below
/// this; glibc threads default to 8 MiB and musl threads to 128 KiB.
///
/// It is not a bound for arbitrary source. klisp does not yet limit the
/// depth of the types and values a program derives (long `let` chains,
/// `deftype` or `defdata` alias chains, and, with the `include` feature,
/// `include` chains), so untrusted source can overflow the stack at any
/// stack size, and a stack overflow aborts the process: no status reports
/// it. Values and types a host builds with `klisp_value_new_*` and
/// `klisp_type_new_*`, values read from stored text (which has no nesting
/// limit), and call results, nested deeper than `KLISP_DEFAULT_MAX_NESTING`
/// are likewise outside it, except that reading, writing, comparing and
/// freeing a value use a bounded stack at any depth.
///
/// Each level of callback re-entry (a loader, cancel or budget callback that
/// calls klisp again) needs another `KLISP_MIN_STACK_BYTES` on the same
/// thread. Raising `max_nesting` in
/// `klisp_dialect_builder_set_source_limits` (and, with macros,
/// `klisp_dialect_builder_set_expansion_limits`), or the depth in
/// `klisp_limits_set_max_depth`, beyond the defaults voids even this
/// measured floor.
pub const KLISP_MIN_STACK_BYTES: usize = 2_097_152;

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
