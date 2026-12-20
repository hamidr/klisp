use std::ptr;

use klisp::{Signature, declare};

use super::*;
use crate::status::{KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK};
use crate::types::tests::{Ty, built, owned_text, refused};
use crate::types::{
    KLISP_TYPE_KIND_INT, KLISP_TYPE_KIND_LIST, KLISP_TYPE_KIND_OPEN_RECORD, KLISP_TYPE_KIND_TEXT,
};

struct Sig(*mut klisp_signature);

impl Sig {
    fn of(signature: &Signature) -> Sig {
        Sig(klisp_signature::into_raw(signature.clone()))
    }

    fn ptr(&self) -> *const klisp_signature {
        self.0
    }

    fn count(&self, read: CountReader) -> usize {
        let mut count = 99;
        let status = unsafe { read(self.0, &mut count, ptr::null_mut()) };
        assert_eq!(status, KLISP_STATUS_OK);
        count
    }

    fn flag(&self, read: FlagReader) -> bool {
        let mut flag = false;
        let status = unsafe { read(self.0, &mut flag, ptr::null_mut()) };
        assert_eq!(status, KLISP_STATUS_OK);
        flag
    }

    fn param(&self, index: usize) -> Ty {
        built(Box::new(move |out, err| unsafe {
            klisp_signature_get_param(self.0, index, out, err)
        }))
    }

    fn ret(&self) -> Ty {
        built(Box::new(|out, err| unsafe {
            klisp_signature_get_return(self.0, out, err)
        }))
    }

    fn fail(&self, index: usize) -> Ty {
        built(Box::new(move |out, err| unsafe {
            klisp_signature_get_fail(self.0, index, out, err)
        }))
    }

    fn text(&self) -> String {
        owned_text(|out, err| unsafe { klisp_signature_to_text(self.0, out, err) })
    }
}

impl Drop for Sig {
    fn drop(&mut self) {
        unsafe { klisp_signature_free(self.0) };
    }
}

type CountReader =
    unsafe extern "C" fn(*const klisp_signature, *mut usize, *mut *mut klisp_error) -> klisp_status;

type FlagReader =
    unsafe extern "C" fn(*const klisp_signature, *mut bool, *mut *mut klisp_error) -> klisp_status;

fn declared(source: &str) -> Signature {
    declare("f", source)
        .expect("source declares")
        .signature()
        .clone()
}

#[test]
fn given_a_pure_function_then_params_return_and_an_empty_effects_row_read_back() {
    let signature =
        declared("(fn [xs ^{:email text} user] (tuple (map (fn [x] (+ x 1)) xs) (:email user)))");
    let sig = Sig::of(&signature);
    assert_eq!(sig.count(klisp_signature_get_param_count), 2);
    assert_eq!(sig.param(0).kind(), KLISP_TYPE_KIND_LIST);
    assert_eq!(sig.param(1).text(), "{:email text}");
    assert_eq!(sig.ret().text(), "(tuple (list int) text)");
    assert!(!sig.flag(klisp_signature_get_return_optional));
    assert!(!sig.flag(klisp_signature_get_io));
    assert!(!sig.flag(klisp_signature_get_io_untagged));
    assert_eq!(sig.count(klisp_signature_get_io_capability_count), 0);
    assert_eq!(sig.count(klisp_signature_get_fail_count), 0);
    assert_eq!(sig.text(), signature.to_string());
}

#[test]
fn given_an_open_record_parameter_then_it_reads_back_as_an_open_record() {
    let signature = declared(r#"(fn [ev] (str "mailto:" (:email ev)))"#);
    let sig = Sig::of(&signature);
    let param = sig.param(0);
    assert_eq!(param.kind(), KLISP_TYPE_KIND_OPEN_RECORD);
    assert_eq!(sig.text(), "({:email text, ...}) -> text");
}

#[test]
fn given_an_optional_return_then_the_flag_is_set_and_the_return_type_is_the_inner_type() {
    let signature = declared("(fn [x] (if (> x 0) (some x) nil))");
    assert!(signature.ret_optional, "{signature}");
    let sig = Sig::of(&signature);
    assert!(sig.flag(klisp_signature_get_return_optional));
    assert_eq!(sig.ret().text(), signature.ret.to_string());
    assert_eq!(sig.text(), signature.to_string());
    assert!(sig.text().ends_with('?'));
}

#[test]
fn given_a_function_that_fails_with_text_then_the_effects_row_lists_the_fail_type() {
    let signature = declared(r#"(fn [x] (if (> x 0) x (fail "non-positive")))"#);
    let sig = Sig::of(&signature);
    assert!(!sig.flag(klisp_signature_get_io));
    assert_eq!(sig.count(klisp_signature_get_fail_count), 1);
    assert_eq!(sig.fail(0).kind(), KLISP_TYPE_KIND_TEXT);
    assert_eq!(sig.text(), "(int) -> int ! {fail text}");
}

#[test]
fn given_an_io_function_then_the_io_flag_and_return_type_read_back() {
    use klisp::{BoundaryType, CommandSig, CommandType, Dialect, declare_with};

    let dialect = Dialect::new().command(CommandSig::new(
        "db/fetch",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Text),
    ));
    let f =
        declare_with(&dialect, "fetch", "(fn [id] (db/fetch id))").expect("io function declares");
    let sig = Sig::of(f.signature());
    assert!(sig.flag(klisp_signature_get_io));
    assert!(sig.flag(klisp_signature_get_io_untagged));
    assert_eq!(sig.count(klisp_signature_get_io_capability_count), 0);
    assert_eq!(sig.count(klisp_signature_get_fail_count), 0);
    assert_eq!(sig.param(0).kind(), KLISP_TYPE_KIND_INT);
    assert_eq!(sig.ret().kind(), KLISP_TYPE_KIND_TEXT);
    assert_eq!(sig.text(), "(int) -> text ! {io}");
}

#[test]
fn given_a_tagged_io_function_then_io_untagged_and_capabilities_read_back() {
    use std::ffi::c_char;
    use std::slice;

    use klisp::{BoundaryType, CommandSig, CommandType, Dialect, declare_with};

    let dialect = Dialect::new()
        .command(
            CommandSig::new(
                "db/fetch",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Text),
            )
            .with_io_capabilities(["db/read", "audit"]),
        )
        .command(CommandSig::new("legacy/ping", vec![], CommandType::unit()));

    let tagged = declare_with(&dialect, "fetch", "(fn [id] (db/fetch id))").expect("declares");
    let sig = Sig::of(tagged.signature());
    assert!(sig.flag(klisp_signature_get_io));
    assert!(!sig.flag(klisp_signature_get_io_untagged));
    assert_eq!(sig.count(klisp_signature_get_io_capability_count), 2);
    for (index, expected) in [(0, "audit"), (1, "db/read")] {
        let (mut name, mut len) = (ptr::null::<c_char>(), 0);
        let status = unsafe {
            klisp_signature_get_io_capability(
                sig.ptr(),
                index,
                &mut name,
                &mut len,
                ptr::null_mut(),
            )
        };
        assert_eq!(status, KLISP_STATUS_OK);
        let bytes = unsafe { slice::from_raw_parts(name.cast::<u8>(), len) };
        assert_eq!(bytes, expected.as_bytes());
        assert_eq!(unsafe { *name.add(len) }, 0);
    }

    let mixed = declare_with(
        &dialect,
        "mixed",
        "(fn [id] (let [_ (legacy/ping)] (db/fetch id)))",
    )
    .expect("declares");
    let mixed_sig = Sig::of(mixed.signature());
    assert!(mixed_sig.flag(klisp_signature_get_io));
    assert!(mixed_sig.flag(klisp_signature_get_io_untagged));
    assert_eq!(mixed_sig.count(klisp_signature_get_io_capability_count), 2);
}

#[cfg(feature = "modules")]
#[test]
fn given_a_function_that_fails_with_defdata_types_then_each_fail_type_reads_back_as_an_enum() {
    use std::ffi::c_char;
    use std::slice;

    use klisp::{Dialect, declare_module};

    use crate::types::KLISP_TYPE_KIND_ENUM;
    use crate::types_get::{klisp_type_get_enum_name, klisp_type_get_length};

    let source = r#"
        (defdata Err (NotFound text) Denied)
        (defdata Other (Timeout int))
        (def both (fn [x]
          (cond (= x 0) (fail (Err/NotFound "a"))
                (= x 1) (fail Err/Denied)
                (= x 2) (fail (Other/Timeout 5))
                :else x)))
    "#;
    let module = declare_module(&Dialect::default(), "m", source).expect("module compiles");
    let signature = module.get("both").unwrap().signature().clone();
    let sig = Sig::of(&signature);
    assert_eq!(sig.count(klisp_signature_get_fail_count), 2);
    let err = sig.fail(0);
    assert_eq!(err.kind(), KLISP_TYPE_KIND_ENUM);
    let (mut name, mut len) = (ptr::null::<c_char>(), 0);
    let status =
        unsafe { klisp_type_get_enum_name(err.ptr(), &mut name, &mut len, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    assert_eq!(
        unsafe { slice::from_raw_parts(name.cast::<u8>(), len) },
        b"Err"
    );
    let mut variants = 0;
    let status = unsafe { klisp_type_get_length(err.ptr(), &mut variants, ptr::null_mut()) };
    assert_eq!((status, variants), (KLISP_STATUS_OK, 2));
    assert_eq!(
        err.node().to_boundary().as_ref(),
        Ok(&signature.effects.fails[0])
    );
    assert_eq!(sig.fail(1).text(), "Other");
    assert_eq!(sig.text(), "(int) -> int ! {fail Err, fail Other}");
}

#[cfg(feature = "modules")]
#[test]
fn given_a_function_with_io_and_a_defdata_failure_then_both_effects_read_back() {
    use klisp::{BoundaryType, CommandSig, CommandType, Dialect, declare_module};

    let dialect = Dialect::new().command(CommandSig::new(
        "db/fetch",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Text),
    ));
    let source = r#"
        (defdata Err Missing)
        (def load (fn [id] (if (> id 0) (db/fetch id) (fail Err/Missing))))
    "#;
    let module = declare_module(&dialect, "m", source).expect("module compiles");
    let signature = module.get("load").unwrap().signature().clone();
    let sig = Sig::of(&signature);
    assert!(sig.flag(klisp_signature_get_io));
    assert_eq!(sig.count(klisp_signature_get_fail_count), 1);
    assert_eq!(sig.fail(0).text(), "Err");
    assert_eq!(sig.text(), signature.to_string());
    assert_eq!(sig.text(), "(int) -> text ! {io, fail Err}");
}

#[test]
fn given_an_index_past_the_end_when_a_param_or_fail_is_read_then_it_is_refused() {
    let sig = Sig::of(&declared("(fn [x] (+ x 1))"));
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_signature_get_param(sig.ptr(), 1, out, err)
        })),
        "index 1 is out of range for length 1"
    );
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_signature_get_fail(sig.ptr(), 0, out, err)
        })),
        "index 0 is out of range for length 0"
    );
    let (mut name, mut len, mut err) = (ptr::dangling(), 9, ptr::null_mut());
    let status =
        unsafe { klisp_signature_get_io_capability(sig.ptr(), 0, &mut name, &mut len, &mut err) };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    assert!(name.is_null() && len == 0);
    assert_eq!(
        unsafe { &*err }.message_text(),
        "index 0 is out of range for length 0"
    );
    unsafe { crate::error::klisp_error_free(err) };
}

#[test]
fn given_a_null_signature_then_every_accessor_returns_invalid_argument_and_clears_outputs() {
    let null = ptr::null::<klisp_signature>();
    let mut ty = ptr::dangling_mut();
    let (mut count, mut flag) = (9, true);
    let mut string = ptr::dangling_mut();
    let (mut cap_name, mut cap_len) = (ptr::dangling(), 9);
    let e = ptr::null_mut();
    let statuses = unsafe {
        [
            klisp_signature_get_param_count(null, &mut count, e),
            klisp_signature_get_param(null, 0, &mut ty, e),
            klisp_signature_get_return(null, &mut ty, e),
            klisp_signature_get_return_optional(null, &mut flag, e),
            klisp_signature_get_io(null, &mut flag, e),
            klisp_signature_get_io_untagged(null, &mut flag, e),
            klisp_signature_get_io_capability_count(null, &mut count, e),
            klisp_signature_get_io_capability(null, 0, &mut cap_name, &mut cap_len, e),
            klisp_signature_get_fail_count(null, &mut count, e),
            klisp_signature_get_fail(null, 0, &mut ty, e),
            klisp_signature_to_text(null, &mut string, e),
        ]
    };
    assert!(statuses.iter().all(|s| *s == KLISP_STATUS_INVALID_ARGUMENT));
    assert!(ty.is_null() && string.is_null() && cap_name.is_null());
    assert_eq!((count, flag, cap_len), (0, false, 0));
    let mut error = ptr::null_mut();
    unsafe { klisp_signature_get_io(null, &mut flag, &mut error) };
    assert_eq!(unsafe { &*error }.message_text(), "signature is null");
    unsafe { crate::error::klisp_error_free(error) };
}

#[test]
fn given_a_null_output_then_every_accessor_returns_invalid_argument() {
    let sig = Sig::of(&declared("(fn [x] (+ x 1))"));
    let (mut cap_name, mut cap_len) = (ptr::dangling(), 9);
    let e = ptr::null_mut();
    let statuses = unsafe {
        [
            klisp_signature_get_param_count(sig.ptr(), ptr::null_mut(), e),
            klisp_signature_get_param(sig.ptr(), 0, ptr::null_mut(), e),
            klisp_signature_get_return(sig.ptr(), ptr::null_mut(), e),
            klisp_signature_get_return_optional(sig.ptr(), ptr::null_mut(), e),
            klisp_signature_get_io(sig.ptr(), ptr::null_mut(), e),
            klisp_signature_get_io_untagged(sig.ptr(), ptr::null_mut(), e),
            klisp_signature_get_io_capability_count(sig.ptr(), ptr::null_mut(), e),
            klisp_signature_get_io_capability(sig.ptr(), 0, ptr::null_mut(), &mut cap_len, e),
            klisp_signature_get_io_capability(sig.ptr(), 0, &mut cap_name, ptr::null_mut(), e),
            klisp_signature_get_fail_count(sig.ptr(), ptr::null_mut(), e),
            klisp_signature_get_fail(sig.ptr(), 0, ptr::null_mut(), e),
            klisp_signature_to_text(sig.ptr(), ptr::null_mut(), e),
        ]
    };
    assert!(statuses.iter().all(|s| *s == KLISP_STATUS_INVALID_ARGUMENT));
    assert!(cap_name.is_null() && cap_len == 0);
}

#[test]
fn given_a_type_read_from_a_signature_then_it_outlives_the_signature() {
    let sig = Sig::of(&declared("(fn [xs] (map (fn [x] (+ x 1)) xs))"));
    let param = sig.param(0);
    drop(sig);
    assert_eq!(param.text(), "(list int)");
    assert_eq!(param.kind(), KLISP_TYPE_KIND_LIST);
    let mut item = ptr::null_mut();
    let status = unsafe {
        crate::types_get::klisp_type_get_element(param.ptr(), &mut item, ptr::null_mut())
    };
    assert_eq!(status, KLISP_STATUS_OK);
    assert_eq!(Ty(item).kind(), KLISP_TYPE_KIND_INT);
}

#[test]
fn given_null_when_a_signature_is_freed_then_nothing_happens() {
    unsafe { klisp_signature_free(ptr::null_mut()) };
}
