#![cfg(feature = "modules")]

use std::ffi::c_char;
use std::ptr;
use std::slice;

use klisp_capi::{
    KLISP_ABI_VERSION, KLISP_CALL_ERROR_ARG_TYPE, KLISP_KEY_KIND_BOOL, KLISP_KEY_KIND_ENUM,
    KLISP_KEY_KIND_INT, KLISP_KEY_KIND_INVALID, KLISP_KEY_KIND_OPAQUE,
    KLISP_KEY_KIND_SCRIPT_OPAQUE, KLISP_KEY_KIND_TEXT, KLISP_STATUS_CALL_ERROR,
    KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK, KLISP_TYPE_KIND_BOOL, KLISP_TYPE_KIND_ENUM,
    KLISP_TYPE_KIND_INT, KLISP_TYPE_KIND_MAP, KLISP_TYPE_KIND_OPAQUE,
    KLISP_TYPE_KIND_SCRIPT_OPAQUE, KLISP_TYPE_KIND_SET, KLISP_TYPE_KIND_TEXT,
    KLISP_VALUE_KIND_VARIANT, klisp_abi_version, klisp_compiled_fn_call, klisp_compiled_fn_free,
    klisp_compiled_fn_get_signature, klisp_declare_module, klisp_dialect_build,
    klisp_dialect_builder_add_module_prelude, klisp_dialect_builder_free,
    klisp_dialect_builder_new, klisp_dialect_free, klisp_error, klisp_error_free,
    klisp_error_get_call_error, klisp_error_get_message, klisp_module_free,
    klisp_module_get_function_by_name, klisp_module_get_function_count, klisp_signature_free,
    klisp_signature_get_param, klisp_signature_get_return, klisp_string_free,
    klisp_string_get_text, klisp_type, klisp_type_free, klisp_type_get_enum_name,
    klisp_type_get_key_kind, klisp_type_get_key_opaque_name, klisp_type_get_key_type,
    klisp_type_get_kind, klisp_type_get_opaque_name, klisp_type_get_script_opaque_inner,
    klisp_type_get_script_opaque_name, klisp_type_get_value, klisp_type_new_any,
    klisp_type_new_any_record, klisp_type_new_bool, klisp_type_new_enum, klisp_type_new_float,
    klisp_type_new_int, klisp_type_new_list, klisp_type_new_map_with_key, klisp_type_new_opaque,
    klisp_type_new_open_record, klisp_type_new_option, klisp_type_new_pipe, klisp_type_new_record,
    klisp_type_new_script_opaque, klisp_type_new_set_with_key, klisp_type_new_text,
    klisp_type_new_tuple, klisp_type_new_unit, klisp_type_to_text, klisp_value, klisp_value_free,
    klisp_value_get_entry, klisp_value_get_enum_name, klisp_value_get_item, klisp_value_get_kind,
    klisp_value_get_payload, klisp_value_get_tag, klisp_value_get_text, klisp_value_new_int,
    klisp_value_new_map, klisp_value_new_set, klisp_value_new_text, klisp_value_new_variant,
};

unsafe fn read_str<'a>(ptr: *const c_char, len: usize) -> &'a str {
    let bytes = if len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(ptr.cast::<u8>(), len) }
    };
    std::str::from_utf8(bytes).expect("valid utf-8")
}

unsafe fn type_text(ty: *const klisp_type) -> String {
    let mut s = ptr::null_mut();
    let mut err = ptr::null_mut();
    let status = unsafe { klisp_type_to_text(ty, &mut s, &mut err) };
    assert_eq!(status, KLISP_STATUS_OK);
    assert!(err.is_null());
    let mut view = ptr::null();
    let mut len = 0;
    unsafe { klisp_string_get_text(s, &mut view, &mut len) };
    let text = unsafe { read_str(view, len) }.to_string();
    unsafe { klisp_string_free(s) };
    text
}

fn c_str(s: &str) -> (*const c_char, usize) {
    (s.as_ptr().cast::<c_char>(), s.len())
}

#[test]
fn given_abi_17_and_script_opaque_constants_then_values_match_spec() {
    assert_eq!(KLISP_ABI_VERSION, 18);
    assert_eq!(klisp_abi_version(), 18);
    assert_eq!(KLISP_TYPE_KIND_SCRIPT_OPAQUE, 17);
    assert_eq!(KLISP_KEY_KIND_SCRIPT_OPAQUE, 5);
    assert_eq!(KLISP_KEY_KIND_ENUM, 6);
}

#[test]
fn given_script_opaque_type_when_created_then_kind_name_inner_and_text_round_trip() {
    let mut err = ptr::null_mut();
    let mut text_ty = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_text(&mut text_ty, &mut err) },
        KLISP_STATUS_OK
    );

    let (name_ptr, name_len) = c_str("Email");
    let mut email_ty = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_type_new_script_opaque(name_ptr, name_len, text_ty, &mut email_ty, &mut err)
        },
        KLISP_STATUS_OK
    );
    assert!(err.is_null());
    assert_eq!(
        unsafe { klisp_type_get_kind(email_ty) },
        KLISP_TYPE_KIND_SCRIPT_OPAQUE
    );
    assert_eq!(unsafe { type_text(email_ty) }, "Email");

    let mut out_name = ptr::null();
    let mut out_len = 0;
    assert_eq!(
        unsafe {
            klisp_type_get_script_opaque_name(email_ty, &mut out_name, &mut out_len, &mut err)
        },
        KLISP_STATUS_OK
    );
    assert!(err.is_null());
    assert_eq!(unsafe { read_str(out_name, out_len) }, "Email");

    let mut out_inner = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_get_script_opaque_inner(email_ty, &mut out_inner, &mut err) },
        KLISP_STATUS_OK
    );
    assert!(err.is_null());
    assert_eq!(
        unsafe { klisp_type_get_kind(out_inner) },
        KLISP_TYPE_KIND_TEXT
    );

    unsafe {
        klisp_type_free(out_inner);
        klisp_type_free(email_ty);
        klisp_type_free(text_ty);
    }
}

#[test]
fn given_invalid_script_opaque_args_or_inner_types_then_invalid_argument_is_returned() {
    let mut err: *mut klisp_error = ptr::null_mut();
    let mut text_ty = ptr::null_mut();
    let mut any_ty = ptr::null_mut();
    let mut any_rec_ty = ptr::null_mut();
    let mut open_rec_ty = ptr::null_mut();
    let mut pipe_ty = ptr::null_mut();
    let mut list_pipe_ty = ptr::null_mut();

    assert_eq!(
        unsafe { klisp_type_new_text(&mut text_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_any(&mut any_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_any_record(&mut any_rec_ty, &mut err) },
        KLISP_STATUS_OK
    );
    let (fname_ptr, fname_len) = c_str("a");
    let fnames = [fname_ptr];
    let flens = [fname_len];
    let ftypes: [*const klisp_type; 1] = [text_ty];
    assert_eq!(
        unsafe {
            klisp_type_new_open_record(
                fnames.as_ptr(),
                flens.as_ptr(),
                ftypes.as_ptr(),
                1,
                &mut open_rec_ty,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_pipe(text_ty, &mut pipe_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_list(pipe_ty, &mut list_pipe_ty, &mut err) },
        KLISP_STATUS_OK
    );

    let (name_ptr, name_len) = c_str("Bad");
    let mut out = ptr::null_mut();

    for bad_inner in [any_ty, any_rec_ty, open_rec_ty, pipe_ty, list_pipe_ty] {
        assert_eq!(
            unsafe {
                klisp_type_new_script_opaque(name_ptr, name_len, bad_inner, &mut out, &mut err)
            },
            KLISP_STATUS_INVALID_ARGUMENT
        );
        assert!(out.is_null());
        assert!(!err.is_null());
        unsafe { klisp_error_free(err) };
    }

    assert_eq!(
        unsafe { klisp_type_new_script_opaque(ptr::null(), 0, text_ty, &mut out, &mut err) },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(out.is_null());
    unsafe { klisp_error_free(err) };

    let mut out_name = ptr::null();
    let mut out_len = 99;
    assert_eq!(
        unsafe {
            klisp_type_get_script_opaque_name(text_ty, &mut out_name, &mut out_len, &mut err)
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(out_name.is_null());
    assert_eq!(out_len, 0);
    unsafe { klisp_error_free(err) };

    let mut out_inner = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_get_script_opaque_inner(text_ty, &mut out_inner, &mut err) },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(out_inner.is_null());
    unsafe { klisp_error_free(err) };

    unsafe {
        klisp_type_free(list_pipe_ty);
        klisp_type_free(pipe_ty);
        klisp_type_free(open_rec_ty);
        klisp_type_free(any_rec_ty);
        klisp_type_free(any_ty);
        klisp_type_free(text_ty);
    }
}

#[test]
fn given_valid_and_invalid_key_types_when_building_map_and_set_with_key_then_round_trip_or_reject()
{
    let mut err = ptr::null_mut();
    let mut int_ty = ptr::null_mut();
    let mut bool_ty = ptr::null_mut();
    let mut text_ty = ptr::null_mut();
    let mut float_ty = ptr::null_mut();
    let mut unit_ty = ptr::null_mut();
    let mut list_ty = ptr::null_mut();
    let mut rec_ty = ptr::null_mut();
    let mut opt_ty = ptr::null_mut();
    let mut tup_ty = ptr::null_mut();
    let mut any_ty = ptr::null_mut();
    let mut pipe_ty = ptr::null_mut();
    let mut host_opaque_ty = ptr::null_mut();
    let mut script_opaque_ty = ptr::null_mut();
    let mut bad_script_opaque_ty = ptr::null_mut();
    let mut enum_ty = ptr::null_mut();
    let mut bad_enum_ty = ptr::null_mut();

    assert_eq!(
        unsafe { klisp_type_new_int(&mut int_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_bool(&mut bool_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_text(&mut text_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_float(&mut float_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_unit(&mut unit_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_list(int_ty, &mut list_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_option(int_ty, &mut opt_ty, &mut err) },
        KLISP_STATUS_OK
    );
    let tup_items: [*const klisp_type; 2] = [int_ty, text_ty];
    assert_eq!(
        unsafe { klisp_type_new_tuple(tup_items.as_ptr(), 2, &mut tup_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_any(&mut any_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_pipe(int_ty, &mut pipe_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe {
            klisp_type_new_record(
                ptr::null(),
                ptr::null(),
                ptr::null(),
                0,
                &mut rec_ty,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );

    let (uptr, ulen) = c_str("Uuid");
    assert_eq!(
        unsafe { klisp_type_new_opaque(uptr, ulen, &mut host_opaque_ty, &mut err) },
        KLISP_STATUS_OK
    );

    let (eptr, elen) = c_str("Email");
    assert_eq!(
        unsafe {
            klisp_type_new_script_opaque(eptr, elen, text_ty, &mut script_opaque_ty, &mut err)
        },
        KLISP_STATUS_OK
    );
    let (sptr, slen) = c_str("Score");
    assert_eq!(
        unsafe {
            klisp_type_new_script_opaque(sptr, slen, float_ty, &mut bad_script_opaque_ty, &mut err)
        },
        KLISP_STATUS_OK
    );

    let (pptr, plen) = c_str("Priority");
    let (t0, t0_len) = c_str("Low");
    let (t1, t1_len) = c_str("Custom");
    let tags = [t0, t1];
    let tag_lens = [t0_len, t1_len];
    let payloads: [*const klisp_type; 2] = [ptr::null(), int_ty];
    assert_eq!(
        unsafe {
            klisp_type_new_enum(
                pptr,
                plen,
                tags.as_ptr(),
                tag_lens.as_ptr(),
                payloads.as_ptr(),
                2,
                &mut enum_ty,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );

    let bad_payloads: [*const klisp_type; 2] = [ptr::null(), float_ty];
    assert_eq!(
        unsafe {
            klisp_type_new_enum(
                pptr,
                plen,
                tags.as_ptr(),
                tag_lens.as_ptr(),
                bad_payloads.as_ptr(),
                2,
                &mut bad_enum_ty,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );

    let valid_cases = [
        (
            int_ty,
            KLISP_KEY_KIND_INT,
            KLISP_TYPE_KIND_INT,
            "(map int int)",
            "(set int)",
        ),
        (
            bool_ty,
            KLISP_KEY_KIND_BOOL,
            KLISP_TYPE_KIND_BOOL,
            "(map bool int)",
            "(set bool)",
        ),
        (
            text_ty,
            KLISP_KEY_KIND_TEXT,
            KLISP_TYPE_KIND_TEXT,
            "(map text int)",
            "(set text)",
        ),
        (
            host_opaque_ty,
            KLISP_KEY_KIND_OPAQUE,
            KLISP_TYPE_KIND_OPAQUE,
            "(map Uuid int)",
            "(set Uuid)",
        ),
        (
            script_opaque_ty,
            KLISP_KEY_KIND_SCRIPT_OPAQUE,
            KLISP_TYPE_KIND_SCRIPT_OPAQUE,
            "(map Email int)",
            "(set Email)",
        ),
        (
            enum_ty,
            KLISP_KEY_KIND_ENUM,
            KLISP_TYPE_KIND_ENUM,
            "(map Priority int)",
            "(set Priority)",
        ),
    ];

    for (key_ty, expected_key_kind, expected_type_kind, expected_map_text, expected_set_text) in
        valid_cases
    {
        let mut map_ty = ptr::null_mut();
        assert_eq!(
            unsafe { klisp_type_new_map_with_key(key_ty, int_ty, &mut map_ty, &mut err) },
            KLISP_STATUS_OK
        );
        assert_eq!(unsafe { klisp_type_get_kind(map_ty) }, KLISP_TYPE_KIND_MAP);
        assert_eq!(unsafe { type_text(map_ty) }, expected_map_text);

        let mut kk = KLISP_KEY_KIND_INVALID;
        assert_eq!(
            unsafe { klisp_type_get_key_kind(map_ty, &mut kk, &mut err) },
            KLISP_STATUS_OK
        );
        assert_eq!(kk, expected_key_kind);

        let mut out_key = ptr::null_mut();
        assert_eq!(
            unsafe { klisp_type_get_key_type(map_ty, &mut out_key, &mut err) },
            KLISP_STATUS_OK
        );
        assert_eq!(unsafe { klisp_type_get_kind(out_key) }, expected_type_kind);

        let mut out_val = ptr::null_mut();
        assert_eq!(
            unsafe { klisp_type_get_value(map_ty, &mut out_val, &mut err) },
            KLISP_STATUS_OK
        );
        assert_eq!(unsafe { klisp_type_get_kind(out_val) }, KLISP_TYPE_KIND_INT);

        let mut set_ty = ptr::null_mut();
        assert_eq!(
            unsafe { klisp_type_new_set_with_key(key_ty, &mut set_ty, &mut err) },
            KLISP_STATUS_OK
        );
        assert_eq!(unsafe { klisp_type_get_kind(set_ty) }, KLISP_TYPE_KIND_SET);
        assert_eq!(unsafe { type_text(set_ty) }, expected_set_text);

        kk = KLISP_KEY_KIND_INVALID;
        assert_eq!(
            unsafe { klisp_type_get_key_kind(set_ty, &mut kk, &mut err) },
            KLISP_STATUS_OK
        );
        assert_eq!(kk, expected_key_kind);

        let mut set_key = ptr::null_mut();
        assert_eq!(
            unsafe { klisp_type_get_key_type(set_ty, &mut set_key, &mut err) },
            KLISP_STATUS_OK
        );
        assert_eq!(unsafe { klisp_type_get_kind(set_key) }, expected_type_kind);

        if expected_key_kind == KLISP_KEY_KIND_OPAQUE {
            let mut nptr = ptr::null();
            let mut nlen = 0;
            assert_eq!(
                unsafe { klisp_type_get_opaque_name(set_key, &mut nptr, &mut nlen, &mut err) },
                KLISP_STATUS_OK
            );
            assert_eq!(unsafe { read_str(nptr, nlen) }, "Uuid");
        } else if expected_key_kind == KLISP_KEY_KIND_SCRIPT_OPAQUE {
            let mut nptr = ptr::null();
            let mut nlen = 0;
            assert_eq!(
                unsafe {
                    klisp_type_get_script_opaque_name(set_key, &mut nptr, &mut nlen, &mut err)
                },
                KLISP_STATUS_OK
            );
            assert_eq!(unsafe { read_str(nptr, nlen) }, "Email");
            assert_eq!(
                unsafe { klisp_type_get_key_opaque_name(map_ty, &mut nptr, &mut nlen, &mut err) },
                KLISP_STATUS_INVALID_ARGUMENT
            );
            unsafe { klisp_error_free(err) };
        } else if expected_key_kind == KLISP_KEY_KIND_ENUM {
            let mut nptr = ptr::null();
            let mut nlen = 0;
            assert_eq!(
                unsafe { klisp_type_get_enum_name(set_key, &mut nptr, &mut nlen, &mut err) },
                KLISP_STATUS_OK
            );
            assert_eq!(unsafe { read_str(nptr, nlen) }, "Priority");
            assert_eq!(
                unsafe { klisp_type_get_key_opaque_name(map_ty, &mut nptr, &mut nlen, &mut err) },
                KLISP_STATUS_INVALID_ARGUMENT
            );
            unsafe { klisp_error_free(err) };
        }

        unsafe {
            klisp_type_free(set_key);
            klisp_type_free(set_ty);
            klisp_type_free(out_val);
            klisp_type_free(out_key);
            klisp_type_free(map_ty);
        }
    }

    for bad_key in [
        float_ty,
        unit_ty,
        list_ty,
        rec_ty,
        opt_ty,
        tup_ty,
        any_ty,
        pipe_ty,
        bad_script_opaque_ty,
        bad_enum_ty,
    ] {
        let mut out_map = ptr::null_mut();
        assert_eq!(
            unsafe { klisp_type_new_map_with_key(bad_key, int_ty, &mut out_map, &mut err) },
            KLISP_STATUS_INVALID_ARGUMENT
        );
        assert!(out_map.is_null());
        unsafe { klisp_error_free(err) };

        let mut out_set = ptr::null_mut();
        assert_eq!(
            unsafe { klisp_type_new_set_with_key(bad_key, &mut out_set, &mut err) },
            KLISP_STATUS_INVALID_ARGUMENT
        );
        assert!(out_set.is_null());
        unsafe { klisp_error_free(err) };
    }

    let mut bad_key_out = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_get_key_type(int_ty, &mut bad_key_out, &mut err) },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(bad_key_out.is_null());
    unsafe { klisp_error_free(err) };

    unsafe {
        klisp_type_free(bad_enum_ty);
        klisp_type_free(enum_ty);
        klisp_type_free(bad_script_opaque_ty);
        klisp_type_free(script_opaque_ty);
        klisp_type_free(host_opaque_ty);
        klisp_type_free(pipe_ty);
        klisp_type_free(any_ty);
        klisp_type_free(tup_ty);
        klisp_type_free(opt_ty);
        klisp_type_free(rec_ty);
        klisp_type_free(list_ty);
        klisp_type_free(unit_ty);
        klisp_type_free(float_ty);
        klisp_type_free(text_ty);
        klisp_type_free(bool_ty);
        klisp_type_free(int_ty);
    }
}

#[test]
fn given_variant_keys_in_value_map_and_set_then_entries_and_items_round_trip() {
    let mut err = ptr::null_mut();
    let (eptr, elen) = c_str("Email");
    let (addr_ptr, addr_len) = c_str("alice@example.com");
    let mut addr_val = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_text(addr_ptr, addr_len, &mut addr_val, &mut err) },
        KLISP_STATUS_OK
    );

    let mut email_val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_variant(eptr, elen, eptr, elen, addr_val, &mut email_val, &mut err)
        },
        KLISP_STATUS_OK
    );

    let (pptr, plen) = c_str("Priority");
    let (hptr, hlen) = c_str("High");
    let mut prio_val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_variant(pptr, plen, hptr, hlen, ptr::null(), &mut prio_val, &mut err)
        },
        KLISP_STATUS_OK
    );

    let keys: [*const klisp_value; 1] = [email_val];
    let vals: [*const klisp_value; 1] = [prio_val];
    let mut map_val = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_map(keys.as_ptr(), vals.as_ptr(), 1, &mut map_val, &mut err) },
        KLISP_STATUS_OK
    );

    let mut out_k = ptr::null_mut();
    let mut out_v = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_get_entry(map_val, 0, &mut out_k, &mut out_v, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_value_get_kind(out_k) },
        KLISP_VALUE_KIND_VARIANT
    );
    assert_eq!(
        unsafe { klisp_value_get_kind(out_v) },
        KLISP_VALUE_KIND_VARIANT
    );

    let mut name_ptr = ptr::null();
    let mut name_len = 0;
    assert_eq!(
        unsafe { klisp_value_get_enum_name(out_k, &mut name_ptr, &mut name_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(name_ptr, name_len) }, "Email");

    let mut payload = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_get_payload(out_k, &mut payload, &mut err) },
        KLISP_STATUS_OK
    );
    let mut text_ptr = ptr::null();
    let mut text_len = 0;
    assert_eq!(
        unsafe { klisp_value_get_text(payload, &mut text_ptr, &mut text_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(text_ptr, text_len) }, "alice@example.com");

    let set_items: [*const klisp_value; 1] = [prio_val];
    let mut set_val = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_set(set_items.as_ptr(), 1, &mut set_val, &mut err) },
        KLISP_STATUS_OK
    );
    let mut out_item = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_get_item(set_val, 0, &mut out_item, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_value_get_kind(out_item) },
        KLISP_VALUE_KIND_VARIANT
    );
    assert_eq!(
        unsafe { klisp_value_get_tag(out_item, &mut name_ptr, &mut name_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(name_ptr, name_len) }, "High");

    unsafe {
        klisp_value_free(out_item);
        klisp_value_free(set_val);
        klisp_value_free(payload);
        klisp_value_free(out_v);
        klisp_value_free(out_k);
        klisp_value_free(map_val);
        klisp_value_free(prio_val);
        klisp_value_free(email_val);
        klisp_value_free(addr_val);
    }
}

#[test]
fn given_module_with_script_opaque_keyed_enum_and_private_helper_when_inspected_and_called_then_boundary_holds()
 {
    let mut err = ptr::null_mut();
    let mut builder = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_dialect_builder_new(&mut builder, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_dialect_builder_add_module_prelude(builder, &mut err) },
        KLISP_STATUS_OK
    );
    let mut dialect = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_dialect_build(builder, &mut dialect, &mut err) },
        KLISP_STATUS_OK
    );

    let src = r#"
        (deftype ^:opaque ^:key Email text)
        (defdata ^:key ^:ord Priority Low Medium High)
        (defn ^:private unwrap-email ^text [^Email e]
          (match e (Email s) s))
        (defn lookup-priority ^Priority [^(map Email Priority) table ^Email key ^(set Priority) allowed ^Priority fallback]
          (match (get table key)
            (some p) (if (contains allowed p) p fallback)
            none fallback))
        (defn email-mailto ^text [^Email e]
          (str "mailto:" (unwrap-email e)))
    "#;
    let (mptr, mlen) = c_str("accounts");
    let (sptr, slen) = c_str(src);
    let mut module = ptr::null_mut();
    let status =
        unsafe { klisp_declare_module(dialect, mptr, mlen, sptr, slen, &mut module, &mut err) };
    if status != KLISP_STATUS_OK {
        let mut msg_ptr = ptr::null();
        let mut msg_len = 0;
        unsafe { klisp_error_get_message(err, &mut msg_ptr, &mut msg_len) };
        let msg = unsafe { read_str(msg_ptr, msg_len) }.to_string();
        unsafe { klisp_error_free(err) };
        panic!("klisp_declare_module failed with status {status}: {msg}");
    }

    let mut fn_count = 0;
    assert_eq!(
        unsafe { klisp_module_get_function_count(module, &mut fn_count, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(fn_count, 2);

    let (priv_ptr, priv_len) = c_str("unwrap-email");
    let mut priv_fn = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_module_get_function_by_name(module, priv_ptr, priv_len, &mut priv_fn, &mut err)
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(priv_fn.is_null());
    unsafe { klisp_error_free(err) };

    let (lookup_ptr, lookup_len) = c_str("lookup-priority");
    let mut lookup_fn = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_module_get_function_by_name(
                module,
                lookup_ptr,
                lookup_len,
                &mut lookup_fn,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );

    let mut sig = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_compiled_fn_get_signature(lookup_fn, &mut sig, &mut err) },
        KLISP_STATUS_OK
    );

    let mut p0 = ptr::null_mut();
    let mut p1 = ptr::null_mut();
    let mut p2 = ptr::null_mut();
    let mut ret = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_signature_get_param(sig, 0, &mut p0, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_signature_get_param(sig, 1, &mut p1, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_signature_get_param(sig, 2, &mut p2, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_signature_get_return(sig, &mut ret, &mut err) },
        KLISP_STATUS_OK
    );

    assert_eq!(unsafe { klisp_type_get_kind(p0) }, KLISP_TYPE_KIND_MAP);
    let mut p0_kk = KLISP_KEY_KIND_INVALID;
    assert_eq!(
        unsafe { klisp_type_get_key_kind(p0, &mut p0_kk, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(p0_kk, KLISP_KEY_KIND_SCRIPT_OPAQUE);
    let mut p0_key = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_get_key_type(p0, &mut p0_key, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_get_kind(p0_key) },
        KLISP_TYPE_KIND_SCRIPT_OPAQUE
    );
    let mut name_ptr = ptr::null();
    let mut name_len = 0;
    assert_eq!(
        unsafe {
            klisp_type_get_script_opaque_name(p0_key, &mut name_ptr, &mut name_len, &mut err)
        },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(name_ptr, name_len) }, "Email");
    let mut p0_key_inner = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_get_script_opaque_inner(p0_key, &mut p0_key_inner, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_get_kind(p0_key_inner) },
        KLISP_TYPE_KIND_TEXT
    );

    assert_eq!(
        unsafe { klisp_type_get_kind(p1) },
        KLISP_TYPE_KIND_SCRIPT_OPAQUE
    );
    assert_eq!(
        unsafe { klisp_type_get_script_opaque_name(p1, &mut name_ptr, &mut name_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(name_ptr, name_len) }, "Email");

    assert_eq!(unsafe { klisp_type_get_kind(p2) }, KLISP_TYPE_KIND_SET);
    let mut p2_kk = KLISP_KEY_KIND_INVALID;
    assert_eq!(
        unsafe { klisp_type_get_key_kind(p2, &mut p2_kk, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(p2_kk, KLISP_KEY_KIND_ENUM);
    let mut p2_key = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_get_key_type(p2, &mut p2_key, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { klisp_type_get_kind(p2_key) }, KLISP_TYPE_KIND_ENUM);
    assert_eq!(
        unsafe { klisp_type_get_enum_name(p2_key, &mut name_ptr, &mut name_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(name_ptr, name_len) }, "Priority");
    assert_eq!(unsafe { klisp_type_get_kind(ret) }, KLISP_TYPE_KIND_ENUM);

    let (eptr, elen) = c_str("Email");
    let (raw_ptr, raw_len) = c_str("ops@example.com");
    let mut raw_text = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_text(raw_ptr, raw_len, &mut raw_text, &mut err) },
        KLISP_STATUS_OK
    );
    let mut email_val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_variant(eptr, elen, eptr, elen, raw_text, &mut email_val, &mut err)
        },
        KLISP_STATUS_OK
    );

    let (pptr, plen) = c_str("Priority");
    let (high_ptr, high_len) = c_str("High");
    let (low_ptr, low_len) = c_str("Low");
    let mut high_val = ptr::null_mut();
    let mut low_val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_variant(
                pptr,
                plen,
                high_ptr,
                high_len,
                ptr::null(),
                &mut high_val,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe {
            klisp_value_new_variant(
                pptr,
                plen,
                low_ptr,
                low_len,
                ptr::null(),
                &mut low_val,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );

    let map_keys: [*const klisp_value; 1] = [email_val];
    let map_vals: [*const klisp_value; 1] = [high_val];
    let mut table_val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_map(
                map_keys.as_ptr(),
                map_vals.as_ptr(),
                1,
                &mut table_val,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );
    let set_items: [*const klisp_value; 1] = [high_val];
    let mut allowed_val = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_set(set_items.as_ptr(), 1, &mut allowed_val, &mut err) },
        KLISP_STATUS_OK
    );

    let args: [*const klisp_value; 4] = [table_val, email_val, allowed_val, low_val];
    let mut out_val = ptr::null_mut();
    let mut fuel = 0;
    assert_eq!(
        unsafe {
            klisp_compiled_fn_call(
                lookup_fn,
                args.as_ptr(),
                args.len(),
                ptr::null(),
                &mut out_val,
                &mut fuel,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_value_get_tag(out_val, &mut name_ptr, &mut name_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(name_ptr, name_len) }, "High");

    let bad_args: [*const klisp_value; 4] = [table_val, raw_text, allowed_val, low_val];
    let mut bad_out = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_compiled_fn_call(
                lookup_fn,
                bad_args.as_ptr(),
                bad_args.len(),
                ptr::null(),
                &mut bad_out,
                &mut fuel,
                &mut err,
            )
        },
        KLISP_STATUS_CALL_ERROR
    );
    assert_eq!(
        unsafe { klisp_error_get_call_error(err) },
        KLISP_CALL_ERROR_ARG_TYPE
    );
    unsafe { klisp_error_free(err) };

    let mut wrong_int = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_int(1, &mut wrong_int, &mut err) },
        KLISP_STATUS_OK
    );
    let (other_ptr, other_len) = c_str("Other");
    let mut wrong_variant = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_variant(
                other_ptr,
                other_len,
                other_ptr,
                other_len,
                raw_text,
                &mut wrong_variant,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );
    let bad_variant_args: [*const klisp_value; 4] =
        [table_val, wrong_variant, allowed_val, low_val];
    assert_eq!(
        unsafe {
            klisp_compiled_fn_call(
                lookup_fn,
                bad_variant_args.as_ptr(),
                bad_variant_args.len(),
                ptr::null(),
                &mut bad_out,
                &mut fuel,
                &mut err,
            )
        },
        KLISP_STATUS_CALL_ERROR
    );
    assert_eq!(
        unsafe { klisp_error_get_call_error(err) },
        KLISP_CALL_ERROR_ARG_TYPE
    );
    unsafe { klisp_error_free(err) };

    unsafe {
        klisp_value_free(wrong_variant);
        klisp_value_free(wrong_int);
        klisp_value_free(out_val);
        klisp_value_free(allowed_val);
        klisp_value_free(table_val);
        klisp_value_free(low_val);
        klisp_value_free(high_val);
        klisp_value_free(email_val);
        klisp_value_free(raw_text);
        klisp_type_free(p2_key);
        klisp_type_free(p0_key_inner);
        klisp_type_free(p0_key);
        klisp_type_free(ret);
        klisp_type_free(p2);
        klisp_type_free(p1);
        klisp_type_free(p0);
        klisp_signature_free(sig);
        klisp_compiled_fn_free(lookup_fn);
        klisp_module_free(module);
        klisp_dialect_free(dialect);
        klisp_dialect_builder_free(builder);
    }
}
