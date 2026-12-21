use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::thread;

use klisp::{CANCEL_POLL_STEPS, CallError, DEFAULT_FUEL, Limits, Value};

use super::*;
use crate::compiled_fn::tests::{Compiled, declared};
use crate::error::{
    KLISP_CALL_ERROR_ARG_TYPE, KLISP_CALL_ERROR_ARITY, KLISP_CALL_ERROR_BODY,
    KLISP_CALL_ERROR_CANCELLED, KLISP_CALL_ERROR_FUEL, KLISP_CALL_ERROR_MEMORY, klisp_call_error,
    klisp_error_free, klisp_error_get_call_error, klisp_error_get_failed_value,
    klisp_error_get_message, klisp_error_get_position,
};
use crate::guard::guard_depth;
use crate::limits::tests::OwnedLimits;
use crate::status::{KLISP_STATUS_CALL_ERROR, KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK};
use crate::value::klisp_value_free;
use crate::value_get::klisp_value_get_int;

const ADD: &str = "(fn ^int [^int a ^int b] (+ a b))";
const SPIN: &str = "(fn ^int [^int n] (spin n))";
const SUM_DOWN: &str = "(fn ^int [^int n] (if (<= n 0) 0 (+ 1 (sum_down (- n 1)))))";
const GROW: &str = "(fn [^text s ^int n] (if (= n 0) s (grow (str s s) (- n 1))))";

struct Args(Vec<*mut klisp_value>);

impl Args {
    fn of(values: &[Value]) -> Args {
        Args(values.iter().cloned().map(klisp_value::into_raw).collect())
    }

    fn ptr(&self) -> *const *const klisp_value {
        self.0.as_ptr().cast()
    }
}

impl Drop for Args {
    fn drop(&mut self) {
        for value in &self.0 {
            unsafe { klisp_value_free(*value) };
        }
    }
}

/// A failed call as the C API reports it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CallFailure {
    pub(crate) status: klisp_status,
    pub(crate) variant: klisp_call_error,
    pub(crate) message: String,
    pub(crate) position: Option<(u32, u32)>,
    pub(crate) failed: Option<Value>,
}

impl CallFailure {
    pub(crate) fn read(status: klisp_status, error: *mut klisp_error) -> CallFailure {
        assert!(!error.is_null(), "a failed call reports an error");
        let (mut view, mut len) = (ptr::null(), 0);
        let (mut has_position, mut line, mut column) = (false, 0, 0);
        let mut failed = ptr::null_mut();
        unsafe {
            klisp_error_get_message(error, &mut view, &mut len);
            let message = crate::compiled_fn::tests::text(view, len);
            klisp_error_get_position(error, &mut has_position, &mut line, &mut column);
            let failed = (klisp_error_get_failed_value(error, &mut failed) == KLISP_STATUS_OK)
                .then(|| {
                    let value = (*failed).value().clone();
                    klisp_value_free(failed);
                    value
                });
            let variant = klisp_error_get_call_error(error);
            klisp_error_free(error);
            CallFailure {
                status,
                variant,
                message,
                position: has_position.then_some((line, column)),
                failed,
            }
        }
    }

    pub(crate) fn of(error: CallError) -> CallFailure {
        let error = Box::into_raw(Box::new(klisp_error::from(error)));
        CallFailure::read(KLISP_STATUS_CALL_ERROR, error)
    }
}

#[derive(Debug, PartialEq)]
struct Called {
    result: Result<Value, CallFailure>,
    fuel_used: u64,
}

impl Called {
    fn failure(&self) -> &CallFailure {
        self.result.as_ref().expect_err("the call fails")
    }

    fn variant(&self) -> klisp_call_error {
        self.failure().variant
    }
}

fn call_raw(
    function: *const klisp_compiled_fn,
    args: *const *const klisp_value,
    len: usize,
    limits: *const klisp_limits,
) -> Called {
    let mut out = ptr::dangling_mut();
    let mut fuel_used = u64::MAX;
    let mut error = ptr::dangling_mut();
    let status = unsafe {
        klisp_compiled_fn_call(
            function,
            args,
            len,
            limits,
            &mut out,
            &mut fuel_used,
            &mut error,
        )
    };
    let result = if status == KLISP_STATUS_OK {
        assert!(error.is_null());
        assert!(!out.is_null());
        let value = unsafe { (*out).value().clone() };
        unsafe { klisp_value_free(out) };
        Ok(value)
    } else {
        assert!(out.is_null(), "a failed call writes NULL");
        Err(CallFailure::read(status, error))
    };
    Called { result, fuel_used }
}

fn call(compiled: &Compiled, args: &[Value], limits: *const klisp_limits) -> Called {
    let args = Args::of(args);
    call_raw(compiled.0, args.ptr(), args.0.len(), limits)
}

fn rust_call(function: &klisp::CompiledFn, args: &[Value], limits: &Limits<'_>) -> Called {
    let outcome = function.call(args, limits);
    Called {
        result: outcome.result.map_err(CallFailure::of),
        fuel_used: outcome.fuel_used,
    }
}

fn function(name: &str, source: &str) -> (Compiled, klisp::CompiledFn) {
    let compiled = declared(name, source.as_bytes()).expect("source compiles");
    let rust = klisp::declare(name, source).expect("source compiles");
    (compiled, rust)
}

fn invalid(called: Called) -> String {
    assert_eq!(called.fuel_used, 0);
    let failure = called.result.expect_err("the call is refused");
    assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
    failure.message
}

#[test]
fn given_functions_of_several_signatures_when_called_then_each_result_and_fuel_equal_rusts() {
    let record = Value::record([("email".into(), Value::text("a@b.c"))].into());
    let cases = [
        (ADD, vec![Value::Int(2), Value::Int(3)]),
        (
            r#"(fn ^text [^text name] (str "hi " name))"#,
            vec![Value::text("Ada")],
        ),
        (
            "(fn [^float x ^bool b] (if b (* x 2.0) x))",
            vec![Value::Float(1.25), Value::Bool(true)],
        ),
        (
            "(fn [^(list int) xs ^(map text float) m] (tuple xs m))",
            vec![
                Value::list(vec![Value::Int(1), Value::Int(2)]),
                Value::map([(klisp::Key::Text("k".into()), Value::Float(0.5))]),
            ],
        ),
        (
            r#"(fn ^(option text) [^(open {:email text}) ev]
                 (if (= (:email ev) "") nil (some (str "mailto:" (:email ev)))))"#,
            vec![record],
        ),
        ("(fn [] 7)", vec![]),
    ];
    for (source, args) in cases {
        let (compiled, rust) = function("f", source);
        let limits = OwnedLimits::new();
        let called = call(&compiled, &args, limits.ptr());
        let expected = rust_call(&rust, &args, &Limits::unbounded(DEFAULT_FUEL));
        assert!(called.result.is_ok(), "{source}: {called:?}");
        assert!(called.fuel_used > 0, "{source}");
        assert_eq!(called, expected, "{source}");
    }
}

#[test]
fn given_too_few_arguments_when_called_then_an_arity_error_reports_no_fuel_used() {
    let (compiled, rust) = function("add", ADD);
    let called = call(&compiled, &[Value::Int(1)], ptr::null());
    assert_eq!(called.variant(), KLISP_CALL_ERROR_ARITY);
    assert_eq!(called.failure().message, "expected 2 arguments, found 1");
    assert_eq!(called.fuel_used, 0);
    assert_eq!(
        called,
        rust_call(&rust, &[Value::Int(1)], &Limits::unbounded(DEFAULT_FUEL))
    );
}

#[test]
fn given_an_argument_of_the_wrong_type_when_called_then_an_arg_type_error_names_it() {
    let (compiled, rust) = function("add", ADD);
    let args = [Value::Int(1), Value::text("two")];
    let called = call(&compiled, &args, ptr::null());
    assert_eq!(called.variant(), KLISP_CALL_ERROR_ARG_TYPE);
    assert_eq!(
        called.failure().message,
        "argument 2 should be int, found text"
    );
    assert_eq!(
        called,
        rust_call(&rust, &args, &Limits::unbounded(DEFAULT_FUEL))
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_a_function_that_fails_with_a_defdata_value_when_called_then_the_error_yields_that_value() {
    use crate::dialect::tests::Builder;
    use crate::error::KLISP_CALL_ERROR_FAILED;

    let source = r#"
        (defdata Err (NotFound text) Denied)
        (def find (fn ^int [^int x]
          (cond (= x 0) (fail (Err/NotFound "zero"))
                (= x 1) (fail Err/Denied)
                :else x)))
    "#;
    let built = Builder::new().build();
    let owned = crate::module::tests::module(&built, b"m", source.as_bytes()).unwrap();
    let find = owned.by_name(b"find").unwrap();
    let not_found = call(&find, &[Value::Int(0)], ptr::null());
    assert_eq!(not_found.variant(), KLISP_CALL_ERROR_FAILED);
    assert_eq!(
        not_found.failure().failed,
        Some(Value::variant("Err", "NotFound", Some(Value::text("zero"))))
    );
    assert!(not_found.fuel_used > 0);
    let denied = call(&find, &[Value::Int(1)], ptr::null());
    assert_eq!(
        denied.failure().failed,
        Some(Value::variant("Err", "Denied", None))
    );
    assert_eq!(
        call(&find, &[Value::Int(5)], ptr::null()).result,
        Ok(Value::Int(5))
    );
}

#[test]
fn given_little_fuel_when_a_loop_runs_then_a_fuel_error_reports_the_fuel_rust_reports() {
    let (compiled, rust) = function("spin", SPIN);
    let limits = OwnedLimits::new().fuel(500);
    let called = call(&compiled, &[Value::Int(1)], limits.ptr());
    assert_eq!(called.variant(), KLISP_CALL_ERROR_FUEL);
    assert_eq!(called.failure().message, "fuel exhausted");
    assert!(called.fuel_used >= 500, "{}", called.fuel_used);
    assert_eq!(
        called,
        rust_call(&rust, &[Value::Int(1)], &Limits::unbounded(500))
    );
}

#[test]
fn given_a_max_depth_when_recursion_goes_deeper_then_a_body_error_says_recursion_too_deep() {
    let (compiled, rust) = function("sum_down", SUM_DOWN);
    let shallow = OwnedLimits::new().max_depth(10);
    assert_eq!(
        call(&compiled, &[Value::Int(5)], shallow.ptr()).result,
        Ok(Value::Int(5))
    );
    let tight = OwnedLimits::new().max_depth(5);
    let called = call(&compiled, &[Value::Int(12)], tight.ptr());
    assert_eq!(called.variant(), KLISP_CALL_ERROR_BODY);
    assert_eq!(called.failure().message, "recursion too deep");
    let rust_limits = Limits::unbounded(DEFAULT_FUEL).with_max_depth(5);
    assert_eq!(called, rust_call(&rust, &[Value::Int(12)], &rust_limits));
}

#[test]
fn given_a_memory_cap_when_text_doubles_past_it_then_a_memory_error_is_returned() {
    let (compiled, _) = function("grow", GROW);
    let limits = OwnedLimits::new().memory_cap(4_096);
    let small = call(
        &compiled,
        &[Value::text("abcdefgh"), Value::Int(3)],
        limits.ptr(),
    );
    assert_eq!(small.result, Ok(Value::text(&"abcdefgh".repeat(8))));
    let called = call(
        &compiled,
        &[Value::text("abcdefgh"), Value::Int(40)],
        limits.ptr(),
    );
    assert_eq!(called.variant(), KLISP_CALL_ERROR_MEMORY);
    assert_eq!(called.failure().message, "memory budget exceeded");
    assert!(called.fuel_used > 0);
}

#[derive(Default)]
struct HostBudget {
    cap: Cell<Option<*mut klisp_value>>,
    live: Cell<usize>,
    peak: Cell<usize>,
    charges: Cell<usize>,
    refusals: Cell<usize>,
    depths: Cell<(u32, u32)>,
}

impl HostBudget {
    fn capped_by(cap: i64) -> HostBudget {
        let budget = HostBudget::default();
        budget.cap.set(Some(klisp_value::into_raw(Value::Int(cap))));
        budget
    }

    fn limits(&self, limits: OwnedLimits) -> OwnedLimits {
        let user_data = ptr::from_ref(self).cast_mut().cast();
        limits.budget(Some(charge_host), Some(release_host), user_data)
    }

    fn cap(&self) -> usize {
        let Some(cap) = self.cap.get() else {
            return usize::MAX;
        };
        let mut read = 0;
        let status = unsafe { klisp_value_get_int(cap, &mut read, ptr::null_mut()) };
        assert_eq!(status, KLISP_STATUS_OK);
        usize::try_from(read).unwrap_or(0)
    }
}

impl Drop for HostBudget {
    fn drop(&mut self) {
        if let Some(cap) = self.cap.get() {
            unsafe { klisp_value_free(cap) };
        }
    }
}

unsafe extern "C" fn charge_host(user_data: *mut c_void, bytes: usize) -> bool {
    let budget = unsafe { &*user_data.cast::<HostBudget>() };
    let outer = guard_depth();
    let next = budget.live.get() + bytes;
    let fits = next <= budget.cap();
    budget.depths.set((outer, guard_depth()));
    budget.charges.set(budget.charges.get() + 1);
    if fits {
        budget.live.set(next);
        budget.peak.set(budget.peak.get().max(next));
    } else {
        budget.refusals.set(budget.refusals.get() + 1);
    }
    fits
}

unsafe extern "C" fn release_host(user_data: *mut c_void, bytes: usize) {
    let budget = unsafe { &*user_data.cast::<HostBudget>() };
    budget.live.set(budget.live.get() - bytes);
}

#[test]
fn given_a_host_budget_when_a_call_builds_values_then_it_is_charged_and_every_charge_released() {
    let (compiled, _) = function("rev", "(fn [s] (str (reverse (chars s))))");
    let budget = HostBudget::default();
    let limits = budget.limits(OwnedLimits::new());
    let called = call(&compiled, &[Value::text("hello world")], limits.ptr());
    assert_eq!(called.result, Ok(Value::text("dlrow olleh")));
    assert!(budget.peak.get() > 0);
    assert_eq!(budget.live.get(), 0);
}

#[test]
fn given_a_host_budget_that_refuses_when_text_grows_then_a_memory_error_and_no_bytes_stay_charged()
{
    let (compiled, _) = function("grow", GROW);
    let budget = HostBudget::capped_by(4_096);
    let limits = budget.limits(OwnedLimits::new());
    let called = call(
        &compiled,
        &[Value::text("abcdefgh"), Value::Int(40)],
        limits.ptr(),
    );
    assert_eq!(called.variant(), KLISP_CALL_ERROR_MEMORY);
    assert_eq!(budget.refusals.get(), 1);
    assert_eq!(budget.live.get(), 0);
}

#[test]
fn given_a_budget_callback_that_reads_a_value_handle_when_called_then_it_reenters_klisp_inside_the_call_guard()
 {
    let (compiled, _) = function("grow", GROW);
    let budget = HostBudget::capped_by(1 << 20);
    let limits = budget.limits(OwnedLimits::new());
    let called = call(&compiled, &[Value::text("ab"), Value::Int(4)], limits.ptr());
    assert_eq!(called.result, Ok(Value::text(&"ab".repeat(16))));
    assert!(budget.charges.get() > 0);
    assert_eq!(budget.depths.get(), (1, 1));
    assert_eq!(guard_depth(), 0);
    assert_eq!(budget.live.get(), 0);
}

#[test]
fn given_a_memory_cap_and_a_host_budget_when_the_cap_refuses_then_both_apply_and_the_host_is_balanced()
 {
    let (compiled, _) = function("grow", GROW);
    let budget = HostBudget::default();
    let limits = budget.limits(OwnedLimits::new().memory_cap(4_096));
    let called = call(
        &compiled,
        &[Value::text("abcdefgh"), Value::Int(40)],
        limits.ptr(),
    );
    assert_eq!(called.variant(), KLISP_CALL_ERROR_MEMORY);
    assert!(budget.charges.get() > 0);
    assert_eq!(budget.refusals.get(), 0);
    assert!(budget.peak.get() <= 4_096, "{}", budget.peak.get());
    assert_eq!(budget.live.get(), 0);
}

unsafe extern "C" fn cancel_on_second_poll(user_data: *mut c_void) -> bool {
    let polls = unsafe { &*user_data.cast::<Cell<u32>>() };
    polls.set(polls.get() + 1);
    polls.get() >= 2
}

#[test]
fn given_a_cancel_callback_that_turns_true_when_a_long_loop_runs_then_the_call_is_cancelled() {
    let (compiled, _) = function("spin", SPIN);
    let polls = Cell::new(0u32);
    let limits = OwnedLimits::new().fuel(10_000_000).cancel(
        Some(cancel_on_second_poll),
        ptr::from_ref(&polls).cast_mut().cast(),
    );
    let called = call(&compiled, &[Value::Int(1)], limits.ptr());
    assert_eq!(called.variant(), KLISP_CALL_ERROR_CANCELLED);
    assert_eq!(called.failure().message, "cancelled");
    assert_eq!(polls.get(), 2);
    assert!(
        called.fuel_used <= 2 * CANCEL_POLL_STEPS,
        "{}",
        called.fuel_used
    );
}

#[test]
fn given_null_limits_when_called_then_the_defaults_apply_like_new_limits_and_rusts_defaults() {
    let (spin, rust_spin) = function("spin", SPIN);
    let defaults = OwnedLimits::new();
    let called = call(&spin, &[Value::Int(1)], ptr::null());
    assert_eq!(called.variant(), KLISP_CALL_ERROR_FUEL);
    assert_eq!(called, call(&spin, &[Value::Int(1)], defaults.ptr()));
    assert_eq!(
        called,
        rust_call(
            &rust_spin,
            &[Value::Int(1)],
            &Limits::unbounded(DEFAULT_FUEL)
        )
    );
    let (sum_down, _) = function("sum_down", SUM_DOWN);
    assert_eq!(
        call(&sum_down, &[Value::Int(200)], ptr::null()).result,
        Ok(Value::Int(200))
    );
    let deep = call(&sum_down, &[Value::Int(300)], ptr::null());
    assert_eq!(deep.failure().message, "recursion too deep");
}

#[test]
fn given_a_function_without_parameters_when_called_with_null_args_and_length_0_then_it_runs() {
    let (compiled, _) = function("seven", "(fn [] 7)");
    let called = call_raw(compiled.0, ptr::null(), 0, ptr::null());
    assert_eq!(called.result, Ok(Value::Int(7)));
}

#[test]
fn given_null_arguments_when_called_then_each_is_refused_naming_it_and_reporting_no_fuel() {
    let (compiled, _) = function("add", ADD);
    assert_eq!(
        invalid(call_raw(ptr::null(), ptr::null(), 0, ptr::null())),
        "function is null"
    );
    assert_eq!(
        invalid(call_raw(compiled.0, ptr::null(), 2, ptr::null())),
        "args is null but its length is 2"
    );
    let one = Args::of(&[Value::Int(1)]);
    let holes = [one.0[0].cast_const(), ptr::null()];
    assert_eq!(
        invalid(call_raw(compiled.0, holes.as_ptr(), 2, ptr::null())),
        "args[1] is null"
    );
}

#[test]
fn given_null_outputs_when_called_then_a_null_result_is_refused_and_a_null_fuel_out_is_allowed() {
    let (compiled, _) = function("add", ADD);
    let args = Args::of(&[Value::Int(1), Value::Int(2)]);
    let mut fuel_used = 9;
    let mut error = ptr::null_mut();
    let status = unsafe {
        klisp_compiled_fn_call(
            compiled.0,
            args.ptr(),
            2,
            ptr::null(),
            ptr::null_mut(),
            &mut fuel_used,
            &mut error,
        )
    };
    let failure = CallFailure::read(status, error);
    assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!(failure.message, "an output pointer is null");
    assert_eq!(fuel_used, 0);
    let mut out = ptr::null_mut();
    let status = unsafe {
        klisp_compiled_fn_call(
            compiled.0,
            args.ptr(),
            2,
            ptr::null(),
            &mut out,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    assert_eq!(status, KLISP_STATUS_OK);
    assert_eq!(unsafe { (*out).value() }, &Value::Int(3));
    unsafe { klisp_value_free(out) };
}

#[test]
fn given_an_io_function_when_called_then_it_fails_like_rusts_call_pointing_to_step() {
    use klisp::{BoundaryType, CommandSig, CommandType, Dialect};

    let dialect = Dialect::new().command(CommandSig::new(
        "db/fetch",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Text),
    ));
    let load = || klisp::declare_with(&dialect, "load", "(fn [id] (db/fetch id))").unwrap();
    let rust = load();
    let compiled = Compiled(crate::compiled_fn::klisp_compiled_fn::into_raw(
        crate::compiled_fn::klisp_compiled_fn::shared(load()),
    ));
    let called = call(&compiled, &[Value::Int(1)], ptr::null());
    assert_eq!(called.variant(), KLISP_CALL_ERROR_BODY);
    assert_eq!(
        called.failure().message,
        "IO function must be run with step"
    );
    assert_eq!(called.failure().position, None);
    assert_eq!(
        called,
        rust_call(&rust, &[Value::Int(1)], &Limits::unbounded(DEFAULT_FUEL))
    );
}

#[test]
fn given_one_function_and_shared_limits_when_many_threads_call_it_then_results_cross_threads_intact()
 {
    struct Sent(*mut klisp_value);
    unsafe impl Send for Sent {}

    let (compiled, _) = function("grow", GROW);
    let limits = OwnedLimits::new().memory_cap(4_096);
    let args = Args::of(&[Value::text("ab"), Value::Int(3)]);
    let (function, arg_ptrs) = (compiled.0 as usize, args.ptr() as usize);
    let results: Vec<Sent> = thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let limits = &limits;
                scope.spawn(move || {
                    let mut out = ptr::null_mut();
                    let status = unsafe {
                        klisp_compiled_fn_call(
                            function as *const klisp_compiled_fn,
                            arg_ptrs as *const *const klisp_value,
                            2,
                            limits.ptr(),
                            &mut out,
                            ptr::null_mut(),
                            ptr::null_mut(),
                        )
                    };
                    assert_eq!(status, KLISP_STATUS_OK);
                    Sent(out)
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    let expected = Value::text(&"ab".repeat(8));
    thread::scope(|scope| {
        for result in results {
            let expected = &expected;
            scope.spawn(move || {
                let result = result;
                assert_eq!(unsafe { (*result.0).value() }, expected);
                unsafe { klisp_value_free(result.0) };
            });
        }
    });
}

#[test]
fn given_lazy_and_nested_lazy_returns_when_called_via_capi_then_values_are_deep_forced() {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    let limits = OwnedLimits::new();
    let (scalar_fn, _) = function("lazy_scalar", "(fn ^int [^int x] '(+ x 1))");
    let scalar_out = call(&scalar_fn, &[Value::Int(41)], limits.ptr());
    assert_eq!(scalar_out.result, Ok(Value::Int(42)));

    let (nested_fn, _) = function(
        "lazy_nested",
        "(fn [^int x] [{:a '(+ x 1) :b ['(* x 2) '(+ x 3)]}])",
    );
    let nested_out = call(&nested_fn, &[Value::Int(10)], limits.ptr());
    let expected = Value::list(vec![Value::record(BTreeMap::from([
        (Arc::from("a"), Value::Int(11)),
        (
            Arc::from("b"),
            Value::list(vec![Value::Int(20), Value::Int(13)]),
        ),
    ]))]);
    assert_eq!(nested_out.result, Ok(expected));
}

#[derive(Debug, PartialEq)]
struct BatchCalled {
    result: Result<Vec<Value>, (usize, CallFailure)>,
    total_fuel_used: u64,
}

fn call_batch_raw(
    function: *const klisp_compiled_fn,
    args: *const *const klisp_value,
    row_count: usize,
    arity: usize,
    limits: *const klisp_limits,
) -> BatchCalled {
    let mut out_results = vec![ptr::dangling_mut::<klisp_value>(); row_count];
    let mut failed_row = usize::MAX;
    let mut total_fuel_used = u64::MAX;
    let mut error = ptr::dangling_mut();
    let status = unsafe {
        klisp_compiled_fn_call_batch(
            function,
            args,
            row_count,
            arity,
            limits,
            if row_count == 0 {
                ptr::null_mut()
            } else {
                out_results.as_mut_ptr()
            },
            &mut failed_row,
            &mut total_fuel_used,
            &mut error,
        )
    };
    let result = if status == KLISP_STATUS_OK {
        assert!(error.is_null());
        assert_eq!(failed_row, 0);
        let values = out_results
            .into_iter()
            .map(|slot| {
                assert!(!slot.is_null());
                let value = unsafe { (*slot).value().clone() };
                unsafe { klisp_value_free(slot) };
                value
            })
            .collect();
        Ok(values)
    } else {
        for slot in &out_results {
            assert!(slot.is_null(), "failed batch must zero all output slots");
        }
        Err((failed_row, CallFailure::read(status, error)))
    };
    BatchCalled {
        result,
        total_fuel_used,
    }
}

fn call_batch(
    compiled: &Compiled,
    rows: &[Vec<Value>],
    limits: *const klisp_limits,
) -> BatchCalled {
    let arity = rows.first().map_or(0, Vec::len);
    let flat: Vec<Value> = rows.iter().flat_map(|r| r.iter().cloned()).collect();
    let args = Args::of(&flat);
    let args_ptr = if flat.is_empty() {
        ptr::null()
    } else {
        args.ptr()
    };
    call_batch_raw(compiled.0, args_ptr, rows.len(), arity, limits)
}

#[derive(Debug, PartialEq)]
struct BatchAllCalled {
    status: klisp_status,
    rows: Vec<Result<Value, CallFailure>>,
    total_fuel_used: u64,
    api_error: Option<CallFailure>,
}

fn call_batch_all_raw(
    function: *const klisp_compiled_fn,
    args: *const *const klisp_value,
    row_count: usize,
    arity: usize,
    limits: *const klisp_limits,
) -> BatchAllCalled {
    let mut out_results = vec![ptr::dangling_mut::<klisp_value>(); row_count];
    let mut out_errors = vec![ptr::dangling_mut::<klisp_error>(); row_count];
    let mut total_fuel_used = u64::MAX;
    let mut error = ptr::dangling_mut();
    let status = unsafe {
        klisp_compiled_fn_call_batch_all(
            function,
            args,
            row_count,
            arity,
            limits,
            if row_count == 0 {
                ptr::null_mut()
            } else {
                out_results.as_mut_ptr()
            },
            if row_count == 0 {
                ptr::null_mut()
            } else {
                out_errors.as_mut_ptr()
            },
            &mut total_fuel_used,
            &mut error,
        )
    };
    if status != KLISP_STATUS_OK {
        for slot in &out_results {
            assert!(slot.is_null(), "refused batch_all must zero out_results");
        }
        for slot in &out_errors {
            assert!(slot.is_null(), "refused batch_all must zero out_row_errors");
        }
        return BatchAllCalled {
            status,
            rows: Vec::new(),
            total_fuel_used,
            api_error: Some(CallFailure::read(status, error)),
        };
    }
    assert!(error.is_null());
    let mut rows = Vec::with_capacity(row_count);
    for (res, err) in out_results.into_iter().zip(out_errors) {
        if !err.is_null() {
            assert!(res.is_null());
            rows.push(Err(CallFailure::read(KLISP_STATUS_CALL_ERROR, err)));
        } else {
            assert!(!res.is_null());
            let value = unsafe { (*res).value().clone() };
            unsafe { klisp_value_free(res) };
            rows.push(Ok(value));
        }
    }
    BatchAllCalled {
        status,
        rows,
        total_fuel_used,
        api_error: None,
    }
}

fn call_batch_all(
    compiled: &Compiled,
    rows: &[Vec<Value>],
    limits: *const klisp_limits,
) -> BatchAllCalled {
    let arity = rows.first().map_or(0, Vec::len);
    let flat: Vec<Value> = rows.iter().flat_map(|r| r.iter().cloned()).collect();
    let args = Args::of(&flat);
    let args_ptr = if flat.is_empty() {
        ptr::null()
    } else {
        args.ptr()
    };
    call_batch_all_raw(compiled.0, args_ptr, rows.len(), arity, limits)
}

#[test]
fn given_empty_and_zero_arity_batches_when_called_then_both_batch_apis_succeed() {
    let (add, _) = function("add", ADD);
    let empty_ff = call_batch_raw(add.0, ptr::null(), 0, 2, ptr::null());
    assert_eq!(empty_ff.result, Ok(vec![]));
    assert_eq!(empty_ff.total_fuel_used, 0);

    let empty_all = call_batch_all_raw(add.0, ptr::null(), 0, 2, ptr::null());
    assert_eq!(empty_all.status, KLISP_STATUS_OK);
    assert_eq!(empty_all.rows, vec![]);
    assert_eq!(empty_all.total_fuel_used, 0);

    let (seven, _) = function("seven", "(fn [] 7)");
    let zero_ff = call_batch_raw(seven.0, ptr::null(), 4, 0, ptr::null());
    assert_eq!(zero_ff.result, Ok(vec![Value::Int(7); 4]));
    assert!(zero_ff.total_fuel_used > 0);

    let zero_all = call_batch_all_raw(seven.0, ptr::null(), 4, 0, ptr::null());
    assert_eq!(zero_all.status, KLISP_STATUS_OK);
    assert_eq!(zero_all.rows, vec![Ok(Value::Int(7)); 4]);
    assert_eq!(zero_all.total_fuel_used, zero_ff.total_fuel_used);
}

#[test]
fn given_many_rows_when_call_batch_runs_then_results_and_fuel_match_rust() {
    let (compiled, rust) = function("add", ADD);
    let rows: Vec<Vec<Value>> = (0..120)
        .map(|i| vec![Value::Int(i), Value::Int(i * 2)])
        .collect();
    let rust_out = rust.call_batch(&rows, &Limits::unbounded(DEFAULT_FUEL));
    let expected_values = rust_out.result.expect("rust batch succeeds");

    let capi_null = call_batch(&compiled, &rows, ptr::null());
    assert_eq!(capi_null.result, Ok(expected_values.clone()));
    assert_eq!(capi_null.total_fuel_used, rust_out.total_fuel_used);

    let limits = OwnedLimits::new();
    let capi_limits = call_batch(&compiled, &rows, limits.ptr());
    assert_eq!(capi_limits.result, Ok(expected_values));
    assert_eq!(capi_limits.total_fuel_used, rust_out.total_fuel_used);
}

#[test]
fn given_failing_row_k_when_call_batch_runs_then_it_stops_at_k_and_zeroes_results() {
    let (compiled, rust) = function("add", ADD);
    let rows = vec![
        vec![Value::Int(1), Value::Int(2)],
        vec![Value::Int(3), Value::Int(4)],
        vec![Value::Int(5), Value::text("bad")],
        vec![Value::Int(7), Value::Int(8)],
    ];
    let rust_out = rust.call_batch(&rows, &Limits::unbounded(DEFAULT_FUEL));
    let rust_err = rust_out.result.expect_err("row 2 fails");
    assert_eq!(rust_err.row, 2);

    let capi = call_batch(&compiled, &rows, ptr::null());
    let (failed_row, failure) = capi.result.expect_err("row 2 fails");
    assert_eq!(failed_row, 2);
    assert_eq!(failure.status, KLISP_STATUS_CALL_ERROR);
    assert_eq!(failure.variant, KLISP_CALL_ERROR_ARG_TYPE);
    assert_eq!(capi.total_fuel_used, rust_out.total_fuel_used);
    assert!(capi.total_fuel_used > 0);
}

#[test]
fn given_mixed_ok_and_error_rows_when_call_batch_all_runs_then_every_row_is_reported() {
    let (compiled, rust) = function(
        "checked",
        "(fn ^int [^int x] (if (< x 0) (fail \"neg\") (+ x 10)))",
    );
    let rows = vec![
        vec![Value::Int(1)],
        vec![Value::Int(-1)],
        vec![Value::text("wrong")],
        vec![Value::Int(5)],
    ];
    let rust_outcomes = rust.call_batch_all(&rows, &Limits::unbounded(DEFAULT_FUEL));
    let expected_fuel: u64 = rust_outcomes.iter().map(|o| o.fuel_used).sum();

    let capi = call_batch_all(&compiled, &rows, ptr::null());
    assert_eq!(capi.status, KLISP_STATUS_OK);
    assert_eq!(capi.rows.len(), 4);
    assert_eq!(capi.rows[0], Ok(Value::Int(11)));
    assert_eq!(
        capi.rows[1].as_ref().unwrap_err().variant,
        crate::error::KLISP_CALL_ERROR_FAILED
    );
    assert_eq!(
        capi.rows[1].as_ref().unwrap_err().failed,
        Some(Value::text("neg"))
    );
    assert_eq!(
        capi.rows[2].as_ref().unwrap_err().variant,
        KLISP_CALL_ERROR_ARG_TYPE
    );
    assert_eq!(capi.rows[3], Ok(Value::Int(15)));
    assert_eq!(capi.total_fuel_used, expected_fuel);
}

#[test]
fn given_per_row_fuel_and_memory_limits_when_batch_runs_then_each_row_resets_cleanly() {
    let (compiled, _) = function("grow", GROW);
    let one = call(&compiled, &[Value::text("ab"), Value::Int(3)], ptr::null());
    let per_row_fuel = one.fuel_used;
    assert!(per_row_fuel > 0);

    let budget = HostBudget::capped_by(4_096);
    let limits = budget.limits(OwnedLimits::new().fuel(per_row_fuel + 10).memory_cap(4_096));
    let rows = vec![vec![Value::text("ab"), Value::Int(3)]; 10];

    let capi = call_batch(&compiled, &rows, limits.ptr());
    let expected = Value::text(&"ab".repeat(8));
    assert_eq!(capi.result, Ok(vec![expected.clone(); 10]));
    assert!(capi.total_fuel_used >= per_row_fuel * 10);
    assert_eq!(budget.live.get(), 0);
    assert!(budget.peak.get() > 0);
    assert!(budget.peak.get() <= 4_096);

    let capi_all = call_batch_all(&compiled, &rows, limits.ptr());
    assert_eq!(capi_all.status, KLISP_STATUS_OK);
    assert_eq!(capi_all.rows, vec![Ok(expected); 10]);
    assert_eq!(budget.live.get(), 0);
}

#[test]
fn given_cancel_callback_when_batch_runs_then_it_stops_with_cancelled() {
    let (compiled, _) = function("spin", SPIN);
    let polls = Cell::new(0u32);
    let limits = OwnedLimits::new().fuel(10_000_000).cancel(
        Some(cancel_on_second_poll),
        ptr::from_ref(&polls).cast_mut().cast(),
    );
    let rows = vec![vec![Value::Int(1)], vec![Value::Int(2)]];
    let capi = call_batch(&compiled, &rows, limits.ptr());
    let (failed_row, failure) = capi.result.expect_err("cancelled");
    assert_eq!(failed_row, 0);
    assert_eq!(failure.variant, KLISP_CALL_ERROR_CANCELLED);
    assert_eq!(polls.get(), 2);
}

#[test]
fn given_io_function_when_batch_called_then_rejected_with_body_error() {
    use klisp::{BoundaryType, CommandSig, CommandType, Dialect};

    let dialect = Dialect::new().command(CommandSig::new(
        "db/fetch",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Text),
    ));
    let load = klisp::declare_with(&dialect, "load", "(fn [id] (db/fetch id))").unwrap();
    let compiled = Compiled(crate::compiled_fn::klisp_compiled_fn::into_raw(
        crate::compiled_fn::klisp_compiled_fn::shared(load),
    ));
    let rows = vec![vec![Value::Int(1)], vec![Value::Int(2)]];

    let ff = call_batch(&compiled, &rows, ptr::null());
    let (failed_row, failure) = ff.result.expect_err("io rejected");
    assert_eq!(failed_row, 0);
    assert_eq!(failure.variant, KLISP_CALL_ERROR_BODY);
    assert_eq!(failure.message, "IO function must be run with step");
    assert_eq!(ff.total_fuel_used, 0);

    let all = call_batch_all(&compiled, &rows, ptr::null());
    assert_eq!(all.status, KLISP_STATUS_OK);
    assert_eq!(all.total_fuel_used, 0);
    assert_eq!(all.rows.len(), 2);
    for row in &all.rows {
        let err = row.as_ref().expect_err("io rejected");
        assert_eq!(err.variant, KLISP_CALL_ERROR_BODY);
        assert_eq!(err.message, "IO function must be run with step");
    }
}

#[test]
fn given_invalid_batch_arguments_when_called_then_refused_with_zeroed_outputs() {
    let (compiled, _) = function("add", ADD);

    let null_fn = call_batch_raw(ptr::null(), ptr::null(), 1, 2, ptr::null());
    let (_, failure) = null_fn.result.expect_err("null fn");
    assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!(failure.message, "function is null");
    assert_eq!(null_fn.total_fuel_used, 0);

    let null_args = call_batch_raw(compiled.0, ptr::null(), 1, 2, ptr::null());
    let (_, failure) = null_args.result.expect_err("null args");
    assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!(failure.message, "args is null but its length is 2");

    let one = Args::of(&[Value::Int(1)]);
    let holes = [one.0[0].cast_const(), ptr::null()];
    let hole = call_batch_raw(compiled.0, holes.as_ptr(), 1, 2, ptr::null());
    let (_, failure) = hole.result.expect_err("null args[1]");
    assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!(failure.message, "args[1] is null");

    let mut out_slot = ptr::dangling_mut();
    let mut err = ptr::null_mut();
    let overflow_status = unsafe {
        klisp_compiled_fn_call_batch(
            compiled.0,
            ptr::null(),
            usize::MAX,
            2,
            ptr::null(),
            &mut out_slot,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut err,
        )
    };
    let overflow_err = CallFailure::read(overflow_status, err);
    assert_eq!(overflow_err.status, KLISP_STATUS_INVALID_ARGUMENT);

    let mut err = ptr::null_mut();
    let null_out_status = unsafe {
        klisp_compiled_fn_call_batch(
            compiled.0,
            ptr::null(),
            1,
            0,
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut err,
        )
    };
    let null_out_err = CallFailure::read(null_out_status, err);
    assert_eq!(null_out_err.status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!(null_out_err.message, "an output pointer is null");

    let mut out_res = ptr::dangling_mut();
    let mut err = ptr::null_mut();
    let null_row_errs_status = unsafe {
        klisp_compiled_fn_call_batch_all(
            compiled.0,
            ptr::null(),
            1,
            0,
            ptr::null(),
            &mut out_res,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut err,
        )
    };
    assert!(out_res.is_null());
    let null_row_errs = CallFailure::read(null_row_errs_status, err);
    assert_eq!(null_row_errs.status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!(null_row_errs.message, "an output pointer is null");

    let wrong_arity = call_batch(&compiled, &[vec![Value::Int(1)]], ptr::null());
    let (failed_row, failure) = wrong_arity.result.expect_err("wrong arity");
    assert_eq!(failed_row, 0);
    assert_eq!(failure.status, KLISP_STATUS_CALL_ERROR);
    assert_eq!(failure.variant, KLISP_CALL_ERROR_ARITY);
}
