use std::collections::BTreeSet;
use std::ffi::{c_char, c_void};
use std::ptr;
use std::sync::Arc;

use klisp::{CompiledFn, LinkedBundle, Linker, Signature};

use crate::args::{declaration_arg, text_arg};
use crate::compiled_fn::{compiled_status, klisp_compiled_fn};
use crate::dialect::{dialect_arg, klisp_dialect};
use crate::error::klisp_error;
use crate::guard::{status_guard, value_guard};
use crate::handle::{handle_arg, handle_arg_mut, read};
use crate::out::fill;
use crate::signature::klisp_signature;
use crate::status::klisp_status;
use crate::string::NulText;

/// Where a `klisp_extern_sig_resolver_fn` callback puts its answer for one
/// referenced external symbol during `klisp_declare_with_externs` (`modules`
/// feature). Opaque.
///
/// Valid only during that callback and only on that callback's thread. Call
/// `klisp_extern_sig_result_set_signature` to supply a signature or
/// `klisp_extern_sig_result_set_error` to abort declaration with an error;
/// calling neither reports that the symbol is not an extern (producing the
/// standard unbound symbol diagnostic). The last call wins.
#[allow(non_camel_case_types)]
pub struct klisp_extern_sig_result {
    outcome: Option<Result<Signature, String>>,
}

/// Host callback that resolves external function signatures for
/// `klisp_declare_with_externs` (`modules` feature).
///
/// Called with the `user_data` passed to `klisp_declare_with_externs`, the
/// symbol name as `name_len` bytes of UTF-8 at `name` (followed by a NUL
/// byte, valid only during the call), and an opaque `result` valid only
/// during the call on the calling thread. Must not unwind across FFI.
#[allow(non_camel_case_types)]
pub type klisp_extern_sig_resolver_fn = Option<
    unsafe extern "C" fn(
        user_data: *mut c_void,
        name: *const c_char,
        name_len: usize,
        result: *mut klisp_extern_sig_result,
    ),
>;

/// Supplies `signature` (cloned; the caller keeps ownership) as the resolved
/// extern signature for `result`.
///
/// # Safety
///
/// `result` is null or the active `klisp_extern_sig_result` handle.
/// `signature` is null or a live `klisp_signature` handle. `out_error` is null
/// or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_extern_sig_result_set_signature(
    result: *mut klisp_extern_sig_result,
    signature: *const klisp_signature,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let result = handle_arg_mut(result, "result")?;
            let sig = handle_arg(signature, "signature")?;
            result.outcome = Some(Ok(sig.signature().clone()));
            Ok(())
        })
    }
}

/// Aborts `klisp_declare_with_externs` with the resolver error message given
/// as `len` bytes of UTF-8 at `message` (copied).
///
/// # Safety
///
/// `result` is null or the active `klisp_extern_sig_result` handle. `message`
/// is null or valid for reading `len` bytes. `out_error` is null or valid for
/// one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_extern_sig_result_set_error(
    result: *mut klisp_extern_sig_result,
    message: *const c_char,
    len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let result = handle_arg_mut(result, "result")?;
            match text_arg(message, len, "message") {
                Ok(msg) => {
                    result.outcome = Some(Err(msg.to_string()));
                    Ok(())
                }
                Err(error) => {
                    result.outcome = Some(Err(error.message_text().to_string()));
                    Err(error)
                }
            }
        })
    }
}

/// Declares a single function `name` from `source` under `dialect`, resolving
/// free symbols against external `Signature`s via `resolver`
/// (`klisp::declare_with_externs`, `modules` feature).
///
/// The callback runs on the calling thread during this call only; `user_data`
/// is borrowed for the call. If any externs were referenced, the returned
/// `klisp_compiled_fn` has `klisp_compiled_fn_is_linked(fn) == false` and must
/// be linked via `klisp_compiled_fn_link` or `klisp_linker` before calling.
///
/// # Safety
///
/// `dialect` is null or a live dialect handle. `name` and `source` are null or
/// valid for reading `name_len` and `source_len` bytes. `resolver` is null or
/// a valid callback meeting the contract above. `out_fn` and `out_error` are
/// null or valid for one write each.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_declare_with_externs(
    dialect: *const klisp_dialect,
    name: *const c_char,
    name_len: usize,
    source: *const c_char,
    source_len: usize,
    resolver: klisp_extern_sig_resolver_fn,
    user_data: *mut c_void,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        compiled_status(out_fn, out_error, || {
            let dialect = dialect_arg(dialect)?;
            let (name, source) = declaration_arg(name, name_len, source, source_len)?;
            let resolver =
                resolver.ok_or_else(|| klisp_error::invalid_argument("resolver is null"))?;
            let compiled = klisp::declare_with_externs(dialect, name, source, |sym| {
                let sym_text = NulText::new(sym);
                let mut res = klisp_extern_sig_result { outcome: None };
                resolver(user_data, sym_text.as_ptr(), sym_text.len(), &mut res);
                match res.outcome {
                    None => Ok(None),
                    Some(Ok(sig)) => Ok(Some(sig)),
                    Some(Err(msg)) => Err(msg),
                }
            })?;
            Ok(compiled)
        })
    }
}

/// Where a `klisp_link_resolver_fn` callback puts its answer for one external
/// dependency during `klisp_compiled_fn_link` or `klisp_linker_link`
/// (`modules` feature). Opaque.
///
/// Valid only during that callback and only on that callback's thread. Call
/// `klisp_link_result_set_fn` to supply the dependency or
/// `klisp_link_result_set_error` to abort linking with an error; calling
/// neither reports that the extern is missing (`KLISP_STATUS_LINK_ERROR`).
/// The last call wins.
#[allow(non_camel_case_types)]
pub struct klisp_link_result {
    outcome: Option<Result<Arc<CompiledFn>, String>>,
}

/// Host callback that resolves external `klisp_compiled_fn` dependencies
/// during `klisp_compiled_fn_link` or `klisp_linker_link` (`modules` feature).
///
/// Called with `user_data`, the extern name as `name_len` bytes of UTF-8 at
/// `name` (followed by a NUL byte, valid only during the call), and an opaque
/// `result` valid only during the call on the calling thread. Must not unwind
/// across FFI.
#[allow(non_camel_case_types)]
pub type klisp_link_resolver_fn = Option<
    unsafe extern "C" fn(
        user_data: *mut c_void,
        name: *const c_char,
        name_len: usize,
        result: *mut klisp_link_result,
    ),
>;

/// Supplies `function` (reference-counted; the caller keeps ownership) as the
/// resolved dependency for `result`.
///
/// # Safety
///
/// `result` is null or the active `klisp_link_result` handle. `function` is
/// null or a live `klisp_compiled_fn` handle. `out_error` is null or valid
/// for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_link_result_set_fn(
    result: *mut klisp_link_result,
    function: *const klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let result = handle_arg_mut(result, "result")?;
            let func = handle_arg(function, "function")?;
            result.outcome = Some(Ok(func.arc_function()));
            Ok(())
        })
    }
}

/// Aborts linking with the resolver error message given as `len` bytes of
/// UTF-8 at `message` (copied).
///
/// # Safety
///
/// `result` is null or the active `klisp_link_result` handle. `message` is
/// null or valid for reading `len` bytes. `out_error` is null or valid for
/// one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_link_result_set_error(
    result: *mut klisp_link_result,
    message: *const c_char,
    len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let result = handle_arg_mut(result, "result")?;
            match text_arg(message, len, "message") {
                Ok(msg) => {
                    result.outcome = Some(Err(msg.to_string()));
                    Ok(())
                }
                Err(error) => {
                    result.outcome = Some(Err(error.message_text().to_string()));
                    Err(error)
                }
            }
        })
    }
}

/// Links `function` against its transitive `:externs` dependencies via
/// `resolver`, writing a ready-to-run `klisp_compiled_fn` handle to `*out_fn`
/// (`CompiledFn::link`, `modules` feature).
///
/// Returns `KLISP_STATUS_LINK_ERROR` on missing externs, dependency cycles,
/// signature mismatches, capability conflicts, resolver errors, or bytecode
/// index limit overflow.
///
/// # Safety
///
/// `function` is null or a live compiled function handle. `resolver` is null
/// or a valid callback meeting the contract above. `out_fn` and `out_error`
/// are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_compiled_fn_link(
    function: *const klisp_compiled_fn,
    resolver: klisp_link_resolver_fn,
    user_data: *mut c_void,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        compiled_status(out_fn, out_error, || {
            let func = handle_arg(function, "function")?;
            let resolver =
                resolver.ok_or_else(|| klisp_error::invalid_argument("resolver is null"))?;
            let linked = func.function().link(|sym| {
                let sym_text = NulText::new(sym);
                let mut res = klisp_link_result { outcome: None };
                resolver(user_data, sym_text.as_ptr(), sym_text.len(), &mut res);
                match res.outcome {
                    None => Ok(None),
                    Some(Ok(dep)) => Ok(Some(dep)),
                    Some(Err(msg)) => Err(msg),
                }
            })?;
            Ok(linked)
        })
    }
}

/// A multi-entry linker (`klisp::Linker`, `modules` feature) that collects
/// root functions via `klisp_linker_add` and merges their transitive
/// `:externs` into a shared `klisp_linked_bundle` via `klisp_linker_link`.
///
/// Opaque and mutable. Create with `klisp_linker_new` and free with
/// `klisp_linker_free`. Not thread-safe: serialize all calls on one handle.
#[allow(non_camel_case_types)]
pub struct klisp_linker {
    roots: Vec<(String, Arc<CompiledFn>)>,
    root_names: BTreeSet<String>,
}

/// A set of linked root functions sharing one deduplicated bytecode `ChunkSet`
/// and merged capability tables (`klisp::LinkedBundle`, `modules` feature).
///
/// Opaque and immutable. Read functions with `klisp_linked_bundle_get` (each
/// returned `klisp_compiled_fn` outlives the bundle) and free with
/// `klisp_linked_bundle_free`. Threads may read one bundle concurrently;
/// freeing it must not race with a read.
#[allow(non_camel_case_types)]
pub struct klisp_linked_bundle {
    bundle: LinkedBundle,
}

/// Creates a new empty `klisp_linker` and writes it to `*out_linker`; the
/// caller frees it with `klisp_linker_free`.
///
/// # Safety
///
/// `out_linker` and `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_linker_new(
    out_linker: *mut *mut klisp_linker,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_linker, ptr::null_mut(), || {
                Ok(Box::into_raw(Box::new(klisp_linker {
                    roots: Vec::new(),
                    root_names: BTreeSet::new(),
                })))
            })
        })
    }
}

/// Frees a `klisp_linker`. Null is a no-op.
///
/// # Safety
///
/// `linker` is null or a handle from `klisp_linker_new` not freed again and
/// not used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_linker_free(linker: *mut klisp_linker) {
    value_guard((), || {
        if !linker.is_null() {
            drop(unsafe { Box::from_raw(linker) });
        }
    })
}

/// Adds a named root function (`name_len` UTF-8 bytes at `name`, borrowed for
/// the call) to `linker` (`Linker::add`). `function` is reference-counted; the
/// caller keeps ownership.
///
/// Returns `KLISP_STATUS_LINK_ERROR` if `name` was already added to `linker`.
///
/// # Safety
///
/// `linker` is null or a live `klisp_linker` handle. `name` is null or valid
/// for reading `name_len` bytes. `function` is null or a live
/// `klisp_compiled_fn` handle. `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_linker_add(
    linker: *mut klisp_linker,
    name: *const c_char,
    name_len: usize,
    function: *const klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            let linker = handle_arg_mut(linker, "linker")?;
            let name = text_arg(name, name_len, "name")?;
            let func = handle_arg(function, "function")?;
            if !linker.root_names.insert(name.to_string()) {
                return Err(klisp::LinkError::DuplicateRoot {
                    name: name.to_string(),
                }
                .into());
            }
            linker.roots.push((name.to_string(), func.arc_function()));
            Ok(())
        })
    }
}

/// Resolves all transitive `:externs` of the roots added to `linker` via
/// `resolver` and writes the resulting `klisp_linked_bundle` to `*out_bundle`
/// (`Linker::link`). The caller frees `*out_bundle` with
/// `klisp_linked_bundle_free`. `linker` remains valid until freed with
/// `klisp_linker_free`.
///
/// # Safety
///
/// `linker` is null or a live `klisp_linker` handle. `resolver` is null or a
/// valid callback meeting the contract above. `out_bundle` and `out_error` are
/// null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_linker_link(
    linker: *const klisp_linker,
    resolver: klisp_link_resolver_fn,
    user_data: *mut c_void,
    out_bundle: *mut *mut klisp_linked_bundle,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        status_guard(out_error, || {
            fill(out_bundle, ptr::null_mut(), || {
                let linker_state = handle_arg(linker, "linker")?;
                let resolver =
                    resolver.ok_or_else(|| klisp_error::invalid_argument("resolver is null"))?;
                let mut rust_linker = Linker::new();
                for (name, unit) in &linker_state.roots {
                    rust_linker.add(name.clone(), Arc::clone(unit))?;
                }
                let bundle = rust_linker.link(|sym| {
                    let sym_text = NulText::new(sym);
                    let mut res = klisp_link_result { outcome: None };
                    resolver(user_data, sym_text.as_ptr(), sym_text.len(), &mut res);
                    match res.outcome {
                        None => Ok(None),
                        Some(Ok(dep)) => Ok(Some(dep)),
                        Some(Err(msg)) => Err(msg),
                    }
                })?;
                Ok(Box::into_raw(Box::new(klisp_linked_bundle { bundle })))
            })
        })
    }
}

/// Frees a `klisp_linked_bundle`. Functions already retrieved with
/// `klisp_linked_bundle_get` stay valid. Null is a no-op.
///
/// # Safety
///
/// `bundle` is null or a handle from `klisp_linker_link` not freed again and
/// not used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_linked_bundle_free(bundle: *mut klisp_linked_bundle) {
    value_guard((), || {
        if !bundle.is_null() {
            drop(unsafe { Box::from_raw(bundle) });
        }
    })
}

/// Writes the number of root functions in `bundle` to `*out`
/// (`LinkedBundle::len`).
///
/// # Safety
///
/// `bundle` is null or a live `klisp_linked_bundle` handle. `out` and
/// `out_error` are null or valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_linked_bundle_len(
    bundle: *const klisp_linked_bundle,
    out: *mut usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(bundle, "bundle", out, 0, out_error, |handle| {
            Ok(handle.bundle.len())
        })
    }
}

/// Writes a new handle to the linked root function named by `name_len` UTF-8
/// bytes at `name` to `*out_fn` (`LinkedBundle::get`). The caller frees it
/// with `klisp_compiled_fn_free`; it outlives `bundle`.
///
/// Returns `KLISP_STATUS_INVALID_ARGUMENT` if `bundle` has no root named
/// `name`.
///
/// # Safety
///
/// `bundle` is null or a live `klisp_linked_bundle` handle. `name` is null or
/// valid for reading `name_len` bytes. `out_fn` and `out_error` are null or
/// valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_linked_bundle_get(
    bundle: *const klisp_linked_bundle,
    name: *const c_char,
    name_len: usize,
    out_fn: *mut *mut klisp_compiled_fn,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        read(
            bundle,
            "bundle",
            out_fn,
            ptr::null_mut(),
            out_error,
            |handle| {
                let name = text_arg(name, name_len, "name")?;
                let func = handle.bundle.get(name).ok_or_else(|| {
                    klisp_error::invalid_argument(format!("linked bundle has no function `{name}`"))
                })?;
                Ok(klisp_compiled_fn::into_raw(klisp_compiled_fn::shared(func)))
            },
        )
    }
}

#[cfg(test)]
#[path = "linker_tests.rs"]
mod tests;
