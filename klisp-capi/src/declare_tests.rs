use std::ptr;

use klisp::Dialect;

use super::*;
use crate::compiled_fn::tests::{Compiled, Failure, declared, rust_signature};
use crate::dialect::tests::{Builder, Built, succeeds};
use crate::dialect_set::{
    klisp_dialect_builder_reserve_names, klisp_dialect_builder_set_source_limits,
};
use crate::status::{KLISP_STATUS_DIAGNOSTIC, KLISP_STATUS_INVALID_ARGUMENT};

const ADD_ONE: &str = "(fn [^int x] (+ x 1))";
const UNCLOSED: &str = "(fn [^int x]\n  (+ x 1)";
const UNBOUND: &str = "(fn [^int x]\n  (+ x y))";

pub(crate) fn declared_with(built: &Built, name: &str, source: &[u8]) -> Result<Compiled, Failure> {
    Compiled::from(|out, error| unsafe {
        klisp_declare_with(
            built.0,
            name.as_ptr().cast(),
            name.len(),
            source.as_ptr().cast(),
            source.len(),
            out,
            error,
        )
    })
}

type Declare<'a> = dyn Fn(*const u8, usize, *const u8, usize) -> Result<Compiled, Failure> + 'a;

fn invalid(failure: Result<Compiled, Failure>) -> String {
    let failure = failure.err().expect("the call is refused");
    assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
    failure.message
}

fn rust_failure(dialect: &Dialect, source: &str) -> Failure {
    Failure::of(klisp::declare_with(dialect, "f", source).err().unwrap())
}

#[test]
fn given_valid_source_when_declared_then_the_function_has_its_name_and_rusts_signature() {
    let compiled = declared("add_one", ADD_ONE.as_bytes()).unwrap();
    assert_eq!(compiled.name(), "add_one");
    assert_eq!(compiled.signature_text(), rust_signature(ADD_ONE));
}

#[test]
fn given_unbalanced_source_when_declared_then_a_diagnostic_carries_rusts_message_and_position() {
    let failure = declared("f", UNCLOSED.as_bytes()).err().unwrap();
    assert_eq!(failure, rust_failure(&Dialect::new(), UNCLOSED));
    assert_eq!(failure.status, KLISP_STATUS_DIAGNOSTIC);
    assert!(failure.position.is_some());
    assert_eq!(failure.source, None);
}

#[test]
fn given_an_unbound_symbol_on_line_two_when_declared_then_the_diagnostic_points_at_it() {
    let failure = declared("f", UNBOUND.as_bytes()).err().unwrap();
    assert_eq!(failure, rust_failure(&Dialect::new(), UNBOUND));
    assert_eq!(failure.position.map(|(line, _)| line), Some(2));
}

#[test]
fn given_an_empty_dialect_when_declaring_with_it_then_it_matches_plain_declare() {
    let built = Builder::new().build();
    let compiled = declared_with(&built, "add_one", ADD_ONE.as_bytes()).unwrap();
    assert_eq!(compiled.name(), "add_one");
    assert_eq!(compiled.signature_text(), "(int) -> int");
    let failure = declared_with(&built, "f", UNBOUND.as_bytes()).err();
    assert_eq!(failure, declared("f", UNBOUND.as_bytes()).err());
}

#[test]
fn given_a_dialect_with_reserved_names_when_source_binds_one_then_rusts_diagnostic_is_returned() {
    let builder = Builder::new();
    let (name, len) = (c"secret".as_ptr(), 6usize);
    succeeds(|error| unsafe {
        klisp_dialect_builder_reserve_names(builder.ptr(), &name, &len, 1, error)
    });
    let built = builder.build();
    let source = "(fn [^int secret] secret)";
    let failure = declared_with(&built, "f", source.as_bytes()).err().unwrap();
    assert_eq!(failure, rust_failure(built.dialect(), source));
    assert_eq!(failure.status, KLISP_STATUS_DIAGNOSTIC);
}

#[test]
fn given_a_dialect_with_a_small_source_limit_when_declaring_past_it_then_a_diagnostic_is_returned()
{
    let builder = Builder::new();
    succeeds(|error| unsafe {
        klisp_dialect_builder_set_source_limits(builder.ptr(), 8, 64, error)
    });
    let failure = declared_with(&builder.build(), "f", ADD_ONE.as_bytes())
        .err()
        .unwrap();
    assert_eq!(failure.status, KLISP_STATUS_DIAGNOSTIC);
}

#[test]
fn given_a_null_dialect_when_declaring_with_it_then_the_call_is_refused() {
    let null = Built(ptr::null_mut());
    let message = invalid(declared_with(&null, "f", ADD_ONE.as_bytes()));
    assert_eq!(message, "dialect is null");
}

#[test]
fn given_null_or_invalid_utf8_text_when_declaring_then_each_call_is_refused_naming_the_argument() {
    let built = Builder::new().build();
    let declares: [&Declare<'_>; 2] = [
        &|name, name_len, source, source_len| {
            Compiled::from(|out, error| unsafe {
                klisp_declare(name.cast(), name_len, source.cast(), source_len, out, error)
            })
        },
        &|name, name_len, source, source_len| {
            Compiled::from(|out, error| unsafe {
                klisp_declare_with(
                    built.0,
                    name.cast(),
                    name_len,
                    source.cast(),
                    source_len,
                    out,
                    error,
                )
            })
        },
    ];
    let source = ADD_ONE.as_bytes();
    for declare in declares {
        let null_name = declare(ptr::null(), 3, source.as_ptr(), source.len());
        assert_eq!(invalid(null_name), "name is null but its length is 3");
        let null_source = declare(b"f".as_ptr(), 1, ptr::null(), 4);
        assert_eq!(invalid(null_source), "source is null but its length is 4");
        let bad_name = declare(b"\xff".as_ptr(), 1, source.as_ptr(), source.len());
        assert_eq!(invalid(bad_name), "name is not valid UTF-8");
        let bad_source = declare(b"f".as_ptr(), 1, b"(fn [] \xff)".as_ptr(), 9);
        assert_eq!(invalid(bad_source), "source is not valid UTF-8");
    }
}

#[test]
fn given_a_null_output_when_declaring_then_the_call_is_refused() {
    let built = Builder::new().build();
    let source = ADD_ONE.as_bytes();
    let mut error = ptr::null_mut();
    let status = unsafe {
        klisp_declare(
            c"f".as_ptr(),
            1,
            source.as_ptr().cast(),
            source.len(),
            ptr::null_mut(),
            &mut error,
        )
    };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    unsafe { crate::error::klisp_error_free(error) };
    let status = unsafe {
        klisp_declare_with(
            built.0,
            c"f".as_ptr(),
            1,
            source.as_ptr().cast(),
            source.len(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
}

#[test]
fn given_a_failing_declaration_without_an_error_out_param_then_only_the_status_is_returned() {
    let source = UNBOUND.as_bytes();
    let mut out = ptr::dangling_mut();
    let status = unsafe {
        klisp_declare(
            c"f".as_ptr(),
            1,
            source.as_ptr().cast(),
            source.len(),
            &mut out,
            ptr::null_mut(),
        )
    };
    assert_eq!(status, KLISP_STATUS_DIAGNOSTIC);
    assert!(out.is_null());
}

#[cfg(feature = "macros")]
mod macros {
    use super::*;
    use crate::dialect_set::{
        klisp_dialect_builder_add_core_prelude, klisp_dialect_builder_add_prelude,
        klisp_dialect_builder_set_expansion_limits,
    };

    const THREADED: &str = "(fn [^int x] (-> x (+ 1) (* 2)))";

    fn core_prelude(builder: &Builder) {
        succeeds(|error| unsafe { klisp_dialect_builder_add_core_prelude(builder.ptr(), error) });
    }

    #[test]
    fn given_a_prelude_macro_use_when_declared_then_the_expanded_source_is_macro_free_and_equals_rusts()
     {
        let builder = Builder::new();
        core_prelude(&builder);
        let built = builder.build();
        let compiled = declared_with(&built, "f", THREADED.as_bytes()).unwrap();
        let rust = klisp::declare_with(built.dialect(), "f", THREADED).unwrap();
        assert_eq!(compiled.expanded(), rust.expanded());
        assert!(!compiled.expanded().contains("->"));
        assert_eq!(compiled.signature_text(), "(int) -> int");
    }

    #[test]
    fn given_a_malformed_prelude_when_declaring_then_the_declaration_fails_with_its_diagnostic() {
        let builder = Builder::new();
        let prelude = "(defsyntax broken";
        succeeds(|error| unsafe {
            klisp_dialect_builder_add_prelude(
                builder.ptr(),
                prelude.as_ptr().cast(),
                prelude.len(),
                error,
            )
        });
        let built = builder.build();
        let failure = declared_with(&built, "f", ADD_ONE.as_bytes())
            .err()
            .unwrap();
        assert_eq!(failure.status, KLISP_STATUS_DIAGNOSTIC);
        assert_eq!(failure, rust_failure(built.dialect(), ADD_ONE));
    }

    #[test]
    fn given_zero_expansion_limits_when_declaring_a_macro_use_then_it_is_refused() {
        let builder = Builder::new();
        core_prelude(&builder);
        succeeds(|error| unsafe {
            klisp_dialect_builder_set_expansion_limits(builder.ptr(), 0, 0, 0, error)
        });
        let built = builder.build();
        let failure = declared_with(&built, "f", THREADED.as_bytes())
            .err()
            .unwrap();
        assert_eq!(failure.status, KLISP_STATUS_DIAGNOSTIC);
        assert_eq!(failure, rust_failure(built.dialect(), THREADED));
    }
}

#[cfg(feature = "modules")]
mod helpers {
    use std::ffi::c_char;

    use super::*;

    const TARGET: &str = "(fn ^int [^int n] (id (add_one (double n))))";
    const HELPERS: [(&str, &str); 3] = [
        ("add_one", "(fn [x] (+ (id x) 1))"),
        ("double", "(fn [x] (* x 2))"),
        ("id", "(fn [x] x)"),
    ];

    struct Helpers {
        names: Vec<*const c_char>,
        name_lens: Vec<usize>,
        sources: Vec<*const c_char>,
        source_lens: Vec<usize>,
    }

    impl Helpers {
        fn of(helpers: &[(&[u8], &[u8])]) -> Helpers {
            Helpers {
                names: helpers.iter().map(|(n, _)| n.as_ptr().cast()).collect(),
                name_lens: helpers.iter().map(|(n, _)| n.len()).collect(),
                sources: helpers.iter().map(|(_, s)| s.as_ptr().cast()).collect(),
                source_lens: helpers.iter().map(|(_, s)| s.len()).collect(),
            }
        }

        fn text(helpers: &[(&str, &str)]) -> Helpers {
            let bytes: Vec<(&[u8], &[u8])> = helpers
                .iter()
                .map(|(n, s)| (n.as_bytes(), s.as_bytes()))
                .collect();
            Helpers::of(&bytes)
        }

        fn declare(&self, built: &Built, name: &str, source: &str) -> Result<Compiled, Failure> {
            self.declare_raw(
                built,
                name,
                source,
                [self.names.as_ptr(), self.sources.as_ptr()],
                [self.name_lens.as_ptr(), self.source_lens.as_ptr()],
                self.names.len(),
            )
        }

        fn declare_raw(
            &self,
            built: &Built,
            name: &str,
            source: &str,
            arrays: [*const *const c_char; 2],
            lens: [*const usize; 2],
            count: usize,
        ) -> Result<Compiled, Failure> {
            Compiled::from(|out, error| unsafe {
                klisp_declare_with_helpers(
                    built.0,
                    name.as_ptr().cast(),
                    name.len(),
                    source.as_ptr().cast(),
                    source.len(),
                    arrays[0],
                    lens[0],
                    arrays[1],
                    lens[1],
                    count,
                    out,
                    error,
                )
            })
        }
    }

    #[test]
    fn given_cross_calling_helpers_in_any_order_when_declared_then_the_target_has_rusts_signature()
    {
        let built = Builder::new().build();
        let rust = klisp::declare_with_helpers(built.dialect(), "welcome", TARGET, HELPERS)
            .unwrap()
            .signature()
            .to_string();
        let mut reversed = HELPERS;
        reversed.reverse();
        for order in [HELPERS, reversed] {
            let compiled = Helpers::text(&order)
                .declare(&built, "welcome", TARGET)
                .unwrap();
            assert_eq!(compiled.name(), "welcome");
            assert_eq!(compiled.signature_text(), rust);
            assert_eq!(rust, "(int) -> int");
        }
    }

    #[test]
    fn given_mutually_recursive_helpers_when_declared_then_the_target_compiles() {
        let built = Builder::new().build();
        let helpers = Helpers::text(&[
            ("is_even", "(fn [n] (if (= n 0) true (is_odd (- n 1))))"),
            ("is_odd", "(fn [n] (if (= n 0) false (is_even (- n 1))))"),
        ]);
        let compiled = helpers
            .declare(&built, "check", "(fn ^bool [^int n] (is_even n))")
            .unwrap();
        assert_eq!(compiled.signature_text(), "(int) -> bool");
    }

    #[test]
    fn given_a_broken_helper_when_declared_then_the_diagnostic_is_attributed_to_that_helper() {
        let built = Builder::new().build();
        let broken = "(fn [x]\n  (+ x \"one\"))";
        let helpers = [("id", "(fn [x] x)"), ("broken", broken)];
        let failure = Helpers::text(&helpers)
            .declare(&built, "f", "(fn ^int [^int n] (id (broken n)))")
            .err()
            .unwrap();
        let rust = klisp::declare_with_helpers(
            built.dialect(),
            "f",
            "(fn ^int [^int n] (id (broken n)))",
            helpers,
        )
        .err()
        .unwrap();
        assert_eq!(failure, Failure::of(rust));
        assert_eq!(failure.status, KLISP_STATUS_DIAGNOSTIC);
        assert_eq!(failure.source.as_deref(), Some("broken"));
        assert_eq!(failure.position.map(|(line, _)| line), Some(2));
    }

    #[test]
    fn given_no_helpers_and_null_arrays_when_declared_then_the_target_alone_compiles() {
        let built = Builder::new().build();
        let none = Helpers::of(&[]);
        let compiled = none
            .declare_raw(&built, "f", ADD_ONE, [ptr::null(); 2], [ptr::null(); 2], 0)
            .unwrap();
        assert_eq!(compiled.signature_text(), "(int) -> int");
    }

    #[test]
    fn given_null_helper_arrays_with_a_count_when_declared_then_the_call_names_the_null_array() {
        let built = Builder::new().build();
        let one = Helpers::text(&[("id", "(fn [x] x)")]);
        let (names, sources) = (one.names.as_ptr(), one.sources.as_ptr());
        let (name_lens, source_lens) = (one.name_lens.as_ptr(), one.source_lens.as_ptr());
        let cases = [
            (
                [ptr::null(), sources],
                [name_lens, source_lens],
                "helper_names",
            ),
            (
                [names, sources],
                [ptr::null(), source_lens],
                "helper_name_lens",
            ),
            (
                [names, ptr::null()],
                [name_lens, source_lens],
                "helper_sources",
            ),
            (
                [names, sources],
                [name_lens, ptr::null()],
                "helper_source_lens",
            ),
        ];
        for (arrays, lens, what) in cases {
            let failure = one.declare_raw(&built, "f", TARGET, arrays, lens, 1);
            assert_eq!(
                invalid(failure),
                format!("{what} is null but its length is 1")
            );
        }
    }

    #[test]
    fn given_invalid_utf8_in_a_helper_when_declared_then_the_call_names_that_helper() {
        let built = Builder::new().build();
        let bad_source = Helpers::of(&[(b"id", b"(fn [x] x)"), (b"two", b"(fn [] \xff)")]);
        let failure = bad_source.declare(&built, "f", ADD_ONE);
        assert_eq!(invalid(failure), "helper_sources[1] is not valid UTF-8");
        let bad_name = Helpers::of(&[(b"\xff", b"(fn [x] x)")]);
        let failure = bad_name.declare(&built, "f", ADD_ONE);
        assert_eq!(invalid(failure), "helper_names[0] is not valid UTF-8");
        let null_name = Helpers {
            names: vec![ptr::null()],
            ..Helpers::text(&[("id", "(fn [x] x)")])
        };
        let failure = null_name.declare(&built, "f", ADD_ONE);
        assert_eq!(
            invalid(failure),
            "helper_names[0] is null but its length is 2"
        );
    }

    #[test]
    fn given_a_null_dialect_when_declaring_with_helpers_then_the_call_is_refused() {
        let null = Built(ptr::null_mut());
        let failure = Helpers::text(&HELPERS).declare(&null, "welcome", TARGET);
        assert_eq!(invalid(failure), "dialect is null");
    }
}
