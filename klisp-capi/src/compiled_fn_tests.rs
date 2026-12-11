use std::ffi::c_char;
use std::ptr;
use std::slice;
use std::thread;

use super::*;
use crate::declare::klisp_declare;
use crate::error::klisp_error_get_source;
use crate::error::{klisp_error_free, klisp_error_get_message, klisp_error_get_position};
use crate::signature::{klisp_signature_free, klisp_signature_to_text};
use crate::status::{KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK};
use crate::string::{klisp_string_free, klisp_string_get_text};

pub(crate) fn text(view: *const c_char, len: usize) -> String {
    assert!(!view.is_null(), "expected a text view");
    let bytes = unsafe { slice::from_raw_parts(view.cast::<u8>(), len) };
    String::from_utf8(bytes.to_vec()).expect("klisp text is UTF-8")
}

pub(crate) fn borrowed(
    call: impl FnOnce(*mut *const c_char, *mut usize, *mut *mut klisp_error) -> klisp_status,
) -> String {
    let (mut view, mut len) = (ptr::dangling(), 9);
    let mut error = ptr::dangling_mut();
    assert_eq!(call(&mut view, &mut len, &mut error), KLISP_STATUS_OK);
    assert!(error.is_null());
    text(view, len)
}

/// A failed call: its status and what its error reports through the C API.
#[derive(Debug, PartialEq)]
pub(crate) struct Failure {
    pub(crate) status: klisp_status,
    pub(crate) message: String,
    pub(crate) position: Option<(u32, u32)>,
    pub(crate) source: Option<String>,
}

impl Failure {
    pub(crate) fn read(status: klisp_status, error: *mut klisp_error) -> Failure {
        assert!(!error.is_null(), "a failed call reports an error");
        let (mut view, mut len) = (ptr::null(), 0);
        let (mut has_position, mut line, mut column) = (false, 0, 0);
        unsafe {
            klisp_error_get_message(error, &mut view, &mut len);
            let message = text(view, len);
            klisp_error_get_position(error, &mut has_position, &mut line, &mut column);
            klisp_error_get_source(error, &mut view, &mut len);
            let source = (!view.is_null()).then(|| text(view, len));
            klisp_error_free(error);
            Failure {
                status,
                message,
                position: has_position.then_some((line, column)),
                source,
            }
        }
    }

    pub(crate) fn of(diagnostic: klisp::Diagnostic) -> Failure {
        Failure {
            status: crate::status::KLISP_STATUS_DIAGNOSTIC,
            message: diagnostic.message,
            position: diagnostic.pos.map(|pos| (pos.line, pos.col)),
            source: diagnostic.source,
        }
    }
}

/// Runs a call that writes one handle, checking the output contract: on
/// success a handle and no error, on failure `NULL` and an error.
pub(crate) fn produced<H>(
    call: impl FnOnce(*mut *mut H, *mut *mut klisp_error) -> klisp_status,
) -> Result<*mut H, Failure> {
    let mut out = ptr::dangling_mut();
    let mut error = ptr::dangling_mut();
    let status = call(&mut out, &mut error);
    if status == KLISP_STATUS_OK {
        assert!(error.is_null());
        assert!(!out.is_null());
        Ok(out)
    } else {
        assert!(out.is_null(), "a failed call writes NULL");
        Err(Failure::read(status, error))
    }
}

pub(crate) struct Compiled(pub(crate) *mut klisp_compiled_fn);

unsafe impl Send for Compiled {}

impl Compiled {
    pub(crate) fn from(
        call: impl FnOnce(*mut *mut klisp_compiled_fn, *mut *mut klisp_error) -> klisp_status,
    ) -> Result<Compiled, Failure> {
        produced(call).map(Compiled)
    }

    pub(crate) fn name(&self) -> String {
        borrowed(|view, len, error| unsafe { klisp_compiled_fn_get_name(self.0, view, len, error) })
    }

    pub(crate) fn signature_text(&self) -> String {
        let signature =
            produced(|out, error| unsafe { klisp_compiled_fn_get_signature(self.0, out, error) })
                .expect("a signature");
        let rendered = signature_to_text(signature);
        unsafe { klisp_signature_free(signature) };
        rendered
    }

    pub(crate) fn expanded(&self) -> String {
        borrowed(|view, len, error| unsafe {
            klisp_compiled_fn_get_expanded(self.0, view, len, error)
        })
    }
}

impl Drop for Compiled {
    fn drop(&mut self) {
        unsafe { klisp_compiled_fn_free(self.0) };
    }
}

pub(crate) fn signature_to_text(signature: *const klisp_signature) -> String {
    let string = produced(|out, error| unsafe { klisp_signature_to_text(signature, out, error) })
        .expect("signature text");
    let (mut view, mut len) = (ptr::null(), 0);
    unsafe {
        klisp_string_get_text(string, &mut view, &mut len);
        let rendered = text(view, len);
        klisp_string_free(string);
        rendered
    }
}

pub(crate) fn declared(name: &str, source: &[u8]) -> Result<Compiled, Failure> {
    Compiled::from(|out, error| unsafe {
        klisp_declare(
            name.as_ptr().cast(),
            name.len(),
            source.as_ptr().cast(),
            source.len(),
            out,
            error,
        )
    })
}

pub(crate) fn rust_signature(source: &str) -> String {
    klisp::declare("f", source)
        .expect("valid source")
        .signature()
        .to_string()
}

const ADD_ONE: &str = "(fn [^int x] (+ x 1))";

fn refused(call: impl FnOnce(*mut *mut klisp_error) -> klisp_status) -> String {
    let mut error = ptr::null_mut();
    let status = call(&mut error);
    let failure = Failure::read(status, error);
    assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
    failure.message
}

#[test]
fn given_a_declared_function_when_reading_its_name_then_the_declared_name_is_returned() {
    let compiled = declared("add_one", ADD_ONE.as_bytes()).unwrap();
    assert_eq!(compiled.name(), "add_one");
}

#[test]
fn given_declared_functions_when_reading_their_signatures_then_the_text_equals_rusts() {
    let sources = [
        ADD_ONE,
        r#"(fn ^(option text) [^(open {:email text}) ev]
             (if (= (:email ev) "") nil (some (str "mailto:" (:email ev)))))"#,
        "(fn [^(list int) xs ^(map text float) m] (tuple xs m))",
        "(fn ^int [^int x] (if (< x 0) (fail \"negative\") x))",
    ];
    for source in sources {
        let compiled = declared("f", source.as_bytes()).unwrap();
        assert_eq!(
            compiled.signature_text(),
            rust_signature(source),
            "{source}"
        );
    }
}

#[test]
fn given_a_declared_function_when_reading_its_expanded_source_then_it_equals_rusts() {
    let compiled = declared("f", ADD_ONE.as_bytes()).unwrap();
    let rust = klisp::declare("f", ADD_ONE).unwrap();
    assert_eq!(compiled.expanded(), rust.expanded());
}

#[test]
fn given_a_signature_read_from_a_function_when_the_function_is_freed_then_the_signature_stays_valid()
 {
    let compiled = declared("f", ADD_ONE.as_bytes()).unwrap();
    let signature =
        produced(|out, error| unsafe { klisp_compiled_fn_get_signature(compiled.0, out, error) })
            .unwrap();
    drop(compiled);
    assert_eq!(signature_to_text(signature), "(int) -> int");
    unsafe { klisp_signature_free(signature) };
}

#[test]
fn given_a_cloned_handle_when_the_original_is_freed_then_the_clone_still_reads() {
    let compiled = declared("f", ADD_ONE.as_bytes()).unwrap();
    let clone = Compiled(unsafe { klisp_compiled_fn_clone(compiled.0) });
    assert!(!clone.0.is_null());
    drop(compiled);
    assert_eq!(clone.name(), "f");
    assert_eq!(clone.signature_text(), "(int) -> int");
}

#[test]
fn given_null_handles_when_cloning_or_freeing_then_null_is_returned_or_nothing_happens() {
    unsafe {
        assert!(klisp_compiled_fn_clone(ptr::null()).is_null());
        klisp_compiled_fn_free(ptr::null_mut());
    }
}

#[test]
fn given_a_null_function_when_reading_then_each_accessor_is_refused_and_clears_its_outputs() {
    let (mut view, mut len) = (ptr::dangling(), 9);
    let message = refused(|error| unsafe {
        klisp_compiled_fn_get_name(ptr::null(), &mut view, &mut len, error)
    });
    assert_eq!(message, "function is null");
    assert_eq!((view, len), (ptr::null(), 0));
    let message = refused(|error| unsafe {
        klisp_compiled_fn_get_expanded(ptr::null(), &mut view, &mut len, error)
    });
    assert_eq!(message, "function is null");
    let mut signature = ptr::dangling_mut();
    let message = refused(|error| unsafe {
        klisp_compiled_fn_get_signature(ptr::null(), &mut signature, error)
    });
    assert_eq!(message, "function is null");
    assert!(signature.is_null());
}

#[test]
fn given_null_outputs_when_reading_a_function_then_each_accessor_is_refused() {
    let compiled = declared("f", ADD_ONE.as_bytes()).unwrap();
    let mut len = 0;
    let message = refused(|error| unsafe {
        klisp_compiled_fn_get_name(compiled.0, ptr::null_mut(), &mut len, error)
    });
    assert_eq!(message, "an output pointer is null");
    let message = refused(|error| unsafe {
        klisp_compiled_fn_get_expanded(compiled.0, ptr::null_mut(), &mut len, error)
    });
    assert_eq!(message, "an output pointer is null");
    let message = refused(|error| unsafe {
        klisp_compiled_fn_get_signature(compiled.0, ptr::null_mut(), error)
    });
    assert_eq!(message, "an output pointer is null");
}

#[test]
fn compiled_function_handles_are_send_and_sync_so_one_function_serves_many_threads() {
    fn shareable<T: Send + Sync>() {}
    shareable::<klisp_compiled_fn>();
}

#[test]
fn given_one_function_when_many_threads_clone_read_and_free_it_then_each_sees_the_same_function() {
    let compiled = declared("shared", ADD_ONE.as_bytes()).unwrap();
    let clones: Vec<Compiled> = (0..8)
        .map(|_| Compiled(unsafe { klisp_compiled_fn_clone(compiled.0) }))
        .collect();
    drop(compiled);
    let seen: Vec<(String, String)> = thread::scope(|scope| {
        let workers: Vec<_> = clones
            .into_iter()
            .map(|clone| {
                scope.spawn(move || {
                    let again = Compiled(unsafe { klisp_compiled_fn_clone(clone.0) });
                    drop(clone);
                    (again.name(), again.signature_text())
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    assert!(
        seen.iter()
            .all(|(name, sig)| name == "shared" && sig == "(int) -> int")
    );
    assert_eq!(seen.len(), 8);
}
