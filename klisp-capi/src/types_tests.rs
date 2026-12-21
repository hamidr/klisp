use std::collections::BTreeMap;
use std::ffi::c_char;
use std::ptr;
use std::slice;
use std::thread;

use klisp::CommandType;
use klisp::{BoundaryType, KeyType};

use super::*;
use crate::error::klisp_error_free;
use crate::status::{KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK};
use crate::string::{klisp_string, klisp_string_free, klisp_string_get_text};
use crate::types_get::*;
use crate::types_new::*;

pub(crate) struct Ty(pub(crate) *mut klisp_type);

impl Ty {
    pub(crate) fn ptr(&self) -> *const klisp_type {
        self.0
    }

    pub(crate) fn node(&self) -> &TypeNode {
        unsafe { (*self.0).node() }
    }

    pub(crate) fn kind(&self) -> klisp_type_kind {
        unsafe { klisp_type_get_kind(self.0) }
    }

    pub(crate) fn text(&self) -> String {
        owned_text(|out, err| unsafe { klisp_type_to_text(self.0, out, err) })
    }

    fn boundary(&self) -> Result<BoundaryType, String> {
        self.node().to_boundary()
    }
}

impl Drop for Ty {
    fn drop(&mut self) {
        unsafe { klisp_type_free(self.0) };
    }
}

pub(crate) fn owned_text(
    write: impl FnOnce(*mut *mut klisp_string, *mut *mut klisp_error) -> klisp_status,
) -> String {
    let mut string = ptr::null_mut();
    let mut error = ptr::dangling_mut();
    assert_eq!(write(&mut string, &mut error), KLISP_STATUS_OK);
    assert!(error.is_null());
    let mut text = ptr::null();
    let mut len = 0;
    assert_eq!(
        unsafe { klisp_string_get_text(string, &mut text, &mut len) },
        KLISP_STATUS_OK
    );
    let owned = unsafe { std::str::from_utf8(slice::from_raw_parts(text.cast(), len)) }
        .unwrap()
        .to_string();
    unsafe { klisp_string_free(string) };
    owned
}

type Variant<'a> = (&'a str, Option<&'a Ty>);

type Constructor<'a> = dyn FnOnce(*mut *mut klisp_type, *mut *mut klisp_error) -> klisp_status + 'a;

pub(crate) fn built(make: Box<Constructor<'_>>) -> Ty {
    let mut out = ptr::dangling_mut();
    let mut error = ptr::dangling_mut();
    let status = make(&mut out, &mut error);
    let message = if error.is_null() {
        String::new()
    } else {
        unsafe { &*error }.message_text().to_string()
    };
    assert_eq!(status, KLISP_STATUS_OK, "{message}");
    assert!(error.is_null());
    assert!(!out.is_null());
    Ty(out)
}

pub(crate) fn refused(make: Box<Constructor<'_>>) -> String {
    let mut out = ptr::dangling_mut();
    let mut error = ptr::null_mut();
    let status = make(&mut out, &mut error);
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    assert!(out.is_null(), "a failed call leaves no handle");
    assert!(!error.is_null(), "a failed call reports an error");
    let message = unsafe { &*error }.message_text().to_string();
    unsafe { klisp_error_free(error) };
    message
}

type ScalarConstructor =
    unsafe extern "C" fn(*mut *mut klisp_type, *mut *mut klisp_error) -> klisp_status;

fn scalar(make: ScalarConstructor) -> Ty {
    built(Box::new(move |out, err| unsafe { make(out, err) }))
}

fn int() -> Ty {
    scalar(klisp_type_new_int)
}

fn text() -> Ty {
    scalar(klisp_type_new_text)
}

fn any() -> Ty {
    scalar(klisp_type_new_any)
}

fn any_record() -> Ty {
    scalar(klisp_type_new_any_record)
}

fn option(inner: &Ty) -> Ty {
    built(Box::new(|out, err| unsafe {
        klisp_type_new_option(inner.ptr(), out, err)
    }))
}

fn list(element: &Ty) -> Ty {
    built(Box::new(|out, err| unsafe {
        klisp_type_new_list(element.ptr(), out, err)
    }))
}

fn ptrs(items: &[&Ty]) -> Vec<*const klisp_type> {
    items.iter().map(|item| item.ptr()).collect()
}

fn tuple(items: &[&Ty]) -> Ty {
    let items = ptrs(items);
    built(Box::new(move |out, err| unsafe {
        klisp_type_new_tuple(items.as_ptr(), items.len(), out, err)
    }))
}

fn map(key: klisp_key_kind, value: &Ty) -> Ty {
    built(Box::new(move |out, err| unsafe {
        klisp_type_new_map(key, value.ptr(), out, err)
    }))
}

fn set(key: klisp_key_kind) -> Ty {
    built(Box::new(move |out, err| unsafe {
        klisp_type_new_set(key, out, err)
    }))
}

type RecordConstructor = unsafe extern "C" fn(
    *const *const c_char,
    *const usize,
    *const *const klisp_type,
    usize,
    *mut *mut klisp_type,
    *mut *mut klisp_error,
) -> klisp_status;

fn fields_call(
    make: RecordConstructor,
    fields: &[(&str, &Ty)],
) -> impl FnOnce(*mut *mut klisp_type, *mut *mut klisp_error) -> klisp_status {
    let names: Vec<*const c_char> = fields
        .iter()
        .map(|(name, _)| name.as_ptr().cast())
        .collect();
    let lens: Vec<usize> = fields.iter().map(|(name, _)| name.len()).collect();
    let types: Vec<*const klisp_type> = fields.iter().map(|(_, ty)| ty.ptr()).collect();
    move |out, err| unsafe {
        make(
            names.as_ptr(),
            lens.as_ptr(),
            types.as_ptr(),
            names.len(),
            out,
            err,
        )
    }
}

fn record(fields: &[(&str, &Ty)]) -> Ty {
    built(Box::new(fields_call(klisp_type_new_record, fields)))
}

fn open_record(fields: &[(&str, &Ty)]) -> Ty {
    built(Box::new(fields_call(klisp_type_new_open_record, fields)))
}

fn enum_call<'a>(
    name: &'a str,
    variants: &[Variant<'_>],
) -> impl FnOnce(*mut *mut klisp_type, *mut *mut klisp_error) -> klisp_status + 'a {
    let tags: Vec<*const c_char> = variants
        .iter()
        .map(|(tag, _)| tag.as_ptr().cast())
        .collect();
    let lens: Vec<usize> = variants.iter().map(|(tag, _)| tag.len()).collect();
    let payloads: Vec<*const klisp_type> = variants
        .iter()
        .map(|(_, payload)| payload.map_or(ptr::null(), Ty::ptr))
        .collect();
    move |out, err| unsafe {
        klisp_type_new_enum(
            name.as_ptr().cast(),
            name.len(),
            tags.as_ptr(),
            lens.as_ptr(),
            payloads.as_ptr(),
            tags.len(),
            out,
            err,
        )
    }
}

fn enum_type(name: &str, variants: &[Variant<'_>]) -> Ty {
    built(Box::new(enum_call(name, variants)))
}

fn child(read: impl FnOnce(*mut *mut klisp_type, *mut *mut klisp_error) -> klisp_status) -> Ty {
    built(Box::new(read))
}

fn length(ty: &Ty) -> usize {
    let mut len = 9;
    let status = unsafe { klisp_type_get_length(ty.ptr(), &mut len, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    len
}

fn key_kind_of(ty: &Ty) -> klisp_key_kind {
    let mut kind = 99;
    let status = unsafe { klisp_type_get_key_kind(ty.ptr(), &mut kind, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    kind
}

type IndexedText = unsafe extern "C" fn(
    *const klisp_type,
    usize,
    *mut *const c_char,
    *mut usize,
    *mut *mut klisp_error,
) -> klisp_status;

fn indexed_text(ty: &Ty, index: usize, read: IndexedText) -> String {
    let (mut text, mut len) = (ptr::null(), 0);
    let status = unsafe { read(ty.ptr(), index, &mut text, &mut len, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    unsafe { std::str::from_utf8(slice::from_raw_parts(text.cast(), len)) }
        .unwrap()
        .to_string()
}

fn enum_name(ty: &Ty) -> String {
    let (mut text, mut len) = (ptr::null(), 0);
    let status =
        unsafe { klisp_type_get_enum_name(ty.ptr(), &mut text, &mut len, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    unsafe { std::str::from_utf8(slice::from_raw_parts(text.cast(), len)) }
        .unwrap()
        .to_string()
}

fn has_payload(ty: &Ty, index: usize) -> bool {
    let mut flag = false;
    let status = unsafe { klisp_type_get_has_payload(ty.ptr(), index, &mut flag, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    flag
}

fn fields(entries: &[(&str, BoundaryType)]) -> BTreeMap<String, BoundaryType> {
    entries
        .iter()
        .map(|(name, ty)| (name.to_string(), ty.clone()))
        .collect()
}

#[test]
fn given_each_type_kind_constant_then_they_are_distinct_and_unknown_is_apart() {
    let kinds = [
        KLISP_TYPE_KIND_INVALID,
        KLISP_TYPE_KIND_INT,
        KLISP_TYPE_KIND_FLOAT,
        KLISP_TYPE_KIND_BOOL,
        KLISP_TYPE_KIND_TEXT,
        KLISP_TYPE_KIND_UNIT,
        KLISP_TYPE_KIND_OPTION,
        KLISP_TYPE_KIND_LIST,
        KLISP_TYPE_KIND_TUPLE,
        KLISP_TYPE_KIND_MAP,
        KLISP_TYPE_KIND_SET,
        KLISP_TYPE_KIND_RECORD,
        KLISP_TYPE_KIND_OPEN_RECORD,
        KLISP_TYPE_KIND_ENUM,
        KLISP_TYPE_KIND_ANY,
    ];
    let numbered: Vec<i32> = (0..kinds.len() as i32).collect();
    assert_eq!(kinds.to_vec(), numbered);
    assert_eq!(KLISP_TYPE_KIND_UNKNOWN, 255);
    assert_eq!(
        [
            KLISP_KEY_KIND_INVALID,
            KLISP_KEY_KIND_INT,
            KLISP_KEY_KIND_BOOL,
            KLISP_KEY_KIND_TEXT
        ],
        [0, 1, 2, 3]
    );
}

#[test]
fn given_a_null_handle_then_its_kind_is_invalid() {
    assert_eq!(
        unsafe { klisp_type_get_kind(ptr::null()) },
        KLISP_TYPE_KIND_INVALID
    );
}

#[test]
fn given_each_leaf_constructor_then_kind_and_text_match_klisp() {
    let cases: [(ScalarConstructor, klisp_type_kind, &str); 7] = [
        (klisp_type_new_int, KLISP_TYPE_KIND_INT, "int"),
        (klisp_type_new_float, KLISP_TYPE_KIND_FLOAT, "float"),
        (klisp_type_new_bool, KLISP_TYPE_KIND_BOOL, "bool"),
        (klisp_type_new_text, KLISP_TYPE_KIND_TEXT, "text"),
        (klisp_type_new_unit, KLISP_TYPE_KIND_UNIT, "unit"),
        (klisp_type_new_any, KLISP_TYPE_KIND_ANY, "any"),
        (
            klisp_type_new_any_record,
            KLISP_TYPE_KIND_OPEN_RECORD,
            "{...}",
        ),
    ];
    for (make, kind, expected) in cases {
        let ty = scalar(make);
        assert_eq!(ty.kind(), kind, "{expected}");
        assert_eq!(ty.text(), expected);
    }
    assert_eq!(length(&any_record()), 0);
}

#[test]
fn given_an_option_when_built_then_its_inner_type_reads_back() {
    let ty = option(&int());
    assert_eq!(ty.kind(), KLISP_TYPE_KIND_OPTION);
    let inner = child(|out, err| unsafe { klisp_type_get_inner(ty.ptr(), out, err) });
    assert_eq!(inner.kind(), KLISP_TYPE_KIND_INT);
    assert_eq!(ty.text(), "(option int)");
}

#[test]
fn given_a_list_when_built_then_its_element_type_reads_back() {
    let ty = list(&text());
    assert_eq!(ty.kind(), KLISP_TYPE_KIND_LIST);
    let element = child(|out, err| unsafe { klisp_type_get_element(ty.ptr(), out, err) });
    assert_eq!(element.kind(), KLISP_TYPE_KIND_TEXT);
}

#[test]
fn given_a_tuple_when_built_then_length_and_items_read_back_in_order() {
    let ty = tuple(&[&int(), &text(), &int()]);
    assert_eq!(ty.kind(), KLISP_TYPE_KIND_TUPLE);
    assert_eq!(length(&ty), 3);
    let second = child(|out, err| unsafe { klisp_type_get_item(ty.ptr(), 1, out, err) });
    assert_eq!(second.kind(), KLISP_TYPE_KIND_TEXT);
    assert_eq!(ty.text(), "(tuple int text int)");
}

#[test]
fn given_fewer_than_two_items_when_a_tuple_is_built_then_it_is_refused() {
    let one = int();
    let items = [one.ptr()];
    let message = refused(Box::new(|out, err| unsafe {
        klisp_type_new_tuple(items.as_ptr(), 1, out, err)
    }));
    assert_eq!(message, "a tuple needs at least 2 items, found 1");
}

#[test]
fn given_a_map_when_built_then_key_kind_and_value_type_read_back() {
    let ty = map(KLISP_KEY_KIND_TEXT, &list(&int()));
    assert_eq!(ty.kind(), KLISP_TYPE_KIND_MAP);
    assert_eq!(key_kind_of(&ty), KLISP_KEY_KIND_TEXT);
    let value = child(|out, err| unsafe { klisp_type_get_value(ty.ptr(), out, err) });
    assert_eq!(value.text(), "(list int)");
    assert_eq!(ty.text(), "(map text (list int))");
}

#[test]
fn given_a_set_of_each_key_kind_when_built_then_its_key_kind_reads_back() {
    for (key, expected) in [
        (KLISP_KEY_KIND_INT, "(set int)"),
        (KLISP_KEY_KIND_BOOL, "(set bool)"),
        (KLISP_KEY_KIND_TEXT, "(set text)"),
    ] {
        let ty = set(key);
        assert_eq!(ty.kind(), KLISP_TYPE_KIND_SET);
        assert_eq!(key_kind_of(&ty), key);
        assert_eq!(ty.text(), expected);
    }
}

#[test]
fn given_a_non_scalar_key_kind_when_a_map_or_set_is_built_then_it_is_refused() {
    let value = int();
    for key in [KLISP_KEY_KIND_INVALID, 4, -1] {
        let expected = format!("key kind {key} is not KLISP_KEY_KIND_INT, _BOOL, _TEXT or _BYTES");
        let message = refused(Box::new(|out, err| unsafe {
            klisp_type_new_map(key, value.ptr(), out, err)
        }));
        assert_eq!(message, expected);
        let message = refused(Box::new(|out, err| unsafe {
            klisp_type_new_set(key, out, err)
        }));
        assert_eq!(message, expected);
    }
}

#[test]
fn given_a_record_when_built_then_field_names_read_back_sorted_with_their_types() {
    let ty = record(&[("name", &text()), ("age", &int())]);
    assert_eq!(ty.kind(), KLISP_TYPE_KIND_RECORD);
    assert_eq!(length(&ty), 2);
    assert_eq!(indexed_text(&ty, 0, klisp_type_get_field_name), "age");
    assert_eq!(indexed_text(&ty, 1, klisp_type_get_field_name), "name");
    let age = child(|out, err| unsafe { klisp_type_get_field(ty.ptr(), 0, out, err) });
    assert_eq!(age.kind(), KLISP_TYPE_KIND_INT);
    assert_eq!(ty.text(), "{:age int :name text}");
}

#[test]
fn given_an_open_record_when_built_then_its_required_fields_read_back() {
    let ty = open_record(&[("email", &text())]);
    assert_eq!(ty.kind(), KLISP_TYPE_KIND_OPEN_RECORD);
    assert_eq!(length(&ty), 1);
    assert_eq!(indexed_text(&ty, 0, klisp_type_get_field_name), "email");
    let email = child(|out, err| unsafe { klisp_type_get_field(ty.ptr(), 0, out, err) });
    assert_eq!(email.kind(), KLISP_TYPE_KIND_TEXT);
    assert_eq!(ty.text(), "{:email text, ...}");
}

#[test]
fn given_a_repeated_empty_or_invalid_field_name_when_a_record_is_built_then_it_is_refused() {
    let (a, b) = (int(), int());
    let bad = [0xff_u8];
    let cases: [(&[*const c_char], &[usize], &str); 3] = [
        (
            &["x".as_ptr().cast(), "x".as_ptr().cast()],
            &[1, 1],
            "names[1] repeats the field name `x`",
        ),
        (
            &["x".as_ptr().cast(), "".as_ptr().cast()],
            &[1, 0],
            "names[1] is empty",
        ),
        (
            &["x".as_ptr().cast(), bad.as_ptr().cast()],
            &[1, 1],
            "names[1] is not valid UTF-8",
        ),
    ];
    let types = [a.ptr(), b.ptr()];
    for make in [
        klisp_type_new_record as RecordConstructor,
        klisp_type_new_open_record,
    ] {
        for (names, lens, expected) in cases {
            let message = refused(Box::new(|out, err| unsafe {
                make(names.as_ptr(), lens.as_ptr(), types.as_ptr(), 2, out, err)
            }));
            assert_eq!(message, expected);
        }
    }
}

#[test]
fn given_a_null_names_lens_or_types_array_when_a_record_is_built_then_the_first_null_array_is_named()
 {
    let a = int();
    let bad = [0xff_u8];
    let names = [bad.as_ptr().cast::<c_char>()];
    let lens = [1];
    let types = [a.ptr()];
    let cases: [(
        *const *const c_char,
        *const usize,
        *const *const klisp_type,
        &str,
    ); 3] = [
        (
            ptr::null(),
            ptr::null(),
            ptr::null(),
            "names is null but its length is 1",
        ),
        (
            names.as_ptr(),
            ptr::null(),
            types.as_ptr(),
            "name_lens is null but its length is 1",
        ),
        (
            names.as_ptr(),
            lens.as_ptr(),
            ptr::null(),
            "types is null but its length is 1",
        ),
    ];
    for make in [
        klisp_type_new_record as RecordConstructor,
        klisp_type_new_open_record,
    ] {
        for (names, lens, types, expected) in cases {
            let message = refused(Box::new(|out, err| unsafe {
                make(names, lens, types, 1, out, err)
            }));
            assert_eq!(message, expected);
        }
    }
}

#[test]
fn given_a_repeated_name_before_an_invalid_one_when_a_record_is_built_then_the_repeat_is_reported()
{
    let (a, b, c) = (int(), int(), int());
    let bad = [0xff_u8];
    let names = [
        "x".as_ptr().cast::<c_char>(),
        "x".as_ptr().cast(),
        bad.as_ptr().cast(),
    ];
    let lens = [1, 1, 1];
    let types = [a.ptr(), b.ptr(), c.ptr()];
    for make in [
        klisp_type_new_record as RecordConstructor,
        klisp_type_new_open_record,
    ] {
        let message = refused(Box::new(|out, err| unsafe {
            make(names.as_ptr(), lens.as_ptr(), types.as_ptr(), 3, out, err)
        }));
        assert_eq!(message, "names[1] repeats the field name `x`");
    }
}

#[test]
fn given_null_tag_arrays_or_an_invalid_tag_when_an_enum_is_built_then_it_is_refused() {
    let bad = [0xff_u8];
    let tags = ["A".as_ptr().cast::<c_char>(), bad.as_ptr().cast()];
    let lens = [1, 1];
    let repeated = [
        "A".as_ptr().cast::<c_char>(),
        "A".as_ptr().cast(),
        bad.as_ptr().cast(),
    ];
    let cases: [(*const *const c_char, *const usize, usize, &str); 4] = [
        (
            ptr::null(),
            ptr::null(),
            2,
            "tags is null but its length is 2",
        ),
        (
            tags.as_ptr(),
            ptr::null(),
            2,
            "tag_lens is null but its length is 2",
        ),
        (
            tags.as_ptr(),
            lens.as_ptr(),
            2,
            "tags[1] is not valid UTF-8",
        ),
        (
            repeated.as_ptr(),
            [1, 1, 1].as_ptr(),
            3,
            "tags[1] repeats the variant tag `A`",
        ),
    ];
    for (tags, lens, len, expected) in cases {
        let message = refused(Box::new(|out, err| unsafe {
            klisp_type_new_enum(
                "E".as_ptr().cast(),
                1,
                tags,
                lens,
                ptr::null(),
                len,
                out,
                err,
            )
        }));
        assert_eq!(message, expected);
    }
}

#[test]
fn given_no_fields_when_a_record_or_open_record_is_built_then_it_is_accepted() {
    let closed = child(|out, err| unsafe {
        klisp_type_new_record(ptr::null(), ptr::null(), ptr::null(), 0, out, err)
    });
    assert_eq!(closed.kind(), KLISP_TYPE_KIND_RECORD);
    assert_eq!(length(&closed), 0);
    assert_eq!(closed.text(), "{}");
    assert_eq!(closed.boundary(), Ok(BoundaryType::record(BTreeMap::new())));

    let open = child(|out, err| unsafe {
        klisp_type_new_open_record(ptr::null(), ptr::null(), ptr::null(), 0, out, err)
    });
    assert_eq!(open.kind(), KLISP_TYPE_KIND_OPEN_RECORD);
    assert_eq!(length(&open), 0);
    assert_eq!(open.text(), "{...}");
    assert_eq!(
        open.boundary(),
        Ok(BoundaryType::open_record(BTreeMap::new()))
    );
}

#[test]
fn given_an_enum_when_built_then_name_tags_and_payloads_read_back_sorted() {
    let signup = record(&[("email", &text())]);
    let ty = enum_type("Event", &[("Signup", Some(&signup)), ("Pending", None)]);
    assert_eq!(ty.kind(), KLISP_TYPE_KIND_ENUM);
    assert_eq!(enum_name(&ty), "Event");
    assert_eq!(length(&ty), 2);
    assert_eq!(indexed_text(&ty, 0, klisp_type_get_tag), "Pending");
    assert_eq!(indexed_text(&ty, 1, klisp_type_get_tag), "Signup");
    assert!(!has_payload(&ty, 0));
    assert!(has_payload(&ty, 1));
    let payload = child(|out, err| unsafe { klisp_type_get_payload(ty.ptr(), 1, out, err) });
    assert_eq!(payload.text(), "{:email text}");
    assert_eq!(ty.text(), "Event");
}

#[test]
fn given_a_null_payload_array_when_an_enum_is_built_then_every_variant_has_no_payload() {
    let tags = ["A".as_ptr().cast::<c_char>(), "B".as_ptr().cast()];
    let ty = built(Box::new(|out, err| unsafe {
        klisp_type_new_enum(
            "E".as_ptr().cast(),
            1,
            tags.as_ptr(),
            [1, 1].as_ptr(),
            ptr::null(),
            2,
            out,
            err,
        )
    }));
    assert!(!has_payload(&ty, 0));
    assert!(!has_payload(&ty, 1));
}

#[test]
fn given_an_empty_name_no_variants_or_a_bad_tag_when_an_enum_is_built_then_it_is_refused() {
    let cases: [(&str, &[Variant], &str); 4] = [
        ("", &[("A", None)], "enum name is empty"),
        ("E", &[], "an enum needs at least 1 variant"),
        ("E", &[("A", None), ("", None)], "tags[1] is empty"),
        (
            "E",
            &[("A", None), ("A", None)],
            "tags[1] repeats the variant tag `A`",
        ),
    ];
    for (name, variants, expected) in cases {
        assert_eq!(refused(Box::new(enum_call(name, variants))), expected);
    }
}

#[test]
fn given_a_payload_that_is_not_a_closed_boundary_type_when_an_enum_is_built_then_it_is_refused() {
    let open = open_record(&[("id", &int())]);
    let cases = [
        (
            any(),
            "variant `A` payload: `any` is a command parameter type, not a boundary type",
        ),
        (
            list(&any_record()),
            "variant `A` payload holds an open record; enum payloads are closed types",
        ),
        (
            list(&open),
            "variant `A` payload holds an open record; enum payloads are closed types",
        ),
    ];
    for (payload, expected) in cases {
        assert_eq!(
            refused(Box::new(enum_call("E", &[("A", Some(&payload))]))),
            expected
        );
    }
}

#[test]
fn given_any_inside_when_an_option_is_built_then_it_is_refused() {
    let message = refused(Box::new(|out, err| unsafe {
        klisp_type_new_option(any().ptr(), out, err)
    }));
    assert_eq!(
        message,
        "option inner type: `any` is a command parameter type, not a boundary type"
    );
    let opt_open = option(&list(&any_record()));
    assert_eq!(opt_open.kind(), KLISP_TYPE_KIND_OPTION);
    assert_eq!(opt_open.text(), "(option (list {...}))");
}

#[test]
fn given_a_null_child_handle_when_a_composite_is_built_then_it_is_refused() {
    let one = int();
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_new_option(ptr::null(), out, err)
        })),
        "inner is null"
    );
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_new_list(ptr::null(), out, err)
        })),
        "element is null"
    );
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_new_map(KLISP_KEY_KIND_INT, ptr::null(), out, err)
        })),
        "value is null"
    );
    let items = [one.ptr(), ptr::null()];
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_new_tuple(items.as_ptr(), 2, out, err)
        })),
        "items[1] is null"
    );
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_new_tuple(ptr::null(), 2, out, err)
        })),
        "items is null but its length is 2"
    );
    let names = ["a".as_ptr().cast::<c_char>()];
    let nulls = [ptr::null::<klisp_type>()];
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_new_record(names.as_ptr(), [1].as_ptr(), nulls.as_ptr(), 1, out, err)
        })),
        "types[0] is null"
    );
}

#[test]
fn given_a_type_of_another_kind_when_an_accessor_reads_it_then_it_is_refused_and_outputs_cleared() {
    let ty = int();
    let mut out = ptr::dangling_mut();
    let mut error = ptr::null_mut();
    let status = unsafe { klisp_type_get_inner(ty.ptr(), &mut out, &mut error) };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    assert!(out.is_null());
    assert_eq!(
        unsafe { &*error }.message_text(),
        "expected an option type, found int"
    );
    unsafe { klisp_error_free(error) };
    let mut len = 9;
    let status = unsafe { klisp_type_get_length(ty.ptr(), &mut len, ptr::null_mut()) };
    assert_eq!((status, len), (KLISP_STATUS_INVALID_ARGUMENT, 0));
    let mut key = 9;
    let status = unsafe { klisp_type_get_key_kind(ty.ptr(), &mut key, ptr::null_mut()) };
    assert_eq!(
        (status, key),
        (KLISP_STATUS_INVALID_ARGUMENT, KLISP_KEY_KIND_INVALID)
    );
    let (mut text, mut len) = (ptr::dangling(), 9);
    let status =
        unsafe { klisp_type_get_enum_name(ty.ptr(), &mut text, &mut len, ptr::null_mut()) };
    assert_eq!(
        (status, text, len),
        (KLISP_STATUS_INVALID_ARGUMENT, ptr::null(), 0)
    );
    let mut flag = true;
    let status = unsafe { klisp_type_get_has_payload(ty.ptr(), 0, &mut flag, ptr::null_mut()) };
    assert_eq!((status, flag), (KLISP_STATUS_INVALID_ARGUMENT, false));
}

#[test]
fn given_an_index_past_the_end_when_an_indexed_accessor_reads_then_it_is_refused() {
    let tup = tuple(&[&int(), &int()]);
    let rec = record(&[("a", &int())]);
    let en = enum_type("E", &[("A", None)]);
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_get_item(tup.ptr(), 2, out, err)
        })),
        "index 2 is out of range for length 2"
    );
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_get_field(rec.ptr(), 1, out, err)
        })),
        "index 1 is out of range for length 1"
    );
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_get_payload(en.ptr(), 1, out, err)
        })),
        "index 1 is out of range for length 1"
    );
    assert_eq!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_get_payload(en.ptr(), 0, out, err)
        })),
        "variant `A` has no payload"
    );
    let (mut text, mut len) = (ptr::dangling(), 9);
    let status =
        unsafe { klisp_type_get_field_name(rec.ptr(), 1, &mut text, &mut len, ptr::null_mut()) };
    assert_eq!(
        (status, text, len),
        (KLISP_STATUS_INVALID_ARGUMENT, ptr::null(), 0)
    );
    let status = unsafe { klisp_type_get_tag(en.ptr(), 1, &mut text, &mut len, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
}

#[test]
fn given_a_null_handle_then_every_accessor_and_to_text_return_invalid_argument() {
    let null = ptr::null::<klisp_type>();
    let mut ty = ptr::dangling_mut();
    let (mut text, mut len) = (ptr::dangling(), 9);
    let (mut count, mut key, mut flag) = (9, 9, true);
    let mut string = ptr::dangling_mut();
    let e = ptr::null_mut();
    let statuses = unsafe {
        [
            klisp_type_get_inner(null, &mut ty, e),
            klisp_type_get_element(null, &mut ty, e),
            klisp_type_get_length(null, &mut count, e),
            klisp_type_get_item(null, 0, &mut ty, e),
            klisp_type_get_key_kind(null, &mut key, e),
            klisp_type_get_value(null, &mut ty, e),
            klisp_type_get_field_name(null, 0, &mut text, &mut len, e),
            klisp_type_get_field(null, 0, &mut ty, e),
            klisp_type_get_enum_name(null, &mut text, &mut len, e),
            klisp_type_get_tag(null, 0, &mut text, &mut len, e),
            klisp_type_get_has_payload(null, 0, &mut flag, e),
            klisp_type_get_payload(null, 0, &mut ty, e),
            klisp_type_to_text(null, &mut string, e),
        ]
    };
    assert!(statuses.iter().all(|s| *s == KLISP_STATUS_INVALID_ARGUMENT));
    assert!(ty.is_null() && text.is_null() && string.is_null());
    assert_eq!(
        (len, count, key, flag),
        (0, 0, KLISP_KEY_KIND_INVALID, false)
    );
}

#[test]
fn given_a_null_output_pointer_then_constructors_accessors_and_to_text_return_invalid_argument() {
    let (opt, tup, en) = (
        option(&int()),
        tuple(&[&int(), &int()]),
        enum_type("E", &[("A", None)]),
    );
    let e = ptr::null_mut();
    let n = ptr::null_mut();
    let statuses = unsafe {
        [
            klisp_type_new_int(n, e),
            klisp_type_new_any_record(n, e),
            klisp_type_new_option(opt.ptr(), n, e),
            klisp_type_new_set(KLISP_KEY_KIND_INT, n, e),
            klisp_type_get_inner(opt.ptr(), n, e),
            klisp_type_get_length(tup.ptr(), ptr::null_mut(), e),
            klisp_type_get_item(tup.ptr(), 0, n, e),
            klisp_type_get_key_kind(tup.ptr(), ptr::null_mut(), e),
            klisp_type_get_tag(en.ptr(), 0, ptr::null_mut(), ptr::null_mut(), e),
            klisp_type_get_has_payload(en.ptr(), 0, ptr::null_mut(), e),
            klisp_type_to_text(opt.ptr(), ptr::null_mut(), e),
        ]
    };
    assert!(statuses.iter().all(|s| *s == KLISP_STATUS_INVALID_ARGUMENT));
}

#[test]
fn given_a_handle_when_cloned_then_the_clone_outlives_the_original() {
    let original = list(&int());
    let clone = Ty(unsafe { klisp_type_clone(original.ptr()) });
    drop(original);
    assert_eq!(clone.text(), "(list int)");
}

#[test]
fn given_null_when_cloned_or_freed_then_nothing_happens() {
    assert!(unsafe { klisp_type_clone(ptr::null()) }.is_null());
    unsafe { klisp_type_free(ptr::null_mut()) };
}

#[test]
fn given_a_type_shared_across_threads_then_each_thread_clones_reads_and_frees_it() {
    let shared = record(&[("ids", &list(&int()))]);
    let address = shared.ptr() as usize;
    let handles: Vec<_> = (0..4)
        .map(|_| {
            thread::spawn(move || {
                let clone = Ty(unsafe { klisp_type_clone(address as *const klisp_type) });
                clone.text()
            })
        })
        .collect();
    for handle in handles {
        assert_eq!(handle.join().unwrap(), "{:ids (list int)}");
    }
}

fn boundary_matrix() -> Vec<(Ty, BoundaryType)> {
    let event = BoundaryType::enum_type(
        "Event",
        BTreeMap::from([
            ("Pending".to_string(), None),
            (
                "Signup".to_string(),
                Some(BoundaryType::record(fields(&[(
                    "email",
                    BoundaryType::Text,
                )]))),
            ),
        ]),
    );
    let user = fields(&[
        ("id", BoundaryType::Int),
        ("tags", BoundaryType::set(KeyType::Text)),
        ("score", BoundaryType::option(BoundaryType::Float)),
    ]);
    let signup = record(&[("email", &text())]);
    let event_ty = enum_type("Event", &[("Pending", None), ("Signup", Some(&signup))]);
    let user_ty = record(&[
        ("id", &int()),
        ("tags", &set(KLISP_KEY_KIND_TEXT)),
        ("score", &option(&scalar(klisp_type_new_float))),
    ]);
    vec![
        (int(), BoundaryType::Int),
        (scalar(klisp_type_new_float), BoundaryType::Float),
        (scalar(klisp_type_new_bool), BoundaryType::Bool),
        (text(), BoundaryType::Text),
        (scalar(klisp_type_new_unit), BoundaryType::Unit),
        (
            option(&list(&int())),
            BoundaryType::option(BoundaryType::list(BoundaryType::Int)),
        ),
        (
            tuple(&[&int(), &text(), &scalar(klisp_type_new_bool)]),
            BoundaryType::tuple(vec![
                BoundaryType::Int,
                BoundaryType::Text,
                BoundaryType::Bool,
            ]),
        ),
        (
            map(KLISP_KEY_KIND_BOOL, &set(KLISP_KEY_KIND_INT)),
            BoundaryType::map(KeyType::Bool, BoundaryType::set(KeyType::Int)),
        ),
        (
            list(&user_ty),
            BoundaryType::list(BoundaryType::record(user.clone())),
        ),
        (
            open_record(&[("user", &user_ty), ("event", &event_ty)]),
            BoundaryType::open_record(fields(&[
                ("user", BoundaryType::record(user)),
                ("event", event.clone()),
            ])),
        ),
        (
            option(&open_record(&[("id", &int())])),
            BoundaryType::option(BoundaryType::open_record(fields(&[(
                "id",
                BoundaryType::Int,
            )]))),
        ),
        (event_ty, event),
    ]
}

#[test]
fn given_types_built_from_c_then_their_text_matches_klisp_display_for_the_same_boundary_type() {
    for (ty, expected) in boundary_matrix() {
        assert_eq!(ty.text(), expected.to_string());
    }
}

#[test]
fn given_types_built_from_c_then_they_convert_to_and_from_the_same_boundary_type() {
    for (ty, expected) in boundary_matrix() {
        assert_eq!(ty.boundary().as_ref(), Ok(&expected));
        assert_eq!(&TypeNode::from_boundary(&expected), ty.node());
    }
}

#[test]
fn given_any_anywhere_then_the_boundary_conversion_refuses_it() {
    let cases = [
        (
            any(),
            "`any` is a command parameter type, not a boundary type",
        ),
        (
            list(&any()),
            "`any` is a command parameter type, not a boundary type",
        ),
        (
            map(KLISP_KEY_KIND_INT, &tuple(&[&int(), &any()])),
            "`any` is a command parameter type, not a boundary type",
        ),
    ];
    for (ty, expected) in cases {
        assert_eq!(ty.boundary(), Err(expected.to_string()), "{}", ty.text());
    }
    assert_eq!(
        any_record().boundary(),
        Ok(BoundaryType::open_record(BTreeMap::new()))
    );
    assert_eq!(
        record(&[("a", &int()), ("rest", &any_record())]).boundary(),
        Ok(BoundaryType::record(BTreeMap::from([
            ("a".to_string(), BoundaryType::Int),
            (
                "rest".to_string(),
                BoundaryType::open_record(BTreeMap::new()),
            ),
        ])))
    );
}

#[test]
fn given_types_built_from_c_then_the_command_conversion_matches_klisp_command_types() {
    let user = BTreeMap::from([("id".to_string(), CommandType::Scalar(BoundaryType::Int))]);
    let cases = [
        (int(), CommandType::Scalar(BoundaryType::Int)),
        (scalar(klisp_type_new_unit), CommandType::unit()),
        (any(), CommandType::Any),
        (any_record(), CommandType::any_record()),
        (
            option(&list(&text())),
            CommandType::Option(BoundaryType::list(BoundaryType::Text)),
        ),
        (list(&any()), CommandType::list(CommandType::Any)),
        (
            tuple(&[&int(), &any_record()]),
            CommandType::tuple(vec![
                CommandType::Scalar(BoundaryType::Int),
                CommandType::any_record(),
            ]),
        ),
        (
            map(KLISP_KEY_KIND_TEXT, &any()),
            CommandType::map(KeyType::Text, CommandType::Any),
        ),
        (
            set(KLISP_KEY_KIND_INT),
            CommandType::Scalar(BoundaryType::set(KeyType::Int)),
        ),
        (record(&[("id", &int())]), CommandType::record(user.clone())),
        (
            open_record(&[("id", &int())]),
            CommandType::open_record(user),
        ),
        (
            enum_type("Outcome", &[("Ok", None), ("Err", Some(&text()))]),
            CommandType::enum_type(
                "Outcome",
                BTreeMap::from([
                    ("Ok".to_string(), None),
                    ("Err".to_string(), Some(BoundaryType::Text)),
                ]),
            ),
        ),
    ];
    for (ty, expected) in cases {
        assert_eq!(ty.node().to_command(), Ok(expected), "{}", ty.text());
    }
}

#[test]
fn given_an_open_record_inside_an_option_then_the_command_conversion_refuses_what_boundary_accepts()
{
    let open = open_record(&[("id", &int())]);
    for ty in [option(&open), list(&option(&list(&open)))] {
        assert!(ty.boundary().is_ok());
        assert_eq!(
            ty.node().to_command(),
            Err("a command type cannot hold an open record inside an option".to_string())
        );
    }
}

#[test]
fn given_dyn_and_result_types_when_built_and_inspected_then_kinds_text_and_parts_match() {
    let dyn_ty = built(Box::new(|out, err| unsafe { klisp_type_new_dyn(out, err) }));
    assert_eq!(dyn_ty.kind(), KLISP_TYPE_KIND_DYN);
    assert_eq!(dyn_ty.text(), "dyn");
    assert_eq!(dyn_ty.boundary(), Ok(BoundaryType::Dyn));
    assert_eq!(
        dyn_ty.node().to_command(),
        Ok(CommandType::Scalar(BoundaryType::Dyn))
    );

    let err_ty = text();
    let res_ty = built(Box::new(|out, err| unsafe {
        klisp_type_new_result(dyn_ty.ptr(), err_ty.ptr(), out, err)
    }));
    assert_eq!(res_ty.kind(), KLISP_TYPE_KIND_RESULT);
    assert_eq!(res_ty.text(), "(result dyn text)");
    assert_eq!(
        res_ty.boundary(),
        Ok(BoundaryType::result(BoundaryType::Dyn, BoundaryType::Text))
    );
    assert_eq!(
        res_ty.node().to_command(),
        Ok(CommandType::result(
            CommandType::Scalar(BoundaryType::Dyn),
            CommandType::Scalar(BoundaryType::Text),
        ))
    );

    let ok_part = built(Box::new(|out, err| unsafe {
        klisp_type_get_result_ok(res_ty.ptr(), out, err)
    }));
    assert_eq!(ok_part.kind(), KLISP_TYPE_KIND_DYN);

    let err_part = built(Box::new(|out, err| unsafe {
        klisp_type_get_result_err(res_ty.ptr(), out, err)
    }));
    assert_eq!(err_part.kind(), KLISP_TYPE_KIND_TEXT);

    assert!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_new_result(ptr::null(), err_ty.ptr(), out, err)
        }))
        .contains("ok")
    );
    assert!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_new_result(dyn_ty.ptr(), ptr::null(), out, err)
        }))
        .contains("err")
    );
    assert!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_get_result_ok(dyn_ty.ptr(), out, err)
        }))
        .contains("result")
    );
    assert!(
        refused(Box::new(|out, err| unsafe {
            klisp_type_get_result_err(dyn_ty.ptr(), out, err)
        }))
        .contains("result")
    );
}
