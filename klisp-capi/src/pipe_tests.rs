use std::ffi::c_char;
use std::ptr;

use crate::call::klisp_compiled_fn_call;
use crate::compiled_fn::{klisp_compiled_fn, klisp_compiled_fn_free};
use crate::declare::{klisp_declare, klisp_declare_with};
use crate::dialect::{
    klisp_dialect, klisp_dialect_build, klisp_dialect_builder_free, klisp_dialect_builder_new,
    klisp_dialect_free,
};
use crate::dialect_set::{
    klisp_dialect_builder_add_command, klisp_dialect_builder_add_pipe_source,
};
use crate::error::{klisp_error, klisp_error_free};
use crate::journal::{
    klisp_journal, klisp_journal_free, klisp_journal_new, klisp_journal_push,
    klisp_journal_push_pipe, klisp_journal_push_pipe_error, klisp_journal_push_pipe_failed,
};
use crate::pipe::{
    KLISP_PIPE_HEAD_KIND_EMPTY, KLISP_PIPE_HEAD_KIND_FROM_LIST, KLISP_PIPE_HEAD_KIND_INVALID,
    KLISP_PIPE_HEAD_KIND_ITERATE, KLISP_PIPE_HEAD_KIND_MERGE, KLISP_PIPE_HEAD_KIND_ONCE,
    KLISP_PIPE_HEAD_KIND_SOURCE, KLISP_PIPE_HEAD_KIND_UNFOLD, KLISP_PIPE_HEAD_KIND_ZIP,
    KLISP_PIPE_STAGE_KIND_CHUNKS, KLISP_PIPE_STAGE_KIND_CHUNKS_TIMEOUT,
    KLISP_PIPE_STAGE_KIND_DEBOUNCE, KLISP_PIPE_STAGE_KIND_DELAY_BY, KLISP_PIPE_STAGE_KIND_DROP,
    KLISP_PIPE_STAGE_KIND_ENUMERATE, KLISP_PIPE_STAGE_KIND_FILTER,
    KLISP_PIPE_STAGE_KIND_FILTER_MAP, KLISP_PIPE_STAGE_KIND_FLAT_MAP,
    KLISP_PIPE_STAGE_KIND_INVALID, KLISP_PIPE_STAGE_KIND_MAP, KLISP_PIPE_STAGE_KIND_SCAN,
    KLISP_PIPE_STAGE_KIND_TAKE, KLISP_PIPE_STAGE_KIND_TAKE_WHILE, KLISP_PIPE_STAGE_KIND_THROTTLE,
    KLISP_PIPE_STAGE_KIND_TIMEOUT, KLISP_PIPE_TERMINAL_KIND_COLLECT,
    KLISP_PIPE_TERMINAL_KIND_COUNT, KLISP_PIPE_TERMINAL_KIND_FIRST, KLISP_PIPE_TERMINAL_KIND_FOLD,
    KLISP_PIPE_TERMINAL_KIND_FOR_EACH, KLISP_PIPE_TERMINAL_KIND_INVALID, klisp_func,
    klisp_func_clone, klisp_func_free, klisp_pipe, klisp_pipe_check_operator_limit,
    klisp_pipe_clone, klisp_pipe_free, klisp_pipe_get_head_func, klisp_pipe_get_head_input,
    klisp_pipe_get_head_input_count, klisp_pipe_get_head_kind, klisp_pipe_get_head_list_item,
    klisp_pipe_get_head_list_length, klisp_pipe_get_head_source_arg,
    klisp_pipe_get_head_source_arg_count, klisp_pipe_get_head_source_name,
    klisp_pipe_get_head_value, klisp_pipe_get_stage_count, klisp_pipe_get_stage_func,
    klisp_pipe_get_stage_init, klisp_pipe_get_stage_int, klisp_pipe_get_stage_kind,
    klisp_pipe_get_stage_prefix_id, klisp_pipe_get_stage_timeout_ms, klisp_pipe_terminal,
    klisp_pipe_terminal_clone, klisp_pipe_terminal_free, klisp_pipe_terminal_get_func,
    klisp_pipe_terminal_get_init, klisp_pipe_terminal_get_kind, klisp_pipe_terminal_get_pipe,
};
use crate::pipe_exec::{
    klisp_compiled_fn_apply_func, klisp_compiled_fn_func_has_effects, klisp_compiled_fn_step_func,
};
use crate::status::{KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK};
use crate::step::{klisp_compiled_fn_step, klisp_compiled_fn_step_batch};
use crate::step_outcome::{
    KLISP_STEP_KIND_COMMAND, KLISP_STEP_KIND_DONE, KLISP_STEP_KIND_PIPE, KLISP_STEP_KIND_PIPES,
    klisp_batch_step_outcome, klisp_batch_step_outcome_free, klisp_batch_step_outcome_get_kind,
    klisp_batch_step_outcome_get_pipe_count, klisp_batch_step_outcome_get_pipe_index,
    klisp_batch_step_outcome_get_pipe_terminal, klisp_step_outcome, klisp_step_outcome_free,
    klisp_step_outcome_get_command_arg, klisp_step_outcome_get_command_name,
    klisp_step_outcome_get_kind, klisp_step_outcome_get_pipe_index,
    klisp_step_outcome_get_pipe_terminal, klisp_step_outcome_get_value,
};
use crate::string::{klisp_string, klisp_string_free, klisp_string_get_text};
use crate::types::{
    KLISP_TYPE_KIND_INT, KLISP_TYPE_KIND_PIPE, klisp_type, klisp_type_free, klisp_type_get_kind,
    klisp_type_to_text,
};
use crate::types_get::klisp_type_get_element;
use crate::types_new::{klisp_type_new_int, klisp_type_new_pipe, klisp_type_new_text};
use crate::value::{KLISP_VALUE_KIND_PIPE, klisp_value, klisp_value_free, klisp_value_get_kind};
use crate::value_get::{klisp_value_get_int, klisp_value_get_pipe, klisp_value_get_text};
use crate::value_new::{klisp_value_new_int, klisp_value_new_list, klisp_value_new_pipe};

unsafe fn declare_fn(
    dialect: *const klisp_dialect,
    name: &str,
    src: &str,
) -> *mut klisp_compiled_fn {
    let mut out = ptr::null_mut();
    let mut err: *mut klisp_error = ptr::null_mut();
    let status = if dialect.is_null() {
        unsafe {
            klisp_declare(
                name.as_ptr().cast::<c_char>(),
                name.len(),
                src.as_ptr().cast::<c_char>(),
                src.len(),
                &mut out,
                &mut err,
            )
        }
    } else {
        unsafe {
            klisp_declare_with(
                dialect,
                name.as_ptr().cast::<c_char>(),
                name.len(),
                src.as_ptr().cast::<c_char>(),
                src.len(),
                &mut out,
                &mut err,
            )
        }
    };
    if status != KLISP_STATUS_OK {
        let mut msg_ptr: *const c_char = ptr::null();
        let mut msg_len = 0;
        let _ = unsafe { crate::error::klisp_error_get_message(err, &mut msg_ptr, &mut msg_len) };
        let msg = if msg_ptr.is_null() {
            "<null>"
        } else {
            unsafe {
                std::str::from_utf8(std::slice::from_raw_parts(msg_ptr.cast(), msg_len))
                    .unwrap_or("<utf8>")
            }
        };
        panic!("declare {name} failed (status {status}): {msg}");
    }
    assert!(err.is_null());
    out
}

unsafe fn int_val(n: i64) -> *mut klisp_value {
    let mut out = ptr::null_mut();
    let status = unsafe { klisp_value_new_int(n, &mut out, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    out
}

unsafe fn as_int(v: *const klisp_value) -> i64 {
    let mut n = 0;
    let status = unsafe { klisp_value_get_int(v, &mut n, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    n
}

#[test]
fn given_a_pipe_type_when_built_then_kind_element_and_text_round_trip() {
    unsafe {
        let mut int_ty: *mut klisp_type = ptr::null_mut();
        assert_eq!(
            klisp_type_new_int(&mut int_ty, ptr::null_mut()),
            KLISP_STATUS_OK
        );

        let mut pipe_ty: *mut klisp_type = ptr::null_mut();
        assert_eq!(
            klisp_type_new_pipe(int_ty, &mut pipe_ty, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_type_get_kind(pipe_ty), KLISP_TYPE_KIND_PIPE);

        let mut elem_ty: *mut klisp_type = ptr::null_mut();
        assert_eq!(
            klisp_type_get_element(pipe_ty, &mut elem_ty, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_type_get_kind(elem_ty), KLISP_TYPE_KIND_INT);

        let mut text_handle: *mut klisp_string = ptr::null_mut();
        assert_eq!(
            klisp_type_to_text(pipe_ty, &mut text_handle, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut ptr_text: *const c_char = ptr::null();
        let mut len = 0;
        assert_eq!(
            klisp_string_get_text(text_handle, &mut ptr_text, &mut len),
            KLISP_STATUS_OK
        );
        let rendered =
            std::str::from_utf8(std::slice::from_raw_parts(ptr_text.cast(), len)).unwrap();
        assert_eq!(rendered, "(pipe int)");

        klisp_string_free(text_handle);
        klisp_type_free(elem_ty);
        klisp_type_free(pipe_ty);
        klisp_type_free(int_ty);
    }
}

#[test]
fn given_a_pipe_source_and_pure_stages_when_stepped_and_driven_then_result_resumes_to_done() {
    unsafe {
        let mut builder = ptr::null_mut();
        assert_eq!(
            klisp_dialect_builder_new(&mut builder, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut int_ty = ptr::null_mut();
        assert_eq!(
            klisp_type_new_int(&mut int_ty, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let params: [*const klisp_type; 1] = [int_ty];
        let src_name = "host_range";
        assert_eq!(
            klisp_dialect_builder_add_pipe_source(
                builder,
                src_name.as_ptr().cast(),
                src_name.len(),
                params.as_ptr(),
                1,
                int_ty,
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        let mut dialect = ptr::null_mut();
        assert_eq!(
            klisp_dialect_build(builder, &mut dialect, ptr::null_mut()),
            KLISP_STATUS_OK
        );

        let func = declare_fn(
            dialect,
            "sum_doubled",
            "(fn [^int n] (pipe/fold (pipe/map (host_range n) (fn [x] (* x 2))) 0 (fn [acc x] (+ acc x))))",
        );

        let arg_n = int_val(4);
        let args: [*const klisp_value; 1] = [arg_n];
        let mut journal: *mut klisp_journal = ptr::null_mut();
        assert_eq!(
            klisp_journal_new(&mut journal, ptr::null_mut()),
            KLISP_STATUS_OK
        );

        let mut outcome: *mut klisp_step_outcome = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_step(
                func,
                args.as_ptr(),
                1,
                journal,
                ptr::null(),
                0,
                &mut outcome,
                ptr::null_mut(),
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_step_outcome_get_kind(outcome), KLISP_STEP_KIND_PIPE);

        let mut idx = 99;
        assert_eq!(
            klisp_step_outcome_get_pipe_index(outcome, &mut idx, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(idx, 0);

        let mut term: *mut klisp_pipe_terminal = ptr::null_mut();
        assert_eq!(
            klisp_step_outcome_get_pipe_terminal(outcome, &mut term, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_terminal_get_kind(term),
            KLISP_PIPE_TERMINAL_KIND_FOLD
        );

        let mut pipe: *mut klisp_pipe = ptr::null_mut();
        assert_eq!(
            klisp_pipe_terminal_get_pipe(term, &mut pipe, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_pipe_get_head_kind(pipe), KLISP_PIPE_HEAD_KIND_SOURCE);

        let mut name_ptr: *const c_char = ptr::null();
        let mut name_len = 0;
        assert_eq!(
            klisp_pipe_get_head_source_name(pipe, &mut name_ptr, &mut name_len, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let got_name =
            std::str::from_utf8(std::slice::from_raw_parts(name_ptr.cast(), name_len)).unwrap();
        assert_eq!(got_name, "host_range");

        let mut src_argc = 0;
        assert_eq!(
            klisp_pipe_get_head_source_arg_count(pipe, &mut src_argc, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(src_argc, 1);
        let mut src_arg0 = ptr::null_mut();
        assert_eq!(
            klisp_pipe_get_head_source_arg(pipe, 0, &mut src_arg0, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let count = as_int(src_arg0);
        assert_eq!(count, 4);

        let mut stage_count = 0;
        assert_eq!(
            klisp_pipe_get_stage_count(pipe, &mut stage_count, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(stage_count, 1);
        assert_eq!(
            klisp_pipe_get_stage_kind(pipe, 0),
            KLISP_PIPE_STAGE_KIND_MAP
        );

        let mut map_fn: *mut klisp_func = ptr::null_mut();
        assert_eq!(
            klisp_pipe_get_stage_func(pipe, 0, &mut map_fn, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut has_effects = true;
        assert_eq!(
            klisp_compiled_fn_func_has_effects(func, map_fn, &mut has_effects, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert!(!has_effects);

        let mut init_val: *mut klisp_value = ptr::null_mut();
        assert_eq!(
            klisp_pipe_terminal_get_init(term, &mut init_val, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut fold_fn: *mut klisp_func = ptr::null_mut();
        assert_eq!(
            klisp_pipe_terminal_get_func(term, &mut fold_fn, ptr::null_mut()),
            KLISP_STATUS_OK
        );

        let mut acc = init_val;
        for i in 1..=count {
            let elem = int_val(i);
            let map_args: [*const klisp_value; 1] = [elem];
            let mut mapped = ptr::null_mut();
            assert_eq!(
                klisp_compiled_fn_apply_func(
                    func,
                    map_fn,
                    map_args.as_ptr(),
                    1,
                    ptr::null(),
                    &mut mapped,
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                KLISP_STATUS_OK
            );
            let fold_args: [*const klisp_value; 2] = [acc, mapped];
            let mut next_acc = ptr::null_mut();
            assert_eq!(
                klisp_compiled_fn_apply_func(
                    func,
                    fold_fn,
                    fold_args.as_ptr(),
                    2,
                    ptr::null(),
                    &mut next_acc,
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                KLISP_STATUS_OK
            );
            klisp_value_free(elem);
            klisp_value_free(mapped);
            klisp_value_free(acc);
            acc = next_acc;
        }
        assert_eq!(as_int(acc), 20);

        assert_eq!(
            klisp_journal_push_pipe(journal, term, acc, ptr::null_mut()),
            KLISP_STATUS_OK
        );

        let mut outcome2: *mut klisp_step_outcome = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_step(
                func,
                args.as_ptr(),
                1,
                journal,
                ptr::null(),
                0,
                &mut outcome2,
                ptr::null_mut(),
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_step_outcome_get_kind(outcome2), KLISP_STEP_KIND_DONE);
        let mut done_val = ptr::null_mut();
        assert_eq!(
            klisp_step_outcome_get_value(outcome2, &mut done_val, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(as_int(done_val), 20);

        klisp_value_free(done_val);
        klisp_step_outcome_free(outcome2);
        klisp_value_free(acc);
        klisp_func_free(fold_fn);
        klisp_func_free(map_fn);
        klisp_value_free(src_arg0);
        klisp_pipe_free(pipe);
        klisp_pipe_terminal_free(term);
        klisp_step_outcome_free(outcome);
        klisp_journal_free(journal);
        klisp_value_free(arg_n);
        klisp_compiled_fn_free(func);
        klisp_dialect_free(dialect);
        klisp_type_free(int_ty);
        klisp_dialect_builder_free(builder);
    }
}

#[test]
fn given_an_effectful_stage_callback_when_stepped_with_step_func_and_recovered_then_both_paths_work()
 {
    unsafe {
        let mut builder = ptr::null_mut();
        assert_eq!(
            klisp_dialect_builder_new(&mut builder, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut int_ty = ptr::null_mut();
        assert_eq!(
            klisp_type_new_int(&mut int_ty, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut text_ty = ptr::null_mut();
        assert_eq!(
            klisp_type_new_text(&mut text_ty, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let params: [*const klisp_type; 1] = [int_ty];
        let cmd_name = "lookup";
        assert_eq!(
            klisp_dialect_builder_add_command(
                builder,
                cmd_name.as_ptr().cast(),
                cmd_name.len(),
                params.as_ptr(),
                1,
                int_ty,
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        let mut dialect = ptr::null_mut();
        assert_eq!(
            klisp_dialect_build(builder, &mut dialect, ptr::null_mut()),
            KLISP_STATUS_OK
        );

        let func = declare_fn(
            dialect,
            "pipeline",
            "(fn [] (recover (pipe/collect (pipe/map (pipe/from-list [10 20]) (fn [x] (lookup x)))) err []))",
        );

        let mut outer_journal = ptr::null_mut();
        assert_eq!(
            klisp_journal_new(&mut outer_journal, ptr::null_mut()),
            KLISP_STATUS_OK
        );

        let mut batch_out: *mut klisp_batch_step_outcome = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_step_batch(
                func,
                ptr::null(),
                0,
                outer_journal,
                ptr::null(),
                0,
                &mut batch_out,
                ptr::null_mut(),
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_batch_step_outcome_get_kind(batch_out),
            KLISP_STEP_KIND_PIPES
        );
        let mut pipe_count = 0;
        assert_eq!(
            klisp_batch_step_outcome_get_pipe_count(batch_out, &mut pipe_count, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(pipe_count, 1);
        let mut pipe_idx = 99;
        assert_eq!(
            klisp_batch_step_outcome_get_pipe_index(batch_out, 0, &mut pipe_idx, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(pipe_idx, 0);

        let mut term = ptr::null_mut();
        assert_eq!(
            klisp_batch_step_outcome_get_pipe_terminal(batch_out, 0, &mut term, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_terminal_get_kind(term),
            KLISP_PIPE_TERMINAL_KIND_COLLECT
        );

        let mut pipe = ptr::null_mut();
        assert_eq!(
            klisp_pipe_terminal_get_pipe(term, &mut pipe, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_get_head_kind(pipe),
            KLISP_PIPE_HEAD_KIND_FROM_LIST
        );
        let mut list_len = 0;
        assert_eq!(
            klisp_pipe_get_head_list_length(pipe, &mut list_len, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(list_len, 2);

        let mut stage_fn = ptr::null_mut();
        assert_eq!(
            klisp_pipe_get_stage_func(pipe, 0, &mut stage_fn, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut has_effects = false;
        assert_eq!(
            klisp_compiled_fn_func_has_effects(func, stage_fn, &mut has_effects, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert!(has_effects);

        let mut item0 = ptr::null_mut();
        assert_eq!(
            klisp_pipe_get_head_list_item(pipe, 0, &mut item0, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut sub_journal = ptr::null_mut();
        assert_eq!(
            klisp_journal_new(&mut sub_journal, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let sub_args: [*const klisp_value; 1] = [item0];
        let mut sub_out = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_step_func(
                func,
                stage_fn,
                sub_args.as_ptr(),
                1,
                sub_journal,
                ptr::null(),
                0,
                &mut sub_out,
                ptr::null_mut(),
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_step_outcome_get_kind(sub_out),
            KLISP_STEP_KIND_COMMAND
        );
        let mut cname_ptr: *const c_char = ptr::null();
        let mut cname_len = 0;
        assert_eq!(
            klisp_step_outcome_get_command_name(
                sub_out,
                &mut cname_ptr,
                &mut cname_len,
                ptr::null_mut()
            ),
            KLISP_STATUS_OK
        );
        let mut carg0 = ptr::null_mut();
        assert_eq!(
            klisp_step_outcome_get_command_arg(sub_out, 0, &mut carg0, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let reply = int_val(as_int(carg0) + 1);
        let push_args: [*const klisp_value; 1] = [carg0];
        assert_eq!(
            klisp_journal_push(
                sub_journal,
                cname_ptr,
                cname_len,
                push_args.as_ptr(),
                1,
                reply,
                ptr::null_mut()
            ),
            KLISP_STATUS_OK
        );
        let mut sub_done = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_step_func(
                func,
                stage_fn,
                sub_args.as_ptr(),
                1,
                sub_journal,
                ptr::null(),
                0,
                &mut sub_done,
                ptr::null_mut(),
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_step_outcome_get_kind(sub_done), KLISP_STEP_KIND_DONE);
        let mut sub_val = ptr::null_mut();
        assert_eq!(
            klisp_step_outcome_get_value(sub_done, &mut sub_val, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(as_int(sub_val), 11);

        let err_msg = "boom";
        assert_eq!(
            klisp_journal_push_pipe_error(
                outer_journal,
                term,
                err_msg.as_ptr().cast(),
                err_msg.len(),
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        let mut resumed = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_step(
                func,
                ptr::null(),
                0,
                outer_journal,
                ptr::null(),
                0,
                &mut resumed,
                ptr::null_mut(),
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_step_outcome_get_kind(resumed), KLISP_STEP_KIND_DONE);

        klisp_step_outcome_free(resumed);
        klisp_value_free(sub_val);
        klisp_step_outcome_free(sub_done);
        klisp_value_free(reply);
        klisp_value_free(carg0);
        klisp_step_outcome_free(sub_out);
        klisp_journal_free(sub_journal);
        klisp_value_free(item0);
        klisp_func_free(stage_fn);
        klisp_pipe_free(pipe);
        klisp_pipe_terminal_free(term);
        klisp_batch_step_outcome_free(batch_out);
        klisp_journal_free(outer_journal);
        klisp_compiled_fn_free(func);
        klisp_dialect_free(dialect);
        klisp_type_free(text_ty);
        klisp_type_free(int_ty);
        klisp_dialect_builder_free(builder);
    }
}

#[test]
fn given_every_pipe_head_and_stage_kind_when_inspected_then_all_accessors_match() {
    unsafe {
        let f_empty = declare_fn(ptr::null(), "p_empty", "(fn ^(pipe int) [] (pipe/empty))");
        let mut v = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_call(
                f_empty,
                ptr::null(),
                0,
                ptr::null(),
                &mut v,
                ptr::null_mut(),
                ptr::null_mut()
            ),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_value_get_kind(v), KLISP_VALUE_KIND_PIPE);
        let mut p = ptr::null_mut();
        assert_eq!(
            klisp_value_get_pipe(v, &mut p, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_pipe_get_head_kind(p), KLISP_PIPE_HEAD_KIND_EMPTY);

        let mut v2 = ptr::null_mut();
        assert_eq!(
            klisp_value_new_pipe(p, &mut v2, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_value_get_kind(v2), KLISP_VALUE_KIND_PIPE);
        klisp_value_free(v2);
        klisp_pipe_free(p);
        klisp_value_free(v);
        klisp_compiled_fn_free(f_empty);

        let f_stages = declare_fn(
            ptr::null(),
            "p_stages",
            "(fn [] (pipe/delay-by (pipe/timeout (pipe/debounce (pipe/throttle (pipe/chunks-timeout (pipe/enumerate (pipe/chunks (pipe/take-while (pipe/drop (pipe/take (pipe/scan (pipe/flat-map (pipe/filter-map (pipe/filter (pipe/map (pipe/once 7) (fn [x] x)) (fn [x] true)) (fn [x] (some x))) (fn [x] (pipe/once x))) 0 (fn [a x] (+ a x))) 5) 1) (fn [x] true)) 2)) 3 100) 10) 20) 30) 40))",
        );
        let mut vs = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_call(
                f_stages,
                ptr::null(),
                0,
                ptr::null(),
                &mut vs,
                ptr::null_mut(),
                ptr::null_mut()
            ),
            KLISP_STATUS_OK
        );
        let mut ps = ptr::null_mut();
        assert_eq!(
            klisp_value_get_pipe(vs, &mut ps, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_pipe_get_head_kind(ps), KLISP_PIPE_HEAD_KIND_ONCE);
        let mut once_val = ptr::null_mut();
        assert_eq!(
            klisp_pipe_get_head_value(ps, &mut once_val, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(as_int(once_val), 7);
        klisp_value_free(once_val);

        let expected = [
            KLISP_PIPE_STAGE_KIND_MAP,
            KLISP_PIPE_STAGE_KIND_FILTER,
            KLISP_PIPE_STAGE_KIND_FILTER_MAP,
            KLISP_PIPE_STAGE_KIND_FLAT_MAP,
            KLISP_PIPE_STAGE_KIND_SCAN,
            KLISP_PIPE_STAGE_KIND_TAKE,
            KLISP_PIPE_STAGE_KIND_DROP,
            KLISP_PIPE_STAGE_KIND_TAKE_WHILE,
            KLISP_PIPE_STAGE_KIND_CHUNKS,
            KLISP_PIPE_STAGE_KIND_ENUMERATE,
            KLISP_PIPE_STAGE_KIND_CHUNKS_TIMEOUT,
            KLISP_PIPE_STAGE_KIND_THROTTLE,
            KLISP_PIPE_STAGE_KIND_DEBOUNCE,
            KLISP_PIPE_STAGE_KIND_TIMEOUT,
            KLISP_PIPE_STAGE_KIND_DELAY_BY,
        ];
        let mut sc = 0;
        assert_eq!(
            klisp_pipe_get_stage_count(ps, &mut sc, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(sc, expected.len());
        for (i, &kind) in expected.iter().enumerate() {
            assert_eq!(klisp_pipe_get_stage_kind(ps, i), kind);
        }
        let mut scan_init = ptr::null_mut();
        assert_eq!(
            klisp_pipe_get_stage_init(ps, 4, &mut scan_init, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(as_int(scan_init), 0);
        klisp_value_free(scan_init);

        let mut ct_size = 0;
        let mut ct_ms = 0;
        assert_eq!(
            klisp_pipe_get_stage_int(ps, 10, &mut ct_size, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_get_stage_timeout_ms(ps, 10, &mut ct_ms, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(ct_size, 3);
        assert_eq!(ct_ms, 100);

        let mut delay_ms = 0;
        assert_eq!(
            klisp_pipe_get_stage_int(ps, 14, &mut delay_ms, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(delay_ms, 40);

        klisp_pipe_free(ps);
        klisp_value_free(vs);
        klisp_compiled_fn_free(f_stages);

        let f_zip = declare_fn(
            ptr::null(),
            "p_zip",
            "(fn [] (pipe/zip (pipe/once 1) (pipe/once 2)))",
        );
        let mut vz = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_call(
                f_zip,
                ptr::null(),
                0,
                ptr::null(),
                &mut vz,
                ptr::null_mut(),
                ptr::null_mut()
            ),
            KLISP_STATUS_OK
        );
        let mut pz = ptr::null_mut();
        assert_eq!(
            klisp_value_get_pipe(vz, &mut pz, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_pipe_get_head_kind(pz), KLISP_PIPE_HEAD_KIND_ZIP);
        let mut inc = 0;
        assert_eq!(
            klisp_pipe_get_head_input_count(pz, &mut inc, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(inc, 2);
        let mut in0 = ptr::null_mut();
        let mut in1 = ptr::null_mut();
        assert_eq!(
            klisp_pipe_get_head_input(pz, 0, &mut in0, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_get_head_input(pz, 1, &mut in1, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_pipe_get_head_kind(in0), KLISP_PIPE_HEAD_KIND_ONCE);
        assert_eq!(klisp_pipe_get_head_kind(in1), KLISP_PIPE_HEAD_KIND_ONCE);
        klisp_pipe_free(in0);
        klisp_pipe_free(in1);
        klisp_pipe_free(pz);
        klisp_value_free(vz);
        klisp_compiled_fn_free(f_zip);

        let f_merge = declare_fn(
            ptr::null(),
            "p_merge",
            "(fn [] (pipe/merge (cons (pipe/once 1) (cons (pipe/once 2) []))))",
        );
        let mut vm = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_call(
                f_merge,
                ptr::null(),
                0,
                ptr::null(),
                &mut vm,
                ptr::null_mut(),
                ptr::null_mut()
            ),
            KLISP_STATUS_OK
        );
        let mut pm = ptr::null_mut();
        assert_eq!(
            klisp_value_get_pipe(vm, &mut pm, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_pipe_get_head_kind(pm), KLISP_PIPE_HEAD_KIND_MERGE);
        klisp_pipe_free(pm);
        klisp_value_free(vm);
        klisp_compiled_fn_free(f_merge);

        let f_iter = declare_fn(
            ptr::null(),
            "p_iter",
            "(fn [] (pipe/iterate 1 (fn [x] (+ x 1))))",
        );
        let mut vi = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_call(
                f_iter,
                ptr::null(),
                0,
                ptr::null(),
                &mut vi,
                ptr::null_mut(),
                ptr::null_mut()
            ),
            KLISP_STATUS_OK
        );
        let mut pi = ptr::null_mut();
        assert_eq!(
            klisp_value_get_pipe(vi, &mut pi, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_pipe_get_head_kind(pi), KLISP_PIPE_HEAD_KIND_ITERATE);
        let mut hf = ptr::null_mut();
        assert_eq!(
            klisp_pipe_get_head_func(pi, &mut hf, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let hf_clone = klisp_func_clone(hf);
        assert!(!hf_clone.is_null());
        klisp_func_free(hf_clone);
        klisp_func_free(hf);
        klisp_pipe_free(pi);
        klisp_value_free(vi);
        klisp_compiled_fn_free(f_iter);

        let f_unfold = declare_fn(
            ptr::null(),
            "p_unfold",
            "(fn [] (pipe/unfold 0 (fn [s] (some (tuple s (+ s 1))))))",
        );
        let mut vu = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_call(
                f_unfold,
                ptr::null(),
                0,
                ptr::null(),
                &mut vu,
                ptr::null_mut(),
                ptr::null_mut()
            ),
            KLISP_STATUS_OK
        );
        let mut pu = ptr::null_mut();
        assert_eq!(
            klisp_value_get_pipe(vu, &mut pu, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_pipe_get_head_kind(pu), KLISP_PIPE_HEAD_KIND_UNFOLD);
        let pu_clone = klisp_pipe_clone(pu);
        assert!(!pu_clone.is_null());
        klisp_pipe_free(pu_clone);
        klisp_pipe_free(pu);
        klisp_value_free(vu);
        klisp_compiled_fn_free(f_unfold);
    }
}

#[test]
fn given_null_handles_when_calling_pipe_accessors_then_invalid_is_returned() {
    unsafe {
        assert_eq!(
            klisp_pipe_get_head_kind(ptr::null()),
            KLISP_PIPE_HEAD_KIND_INVALID
        );
        assert_eq!(
            klisp_pipe_get_stage_kind(ptr::null(), 0),
            KLISP_PIPE_STAGE_KIND_INVALID
        );
        assert_eq!(
            klisp_pipe_terminal_get_kind(ptr::null()),
            KLISP_PIPE_TERMINAL_KIND_INVALID
        );
        assert!(klisp_func_clone(ptr::null()).is_null());
        assert!(klisp_pipe_clone(ptr::null()).is_null());
        assert!(klisp_pipe_terminal_clone(ptr::null()).is_null());
        klisp_func_free(ptr::null_mut());
        klisp_pipe_free(ptr::null_mut());
        klisp_pipe_terminal_free(ptr::null_mut());

        let mut err: *mut klisp_error = ptr::null_mut();
        let mut count = 0;
        assert_eq!(
            klisp_pipe_get_stage_count(ptr::null(), &mut count, &mut err),
            KLISP_STATUS_INVALID_ARGUMENT
        );
        assert!(!err.is_null());
        klisp_error_free(err);

        let f_first = declare_fn(ptr::null(), "t_first", "(fn [] (pipe/first (pipe/once 1)))");
        let f_count = declare_fn(ptr::null(), "t_count", "(fn [] (pipe/count (pipe/once 1)))");
        let f_each = declare_fn(
            ptr::null(),
            "t_each",
            "(fn [] (pipe/for-each (pipe/once 1) (fn [x] unit)))",
        );
        for (f, expected_kind) in [
            (f_first, KLISP_PIPE_TERMINAL_KIND_FIRST),
            (f_count, KLISP_PIPE_TERMINAL_KIND_COUNT),
            (f_each, KLISP_PIPE_TERMINAL_KIND_FOR_EACH),
        ] {
            let mut j = ptr::null_mut();
            assert_eq!(klisp_journal_new(&mut j, ptr::null_mut()), KLISP_STATUS_OK);
            let mut o = ptr::null_mut();
            assert_eq!(
                klisp_compiled_fn_step(
                    f,
                    ptr::null(),
                    0,
                    j,
                    ptr::null(),
                    0,
                    &mut o,
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                KLISP_STATUS_OK
            );
            let mut t = ptr::null_mut();
            assert_eq!(
                klisp_step_outcome_get_pipe_terminal(o, &mut t, ptr::null_mut()),
                KLISP_STATUS_OK
            );
            assert_eq!(klisp_pipe_terminal_get_kind(t), expected_kind);
            let t_clone = klisp_pipe_terminal_clone(t);
            assert!(!t_clone.is_null());
            klisp_pipe_terminal_free(t_clone);
            klisp_pipe_terminal_free(t);
            klisp_step_outcome_free(o);
            klisp_journal_free(j);
            klisp_compiled_fn_free(f);
        }

        let _ = (
            klisp_journal_push_pipe_failed,
            klisp_value_get_text,
            klisp_value_new_list,
        );
    }
}

#[test]
fn given_branched_pipes_when_stage_prefix_id_is_queried_then_shared_stages_match_and_oob_fails() {
    unsafe {
        let f = declare_fn(
            ptr::null(),
            "shared_prefix",
            "(fn [] (let [base (pipe/filter (pipe/map (pipe/from-list [1 2 3]) (fn [x] (+ x 1))) (fn [x] (> x 1))) \
                         left (pipe/map base (fn [x] (* x 2))) \
                         right (pipe/map base (fn [x] (* x 3)))] \
                     (pipe/zip left right)))",
        );
        let mut val = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_call(
                f,
                ptr::null(),
                0,
                ptr::null(),
                &mut val,
                ptr::null_mut(),
                ptr::null_mut()
            ),
            KLISP_STATUS_OK
        );
        let mut zip_pipe = ptr::null_mut();
        assert_eq!(
            klisp_value_get_pipe(val, &mut zip_pipe, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut left = ptr::null_mut();
        let mut right = ptr::null_mut();
        assert_eq!(
            klisp_pipe_get_head_input(zip_pipe, 0, &mut left, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_get_head_input(zip_pipe, 1, &mut right, ptr::null_mut()),
            KLISP_STATUS_OK
        );

        let mut l0 = 0;
        let mut l1 = 0;
        let mut l2 = 0;
        let mut r0 = 0;
        let mut r1 = 0;
        let mut r2 = 0;
        assert_eq!(
            klisp_pipe_get_stage_prefix_id(left, 0, &mut l0, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_get_stage_prefix_id(left, 1, &mut l1, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_get_stage_prefix_id(left, 2, &mut l2, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_get_stage_prefix_id(right, 0, &mut r0, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_get_stage_prefix_id(right, 1, &mut r1, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_get_stage_prefix_id(right, 2, &mut r2, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(l0, r0);
        assert_eq!(l1, r1);
        assert_ne!(l2, r2);
        assert_ne!(l0, 0);
        assert_ne!(l1, 0);

        let mut oob = 99;
        assert_eq!(
            klisp_pipe_get_stage_prefix_id(left, 3, &mut oob, ptr::null_mut()),
            KLISP_STATUS_INVALID_ARGUMENT
        );
        assert_eq!(oob, 0);
        assert_eq!(
            klisp_pipe_get_stage_prefix_id(ptr::null(), 0, &mut oob, ptr::null_mut()),
            KLISP_STATUS_INVALID_ARGUMENT
        );

        klisp_pipe_free(left);
        klisp_pipe_free(right);
        klisp_pipe_free(zip_pipe);
        klisp_value_free(val);
        klisp_compiled_fn_free(f);
    }
}

#[test]
fn given_pipe_when_check_operator_limit_runs_then_within_cap_passes_and_over_cap_fails() {
    unsafe {
        let f = declare_fn(
            ptr::null(),
            "op_cap",
            "(fn [] (pipe/map (pipe/filter (pipe/from-list [1 2 3]) (fn [x] (> x 0))) (fn [x] (+ x 1))))",
        );
        let mut val = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_call(
                f,
                ptr::null(),
                0,
                ptr::null(),
                &mut val,
                ptr::null_mut(),
                ptr::null_mut()
            ),
            KLISP_STATUS_OK
        );
        let mut pipe = ptr::null_mut();
        assert_eq!(
            klisp_value_get_pipe(val, &mut pipe, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_pipe_check_operator_limit(pipe, 10, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut err = ptr::null_mut();
        assert_eq!(
            klisp_pipe_check_operator_limit(pipe, 1, &mut err),
            KLISP_STATUS_INVALID_ARGUMENT
        );
        assert!(!err.is_null());
        klisp_error_free(err);
        assert_eq!(
            klisp_pipe_check_operator_limit(ptr::null(), 10, ptr::null_mut()),
            KLISP_STATUS_INVALID_ARGUMENT
        );

        klisp_pipe_free(pipe);
        klisp_value_free(val);
        klisp_compiled_fn_free(f);
    }
}
