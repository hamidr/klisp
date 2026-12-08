use std::ffi::c_char;
use std::ptr;

use klisp::{DEFAULT_MAX_NESTING, DEFAULT_MAX_SOURCE_BYTES, DEFAULT_MAX_TYPE_NODES, Dialect};

use super::*;
use crate::dialect_set::*;
use crate::error::klisp_error_free;
use crate::status::{KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK};

pub(crate) struct Builder(pub(crate) *mut klisp_dialect_builder);

impl Builder {
    pub(crate) fn new() -> Builder {
        let mut builder = ptr::dangling_mut();
        succeeds(|error| unsafe { klisp_dialect_builder_new(&mut builder, error) });
        assert!(!builder.is_null());
        Builder(builder)
    }

    pub(crate) fn ptr(&self) -> *mut klisp_dialect_builder {
        self.0
    }

    pub(crate) fn build(&self) -> Built {
        let mut dialect = ptr::dangling_mut();
        succeeds(|error| unsafe { klisp_dialect_build(self.0, &mut dialect, error) });
        assert!(!dialect.is_null());
        Built(dialect)
    }
}

impl Drop for Builder {
    fn drop(&mut self) {
        unsafe { klisp_dialect_builder_free(self.0) };
    }
}

pub(crate) struct Built(pub(crate) *mut klisp_dialect);

impl Built {
    pub(crate) fn dialect(&self) -> &Dialect {
        unsafe { (*self.0).dialect() }
    }

    pub(crate) fn declare(&self, source: &str) -> Result<String, String> {
        crate::declare::tests::declared_with(self, "f", source.as_bytes())
            .map(|compiled| compiled.signature_text())
            .map_err(|failure| failure.message)
    }
}

impl Drop for Built {
    fn drop(&mut self) {
        unsafe { klisp_dialect_free(self.0) };
    }
}

pub(crate) fn succeeds(call: impl FnOnce(*mut *mut klisp_error) -> klisp_status) {
    let mut error = ptr::dangling_mut();
    let status = call(&mut error);
    let message = if error.is_null() {
        String::new()
    } else {
        unsafe { &*error }.message_text().to_string()
    };
    assert_eq!(status, KLISP_STATUS_OK, "{message}");
    assert!(error.is_null());
}

pub(crate) fn refused(call: impl FnOnce(*mut *mut klisp_error) -> klisp_status) -> String {
    let mut error = ptr::null_mut();
    assert_eq!(call(&mut error), KLISP_STATUS_INVALID_ARGUMENT);
    assert!(!error.is_null(), "a refused call reports an error");
    let message = unsafe { &*error }.message_text().to_string();
    unsafe { klisp_error_free(error) };
    message
}

fn source_limits(built: &Built) -> (usize, usize) {
    let (mut max_bytes, mut max_nesting) = (9, 9);
    succeeds(|error| unsafe {
        klisp_dialect_get_source_limits(built.0, &mut max_bytes, &mut max_nesting, error)
    });
    (max_bytes, max_nesting)
}

fn reserve(builder: &Builder, names: &[&[u8]]) -> klisp_status {
    let pointers: Vec<*const c_char> = names.iter().map(|name| name.as_ptr().cast()).collect();
    let lens: Vec<usize> = names.iter().map(|name| name.len()).collect();
    unsafe {
        klisp_dialect_builder_reserve_names(
            builder.ptr(),
            pointers.as_ptr(),
            lens.as_ptr(),
            names.len(),
            ptr::null_mut(),
        )
    }
}

fn set_source_limits(builder: &Builder, max_bytes: usize, max_nesting: usize) {
    succeeds(|error| unsafe {
        klisp_dialect_builder_set_source_limits(builder.ptr(), max_bytes, max_nesting, error)
    });
}

#[test]
fn given_a_new_builder_when_built_then_the_dialect_has_klisp_defaults_and_declares_plain_source() {
    let built = Builder::new().build();
    assert_eq!(
        source_limits(&built),
        (DEFAULT_MAX_SOURCE_BYTES, DEFAULT_MAX_NESTING)
    );
    assert_eq!(
        built.declare("(fn [^int x] (+ x 1))"),
        Ok("(int) -> int".to_string())
    );
}

#[test]
fn given_null_outputs_when_creating_or_building_then_the_call_is_refused() {
    assert_eq!(
        refused(|error| unsafe { klisp_dialect_builder_new(ptr::null_mut(), error) }),
        "an output pointer is null"
    );
    let builder = Builder::new();
    assert_eq!(
        refused(|error| unsafe { klisp_dialect_build(builder.ptr(), ptr::null_mut(), error) }),
        "an output pointer is null"
    );
}

#[test]
fn given_a_null_builder_when_building_then_the_call_is_refused_and_no_dialect_is_written() {
    let mut dialect = ptr::dangling_mut();
    let message = refused(|error| unsafe { klisp_dialect_build(ptr::null(), &mut dialect, error) });
    assert_eq!(message, "builder is null");
    assert!(dialect.is_null());
}

#[test]
fn given_null_handles_when_freeing_cloning_or_reading_then_nothing_happens_or_the_call_is_refused()
{
    unsafe {
        klisp_dialect_builder_free(ptr::null_mut());
        klisp_dialect_free(ptr::null_mut());
        assert!(klisp_dialect_clone(ptr::null()).is_null());
    }
    let (mut max_bytes, mut max_nesting) = (9, 9);
    let message = refused(|error| unsafe {
        klisp_dialect_get_source_limits(ptr::null(), &mut max_bytes, &mut max_nesting, error)
    });
    assert_eq!(message, "dialect is null");
    assert_eq!((max_bytes, max_nesting), (0, 0));
}

#[test]
fn given_a_null_builder_when_calling_any_setter_then_each_is_refused_naming_the_builder() {
    let name: *const c_char = c"x".as_ptr();
    let name_len = 1usize;
    #[cfg_attr(not(feature = "macros"), allow(unused_mut))]
    let mut setters: Vec<Box<dyn Fn(*mut *mut klisp_error) -> klisp_status>> = vec![
        Box::new(|error| unsafe {
            klisp_dialect_builder_set_source_limits(ptr::null_mut(), 1, 1, error)
        }),
        Box::new(move |error| unsafe {
            klisp_dialect_builder_reserve_names(ptr::null_mut(), &name, &name_len, 1, error)
        }),
    ];
    #[cfg(feature = "macros")]
    setters.extend::<[Box<dyn Fn(*mut *mut klisp_error) -> klisp_status>; 5]>([
        Box::new(move |error| unsafe {
            klisp_dialect_builder_add_prelude(ptr::null_mut(), name, 1, error)
        }),
        Box::new(|error| unsafe { klisp_dialect_builder_add_core_prelude(ptr::null_mut(), error) }),
        Box::new(|error| unsafe {
            klisp_dialect_builder_add_standard_prelude(ptr::null_mut(), error)
        }),
        Box::new(|error| unsafe {
            klisp_dialect_builder_set_expansion_limits(ptr::null_mut(), 1, 1, 1, error)
        }),
        Box::new(|error| unsafe {
            klisp_dialect_builder_set_forbid_user_macros(ptr::null_mut(), true, error)
        }),
    ]);
    #[cfg(all(feature = "macros", feature = "modules"))]
    setters.push(Box::new(|error| unsafe {
        klisp_dialect_builder_add_module_prelude(ptr::null_mut(), error)
    }));
    #[cfg(feature = "fs-loader")]
    setters.push(Box::new(move |error| unsafe {
        klisp_dialect_builder_set_fs_loader(ptr::null_mut(), name, 1, error)
    }));
    setters.push(Box::new(|error| unsafe {
        klisp_dialect_builder_set_type_limits(ptr::null_mut(), 10, error)
    }));
    for setter in &setters {
        assert_eq!(refused(setter), "builder is null");
    }
}

#[test]
fn given_type_limits_when_declaring_past_them_then_the_declaration_is_refused() {
    let builder = Builder::new();
    let default_built = builder.build();
    let mut max_nodes = 0usize;
    succeeds(|error| unsafe {
        klisp_dialect_get_type_limits(default_built.0, &mut max_nodes, error)
    });
    assert_eq!(max_nodes, KLISP_DEFAULT_MAX_TYPE_NODES);
    assert_eq!(max_nodes, DEFAULT_MAX_TYPE_NODES);

    succeeds(|error| unsafe { klisp_dialect_builder_set_type_limits(builder.ptr(), 8, error) });
    let built = builder.build();
    succeeds(|error| unsafe { klisp_dialect_get_type_limits(built.0, &mut max_nodes, error) });
    assert_eq!(max_nodes, 8);
    assert_eq!(
        built.declare("(fn [x] (let [a [x x] b [a a] c {:x a :y b}] c))"),
        Err("declaration exceeds maximum type nodes (8)".to_string())
    );

    succeeds(|error| unsafe { klisp_dialect_builder_set_type_limits(builder.ptr(), 0, error) });
    let zero = builder.build();
    assert_eq!(
        zero.declare("(fn [x] (+ x 1))"),
        Err("declaration exceeds maximum type nodes (0)".to_string())
    );
}

#[test]
fn given_source_limits_when_declaring_past_them_then_the_declaration_is_refused() {
    let builder = Builder::new();
    set_source_limits(&builder, 24, 2);
    let built = builder.build();
    assert_eq!(source_limits(&built), (24, 2));
    assert_eq!(built.declare("(fn [] 1)"), Ok("() -> int".to_string()));
    assert_eq!(
        built.declare("(fn [^int x] (+ x 1000000))"),
        Err("declaration is larger than 24 bytes".to_string())
    );
    assert_eq!(
        built.declare("(fn [] [[1]])"),
        Err("declaration nests forms more than 2 levels deep".to_string())
    );
}

#[test]
fn given_a_zero_byte_source_limit_when_set_then_it_is_accepted_and_refuses_every_declaration() {
    let builder = Builder::new();
    set_source_limits(&builder, 0, 0);
    let built = builder.build();
    assert_eq!(source_limits(&built), (0, 0));
    assert_eq!(
        built.declare("1"),
        Err("declaration is larger than 0 bytes".to_string())
    );
}

#[test]
fn given_a_built_dialect_when_the_builder_changes_then_the_dialect_keeps_its_settings() {
    let builder = Builder::new();
    let first = builder.build();
    set_source_limits(&builder, 12, 3);
    assert_eq!(reserve(&builder, &[b"check"]), KLISP_STATUS_OK);
    let second = builder.build();
    assert_eq!(
        source_limits(&first),
        (DEFAULT_MAX_SOURCE_BYTES, DEFAULT_MAX_NESTING)
    );
    assert_eq!(source_limits(&second), (12, 3));
    assert!(first.declare("(fn [^int check] check)").is_ok());
    assert!(second.declare("(fn [^int check] check)").is_err());
}

#[test]
fn given_two_builds_of_one_builder_when_compared_then_they_are_independent_handles_with_equal_settings()
 {
    let builder = Builder::new();
    set_source_limits(&builder, 40, 5);
    let first = builder.build();
    let second = builder.build();
    assert_ne!(first.0, second.0);
    assert_eq!(source_limits(&first), source_limits(&second));
    drop(first);
    assert_eq!(source_limits(&second), (40, 5));
}

#[test]
fn given_a_freed_builder_and_a_cloned_dialect_when_one_handle_is_freed_then_the_other_still_declares()
 {
    let builder = Builder::new();
    set_source_limits(&builder, 30, 4);
    let built = builder.build();
    drop(builder);
    let clone = Built(unsafe { klisp_dialect_clone(built.0) });
    drop(built);
    assert_eq!(source_limits(&clone), (30, 4));
    assert_eq!(clone.declare("(fn [] true)"), Ok("() -> bool".to_string()));
}

#[test]
fn given_reserved_names_when_declaring_source_that_binds_one_then_it_is_refused() {
    let builder = Builder::new();
    assert_eq!(reserve(&builder, &[b"check", b"guard"]), KLISP_STATUS_OK);
    let built = builder.build();
    assert_eq!(
        built.declare("(fn [guard] guard)"),
        Err("`guard` is a reserved name: `f` line 1 cannot define or bind it".to_string())
    );
    assert!(built.declare("(fn [^int x] x)").is_ok());
}

#[test]
fn given_an_invalid_name_when_reserving_then_the_call_is_refused_and_no_name_is_reserved() {
    let builder = Builder::new();
    assert_eq!(
        reserve(&builder, &[b"check", b"\xff"]),
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(reserve(&builder, &[b""]), KLISP_STATUS_INVALID_ARGUMENT);
    let built = builder.build();
    assert!(built.declare("(fn [^int check] check)").is_ok());
    let message = refused(|error| unsafe {
        klisp_dialect_builder_reserve_names(builder.ptr(), ptr::null(), ptr::null(), 2, error)
    });
    assert_eq!(message, "names is null but its length is 2");
    assert_eq!(
        refused(|error| unsafe {
            let empty: *const c_char = c"".as_ptr();
            let len = 0usize;
            klisp_dialect_builder_reserve_names(builder.ptr(), &empty, &len, 1, error)
        }),
        "names[0] is empty"
    );
}

#[test]
fn given_null_lengths_or_an_invalid_name_when_reserving_then_the_call_is_refused_naming_it() {
    let builder = Builder::new();
    let bad = [0xff_u8];
    let names = ["check".as_ptr().cast::<c_char>(), bad.as_ptr().cast()];
    let lens = [5usize, 1];
    assert_eq!(
        refused(|error| unsafe {
            klisp_dialect_builder_reserve_names(
                builder.ptr(),
                names.as_ptr(),
                ptr::null(),
                2,
                error,
            )
        }),
        "name_lens is null but its length is 2"
    );
    assert_eq!(
        refused(|error| unsafe {
            klisp_dialect_builder_reserve_names(
                builder.ptr(),
                names.as_ptr(),
                lens.as_ptr(),
                2,
                error,
            )
        }),
        "names[1] is not valid UTF-8"
    );
}

#[test]
fn given_no_names_when_reserving_then_the_call_succeeds_with_null_arrays() {
    let builder = Builder::new();
    succeeds(|error| unsafe {
        klisp_dialect_builder_reserve_names(builder.ptr(), ptr::null(), ptr::null(), 0, error)
    });
}

#[test]
fn dialect_handles_are_send_and_sync_so_one_dialect_serves_many_threads() {
    fn shareable<T: Send + Sync>() {}
    shareable::<Dialect>();
    shareable::<klisp_dialect>();
}

#[cfg(feature = "macros")]
mod macros {
    use klisp::{DEFAULT_MAX_EXPANSION_DEPTH, DEFAULT_MAX_EXPANSION_NODES};

    use super::*;

    fn add_prelude(builder: &Builder, source: &[u8]) -> klisp_status {
        unsafe {
            klisp_dialect_builder_add_prelude(
                builder.ptr(),
                source.as_ptr().cast(),
                source.len(),
                ptr::null_mut(),
            )
        }
    }

    fn expansion_limits(built: &Built) -> (usize, usize, usize) {
        let (mut depth, mut nodes, mut nesting) = (9, 9, 9);
        succeeds(|error| unsafe {
            klisp_dialect_get_expansion_limits(built.0, &mut depth, &mut nodes, &mut nesting, error)
        });
        (depth, nodes, nesting)
    }

    fn user_macros_forbidden(built: &Built) -> bool {
        let mut forbidden = false;
        succeeds(|error| unsafe {
            klisp_dialect_get_user_macros_forbidden(built.0, &mut forbidden, error)
        });
        forbidden
    }

    #[test]
    fn default_expansion_constants_equal_klisps_defaults() {
        assert_eq!(
            KLISP_DEFAULT_MAX_EXPANSION_DEPTH,
            DEFAULT_MAX_EXPANSION_DEPTH
        );
        assert_eq!(
            KLISP_DEFAULT_MAX_EXPANSION_NODES,
            DEFAULT_MAX_EXPANSION_NODES
        );
        let built = Builder::new().build();
        assert_eq!(
            expansion_limits(&built),
            (
                KLISP_DEFAULT_MAX_EXPANSION_DEPTH,
                KLISP_DEFAULT_MAX_EXPANSION_NODES,
                crate::value_edn::KLISP_DEFAULT_MAX_NESTING
            )
        );
        assert!(!user_macros_forbidden(&built));
    }

    #[test]
    fn given_a_prelude_source_when_declaring_its_macro_then_the_macro_expands() {
        let builder = Builder::new();
        assert!(
            Builder::new()
                .build()
                .declare("(fn [^int x] (bump x))")
                .is_err()
        );
        assert_eq!(
            add_prelude(&builder, b"(defsyntax bump ([?x] (+ ?x 1)))"),
            KLISP_STATUS_OK
        );
        let built = builder.build();
        assert_eq!(built.dialect().preludes().len(), 1);
        assert_eq!(
            built.declare("(fn [^int x] (bump x))"),
            Ok("(int) -> int".to_string())
        );
    }

    #[test]
    fn given_an_invalid_prelude_text_when_adding_then_the_call_is_refused_and_nothing_is_added() {
        let builder = Builder::new();
        assert_eq!(
            add_prelude(&builder, b"\xff"),
            KLISP_STATUS_INVALID_ARGUMENT
        );
        let message = refused(|error| unsafe {
            klisp_dialect_builder_add_prelude(builder.ptr(), ptr::null(), 3, error)
        });
        assert_eq!(message, "source is null but its length is 3");
        assert!(builder.build().dialect().preludes().is_empty());
    }

    #[test]
    fn given_the_core_prelude_when_declaring_a_threading_macro_then_it_expands() {
        let builder = Builder::new();
        succeeds(|error| unsafe { klisp_dialect_builder_add_core_prelude(builder.ptr(), error) });
        let built = builder.build();
        assert_eq!(
            built.dialect().preludes(),
            &[klisp::CORE_PRELUDE.to_string()]
        );
        assert_eq!(
            built.declare("(fn [^int x] (-> x (+ 1) (* 2)))"),
            Ok("(int) -> int".to_string())
        );
    }

    #[test]
    fn given_the_standard_prelude_when_listing_its_macros_then_every_enabled_slice_is_present() {
        let builder = Builder::new();
        succeeds(|error| unsafe {
            klisp_dialect_builder_add_standard_prelude(builder.ptr(), error)
        });
        let built = builder.build();
        let expected = Dialect::new().with_standard_prelude();
        assert_eq!(built.dialect().preludes(), expected.preludes());
        let names = built.dialect().prelude_macro_names().unwrap();
        assert!(names.contains("pred") && names.contains("->"));
        assert_eq!(names.contains("defn"), cfg!(feature = "modules"));
    }

    #[cfg(feature = "modules")]
    #[test]
    fn given_the_module_prelude_when_declaring_a_module_with_defn_then_it_is_exported() {
        let builder = Builder::new();
        succeeds(|error| unsafe { klisp_dialect_builder_add_module_prelude(builder.ptr(), error) });
        let built = builder.build();
        let module = klisp::declare_module(built.dialect(), "m", "(defn add1 [^int x] (+ x 1))")
            .map_err(|diagnostic| diagnostic.message)
            .unwrap();
        assert!(module.get("add1").is_some());
    }

    #[test]
    fn given_expansion_limits_when_a_macro_expands_past_them_then_the_declaration_is_refused() {
        let builder = Builder::new();
        assert_eq!(
            add_prelude(&builder, b"(defsyntax twice ([?x] (+ ?x ?x)))"),
            KLISP_STATUS_OK
        );
        succeeds(|error| unsafe {
            klisp_dialect_builder_set_expansion_limits(builder.ptr(), 1, 3, 7, error)
        });
        let built = builder.build();
        assert_eq!(expansion_limits(&built), (1, 3, 7));
        let refusal = built
            .declare("(fn [^int x] (twice (twice x)))")
            .unwrap_err();
        assert!(refusal.contains("`twice`"), "{refusal}");
    }

    #[test]
    fn given_forbidden_user_macros_when_declaring_defsyntax_then_it_is_refused_but_preludes_expand()
    {
        let builder = Builder::new();
        succeeds(|error| unsafe { klisp_dialect_builder_add_core_prelude(builder.ptr(), error) });
        succeeds(|error| unsafe {
            klisp_dialect_builder_set_forbid_user_macros(builder.ptr(), true, error)
        });
        let built = builder.build();
        assert!(user_macros_forbidden(&built));
        assert_eq!(
            built.declare("(defsyntax my ([?x] ?x)) (fn [^int x] (my x))"),
            Err("defsyntax is not allowed in declarations".to_string())
        );
        assert!(built.declare("(fn [^int x] (-> x (+ 1)))").is_ok());
        succeeds(|error| unsafe {
            klisp_dialect_builder_set_forbid_user_macros(builder.ptr(), false, error)
        });
        assert!(!user_macros_forbidden(&builder.build()));
    }

    #[test]
    fn given_a_null_dialect_when_reading_macro_settings_then_the_calls_are_refused() {
        let (mut depth, mut nodes, mut nesting) = (9, 9, 9);
        let message = refused(|error| unsafe {
            klisp_dialect_get_expansion_limits(
                ptr::null(),
                &mut depth,
                &mut nodes,
                &mut nesting,
                error,
            )
        });
        assert_eq!(message, "dialect is null");
        assert_eq!((depth, nodes, nesting), (0, 0, 0));
        let mut forbidden = true;
        let message = refused(|error| unsafe {
            klisp_dialect_get_user_macros_forbidden(ptr::null(), &mut forbidden, error)
        });
        assert_eq!(message, "dialect is null");
        assert!(!forbidden);
    }
}

#[cfg(feature = "fs-loader")]
mod fs_loader {
    use std::path::PathBuf;

    use super::*;

    fn set_root(builder: &Builder, root: &[u8]) -> Result<(), String> {
        let mut error = ptr::null_mut();
        let status = unsafe {
            klisp_dialect_builder_set_fs_loader(
                builder.ptr(),
                root.as_ptr().cast(),
                root.len(),
                &mut error,
            )
        };
        if status == KLISP_STATUS_OK {
            return Ok(());
        }
        let message = unsafe { &*error }.message_text().to_string();
        unsafe { klisp_error_free(error) };
        Err(message)
    }

    #[test]
    fn given_an_fs_loader_root_when_declaring_an_include_then_the_file_under_the_root_is_read() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tmp")
            .join(format!("capi_fs_loader_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("types.klisp"), "(deftype Num int)\n").unwrap();
        let builder = Builder::new();
        set_root(&builder, root.to_str().unwrap().as_bytes()).unwrap();
        let built = builder.build();
        let declared = built.declare(r#"(include "types.klisp") (fn ^Num [^Num x] x)"#);
        let escaped = built.declare(r#"(include "../types.klisp") (fn [] 1)"#);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(declared, Ok("(int) -> int".to_string()));
        let escaped = escaped.unwrap_err();
        assert!(
            escaped.starts_with("failed to include `../types.klisp`")
                && escaped.contains("escapes"),
            "{escaped}"
        );
    }

    #[test]
    fn given_an_empty_or_invalid_root_when_setting_the_fs_loader_then_the_call_is_refused() {
        let builder = Builder::new();
        assert_eq!(set_root(&builder, b""), Err("root is empty".to_string()));
        assert_eq!(
            set_root(&builder, b"\xff"),
            Err("root is not valid UTF-8".to_string())
        );
        let refusal = builder
            .build()
            .declare(r#"(include "x") (fn [] 1)"#)
            .unwrap_err();
        assert!(refusal.contains("no include loader"), "{refusal}");
    }
}
