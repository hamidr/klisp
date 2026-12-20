use std::ffi::{c_char, c_void};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use crate::artifact::{
    klisp_compiled_fn_from_artifact_text, klisp_compiled_fn_from_artifact_text_with_dialect,
    klisp_compiled_fn_from_artifact_text_with_dialect_and_limits,
    klisp_compiled_fn_to_artifact_text,
};
use crate::call::klisp_compiled_fn_call;
use crate::compiled_fn::{
    klisp_compiled_fn, klisp_compiled_fn_clone, klisp_compiled_fn_free,
    klisp_compiled_fn_get_signature,
};
use crate::declare::klisp_declare_with;
use crate::dialect::{
    klisp_dialect, klisp_dialect_build, klisp_dialect_builder, klisp_dialect_builder_free,
    klisp_dialect_builder_new, klisp_dialect_free,
};
use crate::dialect_set::klisp_dialect_builder_add_opaque_type;
use crate::error::{
    KLISP_CALL_ERROR_BODY, KLISP_CALL_ERROR_CANCELLED, KLISP_CALL_ERROR_FUEL,
    KLISP_CALL_ERROR_MEMORY, klisp_error, klisp_error_free, klisp_error_get_call_error,
    klisp_error_get_message,
};
use crate::limits::{
    klisp_limits, klisp_limits_free, klisp_limits_new, klisp_limits_set_budget,
    klisp_limits_set_cancel, klisp_limits_set_fuel,
};
use crate::pure_fn::{
    klisp_dialect_builder_add_pure_fn, klisp_pure_call_ctx, klisp_pure_call_ctx_charge_fuel,
    klisp_pure_call_ctx_charge_memory, klisp_pure_call_ctx_fuel_remaining,
    klisp_pure_call_ctx_is_cancelled, klisp_pure_call_ctx_set_error, klisp_pure_call_ctx_set_value,
};
use crate::signature::{klisp_signature_free, klisp_signature_get_io};
use crate::status::{
    KLISP_STATUS_ARTIFACT_ERROR, KLISP_STATUS_CALL_ERROR, KLISP_STATUS_INVALID_ARGUMENT,
    KLISP_STATUS_OK,
};
use crate::string::{klisp_string, klisp_string_free, klisp_string_get_text};
use crate::types::{klisp_type, klisp_type_free};
use crate::types_new::{klisp_type_new_int, klisp_type_new_opaque};
use crate::value::{klisp_value, klisp_value_clone, klisp_value_free};
use crate::value_get::{klisp_value_get_int, klisp_value_get_opaque};
use crate::value_new::{klisp_value_new_int, klisp_value_new_opaque};

struct DropCounter {
    drops: Arc<AtomicUsize>,
    factor: i64,
}

unsafe extern "C" fn free_drop_counter(user_data: *mut c_void) {
    if !user_data.is_null() {
        let boxed = unsafe { Box::from_raw(user_data.cast::<DropCounter>()) };
        boxed.drops.fetch_add(1, Ordering::SeqCst);
    }
}

unsafe extern "C" fn scale_cb(
    user_data: *mut c_void,
    args: *const *const klisp_value,
    args_len: usize,
    ctx: *mut klisp_pure_call_ctx,
) {
    assert_eq!(args_len, 1);
    let data = unsafe { &*user_data.cast::<DropCounter>() };
    let arg = unsafe { *args };
    let cloned = unsafe { klisp_value_clone(arg) };
    let mut n = 0i64;
    assert_eq!(
        unsafe { klisp_value_get_int(cloned, &mut n, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    unsafe { klisp_value_free(cloned) };

    let mut rem = 0u64;
    assert_eq!(
        unsafe { klisp_pure_call_ctx_fuel_remaining(ctx, &mut rem, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(rem > 0);
    let mut ok = false;
    assert_eq!(
        unsafe { klisp_pure_call_ctx_charge_fuel(ctx, 2, &mut ok, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(ok);

    let mut out_val = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_int(n * data.factor, &mut out_val, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_pure_call_ctx_set_value(ctx, out_val, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    unsafe { klisp_value_free(out_val) };
}

unsafe extern "C" fn err_cb(
    _user_data: *mut c_void,
    _args: *const *const klisp_value,
    _args_len: usize,
    ctx: *mut klisp_pure_call_ctx,
) {
    let msg = b"pg_try trapped error";
    assert_eq!(
        unsafe {
            klisp_pure_call_ctx_set_error(ctx, msg.as_ptr().cast(), msg.len(), ptr::null_mut())
        },
        KLISP_STATUS_OK
    );
}

unsafe extern "C" fn noop_cb(
    _user_data: *mut c_void,
    _args: *const *const klisp_value,
    _args_len: usize,
    _ctx: *mut klisp_pure_call_ctx,
) {
}

unsafe extern "C" fn fuel_hungry_cb(
    _user_data: *mut c_void,
    _args: *const *const klisp_value,
    _args_len: usize,
    ctx: *mut klisp_pure_call_ctx,
) {
    let mut ok = true;
    assert_eq!(
        unsafe { klisp_pure_call_ctx_charge_fuel(ctx, 10_000, &mut ok, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(!ok);
}

unsafe extern "C" fn mem_hungry_cb(
    _user_data: *mut c_void,
    _args: *const *const klisp_value,
    _args_len: usize,
    ctx: *mut klisp_pure_call_ctx,
) {
    let mut ok = false;
    assert_eq!(
        unsafe { klisp_pure_call_ctx_charge_memory(ctx, 64, &mut ok, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(ok);
    assert_eq!(
        unsafe { klisp_pure_call_ctx_charge_memory(ctx, 1024, &mut ok, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(!ok);
}

unsafe extern "C" fn cancel_check_cb(
    user_data: *mut c_void,
    _args: *const *const klisp_value,
    _args_len: usize,
    ctx: *mut klisp_pure_call_ctx,
) {
    let flag = unsafe { &*user_data.cast::<AtomicBool>() };
    flag.store(true, Ordering::SeqCst);
    let mut cancelled = false;
    assert_eq!(
        unsafe { klisp_pure_call_ctx_is_cancelled(ctx, &mut cancelled, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(cancelled);
    let mut out_val = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_int(1, &mut out_val, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_pure_call_ctx_set_value(ctx, out_val, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    unsafe { klisp_value_free(out_val) };
}

unsafe extern "C" fn opaque_echo_cb(
    _user_data: *mut c_void,
    args: *const *const klisp_value,
    args_len: usize,
    ctx: *mut klisp_pure_call_ctx,
) {
    assert_eq!(args_len, 1);
    let mut tag_ptr = ptr::null();
    let mut tag_len = 0;
    let mut bytes_ptr = ptr::null();
    let mut bytes_len = 0;
    assert_eq!(
        unsafe {
            klisp_value_get_opaque(
                *args,
                &mut tag_ptr,
                &mut tag_len,
                &mut bytes_ptr,
                &mut bytes_len,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_opaque(
                tag_ptr,
                tag_len,
                bytes_ptr,
                bytes_len,
                &mut out,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_pure_call_ctx_set_value(ctx, out, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    unsafe { klisp_value_free(out) };
}

fn new_builder() -> *mut klisp_dialect_builder {
    let mut b = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_dialect_builder_new(&mut b, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    b
}

fn build_dialect(b: *const klisp_dialect_builder) -> *mut klisp_dialect {
    let mut d = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_dialect_build(b, &mut d, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    d
}

fn int_type() -> *mut klisp_type {
    let mut t = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_int(&mut t, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    t
}

fn declare_fn(dialect: *const klisp_dialect, name: &str, src: &str) -> *mut klisp_compiled_fn {
    let mut f = ptr::null_mut();
    let mut err = ptr::null_mut();
    let st = unsafe {
        klisp_declare_with(
            dialect,
            name.as_ptr().cast(),
            name.len(),
            src.as_ptr().cast(),
            src.len(),
            &mut f,
            &mut err,
        )
    };
    assert_eq!(st, KLISP_STATUS_OK, "declare failed");
    assert!(err.is_null());
    f
}

fn read_string(s: *const klisp_string) -> String {
    let mut p = ptr::null();
    let mut l = 0;
    assert_eq!(
        unsafe { klisp_string_get_text(s, &mut p, &mut l) },
        KLISP_STATUS_OK
    );
    let bytes = unsafe { std::slice::from_raw_parts(p.cast::<u8>(), l) };
    std::str::from_utf8(bytes).unwrap().to_string()
}

fn read_error_message(e: *const klisp_error) -> String {
    let mut p = ptr::null();
    let mut l = 0;
    assert_eq!(
        unsafe { klisp_error_get_message(e, &mut p, &mut l) },
        KLISP_STATUS_OK
    );
    let bytes = unsafe { std::slice::from_raw_parts(p.cast::<u8>(), l) };
    std::str::from_utf8(bytes).unwrap().to_string()
}

#[test]
fn given_pure_host_fn_when_registered_called_and_dropped_then_no_io_and_user_data_drops_last() {
    let drops = Arc::new(AtomicUsize::new(0));
    let data = Box::into_raw(Box::new(DropCounter {
        drops: drops.clone(),
        factor: 7,
    }));

    let builder = new_builder();
    let ity = int_type();
    let params = [ity.cast_const()];
    let name = b"host/scale";
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_pure_fn(
                builder,
                name.as_ptr().cast(),
                name.len(),
                params.as_ptr(),
                params.len(),
                ity,
                Some(scale_cb),
                data.cast(),
                Some(free_drop_counter),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );

    let dialect = build_dialect(builder);
    let compiled = declare_fn(dialect, "f", "(fn [^int x] (host/scale x))");

    let mut sig = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_compiled_fn_get_signature(compiled, &mut sig, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    let mut has_io = true;
    assert_eq!(
        unsafe { klisp_signature_get_io(sig, &mut has_io, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(!has_io);
    unsafe { klisp_signature_free(sig) };

    unsafe {
        klisp_dialect_builder_free(builder);
        klisp_dialect_free(dialect);
        klisp_type_free(ity);
    }
    assert_eq!(drops.load(Ordering::SeqCst), 0);

    let mut arg = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_int(6, &mut arg, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    let args = [arg.cast_const()];
    let mut res = ptr::null_mut();
    let mut fuel_used = 0u64;
    assert_eq!(
        unsafe {
            klisp_compiled_fn_call(
                compiled,
                args.as_ptr(),
                args.len(),
                ptr::null(),
                &mut res,
                &mut fuel_used,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    let mut out_int = 0i64;
    assert_eq!(
        unsafe { klisp_value_get_int(res, &mut out_int, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert_eq!(out_int, 42);
    assert!(fuel_used >= 2);
    unsafe {
        klisp_value_free(arg);
        klisp_value_free(res);
    }

    let handles: Vec<_> = (0..4)
        .map(|i| {
            let fn_ptr = unsafe { klisp_compiled_fn_clone(compiled) } as usize;
            thread::spawn(move || {
                let f = fn_ptr as *mut klisp_compiled_fn;
                let mut a = ptr::null_mut();
                assert_eq!(
                    unsafe { klisp_value_new_int(i, &mut a, ptr::null_mut()) },
                    KLISP_STATUS_OK
                );
                let arr = [a.cast_const()];
                let mut r = ptr::null_mut();
                assert_eq!(
                    unsafe {
                        klisp_compiled_fn_call(
                            f,
                            arr.as_ptr(),
                            1,
                            ptr::null(),
                            &mut r,
                            ptr::null_mut(),
                            ptr::null_mut(),
                        )
                    },
                    KLISP_STATUS_OK
                );
                let mut v = 0i64;
                assert_eq!(
                    unsafe { klisp_value_get_int(r, &mut v, ptr::null_mut()) },
                    KLISP_STATUS_OK
                );
                unsafe {
                    klisp_value_free(a);
                    klisp_value_free(r);
                    klisp_compiled_fn_free(f);
                }
                v
            })
        })
        .collect();
    for (i, h) in handles.into_iter().enumerate() {
        assert_eq!(h.join().unwrap(), (i as i64) * 7);
    }

    assert_eq!(drops.load(Ordering::SeqCst), 0);
    unsafe { klisp_compiled_fn_free(compiled) };
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
fn given_invalid_add_pure_fn_args_then_refused_without_calling_free_user_data() {
    let drops = Arc::new(AtomicUsize::new(0));
    let data = Box::into_raw(Box::new(DropCounter {
        drops: drops.clone(),
        factor: 1,
    }));
    let builder = new_builder();
    let ity = int_type();

    let st = unsafe {
        klisp_dialect_builder_add_pure_fn(
            builder,
            b"f".as_ptr().cast(),
            1,
            ptr::null(),
            0,
            ity,
            None,
            data.cast(),
            Some(free_drop_counter),
            ptr::null_mut(),
        )
    };
    assert_eq!(st, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!(drops.load(Ordering::SeqCst), 0);

    let st2 = unsafe {
        klisp_dialect_builder_add_pure_fn(
            builder,
            b"".as_ptr().cast(),
            0,
            ptr::null(),
            0,
            ity,
            Some(noop_cb),
            data.cast(),
            Some(free_drop_counter),
            ptr::null_mut(),
        )
    };
    assert_eq!(st2, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!(drops.load(Ordering::SeqCst), 0);

    unsafe {
        free_drop_counter(data.cast());
        klisp_type_free(ity);
        klisp_dialect_builder_free(builder);
    }
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

struct TrackingBudget {
    live: AtomicUsize,
    cap: usize,
}

unsafe extern "C" fn budget_charge(user_data: *mut c_void, bytes: usize) -> bool {
    let b = unsafe { &*user_data.cast::<TrackingBudget>() };
    let prev = b.live.fetch_add(bytes, Ordering::SeqCst);
    if prev + bytes > b.cap {
        b.live.fetch_sub(bytes, Ordering::SeqCst);
        false
    } else {
        true
    }
}

unsafe extern "C" fn budget_release(user_data: *mut c_void, bytes: usize) {
    let b = unsafe { &*user_data.cast::<TrackingBudget>() };
    b.live.fetch_sub(bytes, Ordering::SeqCst);
}

unsafe extern "C" fn poll_cancel(user_data: *mut c_void) -> bool {
    unsafe { (&*user_data.cast::<AtomicBool>()).load(Ordering::SeqCst) }
}

#[test]
fn given_pure_fn_error_fuel_memory_cancel_and_missing_outcome_then_each_maps_to_expected_call_error()
 {
    let builder = new_builder();
    let ity = int_type();
    let cancel_flag = AtomicBool::new(false);

    for (name, cb, ud) in [
        (
            "host/err",
            err_cb as unsafe extern "C" fn(_, _, _, _),
            ptr::null_mut(),
        ),
        ("host/noop", noop_cb, ptr::null_mut()),
        ("host/fuel", fuel_hungry_cb, ptr::null_mut()),
        ("host/mem", mem_hungry_cb, ptr::null_mut()),
        (
            "host/cancel",
            cancel_check_cb,
            (&cancel_flag as *const AtomicBool).cast_mut().cast(),
        ),
    ] {
        assert_eq!(
            unsafe {
                klisp_dialect_builder_add_pure_fn(
                    builder,
                    name.as_ptr().cast(),
                    name.len(),
                    ptr::null(),
                    0,
                    ity,
                    Some(cb),
                    ud,
                    None,
                    ptr::null_mut(),
                )
            },
            KLISP_STATUS_OK
        );
    }

    let dialect = build_dialect(builder);
    let f_err = declare_fn(dialect, "fe", "(fn [] (host/err))");
    let f_noop = declare_fn(dialect, "fn", "(fn [] (host/noop))");
    let f_fuel = declare_fn(dialect, "ff", "(fn [] (host/fuel))");
    let f_mem = declare_fn(dialect, "fm", "(fn [] (host/mem))");
    let f_cancel = declare_fn(dialect, "fc", "(fn [] (host/cancel))");

    let run_expect =
        |f: *const klisp_compiled_fn, limits: *const klisp_limits, expected: i32| -> String {
            let mut res = ptr::null_mut();
            let mut err = ptr::null_mut();
            let st = unsafe {
                klisp_compiled_fn_call(
                    f,
                    ptr::null(),
                    0,
                    limits,
                    &mut res,
                    ptr::null_mut(),
                    &mut err,
                )
            };
            assert_eq!(st, KLISP_STATUS_CALL_ERROR);
            assert!(res.is_null());
            assert_eq!(unsafe { klisp_error_get_call_error(err) }, expected);
            let msg = read_error_message(err);
            unsafe { klisp_error_free(err) };
            msg
        };

    let msg = run_expect(f_err, ptr::null(), KLISP_CALL_ERROR_BODY);
    assert!(msg.contains("pg_try trapped error"), "{msg}");

    let msg_noop = run_expect(f_noop, ptr::null(), KLISP_CALL_ERROR_BODY);
    assert!(
        msg_noop.contains("neither a value nor an error"),
        "{msg_noop}"
    );

    let mut fuel_lim = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_limits_new(&mut fuel_lim, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { klisp_limits_set_fuel(fuel_lim, 100, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    run_expect(f_fuel, fuel_lim, KLISP_CALL_ERROR_FUEL);
    unsafe { klisp_limits_free(fuel_lim) };

    let budget = TrackingBudget {
        live: AtomicUsize::new(0),
        cap: 256,
    };
    let mut mem_lim = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_limits_new(&mut mem_lim, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe {
            klisp_limits_set_budget(
                mem_lim,
                Some(budget_charge),
                Some(budget_release),
                (&budget as *const TrackingBudget).cast_mut().cast(),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    run_expect(f_mem, mem_lim, KLISP_CALL_ERROR_MEMORY);
    assert_eq!(budget.live.load(Ordering::SeqCst), 0);
    unsafe { klisp_limits_free(mem_lim) };

    let mut cancel_lim = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_limits_new(&mut cancel_lim, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe {
            klisp_limits_set_cancel(
                cancel_lim,
                Some(poll_cancel),
                (&cancel_flag as *const AtomicBool).cast_mut().cast(),
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    run_expect(f_cancel, cancel_lim, KLISP_CALL_ERROR_CANCELLED);
    unsafe { klisp_limits_free(cancel_lim) };

    unsafe {
        klisp_compiled_fn_free(f_err);
        klisp_compiled_fn_free(f_noop);
        klisp_compiled_fn_free(f_fuel);
        klisp_compiled_fn_free(f_mem);
        klisp_compiled_fn_free(f_cancel);
        klisp_dialect_free(dialect);
        klisp_dialect_builder_free(builder);
        klisp_type_free(ity);
    }
}

#[test]
fn given_pure_fn_and_opaque_artifact_when_reloaded_with_dialect_then_succeeds_and_bad_dialect_fails()
 {
    let builder = new_builder();
    let tag = b"pg/uuid";
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_opaque_type(
                builder,
                tag.as_ptr().cast(),
                tag.len(),
                true,
                false,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    let mut oty = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_type_new_opaque(tag.as_ptr().cast(), tag.len(), &mut oty, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    let params = [oty.cast_const()];
    let name = b"uuid/echo";
    assert_eq!(
        unsafe {
            klisp_dialect_builder_add_pure_fn(
                builder,
                name.as_ptr().cast(),
                name.len(),
                params.as_ptr(),
                1,
                oty,
                Some(opaque_echo_cb),
                ptr::null_mut(),
                None,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );

    let dialect = build_dialect(builder);
    let compiled = declare_fn(dialect, "echo", "(fn [^pg/uuid u] (uuid/echo u))");

    let mut text_handle = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_compiled_fn_to_artifact_text(compiled, &mut text_handle, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    let text = read_string(text_handle);
    unsafe { klisp_string_free(text_handle) };

    let mut bad_fn = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_compiled_fn_from_artifact_text(
                text.as_ptr().cast(),
                text.len(),
                &mut bad_fn,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_ARTIFACT_ERROR
    );
    assert!(bad_fn.is_null());

    let empty_builder = new_builder();
    let empty_dialect = build_dialect(empty_builder);
    assert_eq!(
        unsafe {
            klisp_compiled_fn_from_artifact_text_with_dialect(
                empty_dialect,
                text.as_ptr().cast(),
                text.len(),
                &mut bad_fn,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_ARTIFACT_ERROR
    );
    assert!(bad_fn.is_null());

    assert_eq!(
        unsafe {
            klisp_compiled_fn_from_artifact_text_with_dialect_and_limits(
                dialect,
                text.as_ptr().cast(),
                text.len(),
                8,
                &mut bad_fn,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_ARTIFACT_ERROR
    );
    assert!(bad_fn.is_null());

    assert_eq!(
        unsafe {
            klisp_compiled_fn_from_artifact_text_with_dialect(
                ptr::null(),
                text.as_ptr().cast(),
                text.len(),
                &mut bad_fn,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_INVALID_ARGUMENT
    );

    let mut reloaded = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_compiled_fn_from_artifact_text_with_dialect(
                dialect,
                text.as_ptr().cast(),
                text.len(),
                &mut reloaded,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );

    let payload = [1u8, 2, 3, 4];
    let mut arg = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_value_new_opaque(
                tag.as_ptr().cast(),
                tag.len(),
                payload.as_ptr(),
                payload.len(),
                &mut arg,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    let args = [arg.cast_const()];
    let mut res = ptr::null_mut();
    assert_eq!(
        unsafe {
            klisp_compiled_fn_call(
                reloaded,
                args.as_ptr(),
                1,
                ptr::null(),
                &mut res,
                ptr::null_mut(),
                ptr::null_mut(),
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
                res,
                &mut out_tag,
                &mut out_tag_len,
                &mut out_bytes,
                &mut out_bytes_len,
                ptr::null_mut(),
            )
        },
        KLISP_STATUS_OK
    );
    assert_eq!(
        unsafe { std::slice::from_raw_parts(out_bytes, out_bytes_len) },
        &payload
    );

    unsafe {
        klisp_value_free(arg);
        klisp_value_free(res);
        klisp_compiled_fn_free(reloaded);
        klisp_compiled_fn_free(compiled);
        klisp_dialect_free(empty_dialect);
        klisp_dialect_builder_free(empty_builder);
        klisp_dialect_free(dialect);
        klisp_dialect_builder_free(builder);
        klisp_type_free(oty);
    }
}

#[test]
fn given_null_ctx_or_outputs_then_pure_call_ctx_functions_return_invalid_argument() {
    let mut ok = true;
    let mut fuel = 9u64;
    let mut cancelled = true;
    let statuses = unsafe {
        [
            klisp_pure_call_ctx_set_value(ptr::null_mut(), ptr::null(), ptr::null_mut()),
            klisp_pure_call_ctx_set_error(
                ptr::null_mut(),
                b"x".as_ptr().cast::<c_char>(),
                1,
                ptr::null_mut(),
            ),
            klisp_pure_call_ctx_charge_fuel(ptr::null_mut(), 1, &mut ok, ptr::null_mut()),
            klisp_pure_call_ctx_fuel_remaining(ptr::null(), &mut fuel, ptr::null_mut()),
            klisp_pure_call_ctx_charge_memory(ptr::null_mut(), 1, &mut ok, ptr::null_mut()),
            klisp_pure_call_ctx_is_cancelled(ptr::null(), &mut cancelled, ptr::null_mut()),
        ]
    };
    assert!(statuses.iter().all(|&s| s == KLISP_STATUS_INVALID_ARGUMENT));
    assert!(!ok);
    assert_eq!(fuel, 0);
    assert!(!cancelled);
}
