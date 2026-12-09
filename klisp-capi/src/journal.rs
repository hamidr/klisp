use std::ffi::c_char;
use std::ptr;

use klisp::{Journal, JournalEntry, Value};

use crate::args::{stored_limits, text_arg};
use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::{at, handle_arg_mut, read, read_text};
use crate::out::fill;
use crate::status::klisp_status;
use crate::string::klisp_string;
use crate::value::{klisp_value, value_arg, values_arg};
use crate::value_edn::KLISP_DEFAULT_MAX_SOURCE_BYTES;

/// The ordered log of completed io commands a stepped function replays to
/// resume (`klisp::Journal`, `io` feature). Opaque and mutable. Create one
/// with `klisp_journal_new` or `klisp_journal_from_text`, append an entry
/// per executed command with `klisp_journal_push`,
/// `klisp_journal_push_failed` or `klisp_journal_push_error`, and free it
/// with `klisp_journal_free`. A journal is not thread-safe: the host
/// serializes every call on one journal, reads included, while any call
/// pushes to it. Text views borrowed from a journal stay valid until the
/// journal is changed or freed.
#[allow(non_camel_case_types)]
pub struct klisp_journal {
    journal: Journal,
}

impl klisp_journal {
    fn into_raw(journal: Journal) -> *mut klisp_journal {
        Box::into_raw(Box::new(klisp_journal { journal }))
    }

    pub(crate) fn journal(&self) -> &Journal {
        &self.journal
    }

    fn entry(&self, index: usize) -> Result<&JournalEntry, klisp_error> {
        at(self.journal.entries().get(index), index, self.journal.len())
    }
}

/// Runs `body` on the journal behind `journal` with the command name and
/// arguments of a new entry, all checked before `body` runs.
///
/// # Safety
///
/// `journal` is null or a live journal handle no other call uses
/// meanwhile. `command` is null or valid for reading `command_len` bytes;
/// `args` is null or valid for reading `len` pointers, each null or a live
/// value handle. `out_error` is null or valid for one write.
unsafe fn push_entry(
    journal: *mut klisp_journal,
    command: *const c_char,
    command_len: usize,
    args: *const *const klisp_value,
    len: usize,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce(&mut Journal, String, Vec<Value>) -> Result<(), klisp_error>,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let journal = handle_arg_mut(journal, "journal")?;
            let command = text_arg(command, command_len, "command")?.to_string();
            let args = values_arg(args, len, "args")?;
            body(&mut journal.journal, command, args)
        })
    }
}

/// Runs `body` under the status guard and writes the journal it makes to
/// `*out_journal` as a new handle, or `NULL` on failure.
///
/// # Safety
///
/// `out_journal` and `out_error` are null or valid for one write each.
unsafe fn journal_status(
    out_journal: *mut *mut klisp_journal,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce() -> Result<Journal, klisp_error>,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_journal, ptr::null_mut(), || {
                body().map(klisp_journal::into_raw)
            })
        })
    }
}

/// Creates an empty journal (`Journal::new`) and writes it to
/// `*out_journal`; the caller frees it with `klisp_journal_free`. A null
/// `out_journal` returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `out_journal` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_new(
    out_journal: *mut *mut klisp_journal,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { journal_status(out_journal, out_error, || Ok(Journal::new())) }
}

/// Frees a journal and the text views borrowed from it. Null is a no-op.
///
/// # Safety
///
/// `journal` is null or a handle from this library that is not freed again
/// and not used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_free(journal: *mut klisp_journal) {
    value_guard((), || {
        if !journal.is_null() {
            drop(unsafe { Box::from_raw(journal) });
        }
    })
}

/// Appends a completed command and its result (`Journal::push`): the
/// command name is `command_len` bytes of UTF-8 at `command`, its
/// arguments the `len` values in `args`, and `result` the value the host
/// produced for it. Everything is copied; the handles stay the caller's.
/// `args` may be null when `len` is 0. A null `journal`, `result` or
/// argument handle, a null pointer with a non-zero length or invalid UTF-8
/// returns `KLISP_STATUS_INVALID_ARGUMENT` and appends nothing. A result
/// of the wrong type for the command is not refused here: the step that
/// replays it fails with `KLISP_CALL_ERROR_RESULT_TYPE`.
///
/// # Safety
///
/// `journal` is null or a live journal handle no other call uses
/// meanwhile. `command` is null or valid for reading `command_len` bytes.
/// `args` is null or valid for reading `len` pointers, each null or a live
/// value handle. `result` is null or a live value handle. `out_error` is
/// null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_push(
    journal: *mut klisp_journal,
    command: *const c_char,
    command_len: usize,
    args: *const *const klisp_value,
    len: usize,
    result: *const klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        push_entry(
            journal,
            command,
            command_len,
            args,
            len,
            out_error,
            |journal, command, args| {
                let result = value_arg(result, "result")?.value().clone();
                journal.push(command, args, result);
                Ok(())
            },
        )
    }
}

/// Appends a command that failed with a typed failure value, such as a
/// `defdata` variant (`Journal::push_failed`); replaying it makes the
/// program's `try` or `match` see `failed`. Arguments and failures are as
/// for `klisp_journal_push`, with `failed` in place of `result`.
///
/// # Safety
///
/// As for `klisp_journal_push`, with `failed` in place of `result`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_push_failed(
    journal: *mut klisp_journal,
    command: *const c_char,
    command_len: usize,
    args: *const *const klisp_value,
    len: usize,
    failed: *const klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        push_entry(
            journal,
            command,
            command_len,
            args,
            len,
            out_error,
            |journal, command, args| {
                let failed = value_arg(failed, "failed")?.value().clone();
                journal.push_failed(command, args, failed);
                Ok(())
            },
        )
    }
}

/// Appends a command that failed with a text message
/// (`Journal::push_error`): `message_len` bytes of UTF-8 at `message`,
/// copied, which replaying the entry fails with as a text failure value.
/// Arguments and failures are as for `klisp_journal_push`; `message` may be
/// null when `message_len` is 0.
///
/// # Safety
///
/// As for `klisp_journal_push`, with `message` null or valid for reading
/// `message_len` bytes in place of `result`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_push_error(
    journal: *mut klisp_journal,
    command: *const c_char,
    command_len: usize,
    args: *const *const klisp_value,
    len: usize,
    message: *const c_char,
    message_len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        push_entry(
            journal,
            command,
            command_len,
            args,
            len,
            out_error,
            |journal, command, args| {
                let message = text_arg(message, message_len, "message")?;
                journal.push_error(command, args, message);
                Ok(())
            },
        )
    }
}

/// Appends a completed pipe terminal and its result value to `journal`
/// (`PipeTerminal::to_journal_command` + `Journal::push`, `pipe` feature).
///
/// # Safety
///
/// `journal` is null or a live journal handle no other call uses meanwhile.
/// `terminal` and `result` are null or live handles. `out_error` is null or
/// valid for one write.
#[cfg(feature = "pipe")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_push_pipe(
    journal: *mut klisp_journal,
    terminal: *const crate::pipe::klisp_pipe_terminal,
    result: *const klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let journal = handle_arg_mut(journal, "journal")?;
            let terminal = crate::handle::handle_arg(terminal, "terminal")?.terminal();
            let result = value_arg(result, "result")?.value().clone();
            let cmd = terminal.to_journal_command();
            journal.journal.push(cmd.name, cmd.args, result);
            Ok(())
        })
    }
}

/// Appends a failed pipe terminal and its typed failure value to `journal`
/// (`PipeTerminal::to_journal_command` + `Journal::push_failed`, `pipe`
/// feature).
///
/// # Safety
///
/// `journal` is null or a live journal handle no other call uses meanwhile.
/// `terminal` and `failed` are null or live handles. `out_error` is null or
/// valid for one write.
#[cfg(feature = "pipe")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_push_pipe_failed(
    journal: *mut klisp_journal,
    terminal: *const crate::pipe::klisp_pipe_terminal,
    failed: *const klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let journal = handle_arg_mut(journal, "journal")?;
            let terminal = crate::handle::handle_arg(terminal, "terminal")?.terminal();
            let failed = value_arg(failed, "failed")?.value().clone();
            let cmd = terminal.to_journal_command();
            journal.journal.push_failed(cmd.name, cmd.args, failed);
            Ok(())
        })
    }
}

/// Appends a pipe terminal that failed with a text message to `journal`
/// (`PipeTerminal::to_journal_command` + `Journal::push_error`, `pipe`
/// feature).
///
/// # Safety
///
/// `journal` is null or a live journal handle no other call uses meanwhile.
/// `terminal` is null or a live handle. `message` is null or valid for reading
/// `message_len` bytes. `out_error` is null or valid for one write.
#[cfg(feature = "pipe")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_push_pipe_error(
    journal: *mut klisp_journal,
    terminal: *const crate::pipe::klisp_pipe_terminal,
    message: *const c_char,
    message_len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let journal = handle_arg_mut(journal, "journal")?;
            let terminal = crate::handle::handle_arg(terminal, "terminal")?.terminal();
            let message = text_arg(message, message_len, "message")?;
            let cmd = terminal.to_journal_command();
            journal.journal.push_error(cmd.name, cmd.args, message);
            Ok(())
        })
    }
}

/// Writes the number of entries in the journal to `*out_len` (0 on
/// failure).
///
/// # Safety
///
/// `journal` is null or a live journal handle no other call changes
/// meanwhile. `out_len` and `out_error` are null or valid for one write
/// each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_get_length(
    journal: *const klisp_journal,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(journal, "journal", out_len, 0, out_error, |handle| {
            Ok(handle.journal.len())
        })
    }
}

/// Writes a view of the command name of entry `index` (in execution
/// order) to `*out_text` and its byte length to `*out_len`. The view lives
/// until the journal is changed or freed. An index past the end returns
/// `KLISP_STATUS_INVALID_ARGUMENT`; on failure the non-null outputs are
/// `NULL` and 0.
///
/// # Safety
///
/// `journal` is null or a live journal handle no other call changes
/// meanwhile. Each output is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_get_entry_command(
    journal: *const klisp_journal,
    index: usize,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(journal, "journal", out_text, out_len, out_error, |handle| {
            handle.entry(index).map(|entry| entry.command.as_str())
        })
    }
}

/// Writes the number of arguments of entry `index` to `*out_count` (0 on
/// failure). An index past the end returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `journal` is null or a live journal handle no other call changes
/// meanwhile. `out_count` and `out_error` are null or valid for one write
/// each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_get_entry_arg_count(
    journal: *const klisp_journal,
    index: usize,
    out_count: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(journal, "journal", out_count, 0, out_error, |handle| {
            handle.entry(index).map(|entry| entry.args.len())
        })
    }
}

/// Writes a new handle to argument `arg` of entry `index` to `*out_value`;
/// the caller frees it with `klisp_value_free`. Either index past its end
/// returns `KLISP_STATUS_INVALID_ARGUMENT`; on failure a non-null
/// `out_value` receives `NULL`.
///
/// # Safety
///
/// `journal` is null or a live journal handle no other call changes
/// meanwhile. `out_value` and `out_error` are null or valid for one write
/// each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_get_entry_arg(
    journal: *const klisp_journal,
    index: usize,
    arg: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_entry_value(journal, index, out_value, out_error, |entry| {
            at(entry.args.get(arg), arg, entry.args.len())
        })
    }
}

/// Writes a new handle to the result of entry `index` to `*out_value`; the
/// caller frees it with `klisp_value_free`. A failed entry's result is
/// `nil` (an option without a value). Failures are as for
/// `klisp_journal_get_entry_arg`.
///
/// # Safety
///
/// As for `klisp_journal_get_entry_arg`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_get_entry_result(
    journal: *const klisp_journal,
    index: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_entry_value(journal, index, out_value, out_error, |entry| {
            Ok(&entry.result)
        })
    }
}

/// Writes whether entry `index` records a failure, from
/// `klisp_journal_push_failed` or `klisp_journal_push_error`, to `*out`
/// (`false` on failure).
///
/// # Safety
///
/// `journal` is null or a live journal handle no other call changes
/// meanwhile. `out` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_get_entry_has_failed(
    journal: *const klisp_journal,
    index: usize,
    out: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(journal, "journal", out, false, out_error, |handle| {
            handle.entry(index).map(|entry| entry.failed.is_some())
        })
    }
}

/// Writes a new handle to the failure value of entry `index` to
/// `*out_value`: the value given to `klisp_journal_push_failed`, or the
/// message of `klisp_journal_push_error` as text. The caller frees it with
/// `klisp_value_free`. An entry that did not fail returns
/// `KLISP_STATUS_INVALID_ARGUMENT`: test it first with
/// `klisp_journal_get_entry_has_failed`. Other failures are as for
/// `klisp_journal_get_entry_arg`.
///
/// # Safety
///
/// As for `klisp_journal_get_entry_arg`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_get_entry_failed(
    journal: *const klisp_journal,
    index: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_entry_value(journal, index, out_value, out_error, |entry| {
            entry
                .failed
                .as_ref()
                .ok_or_else(|| klisp_error::invalid_argument(format!("entry {index} did not fail")))
        })
    }
}

/// Writes a new handle to the value `pick` selects from entry `index`.
///
/// # Safety
///
/// As for `klisp_journal_get_entry_arg`.
unsafe fn read_entry_value(
    journal: *const klisp_journal,
    index: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
    pick: impl FnOnce(&JournalEntry) -> Result<&Value, klisp_error>,
) -> klisp_status {
    unsafe {
        read(
            journal,
            "journal",
            out_value,
            ptr::null_mut(),
            out_error,
            |handle| {
                let value = pick(handle.entry(index)?)?;
                Ok(klisp_value::into_raw(value.clone()))
            },
        )
    }
}

/// Writes the journal as versioned klisp data text (`Journal::to_text`) to
/// `*out_text` as a new `klisp_string`; the caller frees it with
/// `klisp_string_free`. Values in it use the text form of
/// `klisp_value_to_edn`. A null `journal` or `out_text` returns
/// `KLISP_STATUS_INVALID_ARGUMENT`; on failure a non-null `out_text`
/// receives `NULL`.
///
/// # Safety
///
/// `journal` is null or a live journal handle no other call changes
/// meanwhile. `out_text` and `out_error` are null or valid for one write
/// each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_to_text(
    journal: *const klisp_journal,
    out_text: *mut *mut klisp_string,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            journal,
            "journal",
            out_text,
            ptr::null_mut(),
            out_error,
            |handle| Ok(klisp_string::into_raw(handle.journal.to_text())),
        )
    }
}

/// Reads a journal from `len` bytes of UTF-8 text at `text`, written by
/// `klisp_journal_to_text`, under the default byte limit
/// `KLISP_DEFAULT_MAX_SOURCE_BYTES` (`Journal::from_text`). Writes the new
/// journal to `*out_journal`; the caller frees it with `klisp_journal_free`.
/// Values in the journal are read at any nesting depth, so walk them with
/// an explicit stack of handles.
///
/// Text that is too long, is not in the EDN subset klisp writes, is not
/// well-formed, has another
/// journal format version or lacks a field returns
/// `KLISP_STATUS_JOURNAL_ERROR`. Invalid UTF-8, a null `text` with a
/// non-zero `len` or a null `out_journal` returns
/// `KLISP_STATUS_INVALID_ARGUMENT`. On failure a non-null `out_journal`
/// receives `NULL`.
///
/// # Safety
///
/// `text` is null or valid for reading `len` bytes. `out_journal` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_from_text(
    text: *const c_char,
    len: usize,
    out_journal: *mut *mut klisp_journal,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        klisp_journal_from_text_with(
            text,
            len,
            KLISP_DEFAULT_MAX_SOURCE_BYTES,
            out_journal,
            out_error,
        )
    }
}

/// `klisp_journal_from_text` under a custom byte limit
/// (`Journal::from_text_with`): text longer than `max_bytes` bytes returns
/// `KLISP_STATUS_JOURNAL_ERROR`. Values are read at any nesting depth.
///
/// # Safety
///
/// As for `klisp_journal_from_text`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_journal_from_text_with(
    text: *const c_char,
    len: usize,
    max_bytes: usize,
    out_journal: *mut *mut klisp_journal,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        journal_status(out_journal, out_error, || {
            Ok(Journal::from_text_with(
                text_arg(text, len, "text")?,
                stored_limits(max_bytes),
            )?)
        })
    }
}

#[cfg(test)]
#[path = "journal_tests.rs"]
pub(crate) mod tests;
