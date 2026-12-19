# klisp-capi

C11 ABI (`include/klisp.h`) and header-only C++20 RAII wrapper (`include/klisp.hpp`)
for embedding `klisp` in non-Rust hosts (ADR-031).

## ABI and versioning

- `KLISP_ABI_VERSION` tracks the `klisp` 0.x minor version (currently `16` for
  the upcoming `0.16.0` ABI). Check `klisp_abi_version() == KLISP_ABI_VERSION` at startup and
  refuse on mismatch.
- All handle types are opaque; every FFI entry point is wrapped in a panic guard
  and returns a `klisp_status` code.
- `klisp_features()` reports the compiled feature bitmask (`KLISP_FEATURE_BIT_*`).

## Thread stack size

In release builds, `klisp-capi` guarantees stack-safe compilation, codec reads,
and execution on a **64 KiB** host thread stack (`KLISP_MIN_STACK_BYTES = 65536`),
with multipliers for debug (`KLISP_MIN_STACK_DEBUG_MULTIPLIER = 3`, 192 KiB) and
sanitizer builds (`KLISP_MIN_STACK_ASAN_MULTIPLIER = 4`, 256 KiB). Hosts walking
decoded `klisp_value` trees should walk them iteratively rather than recursively.

## Building and testing

Use `nix develop` for the pinned Rust, CMake, C++, and `cbindgen` toolchain:

```bash
# Rust C-ABI tests (unit, ABI, header drift, host_app)
cargo test --manifest-path klisp-capi/Cargo.toml

# CMake build + C/C++ ctest suite
cmake -S klisp-capi -B klisp-capi/build -DCMAKE_BUILD_TYPE=Release
cmake --build klisp-capi/build
ctest --test-dir klisp-capi/build --output-on-failure

# Regenerate include/klisp.h after FFI changes
./klisp-capi/scripts/gen-header.sh
```

CMake options: `KLISP_FEATURES` (comma-separated Cargo features: `modules`,
`include`, `fs-loader`), `KLISP_NO_DEFAULT_FEATURES`, `KLISP_SANITIZE`
(ASan/UBSan), and `KLISP_BUILD_TESTS`. `io`, `macros`, and `pipe` are always
included in core. See `examples/host_app.c` / `examples/host_app.cpp` for an
end-to-end host and `examples/pipe_app.cpp` for a custom C++ stream runner
over `pipe` blueprints.
