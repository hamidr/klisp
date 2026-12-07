use std::ffi::{c_char, c_void};

use crate::args::text_arg;
use crate::dialect::{change_builder, klisp_dialect_builder};
use crate::error::klisp_error;
use crate::guard::status_guard;
use crate::status::klisp_status;
use crate::string::NulText;

/// Where an include loader puts its answer for one `(include "name")`.
/// Opaque. klisp passes one to each call of a `klisp_loader_fn`; it is
/// valid only during that call and only on that call's thread. The loader
/// answers with `klisp_loader_result_set_text` or
/// `klisp_loader_result_set_error`; the last answer wins, and no answer
/// refuses the include.
#[allow(non_camel_case_types)]
pub struct klisp_loader_result {
    outcome: Option<Result<String, String>>,
}

/// An include loader: called with the `user_data` given to
/// `klisp_dialect_builder_set_loader` and the included name as `name_len`
/// bytes of UTF-8 at `name` (followed by a NUL byte, so it also reads as a
/// C string, valid only during the call). It answers through `result`.
///
/// klisp may call it from any thread that declares with a dialect holding
/// it, concurrently, so it must be thread-safe. It must not unwind: a C++
/// loader catches every exception and reports it with
/// `klisp_loader_result_set_error`. It may call klisp functions, including
/// declaring with another dialect, but must not change a handle the outer
/// call is using, such as the builder the dialect came from.
#[allow(non_camel_case_types)]
pub type klisp_loader_fn = Option<
    unsafe extern "C" fn(
        user_data: *mut c_void,
        name: *const c_char,
        name_len: usize,
        result: *mut klisp_loader_result,
    ),
>;

/// Releases a loader's `user_data`. klisp calls it exactly once, on the
/// thread that drops the last builder or dialect holding the loader. It
/// must not unwind.
#[allow(non_camel_case_types)]
pub type klisp_user_data_free_fn = Option<unsafe extern "C" fn(user_data: *mut c_void)>;

/// A host loader with its `user_data`. It is `Send` and `Sync` because
/// `klisp_dialect_builder_set_loader` makes the host promise that `load` and
/// `free_user_data` are thread-safe and may run on any thread with
/// `user_data`.
struct HostLoader {
    load: klisp_loader_fn,
    user_data: *mut c_void,
    free_user_data: klisp_user_data_free_fn,
}

unsafe impl Send for HostLoader {}

unsafe impl Sync for HostLoader {}

impl HostLoader {
    fn load(&self, name: &str) -> Result<String, String> {
        let name = NulText::new(name);
        let mut result = klisp_loader_result { outcome: None };
        if let Some(load) = self.load {
            unsafe { load(self.user_data, name.as_ptr(), name.len(), &mut result) };
        }
        result
            .outcome
            .unwrap_or_else(|| Err("the loader set neither text nor an error".to_string()))
    }
}

impl Drop for HostLoader {
    fn drop(&mut self) {
        if let Some(free_user_data) = self.free_user_data {
            unsafe { free_user_data(self.user_data) };
        }
    }
}

/// Sets the include loader of the builder, replacing any loader set before:
/// each `(include "name")` in source declared under a dialect built from it
/// calls `load(user_data, name, ...)` (see `klisp_loader_fn`). On success
/// klisp owns `user_data`: when the builder and every dialect built while
/// this loader was set are freed, or the builder's loader is replaced and
/// no dialect holds this one, klisp calls `free_user_data(user_data)` once
/// (a null `free_user_data` leaves `user_data` to the host). On failure
/// klisp takes nothing and never calls either function. A null `load`
/// returns `KLISP_STATUS_INVALID_ARGUMENT`.
///
/// The host promises that `load` and `free_user_data` are thread-safe, may
/// run on any thread with `user_data`, and never unwind.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `load` and `free_user_data` are null or functions meeting the contract
/// above for as long as klisp holds them. `out_error` is null or valid for
/// one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_set_loader(
    builder: *mut klisp_dialect_builder,
    load: klisp_loader_fn,
    user_data: *mut c_void,
    free_user_data: klisp_user_data_free_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            if load.is_none() {
                return Err(klisp_error::invalid_argument("load is null"));
            }
            let loader = HostLoader {
                load,
                user_data,
                free_user_data,
            };
            builder.update(|dialect| dialect.with_loader(move |name| loader.load(name)));
            Ok(())
        })
    }
}

/// Answers the include with `len` bytes of UTF-8 klisp source at `text`,
/// copied. Invalid UTF-8 or a null `text` with a non-zero `len` returns
/// `KLISP_STATUS_INVALID_ARGUMENT` and answers with that refusal instead,
/// so the include fails naming the problem.
///
/// # Safety
///
/// `result` is null or the result handle of the loader call running now.
/// `text` is null or valid for reading `len` bytes. `out_error` is null or
/// valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_loader_result_set_text(
    result: *mut klisp_loader_result,
    text: *const c_char,
    len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { answer(result, out_error, || text_arg(text, len, "text").map(Ok)) }
}

/// Refuses the include with the error message given as `len` bytes of
/// UTF-8 at `message`, copied; the declaration then fails with a diagnostic
/// `failed to include `name`: message`. Invalid UTF-8 or a null `message`
/// with a non-zero `len` returns `KLISP_STATUS_INVALID_ARGUMENT` and
/// refuses the include naming that problem instead.
///
/// # Safety
///
/// As for `klisp_loader_result_set_text`, over `message`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_loader_result_set_error(
    result: *mut klisp_loader_result,
    message: *const c_char,
    len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        answer(result, out_error, || {
            text_arg(message, len, "message").map(Err)
        })
    }
}

/// Records the answer `body` reads, or its refusal as the include's error.
///
/// # Safety
///
/// As for `klisp_loader_result_set_text`.
unsafe fn answer<'a>(
    result: *mut klisp_loader_result,
    out_error: *mut *mut klisp_error,
    body: impl FnOnce() -> Result<Result<&'a str, &'a str>, klisp_error>,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let result = result
                .as_mut()
                .ok_or_else(|| klisp_error::invalid_argument("result is null"))?;
            let (outcome, refusal) = match body() {
                Ok(answer) => (answer.map(str::to_string).map_err(str::to_string), None),
                Err(error) => (Err(error.message_text().to_string()), Some(error)),
            };
            result.outcome = Some(outcome);
            refusal.map_or(Ok(()), Err)
        })
    }
}

#[cfg(test)]
#[path = "loader_tests.rs"]
mod tests;
