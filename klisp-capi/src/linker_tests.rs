use std::collections::BTreeMap;
use std::ffi::{c_char, c_void};
use std::ptr;
use std::slice;

use super::*;
use crate::artifact::{
    klisp_compiled_fn_from_artifact_text_with_dialect, klisp_compiled_fn_try_to_artifact_text,
};
use crate::call::klisp_compiled_fn_call;
use crate::compiled_fn::tests::{Compiled, Failure, borrowed, produced, signature_to_text, text};
use crate::compiled_fn::{
    klisp_compiled_fn_extern_count, klisp_compiled_fn_extern_name,
    klisp_compiled_fn_extern_signature, klisp_compiled_fn_get_signature,
    klisp_compiled_fn_is_linked,
};
use crate::declare::tests::declared_with;
use crate::dialect::tests::Builder;
use crate::signature::klisp_signature_free;
use crate::status::{
    KLISP_STATUS_ARTIFACT_ERROR, KLISP_STATUS_DIAGNOSTIC, KLISP_STATUS_INVALID_ARGUMENT,
    KLISP_STATUS_LINK_ERROR, KLISP_STATUS_OK,
};
use crate::string::{klisp_string_free, klisp_string_get_text};
use crate::value::klisp_value_free;
use crate::value_get::klisp_value_get_int;
use crate::value_new::klisp_value_new_int;

unsafe extern "C" fn sig_map_resolver(
    user_data: *mut c_void,
    name: *const c_char,
    name_len: usize,
    result: *mut klisp_extern_sig_result,
) {
    let map = unsafe { &*(user_data as *const BTreeMap<String, *mut klisp_signature>) };
    let sym = unsafe {
        std::str::from_utf8_unchecked(slice::from_raw_parts(name.cast::<u8>(), name_len))
    };
    if let Some(&sig) = map.get(sym) {
        let mut err = ptr::null_mut();
        let status = unsafe { klisp_extern_sig_result_set_signature(result, sig, &mut err) };
        assert_eq!(status, KLISP_STATUS_OK);
        assert!(err.is_null());
    }
}

unsafe extern "C" fn sig_error_resolver(
    _user_data: *mut c_void,
    _name: *const c_char,
    _name_len: usize,
    result: *mut klisp_extern_sig_result,
) {
    let msg = b"catalog unavailable";
    let mut err = ptr::null_mut();
    let status = unsafe {
        klisp_extern_sig_result_set_error(result, msg.as_ptr().cast(), msg.len(), &mut err)
    };
    assert_eq!(status, KLISP_STATUS_OK);
    assert!(err.is_null());
}

unsafe extern "C" fn fn_map_resolver(
    user_data: *mut c_void,
    name: *const c_char,
    name_len: usize,
    result: *mut klisp_link_result,
) {
    let map = unsafe { &*(user_data as *const BTreeMap<String, *mut klisp_compiled_fn>) };
    let sym = unsafe {
        std::str::from_utf8_unchecked(slice::from_raw_parts(name.cast::<u8>(), name_len))
    };
    if let Some(&func) = map.get(sym) {
        let mut err = ptr::null_mut();
        let status = unsafe { klisp_link_result_set_fn(result, func, &mut err) };
        assert_eq!(status, KLISP_STATUS_OK);
        assert!(err.is_null());
    }
}

unsafe extern "C" fn fn_error_resolver(
    _user_data: *mut c_void,
    _name: *const c_char,
    _name_len: usize,
    result: *mut klisp_link_result,
) {
    let msg = b"snapshot read failed";
    let mut err = ptr::null_mut();
    let status =
        unsafe { klisp_link_result_set_error(result, msg.as_ptr().cast(), msg.len(), &mut err) };
    assert_eq!(status, KLISP_STATUS_OK);
    assert!(err.is_null());
}

fn call_int(func: &Compiled, arg: i64) -> i64 {
    let mut arg_val = ptr::null_mut();
    let mut err = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_int(arg, &mut arg_val, &mut err) },
        KLISP_STATUS_OK
    );
    let args = [arg_val.cast_const()];
    let mut out = ptr::null_mut();
    let mut fuel = 0;
    let status = unsafe {
        klisp_compiled_fn_call(
            func.0,
            args.as_ptr(),
            1,
            ptr::null(),
            &mut out,
            &mut fuel,
            &mut err,
        )
    };
    unsafe { klisp_value_free(arg_val) };
    assert_eq!(status, KLISP_STATUS_OK);
    assert!(err.is_null());
    let mut n = 0;
    assert_eq!(
        unsafe { klisp_value_get_int(out, &mut n, &mut err) },
        KLISP_STATUS_OK
    );
    unsafe { klisp_value_free(out) };
    n
}

fn try_artifact_text(func: &Compiled) -> Result<String, Failure> {
    let raw =
        produced(|out, err| unsafe { klisp_compiled_fn_try_to_artifact_text(func.0, out, err) })?;
    let (mut view, mut len) = (ptr::null(), 0);
    unsafe {
        klisp_string_get_text(raw, &mut view, &mut len);
        let s = text(view, len);
        klisp_string_free(raw);
        Ok(s)
    }
}

#[test]
fn given_extern_fn_when_compiled_serialized_and_linked_via_capi_then_round_trips_and_calls() {
    let dialect = Builder::new().build();
    let helper = declared_with(&dialect, "helper", b"(fn ^int [^int x] (* x 2))").unwrap();
    assert!(unsafe { klisp_compiled_fn_is_linked(helper.0) });

    let helper_sig =
        produced(|out, err| unsafe { klisp_compiled_fn_get_signature(helper.0, out, err) })
            .unwrap();
    let mut sig_map = BTreeMap::new();
    sig_map.insert("helper".to_string(), helper_sig);

    let caller_src = b"(fn ^int [^int x] (+ (helper x) 1))";
    let caller = Compiled::from(|out, err| unsafe {
        klisp_declare_with_externs(
            dialect.0,
            c"caller".as_ptr(),
            6,
            caller_src.as_ptr().cast(),
            caller_src.len(),
            Some(sig_map_resolver),
            (&sig_map as *const BTreeMap<String, *mut klisp_signature>)
                .cast_mut()
                .cast(),
            out,
            err,
        )
    })
    .unwrap();
    unsafe { klisp_signature_free(helper_sig) };

    assert!(!unsafe { klisp_compiled_fn_is_linked(caller.0) });
    let mut ext_count = 99;
    let mut err = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_compiled_fn_extern_count(caller.0, &mut ext_count, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(ext_count, 1);
    let ext_name =
        borrowed(|v, l, e| unsafe { klisp_compiled_fn_extern_name(caller.0, 0, v, l, e) });
    assert_eq!(ext_name, "helper");
    let ext_sig =
        produced(|out, e| unsafe { klisp_compiled_fn_extern_signature(caller.0, 0, out, e) })
            .unwrap();
    assert_eq!(signature_to_text(ext_sig), "(int) -> int");
    unsafe { klisp_signature_free(ext_sig) };

    let artifact = try_artifact_text(&caller).unwrap();
    assert!(artifact.contains(":version 7"));
    assert!(artifact.contains(":externs"));

    let restored = Compiled::from(|out, e| unsafe {
        klisp_compiled_fn_from_artifact_text_with_dialect(
            dialect.0,
            artifact.as_ptr().cast(),
            artifact.len(),
            out,
            e,
        )
    })
    .unwrap();
    assert!(!unsafe { klisp_compiled_fn_is_linked(restored.0) });

    let mut fn_map = BTreeMap::new();
    fn_map.insert("helper".to_string(), helper.0);

    let linked_single = Compiled::from(|out, e| unsafe {
        klisp_compiled_fn_link(
            restored.0,
            Some(fn_map_resolver),
            (&fn_map as *const BTreeMap<String, *mut klisp_compiled_fn>)
                .cast_mut()
                .cast(),
            out,
            e,
        )
    })
    .unwrap();
    assert!(unsafe { klisp_compiled_fn_is_linked(linked_single.0) });
    assert_eq!(call_int(&linked_single, 20), 41);

    let artifact_err = try_artifact_text(&linked_single).unwrap_err();
    assert_eq!(artifact_err.status, KLISP_STATUS_ARTIFACT_ERROR);

    let linker = produced(|out, e| unsafe { klisp_linker_new(out, e) }).unwrap();
    let mut err = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_linker_add(linker, c"caller".as_ptr(), 6, restored.0, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_linker_add(linker, c"helper".as_ptr(), 6, helper.0, &mut err) },
        KLISP_STATUS_OK
    );

    let dup_status =
        unsafe { klisp_linker_add(linker, c"caller".as_ptr(), 6, restored.0, &mut err) };
    let dup_failure = Failure::read(dup_status, err);
    assert_eq!(dup_failure.status, KLISP_STATUS_LINK_ERROR);

    let bundle = produced(|out, e| unsafe {
        klisp_linker_link(
            linker,
            Some(fn_map_resolver),
            (&fn_map as *const BTreeMap<String, *mut klisp_compiled_fn>)
                .cast_mut()
                .cast(),
            out,
            e,
        )
    })
    .unwrap();
    unsafe { klisp_linker_free(linker) };

    let mut bundle_len = 0;
    let mut err = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_linked_bundle_len(bundle, &mut bundle_len, &mut err) },
        KLISP_STATUS_OK
    );
    assert_eq!(bundle_len, 2);

    let bundled_caller = Compiled::from(|out, e| unsafe {
        klisp_linked_bundle_get(bundle, c"caller".as_ptr(), 6, out, e)
    })
    .unwrap();
    let bundled_helper = Compiled::from(|out, e| unsafe {
        klisp_linked_bundle_get(bundle, c"helper".as_ptr(), 6, out, e)
    })
    .unwrap();
    let missing_entry = Compiled::from(|out, e| unsafe {
        klisp_linked_bundle_get(bundle, c"nope".as_ptr(), 4, out, e)
    })
    .err()
    .unwrap();
    assert_eq!(missing_entry.status, KLISP_STATUS_INVALID_ARGUMENT);

    unsafe { klisp_linked_bundle_free(bundle) };

    assert_eq!(call_int(&bundled_caller, 10), 21);
    assert_eq!(call_int(&bundled_helper, 10), 20);
}

#[test]
fn given_bad_link_inputs_when_linking_then_link_error_status_is_returned() {
    let dialect = Builder::new().build();
    let helper_int = declared_with(&dialect, "helper", b"(fn ^int [^int x] (* x 2))").unwrap();
    let helper_text =
        declared_with(&dialect, "helper", b"(fn ^text [^text s] (str s \"!\"))").unwrap();
    let sig_int =
        produced(|out, e| unsafe { klisp_compiled_fn_get_signature(helper_int.0, out, e) })
            .unwrap();

    let mut sig_map = BTreeMap::new();
    sig_map.insert("helper".to_string(), sig_int);

    let caller_src = b"(fn ^int [^int x] (helper x))";
    let caller = Compiled::from(|out, e| unsafe {
        klisp_declare_with_externs(
            dialect.0,
            c"caller".as_ptr(),
            6,
            caller_src.as_ptr().cast(),
            caller_src.len(),
            Some(sig_map_resolver),
            (&sig_map as *const BTreeMap<String, *mut klisp_signature>)
                .cast_mut()
                .cast(),
            out,
            e,
        )
    })
    .unwrap();

    let empty_map: BTreeMap<String, *mut klisp_compiled_fn> = BTreeMap::new();
    let missing = Compiled::from(|out, e| unsafe {
        klisp_compiled_fn_link(
            caller.0,
            Some(fn_map_resolver),
            (&empty_map as *const BTreeMap<String, *mut klisp_compiled_fn>)
                .cast_mut()
                .cast(),
            out,
            e,
        )
    })
    .err()
    .unwrap();
    assert_eq!(missing.status, KLISP_STATUS_LINK_ERROR);
    assert!(missing.message.contains("missing extern"));

    let mut mismatch_map = BTreeMap::new();
    mismatch_map.insert("helper".to_string(), helper_text.0);
    let mismatch = Compiled::from(|out, e| unsafe {
        klisp_compiled_fn_link(
            caller.0,
            Some(fn_map_resolver),
            (&mismatch_map as *const BTreeMap<String, *mut klisp_compiled_fn>)
                .cast_mut()
                .cast(),
            out,
            e,
        )
    })
    .err()
    .unwrap();
    assert_eq!(mismatch.status, KLISP_STATUS_LINK_ERROR);
    assert!(mismatch.message.contains("signature mismatch"));

    let resolver_err = Compiled::from(|out, e| unsafe {
        klisp_compiled_fn_link(caller.0, Some(fn_error_resolver), ptr::null_mut(), out, e)
    })
    .err()
    .unwrap();
    assert_eq!(resolver_err.status, KLISP_STATUS_LINK_ERROR);
    assert!(resolver_err.message.contains("snapshot read failed"));

    let mut cycle_sigs = BTreeMap::new();
    cycle_sigs.insert("a".to_string(), sig_int);
    cycle_sigs.insert("b".to_string(), sig_int);
    let a_src = b"(fn ^int [^int x] (b x))";
    let a_fn = Compiled::from(|out, e| unsafe {
        klisp_declare_with_externs(
            dialect.0,
            c"a".as_ptr(),
            1,
            a_src.as_ptr().cast(),
            a_src.len(),
            Some(sig_map_resolver),
            (&cycle_sigs as *const BTreeMap<String, *mut klisp_signature>)
                .cast_mut()
                .cast(),
            out,
            e,
        )
    })
    .unwrap();
    let b_src = b"(fn ^int [^int x] (a x))";
    let b_fn = Compiled::from(|out, e| unsafe {
        klisp_declare_with_externs(
            dialect.0,
            c"b".as_ptr(),
            1,
            b_src.as_ptr().cast(),
            b_src.len(),
            Some(sig_map_resolver),
            (&cycle_sigs as *const BTreeMap<String, *mut klisp_signature>)
                .cast_mut()
                .cast(),
            out,
            e,
        )
    })
    .unwrap();
    let mut cycle_fns = BTreeMap::new();
    cycle_fns.insert("a".to_string(), a_fn.0);
    cycle_fns.insert("b".to_string(), b_fn.0);
    let cycle_err = Compiled::from(|out, e| unsafe {
        klisp_compiled_fn_link(
            a_fn.0,
            Some(fn_map_resolver),
            (&cycle_fns as *const BTreeMap<String, *mut klisp_compiled_fn>)
                .cast_mut()
                .cast(),
            out,
            e,
        )
    })
    .err()
    .unwrap();
    assert_eq!(cycle_err.status, KLISP_STATUS_LINK_ERROR);
    assert!(cycle_err.message.contains("cyclic"));

    let decl_err = Compiled::from(|out, e| unsafe {
        klisp_declare_with_externs(
            dialect.0,
            c"caller".as_ptr(),
            6,
            caller_src.as_ptr().cast(),
            caller_src.len(),
            Some(sig_error_resolver),
            ptr::null_mut(),
            out,
            e,
        )
    })
    .err()
    .unwrap();
    assert_eq!(decl_err.status, KLISP_STATUS_DIAGNOSTIC);
    assert!(decl_err.message.contains("catalog unavailable"));

    unsafe { klisp_signature_free(sig_int) };
}

#[test]
fn given_null_handles_when_calling_linker_apis_then_invalid_argument_is_returned() {
    assert!(!unsafe { klisp_compiled_fn_is_linked(ptr::null()) });
    unsafe { klisp_linker_free(ptr::null_mut()) };
    unsafe { klisp_linked_bundle_free(ptr::null_mut()) };

    let dialect = Builder::new().build();
    let id_src = b"(fn ^int [^int x] x)";
    let null_resolver = Compiled::from(|out, e| unsafe {
        klisp_declare_with_externs(
            dialect.0,
            c"f".as_ptr(),
            1,
            id_src.as_ptr().cast(),
            id_src.len(),
            None,
            ptr::null_mut(),
            out,
            e,
        )
    })
    .err()
    .unwrap();
    assert_eq!(null_resolver.status, KLISP_STATUS_INVALID_ARGUMENT);
}
