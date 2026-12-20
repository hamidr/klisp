use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;

use klisp::Dialect;

/// Releases a host callback's `user_data`. klisp calls it exactly once, on
/// the thread that drops the last builder, dialect, or compiled function
/// holding the callback. It must not unwind.
#[allow(non_camel_case_types)]
pub type klisp_user_data_free_fn = Option<unsafe extern "C" fn(user_data: *mut c_void)>;

use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::read;
use crate::handle::{handle_arg, handle_arg_mut};
use crate::out::{fill, fill_pair};
use crate::out::{null_output, write_if_present};
use crate::status::klisp_status;

/// A mutable dialect under construction: source limits, macro preludes and
/// expansion limits (`macros`), reserved names and an include loader
/// (`include`). Opaque. Create one with `klisp_dialect_builder_new`, change
/// it with the `klisp_dialect_builder_*` setters, turn it into an immutable
/// `klisp_dialect` with `klisp_dialect_build` as often as needed, and free
/// it with `klisp_dialect_builder_free`. A builder is not thread-safe: the
/// host serializes every call on one builder, including `klisp_dialect_build`.
#[allow(non_camel_case_types)]
pub struct klisp_dialect_builder {
    dialect: Dialect,
}

impl klisp_dialect_builder {
    pub(crate) fn update(&mut self, step: impl FnOnce(Dialect) -> Dialect) {
        self.dialect = step(std::mem::take(&mut self.dialect));
    }

    pub(crate) fn try_update<E>(
        &mut self,
        step: impl FnOnce(Dialect) -> Result<Dialect, E>,
    ) -> Result<(), E> {
        self.dialect = step(self.dialect.clone())?;
        Ok(())
    }
}

/// An immutable dialect made by `klisp_dialect_build`, which every
/// `declare` call takes. Opaque and reference-counted: the caller owns each
/// handle a call returns and releases it with `klisp_dialect_free`;
/// `klisp_dialect_clone` adds a reference without copying. A dialect never
/// changes after it is built, so threads may declare with, read, clone and
/// free handles to the same dialect concurrently; only freeing a handle
/// must not race with a use of that same handle. Its include loader (if
/// any) is then called from those threads.
#[allow(non_camel_case_types)]
pub struct klisp_dialect {
    dialect: Dialect,
}

impl klisp_dialect {
    pub(crate) fn dialect(&self) -> &Dialect {
        &self.dialect
    }
}

/// Borrows the dialect behind a handle, refusing null as `dialect is null`.
///
/// # Safety
///
/// `dialect` is null or a live dialect handle that stays alive for `'a`.
pub(crate) unsafe fn dialect_arg<'a>(
    dialect: *const klisp_dialect,
) -> Result<&'a Dialect, klisp_error> {
    unsafe { handle_arg(dialect, "dialect") }.map(klisp_dialect::dialect)
}

/// Runs `body` on the builder behind `builder` under the status guard.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses
/// meanwhile. `out_error` is null or valid for one write.
pub(crate) unsafe fn change_builder(
    builder: *mut klisp_dialect_builder,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce(&mut klisp_dialect_builder) -> Result<(), klisp_error>,
) -> klisp_status {
    unsafe { status_guard(out_error, || body(handle_arg_mut(builder, "builder")?)) }
}

/// Creates an empty dialect builder: klisp's default source and expansion
/// limits, no preludes, no reserved names, no include loader. Writes it to
/// `*out_builder`; the caller frees it with `klisp_dialect_builder_free`.
///
/// # Safety
///
/// `out_builder` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_new(
    out_builder: *mut *mut klisp_dialect_builder,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_builder, ptr::null_mut(), || {
                Ok(Box::into_raw(Box::new(klisp_dialect_builder {
                    dialect: Dialect::new(),
                })))
            })
        })
    }
}

/// Frees a builder. Dialects built from it stay valid; an include loader's
/// `user_data` is released once neither the builder nor any dialect holds
/// it. Null is a no-op.
///
/// # Safety
///
/// `builder` is null or a handle from this library that is not freed again
/// and not used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_free(builder: *mut klisp_dialect_builder) {
    value_guard((), || {
        if !builder.is_null() {
            drop(unsafe { Box::from_raw(builder) });
        }
    })
}

/// Builds an immutable dialect holding a copy of the builder's current
/// settings and writes it to `*out_dialect`; the caller frees it with
/// `klisp_dialect_free`. The builder is unchanged and stays usable: later
/// changes to it never reach dialects built before, so one builder can
/// produce variants. The new dialect shares the builder's include loader.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call changes
/// meanwhile. `out_dialect` and `out_error` are null or valid for one
/// write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_build(
    builder: *const klisp_dialect_builder,
    out_dialect: *mut *mut klisp_dialect,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_dialect, ptr::null_mut(), || {
                let dialect = handle_arg(builder, "builder")?.dialect.clone();
                Ok(Arc::into_raw(Arc::new(klisp_dialect { dialect })).cast_mut())
            })
        })
    }
}

/// Returns a new handle to the same dialect, adding a reference without
/// copying; free it with `klisp_dialect_free`. The returned pointer may
/// equal `dialect`. Returns `NULL` when `dialect` is null.
///
/// # Safety
///
/// `dialect` is null or a live handle from this library, not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_clone(dialect: *const klisp_dialect) -> *mut klisp_dialect {
    value_guard(ptr::null_mut(), || {
        if dialect.is_null() {
            return ptr::null_mut();
        }
        unsafe { Arc::increment_strong_count(dialect) };
        dialect.cast_mut()
    })
}

/// Releases one handle to a dialect. The dialect is freed with its last
/// handle, and with it its share of the include loader's `user_data`. Null
/// is a no-op.
///
/// # Safety
///
/// `dialect` is null or a handle from this library that is not freed again
/// and not used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_free(dialect: *mut klisp_dialect) {
    value_guard((), || {
        if !dialect.is_null() {
            drop(unsafe { Arc::from_raw(dialect.cast_const()) });
        }
    })
}

/// Writes the dialect's source byte limit to `*out_max_bytes` and nesting
/// limit to `*out_max_nesting`, as set by
/// `klisp_dialect_builder_set_source_limits`. On failure both non-null
/// outputs are 0.
///
/// # Safety
///
/// `dialect` is null or a live dialect handle. Each output is null or valid
/// for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_get_source_limits(
    dialect: *const klisp_dialect,
    out_max_bytes: *mut usize,
    out_max_nesting: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill_pair(out_max_bytes, out_max_nesting, (0, 0), || {
                let limits = handle_arg(dialect, "dialect")?.dialect.source_limits();
                Ok((limits.max_bytes, limits.max_nesting))
            })
        })
    }
}

/// Writes the dialect's type-arena and signature copy-out node limit to
/// `*out_max_nodes`, as set by `klisp_dialect_builder_set_type_limits`. On
/// failure `*out_max_nodes` is 0 when non-null.
///
/// # Safety
///
/// `dialect` is null or a live dialect handle. `out_max_nodes` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_get_type_limits(
    dialect: *const klisp_dialect,
    out_max_nodes: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_max_nodes, 0, || {
                Ok(handle_arg(dialect, "dialect")?
                    .dialect
                    .type_limits()
                    .max_nodes)
            })
        })
    }
}

/// Writes the dialect's macro expansion depth, node budget and expanded
/// nesting limits, as set by `klisp_dialect_builder_set_expansion_limits`.
/// On failure every non-null output is 0.
///
/// # Safety
///
/// `dialect` is null or a live dialect handle. Each output is null or valid
/// for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_get_expansion_limits(
    dialect: *const klisp_dialect,
    out_max_depth: *mut usize,
    out_max_nodes: *mut usize,
    out_max_nesting: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let outputs = [out_max_depth, out_max_nodes, out_max_nesting];
            outputs.iter().for_each(|out| write_if_present(*out, 0));
            if outputs.iter().any(|out| out.is_null()) {
                return Err(null_output());
            }
            let limits = handle_arg(dialect, "dialect")?.dialect.expansion_limits();
            let values = [limits.max_depth, limits.max_nodes, limits.max_nesting];
            outputs
                .into_iter()
                .zip(values)
                .for_each(|(out, value)| out.write(value));
            Ok(())
        })
    }
}

/// Writes whether the dialect refuses `defsyntax` in user source, as set by
/// `klisp_dialect_builder_set_forbid_user_macros`, to `*out_forbidden`
/// (`false` on failure).
///
/// # Safety
///
/// `dialect` is null or a live dialect handle. `out_forbidden` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_get_user_macros_forbidden(
    dialect: *const klisp_dialect,
    out_forbidden: *mut bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            dialect,
            "dialect",
            out_forbidden,
            false,
            out_error,
            |dialect| Ok(dialect.dialect.user_macros_forbidden()),
        )
    }
}

#[cfg(test)]
#[path = "dialect_tests.rs"]
pub(crate) mod tests;
