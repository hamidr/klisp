use std::ptr;

use klisp::{ArtifactError, Limits, SourceLimits, Value};

use super::*;
use crate::call::klisp_compiled_fn_call;
use crate::compiled_fn::tests::{Compiled, Failure, declared, produced, text};
use crate::status::{KLISP_STATUS_ARTIFACT_ERROR, KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK};
use crate::string::{klisp_string_free, klisp_string_get_text};
use crate::value::{klisp_value, klisp_value_free};

const SOURCES: [(&str, &str); 4] = [
    ("add", "(fn ^int [^int a ^int b] (+ a b))"),
    ("greet", r#"(fn ^text [^text name] (str "hi " name))"#),
    (
        "count_down",
        "(fn ^int [^int n] (if (<= n 0) 0 (+ 1 (count_down (- n 1)))))",
    ),
    (
        "mailto",
        r#"(fn ^(option text) [^(open {:email text}) ev]
             (if (= (:email ev) "") nil (some (str "mailto:" (:email ev)))))"#,
    ),
];

fn args_for(name: &str) -> Vec<Value> {
    match name {
        "add" => vec![Value::Int(2), Value::Int(40)],
        "greet" => vec![Value::text("Ada")],
        "count_down" => vec![Value::Int(25)],
        _ => vec![Value::record(
            [("email".into(), Value::text("a@b.c"))].into(),
        )],
    }
}

fn taken(string: *mut klisp_string) -> String {
    let (mut view, mut len) = (ptr::null(), 0);
    unsafe {
        assert_eq!(
            klisp_string_get_text(string, &mut view, &mut len),
            KLISP_STATUS_OK
        );
        let owned = text(view, len);
        klisp_string_free(string);
        owned
    }
}

fn artifact_of(compiled: &Compiled) -> String {
    let string = produced(|out, error| unsafe {
        klisp_compiled_fn_to_artifact_text(compiled.0, out, error)
    })
    .expect("artifact text");
    taken(string)
}

fn restored(artifact: &[u8]) -> Result<Compiled, Failure> {
    Compiled::from(|out, error| unsafe {
        klisp_compiled_fn_from_artifact_text(artifact.as_ptr().cast(), artifact.len(), out, error)
    })
}

fn restored_with(
    artifact: &[u8],
    max_bytes: usize,
    max_nesting: usize,
) -> Result<Compiled, Failure> {
    Compiled::from(|out, error| unsafe {
        klisp_compiled_fn_from_artifact_text_with(
            artifact.as_ptr().cast(),
            artifact.len(),
            max_bytes,
            max_nesting,
            out,
            error,
        )
    })
}

fn expanded_of(artifact: &[u8]) -> Result<String, Failure> {
    produced(|out, error| unsafe {
        klisp_artifact_expanded_text(artifact.as_ptr().cast(), artifact.len(), out, error)
    })
    .map(taken)
}

fn expanded_with(artifact: &[u8], max_bytes: usize, max_nesting: usize) -> Result<String, Failure> {
    produced(|out, error| unsafe {
        klisp_artifact_expanded_text_with(
            artifact.as_ptr().cast(),
            artifact.len(),
            max_bytes,
            max_nesting,
            out,
            error,
        )
    })
    .map(taken)
}

fn called(compiled: &Compiled, args: &[Value]) -> Value {
    let handles: Vec<*mut klisp_value> = args.iter().cloned().map(klisp_value::into_raw).collect();
    let mut out = ptr::null_mut();
    let status = unsafe {
        klisp_compiled_fn_call(
            compiled.0,
            handles.as_ptr().cast(),
            handles.len(),
            ptr::null(),
            &mut out,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    for handle in handles {
        unsafe { klisp_value_free(handle) };
    }
    assert_eq!(status, KLISP_STATUS_OK);
    let value = unsafe { (*out).value().clone() };
    unsafe { klisp_value_free(out) };
    value
}

fn artifact_failure(error: ArtifactError) -> Failure {
    Failure {
        status: KLISP_STATUS_ARTIFACT_ERROR,
        message: error.to_string(),
        position: None,
        source: None,
    }
}

fn invalid<T>(failure: Result<T, Failure>) -> String {
    let failure = failure.err().expect("the call is refused");
    assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
    failure.message
}

fn with_version(artifact: &str, version: &str) -> String {
    let rest = artifact
        .strip_prefix("{:version ")
        .expect("an artifact starts with its version");
    let after = &rest[rest.find(' ').expect("fields follow the version")..];
    format!("{{:version {version}{after}")
}

fn add_artifact() -> String {
    artifact_of(&declared(SOURCES[0].0, SOURCES[0].1.as_bytes()).unwrap())
}

#[test]
fn given_declared_functions_when_written_as_artifacts_then_the_text_equals_rusts() {
    for (name, source) in SOURCES {
        let compiled = declared(name, source.as_bytes()).unwrap();
        let rust = klisp::declare(name, source).unwrap();
        assert_eq!(artifact_of(&compiled), rust.to_artifact_text(), "{name}");
    }
}

#[test]
fn given_an_artifact_when_restored_and_called_then_the_result_equals_the_original_and_rusts() {
    for (name, source) in SOURCES {
        let original = declared(name, source.as_bytes()).unwrap();
        let artifact = artifact_of(&original);
        let restored = restored(artifact.as_bytes()).expect("the artifact restores");
        let args = args_for(name);
        let rust = klisp::CompiledFn::from_artifact_text(&artifact).unwrap();
        let expected = rust
            .call(&args, &Limits::unbounded(klisp::DEFAULT_FUEL))
            .result
            .unwrap();
        assert_eq!(called(&restored, &args), called(&original, &args), "{name}");
        assert_eq!(called(&restored, &args), expected, "{name}");
        assert_eq!(restored.name(), name);
        assert_eq!(restored.signature_text(), original.signature_text());
        assert_eq!(restored.expanded(), original.expanded());
        assert_eq!(artifact_of(&restored), artifact, "{name}");
    }
}

#[test]
fn given_an_artifact_when_extracting_its_expanded_text_then_it_equals_rusts_and_the_functions() {
    for (name, source) in SOURCES {
        let compiled = declared(name, source.as_bytes()).unwrap();
        let artifact = artifact_of(&compiled);
        let expanded = expanded_of(artifact.as_bytes()).expect("expanded text");
        assert_eq!(expanded, klisp::artifact_expanded_text(&artifact).unwrap());
        assert_eq!(expanded, compiled.expanded(), "{name}");
    }
}

#[test]
fn given_corrupted_artifacts_when_restored_then_each_is_an_artifact_error_equal_to_rusts() {
    let artifact = add_artifact();
    let corrupted = [
        artifact[..artifact.len() / 2].to_string(),
        "[1 2 3]".to_string(),
        "{:version 3}".to_string(),
        artifact.replacen(":expanded", ":unexpanded", 1),
        String::new(),
        "{:a 1} {:b 2}".to_string(),
    ];
    for text in corrupted {
        let expected = klisp::CompiledFn::from_artifact_text(&text).expect_err("rust refuses it");
        let failure = restored(text.as_bytes()).err().expect("refused");
        assert_eq!(failure, artifact_failure(expected), "{text}");
    }
}

#[test]
fn given_an_artifact_of_another_version_when_restored_then_it_is_an_unsupported_version_error() {
    let other = with_version(&add_artifact(), "999");
    let failure = restored(other.as_bytes()).err().expect("refused");
    assert_eq!(
        failure,
        artifact_failure(ArtifactError::UnsupportedVersion(999))
    );
    assert_eq!(failure.message, "unsupported artifact format version 999");
}

#[test]
fn given_an_artifact_of_another_version_when_extracting_its_expanded_text_then_it_still_reads() {
    let other = with_version(&add_artifact(), "999");
    assert_eq!(
        expanded_of(other.as_bytes()).unwrap(),
        klisp::artifact_expanded_text(&other).unwrap()
    );
    assert_eq!(
        expanded_of(other.as_bytes()).unwrap(),
        klisp::declare("add", SOURCES[0].1).unwrap().expanded()
    );
}

#[test]
fn given_corrupted_text_when_extracting_its_expanded_text_then_it_is_an_artifact_error_equal_to_rusts()
 {
    for text in ["[1 2]", "{:version 3}", "{:expanded \"x\"}", "{"] {
        let expected = klisp::artifact_expanded_text(text).unwrap_err();
        assert_eq!(
            expanded_of(text.as_bytes()).unwrap_err(),
            artifact_failure(expected),
            "{text}"
        );
    }
}

#[test]
fn given_limits_below_an_artifact_when_restored_with_them_then_too_large_and_too_deep_are_refused()
{
    let artifact = add_artifact();
    let cases = [(artifact.len() - 1, 100), (artifact.len(), 1)];
    for (max_bytes, max_nesting) in cases {
        let limits = SourceLimits {
            max_bytes,
            max_nesting,
            ..SourceLimits::default()
        };
        let expected = klisp::CompiledFn::from_artifact_text_with(&artifact, limits)
            .expect_err("rust refuses it");
        assert!(matches!(
            expected,
            ArtifactError::TooLarge | ArtifactError::TooDeep
        ));
        let failure = restored_with(artifact.as_bytes(), max_bytes, max_nesting)
            .err()
            .expect("refused");
        assert_eq!(failure, artifact_failure(expected.clone()));
        let expanded_expected = klisp::artifact_expanded_text_with(&artifact, limits).unwrap_err();
        assert_eq!(expanded_expected, expected);
        assert_eq!(
            expanded_with(artifact.as_bytes(), max_bytes, max_nesting).unwrap_err(),
            artifact_failure(expanded_expected)
        );
    }
}

#[test]
fn given_limits_that_fit_an_artifact_when_restored_with_them_then_it_restores() {
    let artifact = add_artifact();
    let restored = restored_with(artifact.as_bytes(), artifact.len(), 100).expect("fits");
    assert_eq!(called(&restored, &args_for("add")), Value::Int(42));
    assert_eq!(
        expanded_with(artifact.as_bytes(), artifact.len(), 100).unwrap(),
        klisp::artifact_expanded_text(&artifact).unwrap()
    );
}

#[test]
fn given_null_or_non_utf8_text_when_restoring_or_extracting_then_the_call_is_refused() {
    let message = invalid(Compiled::from(|out, error| unsafe {
        klisp_compiled_fn_from_artifact_text(ptr::null(), 3, out, error)
    }));
    assert_eq!(message, "text is null but its length is 3");
    assert_eq!(invalid(restored(b"\xff")), "text is not valid UTF-8");
    assert_eq!(
        invalid(restored_with(b"\xff", 10, 10)),
        "text is not valid UTF-8"
    );
    let message = invalid(produced(|out, error| unsafe {
        klisp_artifact_expanded_text(ptr::null(), 2, out, error)
    }));
    assert_eq!(message, "text is null but its length is 2");
    assert_eq!(invalid(expanded_of(b"\xc3")), "text is not valid UTF-8");
    assert_eq!(
        invalid(expanded_with(b"\xc3", 10, 10)),
        "text is not valid UTF-8"
    );
}

#[test]
fn given_null_handles_or_outputs_when_writing_or_restoring_artifacts_then_the_call_is_refused() {
    let message = invalid(produced(|out, error| unsafe {
        klisp_compiled_fn_to_artifact_text(ptr::null(), out, error)
    }));
    assert_eq!(message, "function is null");
    let compiled = declared("add", SOURCES[0].1.as_bytes()).unwrap();
    let artifact = artifact_of(&compiled);
    let mut error = ptr::null_mut();
    unsafe {
        assert_eq!(
            klisp_compiled_fn_to_artifact_text(compiled.0, ptr::null_mut(), &mut error),
            KLISP_STATUS_INVALID_ARGUMENT
        );
        crate::error::klisp_error_free(error);
        assert_eq!(
            klisp_compiled_fn_from_artifact_text(
                artifact.as_ptr().cast(),
                artifact.len(),
                ptr::null_mut(),
                ptr::null_mut(),
            ),
            KLISP_STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            klisp_artifact_expanded_text(
                artifact.as_ptr().cast(),
                artifact.len(),
                ptr::null_mut(),
                ptr::null_mut(),
            ),
            KLISP_STATUS_INVALID_ARGUMENT
        );
    }
}

#[test]
fn given_an_empty_text_with_a_null_pointer_when_restored_then_it_is_an_artifact_error_not_a_refusal()
 {
    let failure = Compiled::from(|out, error| unsafe {
        klisp_compiled_fn_from_artifact_text(ptr::null(), 0, out, error)
    })
    .err()
    .expect("refused");
    let expected = klisp::CompiledFn::from_artifact_text("").err().unwrap();
    assert_eq!(failure, artifact_failure(expected));
}
