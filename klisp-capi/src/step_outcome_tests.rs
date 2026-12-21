use std::ptr;

use klisp::{Command, StepResult, Value};

use super::*;
use crate::compiled_fn::tests::{Failure, borrowed, produced};
use crate::journal::tests::done;
use crate::status::KLISP_STATUS_INVALID_ARGUMENT;
use crate::value::klisp_value_free;

/// A command an outcome asks the host to run, as read through the C API.
#[derive(Debug, PartialEq)]
pub(crate) struct Issued {
    pub(crate) index: usize,
    pub(crate) name: String,
    pub(crate) args: Vec<Value>,
}

impl Issued {
    pub(crate) fn new(index: usize, name: &str, args: &[Value]) -> Issued {
        Issued {
            index,
            name: name.to_string(),
            args: args.to_vec(),
        }
    }
}

/// A step outcome as read through the C API.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    Done(Value),
    Command(Issued),
}

impl Step {
    pub(crate) fn of(result: StepResult) -> Step {
        match result {
            StepResult::Done(value) => Step::Done(value),
            StepResult::Command { index, command } => {
                Step::Command(Issued::new(index, &command.name, &command.args))
            }
            other => panic!("unexpected step result {other:?}"),
        }
    }
}

fn value_out(
    call: impl FnOnce(*mut *mut klisp_value, *mut *mut klisp_error) -> klisp_status,
) -> Result<Value, Failure> {
    produced(call).map(|handle| {
        let value = unsafe { (*handle).value().clone() };
        unsafe { klisp_value_free(handle) };
        value
    })
}

fn count_out(
    call: impl FnOnce(*mut usize, *mut *mut klisp_error) -> klisp_status,
) -> Result<usize, Failure> {
    let mut count = 9;
    let result = done(|error| call(&mut count, error)).map(|()| count);
    if result.is_err() {
        assert_eq!(count, 0, "a failed read writes 0");
    }
    result
}

/// Reads a step outcome through the accessors its kind allows, then frees it.
pub(crate) fn read_step(outcome: *mut klisp_step_outcome) -> Step {
    let read = match unsafe { klisp_step_outcome_get_kind(outcome) } {
        KLISP_STEP_KIND_DONE => Step::Done(
            value_out(|out, error| unsafe { klisp_step_outcome_get_value(outcome, out, error) })
                .unwrap(),
        ),
        KLISP_STEP_KIND_COMMAND => {
            let index = count_out(|out, error| unsafe {
                klisp_step_outcome_get_command_index(outcome, out, error)
            });
            let count = count_out(|out, error| unsafe {
                klisp_step_outcome_get_command_arg_count(outcome, out, error)
            });
            Step::Command(Issued {
                index: index.unwrap(),
                name: borrowed(|view, len, error| unsafe {
                    klisp_step_outcome_get_command_name(outcome, view, len, error)
                }),
                args: (0..count.unwrap())
                    .map(|arg| {
                        value_out(|out, error| unsafe {
                            klisp_step_outcome_get_command_arg(outcome, arg, out, error)
                        })
                        .unwrap()
                    })
                    .collect(),
            })
        }
        kind => panic!("unexpected step kind {kind}"),
    };
    unsafe { klisp_step_outcome_free(outcome) };
    read
}

fn pending() -> StepResult {
    StepResult::Command {
        index: 2,
        command: Command {
            name: "db/get".to_string(),
            args: vec![Value::Int(1), Value::text("x")],
        },
    }
}

fn refusal(failure: Result<impl std::fmt::Debug, Failure>) -> String {
    let failure = failure.expect_err("the read is refused");
    assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
    failure.message
}

#[test]
fn given_each_step_result_when_read_through_the_accessors_then_it_equals_rusts() {
    for result in [StepResult::Done(Value::Int(7)), pending()] {
        let read = read_step(klisp_step_outcome::into_raw(result.clone()));
        assert_eq!(read, Step::of(result));
    }
}

#[test]
fn given_the_step_kinds_then_they_are_distinct_with_invalid_zero_and_unknown_apart() {
    let mut kinds = vec![
        KLISP_STEP_KIND_INVALID,
        KLISP_STEP_KIND_DONE,
        KLISP_STEP_KIND_COMMAND,
        KLISP_STEP_KIND_PIPE,
        KLISP_STEP_KIND_UNKNOWN,
    ];
    assert_eq!((KLISP_STEP_KIND_INVALID, KLISP_STEP_KIND_UNKNOWN), (0, 255));
    kinds.sort();
    kinds.dedup();
    assert_eq!(kinds.len(), 5);
}

#[test]
fn given_a_done_outcome_when_command_fields_are_read_then_each_is_refused() {
    let outcome = klisp_step_outcome::into_raw(StepResult::Done(Value::Unit));
    let messages = [
        refusal(count_out(|out, error| unsafe {
            klisp_step_outcome_get_command_index(outcome, out, error)
        })),
        refusal(count_out(|out, error| unsafe {
            klisp_step_outcome_get_command_arg_count(outcome, out, error)
        })),
        refusal(value_out(|out, error| unsafe {
            klisp_step_outcome_get_command_arg(outcome, 0, out, error)
        })),
        refusal(produced(|out: *mut *mut std::ffi::c_char, error| unsafe {
            let mut len = 9;
            let status = klisp_step_outcome_get_command_name(outcome, out.cast(), &mut len, error);
            assert_eq!(len, 0);
            status
        })),
    ];
    assert!(
        messages
            .iter()
            .all(|message| message == "the outcome holds no command")
    );
    unsafe { klisp_step_outcome_free(outcome) };
}

#[test]
fn given_a_command_outcome_when_its_value_is_read_then_it_is_refused() {
    let outcome = klisp_step_outcome::into_raw(pending());
    let message = refusal(value_out(|out, error| unsafe {
        klisp_step_outcome_get_value(outcome, out, error)
    }));
    assert_eq!(message, "the outcome is not done");
    unsafe { klisp_step_outcome_free(outcome) };
}

#[test]
fn given_an_index_past_the_end_when_read_then_it_is_refused() {
    let step = klisp_step_outcome::into_raw(pending());
    let message = refusal(value_out(|out, error| unsafe {
        klisp_step_outcome_get_command_arg(step, 2, out, error)
    }));
    assert_eq!(message, "index 2 is out of range for length 2");
    unsafe { klisp_step_outcome_free(step) };
}

#[test]
fn given_null_outcomes_then_kind_is_invalid_reads_are_refused_and_free_is_a_no_op() {
    assert_eq!(
        unsafe { klisp_step_outcome_get_kind(ptr::null()) },
        KLISP_STEP_KIND_INVALID
    );
    let messages = [
        refusal(value_out(|out, error| unsafe {
            klisp_step_outcome_get_value(ptr::null(), out, error)
        })),
        refusal(count_out(|out, error| unsafe {
            klisp_step_outcome_get_command_index(ptr::null(), out, error)
        })),
    ];
    assert!(messages.iter().all(|message| message == "outcome is null"));
    unsafe { klisp_step_outcome_free(ptr::null_mut()) };
}

#[test]
fn given_null_outputs_when_an_outcome_is_read_then_the_read_is_refused() {
    let outcome = klisp_step_outcome::into_raw(StepResult::Done(Value::Int(1)));
    let mut error = ptr::null_mut();
    let status = unsafe { klisp_step_outcome_get_value(outcome, ptr::null_mut(), &mut error) };
    assert_eq!(
        Failure::read(status, error).message,
        "an output pointer is null"
    );
    unsafe { klisp_step_outcome_free(outcome) };
}
