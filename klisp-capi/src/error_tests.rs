use std::ffi::CStr;
use std::ptr;
use std::slice;

use klisp::{BoundaryType, CompiledFn, Limits, Value};

use super::*;

fn message(error: &klisp_error) -> String {
    let mut text = ptr::null();
    let mut len = usize::MAX;
    let status = unsafe { klisp_error_get_message(error, &mut text, &mut len) };
    assert_eq!(status, KLISP_STATUS_OK);
    assert!(!text.is_null());
    let bytes = unsafe { slice::from_raw_parts(text.cast::<u8>(), len) };
    String::from_utf8(bytes.to_vec()).expect("message is UTF-8")
}

fn position(error: &klisp_error) -> Option<(u32, u32)> {
    let mut has_position = true;
    let mut line = u32::MAX;
    let mut column = u32::MAX;
    let status =
        unsafe { klisp_error_get_position(error, &mut has_position, &mut line, &mut column) };
    assert_eq!(status, KLISP_STATUS_OK);
    if has_position {
        Some((line, column))
    } else {
        assert_eq!((line, column), (0, 0));
        None
    }
}

fn source(error: &klisp_error) -> Option<String> {
    let mut text = ptr::dangling::<c_char>();
    let mut len = usize::MAX;
    let status = unsafe { klisp_error_get_source(error, &mut text, &mut len) };
    assert_eq!(status, KLISP_STATUS_OK);
    if text.is_null() {
        assert_eq!(len, 0);
        return None;
    }
    let bytes = unsafe { slice::from_raw_parts(text.cast::<u8>(), len) };
    Some(String::from_utf8(bytes.to_vec()).expect("source is UTF-8"))
}

fn kind(error: &klisp_error) -> klisp_error_kind {
    unsafe { klisp_error_get_kind(error) }
}

fn call_variant(error: &klisp_error) -> klisp_call_error {
    unsafe { klisp_error_get_call_error(error) }
}

fn call(source: &str, args: &[Value]) -> CallError {
    let compiled = klisp::declare("f", source).expect("source compiles");
    compiled
        .call(args, &Limits::unbounded(10_000))
        .result
        .expect_err("call fails")
}

#[test]
fn given_each_error_kind_then_it_equals_the_status_a_failing_call_returns_with_it() {
    let pairs = [
        (KLISP_ERROR_KIND_NONE, KLISP_STATUS_OK),
        (
            KLISP_ERROR_KIND_INVALID_ARGUMENT,
            KLISP_STATUS_INVALID_ARGUMENT,
        ),
        (KLISP_ERROR_KIND_PANIC, KLISP_STATUS_PANIC),
        (KLISP_ERROR_KIND_DIAGNOSTIC, KLISP_STATUS_DIAGNOSTIC),
        (KLISP_ERROR_KIND_CALL, KLISP_STATUS_CALL_ERROR),
        (KLISP_ERROR_KIND_ARTIFACT, KLISP_STATUS_ARTIFACT_ERROR),
        (KLISP_ERROR_KIND_JOURNAL, KLISP_STATUS_JOURNAL_ERROR),
        (KLISP_ERROR_KIND_VALUE_TEXT, KLISP_STATUS_VALUE_TEXT_ERROR),
    ];
    assert!(pairs.iter().all(|(kind, status)| kind == status));
    let mut kinds: Vec<_> = pairs.iter().map(|(kind, _)| *kind).collect();
    kinds.sort();
    kinds.dedup();
    assert_eq!(kinds.len(), pairs.len());
}

#[test]
fn given_bad_source_when_declared_then_the_diagnostic_error_reports_message_and_position() {
    let diagnostic = klisp::declare("f", "(fn [x]\n  (+ x \"a\"))").unwrap_err();
    let pos = diagnostic.pos.expect("type error has a position");
    let error = klisp_error::from(diagnostic.clone());
    assert_eq!(kind(&error), KLISP_ERROR_KIND_DIAGNOSTIC);
    assert_eq!(error.status(), KLISP_STATUS_DIAGNOSTIC);
    assert_eq!(message(&error), diagnostic.message);
    assert_eq!(position(&error), Some((pos.line, pos.col)));
    assert_eq!(pos.line, 2);
    assert_eq!(source(&error), None);
    assert_eq!(call_variant(&error), KLISP_CALL_ERROR_NONE);
}

#[test]
fn given_an_attributed_diagnostic_when_converted_then_the_source_is_reported() {
    let diagnostic = Diagnostic {
        message: "unbound symbol `y`".into(),
        pos: Some(Pos { line: 3, col: 7 }),
        source: Some("helpers.klisp".into()),
        kind: klisp::DiagnosticKind::Type,
    };
    let error = klisp_error::from(diagnostic);
    assert_eq!(source(&error).as_deref(), Some("helpers.klisp"));
    assert_eq!(position(&error), Some((3, 7)));
}

#[test]
fn given_an_unplaced_diagnostic_when_converted_then_no_position_is_reported() {
    let diagnostic = Diagnostic {
        message: "empty source".into(),
        pos: None,
        source: None,
        kind: klisp::DiagnosticKind::Syntax,
    };
    let error = klisp_error::from(diagnostic);
    assert_eq!(position(&error), None);
    assert_eq!(message(&error), "empty source");
}

#[test]
fn given_an_empty_source_name_when_converted_then_the_source_is_present_and_empty() {
    let diagnostic = Diagnostic {
        message: "bad".into(),
        pos: None,
        source: Some(String::new()),
        kind: klisp::DiagnosticKind::Type,
    };
    assert_eq!(source(&klisp_error::from(diagnostic)).as_deref(), Some(""));
}

#[test]
fn given_a_call_with_too_few_arguments_then_the_call_error_reports_the_arity_variant() {
    let error = klisp_error::from(call("(fn [^int x] x)", &[]));
    assert_eq!(kind(&error), KLISP_ERROR_KIND_CALL);
    assert_eq!(error.status(), KLISP_STATUS_CALL_ERROR);
    assert_eq!(call_variant(&error), KLISP_CALL_ERROR_ARITY);
    assert_eq!(message(&error), "expected 1 arguments, found 0");
    assert_eq!(position(&error), None);
}

#[test]
fn given_a_program_that_fails_then_the_call_error_keeps_the_failed_value() {
    let failed = call(
        "(fn [x] (if (< x 0) (fail \"negative\") x))",
        &[Value::Int(-1)],
    );
    let error = klisp_error::from(failed);
    assert_eq!(call_variant(&error), KLISP_CALL_ERROR_FAILED);
    assert_eq!(
        error.call_error(),
        Some(&CallError::Failed(Value::text("negative")))
    );
    assert_eq!(message(&error), "failed with \"negative\"");
}

#[test]
fn given_a_body_error_then_its_reason_position_and_source_are_reported() {
    let error = klisp_error::from(CallError::Body {
        reason: "recursion too deep".into(),
        pos: Pos { line: 4, col: 2 },
        source: Some("lib.klisp".into()),
    });
    assert_eq!(call_variant(&error), KLISP_CALL_ERROR_BODY);
    assert_eq!(message(&error), "recursion too deep");
    assert_eq!(position(&error), Some((4, 2)));
    assert_eq!(source(&error).as_deref(), Some("lib.klisp"));
}

#[test]
fn given_a_body_error_at_the_default_position_then_no_position_is_reported() {
    let error = klisp_error::from(CallError::Body {
        reason: "IO function must be run with step".into(),
        pos: Pos::default(),
        source: None,
    });
    assert_eq!(call_variant(&error), KLISP_CALL_ERROR_BODY);
    assert_eq!(position(&error), None);
}

#[test]
fn given_each_call_error_variant_then_it_maps_to_its_c_constant_and_message() {
    let mut cases = vec![
        (
            CallError::Arity {
                expected: 2,
                found: 3,
            },
            KLISP_CALL_ERROR_ARITY,
            "expected 2 arguments, found 3",
        ),
        (
            CallError::ArgType {
                index: 0,
                expected: BoundaryType::Int,
                found: "text",
            },
            KLISP_CALL_ERROR_ARG_TYPE,
            "argument 1 should be int, found text",
        ),
        (CallError::Fuel, KLISP_CALL_ERROR_FUEL, "fuel exhausted"),
        (
            CallError::Cancelled,
            KLISP_CALL_ERROR_CANCELLED,
            "cancelled",
        ),
        (
            CallError::Memory,
            KLISP_CALL_ERROR_MEMORY,
            "memory budget exceeded",
        ),
        (
            CallError::Failed(Value::Int(3)),
            KLISP_CALL_ERROR_FAILED,
            "failed with 3",
        ),
    ];
    cases.extend([
        (
            CallError::Steps,
            KLISP_CALL_ERROR_STEPS,
            "io step limit exceeded",
        ),
        (
            CallError::ResultType {
                index: 2,
                command: "read".into(),
            },
            KLISP_CALL_ERROR_RESULT_TYPE,
            "journal entry 2 for `read` has the wrong result type",
        ),
        (
            CallError::Journal {
                index: 1,
                reason: "command differs".into(),
            },
            KLISP_CALL_ERROR_JOURNAL,
            "journal mismatch at step 1: command differs",
        ),
    ]);
    cases.push((
        CallError::Body {
            reason: "boom".into(),
            pos: Pos { line: 1, col: 1 },
            source: None,
        },
        KLISP_CALL_ERROR_BODY,
        "boom",
    ));
    for (call_error, variant, text) in cases {
        let error = klisp_error::from(call_error);
        assert_eq!(
            (call_variant(&error), message(&error)),
            (variant, text.into())
        );
    }
}

#[test]
fn given_the_call_error_constants_then_they_are_distinct_and_unknown_is_apart() {
    let mut variants = vec![
        KLISP_CALL_ERROR_NONE,
        KLISP_CALL_ERROR_ARITY,
        KLISP_CALL_ERROR_ARG_TYPE,
        KLISP_CALL_ERROR_FUEL,
        KLISP_CALL_ERROR_CANCELLED,
        KLISP_CALL_ERROR_MEMORY,
        KLISP_CALL_ERROR_FAILED,
        KLISP_CALL_ERROR_STEPS,
        KLISP_CALL_ERROR_RESULT_TYPE,
        KLISP_CALL_ERROR_JOURNAL,
        KLISP_CALL_ERROR_BODY,
    ];
    assert_eq!(variants, (0..=10).collect::<Vec<_>>());
    variants.push(KLISP_CALL_ERROR_UNKNOWN);
    variants.dedup();
    assert_eq!(variants.len(), 12);
}

#[test]
fn given_bad_artifact_text_then_the_artifact_error_reports_its_display_message() {
    let artifact = CompiledFn::from_artifact_text("{:version 999}").unwrap_err();
    let error = klisp_error::from(artifact.clone());
    assert_eq!(kind(&error), KLISP_ERROR_KIND_ARTIFACT);
    assert_eq!(error.status(), KLISP_STATUS_ARTIFACT_ERROR);
    assert_eq!(message(&error), artifact.to_string());
    assert_eq!(position(&error), None);
    assert_eq!(call_variant(&error), KLISP_CALL_ERROR_NONE);
}

#[test]
fn given_bad_journal_text_then_the_journal_error_reports_its_display_message() {
    let journal = klisp::Journal::from_text("not a journal").unwrap_err();
    let error = klisp_error::from(journal.clone());
    assert_eq!(kind(&error), KLISP_ERROR_KIND_JOURNAL);
    assert_eq!(error.status(), KLISP_STATUS_JOURNAL_ERROR);
    assert_eq!(message(&error), journal.to_string());
}

#[test]
fn given_bad_value_text_then_the_value_text_error_reports_its_display_message() {
    let text = Value::from_edn_text("(1 2").unwrap_err();
    let error = klisp_error::from(text.clone());
    assert_eq!(kind(&error), KLISP_ERROR_KIND_VALUE_TEXT);
    assert_eq!(error.status(), KLISP_STATUS_VALUE_TEXT_ERROR);
    assert_eq!(message(&error), text.to_string());
}

#[test]
fn given_the_internal_constructors_then_invalid_argument_and_panic_errors_carry_their_text() {
    let invalid = klisp_error::invalid_argument("dialect is null");
    assert_eq!(kind(&invalid), KLISP_ERROR_KIND_INVALID_ARGUMENT);
    assert_eq!(message(&invalid), "dialect is null");
    let panicked = klisp_error::panic("index out of bounds");
    assert_eq!(kind(&panicked), KLISP_ERROR_KIND_PANIC);
    assert_eq!(message(&panicked), "index out of bounds");
    assert_eq!(call_variant(&panicked), KLISP_CALL_ERROR_NONE);
}

#[test]
fn given_a_message_then_a_nul_byte_follows_its_length() {
    let error = klisp_error::invalid_argument("h\u{e9}llo");
    let mut text = ptr::null();
    let mut len = 0;
    unsafe { klisp_error_get_message(&error, &mut text, &mut len) };
    assert_eq!(len, "h\u{e9}llo".len());
    let c_text = unsafe { CStr::from_ptr(text) };
    assert_eq!(c_text.to_bytes(), "h\u{e9}llo".as_bytes());
}

#[test]
fn given_a_message_with_an_inner_nul_then_the_length_covers_all_of_it() {
    let error = klisp_error::invalid_argument("a\0b");
    assert_eq!(message(&error), "a\0b");
}

#[test]
fn given_a_null_error_then_the_scalar_getters_return_none() {
    unsafe {
        assert_eq!(klisp_error_get_kind(ptr::null()), KLISP_ERROR_KIND_NONE);
        assert_eq!(
            klisp_error_get_call_error(ptr::null()),
            KLISP_CALL_ERROR_NONE
        );
    }
}

#[test]
fn given_a_null_error_then_the_text_getters_return_invalid_argument_and_clear_outputs() {
    let mut text = ptr::dangling::<c_char>();
    let mut len = 9;
    let message_status = unsafe { klisp_error_get_message(ptr::null(), &mut text, &mut len) };
    assert_eq!(message_status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!((text, len), (ptr::null(), 0));

    let mut text = ptr::dangling::<c_char>();
    let mut len = 9;
    let source_status = unsafe { klisp_error_get_source(ptr::null(), &mut text, &mut len) };
    assert_eq!(source_status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!((text, len), (ptr::null(), 0));
}

#[test]
fn given_a_null_error_then_the_position_getter_returns_invalid_argument_and_clears_outputs() {
    let mut has_position = true;
    let mut line = 9;
    let mut column = 9;
    let status =
        unsafe { klisp_error_get_position(ptr::null(), &mut has_position, &mut line, &mut column) };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!((has_position, line, column), (false, 0, 0));
}

#[test]
fn given_a_null_output_then_each_getter_returns_invalid_argument() {
    let error = klisp_error::from(CallError::Body {
        reason: "boom".into(),
        pos: Pos { line: 1, col: 2 },
        source: Some("m".into()),
    });
    let mut text = ptr::dangling::<c_char>();
    let mut len = 9;
    let mut flag = true;
    let mut line = 9;
    let mut column = 9;
    let statuses = unsafe {
        [
            klisp_error_get_message(&error, ptr::null_mut(), &mut len),
            klisp_error_get_message(&error, &mut text, ptr::null_mut()),
            klisp_error_get_source(&error, ptr::null_mut(), &mut len),
            klisp_error_get_source(&error, &mut text, ptr::null_mut()),
            klisp_error_get_position(&error, ptr::null_mut(), &mut line, &mut column),
            klisp_error_get_position(&error, &mut flag, ptr::null_mut(), &mut column),
            klisp_error_get_position(&error, &mut flag, &mut line, ptr::null_mut()),
        ]
    };
    assert!(
        statuses
            .iter()
            .all(|status| *status == KLISP_STATUS_INVALID_ARGUMENT)
    );
    assert_eq!(
        (text, len, flag, line, column),
        (ptr::null(), 0, false, 0, 0)
    );
}

#[test]
fn given_a_null_handle_when_freed_then_nothing_happens() {
    unsafe { klisp_error_free(ptr::null_mut()) };
}

#[test]
fn given_a_boxed_error_when_freed_through_the_c_api_then_it_is_released() {
    let error = Box::into_raw(Box::new(klisp_error::from(CallError::Failed(Value::text(
        "x",
    )))));
    unsafe { klisp_error_free(error) };
}
