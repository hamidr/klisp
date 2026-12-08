use std::ffi::c_char;
use std::ptr;

use klisp::IoCache;

use crate::args::{stored_limits, text_arg};
use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::read;
use crate::out::fill;
use crate::status::klisp_status;
use crate::string::klisp_string;
use crate::value_edn::KLISP_DEFAULT_MAX_SOURCE_BYTES;

/// The continuation cache a cached step keeps between calls so it resumes
/// a suspended function without replaying its journal (`klisp::IoCache`,
/// `io` feature). Opaque and mutable. Create one with
/// `klisp_io_cache_new` or `klisp_io_cache_from_text`, save it with
/// `klisp_io_cache_to_text`, and free it with `klisp_io_cache_free`. A
/// cache is not thread-safe: the host serializes every call on one cache,
/// reads included, while a step may change it.
#[allow(non_camel_case_types)]
pub struct klisp_io_cache {
    cache: IoCache,
}

impl klisp_io_cache {
    pub(crate) fn cache_mut(&mut self) -> &mut IoCache {
        &mut self.cache
    }
}

/// Runs `body` under the status guard and writes the cache it makes to
/// `*out_cache` as a new handle, or `NULL` on failure.
///
/// # Safety
///
/// `out_cache` and `out_error` are null or valid for one write each.
unsafe fn cache_status(
    out_cache: *mut *mut klisp_io_cache,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce() -> Result<IoCache, klisp_error>,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_cache, ptr::null_mut(), || {
                body().map(|cache| Box::into_raw(Box::new(klisp_io_cache { cache })))
            })
        })
    }
}

/// Creates an empty cache (`IoCache::new`) and writes it to `*out_cache`;
/// the caller frees it with `klisp_io_cache_free`. A null `out_cache`
/// returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// # Safety
///
/// `out_cache` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_io_cache_new(
    out_cache: *mut *mut klisp_io_cache,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { cache_status(out_cache, out_error, || Ok(IoCache::new())) }
}

/// Frees a cache. Null is a no-op.
///
/// # Safety
///
/// `cache` is null or a handle from this library that is not freed again
/// and not used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_io_cache_free(cache: *mut klisp_io_cache) {
    value_guard((), || {
        if !cache.is_null() {
            drop(unsafe { Box::from_raw(cache) });
        }
    })
}

/// Writes the cache's suspended state as versioned EDN text
/// (`IoCache::to_text`) to `*out_text` as a new `klisp_string`; the
/// caller frees it with `klisp_string_free`. A null `cache` or `out_text`
/// returns `KLISP_STATUS_INVALID_ARGUMENT`; on failure a non-null
/// `out_text` receives `NULL`.
///
/// # Safety
///
/// `cache` is null or a live cache handle no other call changes meanwhile.
/// `out_text` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_io_cache_to_text(
    cache: *const klisp_io_cache,
    out_text: *mut *mut klisp_string,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            cache,
            "cache",
            out_text,
            ptr::null_mut(),
            out_error,
            |handle| Ok(klisp_string::into_raw(handle.cache.to_text())),
        )
    }
}

/// Restores a cache from `len` bytes of UTF-8 text at `text`, written by
/// `klisp_io_cache_to_text`, under the default byte limit
/// `KLISP_DEFAULT_MAX_SOURCE_BYTES` (`IoCache::from_text`). Writes the new
/// cache to `*out_cache`; the caller frees it with `klisp_io_cache_free`.
/// Values in the cache are read at any nesting depth, so walk them with an
/// explicit stack of handles; pipes nest inside one another at most
/// `KLISP_DEFAULT_MAX_NESTING` levels.
///
/// Text that is too long, is not in the EDN subset klisp writes, has a pipe
/// nested too deep, is not well-formed, has another
/// format version or lacks a field returns `KLISP_STATUS_ARTIFACT_ERROR`.
/// Invalid UTF-8, a null `text` with a non-zero `len` or a null
/// `out_cache` returns `KLISP_STATUS_INVALID_ARGUMENT`. On failure a
/// non-null `out_cache` receives `NULL`.
///
/// # Safety
///
/// `text` is null or valid for reading `len` bytes. `out_cache` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_io_cache_from_text(
    text: *const c_char,
    len: usize,
    out_cache: *mut *mut klisp_io_cache,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        klisp_io_cache_from_text_with(
            text,
            len,
            KLISP_DEFAULT_MAX_SOURCE_BYTES,
            out_cache,
            out_error,
        )
    }
}

/// `klisp_io_cache_from_text` under a custom byte limit
/// (`IoCache::from_text_with`): text longer than `max_bytes` bytes returns
/// `KLISP_STATUS_ARTIFACT_ERROR`. Values are read at any nesting depth;
/// pipes nest inside one another at most `KLISP_DEFAULT_MAX_NESTING` levels.
///
/// # Safety
///
/// As for `klisp_io_cache_from_text`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_io_cache_from_text_with(
    text: *const c_char,
    len: usize,
    max_bytes: usize,
    out_cache: *mut *mut klisp_io_cache,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        cache_status(out_cache, out_error, || {
            Ok(IoCache::from_text_with(
                text_arg(text, len, "text")?,
                stored_limits(max_bytes),
            )?)
        })
    }
}

#[cfg(test)]
#[path = "io_cache_tests.rs"]
pub(crate) mod tests;
