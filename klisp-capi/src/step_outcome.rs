use std::ffi::c_char;
use std::ptr;

#[cfg(feature = "pipe")]
use klisp::IndexedPipe;
use klisp::{BatchStepResult, IndexedCommand, StepResult, Value};

use crate::error::klisp_error;
use crate::guard::value_guard;
use crate::handle::{at, read, read_text};
#[cfg(feature = "pipe")]
use crate::pipe::klisp_pipe_terminal;
use crate::status::klisp_status;
use crate::value::klisp_value;

/// What a step outcome holds (`io` feature).
#[allow(non_camel_case_types)]
pub type klisp_step_kind = i32;

/// Not an outcome: the get_kind functions return it for a null handle.
pub const KLISP_STEP_KIND_INVALID: klisp_step_kind = 0;

/// The function finished; its result is the outcome's value.
pub const KLISP_STEP_KIND_DONE: klisp_step_kind = 1;

/// A `klisp_step_outcome` holding the one io command the function waits
/// on: its journal index, name and arguments.
pub const KLISP_STEP_KIND_COMMAND: klisp_step_kind = 2;

/// A `klisp_batch_step_outcome` holding the frontier of io commands the
/// function waits on, each with its journal index, name and arguments.
pub const KLISP_STEP_KIND_COMMANDS: klisp_step_kind = 3;

/// A `klisp_step_outcome` holding a yielded pipe terminal (`pipe` feature):
/// read its journal index and terminal with `klisp_step_outcome_get_pipe_*`.
#[cfg(feature = "pipe")]
pub const KLISP_STEP_KIND_PIPE: klisp_step_kind = 4;

/// A `klisp_batch_step_outcome` holding yielded pipe terminals (`pipe`
/// feature): read count, indices and terminals with
/// `klisp_batch_step_outcome_get_pipe_*`.
#[cfg(feature = "pipe")]
pub const KLISP_STEP_KIND_PIPES: klisp_step_kind = 5;

/// An outcome this header does not name, from a newer klisp. Its value
/// stays apart from the named kinds so new ones never collide.
pub const KLISP_STEP_KIND_UNKNOWN: klisp_step_kind = 255;

/// The shared body of both outcome handles: a done value, or the commands
/// (or pipe terminals when `pipe` is enabled) the function waits on.
struct Outcome {
    kind: klisp_step_kind,
    done: Option<Value>,
    commands: Vec<IndexedCommand>,
    #[cfg(feature = "pipe")]
    pipes: Vec<IndexedPipe>,
}

impl Outcome {
    fn done(value: Value) -> Outcome {
        Outcome {
            kind: KLISP_STEP_KIND_DONE,
            done: Some(value),
            commands: Vec::new(),
            #[cfg(feature = "pipe")]
            pipes: Vec::new(),
        }
    }

    fn waiting(kind: klisp_step_kind, commands: Vec<IndexedCommand>) -> Outcome {
        Outcome {
            kind,
            done: None,
            commands,
            #[cfg(feature = "pipe")]
            pipes: Vec::new(),
        }
    }

    #[cfg(feature = "pipe")]
    fn waiting_pipes(kind: klisp_step_kind, pipes: Vec<IndexedPipe>) -> Outcome {
        Outcome {
            kind,
            done: None,
            commands: Vec::new(),
            pipes,
        }
    }

    fn value(&self) -> Result<*mut klisp_value, klisp_error> {
        self.done
            .clone()
            .map(klisp_value::into_raw)
            .ok_or_else(|| klisp_error::invalid_argument("the outcome is not done"))
    }

    fn commands(&self) -> Result<&[IndexedCommand], klisp_error> {
        match self.kind {
            KLISP_STEP_KIND_COMMAND | KLISP_STEP_KIND_COMMANDS => Ok(&self.commands),
            _ => Err(klisp_error::invalid_argument(
                "the outcome holds no command",
            )),
        }
    }

    fn command(&self, index: usize) -> Result<&IndexedCommand, klisp_error> {
        let commands = self.commands()?;
        at(commands.get(index), index, commands.len())
    }

    fn arg(&self, index: usize, arg: usize) -> Result<*mut klisp_value, klisp_error> {
        let args = &self.command(index)?.command.args;
        at(args.get(arg), arg, args.len()).map(|value| klisp_value::into_raw(value.clone()))
    }

    #[cfg(feature = "pipe")]
    fn pipes(&self) -> Result<&[IndexedPipe], klisp_error> {
        match self.kind {
            KLISP_STEP_KIND_PIPE | KLISP_STEP_KIND_PIPES => Ok(&self.pipes),
            _ => Err(klisp_error::invalid_argument(
                "the outcome holds no pipe terminal",
            )),
        }
    }

    #[cfg(feature = "pipe")]
    fn pipe(&self, index: usize) -> Result<&IndexedPipe, klisp_error> {
        let pipes = self.pipes()?;
        at(pipes.get(index), index, pipes.len())
    }
}

/// What one `klisp_compiled_fn_step` or `klisp_compiled_fn_step_cached`
/// produced (`klisp::StepResult`, `io` feature): the function's result
/// (`KLISP_STEP_KIND_DONE`) or the one io command it waits on
/// (`KLISP_STEP_KIND_COMMAND`). Opaque and immutable; the caller owns it
/// and frees it with `klisp_step_outcome_free`. Threads may read one
/// outcome concurrently; freeing it must not race with a read. Text views
/// borrowed from it live until it is freed.
#[allow(non_camel_case_types)]
pub struct klisp_step_outcome {
    outcome: Outcome,
}

impl klisp_step_outcome {
    pub(crate) fn into_raw(result: StepResult) -> *mut klisp_step_outcome {
        let outcome = match result {
            StepResult::Done(value) => Outcome::done(value),
            StepResult::Command { index, command } => Outcome::waiting(
                KLISP_STEP_KIND_COMMAND,
                vec![IndexedCommand { index, command }],
            ),
            #[cfg(feature = "pipe")]
            StepResult::Pipe { index, terminal } => {
                Outcome::waiting_pipes(KLISP_STEP_KIND_PIPE, vec![IndexedPipe { index, terminal }])
            }
            #[allow(unreachable_patterns)]
            _ => Outcome::waiting(KLISP_STEP_KIND_UNKNOWN, Vec::new()),
        };
        Box::into_raw(Box::new(klisp_step_outcome { outcome }))
    }
}

/// What one `klisp_compiled_fn_step_batch` produced
/// (`klisp::BatchStepResult`, `io` feature): the function's result
/// (`KLISP_STEP_KIND_DONE`) or the frontier of io commands it waits on
/// (`KLISP_STEP_KIND_COMMANDS`). Same ownership and thread rules as
/// `klisp_step_outcome`; free it with `klisp_batch_step_outcome_free`.
#[allow(non_camel_case_types)]
pub struct klisp_batch_step_outcome {
    outcome: Outcome,
}

impl klisp_batch_step_outcome {
    pub(crate) fn into_raw(result: BatchStepResult) -> *mut klisp_batch_step_outcome {
        let outcome = match result {
            BatchStepResult::Done(value) => Outcome::done(value),
            BatchStepResult::Commands(commands) => {
                Outcome::waiting(KLISP_STEP_KIND_COMMANDS, commands)
            }
            #[cfg(feature = "pipe")]
            BatchStepResult::Pipes(pipes) => Outcome::waiting_pipes(KLISP_STEP_KIND_PIPES, pipes),
            #[allow(unreachable_patterns)]
            _ => Outcome::waiting(KLISP_STEP_KIND_UNKNOWN, Vec::new()),
        };
        Box::into_raw(Box::new(klisp_batch_step_outcome { outcome }))
    }
}

/// Frees a step outcome and the views borrowed from it. Null is a no-op.
///
/// # Safety
///
/// `outcome` is null or a handle from this library that is not freed again
/// and not used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_step_outcome_free(outcome: *mut klisp_step_outcome) {
    value_guard((), || {
        if !outcome.is_null() {
            drop(unsafe { Box::from_raw(outcome) });
        }
    })
}

/// The kind of `outcome`: `KLISP_STEP_KIND_DONE` or
/// `KLISP_STEP_KIND_COMMAND`, or `KLISP_STEP_KIND_INVALID` when `outcome`
/// is null.
///
/// # Safety
///
/// `outcome` is null or a live step outcome handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_step_outcome_get_kind(
    outcome: *const klisp_step_outcome,
) -> klisp_step_kind {
    value_guard(KLISP_STEP_KIND_INVALID, || {
        unsafe { outcome.as_ref() }.map_or(KLISP_STEP_KIND_INVALID, |held| held.outcome.kind)
    })
}

/// Writes a new handle to the function's result to `*out_value`; the
/// caller frees it with `klisp_value_free`. An outcome that is not
/// `KLISP_STEP_KIND_DONE` returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// Like every `klisp_step_outcome_get_*` and
/// `klisp_batch_step_outcome_get_*` accessor: a null argument returns
/// `KLISP_STATUS_INVALID_ARGUMENT`, a failure writes `NULL` or 0 to the
/// non-null outputs, and `*out_error` receives a new `klisp_error` on
/// failure and `NULL` on success when `out_error` is not null. The command
/// accessors refuse an outcome that holds no command.
///
/// # Safety
///
/// `outcome` is null or a live step outcome handle. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_step_outcome_get_value(
    outcome: *const klisp_step_outcome,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            outcome,
            "outcome",
            out_value,
            ptr::null_mut(),
            out_error,
            |held| held.outcome.value(),
        )
    }
}

/// Writes the journal index of the command the function waits on to
/// `*out_index`: the position its entry takes when the host pushes it.
///
/// # Safety
///
/// `outcome` is null or a live step outcome handle. `out_index` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_step_outcome_get_command_index(
    outcome: *const klisp_step_outcome,
    out_index: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(outcome, "outcome", out_index, 0, out_error, |held| {
            held.outcome.command(0).map(|indexed| indexed.index)
        })
    }
}

/// Writes a view of the command's name to `*out_text` and its byte length
/// to `*out_len`: UTF-8, not NUL-terminated, borrowed from `outcome` until
/// it is freed.
///
/// # Safety
///
/// `outcome` is null or a live step outcome handle. Each output is null or
/// valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_step_outcome_get_command_name(
    outcome: *const klisp_step_outcome,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(outcome, "outcome", out_text, out_len, out_error, |held| {
            held.outcome
                .command(0)
                .map(|indexed| indexed.command.name.as_str())
        })
    }
}

/// Writes the number of the command's arguments to `*out_count`.
///
/// # Safety
///
/// `outcome` is null or a live step outcome handle. `out_count` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_step_outcome_get_command_arg_count(
    outcome: *const klisp_step_outcome,
    out_count: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(outcome, "outcome", out_count, 0, out_error, |held| {
            held.outcome
                .command(0)
                .map(|indexed| indexed.command.args.len())
        })
    }
}

/// Writes a new handle to argument `arg` of the command to `*out_value`;
/// the caller frees it with `klisp_value_free`. An index past the end
/// returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `outcome` is null or a live step outcome handle. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_step_outcome_get_command_arg(
    outcome: *const klisp_step_outcome,
    arg: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            outcome,
            "outcome",
            out_value,
            ptr::null_mut(),
            out_error,
            |held| held.outcome.arg(0, arg),
        )
    }
}

/// Frees a batch step outcome and the views borrowed from it. Null is a
/// no-op.
///
/// # Safety
///
/// `outcome` is null or a handle from this library that is not freed again
/// and not used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_batch_step_outcome_free(outcome: *mut klisp_batch_step_outcome) {
    value_guard((), || {
        if !outcome.is_null() {
            drop(unsafe { Box::from_raw(outcome) });
        }
    })
}

/// The kind of `outcome`: `KLISP_STEP_KIND_DONE` or
/// `KLISP_STEP_KIND_COMMANDS`, or `KLISP_STEP_KIND_INVALID` when `outcome`
/// is null.
///
/// # Safety
///
/// `outcome` is null or a live batch step outcome handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_batch_step_outcome_get_kind(
    outcome: *const klisp_batch_step_outcome,
) -> klisp_step_kind {
    value_guard(KLISP_STEP_KIND_INVALID, || {
        unsafe { outcome.as_ref() }.map_or(KLISP_STEP_KIND_INVALID, |held| held.outcome.kind)
    })
}

/// Writes a new handle to the function's result to `*out_value`, as
/// `klisp_step_outcome_get_value` does.
///
/// # Safety
///
/// `outcome` is null or a live batch step outcome handle. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_batch_step_outcome_get_value(
    outcome: *const klisp_batch_step_outcome,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            outcome,
            "outcome",
            out_value,
            ptr::null_mut(),
            out_error,
            |held| held.outcome.value(),
        )
    }
}

/// Writes the number of commands in the frontier to `*out_count`; the
/// command accessors take an index below it, in klisp's order.
///
/// # Safety
///
/// `outcome` is null or a live batch step outcome handle. `out_count` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_batch_step_outcome_get_command_count(
    outcome: *const klisp_batch_step_outcome,
    out_count: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(outcome, "outcome", out_count, 0, out_error, |held| {
            held.outcome.commands().map(<[IndexedCommand]>::len)
        })
    }
}

/// Writes the journal index of command `index` of the frontier to
/// `*out_index`. An `index` past the end returns
/// `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `outcome` is null or a live batch step outcome handle. `out_index` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_batch_step_outcome_get_command_index(
    outcome: *const klisp_batch_step_outcome,
    index: usize,
    out_index: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(outcome, "outcome", out_index, 0, out_error, |held| {
            held.outcome.command(index).map(|indexed| indexed.index)
        })
    }
}

/// Writes a view of the name of command `index` of the frontier to
/// `*out_text` and its byte length to `*out_len`, borrowed as
/// `klisp_step_outcome_get_command_name` describes.
///
/// # Safety
///
/// `outcome` is null or a live batch step outcome handle. Each output is
/// null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_batch_step_outcome_get_command_name(
    outcome: *const klisp_batch_step_outcome,
    index: usize,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(outcome, "outcome", out_text, out_len, out_error, |held| {
            held.outcome
                .command(index)
                .map(|indexed| indexed.command.name.as_str())
        })
    }
}

/// Writes the number of arguments of command `index` of the frontier to
/// `*out_count`.
///
/// # Safety
///
/// `outcome` is null or a live batch step outcome handle. `out_count` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_batch_step_outcome_get_command_arg_count(
    outcome: *const klisp_batch_step_outcome,
    index: usize,
    out_count: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(outcome, "outcome", out_count, 0, out_error, |held| {
            held.outcome
                .command(index)
                .map(|indexed| indexed.command.args.len())
        })
    }
}

/// Writes a new handle to argument `arg` of command `index` of the
/// frontier to `*out_value`; the caller frees it with `klisp_value_free`.
/// Either index past its end returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `outcome` is null or a live batch step outcome handle. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_batch_step_outcome_get_command_arg(
    outcome: *const klisp_batch_step_outcome,
    index: usize,
    arg: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            outcome,
            "outcome",
            out_value,
            ptr::null_mut(),
            out_error,
            |held| held.outcome.arg(index, arg),
        )
    }
}

/// Writes the journal index of the pipe terminal a `KLISP_STEP_KIND_PIPE`
/// outcome holds to `*out_index` (`pipe` feature).
///
/// # Safety
///
/// `outcome` is null or a live step outcome handle. `out_index` and
/// `out_error` are null or valid for one write each.
#[cfg(feature = "pipe")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_step_outcome_get_pipe_index(
    outcome: *const klisp_step_outcome,
    out_index: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(outcome, "outcome", out_index, 0, out_error, |held| {
            held.outcome.pipe(0).map(|indexed| indexed.index)
        })
    }
}

/// Writes a new handle to the pipe terminal a `KLISP_STEP_KIND_PIPE` outcome
/// holds to `*out_terminal`; free with `klisp_pipe_terminal_free` (`pipe`
/// feature).
///
/// # Safety
///
/// `outcome` is null or a live step outcome handle. `out_terminal` and
/// `out_error` are null or valid for one write each.
#[cfg(feature = "pipe")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_step_outcome_get_pipe_terminal(
    outcome: *const klisp_step_outcome,
    out_terminal: *mut *mut klisp_pipe_terminal,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            outcome,
            "outcome",
            out_terminal,
            ptr::null_mut(),
            out_error,
            |held| {
                held.outcome
                    .pipe(0)
                    .map(|indexed| klisp_pipe_terminal::into_raw(indexed.terminal.clone()))
            },
        )
    }
}

/// Writes the number of pipe terminals in a `KLISP_STEP_KIND_PIPES` batch
/// outcome to `*out_count` (`pipe` feature).
///
/// # Safety
///
/// `outcome` is null or a live batch step outcome handle. `out_count` and
/// `out_error` are null or valid for one write each.
#[cfg(feature = "pipe")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_batch_step_outcome_get_pipe_count(
    outcome: *const klisp_batch_step_outcome,
    out_count: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(outcome, "outcome", out_count, 0, out_error, |held| {
            held.outcome.pipes().map(<[IndexedPipe]>::len)
        })
    }
}

/// Writes the journal index of pipe terminal `index` in a batch outcome to
/// `*out_index` (`pipe` feature).
///
/// # Safety
///
/// `outcome` is null or a live batch step outcome handle. `out_index` and
/// `out_error` are null or valid for one write each.
#[cfg(feature = "pipe")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_batch_step_outcome_get_pipe_index(
    outcome: *const klisp_batch_step_outcome,
    index: usize,
    out_index: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(outcome, "outcome", out_index, 0, out_error, |held| {
            held.outcome.pipe(index).map(|indexed| indexed.index)
        })
    }
}

/// Writes a new handle to pipe terminal `index` in a batch outcome to
/// `*out_terminal`; free with `klisp_pipe_terminal_free` (`pipe` feature).
///
/// # Safety
///
/// `outcome` is null or a live batch step outcome handle. `out_terminal` and
/// `out_error` are null or valid for one write each.
#[cfg(feature = "pipe")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_batch_step_outcome_get_pipe_terminal(
    outcome: *const klisp_batch_step_outcome,
    index: usize,
    out_terminal: *mut *mut klisp_pipe_terminal,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            outcome,
            "outcome",
            out_terminal,
            ptr::null_mut(),
            out_error,
            |held| {
                held.outcome
                    .pipe(index)
                    .map(|indexed| klisp_pipe_terminal::into_raw(indexed.terminal.clone()))
            },
        )
    }
}

#[cfg(test)]
#[path = "step_outcome_tests.rs"]
pub(crate) mod tests;
