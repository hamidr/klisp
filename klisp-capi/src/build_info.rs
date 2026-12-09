use crate::guard::value_guard;

/// The C ABI version this header describes. While klisp is 0.x it equals
/// klisp's minor version, since any minor release may break the ABI. Compare
/// it with `klisp_abi_version()` and refuse to run on a mismatch.
pub const KLISP_ABI_VERSION: u32 = 10;

/// The minimum host thread stack size, in bytes, for calling klisp in a
/// release build.
///
/// With arena compiler structures, interned types, and iterative traversal
/// (ADR-032), every entry point runs with bounded stack usage: any input
/// within the configured byte, type-node, fuel, and call-depth limits either
/// completes or returns a diagnostic or call error on a release thread of
/// this size (the `pipe` feature is not part of `klisp-capi` and remains
/// outside the call-graph gate). Measured on macOS arm64 by bisecting thread
/// stack sizes across all deep-input shapes and the full C/C++ test suite:
/// the release peak was 16 KiB, doubled to 32 KiB and rounded up to a whole
/// 64 KiB page so it is a valid page multiple on 4 KiB, 16 KiB, and 64 KiB
/// page hosts. Linux was not measured. macOS secondary threads default to
/// 512 KiB, glibc threads to 8 MiB, and musl threads to 128 KiB.
///
/// Unoptimized (debug) and sanitizer (ASan/UBSan) builds use larger stack
/// frames: multiply `KLISP_MIN_STACK_BYTES` by
/// `KLISP_MIN_STACK_DEBUG_MULTIPLIER` (3x, 192 KiB; measured debug peak
/// 80 KiB) in debug builds, or by `KLISP_MIN_STACK_ASAN_MULTIPLIER` (4x,
/// 256 KiB; measured Release+ASan peak 48 KiB, Debug+ASan peak 96 KiB) in
/// ASan builds.
///
/// Each level of callback re-entry (a loader, cancel, or budget callback
/// that calls klisp again) needs another `KLISP_MIN_STACK_BYTES` (times the
/// build multiplier) on the same thread. Raising `max_nesting` beyond
/// `KLISP_DEFAULT_MAX_NESTING` deepens source parsing in `clojure-reader`
/// and voids this bound.
pub const KLISP_MIN_STACK_BYTES: usize = 65_536;

/// Multiplier applied to `KLISP_MIN_STACK_BYTES` for unoptimized (debug)
/// builds (3 * 64 KiB = 192 KiB; measured debug peak 80 KiB).
pub const KLISP_MIN_STACK_DEBUG_MULTIPLIER: usize = 3;

/// Multiplier applied to `KLISP_MIN_STACK_BYTES` for AddressSanitizer /
/// UndefinedBehaviorSanitizer builds (4 * 64 KiB = 256 KiB; measured
/// Release+ASan peak 48 KiB, Debug+ASan peak 96 KiB).
pub const KLISP_MIN_STACK_ASAN_MULTIPLIER: usize = 4;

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

/// `klisp_features()` bit: the `pipe` feature (stream blueprints and callbacks).
pub const KLISP_FEATURE_BIT_PIPE: u32 = 1 << 5;

const fn bit_if(enabled: bool, bit: u32) -> u32 {
    if enabled { bit } else { 0 }
}

const COMPILED_FEATURES: u32 = bit_if(cfg!(feature = "io"), KLISP_FEATURE_BIT_IO)
    | bit_if(cfg!(feature = "macros"), KLISP_FEATURE_BIT_MACROS)
    | bit_if(cfg!(feature = "modules"), KLISP_FEATURE_BIT_MODULES)
    | bit_if(cfg!(feature = "include"), KLISP_FEATURE_BIT_INCLUDE)
    | bit_if(cfg!(feature = "fs-loader"), KLISP_FEATURE_BIT_FS_LOADER)
    | bit_if(cfg!(feature = "pipe"), KLISP_FEATURE_BIT_PIPE);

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
