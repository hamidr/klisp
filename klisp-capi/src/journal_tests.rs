use std::collections::BTreeMap;
use std::ffi::c_char;
use std::ptr;

use klisp::{Journal, SourceLimits, Value};

use super::*;
use crate::compiled_fn::tests::{Failure, borrowed, produced};
use crate::status::{KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_JOURNAL_ERROR, KLISP_STATUS_OK};
use crate::types::tests::owned_text;
use crate::value::{klisp_value, klisp_value_free};

pub(crate) struct Owned(pub(crate) *mut klisp_journal);

impl Owned {
    pub(crate) fn new() -> Owned {
        Owned(produced(|out, error| unsafe { klisp_journal_new(out, error) }).expect("a journal"))
    }

    pub(crate) fn journal(&self) -> &Journal {
        unsafe { &(*self.0).journal }
    }

    pub(crate) fn text(&self) -> String {
        owned_text(|out, error| unsafe { klisp_journal_to_text(self.0, out, error) })
    }

    fn length(&self) -> Result<usize, Failure> {
        let mut len = 9;
        done(|error| unsafe { klisp_journal_get_length(self.0, &mut len, error) }).map(|()| len)
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { klisp_journal_free(self.0) };
    }
}

pub(crate) struct Handles(Vec<*mut klisp_value>);

impl Handles {
    pub(crate) fn of(values: &[Value]) -> Handles {
        Handles(values.iter().cloned().map(klisp_value::into_raw).collect())
    }

    pub(crate) fn ptr(&self) -> *const *const klisp_value {
        self.0.as_ptr().cast()
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    fn one(&self) -> *const klisp_value {
        self.0[0]
    }
}

impl Drop for Handles {
    fn drop(&mut self) {
        for handle in &self.0 {
            unsafe { klisp_value_free(*handle) };
        }
    }
}

pub(crate) fn done(
    call: impl FnOnce(*mut *mut klisp_error) -> klisp_status,
) -> Result<(), Failure> {
    let mut error = ptr::dangling_mut();
    let status = call(&mut error);
    if status == KLISP_STATUS_OK {
        assert!(error.is_null());
        Ok(())
    } else {
        Err(Failure::read(status, error))
    }
}

fn taken_value(value: *mut klisp_value) -> Value {
    let owned = unsafe { (*value).value().clone() };
    unsafe { klisp_value_free(value) };
    owned
}

fn push(journal: &Owned, command: &str, args: &[Value], result: &Value) -> Result<(), Failure> {
    let (args, result) = (Handles::of(args), Handles::of(std::slice::from_ref(result)));
    done(|error| unsafe {
        klisp_journal_push(
            journal.0,
            command.as_ptr().cast(),
            command.len(),
            args.ptr(),
            args.len(),
            result.one(),
            error,
        )
    })
}

fn push_failed(
    journal: &Owned,
    command: &str,
    args: &[Value],
    failed: &Value,
) -> Result<(), Failure> {
    let (args, failed) = (Handles::of(args), Handles::of(std::slice::from_ref(failed)));
    done(|error| unsafe {
        klisp_journal_push_failed(
            journal.0,
            command.as_ptr().cast(),
            command.len(),
            args.ptr(),
            args.len(),
            failed.one(),
            error,
        )
    })
}

fn push_error(
    journal: &Owned,
    command: &str,
    args: &[Value],
    message: &[u8],
) -> Result<(), Failure> {
    let args = Handles::of(args);
    done(|error| unsafe {
        klisp_journal_push_error(
            journal.0,
            command.as_ptr().cast(),
            command.len(),
            args.ptr(),
            args.len(),
            message.as_ptr().cast(),
            message.len(),
            error,
        )
    })
}

fn from_text(text: &[u8]) -> Result<Owned, Failure> {
    produced(|out, error| unsafe {
        klisp_journal_from_text(text.as_ptr().cast(), text.len(), out, error)
    })
    .map(Owned)
}

fn from_text_with(text: &[u8], max_bytes: usize, max_nesting: usize) -> Result<Owned, Failure> {
    produced(|out, error| unsafe {
        klisp_journal_from_text_with(
            text.as_ptr().cast(),
            text.len(),
            max_bytes,
            max_nesting,
            out,
            error,
        )
    })
    .map(Owned)
}

fn journal_failure(error: klisp::JournalError) -> Failure {
    Failure {
        status: KLISP_STATUS_JOURNAL_ERROR,
        message: error.to_string(),
        position: None,
        source: None,
    }
}

fn row() -> Value {
    Value::record(BTreeMap::from([
        ("id".into(), Value::Int(7)),
        ("name".into(), Value::text("Ada")),
    ]))
}

fn declined() -> Value {
    Value::variant("PayError", "Declined", Some(Value::text("card")))
}

fn sample() -> (Owned, Journal) {
    let journal = Owned::new();
    push(
        &journal,
        "db/get",
        &[Value::Int(1), Value::text("users")],
        &row(),
    )
    .unwrap();
    push_failed(&journal, "pay", &[row()], &declined()).unwrap();
    push_error(&journal, "mail", &[], b"smtp down").unwrap();
    push(&journal, "log", &[Value::text("ok")], &Value::Unit).unwrap();
    let mut rust = Journal::new();
    rust.push("db/get", vec![Value::Int(1), Value::text("users")], row());
    rust.push_failed("pay", vec![row()], declined());
    rust.push_error("mail", vec![], "smtp down");
    rust.push("log", vec![Value::text("ok")], Value::Unit);
    (journal, rust)
}

#[test]
fn given_a_new_journal_then_it_is_empty_and_renders_as_rusts_empty_journal() {
    let journal = Owned::new();
    assert_eq!(journal.length(), Ok(0));
    assert_eq!(journal.text(), Journal::new().to_text());
}

#[test]
fn given_pushes_of_each_kind_when_rendered_then_the_text_equals_rusts_journal_text() {
    let (journal, rust) = sample();
    assert_eq!(journal.journal(), &rust);
    assert_eq!(journal.text(), rust.to_text());
    assert_eq!(journal.length(), Ok(4));
}

#[test]
fn given_journal_text_when_read_back_then_the_journal_and_its_text_round_trip() {
    let (journal, rust) = sample();
    let text = journal.text();
    let restored = from_text(text.as_bytes()).expect("journal text reads back");
    assert_eq!(restored.journal(), &rust);
    assert_eq!(restored.text(), text);
    let bounded = from_text_with(text.as_bytes(), text.len(), 8).expect("within limits");
    assert_eq!(bounded.journal(), &rust);
}

#[test]
fn given_malformed_journal_text_when_read_then_the_journal_error_equals_rusts() {
    for text in [
        "",
        "{:version 2 :entries [",
        "{:version 9 :entries []}",
        "{:version 2}",
        "{:version 2 :entries [{:command \"x\"}]}",
        "[1 2 3]",
    ] {
        let expected = journal_failure(Journal::from_text(text).unwrap_err());
        assert_eq!(from_text(text.as_bytes()).err(), Some(expected), "{text}");
    }
}

#[test]
fn given_text_past_the_limits_when_read_with_them_then_the_journal_error_equals_rusts() {
    let (journal, _) = sample();
    let text = journal.text();
    for (max_bytes, max_nesting) in [(text.len() - 1, 100), (text.len(), 2), (0, 0)] {
        let limits = SourceLimits {
            max_bytes,
            max_nesting,
            ..SourceLimits::default()
        };
        let expected = journal_failure(Journal::from_text_with(&text, limits).unwrap_err());
        assert_eq!(
            from_text_with(text.as_bytes(), max_bytes, max_nesting).err(),
            Some(expected),
            "{max_bytes} {max_nesting}"
        );
    }
}

fn entry_command(journal: &Owned, index: usize) -> String {
    borrowed(|view, len, error| unsafe {
        klisp_journal_get_entry_command(journal.0, index, view, len, error)
    })
}

fn entry_arg_count(journal: &Owned, index: usize) -> Result<usize, Failure> {
    let mut count = 9;
    done(|error| unsafe { klisp_journal_get_entry_arg_count(journal.0, index, &mut count, error) })
        .map(|()| count)
}

fn entry_arg(journal: &Owned, index: usize, arg: usize) -> Result<Value, Failure> {
    produced(|out, error| unsafe { klisp_journal_get_entry_arg(journal.0, index, arg, out, error) })
        .map(taken_value)
}

fn entry_result(journal: &Owned, index: usize) -> Result<Value, Failure> {
    produced(|out, error| unsafe { klisp_journal_get_entry_result(journal.0, index, out, error) })
        .map(taken_value)
}

fn entry_has_failed(journal: &Owned, index: usize) -> Result<bool, Failure> {
    let mut failed = true;
    done(|error| unsafe {
        klisp_journal_get_entry_has_failed(journal.0, index, &mut failed, error)
    })
    .map(|()| failed)
}

fn entry_failed(journal: &Owned, index: usize) -> Result<Value, Failure> {
    produced(|out, error| unsafe { klisp_journal_get_entry_failed(journal.0, index, out, error) })
        .map(taken_value)
}

#[test]
fn given_a_journal_when_its_entries_are_read_then_each_equals_rusts_entry() {
    let (journal, rust) = sample();
    for (index, entry) in rust.entries().iter().enumerate() {
        assert_eq!(entry_command(&journal, index), entry.command);
        assert_eq!(entry_arg_count(&journal, index), Ok(entry.args.len()));
        for (arg, value) in entry.args.iter().enumerate() {
            assert_eq!(entry_arg(&journal, index, arg).as_ref(), Ok(value));
        }
        assert_eq!(entry_result(&journal, index), Ok(entry.result.clone()));
        assert_eq!(
            entry_has_failed(&journal, index),
            Ok(entry.failed.is_some())
        );
        match &entry.failed {
            Some(failed) => assert_eq!(entry_failed(&journal, index).as_ref(), Ok(failed)),
            None => assert_eq!(
                entry_failed(&journal, index).map_err(|failure| failure.message),
                Err(format!("entry {index} did not fail"))
            ),
        }
    }
    assert_eq!(entry_failed(&journal, 1), Ok(declined()));
    assert_eq!(entry_failed(&journal, 2), Ok(Value::text("smtp down")));
}

#[test]
fn given_an_index_past_the_end_then_every_entry_accessor_refuses_it() {
    let (journal, _) = sample();
    let past = "index 4 is out of range for length 4".to_string();
    let message = |failure: Failure| {
        assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
        failure.message
    };
    assert_eq!(
        entry_arg_count(&journal, 4).map_err(message),
        Err(past.clone())
    );
    assert_eq!(
        entry_arg(&journal, 4, 0).map_err(message),
        Err(past.clone())
    );
    assert_eq!(
        entry_result(&journal, 4).map_err(message),
        Err(past.clone())
    );
    assert_eq!(
        entry_has_failed(&journal, 4).map_err(message),
        Err(past.clone())
    );
    assert_eq!(
        entry_failed(&journal, 4).map_err(message),
        Err(past.clone())
    );
    assert_eq!(
        entry_arg(&journal, 0, 2).map_err(message),
        Err("index 2 is out of range for length 2".to_string())
    );
    let (mut view, mut len) = (ptr::dangling(), 9);
    let mut error = ptr::null_mut();
    let status =
        unsafe { klisp_journal_get_entry_command(journal.0, 4, &mut view, &mut len, &mut error) };
    assert_eq!(message(Failure::read(status, error)), past);
    assert!(view.is_null());
    assert_eq!(len, 0);
}

fn refused_push(
    call: impl FnOnce(*mut klisp_journal, *mut *mut klisp_error) -> klisp_status,
) -> String {
    let journal = Owned::new();
    let failure = done(|error| call(journal.0, error)).expect_err("the push is refused");
    assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!(journal.length(), Ok(0), "a refused push adds nothing");
    failure.message
}

#[test]
fn given_null_or_invalid_arguments_when_pushing_then_the_push_is_refused_and_adds_nothing() {
    let values = Handles::of(&[Value::Int(1)]);
    let one = values.one();
    let null_arg: [*const klisp_value; 1] = [ptr::null()];
    let cmd = b"cmd";
    let bad = b"\xff";
    let push_with =
        |command: *const u8, command_len: usize, args: *const *const klisp_value, len, result| {
            move |journal, error| unsafe {
                klisp_journal_push(
                    journal,
                    command.cast(),
                    command_len,
                    args,
                    len,
                    result,
                    error,
                )
            }
        };
    assert_eq!(
        refused_push(push_with(ptr::null(), 3, values.ptr(), 1, one)),
        "command is null but its length is 3"
    );
    assert_eq!(
        refused_push(push_with(bad.as_ptr(), 1, values.ptr(), 1, one)),
        "command is not valid UTF-8"
    );
    assert_eq!(
        refused_push(push_with(cmd.as_ptr(), 3, ptr::null(), 1, one)),
        "args is null but its length is 1"
    );
    assert_eq!(
        refused_push(push_with(cmd.as_ptr(), 3, null_arg.as_ptr(), 1, one)),
        "args[0] is null"
    );
    assert_eq!(
        refused_push(push_with(cmd.as_ptr(), 3, values.ptr(), 1, ptr::null())),
        "result is null"
    );
    assert_eq!(
        refused_push(|journal, error| unsafe {
            klisp_journal_push_failed(
                journal,
                cmd.as_ptr().cast(),
                3,
                values.ptr(),
                1,
                ptr::null(),
                error,
            )
        }),
        "failed is null"
    );
    assert_eq!(
        refused_push(|journal, error| unsafe {
            klisp_journal_push_failed(journal, bad.as_ptr().cast(), 1, values.ptr(), 1, one, error)
        }),
        "command is not valid UTF-8"
    );
    assert_eq!(
        refused_push(|journal, error| unsafe {
            klisp_journal_push_error(
                journal,
                cmd.as_ptr().cast(),
                3,
                values.ptr(),
                1,
                bad.as_ptr().cast(),
                1,
                error,
            )
        }),
        "message is not valid UTF-8"
    );
    assert_eq!(
        refused_push(|journal, error| unsafe {
            klisp_journal_push_error(
                journal,
                cmd.as_ptr().cast(),
                3,
                null_arg.as_ptr(),
                1,
                cmd.as_ptr().cast(),
                3,
                error,
            )
        }),
        "args[0] is null"
    );
    let journal_null = |call: &dyn Fn(*mut *mut klisp_error) -> klisp_status| {
        let failure = done(call).expect_err("a null journal is refused");
        assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
        failure.message
    };
    let null = ptr::null_mut();
    assert_eq!(
        journal_null(&|error| unsafe {
            klisp_journal_push(null, cmd.as_ptr().cast(), 3, ptr::null(), 0, one, error)
        }),
        "journal is null"
    );
    assert_eq!(
        journal_null(&|error| unsafe {
            klisp_journal_push_failed(null, cmd.as_ptr().cast(), 3, ptr::null(), 0, one, error)
        }),
        "journal is null"
    );
    assert_eq!(
        journal_null(&|error| unsafe {
            klisp_journal_push_error(
                null,
                cmd.as_ptr().cast(),
                3,
                ptr::null(),
                0,
                cmd.as_ptr().cast(),
                3,
                error,
            )
        }),
        "journal is null"
    );
}

#[test]
fn given_an_empty_command_and_no_args_when_pushing_then_it_is_recorded_as_rust_records_it() {
    let journal = Owned::new();
    let empty: [u8; 0] = [];
    done(|error| unsafe {
        klisp_journal_push(
            journal.0,
            ptr::null(),
            0,
            ptr::null(),
            0,
            Handles::of(&[Value::Unit]).one(),
            error,
        )
    })
    .unwrap();
    push_error(&journal, "x", &[], &empty).unwrap();
    let mut rust = Journal::new();
    rust.push("", vec![], Value::Unit);
    rust.push_error("x", vec![], "");
    assert_eq!(journal.journal(), &rust);
}

#[test]
fn given_null_handles_or_outputs_then_new_text_and_getters_refuse_and_clear_outputs() {
    let refused = |status: klisp_status, error: *mut klisp_error| {
        let failure = Failure::read(status, error);
        assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
        failure.message
    };
    let mut error = ptr::null_mut();
    let status = unsafe { klisp_journal_new(ptr::null_mut(), &mut error) };
    assert_eq!(refused(status, error), "an output pointer is null");
    let mut string = ptr::dangling_mut();
    let status = unsafe { klisp_journal_to_text(ptr::null(), &mut string, &mut error) };
    assert_eq!(refused(status, error), "journal is null");
    assert!(string.is_null());
    let mut len = 9;
    let status = unsafe { klisp_journal_get_length(ptr::null(), &mut len, &mut error) };
    assert_eq!(refused(status, error), "journal is null");
    assert_eq!(len, 0);
    let mut out = ptr::dangling_mut();
    let status = unsafe { klisp_journal_get_entry_result(ptr::null(), 0, &mut out, &mut error) };
    assert_eq!(refused(status, error), "journal is null");
    assert!(out.is_null());
    let bad: *const c_char = b"\xff".as_ptr().cast();
    let mut journal = ptr::dangling_mut();
    let status = unsafe { klisp_journal_from_text(bad, 1, &mut journal, &mut error) };
    assert_eq!(refused(status, error), "text is not valid UTF-8");
    assert!(journal.is_null());
    let status = unsafe { klisp_journal_from_text(ptr::null(), 3, &mut journal, &mut error) };
    assert_eq!(refused(status, error), "text is null but its length is 3");
    let text = Journal::new().to_text();
    let status = unsafe {
        klisp_journal_from_text(
            text.as_ptr().cast(),
            text.len(),
            ptr::null_mut(),
            &mut error,
        )
    };
    assert_eq!(refused(status, error), "an output pointer is null");
    unsafe { klisp_journal_free(ptr::null_mut()) };
}
