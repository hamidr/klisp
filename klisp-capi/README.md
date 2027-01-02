# klisp-capi

C11 ABI (`include/klisp.h`) and header-only C++20 RAII wrapper (`include/klisp.hpp`)
for embedding `klisp` in non-Rust hosts (ADR-031).

## ABI and versioning

- `KLISP_ABI_VERSION` tracks the `klisp` 0.x minor version (currently `19`).
  Check `klisp_abi_version() == KLISP_ABI_VERSION` at startup and refuse on
  mismatch.
- All handle types are opaque; every FFI entry point is wrapped in a panic guard
  and returns a `klisp_status` code.
- `klisp_features()` reports the compiled feature bitmask (`KLISP_FEATURE_BIT_*`).

## Key capabilities in ABI 19

- **Host-named effects and scoped `with` handlers (ADR-058):**
  `klisp_dialect_builder_add_effect` and `klisp_dialect_builder_add_effect_op`
  (with `EffectBuilder`, `DialectBuilder::effect`, and
  `DialectBuilder::effect_op` in `klisp.hpp`), artifact format v6, and
  `IoCache` format v3 preserving active `with` handler frames across host steps.

## Key capabilities in ABI 17

- **Separate compilation and link-time chunk merging (ADR-057):**
  `KLISP_STATUS_LINK_ERROR` / `KLISP_ERROR_KIND_LINK`,
  `klisp_compiled_fn_is_linked`, `klisp_compiled_fn_extern_count`,
  `klisp_compiled_fn_extern_name`, `klisp_compiled_fn_extern_signature`,
  `klisp_compiled_fn_try_to_artifact_text`, `klisp_declare_with_externs`,
  `klisp_compiled_fn_link`, and `klisp_linker_*` / `klisp_linked_bundle_*`
  (with `CompiledFn::is_linked`, `extern_count`, `extern_name`,
  `extern_signature`, `try_to_artifact_text`, `link`, `declare_with_externs`,
  `Linker`, and `LinkedBundle` in `klisp.hpp`).

## Key capabilities in ABI 16

- **Byte buffers (`bytes`, ADR-052):** `KLISP_TYPE_KIND_BYTES`,
  `KLISP_KEY_KIND_BYTES`, `KLISP_VALUE_KIND_BYTES`, `klisp_type_new_bytes`,
  `klisp_value_new_bytes`, `klisp_value_get_bytes`, and `Value::bytes` /
  `Value::as_bytes` / `Type::bytes` in `klisp.hpp`.
- **Pure host functions and dialect-bound artifacts (ADR-053):**
  `klisp_dialect_builder_add_pure_fn` with opaque `klisp_pure_call_ctx`
  (`set_value`, `set_error`, `charge_fuel`, `fuel_remaining`, `charge_memory`,
  `is_cancelled`), unconditional `klisp_user_data_free_fn`, and
  `klisp_compiled_fn_from_artifact_text_with_dialect*` (with `PureCallCtx`,
  `DialectBuilder::add_pure_fn`, and
  `CompiledFn::from_artifact_text_with_dialect*` in `klisp.hpp`).
- **Host-defined IO capability tags (ADR-054):**
  `klisp_dialect_builder_add_command_with_capabilities`,
  `klisp_signature_get_io_untagged`, `klisp_signature_get_io_capability_count`,
  and `klisp_signature_get_io_capability` (with `DialectBuilder::command`
  capabilities overload and `Signature::io_untagged` / `io_capability_*` in
  `klisp.hpp`); `klisp_signature_get_io` stays `true` for any IO.
- **Dynamic values, `result`, and opaque dyn codecs (ADR-055):**
  `KLISP_TYPE_KIND_DYN`, `KLISP_TYPE_KIND_RESULT`, `KLISP_VALUE_KIND_DYN`,
  `KLISP_VALUE_KIND_RESULT`, `klisp_type_new_dyn`, `klisp_type_new_result`,
  `klisp_type_get_result_ok`/`err`, `klisp_value_new_dyn_from_json*`,
  `klisp_value_dyn_to_json`, `klisp_value_new_ok`/`err`,
  `klisp_value_get_is_ok`/`result_payload`, and
  `klisp_dialect_builder_add_opaque_dyn_codec` (with matching `Type`, `Value`,
  and `DialectBuilder` wrappers in `klisp.hpp`).
- **Batch pure calls (ADR-056):** `klisp_compiled_fn_call_batch` (fail-fast
  with `out_failed_row`) and `klisp_compiled_fn_call_batch_all`
  (continue-on-error with per-row `out_row_errors`) over flat row-major
  `const klisp_value *const *` argument arrays, plus `CompiledFn::call_batch` /
  `call_batch_all` in `klisp.hpp`.

## Breaking removals in ABI 16

- Removed single-item `klisp_compiled_fn_step_batch`,
  `klisp_compiled_fn_step_batch_cached`, and `klisp_step_batch_result*` (use
  `klisp_compiled_fn_step` / `step_cached`).
- Removed legacy `klisp_journal_push_error` and `klisp_journal_push_pipe_error`
  (use `klisp_journal_push_failed` with a typed `klisp_value`).
- Removed superseded `klisp_type_new_map_opaque` and
  `klisp_type_new_set_opaque` (use `klisp_type_new_map_with_key` /
  `klisp_type_new_set_with_key`, or `Type::map(KeyType::...)` /
  `Type::set(KeyType::...)` in `klisp.hpp`).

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
