//! C ABI over klisp for non-Rust hosts.
//!
//! `include/klisp.h` is generated from this crate by cbindgen; regenerate it
//! with `scripts/gen-header.sh`. Every `extern "C"` entry point runs its body
//! under a panic guard, so a panic returns `KLISP_STATUS_PANIC` (or the
//! entry point's documented fallback) instead of unwinding into the host.
//! Fallible entry points also write a `klisp_error` describing the failure
//! into their optional `klisp_error **` out-parameter.

mod args;
mod artifact;
mod build_info;
mod call;
mod compiled_fn;
mod declare;
mod dialect;
mod dialect_set;
mod dyn_codec;
mod error;
mod guard;
mod handle;
mod io_cache;
mod journal;
mod limits;
#[cfg(feature = "modules")]
mod linker;
#[cfg(feature = "include")]
mod loader;
#[cfg(feature = "modules")]
mod module;
mod names;
mod out;
mod pipe;
mod pipe_exec;
mod pure_fn;
mod signature;
mod status;
mod step;
mod step_outcome;
mod string;
mod string_list;
mod syntax;
mod type_node;
mod types;
mod types_get;
mod types_new;
mod value;
mod value_edn;
mod value_get;
mod value_new;

pub use artifact::{
    klisp_artifact_expanded_text, klisp_artifact_expanded_text_with,
    klisp_compiled_fn_from_artifact_text, klisp_compiled_fn_from_artifact_text_with,
    klisp_compiled_fn_from_artifact_text_with_dialect,
    klisp_compiled_fn_from_artifact_text_with_dialect_and_limits,
    klisp_compiled_fn_to_artifact_text, klisp_compiled_fn_try_to_artifact_text,
};
pub use build_info::{
    KLISP_ABI_VERSION, KLISP_FEATURE_BIT_FS_LOADER, KLISP_FEATURE_BIT_INCLUDE,
    KLISP_FEATURE_BIT_MODULES, KLISP_MIN_STACK_ASAN_MULTIPLIER, KLISP_MIN_STACK_BYTES,
    KLISP_MIN_STACK_DEBUG_MULTIPLIER, klisp_abi_version, klisp_features,
};
pub use call::{
    klisp_compiled_fn_call, klisp_compiled_fn_call_batch, klisp_compiled_fn_call_batch_all,
};
pub use compiled_fn::{
    klisp_compiled_fn, klisp_compiled_fn_clone, klisp_compiled_fn_extern_count,
    klisp_compiled_fn_extern_name, klisp_compiled_fn_extern_signature, klisp_compiled_fn_free,
    klisp_compiled_fn_get_expanded, klisp_compiled_fn_get_name, klisp_compiled_fn_get_signature,
    klisp_compiled_fn_is_linked,
};
#[cfg(feature = "modules")]
pub use declare::klisp_declare_with_helpers;
pub use declare::{klisp_declare, klisp_declare_with};
pub use dialect::{
    klisp_dialect, klisp_dialect_build, klisp_dialect_builder, klisp_dialect_builder_free,
    klisp_dialect_builder_new, klisp_dialect_clone, klisp_dialect_free,
    klisp_dialect_get_source_limits, klisp_dialect_get_type_limits, klisp_user_data_free_fn,
};
pub use dialect::{klisp_dialect_get_expansion_limits, klisp_dialect_get_user_macros_forbidden};
#[cfg(feature = "modules")]
pub use dialect_set::klisp_dialect_builder_add_module_prelude;
pub use dialect_set::klisp_dialect_builder_add_pipe_source;
#[cfg(feature = "fs-loader")]
pub use dialect_set::klisp_dialect_builder_set_fs_loader;
pub use dialect_set::{
    KLISP_DEFAULT_MAX_EXPANSION_DEPTH, KLISP_DEFAULT_MAX_EXPANSION_NODES,
    klisp_dialect_builder_add_core_prelude, klisp_dialect_builder_add_prelude,
    klisp_dialect_builder_add_standard_prelude, klisp_dialect_builder_set_expansion_limits,
    klisp_dialect_builder_set_forbid_user_macros,
};
pub use dialect_set::{
    KLISP_DEFAULT_MAX_TYPE_NODES, klisp_dialect_builder_reserve_names,
    klisp_dialect_builder_set_source_limits, klisp_dialect_builder_set_type_limits,
};
pub use dialect_set::{
    klisp_dialect_builder_add_command, klisp_dialect_builder_add_command_with_capabilities,
    klisp_dialect_builder_add_effect, klisp_dialect_builder_add_effect_op,
    klisp_dialect_builder_add_opaque_type,
};
pub use dyn_codec::{
    klisp_dialect_builder_add_opaque_dyn_codec, klisp_dyn_decode_fn, klisp_dyn_decode_result,
    klisp_dyn_decode_result_set_bytes, klisp_dyn_decode_result_set_error, klisp_dyn_encode_fn,
    klisp_dyn_encode_result, klisp_dyn_encode_result_set_dyn, klisp_dyn_encode_result_set_error,
};
pub use error::{
    KLISP_CALL_ERROR_ARG_TYPE, KLISP_CALL_ERROR_ARITY, KLISP_CALL_ERROR_BODY,
    KLISP_CALL_ERROR_CANCELLED, KLISP_CALL_ERROR_FAILED, KLISP_CALL_ERROR_FUEL,
    KLISP_CALL_ERROR_JOURNAL, KLISP_CALL_ERROR_MEMORY, KLISP_CALL_ERROR_NONE,
    KLISP_CALL_ERROR_RESULT_TYPE, KLISP_CALL_ERROR_STEPS, KLISP_CALL_ERROR_UNKNOWN,
    KLISP_ERROR_KIND_ARTIFACT, KLISP_ERROR_KIND_CALL, KLISP_ERROR_KIND_DIAGNOSTIC,
    KLISP_ERROR_KIND_INVALID_ARGUMENT, KLISP_ERROR_KIND_JOURNAL, KLISP_ERROR_KIND_LINK,
    KLISP_ERROR_KIND_NONE, KLISP_ERROR_KIND_PANIC, KLISP_ERROR_KIND_VALUE_TEXT, klisp_call_error,
    klisp_error, klisp_error_free, klisp_error_get_call_error, klisp_error_get_failed_value,
    klisp_error_get_kind, klisp_error_get_message, klisp_error_get_position,
    klisp_error_get_source, klisp_error_kind,
};
pub use io_cache::{
    klisp_io_cache, klisp_io_cache_free, klisp_io_cache_from_text, klisp_io_cache_from_text_with,
    klisp_io_cache_new, klisp_io_cache_to_text,
};
pub use journal::{
    klisp_journal, klisp_journal_free, klisp_journal_from_text, klisp_journal_from_text_with,
    klisp_journal_get_entry_arg, klisp_journal_get_entry_arg_count,
    klisp_journal_get_entry_command, klisp_journal_get_entry_failed,
    klisp_journal_get_entry_has_failed, klisp_journal_get_entry_result, klisp_journal_get_length,
    klisp_journal_new, klisp_journal_push, klisp_journal_push_failed, klisp_journal_to_text,
};
pub use journal::{klisp_journal_push_pipe, klisp_journal_push_pipe_failed};
pub use limits::{
    KLISP_DEFAULT_FUEL, KLISP_DEFAULT_MAX_DEPTH, KLISP_DEFAULT_MAX_PIPE_OPERATORS,
    klisp_budget_charge_fn, klisp_budget_release_fn, klisp_cancel_fn, klisp_limits,
    klisp_limits_free, klisp_limits_new, klisp_limits_set_budget, klisp_limits_set_cancel,
    klisp_limits_set_fuel, klisp_limits_set_max_depth, klisp_limits_set_max_pipe_operators,
    klisp_limits_set_memory_cap,
};
pub use limits::{KLISP_DEFAULT_MAX_STEPS, klisp_limits_set_max_steps};
#[cfg(feature = "modules")]
pub use linker::{
    klisp_compiled_fn_link, klisp_declare_with_externs, klisp_extern_sig_resolver_fn,
    klisp_extern_sig_result, klisp_extern_sig_result_set_error,
    klisp_extern_sig_result_set_signature, klisp_link_resolver_fn, klisp_link_result,
    klisp_link_result_set_error, klisp_link_result_set_fn, klisp_linked_bundle,
    klisp_linked_bundle_free, klisp_linked_bundle_get, klisp_linked_bundle_len, klisp_linker,
    klisp_linker_add, klisp_linker_free, klisp_linker_link, klisp_linker_new,
};
#[cfg(feature = "include")]
pub use loader::{
    klisp_dialect_builder_set_loader, klisp_loader_fn, klisp_loader_result,
    klisp_loader_result_set_error, klisp_loader_result_set_text,
};
#[cfg(feature = "modules")]
pub use module::{
    klisp_declare_module, klisp_module, klisp_module_clone, klisp_module_free,
    klisp_module_get_function, klisp_module_get_function_by_name, klisp_module_get_function_count,
    klisp_module_get_function_name, klisp_module_get_name,
};
pub use names::{klisp_builtin_names, klisp_free_symbols, klisp_special_forms};
pub use pipe::{
    KLISP_PIPE_HEAD_KIND_EMPTY, KLISP_PIPE_HEAD_KIND_FROM_LIST, KLISP_PIPE_HEAD_KIND_INVALID,
    KLISP_PIPE_HEAD_KIND_ITERATE, KLISP_PIPE_HEAD_KIND_MERGE, KLISP_PIPE_HEAD_KIND_ONCE,
    KLISP_PIPE_HEAD_KIND_SOURCE, KLISP_PIPE_HEAD_KIND_UNFOLD, KLISP_PIPE_HEAD_KIND_UNKNOWN,
    KLISP_PIPE_HEAD_KIND_ZIP, KLISP_PIPE_STAGE_KIND_CHUNKS, KLISP_PIPE_STAGE_KIND_CHUNKS_TIMEOUT,
    KLISP_PIPE_STAGE_KIND_DEBOUNCE, KLISP_PIPE_STAGE_KIND_DELAY_BY, KLISP_PIPE_STAGE_KIND_DROP,
    KLISP_PIPE_STAGE_KIND_ENUMERATE, KLISP_PIPE_STAGE_KIND_FILTER,
    KLISP_PIPE_STAGE_KIND_FILTER_MAP, KLISP_PIPE_STAGE_KIND_FLAT_MAP,
    KLISP_PIPE_STAGE_KIND_INVALID, KLISP_PIPE_STAGE_KIND_MAP, KLISP_PIPE_STAGE_KIND_SCAN,
    KLISP_PIPE_STAGE_KIND_TAKE, KLISP_PIPE_STAGE_KIND_TAKE_WHILE, KLISP_PIPE_STAGE_KIND_THROTTLE,
    KLISP_PIPE_STAGE_KIND_TIMEOUT, KLISP_PIPE_STAGE_KIND_UNKNOWN, KLISP_PIPE_TERMINAL_KIND_COLLECT,
    KLISP_PIPE_TERMINAL_KIND_COUNT, KLISP_PIPE_TERMINAL_KIND_FIRST, KLISP_PIPE_TERMINAL_KIND_FOLD,
    KLISP_PIPE_TERMINAL_KIND_FOR_EACH, KLISP_PIPE_TERMINAL_KIND_INVALID,
    KLISP_PIPE_TERMINAL_KIND_UNKNOWN, klisp_func, klisp_func_clone, klisp_func_free, klisp_pipe,
    klisp_pipe_check_operator_limit, klisp_pipe_clone, klisp_pipe_free, klisp_pipe_get_head_func,
    klisp_pipe_get_head_input, klisp_pipe_get_head_input_count, klisp_pipe_get_head_kind,
    klisp_pipe_get_head_list_item, klisp_pipe_get_head_list_length, klisp_pipe_get_head_source_arg,
    klisp_pipe_get_head_source_arg_count, klisp_pipe_get_head_source_name,
    klisp_pipe_get_head_value, klisp_pipe_get_stage_count, klisp_pipe_get_stage_func,
    klisp_pipe_get_stage_init, klisp_pipe_get_stage_int, klisp_pipe_get_stage_kind,
    klisp_pipe_get_stage_prefix_id, klisp_pipe_get_stage_timeout_ms, klisp_pipe_head_kind,
    klisp_pipe_stage_kind, klisp_pipe_terminal, klisp_pipe_terminal_clone,
    klisp_pipe_terminal_free, klisp_pipe_terminal_get_func, klisp_pipe_terminal_get_init,
    klisp_pipe_terminal_get_kind, klisp_pipe_terminal_get_pipe, klisp_pipe_terminal_kind,
};
pub use pipe_exec::{
    klisp_compiled_fn_apply_func, klisp_compiled_fn_func_has_effects, klisp_compiled_fn_step_func,
};
pub use pure_fn::{
    klisp_dialect_builder_add_pure_fn, klisp_pure_call_ctx, klisp_pure_call_ctx_charge_fuel,
    klisp_pure_call_ctx_charge_memory, klisp_pure_call_ctx_fuel_remaining,
    klisp_pure_call_ctx_is_cancelled, klisp_pure_call_ctx_set_error, klisp_pure_call_ctx_set_value,
    klisp_pure_fn,
};
pub use signature::{
    klisp_signature, klisp_signature_free, klisp_signature_get_fail,
    klisp_signature_get_fail_count, klisp_signature_get_io, klisp_signature_get_io_capability,
    klisp_signature_get_io_capability_count, klisp_signature_get_io_untagged,
    klisp_signature_get_param, klisp_signature_get_param_count, klisp_signature_get_return,
    klisp_signature_get_return_optional, klisp_signature_to_text,
};
pub use status::{
    KLISP_STATUS_ARTIFACT_ERROR, KLISP_STATUS_CALL_ERROR, KLISP_STATUS_DIAGNOSTIC,
    KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_JOURNAL_ERROR, KLISP_STATUS_LINK_ERROR,
    KLISP_STATUS_OK, KLISP_STATUS_PANIC, KLISP_STATUS_VALUE_TEXT_ERROR, klisp_status,
};
pub use step::{klisp_compiled_fn_step, klisp_compiled_fn_step_cached};
pub use step_outcome::{
    KLISP_STEP_KIND_COMMAND, KLISP_STEP_KIND_DONE, KLISP_STEP_KIND_INVALID,
    KLISP_STEP_KIND_UNKNOWN, klisp_step_kind, klisp_step_outcome, klisp_step_outcome_free,
    klisp_step_outcome_get_command_arg, klisp_step_outcome_get_command_arg_count,
    klisp_step_outcome_get_command_index, klisp_step_outcome_get_command_name,
    klisp_step_outcome_get_kind, klisp_step_outcome_get_value,
};
pub use step_outcome::{
    KLISP_STEP_KIND_PIPE, klisp_step_outcome_get_pipe_index, klisp_step_outcome_get_pipe_terminal,
};
pub use string::{klisp_string, klisp_string_free, klisp_string_get_text};
pub use string_list::{
    klisp_string_list, klisp_string_list_free, klisp_string_list_get_count,
    klisp_string_list_get_item,
};
pub use syntax::{
    klisp_form_info, klisp_form_info_free, klisp_form_info_get_byte_len,
    klisp_form_info_get_form_position, klisp_form_info_get_has_defsyntax, klisp_form_info_get_head,
    klisp_form_info_get_head_position, klisp_inspect_form, klisp_scan_balanced_form,
};
pub use types::{
    KLISP_KEY_KIND_BOOL, KLISP_KEY_KIND_BYTES, KLISP_KEY_KIND_ENUM, KLISP_KEY_KIND_INT,
    KLISP_KEY_KIND_INVALID, KLISP_KEY_KIND_OPAQUE, KLISP_KEY_KIND_SCRIPT_OPAQUE,
    KLISP_KEY_KIND_TEXT, KLISP_TYPE_KIND_ANY, KLISP_TYPE_KIND_BOOL, KLISP_TYPE_KIND_BYTES,
    KLISP_TYPE_KIND_DYN, KLISP_TYPE_KIND_ENUM, KLISP_TYPE_KIND_FLOAT, KLISP_TYPE_KIND_INT,
    KLISP_TYPE_KIND_INVALID, KLISP_TYPE_KIND_LIST, KLISP_TYPE_KIND_MAP, KLISP_TYPE_KIND_OPAQUE,
    KLISP_TYPE_KIND_OPEN_RECORD, KLISP_TYPE_KIND_OPTION, KLISP_TYPE_KIND_PIPE,
    KLISP_TYPE_KIND_RECORD, KLISP_TYPE_KIND_RESULT, KLISP_TYPE_KIND_SCRIPT_OPAQUE,
    KLISP_TYPE_KIND_SET, KLISP_TYPE_KIND_TEXT, KLISP_TYPE_KIND_TUPLE, KLISP_TYPE_KIND_UNIT,
    KLISP_TYPE_KIND_UNKNOWN, klisp_key_kind, klisp_type, klisp_type_clone, klisp_type_free,
    klisp_type_get_kind, klisp_type_kind, klisp_type_to_text,
};
pub use types_get::{
    klisp_type_get_element, klisp_type_get_enum_name, klisp_type_get_field,
    klisp_type_get_field_name, klisp_type_get_has_payload, klisp_type_get_inner,
    klisp_type_get_item, klisp_type_get_key_kind, klisp_type_get_key_opaque_name,
    klisp_type_get_key_type, klisp_type_get_length, klisp_type_get_opaque_name,
    klisp_type_get_payload, klisp_type_get_result_err, klisp_type_get_result_ok,
    klisp_type_get_script_opaque_inner, klisp_type_get_script_opaque_name, klisp_type_get_tag,
    klisp_type_get_value,
};
pub use types_new::{
    klisp_type_new_any, klisp_type_new_any_record, klisp_type_new_bool, klisp_type_new_bytes,
    klisp_type_new_dyn, klisp_type_new_enum, klisp_type_new_float, klisp_type_new_int,
    klisp_type_new_list, klisp_type_new_map, klisp_type_new_map_with_key, klisp_type_new_opaque,
    klisp_type_new_open_record, klisp_type_new_option, klisp_type_new_pipe, klisp_type_new_record,
    klisp_type_new_result, klisp_type_new_script_opaque, klisp_type_new_set,
    klisp_type_new_set_with_key, klisp_type_new_text, klisp_type_new_tuple, klisp_type_new_unit,
};
pub use value::{
    KLISP_VALUE_KIND_BOOL, KLISP_VALUE_KIND_BYTES, KLISP_VALUE_KIND_CHAR, KLISP_VALUE_KIND_DYN,
    KLISP_VALUE_KIND_FLOAT, KLISP_VALUE_KIND_INT, KLISP_VALUE_KIND_INVALID, KLISP_VALUE_KIND_LIST,
    KLISP_VALUE_KIND_MAP, KLISP_VALUE_KIND_OPAQUE, KLISP_VALUE_KIND_OPTION, KLISP_VALUE_KIND_PIPE,
    KLISP_VALUE_KIND_RECORD, KLISP_VALUE_KIND_RESULT, KLISP_VALUE_KIND_SET, KLISP_VALUE_KIND_TEXT,
    KLISP_VALUE_KIND_TUPLE, KLISP_VALUE_KIND_UNIT, KLISP_VALUE_KIND_UNKNOWN,
    KLISP_VALUE_KIND_VARIANT, klisp_value, klisp_value_clone, klisp_value_free,
    klisp_value_get_kind, klisp_value_kind,
};
pub use value_edn::{
    KLISP_DEFAULT_MAX_NESTING, KLISP_DEFAULT_MAX_SOURCE_BYTES, klisp_value_from_edn,
    klisp_value_from_edn_with, klisp_value_to_edn,
};
pub use value_get::{
    klisp_value_dyn_to_json, klisp_value_get_bool, klisp_value_get_bytes, klisp_value_get_char,
    klisp_value_get_entry, klisp_value_get_enum_name, klisp_value_get_field,
    klisp_value_get_field_name, klisp_value_get_float, klisp_value_get_has_payload,
    klisp_value_get_heap_bytes, klisp_value_get_int, klisp_value_get_is_ok,
    klisp_value_get_is_some, klisp_value_get_item, klisp_value_get_length, klisp_value_get_opaque,
    klisp_value_get_payload, klisp_value_get_pipe, klisp_value_get_result_payload,
    klisp_value_get_some, klisp_value_get_tag, klisp_value_get_text,
};
pub use value_new::{
    klisp_value_new_bool, klisp_value_new_bytes, klisp_value_new_char,
    klisp_value_new_dyn_from_json, klisp_value_new_dyn_from_json_with, klisp_value_new_err,
    klisp_value_new_float, klisp_value_new_int, klisp_value_new_list, klisp_value_new_map,
    klisp_value_new_none, klisp_value_new_ok, klisp_value_new_opaque, klisp_value_new_pipe,
    klisp_value_new_record, klisp_value_new_set, klisp_value_new_some, klisp_value_new_text,
    klisp_value_new_tuple, klisp_value_new_unit, klisp_value_new_variant,
};
