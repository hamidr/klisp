use std::ffi::{c_char, c_void};
use std::ptr;
use std::slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::artifact::{
    klisp_compiled_fn_from_artifact_text_with_dialect, klisp_compiled_fn_to_artifact_text,
};
use crate::call::klisp_compiled_fn_call;
use crate::compiled_fn::{klisp_compiled_fn, klisp_compiled_fn_free};
use crate::declare::klisp_declare_with;
use crate::dialect::{
    klisp_dialect, klisp_dialect_build, klisp_dialect_builder, klisp_dialect_builder_free,
    klisp_dialect_builder_new, klisp_dialect_free,
};
use crate::dialect_set::klisp_dialect_builder_add_opaque_type;
use crate::dyn_codec::{
    klisp_dialect_builder_add_opaque_dyn_codec, klisp_dyn_decode_result,
    klisp_dyn_decode_result_set_bytes, klisp_dyn_decode_result_set_error, klisp_dyn_encode_result,
    klisp_dyn_encode_result_set_dyn, klisp_dyn_encode_result_set_error,
};
use crate::error::{
    KLISP_CALL_ERROR_BODY, klisp_error, klisp_error_free, klisp_error_get_call_error,
    klisp_error_get_message,
};
use crate::status::{
    KLISP_STATUS_ARTIFACT_ERROR, KLISP_STATUS_CALL_ERROR, KLISP_STATUS_INVALID_ARGUMENT,
    KLISP_STATUS_OK,
};
use crate::string::{klisp_string, klisp_string_free, klisp_string_get_text};
use crate::value::{
    KLISP_VALUE_KIND_DYN, KLISP_VALUE_KIND_RESULT, klisp_value, klisp_value_clone,
    klisp_value_free, klisp_value_get_kind,
};
use crate::value_get::{
    klisp_value_dyn_to_json, klisp_value_get_field, klisp_value_get_is_ok, klisp_value_get_opaque,
    klisp_value_get_result_payload, klisp_value_get_text,
};
use crate::value_new::{klisp_value_new_dyn_from_json, klisp_value_new_int};

struct CodecState {
    drops: Arc<AtomicUsize>,
    fail_encode: bool,
    reject_non_dyn_checked: bool,
}

unsafe extern "C" fn free_codec_state(user_data: *mut c_void) {
    if !user_data.is_null() {
        let boxed = unsafe { Box::from_raw(user_data.cast::<CodecState>()) };
        boxed.drops.fetch_add(1, Ordering::SeqCst);
    }
}

unsafe extern "C" fn tag_decode_cb(
    _user_data: *mut c_void,
    dyn_val: *const klisp_value,
    result: *mut klisp_dyn_decode_result,
) {
    let cloned = unsafe { klisp_value_clone(dyn_val) };
    assert!(!cloned.is_null());
    let mut json_str: *mut klisp_string = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_dyn_to_json(cloned, &mut json_str, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    let mut ptr_text: *const c_char = ptr::null();
    let mut len_text: usize = 0;
    assert_eq!(
        unsafe { klisp_string_get_text(json_str, &mut ptr_text, &mut len_text) },
        KLISP_STATUS_OK
    );
    let json =
        unsafe { std::str::from_utf8(slice::from_raw_parts(ptr_text.cast(), len_text)) }.unwrap();
    if let Some(inner) = json.strip_prefix("\"id:").and_then(|s| s.strip_suffix('"')) {
        let bytes = inner.as_bytes();
        assert_eq!(
            unsafe {
                klisp_dyn_decode_result_set_bytes(
                    result,
                    bytes.as_ptr(),
                    bytes.len(),
                    ptr::null_mut(),
                )
            },
            KLISP_STATUS_OK
        );
    } else {
        let msg = "expected \"id:...\" string";
        assert_eq!(
            unsafe {
                klisp_dyn_decode_result_set_error(
                    result,
                    msg.as_ptr().cast(),
                    msg.len(),
                    ptr::null_mut(),
                )
            },
            KLISP_STATUS_OK
        );
    }
    unsafe {
        klisp_string_free(json_str);
        klisp_value_free(cloned);
    }
}

unsafe extern "C" fn tag_encode_cb(
    user_data: *mut c_void,
    bytes: *const u8,
    bytes_len: usize,
    result: *mut klisp_dyn_encode_result,
) {
    let state = unsafe { &*user_data.cast::<CodecState>() };
    if state.reject_non_dyn_checked {
        let mut int_val = ptr::null_mut();
        assert_eq!(
            unsafe { klisp_value_new_int(1, &mut int_val, ptr::null_mut()) },
            KLISP_STATUS_OK
        );
        assert_eq!(
            unsafe { klisp_dyn_encode_result_set_dyn(result, int_val, ptr::null_mut()) },
            KLISP_STATUS_INVALID_ARGUMENT
        );
        unsafe { klisp_value_free(int_val) };
    }
    if state.fail_encode {
        let msg = "encode rejected";
        assert_eq!(
            unsafe {
                klisp_dyn_encode_result_set_error(
                    result,
                    msg.as_ptr().cast(),
                    msg.len(),
                    ptr::null_mut(),
                )
            },
            KLISP_STATUS_OK
        );
        return;
    }
    let slice = if bytes_len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(bytes, bytes_len) }
    };
    let text = std::str::from_utf8(slice).unwrap();
    let json = format!("\"id:{text}\"");
    let mut dyn_val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_dyn_from_json(
                json.as_ptr().cast(),
                json.len(),
                &mut dyn_val,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_dyn_encode_result_set_dyn(result, dyn_val, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    unsafe { klisp_value_free(dyn_val) };
}

fn read_klisp_string(s: *mut klisp_string) -> String {
    let mut text = ptr::null();
    let mut len = 0;
    assert_eq!(
        unsafe { klisp_string_get_text(s, &mut text, &mut len) },
        KLISP_STATUS_OK
    );
    let out = unsafe { std::str::from_utf8(slice::from_raw_parts(text.cast(), len)) }
        .unwrap()
        .to_string();
    unsafe { klisp_string_free(s) };
    out
}

fn make_builder_with_opaque(name: &str) -> *mut klisp_dialect_builder {
    let mut builder = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_dialect_builder_new(&mut builder, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_type(
                builder,
                name.as_ptr().cast(),
                name.len(),
                true,
                false,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    builder
}

#[test]
fn given_opaque_dyn_codec_when_decoded_encoded_and_reloaded_then_works_and_drops_once() {
    let drops = Arc::new(AtomicUsize::new(0));
    let state = Box::into_raw(Box::new(CodecState {
        drops: Arc::clone(&drops),
        fail_encode: false,
        reject_non_dyn_checked: true,
    }));

    let builder = make_builder_with_opaque("pg/id");
    let ty_name = "pg/id";
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_dyn_codec(
                builder,
                ty_name.as_ptr().cast(),
                ty_name.len(),
                Some(tag_decode_cb),
                Some(tag_encode_cb),
                state.cast(),
                Some(free_codec_state),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );

    let mut dialect: *mut klisp_dialect = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_dialect_build(builder, &mut dialect, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    unsafe { klisp_dialect_builder_free(builder) };
    assert_eq!(drops.load(Ordering::SeqCst), 0);

    let src = r#"(fn [^dyn d]
                   (match (decode {:id pg/id :name text} d)
                     (ok r) (ok {:id (:id r) :roundtrip (encode r)})
                     (err e) (err e)))"#;
    let fn_name = "roundtrip";
    let mut compiled: *mut klisp_compiled_fn = ptr::null_mut();
    let mut err: *mut klisp_error = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_declare_with(
                dialect,
                fn_name.as_ptr().cast(),
                fn_name.len(),
                src.as_ptr().cast(),
                src.len(),
                &mut compiled,
                &mut err,
            )
        },
        KLISP_STATUS_OK,
        "declare failed"
    );

    let ok_json = r#"{"id":"id:abc","name":"ada"}"#;
    let mut arg = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_dyn_from_json(
                ok_json.as_ptr().cast(),
                ok_json.len(),
                &mut arg,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    let args = [arg.cast_const()];
    let mut out = ptr::null_mut();
    let mut fuel = 0u64;
    assert_eq!(
        unsafe {
            klisp_compiled_fn_call(
                compiled,
                args.as_ptr(),
                args.len(),
                ptr::null(),
                &mut out,
                &mut fuel,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_value_get_kind(out) },
        KLISP_VALUE_KIND_RESULT
    );
    let mut is_ok = false;
    assert_eq!(
        unsafe { klisp_value_get_is_ok(out, &mut is_ok, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(is_ok);
    let mut payload = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_get_result_payload(out, &mut payload, ptr::null_mut()) },
        KLISP_STATUS_OK
    );

    let mut id_val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_get_field(
                payload,
                "id".as_ptr().cast(),
                2,
                &mut id_val,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    let mut tag_ptr = ptr::null();
    let mut tag_len = 0;
    let mut bytes_ptr = ptr::null();
    let mut bytes_len = 0;
    assert_eq!(
        unsafe {
            klisp_value_get_opaque(
                id_val,
                &mut tag_ptr,
                &mut tag_len,
                &mut bytes_ptr,
                &mut bytes_len,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { slice::from_raw_parts(bytes_ptr, bytes_len) },
        b"abc"
    );

    let mut rt_val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_get_field(
                payload,
                "roundtrip".as_ptr().cast(),
                9,
                &mut rt_val,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_value_get_kind(rt_val) },
        KLISP_VALUE_KIND_DYN
    );
    let mut rt_json = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_dyn_to_json(rt_val, &mut rt_json, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        read_klisp_string(rt_json),
        r#"{"id":"id:abc","name":"ada"}"#
    );

    let bad_json = r#"{"id":"nope","name":"ada"}"#;
    let mut bad_arg = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_dyn_from_json(
                bad_json.as_ptr().cast(),
                bad_json.len(),
                &mut bad_arg,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    let bad_args = [bad_arg.cast_const()];
    let mut bad_out = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_compiled_fn_call(
                compiled,
                bad_args.as_ptr(),
                bad_args.len(),
                ptr::null(),
                &mut bad_out,
                &mut fuel,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_value_get_is_ok(bad_out, &mut is_ok, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(!is_ok);
    let mut dec_err = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_get_result_payload(bad_out, &mut dec_err, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    let mut found_val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_get_field(
                dec_err,
                "found".as_ptr().cast(),
                5,
                &mut found_val,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    let mut fptr = ptr::null();
    let mut flen = 0;
    assert_eq!(
        unsafe { klisp_value_get_text(found_val, &mut fptr, &mut flen, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    let found_str =
        unsafe { std::str::from_utf8(slice::from_raw_parts(fptr.cast(), flen)) }.unwrap();
    assert!(
        found_str.contains("expected \"id:...\" string"),
        "{found_str}"
    );

    let mut artifact_str = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_compiled_fn_to_artifact_text(compiled, &mut artifact_str, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    let artifact_text = read_klisp_string(artifact_str);

    let mut reloaded = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_compiled_fn_from_artifact_text_with_dialect(
                dialect,
                artifact_text.as_ptr().cast(),
                artifact_text.len(),
                &mut reloaded,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );

    let empty_builder = make_builder_with_opaque("pg/id");
    let mut no_codec_dialect = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_dialect_build(empty_builder, &mut no_codec_dialect, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    let mut missing_out = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_compiled_fn_from_artifact_text_with_dialect(
                no_codec_dialect,
                artifact_text.as_ptr().cast(),
                artifact_text.len(),
                &mut missing_out,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_ARTIFACT_ERROR
    );
    assert!(missing_out.is_null());

    unsafe {
        klisp_dialect_free(no_codec_dialect);
        klisp_dialect_builder_free(empty_builder);
        klisp_value_free(found_val);
        klisp_value_free(dec_err);
        klisp_value_free(bad_out);
        klisp_value_free(bad_arg);
        klisp_value_free(rt_val);
        klisp_value_free(id_val);
        klisp_value_free(payload);
        klisp_value_free(out);
        klisp_value_free(arg);
        klisp_compiled_fn_free(reloaded);
        klisp_dialect_free(dialect);
    }
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    unsafe { klisp_compiled_fn_free(compiled) };
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
fn given_invalid_opaque_dyn_codec_registration_when_added_then_refused_without_freeing_user_data() {
    let drops = Arc::new(AtomicUsize::new(0));
    let state = Box::into_raw(Box::new(CodecState {
        drops: Arc::clone(&drops),
        fail_encode: false,
        reject_non_dyn_checked: false,
    }));

    let builder = make_builder_with_opaque("pg/id");

    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_dyn_codec(
                ptr::null_mut(),
                "pg/id".as_ptr().cast(),
                5,
                Some(tag_decode_cb),
                Some(tag_encode_cb),
                state.cast(),
                Some(free_codec_state),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_dyn_codec(
                builder,
                "pg/id".as_ptr().cast(),
                5,
                None,
                Some(tag_encode_cb),
                state.cast(),
                Some(free_codec_state),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_dyn_codec(
                builder,
                "pg/id".as_ptr().cast(),
                5,
                Some(tag_decode_cb),
                None,
                state.cast(),
                Some(free_codec_state),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_dyn_codec(
                builder,
                "".as_ptr().cast(),
                0,
                Some(tag_decode_cb),
                Some(tag_encode_cb),
                state.cast(),
                Some(free_codec_state),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    let bad_utf8: [u8; 2] = [0xff, 0xfe];
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_dyn_codec(
                builder,
                bad_utf8.as_ptr().cast(),
                bad_utf8.len(),
                Some(tag_decode_cb),
                Some(tag_encode_cb),
                state.cast(),
                Some(free_codec_state),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_dyn_codec(
                builder,
                "pg/unknown".as_ptr().cast(),
                10,
                Some(tag_decode_cb),
                Some(tag_encode_cb),
                state.cast(),
                Some(free_codec_state),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(drops.load(Ordering::SeqCst), 0);

    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_dyn_codec(
                builder,
                "pg/id".as_ptr().cast(),
                5,
                Some(tag_decode_cb),
                Some(tag_encode_cb),
                state.cast(),
                Some(free_codec_state),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );

    let dup_drops = Arc::new(AtomicUsize::new(0));
    let dup_state = Box::into_raw(Box::new(CodecState {
        drops: Arc::clone(&dup_drops),
        fail_encode: false,
        reject_non_dyn_checked: false,
    }));
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_dyn_codec(
                builder,
                "pg/id".as_ptr().cast(),
                5,
                Some(tag_decode_cb),
                Some(tag_encode_cb),
                dup_state.cast(),
                Some(free_codec_state),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(dup_drops.load(Ordering::SeqCst), 0);
    unsafe { free_codec_state(dup_state.cast()) };
    assert_eq!(dup_drops.load(Ordering::SeqCst), 1);

    unsafe { klisp_dialect_builder_free(builder) };
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
fn given_opaque_encode_error_when_called_then_returns_body_call_error() {
    let drops = Arc::new(AtomicUsize::new(0));
    let state = Box::into_raw(Box::new(CodecState {
        drops: Arc::clone(&drops),
        fail_encode: true,
        reject_non_dyn_checked: false,
    }));
    let builder = make_builder_with_opaque("pg/id");
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_dyn_codec(
                builder,
                "pg/id".as_ptr().cast(),
                5,
                Some(tag_decode_cb),
                Some(tag_encode_cb),
                state.cast(),
                Some(free_codec_state),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    let mut dialect = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_dialect_build(builder, &mut dialect, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    let src = "(fn [^pg/id x] (encode x))";
    let mut compiled = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_declare_with(
                dialect,
                "enc".as_ptr().cast(),
                3,
                src.as_ptr().cast(),
                src.len(),
                &mut compiled,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    let mut arg = ptr::null_mut();
    assert_eq!(
        unsafe {
            crate::value_new::klisp_value_new_opaque(
                "pg/id".as_ptr().cast(),
                5,
                b"x".as_ptr(),
                1,
                &mut arg,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    let args = [arg.cast_const()];
    let mut out = ptr::null_mut();
    let mut fuel = 0u64;
    let mut err: *mut klisp_error = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_compiled_fn_call(
                compiled,
                args.as_ptr(),
                args.len(),
                ptr::null(),
                &mut out,
                &mut fuel,
                &mut err,
            )
        },
        KLISP_STATUS_CALL_ERROR
    );
    assert_eq!(
        unsafe { klisp_error_get_call_error(err) },
        KLISP_CALL_ERROR_BODY
    );
    let mut mptr = ptr::null();
    let mut mlen = 0;
    assert_eq!(
        unsafe { klisp_error_get_message(err, &mut mptr, &mut mlen) },
        KLISP_STATUS_OK
    );
    let msg = unsafe { std::str::from_utf8(slice::from_raw_parts(mptr.cast(), mlen)) }.unwrap();
    assert!(msg.contains("encode rejected"), "{msg}");

    unsafe {
        klisp_error_free(err);
        klisp_value_free(arg);
        klisp_compiled_fn_free(compiled);
        klisp_dialect_free(dialect);
        klisp_dialect_builder_free(builder);
    }
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}
