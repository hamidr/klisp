use std::thread;

use super::*;
use crate::compiled_fn::tests::{Compiled, Failure, borrowed, produced, text};
use crate::dialect::tests::{Builder, Built};
use crate::status::{KLISP_STATUS_DIAGNOSTIC, KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK};

const EVENTS: &str = r#"(def double (fn ^int [^int x] (* x 2)))
(def greet (fn ^text [^text name] (str "hi " name)))
(def same (fn [x] x))
(def add (fn ^int [^int a ^int b] (+ a (same b))))"#;

const BROKEN: &str = "(def ok (fn ^int [^int x] x))\n(def bad (fn ^int [^int x] (+ x \"one\")))";

pub(crate) struct Owned(pub(crate) *mut klisp_module);

unsafe impl Send for Owned {}

impl Owned {
    fn name(&self) -> String {
        borrowed(|view, len, error| unsafe { klisp_module_get_name(self.0, view, len, error) })
    }

    pub(crate) fn count(&self) -> usize {
        let mut count = 9;
        let mut error = ptr::dangling_mut();
        let status = unsafe { klisp_module_get_function_count(self.0, &mut count, &mut error) };
        assert_eq!(status, KLISP_STATUS_OK);
        assert!(error.is_null());
        count
    }

    pub(crate) fn function_name(&self, index: usize) -> Result<String, Failure> {
        let mut len = 9;
        produced(|out: *mut *mut c_char, error| unsafe {
            klisp_module_get_function_name(self.0, index, out.cast(), &mut len, error)
        })
        .map(|view| text(view, len))
    }

    pub(crate) fn function(&self, index: usize) -> Result<Compiled, Failure> {
        Compiled::from(|out, error| unsafe { klisp_module_get_function(self.0, index, out, error) })
    }

    pub(crate) fn by_name(&self, name: &[u8]) -> Result<Compiled, Failure> {
        Compiled::from(|out, error| unsafe {
            klisp_module_get_function_by_name(self.0, name.as_ptr().cast(), name.len(), out, error)
        })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { klisp_module_free(self.0) };
    }
}

pub(crate) fn module(built: &Built, name: &[u8], source: &[u8]) -> Result<Owned, Failure> {
    produced(|out, error| unsafe {
        klisp_declare_module(
            built.0,
            name.as_ptr().cast(),
            name.len(),
            source.as_ptr().cast(),
            source.len(),
            out,
            error,
        )
    })
    .map(Owned)
}

fn events() -> (Built, Owned) {
    let built = Builder::new().build();
    let owned = module(&built, b"events", EVENTS.as_bytes()).unwrap();
    (built, owned)
}

fn invalid<T>(result: Result<T, Failure>) -> String {
    let failure = result.err().expect("the call is refused");
    assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
    failure.message
}

#[test]
fn given_a_module_when_listing_its_functions_then_the_boundary_functions_come_in_rusts_name_order()
{
    let (built, owned) = events();
    let rust = klisp::declare_module(built.dialect(), "events", EVENTS).unwrap();
    assert_eq!(owned.name(), "events");
    assert_eq!(owned.count(), rust.functions().len());
    let names: Vec<String> = (0..owned.count())
        .map(|index| owned.function_name(index).unwrap())
        .collect();
    let rust_names: Vec<String> = rust.functions().keys().cloned().collect();
    assert_eq!(names, rust_names);
    assert_eq!(names, ["add", "double", "greet"]);
    for (index, name) in names.iter().enumerate() {
        let function = owned.function(index).unwrap();
        assert_eq!(&function.name(), name);
        let rust_sig = rust.get(name).unwrap().signature().to_string();
        assert_eq!(function.signature_text(), rust_sig);
    }
}

#[test]
fn given_a_module_when_looking_up_functions_by_name_then_listed_ones_are_found_and_others_refused()
{
    let (_built, owned) = events();
    let greet = owned.by_name(b"greet").unwrap();
    assert_eq!(greet.name(), "greet");
    assert_eq!(greet.signature_text(), "(text) -> text");
    assert_eq!(
        invalid(owned.by_name(b"nope")),
        "module has no function `nope`"
    );
    assert_eq!(
        invalid(owned.by_name(b"same")),
        "module has no function `same`"
    );
    assert_eq!(invalid(owned.by_name(b"\xff")), "name is not valid UTF-8");
    let null_name = Compiled::from(|out, error| unsafe {
        klisp_module_get_function_by_name(owned.0, ptr::null(), 2, out, error)
    });
    assert_eq!(invalid(null_name), "name is null but its length is 2");
}

#[test]
fn given_an_index_past_the_end_when_reading_a_function_then_the_call_is_refused() {
    let (_built, owned) = events();
    let past = "index 3 is out of range for length 3";
    assert_eq!(invalid(owned.function(3)), past);
    assert_eq!(invalid(owned.function_name(3)), past);
}

#[test]
fn given_a_mistyped_module_when_declared_then_the_diagnostic_carries_rusts_position_and_source() {
    let built = Builder::new().build();
    let failure = module(&built, b"events", BROKEN.as_bytes()).err().unwrap();
    let rust = klisp::declare_module(built.dialect(), "events", BROKEN)
        .err()
        .unwrap();
    assert_eq!(failure, Failure::of(rust));
    assert_eq!(failure.status, KLISP_STATUS_DIAGNOSTIC);
    assert_eq!(failure.position.map(|(line, _)| line), Some(2));
    assert_eq!(failure.source.as_deref(), Some("events"));
}

#[test]
fn given_null_or_invalid_arguments_when_declaring_a_module_then_each_call_is_refused() {
    let built = Builder::new().build();
    let null = Built(ptr::null_mut());
    let source = EVENTS.as_bytes();
    assert_eq!(invalid(module(&null, b"m", source)), "dialect is null");
    assert_eq!(
        invalid(module(&built, b"\xff", source)),
        "name is not valid UTF-8"
    );
    assert_eq!(
        invalid(module(&built, b"m", b"(def f \xff)")),
        "source is not valid UTF-8"
    );
    let null_source = produced(|out: *mut *mut klisp_module, error| unsafe {
        klisp_declare_module(built.0, c"m".as_ptr(), 1, ptr::null(), 5, out, error)
    });
    assert_eq!(invalid(null_source), "source is null but its length is 5");
    let mut error = ptr::null_mut();
    let status = unsafe {
        klisp_declare_module(
            built.0,
            c"m".as_ptr(),
            1,
            source.as_ptr().cast(),
            source.len(),
            ptr::null_mut(),
            &mut error,
        )
    };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    unsafe { crate::error::klisp_error_free(error) };
}

#[test]
fn given_a_null_module_when_reading_then_each_accessor_is_refused_naming_the_module() {
    let null = Owned(ptr::null_mut());
    assert_eq!(invalid(null.function(0)), "module is null");
    assert_eq!(invalid(null.function_name(0)), "module is null");
    assert_eq!(invalid(null.by_name(b"add")), "module is null");
    let mut count = 9;
    let mut error = ptr::null_mut();
    let status = unsafe { klisp_module_get_function_count(null.0, &mut count, &mut error) };
    assert_eq!((status, count), (KLISP_STATUS_INVALID_ARGUMENT, 0));
    unsafe { crate::error::klisp_error_free(error) };
    let (mut view, mut len) = (ptr::dangling(), 9);
    let status = unsafe { klisp_module_get_name(null.0, &mut view, &mut len, ptr::null_mut()) };
    assert_eq!(
        (status, view, len),
        (KLISP_STATUS_INVALID_ARGUMENT, ptr::null(), 0)
    );
    unsafe {
        assert!(klisp_module_clone(ptr::null()).is_null());
    }
}

#[test]
fn given_functions_and_clones_read_from_a_module_when_the_module_is_freed_then_they_stay_valid() {
    let (_built, owned) = events();
    let function = owned.by_name(b"double").unwrap();
    let clone = Owned(unsafe { klisp_module_clone(owned.0) });
    drop(owned);
    assert_eq!(clone.name(), "events");
    drop(clone);
    assert_eq!(function.signature_text(), "(int) -> int");
}

#[test]
fn module_handles_are_send_and_sync_so_one_module_serves_many_threads() {
    fn shareable<T: Send + Sync>() {}
    shareable::<klisp_module>();
}

#[test]
fn given_one_module_when_many_threads_read_its_functions_then_each_sees_the_same_listing() {
    let (_built, owned) = events();
    let clones: Vec<Owned> = (0..8)
        .map(|_| Owned(unsafe { klisp_module_clone(owned.0) }))
        .collect();
    drop(owned);
    let seen: Vec<Vec<String>> = thread::scope(|scope| {
        let workers: Vec<_> = clones
            .into_iter()
            .map(|clone| {
                scope.spawn(move || {
                    (0..clone.count())
                        .map(|index| clone.function(index).unwrap().signature_text())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    let expected = ["(int, int) -> int", "(int) -> int", "(text) -> text"];
    assert!(seen.iter().all(|sigs| sigs == &expected));
}
