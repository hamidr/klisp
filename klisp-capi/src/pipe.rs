use std::ffi::c_char;
use std::ptr;
use std::sync::{Arc, OnceLock};

use klisp::{Func, PipeHead, PipeStage, PipeTerminal, PipeVal, Value};

use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::{at, handle_arg, read, read_text};
use crate::status::klisp_status;
use crate::value::klisp_value;

/// The head source kind of a `klisp_pipe` (`PipeHead`, `pipe` feature).
#[allow(non_camel_case_types)]
pub type klisp_pipe_head_kind = i32;

/// Not a pipe: `klisp_pipe_get_head_kind` returns it for a null handle.
pub const KLISP_PIPE_HEAD_KIND_INVALID: klisp_pipe_head_kind = 0;

/// `(pipe/from-list xs)`: read items with `klisp_pipe_get_head_list_length` and `_item`.
pub const KLISP_PIPE_HEAD_KIND_FROM_LIST: klisp_pipe_head_kind = 1;

/// `(pipe/empty)`: yields no elements.
pub const KLISP_PIPE_HEAD_KIND_EMPTY: klisp_pipe_head_kind = 2;

/// `(pipe/once v)`: read `v` with `klisp_pipe_get_head_value`.
pub const KLISP_PIPE_HEAD_KIND_ONCE: klisp_pipe_head_kind = 3;

/// `(pipe/iterate init step)`: read `init` with `klisp_pipe_get_head_value` and `step` with `klisp_pipe_get_head_func`.
pub const KLISP_PIPE_HEAD_KIND_ITERATE: klisp_pipe_head_kind = 4;

/// `(pipe/unfold seed step)`: read `seed` with `klisp_pipe_get_head_value` and `step` with `klisp_pipe_get_head_func`.
pub const KLISP_PIPE_HEAD_KIND_UNFOLD: klisp_pipe_head_kind = 5;

/// Host source registered via `klisp_dialect_builder_add_pipe_source`: read name and args with `klisp_pipe_get_head_source_*`.
pub const KLISP_PIPE_HEAD_KIND_SOURCE: klisp_pipe_head_kind = 6;

/// `(pipe/merge p1 p2 ...)`: read input pipes with `klisp_pipe_get_head_input_count` and `_input`.
pub const KLISP_PIPE_HEAD_KIND_MERGE: klisp_pipe_head_kind = 7;

/// `(pipe/zip p1 p2)`: read the two input pipes with `klisp_pipe_get_head_input_count` (2) and `_input`.
pub const KLISP_PIPE_HEAD_KIND_ZIP: klisp_pipe_head_kind = 8;

/// A head kind this header does not name, from a newer klisp.
pub const KLISP_PIPE_HEAD_KIND_UNKNOWN: klisp_pipe_head_kind = 255;

/// The operator kind of one stage in a `klisp_pipe` (`PipeStage`, `pipe` feature).
#[allow(non_camel_case_types)]
pub type klisp_pipe_stage_kind = i32;

/// Not a stage: `klisp_pipe_get_stage_kind` returns it for a null handle or out-of-range index.
pub const KLISP_PIPE_STAGE_KIND_INVALID: klisp_pipe_stage_kind = 0;

/// `(pipe/map p f)`: read `f` with `klisp_pipe_get_stage_func`.
pub const KLISP_PIPE_STAGE_KIND_MAP: klisp_pipe_stage_kind = 1;

/// `(pipe/filter p f)`: read `f` with `klisp_pipe_get_stage_func`.
pub const KLISP_PIPE_STAGE_KIND_FILTER: klisp_pipe_stage_kind = 2;

/// `(pipe/filter-map p f)`: read `f` with `klisp_pipe_get_stage_func`.
pub const KLISP_PIPE_STAGE_KIND_FILTER_MAP: klisp_pipe_stage_kind = 3;

/// `(pipe/flat-map p f)`: read `f` with `klisp_pipe_get_stage_func`.
pub const KLISP_PIPE_STAGE_KIND_FLAT_MAP: klisp_pipe_stage_kind = 4;

/// `(pipe/scan p init step)`: read `init` with `klisp_pipe_get_stage_init` and `step` with `klisp_pipe_get_stage_func`.
pub const KLISP_PIPE_STAGE_KIND_SCAN: klisp_pipe_stage_kind = 5;

/// `(pipe/take p n)`: read `n` with `klisp_pipe_get_stage_int`.
pub const KLISP_PIPE_STAGE_KIND_TAKE: klisp_pipe_stage_kind = 6;

/// `(pipe/drop p n)`: read `n` with `klisp_pipe_get_stage_int`.
pub const KLISP_PIPE_STAGE_KIND_DROP: klisp_pipe_stage_kind = 7;

/// `(pipe/take-while p f)`: read `f` with `klisp_pipe_get_stage_func`.
pub const KLISP_PIPE_STAGE_KIND_TAKE_WHILE: klisp_pipe_stage_kind = 8;

/// `(pipe/chunks p n)`: read `n` with `klisp_pipe_get_stage_int`.
pub const KLISP_PIPE_STAGE_KIND_CHUNKS: klisp_pipe_stage_kind = 9;

/// `(pipe/enumerate p)`: pairs each element with its zero-based index.
pub const KLISP_PIPE_STAGE_KIND_ENUMERATE: klisp_pipe_stage_kind = 10;

/// `(pipe/chunks-timeout p size timeout_ms)`: read `size` with `klisp_pipe_get_stage_int` and `timeout_ms` with `klisp_pipe_get_stage_timeout_ms`.
pub const KLISP_PIPE_STAGE_KIND_CHUNKS_TIMEOUT: klisp_pipe_stage_kind = 11;

/// `(pipe/throttle p ms)`: read `ms` with `klisp_pipe_get_stage_int`.
pub const KLISP_PIPE_STAGE_KIND_THROTTLE: klisp_pipe_stage_kind = 12;

/// `(pipe/debounce p ms)`: read `ms` with `klisp_pipe_get_stage_int`.
pub const KLISP_PIPE_STAGE_KIND_DEBOUNCE: klisp_pipe_stage_kind = 13;

/// `(pipe/timeout p ms)`: read `ms` with `klisp_pipe_get_stage_int`.
pub const KLISP_PIPE_STAGE_KIND_TIMEOUT: klisp_pipe_stage_kind = 14;

/// `(pipe/delay-by p ms)`: read `ms` with `klisp_pipe_get_stage_int`.
pub const KLISP_PIPE_STAGE_KIND_DELAY_BY: klisp_pipe_stage_kind = 15;

/// A stage kind this header does not name, from a newer klisp.
pub const KLISP_PIPE_STAGE_KIND_UNKNOWN: klisp_pipe_stage_kind = 255;

/// The terminal operation kind of a `klisp_pipe_terminal` (`PipeTerminal`, `pipe` feature).
#[allow(non_camel_case_types)]
pub type klisp_pipe_terminal_kind = i32;

/// Not a terminal: `klisp_pipe_terminal_get_kind` returns it for a null handle.
pub const KLISP_PIPE_TERMINAL_KIND_INVALID: klisp_pipe_terminal_kind = 0;

/// `(pipe/fold pipe init step)`: read `pipe`, `init`, and `step`.
pub const KLISP_PIPE_TERMINAL_KIND_FOLD: klisp_pipe_terminal_kind = 1;

/// `(pipe/collect pipe)`: read `pipe`.
pub const KLISP_PIPE_TERMINAL_KIND_COLLECT: klisp_pipe_terminal_kind = 2;

/// `(pipe/first pipe)`: read `pipe`.
pub const KLISP_PIPE_TERMINAL_KIND_FIRST: klisp_pipe_terminal_kind = 3;

/// `(pipe/count pipe)`: read `pipe`.
pub const KLISP_PIPE_TERMINAL_KIND_COUNT: klisp_pipe_terminal_kind = 4;

/// `(pipe/for-each pipe action)`: read `pipe` and `action`.
pub const KLISP_PIPE_TERMINAL_KIND_FOR_EACH: klisp_pipe_terminal_kind = 5;

/// A terminal kind this header does not name, from a newer klisp.
pub const KLISP_PIPE_TERMINAL_KIND_UNKNOWN: klisp_pipe_terminal_kind = 255;

/// A captured klisp function callback (`klisp::Func`, `pipe` feature) extracted
/// from a pipe head, stage, or terminal. Opaque, immutable, and refcounted;
/// run it with `klisp_compiled_fn_apply_func` or `klisp_compiled_fn_step_func`
/// against the `klisp_compiled_fn` that produced it, and free it with
/// `klisp_func_free`.
#[allow(non_camel_case_types)]
pub struct klisp_func {
    func: Func,
}

impl klisp_func {
    pub(crate) fn into_raw(func: Func) -> *mut klisp_func {
        Arc::into_raw(Arc::new(klisp_func { func })).cast_mut()
    }

    pub(crate) fn func(&self) -> &Func {
        &self.func
    }
}

/// Returns a new handle to the same captured function; free it with
/// `klisp_func_free`. Returns `NULL` when `func` is null.
///
/// # Safety
///
/// `func` is null or a live `klisp_func` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_func_clone(func: *const klisp_func) -> *mut klisp_func {
    value_guard(ptr::null_mut(), || {
        if func.is_null() {
            return ptr::null_mut();
        }
        unsafe { Arc::increment_strong_count(func) };
        func.cast_mut()
    })
}

/// Releases one handle to a captured function. Null is a no-op.
///
/// # Safety
///
/// `func` is null or a handle from this library not freed again or used after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_func_free(func: *mut klisp_func) {
    value_guard((), || {
        if !func.is_null() {
            drop(unsafe { Arc::from_raw(func.cast_const()) });
        }
    })
}

/// A pure, immutable stream pipeline blueprint (`Arc<klisp::PipeVal>`, `pipe`
/// feature): one head (`PipeHead`) followed by zero or more stages
/// (`PipeStage`). Opaque and refcounted; free with `klisp_pipe_free`.
#[allow(non_camel_case_types)]
pub struct klisp_pipe {
    pipe: Arc<PipeVal>,
    stage_prefix_ids: OnceLock<Box<[u64]>>,
}

impl klisp_pipe {
    pub(crate) fn into_raw(pipe: Arc<PipeVal>) -> *mut klisp_pipe {
        Arc::into_raw(Arc::new(klisp_pipe {
            pipe,
            stage_prefix_ids: OnceLock::new(),
        }))
        .cast_mut()
    }

    fn stage_prefix_ids(&self) -> &[u64] {
        self.stage_prefix_ids.get_or_init(|| {
            let mut ids: Vec<u64> = self
                .pipe
                .stage_prefixes()
                .map(|(id, _)| id.as_raw() as u64)
                .collect();
            ids.reverse();
            ids.into_boxed_slice()
        })
    }

    pub(crate) fn pipe(&self) -> &Arc<PipeVal> {
        &self.pipe
    }

    fn stage(&self, index: usize) -> Result<&PipeStage, klisp_error> {
        let len = self.pipe.stages().len();
        at(self.pipe.stages().nth(index), index, len)
    }
}

/// Returns a new handle to the same pipe blueprint; free it with
/// `klisp_pipe_free`. Returns `NULL` when `pipe` is null.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_clone(pipe: *const klisp_pipe) -> *mut klisp_pipe {
    value_guard(ptr::null_mut(), || {
        if pipe.is_null() {
            return ptr::null_mut();
        }
        unsafe { Arc::increment_strong_count(pipe) };
        pipe.cast_mut()
    })
}

/// Releases one handle to a pipe blueprint. Null is a no-op.
///
/// # Safety
///
/// `pipe` is null or a handle from this library not freed again or used after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_free(pipe: *mut klisp_pipe) {
    value_guard((), || {
        if !pipe.is_null() {
            drop(unsafe { Arc::from_raw(pipe.cast_const()) });
        }
    })
}

/// Returns the head kind of `pipe`, or `KLISP_PIPE_HEAD_KIND_INVALID` if null.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_head_kind(pipe: *const klisp_pipe) -> klisp_pipe_head_kind {
    value_guard(KLISP_PIPE_HEAD_KIND_INVALID, || {
        let Some(held) = (unsafe { pipe.as_ref() }) else {
            return KLISP_PIPE_HEAD_KIND_INVALID;
        };
        match held.pipe.head() {
            PipeHead::FromList(_) => KLISP_PIPE_HEAD_KIND_FROM_LIST,
            PipeHead::Empty => KLISP_PIPE_HEAD_KIND_EMPTY,
            PipeHead::Once(_) => KLISP_PIPE_HEAD_KIND_ONCE,
            PipeHead::Iterate { .. } => KLISP_PIPE_HEAD_KIND_ITERATE,
            PipeHead::Unfold { .. } => KLISP_PIPE_HEAD_KIND_UNFOLD,
            PipeHead::Source { .. } => KLISP_PIPE_HEAD_KIND_SOURCE,
            PipeHead::Merge(_) => KLISP_PIPE_HEAD_KIND_MERGE,
            PipeHead::Zip(..) => KLISP_PIPE_HEAD_KIND_ZIP,
        }
    })
}

/// Writes the item count of a `KLISP_PIPE_HEAD_KIND_FROM_LIST` head to `*out_len`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_len` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_head_list_length(
    pipe: *const klisp_pipe,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(pipe, "pipe", out_len, 0, out_error, |held| {
            match held.pipe.head() {
                PipeHead::FromList(list) => Ok(list.len()),
                _ => Err(klisp_error::invalid_argument("pipe head is not FROM_LIST")),
            }
        })
    }
}

/// Writes item `index` of a `KLISP_PIPE_HEAD_KIND_FROM_LIST` head to `*out_value`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_value` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_head_list_item(
    pipe: *const klisp_pipe,
    index: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            pipe,
            "pipe",
            out_value,
            ptr::null_mut(),
            out_error,
            |held| match held.pipe.head() {
                PipeHead::FromList(list) => at(list.as_slice().get(index), index, list.len())
                    .map(|v| klisp_value::into_raw(v.clone())),
                _ => Err(klisp_error::invalid_argument("pipe head is not FROM_LIST")),
            },
        )
    }
}

/// Writes the initial value of a `ONCE`, `ITERATE` (`init`), or `UNFOLD` (`seed`)
/// head to `*out_value`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_value` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_head_value(
    pipe: *const klisp_pipe,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            pipe,
            "pipe",
            out_value,
            ptr::null_mut(),
            out_error,
            |held| match held.pipe.head() {
                PipeHead::Once(v)
                | PipeHead::Iterate { init: v, .. }
                | PipeHead::Unfold { seed: v, .. } => Ok(klisp_value::into_raw(v.clone())),
                _ => Err(klisp_error::invalid_argument(
                    "pipe head holds no value (expected ONCE, ITERATE or UNFOLD)",
                )),
            },
        )
    }
}

/// Writes the step function of an `ITERATE` or `UNFOLD` head to `*out_func`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_func` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_head_func(
    pipe: *const klisp_pipe,
    out_func: *mut *mut klisp_func,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            pipe,
            "pipe",
            out_func,
            ptr::null_mut(),
            out_error,
            |held| match held.pipe.head() {
                PipeHead::Iterate { step, .. } | PipeHead::Unfold { step, .. } => {
                    Ok(klisp_func::into_raw(step.clone()))
                }
                _ => Err(klisp_error::invalid_argument(
                    "pipe head holds no function (expected ITERATE or UNFOLD)",
                )),
            },
        )
    }
}

/// Writes a borrowed UTF-8 view of the host source name of a `SOURCE` head.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. Each output is null or valid
/// for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_head_source_name(
    pipe: *const klisp_pipe,
    out_text: *mut *const c_char,
    out_len: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read_text(
            pipe,
            "pipe",
            out_text,
            out_len,
            out_error,
            |held| match held.pipe.head() {
                PipeHead::Source { name, .. } => Ok(name.as_ref()),
                _ => Err(klisp_error::invalid_argument("pipe head is not SOURCE")),
            },
        )
    }
}

/// Writes the argument count of a `SOURCE` head to `*out_count`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_count` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_head_source_arg_count(
    pipe: *const klisp_pipe,
    out_count: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(pipe, "pipe", out_count, 0, out_error, |held| {
            match held.pipe.head() {
                PipeHead::Source { args, .. } => Ok(args.len()),
                _ => Err(klisp_error::invalid_argument("pipe head is not SOURCE")),
            }
        })
    }
}

/// Writes argument `index` of a `SOURCE` head to `*out_value`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_value` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_head_source_arg(
    pipe: *const klisp_pipe,
    index: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            pipe,
            "pipe",
            out_value,
            ptr::null_mut(),
            out_error,
            |held| match held.pipe.head() {
                PipeHead::Source { args, .. } => {
                    at(args.get(index), index, args.len()).map(|v| klisp_value::into_raw(v.clone()))
                }
                _ => Err(klisp_error::invalid_argument("pipe head is not SOURCE")),
            },
        )
    }
}

/// Writes the number of input pipes of a `MERGE` or `ZIP` head to `*out_count`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_count` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_head_input_count(
    pipe: *const klisp_pipe,
    out_count: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(pipe, "pipe", out_count, 0, out_error, |held| {
            match held.pipe.head() {
                PipeHead::Merge(inputs) => Ok(inputs.len()),
                PipeHead::Zip(..) => Ok(2),
                _ => Err(klisp_error::invalid_argument(
                    "pipe head holds no input pipes (expected MERGE or ZIP)",
                )),
            }
        })
    }
}

/// Writes input pipe `index` of a `MERGE` or `ZIP` head to `*out_pipe`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_pipe` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_head_input(
    pipe: *const klisp_pipe,
    index: usize,
    out_pipe: *mut *mut klisp_pipe,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            pipe,
            "pipe",
            out_pipe,
            ptr::null_mut(),
            out_error,
            |held| match held.pipe.head() {
                PipeHead::Merge(inputs) => at(inputs.get(index), index, inputs.len())
                    .map(|p| klisp_pipe::into_raw(Arc::clone(p))),
                PipeHead::Zip(left, right) => match index {
                    0 => Ok(klisp_pipe::into_raw(Arc::clone(left))),
                    1 => Ok(klisp_pipe::into_raw(Arc::clone(right))),
                    _ => Err(klisp_error::invalid_argument(format!(
                        "index {index} out of bounds for length 2"
                    ))),
                },
                _ => Err(klisp_error::invalid_argument(
                    "pipe head holds no input pipes (expected MERGE or ZIP)",
                )),
            },
        )
    }
}

/// Writes the number of operator stages in `pipe` to `*out_count`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_count` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_stage_count(
    pipe: *const klisp_pipe,
    out_count: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(pipe, "pipe", out_count, 0, out_error, |held| {
            Ok(held.pipe.stages().len())
        })
    }
}

/// Returns the kind of stage `index` of `pipe`, or `KLISP_PIPE_STAGE_KIND_INVALID`
/// if `pipe` is null or `index` is out of range.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_stage_kind(
    pipe: *const klisp_pipe,
    index: usize,
) -> klisp_pipe_stage_kind {
    value_guard(KLISP_PIPE_STAGE_KIND_INVALID, || {
        let Some(held) = (unsafe { pipe.as_ref() }) else {
            return KLISP_PIPE_STAGE_KIND_INVALID;
        };
        let Some(stage) = held.pipe.stages().nth(index) else {
            return KLISP_PIPE_STAGE_KIND_INVALID;
        };
        match stage {
            PipeStage::Map(_) => KLISP_PIPE_STAGE_KIND_MAP,
            PipeStage::Filter(_) => KLISP_PIPE_STAGE_KIND_FILTER,
            PipeStage::FilterMap(_) => KLISP_PIPE_STAGE_KIND_FILTER_MAP,
            PipeStage::FlatMap(_) => KLISP_PIPE_STAGE_KIND_FLAT_MAP,
            PipeStage::Scan { .. } => KLISP_PIPE_STAGE_KIND_SCAN,
            PipeStage::Take(_) => KLISP_PIPE_STAGE_KIND_TAKE,
            PipeStage::Drop(_) => KLISP_PIPE_STAGE_KIND_DROP,
            PipeStage::TakeWhile(_) => KLISP_PIPE_STAGE_KIND_TAKE_WHILE,
            PipeStage::Chunks(_) => KLISP_PIPE_STAGE_KIND_CHUNKS,
            PipeStage::Enumerate => KLISP_PIPE_STAGE_KIND_ENUMERATE,
            PipeStage::ChunksTimeout { .. } => KLISP_PIPE_STAGE_KIND_CHUNKS_TIMEOUT,
            PipeStage::Throttle { .. } => KLISP_PIPE_STAGE_KIND_THROTTLE,
            PipeStage::Debounce { .. } => KLISP_PIPE_STAGE_KIND_DEBOUNCE,
            PipeStage::Timeout { .. } => KLISP_PIPE_STAGE_KIND_TIMEOUT,
            PipeStage::DelayBy { .. } => KLISP_PIPE_STAGE_KIND_DELAY_BY,
        }
    })
}

/// Writes the callback function of stage `index` (`MAP`, `FILTER`, `FILTER_MAP`,
/// `FLAT_MAP`, `SCAN`, or `TAKE_WHILE`) to `*out_func`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_func` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_stage_func(
    pipe: *const klisp_pipe,
    index: usize,
    out_func: *mut *mut klisp_func,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            pipe,
            "pipe",
            out_func,
            ptr::null_mut(),
            out_error,
            |held| match held.stage(index)? {
                PipeStage::Map(f)
                | PipeStage::Filter(f)
                | PipeStage::FilterMap(f)
                | PipeStage::FlatMap(f)
                | PipeStage::Scan { step: f, .. }
                | PipeStage::TakeWhile(f) => Ok(klisp_func::into_raw(f.clone())),
                _ => Err(klisp_error::invalid_argument(
                    "pipe stage holds no function",
                )),
            },
        )
    }
}

/// Writes the initial accumulator value of a `SCAN` stage to `*out_value`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_value` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_stage_init(
    pipe: *const klisp_pipe,
    index: usize,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            pipe,
            "pipe",
            out_value,
            ptr::null_mut(),
            out_error,
            |held| match held.stage(index)? {
                PipeStage::Scan { init, .. } => Ok(klisp_value::into_raw(init.clone())),
                _ => Err(klisp_error::invalid_argument("pipe stage is not SCAN")),
            },
        )
    }
}

/// Writes the integer parameter of stage `index` (`TAKE`, `DROP`, `CHUNKS`,
/// `CHUNKS_TIMEOUT` size, `THROTTLE`, `DEBOUNCE`, `TIMEOUT`, or `DELAY_BY`)
/// to `*out_int`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_int` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_stage_int(
    pipe: *const klisp_pipe,
    index: usize,
    out_int: *mut i64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(pipe, "pipe", out_int, 0, out_error, |held| {
            match held.stage(index)? {
                PipeStage::Take(n)
                | PipeStage::Drop(n)
                | PipeStage::Chunks(n)
                | PipeStage::ChunksTimeout { size: n, .. }
                | PipeStage::Throttle { ms: n }
                | PipeStage::Debounce { ms: n }
                | PipeStage::Timeout { ms: n }
                | PipeStage::DelayBy { ms: n } => Ok(*n),
                _ => Err(klisp_error::invalid_argument(
                    "pipe stage holds no integer parameter",
                )),
            }
        })
    }
}

/// Writes the `timeout_ms` parameter of a `CHUNKS_TIMEOUT` stage to `*out_ms`.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_ms` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_stage_timeout_ms(
    pipe: *const klisp_pipe,
    index: usize,
    out_ms: *mut i64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(pipe, "pipe", out_ms, 0, out_error, |held| {
            match held.stage(index)? {
                PipeStage::ChunksTimeout { timeout_ms, .. } => Ok(*timeout_ms),
                _ => Err(klisp_error::invalid_argument(
                    "pipe stage is not CHUNKS_TIMEOUT",
                )),
            }
        })
    }
}

/// Writes the opaque `StagePrefixId` for the prefix ending at stage `index`
/// to `*out_id`. Two pipes sharing a stage prefix return the same id for every
/// shared stage index while both pipes remain alive.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_id` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_get_stage_prefix_id(
    pipe: *const klisp_pipe,
    index: usize,
    out_id: *mut u64,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(pipe, "pipe", out_id, 0, out_error, |held| {
            let ids = held.stage_prefix_ids();
            let id = at(ids.get(index), index, ids.len())?;
            Ok(*id)
        })
    }
}

/// Checks that `pipe`'s expanded operator count does not exceed `max_operators`.
/// Returns `KLISP_STATUS_OK` when within the cap, or
/// `KLISP_STATUS_INVALID_ARGUMENT` with a diagnostic message when exceeded or
/// when `pipe` is null.
///
/// # Safety
///
/// `pipe` is null or a live `klisp_pipe` handle. `out_error` is null or valid
/// for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_check_operator_limit(
    pipe: *const klisp_pipe,
    max_operators: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let held = handle_arg(pipe, "pipe")?;
            held.pipe
                .check_operator_limit(max_operators)
                .map_err(klisp_error::invalid_argument)
        })
    }
}

/// A yielded stream terminal operation (`klisp::PipeTerminal`, `pipe` feature).
/// Opaque, immutable, and refcounted; free with `klisp_pipe_terminal_free`.
#[allow(non_camel_case_types)]
pub struct klisp_pipe_terminal {
    terminal: PipeTerminal,
}

impl klisp_pipe_terminal {
    pub(crate) fn into_raw(terminal: PipeTerminal) -> *mut klisp_pipe_terminal {
        Arc::into_raw(Arc::new(klisp_pipe_terminal { terminal })).cast_mut()
    }

    pub(crate) fn terminal(&self) -> &PipeTerminal {
        &self.terminal
    }
}

/// Returns a new handle to the same pipe terminal; free it with
/// `klisp_pipe_terminal_free`. Returns `NULL` when `terminal` is null.
///
/// # Safety
///
/// `terminal` is null or a live `klisp_pipe_terminal` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_terminal_clone(
    terminal: *const klisp_pipe_terminal,
) -> *mut klisp_pipe_terminal {
    value_guard(ptr::null_mut(), || {
        if terminal.is_null() {
            return ptr::null_mut();
        }
        unsafe { Arc::increment_strong_count(terminal) };
        terminal.cast_mut()
    })
}

/// Releases one handle to a pipe terminal. Null is a no-op.
///
/// # Safety
///
/// `terminal` is null or a handle from this library not freed again or used after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_terminal_free(terminal: *mut klisp_pipe_terminal) {
    value_guard((), || {
        if !terminal.is_null() {
            drop(unsafe { Arc::from_raw(terminal.cast_const()) });
        }
    })
}

/// Returns the kind of `terminal`, or `KLISP_PIPE_TERMINAL_KIND_INVALID` if null.
///
/// # Safety
///
/// `terminal` is null or a live `klisp_pipe_terminal` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_terminal_get_kind(
    terminal: *const klisp_pipe_terminal,
) -> klisp_pipe_terminal_kind {
    value_guard(KLISP_PIPE_TERMINAL_KIND_INVALID, || {
        let Some(held) = (unsafe { terminal.as_ref() }) else {
            return KLISP_PIPE_TERMINAL_KIND_INVALID;
        };
        match &held.terminal {
            PipeTerminal::Fold { .. } => KLISP_PIPE_TERMINAL_KIND_FOLD,
            PipeTerminal::Collect(_) => KLISP_PIPE_TERMINAL_KIND_COLLECT,
            PipeTerminal::First(_) => KLISP_PIPE_TERMINAL_KIND_FIRST,
            PipeTerminal::Count(_) => KLISP_PIPE_TERMINAL_KIND_COUNT,
            PipeTerminal::ForEach { .. } => KLISP_PIPE_TERMINAL_KIND_FOR_EACH,
        }
    })
}

/// Writes the pipe blueprint of `terminal` to `*out_pipe`.
///
/// # Safety
///
/// `terminal` is null or a live `klisp_pipe_terminal` handle. `out_pipe` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_terminal_get_pipe(
    terminal: *const klisp_pipe_terminal,
    out_pipe: *mut *mut klisp_pipe,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            terminal,
            "terminal",
            out_pipe,
            ptr::null_mut(),
            out_error,
            |held| {
                let pipe = match &held.terminal {
                    PipeTerminal::Fold { pipe, .. }
                    | PipeTerminal::Collect(pipe)
                    | PipeTerminal::First(pipe)
                    | PipeTerminal::Count(pipe)
                    | PipeTerminal::ForEach { pipe, .. } => Arc::clone(pipe),
                };
                Ok(klisp_pipe::into_raw(pipe))
            },
        )
    }
}

/// Writes the initial accumulator value of a `FOLD` terminal to `*out_value`.
///
/// # Safety
///
/// `terminal` is null or a live `klisp_pipe_terminal` handle. `out_value` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_terminal_get_init(
    terminal: *const klisp_pipe_terminal,
    out_value: *mut *mut klisp_value,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            terminal,
            "terminal",
            out_value,
            ptr::null_mut(),
            out_error,
            |held| match &held.terminal {
                PipeTerminal::Fold { init, .. } => Ok(klisp_value::into_raw(Value::clone(init))),
                _ => Err(klisp_error::invalid_argument("pipe terminal is not FOLD")),
            },
        )
    }
}

/// Writes the callback function of a `FOLD` (`step`) or `FOR_EACH` (`action`)
/// terminal to `*out_func`.
///
/// # Safety
///
/// `terminal` is null or a live `klisp_pipe_terminal` handle. `out_func` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_pipe_terminal_get_func(
    terminal: *const klisp_pipe_terminal,
    out_func: *mut *mut klisp_func,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            terminal,
            "terminal",
            out_func,
            ptr::null_mut(),
            out_error,
            |held| match &held.terminal {
                PipeTerminal::Fold { step, .. } | PipeTerminal::ForEach { action: step, .. } => {
                    Ok(klisp_func::into_raw(step.clone()))
                }
                _ => Err(klisp_error::invalid_argument(
                    "pipe terminal holds no function (expected FOLD or FOR_EACH)",
                )),
            },
        )
    }
}

#[cfg(test)]
#[path = "pipe_tests.rs"]
pub(crate) mod tests;
