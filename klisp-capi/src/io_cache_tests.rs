use std::ffi::c_char;
use std::ptr;

use klisp::{ArtifactError, IoCache, SourceLimits};

use super::*;
use crate::compiled_fn::tests::{Failure, produced};
use crate::status::{KLISP_STATUS_ARTIFACT_ERROR, KLISP_STATUS_INVALID_ARGUMENT};
use crate::types::tests::owned_text;

pub(crate) struct Owned(pub(crate) *mut klisp_io_cache);

impl Owned {
    pub(crate) fn new() -> Owned {
        Owned(produced(|out, error| unsafe { klisp_io_cache_new(out, error) }).expect("a cache"))
    }

    pub(crate) fn text(&self) -> String {
        owned_text(|out, error| unsafe { klisp_io_cache_to_text(self.0, out, error) })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { klisp_io_cache_free(self.0) };
    }
}

fn from_text(text: &[u8]) -> Result<Owned, Failure> {
    produced(|out, error| unsafe {
        klisp_io_cache_from_text(text.as_ptr().cast(), text.len(), out, error)
    })
    .map(Owned)
}

fn from_text_with(text: &[u8], max_bytes: usize, max_nesting: usize) -> Result<Owned, Failure> {
    produced(|out, error| unsafe {
        klisp_io_cache_from_text_with(
            text.as_ptr().cast(),
            text.len(),
            max_bytes,
            max_nesting,
            out,
            error,
        )
    })
    .map(Owned)
}

fn artifact_failure(error: ArtifactError) -> Failure {
    Failure {
        status: KLISP_STATUS_ARTIFACT_ERROR,
        message: error.to_string(),
        position: None,
        source: None,
    }
}

#[test]
fn given_a_new_cache_when_rendered_then_the_text_equals_rusts_and_reads_back() {
    let cache = Owned::new();
    let text = cache.text();
    assert_eq!(text, IoCache::new().to_text());
    let restored = from_text(text.as_bytes()).expect("cache text reads back");
    assert_eq!(restored.text(), text);
    let bounded = from_text_with(text.as_bytes(), text.len(), 4).expect("within limits");
    assert_eq!(bounded.text(), text);
}

#[test]
fn given_malformed_cache_text_when_read_then_the_artifact_error_equals_rusts() {
    for text in ["", "{:version", "{:version 999}", "[1 2]", "{:snapshot 1}"] {
        let expected = artifact_failure(IoCache::from_text(text).unwrap_err());
        assert_eq!(from_text(text.as_bytes()).err(), Some(expected), "{text}");
    }
}

#[test]
fn given_text_past_the_limits_when_read_with_them_then_the_artifact_error_equals_rusts() {
    let text = IoCache::new().to_text();
    for (max_bytes, max_nesting) in [(text.len() - 1, 100), (text.len(), 0), (0, 0)] {
        let limits = SourceLimits {
            max_bytes,
            max_nesting,
            ..SourceLimits::default()
        };
        let expected = artifact_failure(IoCache::from_text_with(&text, limits).unwrap_err());
        assert_eq!(
            from_text_with(text.as_bytes(), max_bytes, max_nesting).err(),
            Some(expected),
            "{max_bytes} {max_nesting}"
        );
    }
}

#[test]
fn given_null_handles_outputs_or_invalid_utf8_then_every_call_refuses_and_clears_outputs() {
    let refused = |status: klisp_status, error: *mut klisp_error| {
        let failure = Failure::read(status, error);
        assert_eq!(failure.status, KLISP_STATUS_INVALID_ARGUMENT);
        failure.message
    };
    let mut error = ptr::null_mut();
    let status = unsafe { klisp_io_cache_new(ptr::null_mut(), &mut error) };
    assert_eq!(refused(status, error), "an output pointer is null");
    let mut string = ptr::dangling_mut();
    let status = unsafe { klisp_io_cache_to_text(ptr::null(), &mut string, &mut error) };
    assert_eq!(refused(status, error), "cache is null");
    assert!(string.is_null());
    let mut cache = ptr::dangling_mut();
    let bad: *const c_char = b"\xff".as_ptr().cast();
    let status = unsafe { klisp_io_cache_from_text(bad, 1, &mut cache, &mut error) };
    assert_eq!(refused(status, error), "text is not valid UTF-8");
    assert!(cache.is_null());
    let status = unsafe { klisp_io_cache_from_text(ptr::null(), 2, &mut cache, &mut error) };
    assert_eq!(refused(status, error), "text is null but its length is 2");
    let text = IoCache::new().to_text();
    let status = unsafe {
        klisp_io_cache_from_text(
            text.as_ptr().cast(),
            text.len(),
            ptr::null_mut(),
            &mut error,
        )
    };
    assert_eq!(refused(status, error), "an output pointer is null");
    unsafe { klisp_io_cache_free(ptr::null_mut()) };
}
