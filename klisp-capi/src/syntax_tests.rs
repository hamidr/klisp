use std::ffi::CStr;
use std::ptr;

use klisp::{FormInfo, Pos, SourceLimits};

use super::*;
use crate::compiled_fn::tests::{Failure, produced, text};
use crate::dialect::tests::{refused, succeeds};
use crate::status::{KLISP_STATUS_DIAGNOSTIC, KLISP_STATUS_OK};
use crate::value_edn::{KLISP_DEFAULT_MAX_NESTING, KLISP_DEFAULT_MAX_SOURCE_BYTES};

struct OwnedInfo(*mut klisp_form_info);

impl Drop for OwnedInfo {
    fn drop(&mut self) {
        unsafe { klisp_form_info_free(self.0) };
    }
}

impl OwnedInfo {
    fn position(
        &self,
        get: unsafe extern "C" fn(
            *const klisp_form_info,
            *mut u32,
            *mut u32,
            *mut *mut klisp_error,
        ) -> klisp_status,
    ) -> Pos {
        let (mut line, mut col) = (9, 9);
        succeeds(|error| unsafe { get(self.0, &mut line, &mut col, error) });
        Pos { line, col }
    }

    fn head(&self) -> Option<String> {
        let (mut view, mut len) = (ptr::dangling(), 9);
        succeeds(|error| unsafe { klisp_form_info_get_head(self.0, &mut view, &mut len, error) });
        if view.is_null() {
            assert_eq!(len, 0);
            return None;
        }
        assert_eq!(unsafe { CStr::from_ptr(view) }.to_bytes().len(), len);
        Some(text(view, len))
    }

    fn read(&self) -> FormInfo {
        let mut has_defsyntax = false;
        succeeds(|error| unsafe {
            klisp_form_info_get_has_defsyntax(self.0, &mut has_defsyntax, error)
        });
        let mut byte_len = usize::MAX;
        succeeds(|error| unsafe { klisp_form_info_get_byte_len(self.0, &mut byte_len, error) });
        FormInfo {
            head: self.head(),
            head_pos: self.position(klisp_form_info_get_head_position),
            form_pos: self.position(klisp_form_info_get_form_position),
            has_defsyntax,
            byte_len,
        }
    }
}

fn limits(max_bytes: usize, max_nesting: usize) -> SourceLimits {
    SourceLimits {
        max_bytes,
        max_nesting,
        ..SourceLimits::default()
    }
}

fn inspected_with(
    source: &[u8],
    max_bytes: usize,
    max_nesting: usize,
) -> Result<OwnedInfo, Failure> {
    produced(|out, error| unsafe {
        klisp_inspect_form(
            source.as_ptr().cast(),
            source.len(),
            max_bytes,
            max_nesting,
            out,
            error,
        )
    })
    .map(OwnedInfo)
}

fn inspected(source: &str) -> Result<FormInfo, Failure> {
    inspected_with(
        source.as_bytes(),
        KLISP_DEFAULT_MAX_SOURCE_BYTES,
        KLISP_DEFAULT_MAX_NESTING,
    )
    .map(|info| info.read())
}

fn rust_inspected(source: &str, limits: SourceLimits) -> Result<FormInfo, Failure> {
    klisp::inspect_form(source, limits).map_err(Failure::of)
}

fn scanned_with(input: &[u8], max_bytes: usize, max_nesting: usize) -> Result<usize, Failure> {
    let mut end = usize::MAX;
    let mut error = ptr::dangling_mut();
    let status = unsafe {
        klisp_scan_balanced_form(
            input.as_ptr().cast(),
            input.len(),
            max_bytes,
            max_nesting,
            &mut end,
            &mut error,
        )
    };
    if status == KLISP_STATUS_OK {
        assert!(error.is_null());
        return Ok(end);
    }
    assert_eq!(end, 0, "a failed scan writes 0");
    Err(Failure::read(status, error))
}

fn scanned(input: &str) -> Result<usize, Failure> {
    scanned_with(
        input.as_bytes(),
        KLISP_DEFAULT_MAX_SOURCE_BYTES,
        KLISP_DEFAULT_MAX_NESTING,
    )
}

fn rust_scanned(input: &str, limits: SourceLimits) -> Result<usize, Failure> {
    klisp::scan_balanced_form(input, limits).map_err(Failure::of)
}

const FORMS: [&str; 9] = [
    "(fn [^int x] (+ x 1))",
    "\n\n   (fn [x]\n  x)  ; trailing comment\n",
    "(defsyntax twice ([?x] (+ ?x ?x)))\n(fn [x] (twice x))",
    "(defsyntax only ([?x] ?x))",
    "(fn [x] (let [y (defsyntax inner ([?a] ?a))] y))",
    "42",
    "(1 2 3)",
    "()",
    "  [a b]",
];

#[test]
fn given_several_forms_when_inspected_then_every_field_equals_rusts() {
    for source in FORMS {
        let expected = rust_inspected(source, SourceLimits::default());
        assert!(expected.is_ok(), "{source}: {expected:?}");
        assert_eq!(inspected(source), expected, "{source}");
    }
}

#[test]
fn given_a_defsyntax_before_the_function_when_inspected_then_the_head_is_fn_and_defsyntax_is_set() {
    let info = inspected(FORMS[2]).unwrap();
    assert_eq!(info.head.as_deref(), Some("fn"));
    assert!(info.has_defsyntax);
    assert_eq!(info.head_pos, Pos { line: 2, col: 2 });
    assert_eq!(info.form_pos, Pos { line: 2, col: 1 });
    assert_eq!(info.byte_len, FORMS[2].len());
}

#[test]
fn given_a_form_without_a_head_symbol_when_inspected_then_the_head_is_null_with_status_ok() {
    let info = inspected("(1 2 3)").unwrap();
    assert_eq!(info.head, None);
    assert!(!info.has_defsyntax);
}

#[test]
fn given_malformed_sources_when_inspected_then_each_diagnostic_equals_rusts() {
    for source in [
        "(fn [x]",
        "",
        "   ; only a comment",
        "(fn [x] x) (fn [y] y)",
        ")",
        "(fn [x] \"open",
        "(fn [x] (+ x 1]",
    ] {
        let failure = inspected(source).unwrap_err();
        assert_eq!(failure.status, KLISP_STATUS_DIAGNOSTIC, "{source}");
        assert_eq!(
            Err(failure),
            rust_inspected(source, SourceLimits::default()),
            "{source}"
        );
    }
}

#[test]
fn given_limits_below_a_form_when_inspected_then_the_diagnostic_equals_rusts() {
    let source = "(fn [x] (a (b (c x))))";
    for (max_bytes, max_nesting) in [(8, 100), (source.len(), 2), (source.len(), 0)] {
        let failure = inspected_with(source.as_bytes(), max_bytes, max_nesting)
            .err()
            .expect("refused");
        assert_eq!(
            Err(failure),
            rust_inspected(source, limits(max_bytes, max_nesting)),
            "{max_bytes} {max_nesting}"
        );
    }
    let fits = inspected_with(source.as_bytes(), source.len(), 4).unwrap();
    assert_eq!(
        Ok(fits.read()),
        rust_inspected(source, limits(source.len(), 4))
    );
}

#[test]
fn given_several_inputs_when_scanning_a_balanced_form_then_each_offset_equals_rusts() {
    for input in [
        "(fn [x] x) trailing",
        "  ; comment\n  (a \"(not closing\" b) c",
        r"(a \( \) \space) rest",
        "^int (fn [] 1) more",
        "'(quoted list) after",
        "#{1 2} {:k [1 2]}",
        "atom rest",
        "a)",
        "\"a \\\" string\" next",
        "{:a (b [c])}",
        "(\u{e9} \u{fc}) x",
    ] {
        let expected = rust_scanned(input, SourceLimits::default());
        assert!(expected.is_ok(), "{input}: {expected:?}");
        assert_eq!(scanned(input), expected, "{input}");
    }
}

#[test]
fn given_unbalanced_inputs_when_scanning_then_each_diagnostic_equals_rusts() {
    for input in [
        "(a b",
        ")",
        "(a]",
        "\"unterminated",
        "",
        "  ; only a comment",
        "'",
        "\\",
        "[a {b c]",
    ] {
        let failure = scanned(input).unwrap_err();
        assert_eq!(failure.status, KLISP_STATUS_DIAGNOSTIC, "{input}");
        assert_eq!(
            Err(failure),
            rust_scanned(input, SourceLimits::default()),
            "{input}"
        );
    }
}

#[test]
fn given_limits_below_an_input_when_scanning_then_the_diagnostic_equals_rusts() {
    let input = "(a (b (c d)))";
    for (max_bytes, max_nesting) in [(5, 100), (input.len(), 2), (input.len(), 0)] {
        let failure = scanned_with(input.as_bytes(), max_bytes, max_nesting).unwrap_err();
        assert_eq!(
            Err(failure),
            rust_scanned(input, limits(max_bytes, max_nesting)),
            "{max_bytes} {max_nesting}"
        );
    }
    assert_eq!(
        scanned_with(input.as_bytes(), input.len(), 3),
        Ok(input.len())
    );
}

#[test]
fn given_null_or_non_utf8_input_when_inspecting_or_scanning_then_the_call_is_refused() {
    let mut info = ptr::dangling_mut();
    let message =
        refused(|error| unsafe { klisp_inspect_form(ptr::null(), 3, 100, 100, &mut info, error) });
    assert_eq!(message, "source is null but its length is 3");
    assert!(info.is_null());
    let message = refused(|error| unsafe {
        klisp_inspect_form(b"\xff".as_ptr().cast(), 1, 100, 100, &mut info, error)
    });
    assert_eq!(message, "source is not valid UTF-8");
    let message = refused(|error| unsafe {
        klisp_inspect_form(b"(f)".as_ptr().cast(), 3, 100, 100, ptr::null_mut(), error)
    });
    assert_eq!(message, "an output pointer is null");
    let mut end = 9;
    let message = refused(|error| unsafe {
        klisp_scan_balanced_form(ptr::null(), 2, 100, 100, &mut end, error)
    });
    assert_eq!(message, "input is null but its length is 2");
    assert_eq!(end, 0);
    let message = refused(|error| unsafe {
        klisp_scan_balanced_form(b"(\xff)".as_ptr().cast(), 3, 100, 100, &mut end, error)
    });
    assert_eq!(message, "input is not valid UTF-8");
    let message = refused(|error| unsafe {
        klisp_scan_balanced_form(b"(f)".as_ptr().cast(), 3, 100, 100, ptr::null_mut(), error)
    });
    assert_eq!(message, "an output pointer is null");
}

#[test]
fn given_a_null_pointer_with_length_zero_when_inspecting_or_scanning_then_it_reads_as_empty_input()
{
    let failure =
        produced(|out, error| unsafe { klisp_inspect_form(ptr::null(), 0, 100, 100, out, error) })
            .unwrap_err();
    assert_eq!(Err(failure), rust_inspected("", SourceLimits::default()));
    let mut end = 9;
    let mut error = ptr::null_mut();
    let status =
        unsafe { klisp_scan_balanced_form(ptr::null(), 0, 100, 100, &mut end, &mut error) };
    assert_eq!(status, KLISP_STATUS_DIAGNOSTIC);
    unsafe { crate::error::klisp_error_free(error) };
}

#[test]
fn given_a_null_info_or_null_outputs_when_reading_form_info_then_each_accessor_is_refused() {
    let (mut view, mut len) = (ptr::dangling(), 9);
    let message = refused(|error| unsafe {
        klisp_form_info_get_head(ptr::null(), &mut view, &mut len, error)
    });
    assert_eq!(message, "info is null");
    assert_eq!((view, len), (ptr::null(), 0));
    let (mut line, mut col) = (9, 9);
    let message = refused(|error| unsafe {
        klisp_form_info_get_head_position(ptr::null(), &mut line, &mut col, error)
    });
    assert_eq!(message, "info is null");
    assert_eq!((line, col), (0, 0));
    let message = refused(|error| unsafe {
        klisp_form_info_get_form_position(ptr::null(), &mut line, &mut col, error)
    });
    assert_eq!(message, "info is null");
    let mut flag = true;
    let message = refused(|error| unsafe {
        klisp_form_info_get_has_defsyntax(ptr::null(), &mut flag, error)
    });
    assert_eq!(message, "info is null");
    assert!(!flag);
    let mut byte_len = 9;
    let message =
        refused(|error| unsafe { klisp_form_info_get_byte_len(ptr::null(), &mut byte_len, error) });
    assert_eq!(message, "info is null");
    assert_eq!(byte_len, 0);
    let info = inspected_with(b"(f x)", 100, 100).unwrap();
    let message = refused(|error| unsafe {
        klisp_form_info_get_head(info.0, ptr::null_mut(), &mut len, error)
    });
    assert_eq!(message, "an output pointer is null");
    let message = refused(|error| unsafe {
        klisp_form_info_get_head_position(info.0, &mut line, ptr::null_mut(), error)
    });
    assert_eq!(message, "an output pointer is null");
    let message =
        refused(|error| unsafe { klisp_form_info_get_byte_len(info.0, ptr::null_mut(), error) });
    assert_eq!(message, "an output pointer is null");
    unsafe { klisp_form_info_free(ptr::null_mut()) };
}

#[test]
fn form_info_handles_are_send_and_sync_so_threads_may_read_one_info() {
    fn shareable<T: Send + Sync>() {}
    shareable::<klisp_form_info>();
}
