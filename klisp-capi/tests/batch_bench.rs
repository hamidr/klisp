use std::hint::black_box;
use std::ptr;
use std::time::{Duration, Instant};

use klisp_capi::{
    KLISP_STATUS_OK, klisp_compiled_fn, klisp_compiled_fn_call, klisp_compiled_fn_call_batch,
    klisp_compiled_fn_free, klisp_declare, klisp_error, klisp_error_free, klisp_limits,
    klisp_limits_free, klisp_limits_new, klisp_limits_set_fuel, klisp_value, klisp_value_free,
    klisp_value_new_int,
};

const ROWS: usize = 10_000;
const WARMUP_ITERS: usize = 5;
const MEASURE_ITERS: usize = 25;

const ADULT: &str = "(fn ^bool [age] (>= age 18))";
const TIER: &str = r#"(fn [score]
  (cond (>= score 90) "gold"
        (>= score 50) "silver"
        :else         "bronze"))"#;

fn declare_fn(name: &str, src: &str) -> *mut klisp_compiled_fn {
    let mut func: *mut klisp_compiled_fn = ptr::null_mut();
    let mut err: *mut klisp_error = ptr::null_mut();
    let status = unsafe {
        klisp_declare(
            name.as_ptr().cast(),
            name.len(),
            src.as_ptr().cast(),
            src.len(),
            &mut func,
            &mut err,
        )
    };
    assert_eq!(status, KLISP_STATUS_OK);
    assert!(err.is_null());
    assert!(!func.is_null());
    func
}

fn median_duration(samples: &mut [Duration]) -> Duration {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn free_values(values: &mut [*mut klisp_value]) {
    for slot in values.iter_mut() {
        if !slot.is_null() {
            unsafe { klisp_value_free(*slot) };
            *slot = ptr::null_mut();
        }
    }
}

fn new_limits(fuel: u64) -> *mut klisp_limits {
    let mut limits: *mut klisp_limits = ptr::null_mut();
    let mut err: *mut klisp_error = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_limits_new(&mut limits, &mut err) },
        KLISP_STATUS_OK
    );
    assert!(err.is_null());
    assert!(!limits.is_null());
    assert_eq!(
        unsafe { klisp_limits_set_fuel(limits, fuel, &mut err) },
        KLISP_STATUS_OK
    );
    assert!(err.is_null());
    limits
}

fn new_int(v: i64) -> *mut klisp_value {
    let mut out: *mut klisp_value = ptr::null_mut();
    let mut err: *mut klisp_error = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_new_int(v, &mut out, &mut err) },
        KLISP_STATUS_OK
    );
    assert!(err.is_null());
    assert!(!out.is_null());
    out
}

fn run_case(label: &str, name: &str, src: &str, modulus: usize) -> f64 {
    let func = declare_fn(name, src);
    let limits = new_limits(1_000_000);

    let arg_handles: Vec<*mut klisp_value> =
        (0..ROWS).map(|i| new_int((i % modulus) as i64)).collect();
    let arg_ptrs: Vec<*const klisp_value> = arg_handles.iter().map(|p| p.cast_const()).collect();
    let mut out_results: Vec<*mut klisp_value> = vec![ptr::null_mut(); ROWS];

    let mut single_samples = Vec::with_capacity(MEASURE_ITERS);
    for iter in 0..(WARMUP_ITERS + MEASURE_ITERS) {
        let start = Instant::now();
        let mut total_fuel = 0u64;
        for (i, &arg) in arg_ptrs.iter().enumerate() {
            let row_args = [arg];
            let mut out: *mut klisp_value = ptr::null_mut();
            let mut fuel = 0u64;
            let mut err: *mut klisp_error = ptr::null_mut();
            let status = unsafe {
                klisp_compiled_fn_call(
                    func,
                    row_args.as_ptr(),
                    1,
                    limits,
                    &mut out,
                    &mut fuel,
                    &mut err,
                )
            };
            assert_eq!(status, KLISP_STATUS_OK);
            if !err.is_null() {
                unsafe { klisp_error_free(err) };
            }
            total_fuel += fuel;
            out_results[i] = out;
        }
        black_box(total_fuel);
        let elapsed = start.elapsed();
        free_values(&mut out_results);
        if iter >= WARMUP_ITERS {
            single_samples.push(elapsed);
        }
    }

    let mut batch_samples = Vec::with_capacity(MEASURE_ITERS);
    for iter in 0..(WARMUP_ITERS + MEASURE_ITERS) {
        let start = Instant::now();
        let mut failed_row = 0usize;
        let mut total_fuel = 0u64;
        let mut err: *mut klisp_error = ptr::null_mut();
        let status = unsafe {
            klisp_compiled_fn_call_batch(
                func,
                arg_ptrs.as_ptr(),
                ROWS,
                1,
                limits,
                out_results.as_mut_ptr(),
                &mut failed_row,
                &mut total_fuel,
                &mut err,
            )
        };
        assert_eq!(status, KLISP_STATUS_OK);
        if !err.is_null() {
            unsafe { klisp_error_free(err) };
        }
        black_box(total_fuel);
        let elapsed = start.elapsed();
        free_values(&mut out_results);
        if iter >= WARMUP_ITERS {
            batch_samples.push(elapsed);
        }
    }

    for h in arg_handles {
        unsafe { klisp_value_free(h) };
    }
    unsafe {
        klisp_limits_free(limits);
        klisp_compiled_fn_free(func);
    }

    let single_med = median_duration(&mut single_samples);
    let batch_med = median_duration(&mut batch_samples);
    let single_ns = single_med.as_nanos() as f64 / ROWS as f64;
    let batch_ns = batch_med.as_nanos() as f64 / ROWS as f64;
    let reduction_pct = (1.0 - batch_ns / single_ns) * 100.0;
    println!(
        "capi_batch_10k/{label}: single={single_ns:.1} ns/row ({single_med:?}), batch={batch_ns:.1} ns/row ({batch_med:?}), reduction={reduction_pct:.1}%"
    );
    reduction_pct
}

#[test]
#[ignore]
fn capi_batch_10k_benchmark() {
    let adult_red = run_case("adult", "adult", ADULT, 100);
    let tier_red = run_case("tier", "tier", TIER, 120);
    assert!(
        adult_red >= 30.0,
        "adult C-ABI batch reduction {adult_red:.1}% is below 30.0%"
    );
    assert!(
        tier_red >= 20.0,
        "tier C-ABI batch reduction {tier_red:.1}% is below 20.0%"
    );
}
