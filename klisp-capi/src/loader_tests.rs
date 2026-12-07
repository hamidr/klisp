use std::ffi::{c_char, c_void};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use super::*;
use crate::call::klisp_compiled_fn_call;
use crate::compiled_fn::tests::{Compiled, Failure};
use crate::declare::tests::declared_with;
use crate::dialect::tests::{Builder, Built, refused, succeeds};
use crate::dialect::{
    klisp_dialect_build, klisp_dialect_builder_free, klisp_dialect_builder_new, klisp_dialect_clone,
};
use crate::dialect_set::klisp_dialect_builder_set_source_limits;
use crate::guard::{guard_depth, status_guard};
use crate::limits::{klisp_limits_free, klisp_limits_new};
use crate::status::{
    KLISP_STATUS_DIAGNOSTIC, KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK, KLISP_STATUS_PANIC,
};
use crate::string::{klisp_string_free, klisp_string_get_text};
use crate::value::klisp_value_free;
use crate::value_edn::klisp_value_to_edn;
use crate::value_get::klisp_value_get_int;
use crate::value_new::{klisp_value_new_int, klisp_value_new_text};

type Load = unsafe extern "C" fn(*mut c_void, *const c_char, usize, *mut klisp_loader_result);

const TYPES: &str = "(deftype Num int)";
const BROKEN_TYPES: &str = "(deftype Num int)\n(deftype Bad (nope int))";
const USES_TYPES: &str = r#"(include "types.klisp") (fn ^Num [^Num x] x)"#;

#[derive(Default)]
struct Host {
    calls: AtomicUsize,
    names: Mutex<Vec<(String, bool)>>,
    statuses: Mutex<Vec<klisp_status>>,
    reentered: Mutex<Vec<String>>,
    depths: Mutex<Vec<u32>>,
    frees: Arc<AtomicUsize>,
}

impl Host {
    fn record(&self, name: *const c_char, name_len: usize) -> String {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let nul_terminated = unsafe { *name.add(name_len) } == 0;
        let bytes = unsafe { slice::from_raw_parts(name.cast::<u8>(), name_len) };
        let name = String::from_utf8_lossy(bytes).into_owned();
        self.names
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((name.clone(), nul_terminated));
        name
    }

    fn push_status(&self, status: klisp_status) {
        self.statuses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(status);
    }
}

unsafe fn host<'a>(user_data: *mut c_void) -> &'a Host {
    unsafe { &*user_data.cast::<Host>() }
}

unsafe fn set_text(result: *mut klisp_loader_result, text: &[u8]) -> klisp_status {
    unsafe {
        klisp_loader_result_set_text(result, text.as_ptr().cast(), text.len(), ptr::null_mut())
    }
}

unsafe fn set_error(result: *mut klisp_loader_result, message: &str) -> klisp_status {
    unsafe {
        klisp_loader_result_set_error(
            result,
            message.as_ptr().cast(),
            message.len(),
            ptr::null_mut(),
        )
    }
}

unsafe extern "C" fn serve_types(
    user_data: *mut c_void,
    name: *const c_char,
    name_len: usize,
    result: *mut klisp_loader_result,
) {
    let host = unsafe { host(user_data) };
    let name = host.record(name, name_len);
    let status = match name.as_str() {
        "types.klisp" => unsafe { set_text(result, TYPES.as_bytes()) },
        "broken.klisp" => unsafe { set_text(result, BROKEN_TYPES.as_bytes()) },
        _ => unsafe { set_error(result, &format!("no file named {name}")) },
    };
    host.push_status(status);
}

unsafe extern "C" fn set_nothing(
    user_data: *mut c_void,
    name: *const c_char,
    name_len: usize,
    _result: *mut klisp_loader_result,
) {
    unsafe { host(user_data) }.record(name, name_len);
}

unsafe extern "C" fn set_invalid_text(
    user_data: *mut c_void,
    name: *const c_char,
    name_len: usize,
    result: *mut klisp_loader_result,
) {
    let host = unsafe { host(user_data) };
    host.record(name, name_len);
    host.push_status(unsafe { set_text(result, b"(deftype Num \xff)") });
}

unsafe extern "C" fn error_then_text(
    user_data: *mut c_void,
    name: *const c_char,
    name_len: usize,
    result: *mut klisp_loader_result,
) {
    let host = unsafe { host(user_data) };
    host.record(name, name_len);
    host.push_status(unsafe { set_error(result, "first answer") });
    host.push_status(unsafe { set_text(result, TYPES.as_bytes()) });
}

unsafe extern "C" fn reenter_then_serve(
    user_data: *mut c_void,
    name: *const c_char,
    name_len: usize,
    result: *mut klisp_loader_result,
) {
    let host = unsafe { host(user_data) };
    let before = guard_depth();
    let entries = [reenter_values(), reenter_dialect()];
    host.depths.lock().unwrap().extend([before, guard_depth()]);
    host.reentered
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .extend(entries);
    unsafe { serve_types(user_data, name, name_len, result) };
}

fn reenter_values() -> String {
    let mut value = ptr::null_mut();
    let mut edn = ptr::null_mut();
    let (mut text, mut len) = (ptr::null(), 0);
    unsafe {
        klisp_value_new_int(41, &mut value, ptr::null_mut());
        klisp_value_to_edn(value, &mut edn, ptr::null_mut());
        klisp_string_get_text(edn, &mut text, &mut len);
        let owned =
            String::from_utf8_lossy(slice::from_raw_parts(text.cast::<u8>(), len)).into_owned();
        klisp_string_free(edn);
        klisp_value_free(value);
        owned
    }
}

fn reenter_dialect() -> String {
    let mut builder = ptr::null_mut();
    let mut dialect = ptr::null_mut();
    unsafe {
        klisp_dialect_builder_new(&mut builder, ptr::null_mut());
        klisp_dialect_builder_set_source_limits(builder, 64, 8, ptr::null_mut());
        klisp_dialect_build(builder, &mut dialect, ptr::null_mut());
        klisp_dialect_builder_free(builder);
    }
    let inner = Built(dialect);
    match declared_with(&inner, "double", b"(fn [^int x] (* x 2))") {
        Ok(compiled) => format!(
            "{} = {}",
            compiled.signature_text(),
            call_with_21(&compiled)
        ),
        Err(failure) => failure.message,
    }
}

fn call_with_21(compiled: &Compiled) -> i64 {
    let (mut arg, mut limits, mut out) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    let mut result = 0;
    unsafe {
        klisp_value_new_int(21, &mut arg, ptr::null_mut());
        klisp_limits_new(&mut limits, ptr::null_mut());
        let args = [arg.cast_const()];
        let status = klisp_compiled_fn_call(
            compiled.0,
            args.as_ptr(),
            1,
            limits,
            &mut out,
            ptr::null_mut(),
            ptr::null_mut(),
        );
        if status == KLISP_STATUS_OK {
            klisp_value_get_int(out, &mut result, ptr::null_mut());
        }
        klisp_value_free(out);
        klisp_limits_free(limits);
        klisp_value_free(arg);
    }
    result
}

fn declared(dialect: &klisp::Dialect, source: &str) -> Result<String, String> {
    klisp::declare_with(dialect, "f", source)
        .map(|compiled| compiled.signature().to_string())
        .map_err(|diagnostic| diagnostic.message)
}

unsafe extern "C" fn count_free(user_data: *mut c_void) {
    let host = unsafe { Box::from_raw(user_data.cast::<Host>()) };
    host.frees.fetch_add(1, Ordering::SeqCst);
}

struct Installed {
    host: *const Host,
    frees: Arc<AtomicUsize>,
}

impl Installed {
    fn host(&self) -> &Host {
        unsafe { &*self.host }
    }

    fn frees(&self) -> usize {
        self.frees.load(Ordering::SeqCst)
    }
}

fn install(builder: &Builder, load: Load) -> Installed {
    let frees = Arc::new(AtomicUsize::new(0));
    let host = Box::into_raw(Box::new(Host {
        frees: Arc::clone(&frees),
        ..Host::default()
    }));
    succeeds(|error| unsafe {
        klisp_dialect_builder_set_loader(
            builder.ptr(),
            Some(load),
            host.cast(),
            Some(count_free),
            error,
        )
    });
    Installed { host, frees }
}

fn built_with(load: Load) -> (Built, Installed) {
    let builder = Builder::new();
    let installed = install(&builder, load);
    (builder.build(), installed)
}

#[test]
fn given_a_c_loader_when_declaring_an_include_then_it_receives_the_name_and_its_text_is_used() {
    let (built, installed) = built_with(serve_types);
    assert_eq!(built.declare(USES_TYPES), Ok("(int) -> int".to_string()));
    let host = installed.host();
    assert_eq!(host.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        *host.names.lock().unwrap(),
        vec![("types.klisp".to_string(), true)]
    );
    assert_eq!(*host.statuses.lock().unwrap(), vec![KLISP_STATUS_OK]);
}

#[test]
fn given_a_loader_refusal_when_declaring_then_a_diagnostic_names_the_include_and_the_reason() {
    let (built, _installed) = built_with(serve_types);
    let diagnostic =
        klisp::declare_with(built.dialect(), "f", r#"(include "gone.klisp") (fn [] 1)"#)
            .err()
            .unwrap();
    assert_eq!(
        diagnostic.message,
        "failed to include `gone.klisp`: no file named gone.klisp"
    );
    assert_eq!(
        crate::error::klisp_error::from(diagnostic).status(),
        KLISP_STATUS_DIAGNOSTIC
    );
}

#[test]
fn given_a_loader_that_sets_nothing_when_declaring_then_the_include_is_refused() {
    let (built, _installed) = built_with(set_nothing);
    assert_eq!(
        built.declare(USES_TYPES),
        Err(
            "failed to include `types.klisp`: the loader set neither text nor an error".to_string()
        )
    );
}

#[test]
fn given_a_loader_that_sets_invalid_utf8_when_declaring_then_set_text_is_refused_and_so_is_the_include()
 {
    let (built, installed) = built_with(set_invalid_text);
    assert_eq!(
        built.declare(USES_TYPES),
        Err("failed to include `types.klisp`: text is not valid UTF-8".to_string())
    );
    assert_eq!(
        *installed.host().statuses.lock().unwrap(),
        vec![KLISP_STATUS_INVALID_ARGUMENT]
    );
}

#[test]
fn given_a_loader_that_answers_twice_when_declaring_then_the_last_answer_wins() {
    let (built, installed) = built_with(error_then_text);
    assert_eq!(built.declare(USES_TYPES), Ok("(int) -> int".to_string()));
    assert_eq!(
        *installed.host().statuses.lock().unwrap(),
        vec![KLISP_STATUS_OK, KLISP_STATUS_OK]
    );
}

#[test]
fn given_a_null_result_when_setting_text_or_error_then_the_calls_are_refused() {
    let text = b"x";
    assert_eq!(
        refused(|error| unsafe {
            klisp_loader_result_set_text(ptr::null_mut(), text.as_ptr().cast(), 1, error)
        }),
        "result is null"
    );
    assert_eq!(
        refused(|error| unsafe {
            klisp_loader_result_set_error(ptr::null_mut(), text.as_ptr().cast(), 1, error)
        }),
        "result is null"
    );
}

#[test]
fn given_a_null_load_function_when_setting_the_loader_then_it_is_refused_and_user_data_is_not_taken()
 {
    let builder = Builder::new();
    let frees = Arc::new(AtomicUsize::new(0));
    let host = Box::into_raw(Box::new(Host {
        frees: Arc::clone(&frees),
        ..Host::default()
    }));
    let message = refused(|error| unsafe {
        klisp_dialect_builder_set_loader(builder.ptr(), None, host.cast(), Some(count_free), error)
    });
    assert_eq!(message, "load is null");
    let message = refused(|error| unsafe {
        klisp_dialect_builder_set_loader(
            ptr::null_mut(),
            Some(serve_types),
            host.cast(),
            Some(count_free),
            error,
        )
    });
    assert_eq!(message, "builder is null");
    drop(builder);
    assert_eq!(frees.load(Ordering::SeqCst), 0);
    unsafe { count_free(host.cast()) };
    assert_eq!(frees.load(Ordering::SeqCst), 1);
}

#[test]
fn given_a_loader_without_a_destructor_when_declaring_then_it_serves_includes() {
    static HOST: std::sync::LazyLock<Host> = std::sync::LazyLock::new(Host::default);
    let builder = Builder::new();
    let host_ptr: *const Host = &*HOST;
    succeeds(|error| unsafe {
        klisp_dialect_builder_set_loader(
            builder.ptr(),
            Some(serve_types),
            host_ptr.cast_mut().cast(),
            None,
            error,
        )
    });
    let built = builder.build();
    drop(builder);
    assert_eq!(built.declare(USES_TYPES), Ok("(int) -> int".to_string()));
    drop(built);
    assert_eq!(HOST.frees.load(Ordering::SeqCst), 0);
}

#[test]
fn given_a_builder_and_several_dialects_holding_a_loader_when_all_drop_then_user_data_is_freed_once()
 {
    let builder = Builder::new();
    let installed = install(&builder, serve_types);
    let first = builder.build();
    let second = builder.build();
    let clone = Built(unsafe { klisp_dialect_clone(first.0) });
    drop(builder);
    assert_eq!(installed.frees(), 0);
    drop(first);
    assert_eq!(clone.declare(USES_TYPES), Ok("(int) -> int".to_string()));
    drop(clone);
    assert_eq!(installed.frees(), 0);
    assert_eq!(second.declare(USES_TYPES), Ok("(int) -> int".to_string()));
    drop(second);
    assert_eq!(installed.frees(), 1);
}

#[test]
fn given_a_built_dialect_when_the_builder_replaces_its_loader_then_each_user_data_is_freed_once_by_its_last_holder()
 {
    let builder = Builder::new();
    let replaced = install(&builder, serve_types);
    let unused = install(&builder, serve_types);
    assert_eq!(replaced.frees(), 1, "no dialect held the first loader");
    let built = builder.build();
    let current = install(&builder, serve_types);
    assert_eq!(unused.frees(), 0, "the built dialect still holds it");
    drop(built);
    assert_eq!(unused.frees(), 1);
    drop(builder);
    assert_eq!(current.frees(), 1);
}

#[test]
fn given_one_dialect_when_many_threads_declare_includes_concurrently_then_the_loader_serves_each() {
    let (built, installed) = built_with(serve_types);
    let dialect = built.dialect();
    let (threads, rounds) = (8, 25);
    thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    (0..rounds)
                        .map(|_| declared(dialect, USES_TYPES))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for worker in workers {
            let results = worker.join().unwrap();
            assert!(results.iter().all(|r| r.as_deref() == Ok("(int) -> int")));
        }
    });
    assert_eq!(
        installed.host().calls.load(Ordering::SeqCst),
        threads * rounds
    );
    drop(built);
    assert_eq!(installed.frees(), 1);
}

#[test]
fn given_a_loader_that_declares_and_calls_through_the_c_api_when_declaring_then_inner_and_outer_work_succeed_inside_one_guard()
 {
    let (built, installed) = built_with(reenter_then_serve);
    assert_eq!(guard_depth(), 0);
    assert_eq!(built.declare(USES_TYPES), Ok("(int) -> int".to_string()));
    assert_eq!(guard_depth(), 0);
    let host = installed.host();
    assert_eq!(
        *host.reentered.lock().unwrap(),
        vec!["41".to_string(), "(int) -> int = 42".to_string()]
    );
    assert_eq!(*host.depths.lock().unwrap(), vec![1, 1]);
}

unsafe extern "C" fn nest_guarded_calls(
    user_data: *mut c_void,
    name: *const c_char,
    name_len: usize,
    result: *mut klisp_loader_result,
) {
    let host = unsafe { host(user_data) };
    let mut value = ptr::null_mut();
    host.push_status(unsafe {
        klisp_value_new_text(c"hi".as_ptr(), 2, &mut value, ptr::null_mut())
    });
    unsafe { klisp_value_free(value) };
    let mut error = ptr::null_mut();
    host.push_status(unsafe {
        status_guard(&mut error, || -> Result<(), klisp_error> {
            panic!("forced inner panic")
        })
    });
    let message = unsafe { &*error }.message_text().to_string();
    unsafe { crate::error::klisp_error_free(error) };
    host.reentered.lock().unwrap().push(message);
    unsafe { serve_types(user_data, name, name_len, result) };
}

#[test]
fn given_a_c_loader_driven_through_declare_with_when_it_includes_then_the_c_entry_point_compiles_it()
 {
    let (built, installed) = built_with(serve_types);
    let compiled = declared_with(&built, "uses_types", USES_TYPES.as_bytes()).unwrap();
    assert_eq!(compiled.name(), "uses_types");
    assert_eq!(compiled.signature_text(), "(int) -> int");
    assert_eq!(installed.host().calls.load(Ordering::SeqCst), 1);
}

#[test]
fn given_an_include_with_a_type_error_when_declared_then_the_diagnostic_is_attributed_to_the_include()
 {
    let (built, _installed) = built_with(serve_types);
    let source = r#"(include "broken.klisp") (fn [] 1)"#;
    let failure = declared_with(&built, "f", source.as_bytes()).err().unwrap();
    let rust = klisp::declare_with(built.dialect(), "f", source)
        .err()
        .unwrap();
    assert_eq!(failure, Failure::of(rust));
    assert_eq!(failure.status, KLISP_STATUS_DIAGNOSTIC);
    assert_eq!(failure.source.as_deref(), Some("broken.klisp"));
    assert_eq!(failure.position.map(|(line, _)| line), Some(2));
}

#[test]
fn given_a_loader_whose_nested_guarded_call_panics_when_declaring_then_only_the_inner_call_reports_it()
 {
    let (built, installed) = built_with(nest_guarded_calls);
    assert_eq!(built.declare(USES_TYPES), Ok("(int) -> int".to_string()));
    let host = installed.host();
    assert_eq!(
        *host.statuses.lock().unwrap(),
        vec![KLISP_STATUS_OK, KLISP_STATUS_PANIC, KLISP_STATUS_OK]
    );
    assert_eq!(*host.reentered.lock().unwrap(), vec!["forced inner panic"]);
    assert_eq!(built.declare(USES_TYPES), Ok("(int) -> int".to_string()));
}

#[cfg(feature = "modules")]
#[test]
fn given_a_c_loader_when_a_module_includes_types_then_its_functions_use_them() {
    let (built, installed) = built_with(serve_types);
    let source = r#"(include "types.klisp") (def twice (fn ^Num [^Num x] (* x 2)))"#;
    let owned = crate::module::tests::module(&built, b"m", source.as_bytes()).unwrap();
    assert_eq!(owned.count(), 1);
    assert_eq!(owned.function(0).unwrap().signature_text(), "(int) -> int");
    assert_eq!(installed.host().calls.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "fs-loader")]
#[test]
fn given_a_c_loader_when_the_fs_loader_replaces_it_then_its_user_data_is_freed_once_and_files_are_read()
 {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tmp")
        .join(format!("capi_fs_replaces_c_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("types.klisp"), "(deftype Num float)\n").unwrap();
    let builder = Builder::new();
    let installed = install(&builder, serve_types);
    let root_text = root.to_str().unwrap();
    succeeds(|error| unsafe {
        crate::dialect_set::klisp_dialect_builder_set_fs_loader(
            builder.ptr(),
            root_text.as_ptr().cast(),
            root_text.len(),
            error,
        )
    });
    assert_eq!(installed.frees(), 1);
    let built = builder.build();
    let declared = built.declare(USES_TYPES);
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(declared, Ok("(float) -> float".to_string()));
    drop(built);
    drop(builder);
    assert_eq!(installed.frees(), 1);
}
