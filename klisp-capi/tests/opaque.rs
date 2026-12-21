use std::ffi::c_char;
use std::ptr;
use std::slice;

use klisp_capi::{
    KLISP_ABI_VERSION, KLISP_CALL_ERROR_ARG_TYPE, KLISP_KEY_KIND_INT, KLISP_KEY_KIND_INVALID,
    KLISP_KEY_KIND_OPAQUE, KLISP_STATUS_CALL_ERROR, KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK,
    KLISP_TYPE_KIND_INT, KLISP_TYPE_KIND_MAP, KLISP_TYPE_KIND_OPAQUE, KLISP_TYPE_KIND_SET,
    KLISP_VALUE_KIND_OPAQUE, klisp_abi_version, klisp_compiled_fn_call, klisp_compiled_fn_free,
    klisp_compiled_fn_get_signature, klisp_declare_with, klisp_dialect_build,
    klisp_dialect_builder_add_command, klisp_dialect_builder_add_opaque_type,
    klisp_dialect_builder_free, klisp_dialect_builder_new, klisp_dialect_free, klisp_error,
    klisp_error_free, klisp_error_get_call_error, klisp_signature_free, klisp_signature_get_param,
    klisp_signature_get_return, klisp_string_free, klisp_string_get_text, klisp_type,
    klisp_type_free, klisp_type_get_key_kind, klisp_type_get_key_opaque_name, klisp_type_get_kind,
    klisp_type_get_opaque_name, klisp_type_get_value, klisp_type_new_int, klisp_type_new_map,
    klisp_type_new_map_with_key, klisp_type_new_opaque, klisp_type_new_set,
    klisp_type_new_set_with_key, klisp_type_to_text, klisp_value, klisp_value_free,
    klisp_value_get_entry, klisp_value_get_item, klisp_value_get_kind, klisp_value_get_opaque,
    klisp_value_new_int, klisp_value_new_map, klisp_value_new_opaque, klisp_value_new_set,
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
fn given_abi_16_and_opaque_constants_then_values_match_spec() {
    assert_eq!(KLISP_ABI_VERSION, 16);
    assert_eq!(klisp_abi_version(), 16);
    assert_eq!(KLISP_TYPE_KIND_OPAQUE, 16);
    assert_eq!(KLISP_KEY_KIND_OPAQUE, 4);
    assert_eq!(KLISP_VALUE_KIND_OPAQUE, 15);
}

#[test]
fn given_opaque_type_when_created_then_kind_name_and_text_round_trip() {
    for name in ["Timestamp", "pg/timestamptz"] {
        let (ptr, len) = c_str(name);
        let mut ty = ptr::null_mut();
        let mut err = ptr::null_mut();
        let status = unsafe { klisp_type_new_opaque(ptr, len, &mut ty, &mut err) };
        assert_eq!(status, KLISP_STATUS_OK);
        assert!(err.is_null());
        assert_eq!(unsafe { klisp_type_get_kind(ty) }, KLISP_TYPE_KIND_OPAQUE);
        assert_eq!(unsafe { type_text(ty) }, name);

        let mut out_name = ptr::null();
        let mut out_len = 0;
        let status =
            unsafe { klisp_type_get_opaque_name(ty, &mut out_name, &mut out_len, &mut err) };
        assert_eq!(status, KLISP_STATUS_OK);
        assert!(err.is_null());
        assert_eq!(unsafe { read_str(out_name, out_len) }, name);

        unsafe { klisp_type_free(ty) };
    }
}

#[test]
fn given_invalid_opaque_type_args_then_invalid_argument_is_returned() {
    let mut ty = ptr::null_mut();
    let mut err: *mut klisp_error = ptr::null_mut();

    let status = unsafe { klisp_type_new_opaque(ptr::null(), 0, &mut ty, &mut err) };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    assert!(ty.is_null());
    assert!(!err.is_null());
    unsafe { klisp_error_free(err) };

    let bad_utf8: [u8; 2] = [0xff, 0xfe];
    let status = unsafe {
        klisp_type_new_opaque(
            bad_utf8.as_ptr().cast::<c_char>(),
            bad_utf8.len(),
            &mut ty,
            &mut err,
        )
    };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    assert!(ty.is_null());
    unsafe { klisp_error_free(err) };

    let (ptr, len) = c_str("Uuid");
    let status = unsafe { klisp_type_new_opaque(ptr, len, ptr::null_mut(), &mut err) };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    unsafe { klisp_error_free(err) };

    let mut int_ty = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_int(&mut int_ty, &mut err) },
        KLISP_STATUS_OK
    );
    let mut out_name = ptr::null();
    let mut out_len = 99;
    let status =
        unsafe { klisp_type_get_opaque_name(int_ty, &mut out_name, &mut out_len, &mut err) };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    assert!(out_name.is_null());
    assert_eq!(out_len, 0);
    unsafe {
        klisp_error_free(err);
        klisp_type_free(int_ty);
    }
}

#[test]
fn given_opaque_map_and_set_types_when_created_then_key_kind_and_opaque_name_round_trip() {
    let mut err = ptr::null_mut();
    let mut int_ty = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_int(&mut int_ty, &mut err) },
        KLISP_STATUS_OK
    );

    let (kptr, klen) = c_str("Uuid");
    let mut key_ty = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_opaque(kptr, klen, &mut key_ty, &mut err) },
        KLISP_STATUS_OK
    );

    let mut map_ty = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_map_with_key(key_ty, int_ty, &mut map_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { klisp_type_get_kind(map_ty) }, KLISP_TYPE_KIND_MAP);
    assert_eq!(unsafe { type_text(map_ty) }, "(map Uuid int)");

    let mut key_kind = KLISP_KEY_KIND_INVALID;
    assert_eq!(
        unsafe { klisp_type_get_key_kind(map_ty, &mut key_kind, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(key_kind, KLISP_KEY_KIND_OPAQUE);

    let mut out_name = ptr::null();
    let mut out_len = 0;
    assert_eq!(
        unsafe { klisp_type_get_key_opaque_name(map_ty, &mut out_name, &mut out_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(out_name, out_len) }, "Uuid");

    let mut val_ty = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_get_value(map_ty, &mut val_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { klisp_type_get_kind(val_ty) }, KLISP_TYPE_KIND_INT);

    let mut set_ty = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_set_with_key(key_ty, &mut set_ty, &mut err) },
        KLISP_STATUS_OK
    );
    unsafe { klisp_type_free(key_ty) };
    assert_eq!(unsafe { klisp_type_get_kind(set_ty) }, KLISP_TYPE_KIND_SET);
    assert_eq!(unsafe { type_text(set_ty) }, "(set Uuid)");

    key_kind = KLISP_KEY_KIND_INVALID;
    assert_eq!(
        unsafe { klisp_type_get_key_kind(set_ty, &mut key_kind, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(key_kind, KLISP_KEY_KIND_OPAQUE);

    out_name = ptr::null();
    out_len = 0;
    assert_eq!(
        unsafe { klisp_type_get_key_opaque_name(set_ty, &mut out_name, &mut out_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(out_name, out_len) }, "Uuid");

    let mut scalar_map = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_map(KLISP_KEY_KIND_INT, int_ty, &mut scalar_map, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe {
            klisp_type_get_key_opaque_name(scalar_map, &mut out_name, &mut out_len, &mut err)
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(out_name.is_null());
    assert_eq!(out_len, 0);
    unsafe { klisp_error_free(err) };

    let mut bad_map = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_map(KLISP_KEY_KIND_OPAQUE, int_ty, &mut bad_map, &mut err) },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(bad_map.is_null());
    unsafe { klisp_error_free(err) };

    let mut bad_set = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_set(KLISP_KEY_KIND_OPAQUE, &mut bad_set, &mut err) },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(bad_set.is_null());
    unsafe { klisp_error_free(err) };

    unsafe {
        klisp_type_free(scalar_map);
        klisp_type_free(set_ty);
        klisp_type_free(val_ty);
        klisp_type_free(map_ty);
        klisp_type_free(int_ty);
    }
}

#[test]
fn given_opaque_value_when_created_then_kind_tag_and_bytes_round_trip() {
    let mut err = ptr::null_mut();
    let (tptr, tlen) = c_str("Uuid");
    let payload: [u8; 4] = [0xde, 0xad, 0xbe, 0xef];
    let mut val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_opaque(
                tptr,
                tlen,
                payload.as_ptr(),
                payload.len(),
                &mut val,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );
    assert!(err.is_null());
    assert_eq!(
        unsafe { klisp_value_get_kind(val) },
        KLISP_VALUE_KIND_OPAQUE
    );

    let mut out_tag = ptr::null();
    let mut out_tag_len = 0;
    let mut out_bytes = ptr::null();
    let mut out_bytes_len = 0;
    assert_eq!(
        unsafe {
            klisp_value_get_opaque(
                val,
                &mut out_tag,
                &mut out_tag_len,
                &mut out_bytes,
                &mut out_bytes_len,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(out_tag, out_tag_len) }, "Uuid");
    assert_eq!(
        unsafe { slice::from_raw_parts(out_bytes, out_bytes_len) },
        &payload
    );

    let mut empty_val = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_opaque(tptr, tlen, ptr::null(), 0, &mut empty_val, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe {
            klisp_value_get_opaque(
                empty_val,
                &mut out_tag,
                &mut out_tag_len,
                &mut out_bytes,
                &mut out_bytes_len,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(out_tag, out_tag_len) }, "Uuid");
    assert_eq!(out_bytes_len, 0);

    let mut bad_val = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_opaque(tptr, tlen, ptr::null(), 4, &mut bad_val, &mut err) },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(bad_val.is_null());
    unsafe { klisp_error_free(err) };

    let mut int_val = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_int(7, &mut int_val, &mut err) },
        KLISP_STATUS_OK
    );
    out_tag_len = 9;
    out_bytes_len = 9;
    assert_eq!(
        unsafe {
            klisp_value_get_opaque(
                int_val,
                &mut out_tag,
                &mut out_tag_len,
                &mut out_bytes,
                &mut out_bytes_len,
                &mut err,
            )
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(out_tag.is_null());
    assert_eq!(out_tag_len, 0);
    assert!(out_bytes.is_null());
    assert_eq!(out_bytes_len, 0);
    unsafe { klisp_error_free(err) };

    assert_eq!(
        unsafe {
            klisp_value_get_opaque(
                val,
                ptr::null_mut(),
                &mut out_tag_len,
                &mut out_bytes,
                &mut out_bytes_len,
                &mut err,
            )
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    unsafe { klisp_error_free(err) };

    unsafe {
        klisp_value_free(int_val);
        klisp_value_free(empty_val);
        klisp_value_free(val);
    }
}

#[test]
fn given_opaque_values_in_map_and_set_then_keys_and_items_round_trip() {
    let mut err = ptr::null_mut();
    let (uptr, ulen) = c_str("Uuid");
    let (dptr, dlen) = c_str("Decimal");
    let mut k1 = ptr::null_mut();
    let mut v1 = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_opaque(uptr, ulen, [1u8, 2].as_ptr(), 2, &mut k1, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_value_new_opaque(dptr, dlen, [10u8, 20].as_ptr(), 2, &mut v1, &mut err) },
        KLISP_STATUS_OK
    );

    let keys: [*const klisp_value; 1] = [k1];
    let vals: [*const klisp_value; 1] = [v1];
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
        KLISP_VALUE_KIND_OPAQUE
    );
    assert_eq!(
        unsafe { klisp_value_get_kind(out_v) },
        KLISP_VALUE_KIND_OPAQUE
    );

    let mut set_val = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_set(keys.as_ptr(), 1, &mut set_val, &mut err) },
        KLISP_STATUS_OK
    );
    let mut out_item = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_get_item(set_val, 0, &mut out_item, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_value_get_kind(out_item) },
        KLISP_VALUE_KIND_OPAQUE
    );

    unsafe {
        klisp_value_free(out_item);
        klisp_value_free(set_val);
        klisp_value_free(out_k);
        klisp_value_free(out_v);
        klisp_value_free(map_val);
        klisp_value_free(v1);
        klisp_value_free(k1);
    }
}

#[test]
fn given_dialect_builder_add_opaque_type_when_invalid_or_duplicate_then_rejected() {
    let mut err = ptr::null_mut();
    let mut builder = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_dialect_builder_new(&mut builder, &mut err) },
        KLISP_STATUS_OK
    );

    let (uptr, ulen) = c_str("Uuid");
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_type(
                ptr::null_mut(),
                uptr,
                ulen,
                true,
                false,
                &mut err,
            )
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    unsafe { klisp_error_free(err) };

    let (iptr, ilen) = c_str("int");
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_type(builder, iptr, ilen, false, false, &mut err)
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    unsafe { klisp_error_free(err) };

    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_type(builder, uptr, ulen, true, false, &mut err)
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_type(builder, uptr, ulen, true, false, &mut err)
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    unsafe {
        klisp_error_free(err);
        klisp_dialect_builder_free(builder);
    }
}

#[test]
fn given_opaque_types_in_dialect_when_declared_inspected_and_called_via_capi_then_succeeds() {
    let mut err = ptr::null_mut();
    let mut builder = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_dialect_builder_new(&mut builder, &mut err) },
        KLISP_STATUS_OK
    );
    let (uptr, ulen) = c_str("Uuid");
    let (dptr, dlen) = c_str("Decimal");
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_type(builder, uptr, ulen, true, false, &mut err)
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_type(builder, dptr, dlen, false, true, &mut err)
        },
        KLISP_STATUS_OK
    );

    let mut uuid_ty = ptr::null_mut();
    let mut dec_ty = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_opaque(uptr, ulen, &mut uuid_ty, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_type_new_opaque(dptr, dlen, &mut dec_ty, &mut err) },
        KLISP_STATUS_OK
    );
    let cmd_params: [*const klisp_type; 1] = [uuid_ty];
    let (cptr, clen) = c_str("fetch_balance");
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_command(
                builder,
                cptr,
                clen,
                cmd_params.as_ptr(),
                1,
                dec_ty,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );

    let mut dialect = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_dialect_build(builder, &mut dialect, &mut err) },
        KLISP_STATUS_OK
    );

    let src = "(fn ^Decimal [^(map Uuid Decimal) m ^Uuid k ^Decimal fallback] \
               (match (get m k) (some d) d none fallback))";
    let (fn_ptr, fn_len) = c_str("lookup");
    let (src_ptr, src_len) = c_str(src);
    let mut compiled = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_declare_with(
                dialect,
                fn_ptr,
                fn_len,
                src_ptr,
                src_len,
                &mut compiled,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );

    let mut sig = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_compiled_fn_get_signature(compiled, &mut sig, &mut err) },
        KLISP_STATUS_OK
    );
    let mut p0 = ptr::null_mut();
    let mut p1 = ptr::null_mut();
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
        unsafe { klisp_signature_get_return(sig, &mut ret, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { klisp_type_get_kind(p0) }, KLISP_TYPE_KIND_MAP);
    let mut p0_key_kind = KLISP_KEY_KIND_INVALID;
    assert_eq!(
        unsafe { klisp_type_get_key_kind(p0, &mut p0_key_kind, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(p0_key_kind, KLISP_KEY_KIND_OPAQUE);
    let mut name_ptr = ptr::null();
    let mut name_len = 0;
    assert_eq!(
        unsafe { klisp_type_get_key_opaque_name(p0, &mut name_ptr, &mut name_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(name_ptr, name_len) }, "Uuid");
    assert_eq!(unsafe { klisp_type_get_kind(p1) }, KLISP_TYPE_KIND_OPAQUE);
    assert_eq!(
        unsafe { klisp_type_get_opaque_name(p1, &mut name_ptr, &mut name_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(name_ptr, name_len) }, "Uuid");
    assert_eq!(unsafe { klisp_type_get_kind(ret) }, KLISP_TYPE_KIND_OPAQUE);
    assert_eq!(
        unsafe { klisp_type_get_opaque_name(ret, &mut name_ptr, &mut name_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(name_ptr, name_len) }, "Decimal");

    let mut k_val = ptr::null_mut();
    let mut d_val = ptr::null_mut();
    let mut fallback_val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_opaque(uptr, ulen, [1u8, 2, 3].as_ptr(), 3, &mut k_val, &mut err)
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_value_new_opaque(dptr, dlen, [0u8, 42].as_ptr(), 2, &mut d_val, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe {
            klisp_value_new_opaque(
                dptr,
                dlen,
                [0u8, 0].as_ptr(),
                2,
                &mut fallback_val,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );
    let map_keys: [*const klisp_value; 1] = [k_val];
    let map_vals: [*const klisp_value; 1] = [d_val];
    let mut map_val = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_map(
                map_keys.as_ptr(),
                map_vals.as_ptr(),
                1,
                &mut map_val,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );

    let args: [*const klisp_value; 3] = [map_val, k_val, fallback_val];
    let mut out_val = ptr::null_mut();
    let mut fuel_used = 0;
    assert_eq!(
        unsafe {
            klisp_compiled_fn_call(
                compiled,
                args.as_ptr(),
                args.len(),
                ptr::null(),
                &mut out_val,
                &mut fuel_used,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );
    let mut out_tag = ptr::null();
    let mut out_tag_len = 0;
    let mut out_bytes = ptr::null();
    let mut out_bytes_len = 0;
    assert_eq!(
        unsafe {
            klisp_value_get_opaque(
                out_val,
                &mut out_tag,
                &mut out_tag_len,
                &mut out_bytes,
                &mut out_bytes_len,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(unsafe { read_str(out_tag, out_tag_len) }, "Decimal");
    assert_eq!(
        unsafe { slice::from_raw_parts(out_bytes, out_bytes_len) },
        &[0u8, 42]
    );

    let wrong_args: [*const klisp_value; 3] = [map_val, k_val, k_val];
    let mut bad_out = ptr::null_mut();
    let status = unsafe {
        klisp_compiled_fn_call(
            compiled,
            wrong_args.as_ptr(),
            wrong_args.len(),
            ptr::null(),
            &mut bad_out,
            &mut fuel_used,
            &mut err,
        )
    };
    assert_eq!(status, KLISP_STATUS_CALL_ERROR);
    assert_eq!(
        unsafe { klisp_error_get_call_error(err) },
        KLISP_CALL_ERROR_ARG_TYPE
    );
    unsafe { klisp_error_free(err) };

    let io_src = "(fn ^Decimal [^Uuid u] (fetch_balance u))";
    let (io_name_ptr, io_name_len) = c_str("get_bal");
    let (io_src_ptr, io_src_len) = c_str(io_src);
    let mut io_fn = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_declare_with(
                dialect,
                io_name_ptr,
                io_name_len,
                io_src_ptr,
                io_src_len,
                &mut io_fn,
                &mut err,
            )
        },
        KLISP_STATUS_OK
    );

    unsafe {
        klisp_compiled_fn_free(io_fn);
        klisp_value_free(out_val);
        klisp_value_free(map_val);
        klisp_value_free(fallback_val);
        klisp_value_free(d_val);
        klisp_value_free(k_val);
        klisp_type_free(ret);
        klisp_type_free(p1);
        klisp_type_free(p0);
        klisp_signature_free(sig);
        klisp_compiled_fn_free(compiled);
        klisp_dialect_free(dialect);
        klisp_type_free(dec_ty);
        klisp_type_free(uuid_ty);
        klisp_dialect_builder_free(builder);
    }
}
