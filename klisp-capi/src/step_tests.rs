use std::ptr;

use klisp::{CallError, ChainLimits, CompiledFn, DEFAULT_FUEL, IoCache, Journal, Value};

use super::*;
use crate::artifact::{klisp_compiled_fn_from_artifact_text, klisp_compiled_fn_to_artifact_text};
use crate::call::tests::CallFailure;
use crate::compiled_fn::tests::{Compiled, produced};
use crate::declare::tests::declared_with;
use crate::dialect::tests::{Builder, Built, succeeds};
use crate::dialect_set::klisp_dialect_builder_add_command;
use crate::error::{
    KLISP_CALL_ERROR_ARITY, KLISP_CALL_ERROR_FAILED, KLISP_CALL_ERROR_FUEL,
    KLISP_CALL_ERROR_JOURNAL, KLISP_CALL_ERROR_STEPS, klisp_call_error,
};
use crate::io_cache::klisp_io_cache_from_text;
use crate::io_cache::tests::Owned as Cache;
use crate::journal::tests::{Handles, Owned as JournalHandle, done};
use crate::journal::{klisp_journal_from_text, klisp_journal_push, klisp_journal_push_error};
use crate::limits::tests::OwnedLimits;
use crate::status::{KLISP_STATUS_CALL_ERROR, KLISP_STATUS_INVALID_ARGUMENT};
use crate::step_outcome::tests::{Batch, Issued, Step, read_batch, read_step};
use crate::type_node::TypeNode;
use crate::types::klisp_type;
use crate::types::tests::{Ty, owned_text};

const ENRICH_ORDER: &str = r#"(fn [^text user_id ^int order_id]
  (let [tier (fetch_profile user_id)
        risk_band (fetch_risk_band order_id)]
    (str tier ":" risk_band)))"#;

const PROCESS_CHECKOUT: &str = r#"(fn [^int order_id ^int amount]
  (recover
    (let [tx_id (charge_card order_id amount)
          _     (record_audit order_id "paid")]
      (str "paid:" (if (> tx_id 0) "9001" "0")))
    err
      (let [_ (record_audit order_id err)]
        (str "queued_retry:" err))))"#;

const DOUBLE: &str = "(fn ^int [^int x] (* x 2))";

fn ty(node: TypeNode) -> Ty {
    Ty(klisp_type::into_raw(node))
}

fn host_dialect() -> Built {
    let builder = Builder::new();
    let (int, text, boolean) = (ty(TypeNode::Int), ty(TypeNode::Text), ty(TypeNode::Bool));
    let commands: [(&str, Vec<&Ty>, &Ty); 4] = [
        ("fetch_profile", vec![&text], &text),
        ("fetch_risk_band", vec![&int], &text),
        ("charge_card", vec![&int, &int], &int),
        ("record_audit", vec![&int, &text], &boolean),
    ];
    for (name, params, ret) in commands {
        let params: Vec<*const klisp_type> = params.iter().map(|param| param.ptr()).collect();
        succeeds(|error| unsafe {
            klisp_dialect_builder_add_command(
                builder.ptr(),
                name.as_ptr().cast(),
                name.len(),
                params.as_ptr(),
                params.len(),
                ret.ptr(),
                error,
            )
        });
    }
    builder.build()
}

fn host_fn(name: &str, source: &str) -> Compiled {
    declared_with(&host_dialect(), name, source.as_bytes())
        .unwrap_or_else(|failure| panic!("{name}: {failure:?}"))
}

fn rust(compiled: &Compiled) -> &CompiledFn {
    unsafe { (*compiled.0).function() }
}

fn enrich_args() -> [Value; 2] {
    [Value::text("usr-42"), Value::Int(1001)]
}

fn checkout_args() -> [Value; 2] {
    [Value::Int(1001), Value::Int(170)]
}

fn unbounded(fuel_spent: u64) -> ChainLimits<'static> {
    ChainLimits::unbounded(DEFAULT_FUEL).with_fuel_spent(fuel_spent)
}

/// One step as the C API or Rust reports it.
#[derive(Debug, PartialEq)]
struct Stepped<T> {
    result: Result<T, CallFailure>,
    fuel_used: u64,
}

impl<T: std::fmt::Debug> Stepped<T> {
    fn of<R>(result: Result<R, CallError>, fuel_used: u64, read: impl FnOnce(R) -> T) -> Self {
        Stepped {
            result: result.map(read).map_err(CallFailure::of),
            fuel_used,
        }
    }

    fn variant(&self) -> klisp_call_error {
        let failure = self.result.as_ref().expect_err("the step fails");
        assert_eq!(failure.status, KLISP_STATUS_CALL_ERROR);
        failure.variant
    }

    fn refusal(self) -> String {
        assert_eq!(self.fuel_used, 0);
        let failure = self.result.expect_err("the step is refused");
        assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
        failure.message
    }
}

fn stepped<H, T: std::fmt::Debug>(
    call: impl FnOnce(*mut *mut H, *mut u64, *mut *mut klisp_error) -> klisp_status,
    read: impl FnOnce(*mut H) -> T,
) -> Stepped<T> {
    let mut out = ptr::dangling_mut();
    let mut fuel_used = u64::MAX;
    let mut error = ptr::dangling_mut();
    let status = call(&mut out, &mut fuel_used, &mut error);
    let result = if status == crate::status::KLISP_STATUS_OK {
        assert!(error.is_null());
        assert!(!out.is_null());
        Ok(read(out))
    } else {
        assert!(out.is_null(), "a failed step writes NULL");
        Err(CallFailure::read(status, error))
    };
    Stepped { result, fuel_used }
}

fn step(
    compiled: &Compiled,
    args: &[Value],
    journal: &JournalHandle,
    limits: *const klisp_limits,
    fuel_spent: u64,
) -> Stepped<Step> {
    let args = Handles::of(args);
    stepped(
        |out, fuel_used, error| unsafe {
            klisp_compiled_fn_step(
                compiled.0,
                args.ptr(),
                args.len(),
                journal.0,
                limits,
                fuel_spent,
                out,
                fuel_used,
                error,
            )
        },
        read_step,
    )
}

fn step_cached(
    compiled: &Compiled,
    args: &[Value],
    journal: &JournalHandle,
    cache: &Cache,
    fuel_spent: u64,
) -> Stepped<Step> {
    let args = Handles::of(args);
    stepped(
        |out, fuel_used, error| unsafe {
            klisp_compiled_fn_step_cached(
                compiled.0,
                args.ptr(),
                args.len(),
                journal.0,
                cache.0,
                ptr::null(),
                fuel_spent,
                out,
                fuel_used,
                error,
            )
        },
        read_step,
    )
}

fn step_batch(compiled: &Compiled, args: &[Value], journal: &JournalHandle) -> Stepped<Batch> {
    let args = Handles::of(args);
    stepped(
        |out, fuel_used, error| unsafe {
            klisp_compiled_fn_step_batch(
                compiled.0,
                args.ptr(),
                args.len(),
                journal.0,
                ptr::null(),
                0,
                out,
                fuel_used,
                error,
            )
        },
        read_batch,
    )
}

fn rust_step(
    function: &CompiledFn,
    args: &[Value],
    journal: &Journal,
    limits: &ChainLimits<'_>,
) -> Stepped<Step> {
    let outcome = function.step(args, journal, limits);
    Stepped::of(outcome.result, outcome.fuel_used, Step::of)
}

fn rust_step_batch(function: &CompiledFn, args: &[Value], journal: &Journal) -> Stepped<Batch> {
    let outcome = function.step_batch(args, journal, &unbounded(0));
    Stepped::of(outcome.result, outcome.fuel_used, Batch::of)
}

fn push(journal: &JournalHandle, name: &str, args: &[Value], result: Value) {
    let (args, result) = (Handles::of(args), Handles::of(&[result]));
    done(|error| unsafe {
        klisp_journal_push(
            journal.0,
            name.as_ptr().cast(),
            name.len(),
            args.ptr(),
            args.len(),
            *result.ptr(),
            error,
        )
    })
    .expect("the entry is pushed");
}

fn push_error(journal: &JournalHandle, name: &str, args: &[Value], message: &str) {
    let args = Handles::of(args);
    done(|error| unsafe {
        klisp_journal_push_error(
            journal.0,
            name.as_ptr().cast(),
            name.len(),
            args.ptr(),
            args.len(),
            message.as_ptr().cast(),
            message.len(),
            error,
        )
    })
    .expect("the entry is pushed");
}

/// The issued command of a successful step, or a panic naming the step.
fn issued(stepped: &Stepped<Step>) -> &Issued {
    match &stepped.result {
        Ok(Step::Command(issued)) => issued,
        other => panic!("expected a command, got {other:?}"),
    }
}

#[test]
fn given_enrich_order_when_step_batch_runs_then_the_frontier_and_fuel_equal_rusts() {
    let enrich = host_fn("enrich_order", ENRICH_ORDER);
    let journal = JournalHandle::new();
    let batch = step_batch(&enrich, &enrich_args(), &journal);
    assert_eq!(
        batch,
        rust_step_batch(rust(&enrich), &enrich_args(), &Journal::new())
    );
    assert!(batch.fuel_used > 0);
    assert_eq!(
        batch.result,
        Ok(Batch::Commands(vec![Issued::new(
            0,
            "fetch_profile",
            &[Value::text("usr-42")]
        )]))
    );
}

#[test]
fn given_a_full_journal_when_step_batch_runs_then_it_is_done_as_in_rust() {
    let enrich = host_fn("enrich_order", ENRICH_ORDER);
    let (journal, mut rust_journal) = (JournalHandle::new(), Journal::new());
    push(
        &journal,
        "fetch_profile",
        &[Value::text("usr-42")],
        Value::text("gold"),
    );
    push(
        &journal,
        "fetch_risk_band",
        &[Value::Int(1001)],
        Value::text("low"),
    );
    rust_journal.push(
        "fetch_profile",
        vec![Value::text("usr-42")],
        Value::text("gold"),
    );
    rust_journal.push(
        "fetch_risk_band",
        vec![Value::Int(1001)],
        Value::text("low"),
    );
    let batch = step_batch(&enrich, &enrich_args(), &journal);
    assert_eq!(
        batch,
        rust_step_batch(rust(&enrich), &enrich_args(), &rust_journal)
    );
    assert_eq!(batch.result, Ok(Batch::Done(Value::text("gold:low"))));
}

/// A suspended checkout as host_app saves it: artifact, journal and cache
/// text, the pending command and the fuel spent so far.
#[derive(Debug, PartialEq)]
struct Outbox {
    artifact: String,
    journal: String,
    cache: String,
    pending: Step,
    fuel_spent: u64,
}

fn suspend_checkout(checkout: &Compiled) -> Outbox {
    let (journal, cache) = (JournalHandle::new(), Cache::new());
    let first = step_cached(checkout, &checkout_args(), &journal, &cache, 0);
    Outbox {
        artifact: owned_text(|out, error| unsafe {
            klisp_compiled_fn_to_artifact_text(checkout.0, out, error)
        }),
        journal: journal.text(),
        cache: cache.text(),
        pending: first.result.expect("the checkout suspends"),
        fuel_spent: first.fuel_used,
    }
}

fn rust_suspend_checkout(checkout: &CompiledFn) -> Outbox {
    let (journal, mut cache) = (Journal::new(), IoCache::new());
    let first = checkout.step_cached(&checkout_args(), &journal, &mut cache, &unbounded(0));
    Outbox {
        artifact: checkout.to_artifact_text(),
        journal: journal.to_text(),
        cache: cache.to_text(),
        pending: Step::of(first.result.expect("the checkout suspends")),
        fuel_spent: first.fuel_used,
    }
}

/// The steps after a resume and the journal text at the end.
#[derive(Debug, PartialEq)]
struct Resumed {
    steps: Vec<Stepped<Step>>,
    journal: String,
}

fn resume_checkout(outbox: &Outbox, charge: Result<i64, &str>) -> Resumed {
    let function = Compiled::from(|out, error| unsafe {
        klisp_compiled_fn_from_artifact_text(
            outbox.artifact.as_ptr().cast(),
            outbox.artifact.len(),
            out,
            error,
        )
    })
    .expect("the artifact restores");
    let journal = JournalHandle(
        produced(|out, error| unsafe {
            klisp_journal_from_text(
                outbox.journal.as_ptr().cast(),
                outbox.journal.len(),
                out,
                error,
            )
        })
        .expect("the journal restores"),
    );
    let cache = Cache(
        produced(|out, error| unsafe {
            klisp_io_cache_from_text(outbox.cache.as_ptr().cast(), outbox.cache.len(), out, error)
        })
        .expect("the cache restores"),
    );
    match charge {
        Ok(tx_id) => push(&journal, "charge_card", &checkout_args(), Value::Int(tx_id)),
        Err(reason) => push_error(&journal, "charge_card", &checkout_args(), reason),
    }
    let audit = step_cached(
        &function,
        &checkout_args(),
        &journal,
        &cache,
        outbox.fuel_spent,
    );
    let command = issued(&audit);
    push(&journal, &command.name, &command.args, Value::Bool(true));
    let spent = outbox.fuel_spent + audit.fuel_used;
    let last = step_cached(&function, &checkout_args(), &journal, &cache, spent);
    Resumed {
        steps: vec![audit, last],
        journal: journal.text(),
    }
}

fn rust_resume_checkout(outbox: &Outbox, charge: Result<i64, &str>) -> Resumed {
    let function = CompiledFn::from_artifact_text(&outbox.artifact).unwrap();
    let mut journal = Journal::from_text(&outbox.journal).unwrap();
    let mut cache = IoCache::from_text(&outbox.cache).unwrap();
    let args = checkout_args();
    match charge {
        Ok(tx_id) => journal.push("charge_card", args.to_vec(), Value::Int(tx_id)),
        Err(reason) => journal.push_error("charge_card", args.to_vec(), reason),
    }
    let mut cached_step = |journal: &Journal, spent: u64| {
        let outcome = function.step_cached(&args, journal, &mut cache, &unbounded(spent));
        Stepped::of(outcome.result, outcome.fuel_used, Step::of)
    };
    let audit = cached_step(&journal, outbox.fuel_spent);
    let command = issued(&audit);
    journal.push(
        command.name.clone(),
        command.args.clone(),
        Value::Bool(true),
    );
    let last = cached_step(&journal, outbox.fuel_spent + audit.fuel_used);
    Resumed {
        steps: vec![audit, last],
        journal: journal.to_text(),
    }
}

#[test]
fn given_a_checkout_suspended_to_text_when_resumed_after_a_charge_then_it_is_paid_as_in_rust() {
    let checkout = host_fn("process_checkout", PROCESS_CHECKOUT);
    let outbox = suspend_checkout(&checkout);
    assert_eq!(outbox, rust_suspend_checkout(rust(&checkout)));
    assert_eq!(
        outbox.pending,
        Step::Command(Issued::new(0, "charge_card", &checkout_args()))
    );
    let resumed = resume_checkout(&outbox, Ok(9001));
    assert_eq!(resumed, rust_resume_checkout(&outbox, Ok(9001)));
    assert_eq!(
        issued(&resumed.steps[0]),
        &Issued::new(1, "record_audit", &[Value::Int(1001), Value::text("paid")])
    );
    assert_eq!(
        resumed.steps[1].result,
        Ok(Step::Done(Value::text("paid:9001")))
    );
    assert!(resumed.journal.contains(":command \"charge_card\""));
    assert!(resumed.journal.contains(":command \"record_audit\""));
}

#[test]
fn given_a_checkout_suspended_to_text_when_the_charge_fails_then_recover_queues_a_retry_as_in_rust()
{
    let checkout = host_fn("process_checkout", PROCESS_CHECKOUT);
    let outbox = suspend_checkout(&checkout);
    let resumed = resume_checkout(&outbox, Err("card_declined"));
    assert_eq!(resumed, rust_resume_checkout(&outbox, Err("card_declined")));
    assert_eq!(
        resumed.steps[1].result,
        Ok(Step::Done(Value::text("queued_retry:card_declined")))
    );
    assert!(resumed.journal.contains(":failed \"card_declined\""));
}

/// Steps `enrich_order` through both commands with `klisp_compiled_fn_step`,
/// checking each step against Rust, and returns the filled journals and the
/// fuel spent.
fn walk_enrich(enrich: &Compiled) -> (JournalHandle, Journal, u64) {
    let (journal, mut rust_journal) = (JournalHandle::new(), Journal::new());
    let mut spent = 0;
    let expected = [
        (
            Issued::new(0, "fetch_profile", &[Value::text("usr-42")]),
            "gold",
        ),
        (
            Issued::new(1, "fetch_risk_band", &[Value::Int(1001)]),
            "low",
        ),
    ];
    for (command, result) in expected {
        let stepped = step(enrich, &enrich_args(), &journal, ptr::null(), spent);
        let reference = rust_step(
            rust(enrich),
            &enrich_args(),
            &rust_journal,
            &unbounded(spent),
        );
        assert_eq!(stepped, reference);
        assert_eq!(issued(&stepped), &command);
        push(&journal, &command.name, &command.args, Value::text(result));
        rust_journal.push(command.name, command.args, Value::text(result));
        spent += stepped.fuel_used;
    }
    (journal, rust_journal, spent)
}

#[test]
fn given_a_function_needing_two_commands_when_stepped_one_at_a_time_then_each_step_equals_rusts() {
    let enrich = host_fn("enrich_order", ENRICH_ORDER);
    let (journal, rust_journal, spent) = walk_enrich(&enrich);
    let last = step(&enrich, &enrich_args(), &journal, ptr::null(), spent);
    let reference = rust_step(
        rust(&enrich),
        &enrich_args(),
        &rust_journal,
        &unbounded(spent),
    );
    assert_eq!(last, reference);
    assert_eq!(last.result, Ok(Step::Done(Value::text("gold:low"))));
}

#[test]
fn given_a_chain_whose_fuel_runs_out_on_its_last_step_then_that_step_fails_with_fuel_as_in_rust() {
    let enrich = host_fn("enrich_order", ENRICH_ORDER);
    let (journal, rust_journal, spent) = walk_enrich(&enrich);
    let last = step(&enrich, &enrich_args(), &journal, ptr::null(), spent).fuel_used;
    let enough = OwnedLimits::new().fuel(spent + last);
    let finished = step(&enrich, &enrich_args(), &journal, enough.ptr(), spent);
    assert_eq!(finished.result, Ok(Step::Done(Value::text("gold:low"))));
    let short = OwnedLimits::new().fuel(spent + last - 1);
    let starved = step(&enrich, &enrich_args(), &journal, short.ptr(), spent);
    let limits = ChainLimits::unbounded(spent + last - 1).with_fuel_spent(spent);
    assert_eq!(
        starved,
        rust_step(rust(&enrich), &enrich_args(), &rust_journal, &limits)
    );
    assert_eq!(starved.variant(), KLISP_CALL_ERROR_FUEL);
    assert!(starved.fuel_used > 0);
}

#[test]
fn given_a_journal_naming_another_command_when_stepped_then_it_fails_with_journal_as_in_rust() {
    let enrich = host_fn("enrich_order", ENRICH_ORDER);
    let (journal, mut rust_journal) = (JournalHandle::new(), Journal::new());
    push(
        &journal,
        "fetch_risk_band",
        &[Value::Int(1001)],
        Value::text("low"),
    );
    rust_journal.push(
        "fetch_risk_band",
        vec![Value::Int(1001)],
        Value::text("low"),
    );
    let diverged = step(&enrich, &enrich_args(), &journal, ptr::null(), 0);
    assert_eq!(
        diverged,
        rust_step(rust(&enrich), &enrich_args(), &rust_journal, &unbounded(0))
    );
    assert_eq!(diverged.variant(), KLISP_CALL_ERROR_JOURNAL);
}

#[test]
fn given_max_steps_below_the_commands_needed_when_stepped_then_it_fails_with_steps_as_in_rust() {
    let enrich = host_fn("enrich_order", ENRICH_ORDER);
    let (journal, mut rust_journal) = (JournalHandle::new(), Journal::new());
    push(
        &journal,
        "fetch_profile",
        &[Value::text("usr-42")],
        Value::text("gold"),
    );
    rust_journal.push(
        "fetch_profile",
        vec![Value::text("usr-42")],
        Value::text("gold"),
    );
    let limits = OwnedLimits::new().max_steps(1);
    let capped = step(&enrich, &enrich_args(), &journal, limits.ptr(), 0);
    let reference = ChainLimits::unbounded(DEFAULT_FUEL).with_max_steps(1);
    assert_eq!(
        capped,
        rust_step(rust(&enrich), &enrich_args(), &rust_journal, &reference)
    );
    assert_eq!(capped.variant(), KLISP_CALL_ERROR_STEPS);
}

#[test]
fn given_a_command_error_with_no_recover_when_stepped_then_the_fail_escapes_with_its_value() {
    let enrich = host_fn("enrich_order", ENRICH_ORDER);
    let (journal, mut rust_journal) = (JournalHandle::new(), Journal::new());
    push_error(
        &journal,
        "fetch_profile",
        &[Value::text("usr-42")],
        "profile down",
    );
    rust_journal.push_error("fetch_profile", vec![Value::text("usr-42")], "profile down");
    let failed = step(&enrich, &enrich_args(), &journal, ptr::null(), 0);
    assert_eq!(
        failed,
        rust_step(rust(&enrich), &enrich_args(), &rust_journal, &unbounded(0))
    );
    assert_eq!(failed.variant(), KLISP_CALL_ERROR_FAILED);
    let failure = failed.result.unwrap_err();
    assert_eq!(failure.failed, Some(Value::text("profile down")));
}

#[test]
fn given_a_pure_function_when_stepped_then_each_step_call_is_done_as_in_rust() {
    let double = host_fn("double", DOUBLE);
    let args = [Value::Int(21)];
    let journal = JournalHandle::new();
    let cache = Cache::new();
    let reference = rust_step(rust(&double), &args, &Journal::new(), &unbounded(0));
    assert_eq!(reference.result, Ok(Step::Done(Value::Int(42))));
    assert_eq!(step(&double, &args, &journal, ptr::null(), 0), reference);
    assert_eq!(step_cached(&double, &args, &journal, &cache, 0), reference);
    assert_eq!(
        step_batch(&double, &args, &journal),
        rust_step_batch(rust(&double), &args, &Journal::new())
    );
}

#[test]
fn given_a_pure_function_and_a_non_empty_journal_when_stepped_then_it_fails_with_journal() {
    let double = host_fn("double", DOUBLE);
    let args = [Value::Int(21)];
    let (journal, mut rust_journal) = (JournalHandle::new(), Journal::new());
    push(
        &journal,
        "fetch_profile",
        &[Value::text("a")],
        Value::text("b"),
    );
    rust_journal.push("fetch_profile", vec![Value::text("a")], Value::text("b"));
    let stepped = step(&double, &args, &journal, ptr::null(), 0);
    assert_eq!(
        stepped,
        rust_step(rust(&double), &args, &rust_journal, &unbounded(0))
    );
    assert_eq!(stepped.variant(), KLISP_CALL_ERROR_JOURNAL);
}

#[test]
fn given_too_few_arguments_when_stepped_then_it_fails_with_arity_and_no_fuel() {
    let enrich = host_fn("enrich_order", ENRICH_ORDER);
    let journal = JournalHandle::new();
    let stepped = step(&enrich, &enrich_args()[..1], &journal, ptr::null(), 0);
    assert_eq!(stepped.variant(), KLISP_CALL_ERROR_ARITY);
    assert_eq!(stepped.fuel_used, 0);
}

#[test]
fn given_a_cache_reused_in_process_when_stepped_to_the_end_then_each_step_equals_rusts() {
    let enrich = host_fn("enrich_order", ENRICH_ORDER);
    let (journal, cache) = (JournalHandle::new(), Cache::new());
    let (mut rust_journal, mut rust_cache) = (Journal::new(), IoCache::new());
    let mut spent = 0;
    for result in ["gold", "low"] {
        let stepped = step_cached(&enrich, &enrich_args(), &journal, &cache, spent);
        let outcome = rust(&enrich).step_cached(
            &enrich_args(),
            &rust_journal,
            &mut rust_cache,
            &unbounded(spent),
        );
        assert_eq!(
            stepped,
            Stepped::of(outcome.result, outcome.fuel_used, Step::of)
        );
        assert_eq!(cache.text(), rust_cache.to_text());
        let command = issued(&stepped);
        push(&journal, &command.name, &command.args, Value::text(result));
        rust_journal.push(
            command.name.clone(),
            command.args.clone(),
            Value::text(result),
        );
        spent += stepped.fuel_used;
    }
    let last = step_cached(&enrich, &enrich_args(), &journal, &cache, spent);
    assert_eq!(last.result, Ok(Step::Done(Value::text("gold:low"))));
}

#[test]
fn given_null_arguments_when_stepped_then_each_is_refused_with_no_fuel() {
    let enrich = host_fn("enrich_order", ENRICH_ORDER);
    let (journal, cache) = (JournalHandle::new(), Cache::new());
    let args = Handles::of(&enrich_args());
    let null_out = stepped(
        |out, fuel_used, error| unsafe {
            out.write(ptr::null_mut());
            klisp_compiled_fn_step(
                enrich.0,
                args.ptr(),
                2,
                journal.0,
                ptr::null(),
                0,
                ptr::null_mut(),
                fuel_used,
                error,
            )
        },
        read_step,
    );
    let null_function = stepped(
        |out, fuel_used, error| unsafe {
            klisp_compiled_fn_step(
                ptr::null(),
                args.ptr(),
                2,
                journal.0,
                ptr::null(),
                0,
                out,
                fuel_used,
                error,
            )
        },
        read_step,
    );
    let null_args = stepped(
        |out, fuel_used, error| unsafe {
            klisp_compiled_fn_step_batch(
                enrich.0,
                ptr::null(),
                2,
                journal.0,
                ptr::null(),
                0,
                out,
                fuel_used,
                error,
            )
        },
        read_batch,
    );
    let null_journal = stepped(
        |out, fuel_used, error| unsafe {
            klisp_compiled_fn_step_batch(
                enrich.0,
                args.ptr(),
                2,
                ptr::null(),
                ptr::null(),
                0,
                out,
                fuel_used,
                error,
            )
        },
        read_batch,
    );
    let null_cache = stepped(
        |out, fuel_used, error| unsafe {
            klisp_compiled_fn_step_cached(
                enrich.0,
                args.ptr(),
                2,
                journal.0,
                ptr::null_mut(),
                ptr::null(),
                0,
                out,
                fuel_used,
                error,
            )
        },
        read_step,
    );
    let null_cached_journal = stepped(
        |out, fuel_used, error| unsafe {
            klisp_compiled_fn_step_cached(
                enrich.0,
                args.ptr(),
                2,
                ptr::null(),
                cache.0,
                ptr::null(),
                0,
                out,
                fuel_used,
                error,
            )
        },
        read_step,
    );
    assert_eq!(null_out.refusal(), "an output pointer is null");
    assert_eq!(null_function.refusal(), "function is null");
    assert_eq!(null_args.refusal(), "args is null but its length is 2");
    assert_eq!(null_journal.refusal(), "journal is null");
    assert_eq!(null_cache.refusal(), "cache is null");
    assert_eq!(null_cached_journal.refusal(), "journal is null");
}
