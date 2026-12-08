use std::ffi::c_char;
use std::slice;

use klisp::SourceLimits;

use crate::error::klisp_error;

/// klisp's default `SourceLimits` with the byte and nesting bounds a C
/// caller passed.
pub(crate) fn source_limits(max_bytes: usize, max_nesting: usize) -> SourceLimits {
    SourceLimits {
        max_bytes,
        max_nesting,
        ..SourceLimits::default()
    }
}

/// klisp's default `SourceLimits` with the byte bound a C caller passed,
/// for stored text, which has no nesting parameter.
pub(crate) fn stored_limits(max_bytes: usize) -> SourceLimits {
    SourceLimits {
        max_bytes,
        ..SourceLimits::default()
    }
}

/// Borrows `len` items from `items`. `items` may be null when `len` is 0.
///
/// # Safety
///
/// When `len` is not 0, `items` is null or valid for reading `len` items
/// that stay alive and unchanged for `'a`.
pub(crate) unsafe fn slice_arg<'a, T>(
    items: *const T,
    len: usize,
    what: &str,
) -> Result<&'a [T], klisp_error> {
    if len == 0 {
        return Ok(&[]);
    }
    if items.is_null() {
        return Err(klisp_error::invalid_argument(format!(
            "{what} is null but its length is {len}"
        )));
    }
    if len > isize::MAX as usize / size_of::<T>().max(1) {
        return Err(klisp_error::invalid_argument(format!(
            "{what} length {len} is too large"
        )));
    }
    Ok(unsafe { slice::from_raw_parts(items, len) })
}

/// Borrows `len` bytes of UTF-8 text from `text`. `text` may be null when
/// `len` is 0.
///
/// # Safety
///
/// As for [`slice_arg`] over bytes.
pub(crate) unsafe fn text_arg<'a>(
    text: *const c_char,
    len: usize,
    what: &str,
) -> Result<&'a str, klisp_error> {
    let bytes = unsafe { slice_arg(text.cast::<u8>(), len, what) }?;
    std::str::from_utf8(bytes)
        .map_err(|_| klisp_error::invalid_argument(format!("{what} is not valid UTF-8")))
}

/// Borrows a declaration's `name` and `source` text, each refused as by
/// [`text_arg`] under its own name.
///
/// # Safety
///
/// As for [`text_arg`] over each of `name` and `source`.
pub(crate) unsafe fn declaration_arg<'a>(
    name: *const c_char,
    name_len: usize,
    source: *const c_char,
    source_len: usize,
) -> Result<(&'a str, &'a str), klisp_error> {
    let name = unsafe { text_arg(name, name_len, "name") }?;
    let source = unsafe { text_arg(source, source_len, "source") }?;
    Ok((name, source))
}

/// Borrows `len` UTF-8 texts given as pointer plus length, such as names
/// or helper sources: text `i` is the `lens[i]` bytes at `names[i]`. The
/// two arrays, named `{noun}s` and `{noun}_lens` in errors, are checked
/// now; each text is read only when the iterator reaches it and comes with
/// its label `{noun}s[i]`, so a caller's checks on one text run before the
/// next is read. The arrays may be null when `len` is 0.
///
/// # Safety
///
/// When `len` is not 0, `names` and `lens` are null or valid for reading
/// `len` items, and each `names[i]` is null or valid for reading `lens[i]`
/// bytes, all alive and unchanged for `'a`.
pub(crate) unsafe fn names_arg<'a>(
    names: *const *const c_char,
    lens: *const usize,
    len: usize,
    noun: &'static str,
) -> Result<impl Iterator<Item = Result<(String, &'a str), klisp_error>>, klisp_error> {
    let names = unsafe { slice_arg(names, len, &format!("{noun}s")) }?;
    let lens = unsafe { slice_arg(lens, len, &format!("{noun}_lens")) }?;
    Ok(names
        .iter()
        .zip(lens)
        .enumerate()
        .map(move |(index, (name, name_len))| {
            let what = format!("{noun}s[{index}]");
            let name = unsafe { text_arg(*name, *name_len, &what) }?;
            Ok((what, name))
        }))
}

pub(crate) fn non_empty<'a>(text: &'a str, what: &str) -> Result<&'a str, klisp_error> {
    if text.is_empty() {
        Err(klisp_error::invalid_argument(format!("{what} is empty")))
    } else {
        Ok(text)
    }
}
