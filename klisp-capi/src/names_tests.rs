use std::ffi::CStr;
use std::ptr;

use klisp::Dialect;

use super::*;
use crate::compiled_fn::tests::{Failure, produced, text};
use crate::dialect::tests::{Builder, Built, refused, succeeds};
use crate::dialect_set::{
    klisp_dialect_builder_reserve_names, klisp_dialect_builder_set_source_limits,
};
use crate::status::{KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK};
use crate::string_list::{
    klisp_string_list_free, klisp_string_list_get_count, klisp_string_list_get_item,
};

struct OwnedList(*mut klisp_string_list);

impl OwnedList {
    fn count(&self) -> usize {
        let mut count = usize::MAX;
        succeeds(|error| unsafe { klisp_string_list_get_count(self.0, &mut count, error) });
        count
    }

    fn item(&self, index: usize) -> String {
        let (mut view, mut len) = (ptr::dangling(), 9);
        succeeds(|error| unsafe {
            klisp_string_list_get_item(self.0, index, &mut view, &mut len, error)
        });
        let nul_terminated = unsafe { CStr::from_ptr(view) };
        assert_eq!(nul_terminated.to_bytes().len(), len);
        text(view, len)
    }

    fn items(&self) -> Vec<String> {
        (0..self.count()).map(|index| self.item(index)).collect()
    }
}

impl Drop for OwnedList {
    fn drop(&mut self) {
        unsafe { klisp_string_list_free(self.0) };
    }
}

fn listed(
    call: impl FnOnce(*mut *mut klisp_string_list, *mut *mut klisp_error) -> klisp_status,
) -> Result<OwnedList, Failure> {
    produced(call).map(OwnedList)
}

fn free_symbols_of(built: &Built, source: &[u8]) -> Result<Vec<String>, Failure> {
    listed(|out, error| unsafe {
        klisp_free_symbols(built.0, source.as_ptr().cast(), source.len(), out, error)
    })
    .map(|list| list.items())
}

fn rust_free_symbols(dialect: &Dialect, source: &str) -> Result<Vec<String>, Failure> {
    klisp::free_symbols(dialect, source)
        .map(|names| names.into_iter().collect())
        .map_err(Failure::of)
}

const SOURCES: [&str; 5] = [
    "(fn [^int x] (+ x 1))",
    r#"(fn [^Order ord]
         (let [sub (subtotal (:items ord))]
           (+ sub (apply_discount sub))))"#,
    "(fn [n] (if (= n 0) 0 (count_down (- n 1))))",
    r#"(fn ^MyReturn [^MyType a]
         (match a
           ExternalEnum/Unit (on_unit)
           (ExternalEnum/Tag x) (on_tag x)))"#,
    "(fn [check x] (let [local (+ check x)] (helper local)))",
];

#[test]
fn given_the_builtin_names_when_listed_then_they_equal_rusts_in_order() {
    let list = listed(|out, error| unsafe { klisp_builtin_names(out, error) }).unwrap();
    let expected: Vec<String> = klisp::builtin_names().map(str::to_string).collect();
    assert!(expected.iter().any(|name| name == "car"));
    assert_eq!(list.count(), expected.len());
    assert_eq!(list.items(), expected);
}

#[test]
fn given_the_special_forms_when_listed_then_they_equal_rusts_in_order() {
    let list = listed(|out, error| unsafe { klisp_special_forms(out, error) }).unwrap();
    let expected: Vec<String> = klisp::special_forms().map(str::to_string).collect();
    assert!(expected.iter().any(|name| name == "if"));
    assert_eq!(list.items(), expected);
}

#[test]
fn given_several_sources_when_querying_free_symbols_then_each_set_equals_rusts_in_sorted_order() {
    let built = Builder::new().build();
    for source in SOURCES {
        let found = free_symbols_of(&built, source.as_bytes()).expect("valid declaration");
        assert_eq!(
            Ok(found.clone()),
            rust_free_symbols(built.dialect(), source)
        );
        let mut sorted = found.clone();
        sorted.sort();
        assert_eq!(found, sorted, "{source}");
    }
}

#[test]
fn given_a_source_without_free_symbols_when_queried_then_the_list_is_empty() {
    let built = Builder::new().build();
    let list = listed(|out, error| unsafe {
        klisp_free_symbols(built.0, b"(fn [x] x)".as_ptr().cast(), 10, out, error)
    })
    .unwrap();
    assert_eq!(list.count(), 0);
    assert_eq!(list.items(), Vec::<String>::new());
}

#[test]
fn given_reserved_names_when_querying_free_symbols_then_they_do_not_block_discovery() {
    let builder = Builder::new();
    let names: [&[u8]; 2] = [b"check", b"local"];
    let pointers: Vec<*const std::ffi::c_char> =
        names.iter().map(|name| name.as_ptr().cast()).collect();
    let lens: Vec<usize> = names.iter().map(|name| name.len()).collect();
    succeeds(|error| unsafe {
        klisp_dialect_builder_reserve_names(
            builder.ptr(),
            pointers.as_ptr(),
            lens.as_ptr(),
            2,
            error,
        )
    });
    let built = builder.build();
    let source = SOURCES[4];
    assert_eq!(
        free_symbols_of(&built, source.as_bytes()).unwrap(),
        vec!["helper".to_string()]
    );
    assert_eq!(
        free_symbols_of(&built, source.as_bytes()),
        rust_free_symbols(built.dialect(), source)
    );
}

#[cfg(feature = "macros")]
#[test]
fn given_a_prelude_macro_when_querying_free_symbols_then_names_it_introduces_are_left_out() {
    use crate::dialect_set::{
        klisp_dialect_builder_add_prelude, klisp_dialect_builder_add_standard_prelude,
    };
    let builder = Builder::new();
    succeeds(|error| unsafe { klisp_dialect_builder_add_standard_prelude(builder.ptr(), error) });
    let prelude = "(defsyntax wrap_prelude ([?x] (prelude_internal ?x)))";
    succeeds(|error| unsafe {
        klisp_dialect_builder_add_prelude(
            builder.ptr(),
            prelude.as_ptr().cast(),
            prelude.len(),
            error,
        )
    });
    let built = builder.build();
    let source = "(pred [x] (-> x (helper_one) (wrap_prelude) (helper_two)))";
    let found = free_symbols_of(&built, source.as_bytes()).unwrap();
    assert_eq!(
        found,
        vec!["helper_one".to_string(), "helper_two".to_string()]
    );
    assert_eq!(Ok(found), rust_free_symbols(built.dialect(), source));
}

#[test]
fn given_malformed_sources_when_querying_free_symbols_then_each_diagnostic_equals_rusts() {
    let built = Builder::new().build();
    for source in [
        "(fn [x] (+ x 1",
        "42",
        "(defn f [x] x)",
        "(fn [x] x) (fn [y] y)",
        "",
    ] {
        let failure = free_symbols_of(&built, source.as_bytes()).unwrap_err();
        assert_eq!(
            Err(failure),
            rust_free_symbols(built.dialect(), source),
            "{source}"
        );
    }
}

#[cfg(feature = "io")]
#[test]
fn given_registered_commands_when_querying_free_symbols_then_the_commands_are_left_out() {
    use crate::type_node::TypeNode;
    use crate::types::klisp_type;
    use crate::types::tests::Ty;
    let builder = Builder::new();
    let text = Ty(klisp_type::into_raw(TypeNode::Text));
    let params = [text.ptr()];
    for name in ["send", "db/get"] {
        succeeds(|error| unsafe {
            crate::dialect_set::klisp_dialect_builder_add_command(
                builder.ptr(),
                name.as_ptr().cast(),
                name.len(),
                params.as_ptr(),
                1,
                text.ptr(),
                error,
            )
        });
    }
    let built = builder.build();
    let source = "(fn [x] (send (db/get (helper x))))";
    let names = free_symbols_of(&built, source.as_bytes());
    assert_eq!(names, Ok(vec!["helper".to_string()]));
    assert_eq!(names, rust_free_symbols(built.dialect(), source));
}

#[test]
fn given_source_limits_when_querying_free_symbols_then_an_oversized_source_is_a_diagnostic() {
    let builder = Builder::new();
    succeeds(|error| unsafe {
        klisp_dialect_builder_set_source_limits(builder.ptr(), 16, 100, error)
    });
    let built = builder.build();
    let source = "(fn [x] (helper_with_long_name x))";
    let failure = free_symbols_of(&built, source.as_bytes()).unwrap_err();
    assert_eq!(failure.status, crate::status::KLISP_STATUS_DIAGNOSTIC);
    assert_eq!(Err(failure), rust_free_symbols(built.dialect(), source));
}

#[test]
fn given_null_or_non_utf8_arguments_when_querying_free_symbols_then_the_call_is_refused() {
    let built = Builder::new().build();
    let source = b"(fn [x] x)";
    let mut list = ptr::dangling_mut();
    let message = refused(|error| unsafe {
        klisp_free_symbols(
            ptr::null(),
            source.as_ptr().cast(),
            source.len(),
            &mut list,
            error,
        )
    });
    assert_eq!(message, "dialect is null");
    assert!(list.is_null());
    let message =
        refused(|error| unsafe { klisp_free_symbols(built.0, ptr::null(), 4, &mut list, error) });
    assert_eq!(message, "source is null but its length is 4");
    let message = refused(|error| unsafe {
        klisp_free_symbols(built.0, b"\xff".as_ptr().cast(), 1, &mut list, error)
    });
    assert_eq!(message, "source is not valid UTF-8");
    let message = refused(|error| unsafe {
        klisp_free_symbols(
            built.0,
            source.as_ptr().cast(),
            source.len(),
            ptr::null_mut(),
            error,
        )
    });
    assert_eq!(message, "an output pointer is null");
}

#[test]
fn given_null_outputs_when_listing_builtins_or_special_forms_then_the_call_is_refused() {
    let message = refused(|error| unsafe { klisp_builtin_names(ptr::null_mut(), error) });
    assert_eq!(message, "an output pointer is null");
    let message = refused(|error| unsafe { klisp_special_forms(ptr::null_mut(), error) });
    assert_eq!(message, "an output pointer is null");
}

#[test]
fn given_a_string_list_when_reading_past_its_end_or_through_null_then_the_read_is_refused() {
    let list = listed(|out, error| unsafe { klisp_special_forms(out, error) }).unwrap();
    let count = list.count();
    let (mut view, mut len) = (ptr::dangling(), 9);
    let message = refused(|error| unsafe {
        klisp_string_list_get_item(list.0, count, &mut view, &mut len, error)
    });
    assert_eq!(
        message,
        format!("index {count} is out of range for length {count}")
    );
    assert_eq!((view, len), (ptr::null(), 0));
    let message = refused(|error| unsafe {
        klisp_string_list_get_item(ptr::null(), 0, &mut view, &mut len, error)
    });
    assert_eq!(message, "list is null");
    let mut found = 9;
    let message =
        refused(|error| unsafe { klisp_string_list_get_count(ptr::null(), &mut found, error) });
    assert_eq!(message, "list is null");
    assert_eq!(found, 0);
    let message =
        refused(|error| unsafe { klisp_string_list_get_count(list.0, ptr::null_mut(), error) });
    assert_eq!(message, "an output pointer is null");
    let message = refused(|error| unsafe {
        klisp_string_list_get_item(list.0, 0, ptr::null_mut(), &mut len, error)
    });
    assert_eq!(message, "an output pointer is null");
    unsafe { klisp_string_list_free(ptr::null_mut()) };
}

#[test]
fn given_a_string_list_when_read_without_an_error_pointer_then_reads_still_succeed() {
    let list = listed(|out, error| unsafe { klisp_builtin_names(out, error) }).unwrap();
    let mut count = 0;
    assert_eq!(
        unsafe { klisp_string_list_get_count(list.0, &mut count, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(count > 0);
    let (mut view, mut len) = (ptr::null(), 0);
    assert_eq!(
        unsafe { klisp_string_list_get_item(list.0, count, &mut view, &mut len, ptr::null_mut()) },
        KLISP_STATUS_INVALID_ARGUMENT
    );
}

#[test]
fn string_list_handles_are_send_and_sync_so_threads_may_read_one_list() {
    fn shareable<T: Send + Sync>() {}
    shareable::<klisp_string_list>();
}
