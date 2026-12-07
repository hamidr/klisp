use std::ptr;

use klisp::{BatchStepResult, Command, IndexedCommand, StepResult, Value};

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

    fn of(indexed: IndexedCommand) -> Issued {
        Issued::new(indexed.index, &indexed.command.name, &indexed.command.args)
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
                Step::Command(Issued::of(IndexedCommand { index, command }))
            }
            other => panic!("unexpected step result {other:?}"),
        }
    }
}

/// A batch step outcome as read through the C API.
#[derive(Debug, PartialEq)]
pub(crate) enum Batch {
    Done(Value),
    Commands(Vec<Issued>),
}

impl Batch {
    pub(crate) fn of(result: BatchStepResult) -> Batch {
        match result {
            BatchStepResult::Done(value) => Batch::Done(value),
            BatchStepResult::Commands(commands) => {
                Batch::Commands(commands.into_iter().map(Issued::of).collect())
            }
            other => panic!("unexpected batch step result {other:?}"),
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

fn read_batch_command(outcome: *const klisp_batch_step_outcome, index: usize) -> Issued {
    let count = count_out(|out, error| unsafe {
        klisp_batch_step_outcome_get_command_arg_count(outcome, index, out, error)
    });
    Issued {
        index: count_out(|out, error| unsafe {
            klisp_batch_step_outcome_get_command_index(outcome, index, out, error)
        })
        .unwrap(),
        name: borrowed(|view, len, error| unsafe {
            klisp_batch_step_outcome_get_command_name(outcome, index, view, len, error)
        }),
        args: (0..count.unwrap())
            .map(|arg| {
                value_out(|out, error| unsafe {
                    klisp_batch_step_outcome_get_command_arg(outcome, index, arg, out, error)
                })
                .unwrap()
            })
            .collect(),
    }
}

/// Reads a batch step outcome through the accessors its kind allows, then
/// frees it.
pub(crate) fn read_batch(outcome: *mut klisp_batch_step_outcome) -> Batch {
    let read = match unsafe { klisp_batch_step_outcome_get_kind(outcome) } {
        KLISP_STEP_KIND_DONE => Batch::Done(
            value_out(|out, error| unsafe {
                klisp_batch_step_outcome_get_value(outcome, out, error)
            })
            .unwrap(),
        ),
        KLISP_STEP_KIND_COMMANDS => {
            let count = count_out(|out, error| unsafe {
                klisp_batch_step_outcome_get_command_count(outcome, out, error)
            });
            Batch::Commands(
                (0..count.unwrap())
                    .map(|index| read_batch_command(outcome, index))
                    .collect(),
            )
        }
        kind => panic!("unexpected batch step kind {kind}"),
    };
    unsafe { klisp_batch_step_outcome_free(outcome) };
    read
}

fn command(index: usize, name: &str, args: &[Value]) -> IndexedCommand {
    IndexedCommand {
        index,
        command: Command {
            name: name.to_string(),
            args: args.to_vec(),
        },
    }
}

fn pending() -> StepResult {
    let IndexedCommand { index, command } =
        command(2, "db/get", &[Value::Int(1), Value::text("x")]);
    StepResult::Command { index, command }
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
fn given_each_batch_result_when_read_through_the_accessors_then_it_equals_rusts() {
    let commands = vec![
        command(0, "fetch", &[Value::text("a")]),
        command(1, "tick", &[]),
    ];
    for result in [
        BatchStepResult::Done(Value::text("ok")),
        BatchStepResult::Commands(commands),
    ] {
        let read = read_batch(klisp_batch_step_outcome::into_raw(result.clone()));
        assert_eq!(read, Batch::of(result));
    }
}

#[test]
fn given_the_step_kinds_then_they_are_distinct_with_invalid_zero_and_unknown_apart() {
    let mut kinds = vec![
        KLISP_STEP_KIND_INVALID,
        KLISP_STEP_KIND_DONE,
        KLISP_STEP_KIND_COMMAND,
        KLISP_STEP_KIND_COMMANDS,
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
fn given_a_done_batch_when_its_commands_are_read_then_they_are_refused() {
    let outcome = klisp_batch_step_outcome::into_raw(BatchStepResult::Done(Value::Unit));
    let message = refusal(count_out(|out, error| unsafe {
        klisp_batch_step_outcome_get_command_count(outcome, out, error)
    }));
    assert_eq!(message, "the outcome holds no command");
    unsafe { klisp_batch_step_outcome_free(outcome) };
    let outcome =
        klisp_batch_step_outcome::into_raw(BatchStepResult::Commands(vec![command(0, "t", &[])]));
    let message = refusal(value_out(|out, error| unsafe {
        klisp_batch_step_outcome_get_value(outcome, out, error)
    }));
    assert_eq!(message, "the outcome is not done");
    unsafe { klisp_batch_step_outcome_free(outcome) };
}

#[test]
fn given_an_index_past_the_end_when_read_then_it_is_refused() {
    let step = klisp_step_outcome::into_raw(pending());
    let message = refusal(value_out(|out, error| unsafe {
        klisp_step_outcome_get_command_arg(step, 2, out, error)
    }));
    assert_eq!(message, "index 2 is out of range for length 2");
    unsafe { klisp_step_outcome_free(step) };
    let batch = klisp_batch_step_outcome::into_raw(BatchStepResult::Commands(vec![command(
        0,
        "t",
        &[Value::Unit],
    )]));
    let messages = [
        refusal(count_out(|out, error| unsafe {
            klisp_batch_step_outcome_get_command_index(batch, 1, out, error)
        })),
        refusal(count_out(|out, error| unsafe {
            klisp_batch_step_outcome_get_command_arg_count(batch, 1, out, error)
        })),
        refusal(value_out(|out, error| unsafe {
            klisp_batch_step_outcome_get_command_arg(batch, 1, 0, out, error)
        })),
    ];
    assert!(
        messages
            .iter()
            .all(|message| message == "index 1 is out of range for length 1")
    );
    let message = refusal(value_out(|out, error| unsafe {
        klisp_batch_step_outcome_get_command_arg(batch, 0, 1, out, error)
    }));
    assert_eq!(message, "index 1 is out of range for length 1");
    unsafe { klisp_batch_step_outcome_free(batch) };
}

#[test]
fn given_null_outcomes_then_kind_is_invalid_reads_are_refused_and_free_is_a_no_op() {
    assert_eq!(
        unsafe { klisp_step_outcome_get_kind(ptr::null()) },
        KLISP_STEP_KIND_INVALID
    );
    assert_eq!(
        unsafe { klisp_batch_step_outcome_get_kind(ptr::null()) },
        KLISP_STEP_KIND_INVALID
    );
    let messages = [
        refusal(value_out(|out, error| unsafe {
            klisp_step_outcome_get_value(ptr::null(), out, error)
        })),
        refusal(count_out(|out, error| unsafe {
            klisp_step_outcome_get_command_index(ptr::null(), out, error)
        })),
        refusal(value_out(|out, error| unsafe {
            klisp_batch_step_outcome_get_value(ptr::null(), out, error)
        })),
        refusal(count_out(|out, error| unsafe {
            klisp_batch_step_outcome_get_command_count(ptr::null(), out, error)
        })),
    ];
    assert!(messages.iter().all(|message| message == "outcome is null"));
    unsafe { klisp_step_outcome_free(ptr::null_mut()) };
    unsafe { klisp_batch_step_outcome_free(ptr::null_mut()) };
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
