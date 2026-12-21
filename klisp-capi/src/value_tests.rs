use std::collections::BTreeMap;
use std::ffi::{CStr, c_char};
use std::ptr;
use std::slice;
use std::thread;

use klisp::{CallError, Key, Limits, SourceLimits, Value};

use super::*;
use crate::error::{klisp_error_free, klisp_error_get_failed_value};
use crate::status::{
    KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK, KLISP_STATUS_VALUE_TEXT_ERROR,
};
use crate::string::{klisp_string, klisp_string_free, klisp_string_get_text};
use crate::value_edn::*;
use crate::value_get::*;
use crate::value_new::*;

struct Owned(*mut klisp_value);

impl Owned {
    fn ptr(&self) -> *const klisp_value {
        self.0
    }

    fn value(&self) -> &Value {
        unsafe { &(*self.0).value }
    }

    fn kind(&self) -> klisp_value_kind {
        unsafe { klisp_value_get_kind(self.0) }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { klisp_value_free(self.0) };
    }
}

type Constructor<'a> =
    dyn FnOnce(*mut *mut klisp_value, *mut *mut klisp_error) -> klisp_status + 'a;

fn built(make: Box<Constructor<'_>>) -> Owned {
    let mut out = ptr::dangling_mut();
    let mut error = ptr::dangling_mut();
    let status = make(&mut out, &mut error);
    assert_eq!(status, KLISP_STATUS_OK, "{}", error_text(status, error));
    assert!(error.is_null());
    assert!(!out.is_null());
    Owned(out)
}

fn error_text(status: klisp_status, error: *mut klisp_error) -> String {
    if status == KLISP_STATUS_OK || error.is_null() {
        return String::new();
    }
    unsafe { &*error }.message_text().to_string()
}

fn refused_with(expected: klisp_status, make: Box<Constructor<'_>>) -> String {
    let mut out = ptr::dangling_mut();
    let mut error = ptr::null_mut();
    let status = make(&mut out, &mut error);
    assert_eq!(status, expected);
    assert!(out.is_null(), "a failed call leaves no handle");
    assert!(!error.is_null(), "a failed call reports an error");
    let message = error_text(status, error);
    unsafe { klisp_error_free(error) };
    message
}

fn refused(make: Box<Constructor<'_>>) -> String {
    refused_with(KLISP_STATUS_INVALID_ARGUMENT, make)
}

fn int(n: i64) -> Owned {
    built(Box::new(move |out, err| unsafe {
        klisp_value_new_int(n, out, err)
    }))
}

fn text(s: &str) -> Owned {
    built(Box::new(move |out, err| unsafe {
        klisp_value_new_text(s.as_ptr().cast(), s.len(), out, err)
    }))
}

fn char_value(s: &str) -> Owned {
    built(Box::new(move |out, err| unsafe {
        klisp_value_new_char(s.as_ptr().cast(), s.len(), out, err)
    }))
}

fn ptrs(items: &[&Owned]) -> Vec<*const klisp_value> {
    items.iter().map(|item| item.ptr()).collect()
}

fn list(items: &[&Owned]) -> Owned {
    let items = ptrs(items);
    built(Box::new(move |out, err| unsafe {
        klisp_value_new_list(items.as_ptr(), items.len(), out, err)
    }))
}

fn tuple(items: &[&Owned]) -> Owned {
    let items = ptrs(items);
    built(Box::new(move |out, err| unsafe {
        klisp_value_new_tuple(items.as_ptr(), items.len(), out, err)
    }))
}

fn map(keys: &[&Owned], values: &[&Owned]) -> Owned {
    let (keys, values) = (ptrs(keys), ptrs(values));
    built(Box::new(move |out, err| unsafe {
        klisp_value_new_map(keys.as_ptr(), values.as_ptr(), keys.len(), out, err)
    }))
}

fn set(items: &[&Owned]) -> Owned {
    let items = ptrs(items);
    built(Box::new(move |out, err| unsafe {
        klisp_value_new_set(items.as_ptr(), items.len(), out, err)
    }))
}

fn record(fields: &[(&str, &Owned)]) -> Owned {
    let names: Vec<*const c_char> = fields.iter().map(|(n, _)| n.as_ptr().cast()).collect();
    let lens: Vec<usize> = fields.iter().map(|(n, _)| n.len()).collect();
    let values: Vec<*const klisp_value> = fields.iter().map(|(_, v)| v.ptr()).collect();
    built(Box::new(move |out, err| unsafe {
        klisp_value_new_record(
            names.as_ptr(),
            lens.as_ptr(),
            values.as_ptr(),
            names.len(),
            out,
            err,
        )
    }))
}

fn some(inner: &Owned) -> Owned {
    built(Box::new(move |out, err| unsafe {
        klisp_value_new_some(inner.ptr(), out, err)
    }))
}

fn none() -> Owned {
    built(Box::new(|out, err| unsafe {
        klisp_value_new_none(out, err)
    }))
}

fn variant(enum_name: &str, tag: &str, payload: Option<&Owned>) -> Owned {
    let payload = payload.map_or(ptr::null(), Owned::ptr);
    built(Box::new(move |out, err| unsafe {
        klisp_value_new_variant(
            enum_name.as_ptr().cast(),
            enum_name.len(),
            tag.as_ptr().cast(),
            tag.len(),
            payload,
            out,
            err,
        )
    }))
}

fn read_text(
    value: &Owned,
    get: unsafe extern "C" fn(
        *const klisp_value,
        *mut *const c_char,
        *mut usize,
        *mut *mut klisp_error,
    ) -> klisp_status,
) -> String {
    let mut text = ptr::null();
    let mut len = usize::MAX;
    let status = unsafe { get(value.ptr(), &mut text, &mut len, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    let bytes = unsafe { slice::from_raw_parts(text.cast::<u8>(), len) };
    String::from_utf8(bytes.to_vec()).expect("UTF-8 view")
}

fn length(value: &Owned) -> usize {
    let mut len = usize::MAX;
    let status = unsafe { klisp_value_get_length(value.ptr(), &mut len, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    len
}

fn owned_out(
    get: impl FnOnce(*mut *mut klisp_value, *mut *mut klisp_error) -> klisp_status,
) -> Owned {
    built(Box::new(get))
}

fn item(value: &Owned, index: usize) -> Owned {
    owned_out(|out, err| unsafe { klisp_value_get_item(value.ptr(), index, out, err) })
}

fn entry(value: &Owned, index: usize) -> (Owned, Owned) {
    let mut key = ptr::null_mut();
    let mut val = ptr::null_mut();
    let status =
        unsafe { klisp_value_get_entry(value.ptr(), index, &mut key, &mut val, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    (Owned(key), Owned(val))
}

fn field(value: &Owned, name: &str) -> Owned {
    owned_out(|out, err| unsafe {
        klisp_value_get_field(value.ptr(), name.as_ptr().cast(), name.len(), out, err)
    })
}

fn field_name(value: &Owned, index: usize) -> String {
    let mut text = ptr::null();
    let mut len = 0;
    let status = unsafe {
        klisp_value_get_field_name(value.ptr(), index, &mut text, &mut len, ptr::null_mut())
    };
    assert_eq!(status, KLISP_STATUS_OK);
    let bytes = unsafe { slice::from_raw_parts(text.cast::<u8>(), len) };
    String::from_utf8(bytes.to_vec()).expect("UTF-8 name")
}

fn flag(
    value: &Owned,
    get: unsafe extern "C" fn(*const klisp_value, *mut bool, *mut *mut klisp_error) -> klisp_status,
) -> bool {
    let mut out = false;
    assert_eq!(
        unsafe { get(value.ptr(), &mut out, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    out
}

fn get_int(value: &Owned) -> i64 {
    let mut out = 0;
    let status = unsafe { klisp_value_get_int(value.ptr(), &mut out, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    out
}

fn to_edn(value: &Owned) -> String {
    let mut string: *mut klisp_string = ptr::null_mut();
    let status = unsafe { klisp_value_to_edn(value.ptr(), &mut string, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_OK);
    let mut text = ptr::null();
    let mut len = 0;
    assert_eq!(
        unsafe { klisp_string_get_text(string, &mut text, &mut len) },
        KLISP_STATUS_OK
    );
    let read = unsafe { slice::from_raw_parts(text.cast::<u8>(), len) }.to_vec();
    assert_eq!(unsafe { CStr::from_ptr(text) }.to_bytes(), &read[..]);
    unsafe { klisp_string_free(string) };
    String::from_utf8(read).expect("EDN is UTF-8")
}

fn from_edn(text: &str) -> Owned {
    built(Box::new(move |out, err| unsafe {
        klisp_value_from_edn(text.as_ptr().cast(), text.len(), out, err)
    }))
}

fn nested_list(depth: usize) -> Owned {
    let mut value = int(7);
    for _ in 0..depth {
        value = list(&[&value]);
    }
    value
}

#[test]
fn given_each_kind_constant_then_they_are_distinct_and_unknown_is_apart() {
    let mut kinds = vec![
        KLISP_VALUE_KIND_INVALID,
        KLISP_VALUE_KIND_INT,
        KLISP_VALUE_KIND_FLOAT,
        KLISP_VALUE_KIND_BOOL,
        KLISP_VALUE_KIND_TEXT,
        KLISP_VALUE_KIND_CHAR,
        KLISP_VALUE_KIND_UNIT,
        KLISP_VALUE_KIND_LIST,
        KLISP_VALUE_KIND_TUPLE,
        KLISP_VALUE_KIND_MAP,
        KLISP_VALUE_KIND_SET,
        KLISP_VALUE_KIND_RECORD,
        KLISP_VALUE_KIND_OPTION,
        KLISP_VALUE_KIND_VARIANT,
    ];
    assert_eq!(kinds, (0..=13).collect::<Vec<_>>());
    kinds.push(KLISP_VALUE_KIND_UNKNOWN);
    kinds.dedup();
    assert_eq!(kinds.len(), 15);
}

#[test]
fn given_a_null_handle_then_its_kind_is_invalid() {
    assert_eq!(
        unsafe { klisp_value_get_kind(ptr::null()) },
        KLISP_VALUE_KIND_INVALID
    );
}

#[test]
fn given_an_int_when_built_then_it_reads_back_with_its_kind() {
    for n in [0, -1, i64::MIN, i64::MAX] {
        let value = int(n);
        assert_eq!(value.kind(), KLISP_VALUE_KIND_INT);
        assert_eq!(get_int(&value), n);
    }
}

#[test]
fn given_a_finite_float_when_built_then_it_reads_back() {
    for x in [0.0, -2.5, f64::MAX, f64::MIN_POSITIVE] {
        let value = built(Box::new(move |out, err| unsafe {
            klisp_value_new_float(x, out, err)
        }));
        assert_eq!(value.kind(), KLISP_VALUE_KIND_FLOAT);
        let mut read = f64::NAN;
        let status = unsafe { klisp_value_get_float(value.ptr(), &mut read, ptr::null_mut()) };
        assert_eq!((status, read), (KLISP_STATUS_OK, x));
    }
}

#[test]
fn given_a_non_finite_float_when_built_then_it_is_refused() {
    for x in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let message = refused(Box::new(move |out, err| unsafe {
            klisp_value_new_float(x, out, err)
        }));
        assert_eq!(message, "float is not finite");
    }
}

#[test]
fn given_a_bool_when_built_then_it_reads_back() {
    for b in [true, false] {
        let value = built(Box::new(move |out, err| unsafe {
            klisp_value_new_bool(b, out, err)
        }));
        assert_eq!(value.kind(), KLISP_VALUE_KIND_BOOL);
        assert_eq!(flag(&value, klisp_value_get_bool), b);
    }
}

#[test]
fn given_utf8_text_when_built_then_the_borrowed_view_holds_the_same_bytes() {
    let value = text("h\u{e9}llo \u{1f600}");
    assert_eq!(value.kind(), KLISP_VALUE_KIND_TEXT);
    assert_eq!(
        read_text(&value, klisp_value_get_text),
        "h\u{e9}llo \u{1f600}"
    );
}

#[test]
fn given_a_null_pointer_with_zero_length_when_text_is_built_then_it_is_empty() {
    let value = built(Box::new(|out, err| unsafe {
        klisp_value_new_text(ptr::null(), 0, out, err)
    }));
    assert_eq!(read_text(&value, klisp_value_get_text), "");
}

#[test]
fn given_invalid_utf8_when_text_or_char_is_built_then_it_is_refused() {
    let bytes = [0x66_u8, 0xff, 0x6f];
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_new_text(bytes.as_ptr().cast(), bytes.len(), out, err)
    }));
    assert_eq!(message, "text is not valid UTF-8");
    let lone = [0xc3_u8];
    refused(Box::new(|out, err| unsafe {
        klisp_value_new_char(lone.as_ptr().cast(), lone.len(), out, err)
    }));
}

#[test]
fn given_a_null_pointer_with_a_length_when_text_is_built_then_it_is_refused() {
    refused(Box::new(|out, err| unsafe {
        klisp_value_new_text(ptr::null(), 3, out, err)
    }));
}

#[test]
fn given_one_scalar_of_any_width_when_a_char_is_built_then_its_utf8_reads_back() {
    for c in ["a", "\u{e9}", "\u{20ac}", "\u{1f600}"] {
        let value = char_value(c);
        assert_eq!(value.kind(), KLISP_VALUE_KIND_CHAR);
        assert_eq!(read_text(&value, klisp_value_get_char), c);
    }
}

#[test]
fn given_zero_or_two_scalars_when_a_char_is_built_then_it_is_refused() {
    for s in ["", "ab"] {
        let message = refused(Box::new(move |out, err| unsafe {
            klisp_value_new_char(s.as_ptr().cast(), s.len(), out, err)
        }));
        assert_eq!(
            message,
            "char text must hold exactly one Unicode scalar value"
        );
    }
}

#[test]
fn given_unit_when_built_then_its_kind_is_unit() {
    let value = built(Box::new(|out, err| unsafe {
        klisp_value_new_unit(out, err)
    }));
    assert_eq!(value.kind(), KLISP_VALUE_KIND_UNIT);
    assert_eq!(value.value(), &Value::Unit);
}

#[test]
fn given_some_when_built_then_it_is_some_and_its_inner_value_reads_back() {
    let inner = text("x");
    let value = some(&inner);
    assert_eq!(value.kind(), KLISP_VALUE_KIND_OPTION);
    assert!(flag(&value, klisp_value_get_is_some));
    let read = owned_out(|out, err| unsafe { klisp_value_get_some(value.ptr(), out, err) });
    assert_eq!(read.value(), &Value::text("x"));
}

#[test]
fn given_none_when_its_inner_value_is_read_then_it_is_refused() {
    let value = none();
    assert_eq!(value.kind(), KLISP_VALUE_KIND_OPTION);
    assert!(!flag(&value, klisp_value_get_is_some));
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_get_some(value.ptr(), out, err)
    }));
    assert_eq!(message, "option is none");
}

#[test]
fn given_a_list_when_built_then_length_and_items_read_back_in_order() {
    let (a, b, c) = (int(1), text("two"), none());
    let value = list(&[&a, &b, &c]);
    assert_eq!(value.kind(), KLISP_VALUE_KIND_LIST);
    assert_eq!(length(&value), 3);
    assert_eq!(get_int(&item(&value, 0)), 1);
    assert_eq!(item(&value, 1).value(), &Value::text("two"));
    assert_eq!(item(&value, 2).value(), &Value::nil());
}

#[test]
fn given_the_item_handles_after_a_list_is_built_then_they_stay_owned_by_the_caller() {
    let a = int(5);
    let value = list(&[&a]);
    drop(value);
    assert_eq!(get_int(&a), 5);
}

#[test]
fn given_no_items_and_a_null_array_when_a_list_is_built_then_it_is_empty() {
    let value = built(Box::new(|out, err| unsafe {
        klisp_value_new_list(ptr::null(), 0, out, err)
    }));
    assert_eq!(length(&value), 0);
}

#[test]
fn given_a_null_item_when_a_list_is_built_then_it_is_refused() {
    let a = int(1);
    let items = [a.ptr(), ptr::null()];
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_new_list(items.as_ptr(), 2, out, err)
    }));
    assert_eq!(message, "items[1] is null");
}

#[test]
fn given_an_index_past_the_end_when_an_item_is_read_then_it_is_refused() {
    let a = int(1);
    let value = list(&[&a]);
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_get_item(value.ptr(), 1, out, err)
    }));
    assert_eq!(message, "index 1 is out of range for length 1");
}

#[test]
fn given_a_tuple_when_built_then_its_items_read_back() {
    let (a, b) = (int(1), text("b"));
    let value = tuple(&[&a, &b]);
    assert_eq!(value.kind(), KLISP_VALUE_KIND_TUPLE);
    assert_eq!(length(&value), 2);
    assert_eq!(item(&value, 1).value(), &Value::text("b"));
    refused(Box::new(|out, err| unsafe {
        klisp_value_get_item(value.ptr(), 2, out, err)
    }));
}

#[test]
fn given_fewer_than_two_items_when_a_tuple_is_built_then_it_is_refused() {
    let a = int(1);
    let items = [a.ptr()];
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_new_tuple(items.as_ptr(), 1, out, err)
    }));
    assert_eq!(message, "a tuple needs at least 2 items, found 1");
}

#[test]
fn given_a_map_when_built_then_its_entries_read_back_in_key_order() {
    let (k1, k2, k3) = (text("b"), text("a"), char_value("c"));
    let (v1, v2, v3) = (int(2), int(1), int(3));
    let value = map(&[&k1, &k2, &k3], &[&v1, &v2, &v3]);
    assert_eq!(value.kind(), KLISP_VALUE_KIND_MAP);
    assert_eq!(length(&value), 3);
    let read: Vec<(Value, Value)> = (0..3)
        .map(|index| entry(&value, index))
        .map(|(k, v)| (k.value().clone(), v.value().clone()))
        .collect();
    assert_eq!(
        read,
        vec![
            (Value::Char('c'), Value::Int(3)),
            (Value::text("a"), Value::Int(1)),
            (Value::text("b"), Value::Int(2)),
        ]
    );
    let mut key = ptr::dangling_mut();
    let mut val = ptr::dangling_mut();
    let status =
        unsafe { klisp_value_get_entry(value.ptr(), 3, &mut key, &mut val, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    assert!(key.is_null() && val.is_null());
}

#[test]
fn given_a_non_scalar_key_when_a_map_is_built_then_it_is_refused() {
    let (good, bad) = (int(1), list(&[]));
    let (v1, v2) = (int(1), int(2));
    let keys = [good.ptr(), bad.ptr()];
    let values = [v1.ptr(), v2.ptr()];
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_new_map(keys.as_ptr(), values.as_ptr(), 2, out, err)
    }));
    assert_eq!(
        message,
        "keys[1] must be an int, bool, text or char, found list"
    );
}

#[test]
fn given_a_repeated_key_when_a_map_is_built_then_it_is_refused() {
    let (k1, k2) = (int(1), int(1));
    let (v1, v2) = (int(1), int(2));
    let keys = [k1.ptr(), k2.ptr()];
    let values = [v1.ptr(), v2.ptr()];
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_new_map(keys.as_ptr(), values.as_ptr(), 2, out, err)
    }));
    assert_eq!(message, "keys[1] repeats an earlier key");
}

#[test]
fn given_a_set_when_built_then_repeats_collapse_and_items_read_back_in_key_order() {
    let (a, b, c, d) = (text("z"), int(3), int(3), {
        built(Box::new(|out, err| unsafe {
            klisp_value_new_bool(true, out, err)
        }))
    });
    let value = set(&[&a, &b, &c, &d]);
    assert_eq!(value.kind(), KLISP_VALUE_KIND_SET);
    assert_eq!(length(&value), 3);
    let read: Vec<Value> = (0..3).map(|i| item(&value, i).value().clone()).collect();
    assert_eq!(
        read,
        vec![Value::Int(3), Value::Bool(true), Value::text("z")]
    );
}

#[test]
fn given_a_non_scalar_item_when_a_set_is_built_then_it_is_refused() {
    let f = built(Box::new(|out, err| unsafe {
        klisp_value_new_float(1.5, out, err)
    }));
    let items = [f.ptr()];
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_new_set(items.as_ptr(), 1, out, err)
    }));
    assert_eq!(
        message,
        "items[0] must be an int, bool, text or char, found float"
    );
}

#[test]
fn given_a_record_when_built_then_names_read_back_sorted_and_fields_by_name() {
    let (name, age) = (text("Ada"), int(36));
    let value = record(&[("name", &name), ("age", &age)]);
    assert_eq!(value.kind(), KLISP_VALUE_KIND_RECORD);
    assert_eq!(length(&value), 2);
    assert_eq!(field_name(&value, 0), "age");
    assert_eq!(field_name(&value, 1), "name");
    assert_eq!(get_int(&field(&value, "age")), 36);
    assert_eq!(field(&value, "name").value(), &Value::text("Ada"));
}

#[test]
fn given_a_missing_name_or_index_when_a_record_field_is_read_then_it_is_refused() {
    let age = int(36);
    let value = record(&[("age", &age)]);
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_get_field(value.ptr(), "nope".as_ptr().cast(), 4, out, err)
    }));
    assert_eq!(message, "record has no field `nope`");
    let mut text = ptr::dangling();
    let mut len = 9;
    let status =
        unsafe { klisp_value_get_field_name(value.ptr(), 1, &mut text, &mut len, ptr::null_mut()) };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!((text, len), (ptr::null(), 0));
}

#[test]
fn given_a_repeated_field_name_when_a_record_is_built_then_it_is_refused() {
    let (a, b) = (int(1), int(2));
    let names = ["x".as_ptr().cast::<c_char>(), "x".as_ptr().cast()];
    let lens = [1, 1];
    let values = [a.ptr(), b.ptr()];
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_new_record(names.as_ptr(), lens.as_ptr(), values.as_ptr(), 2, out, err)
    }));
    assert_eq!(message, "names[1] repeats the field name `x`");
}

#[test]
fn given_an_invalid_utf8_field_name_when_a_record_is_built_then_it_is_refused() {
    let a = int(1);
    let bad = [0xff_u8];
    let names = [bad.as_ptr().cast::<c_char>()];
    let lens = [1];
    let values = [a.ptr()];
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_new_record(names.as_ptr(), lens.as_ptr(), values.as_ptr(), 1, out, err)
    }));
    assert_eq!(message, "names[0] is not valid UTF-8");
}

#[test]
fn given_an_empty_field_name_when_a_record_is_built_then_it_is_accepted() {
    let a = int(1);
    let value = record(&[("", &a)]);
    assert_eq!(length(&value), 1);
    assert_eq!(field_name(&value, 0), "");
}

#[test]
fn given_a_null_names_lens_or_values_array_when_a_record_is_built_then_the_first_null_array_is_named()
 {
    let a = int(1);
    let bad = [0xff_u8];
    let names = [bad.as_ptr().cast::<c_char>()];
    let lens = [1];
    let values = [a.ptr()];
    let cases: [(
        *const *const c_char,
        *const usize,
        *const *const klisp_value,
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
            values.as_ptr(),
            "name_lens is null but its length is 1",
        ),
        (
            names.as_ptr(),
            lens.as_ptr(),
            ptr::null(),
            "values is null but its length is 1",
        ),
    ];
    for (names, lens, values, expected) in cases {
        let message = refused(Box::new(|out, err| unsafe {
            klisp_value_new_record(names, lens, values, 1, out, err)
        }));
        assert_eq!(message, expected);
    }
}

#[test]
fn given_a_repeated_name_before_an_invalid_one_when_a_record_is_built_then_the_repeat_is_reported()
{
    let (a, b, c) = (int(1), int(2), int(3));
    let bad = [0xff_u8];
    let names = [
        "x".as_ptr().cast::<c_char>(),
        "x".as_ptr().cast(),
        bad.as_ptr().cast(),
    ];
    let lens = [1, 1, 1];
    let values = [a.ptr(), b.ptr(), c.ptr()];
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_new_record(names.as_ptr(), lens.as_ptr(), values.as_ptr(), 3, out, err)
    }));
    assert_eq!(message, "names[1] repeats the field name `x`");
}

#[test]
fn given_a_variant_with_a_payload_when_built_then_its_parts_read_back() {
    let payload = int(42);
    let value = variant("Event", "Deleted", Some(&payload));
    assert_eq!(value.kind(), KLISP_VALUE_KIND_VARIANT);
    assert_eq!(read_text(&value, klisp_value_get_enum_name), "Event");
    assert_eq!(read_text(&value, klisp_value_get_tag), "Deleted");
    assert!(flag(&value, klisp_value_get_has_payload));
    let read = owned_out(|out, err| unsafe { klisp_value_get_payload(value.ptr(), out, err) });
    assert_eq!(get_int(&read), 42);
    assert_eq!(
        value.value(),
        &Value::variant("Event", "Deleted", Some(Value::Int(42)))
    );
}

#[test]
fn given_a_unit_variant_when_its_payload_is_read_then_it_is_refused() {
    let value = variant("Event", "Pending", None);
    assert!(!flag(&value, klisp_value_get_has_payload));
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_get_payload(value.ptr(), out, err)
    }));
    assert_eq!(message, "variant has no payload");
}

#[test]
fn given_an_empty_enum_name_or_tag_when_a_variant_is_built_then_it_is_refused() {
    for (enum_name, tag, expected) in [("", "T", "enum name is empty"), ("E", "", "tag is empty")] {
        let message = refused(Box::new(move |out, err| unsafe {
            klisp_value_new_variant(
                enum_name.as_ptr().cast(),
                enum_name.len(),
                tag.as_ptr().cast(),
                tag.len(),
                ptr::null(),
                out,
                err,
            )
        }));
        assert_eq!(message, expected);
    }
}

#[test]
fn given_a_value_of_another_kind_when_an_accessor_reads_it_then_it_is_refused_and_outputs_cleared()
{
    let value = text("x");
    let mut n = 9;
    let mut error = ptr::null_mut();
    let status = unsafe { klisp_value_get_int(value.ptr(), &mut n, &mut error) };
    assert_eq!(status, KLISP_STATUS_INVALID_ARGUMENT);
    assert_eq!(n, 0);
    assert_eq!(error_text(status, error), "expected int, found text");
    unsafe { klisp_error_free(error) };
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_get_item(value.ptr(), 0, out, err)
    }));
    assert_eq!(message, "expected list, tuple or set, found text");
    let mut len = 9;
    let status = unsafe { klisp_value_get_length(value.ptr(), &mut len, ptr::null_mut()) };
    assert_eq!((status, len), (KLISP_STATUS_INVALID_ARGUMENT, 0));
}

#[test]
fn given_a_null_handle_then_every_accessor_returns_invalid_argument() {
    let null = ptr::null();
    let mut n = 9_i64;
    let mut x = 9.0;
    let mut b = true;
    let mut len = 9;
    let mut text = ptr::dangling();
    let mut out = ptr::dangling_mut();
    let mut out2 = ptr::dangling_mut();
    let statuses = unsafe {
        [
            klisp_value_get_int(null, &mut n, ptr::null_mut()),
            klisp_value_get_float(null, &mut x, ptr::null_mut()),
            klisp_value_get_bool(null, &mut b, ptr::null_mut()),
            klisp_value_get_text(null, &mut text, &mut len, ptr::null_mut()),
            klisp_value_get_char(null, &mut text, &mut len, ptr::null_mut()),
            klisp_value_get_length(null, &mut len, ptr::null_mut()),
            klisp_value_get_item(null, 0, &mut out, ptr::null_mut()),
            klisp_value_get_entry(null, 0, &mut out, &mut out2, ptr::null_mut()),
            klisp_value_get_field_name(null, 0, &mut text, &mut len, ptr::null_mut()),
            klisp_value_get_field(null, "a".as_ptr().cast(), 1, &mut out, ptr::null_mut()),
            klisp_value_get_is_some(null, &mut b, ptr::null_mut()),
            klisp_value_get_some(null, &mut out, ptr::null_mut()),
            klisp_value_get_enum_name(null, &mut text, &mut len, ptr::null_mut()),
            klisp_value_get_tag(null, &mut text, &mut len, ptr::null_mut()),
            klisp_value_get_has_payload(null, &mut b, ptr::null_mut()),
            klisp_value_get_payload(null, &mut out, ptr::null_mut()),
            klisp_value_new_some(null, &mut out, ptr::null_mut()),
            klisp_value_to_edn(null, &mut ptr::null_mut(), ptr::null_mut()),
        ]
    };
    assert!(
        statuses
            .iter()
            .all(|status| *status == KLISP_STATUS_INVALID_ARGUMENT),
        "{statuses:?}"
    );
    assert_eq!((n, x, b, len), (0, 0.0, false, 0));
    assert!(text.is_null() && out.is_null() && out2.is_null());
}

#[test]
fn given_a_null_output_pointer_then_constructors_and_accessors_return_invalid_argument() {
    let value = int(1);
    let mut text = ptr::null();
    let mut len = 9;
    let mut key = ptr::dangling_mut();
    let mut error = ptr::null_mut();
    let statuses = unsafe {
        [
            klisp_value_new_int(1, ptr::null_mut(), &mut error),
            klisp_value_new_unit(ptr::null_mut(), ptr::null_mut()),
            klisp_value_get_int(value.ptr(), ptr::null_mut(), ptr::null_mut()),
            klisp_value_get_text(value.ptr(), ptr::null_mut(), &mut len, ptr::null_mut()),
            klisp_value_get_text(value.ptr(), &mut text, ptr::null_mut(), ptr::null_mut()),
            klisp_value_get_entry(value.ptr(), 0, &mut key, ptr::null_mut(), ptr::null_mut()),
            klisp_value_to_edn(value.ptr(), ptr::null_mut(), ptr::null_mut()),
            klisp_value_from_edn("1".as_ptr().cast(), 1, ptr::null_mut(), ptr::null_mut()),
        ]
    };
    assert!(
        statuses
            .iter()
            .all(|status| *status == KLISP_STATUS_INVALID_ARGUMENT),
        "{statuses:?}"
    );
    assert_eq!(error_text(statuses[0], error), "an output pointer is null");
    unsafe { klisp_error_free(error) };
    assert!(key.is_null());
}

#[test]
fn given_a_handle_when_cloned_then_the_clone_outlives_the_original() {
    let original = text("shared");
    let clone = Owned(unsafe { klisp_value_clone(original.ptr()) });
    drop(original);
    assert_eq!(read_text(&clone, klisp_value_get_text), "shared");
}

#[test]
fn given_null_when_cloned_or_freed_then_nothing_happens() {
    assert!(unsafe { klisp_value_clone(ptr::null()) }.is_null());
    unsafe { klisp_value_free(ptr::null_mut()) };
}

#[test]
fn given_a_value_shared_across_threads_then_each_thread_clones_reads_and_frees_it() {
    let shared = text("shared");
    let address = shared.ptr() as usize;
    let readers: Vec<_> = (0..8)
        .map(|_| {
            thread::spawn(move || {
                let handle = Owned(unsafe { klisp_value_clone(address as *const klisp_value) });
                read_text(&handle, klisp_value_get_text)
            })
        })
        .collect();
    for reader in readers {
        assert_eq!(reader.join().expect("reader thread"), "shared");
    }
}

#[test]
fn given_a_nested_value_built_from_c_when_written_and_read_back_then_it_is_equal() {
    let (n, x, flag_value, t, c) = (
        int(-3),
        built(Box::new(|out, err| unsafe {
            klisp_value_new_float(0.5, out, err)
        })),
        built(Box::new(|out, err| unsafe {
            klisp_value_new_bool(true, out, err)
        })),
        text("q\"uote\n"),
        char_value("\u{e9}"),
    );
    let unit = built(Box::new(|out, err| unsafe {
        klisp_value_new_unit(out, err)
    }));
    let pair = tuple(&[&n, &t]);
    let keys = set(&[&n, &t]);
    let lookup = map(&[&t, &n], &[&x, &flag_value]);
    let tagged = variant("Shape", "Circle", Some(&x));
    let bare = variant("Shape", "Dot", None);
    let maybe = some(&unit);
    let rec = record(&[
        ("pair", &pair),
        ("keys", &keys),
        ("lookup", &lookup),
        ("tagged", &tagged),
        ("bare", &bare),
        ("maybe", &maybe),
        ("char", &c),
        ("odd name", &n),
    ]);
    let empty = none();
    let value = list(&[&rec, &empty, &nested_list(20)]);
    let text = to_edn(&value);
    let read = from_edn(&text);
    assert_eq!(read.value(), value.value());
    assert_eq!(text, value.value().to_edn_text());
}

#[test]
fn given_a_value_nested_past_the_source_nesting_limit_when_read_with_the_default_limits_then_it_is_read()
 {
    let deep = nested_list(KLISP_DEFAULT_MAX_NESTING + 50);
    let text = to_edn(&deep);
    let read = built(Box::new(|out, err| unsafe {
        klisp_value_from_edn(text.as_ptr().cast(), text.len(), out, err)
    }));
    assert_eq!(read.value(), deep.value());
    let bounded = built(Box::new(|out, err| unsafe {
        klisp_value_from_edn_with(text.as_ptr().cast(), text.len(), text.len(), out, err)
    }));
    assert_eq!(bounded.value(), deep.value());
}

#[test]
fn given_text_longer_than_max_bytes_when_read_then_it_is_refused() {
    let message = refused_with(
        KLISP_STATUS_VALUE_TEXT_ERROR,
        Box::new(|out, err| unsafe {
            klisp_value_from_edn_with("12345".as_ptr().cast(), 5, 4, out, err)
        }),
    );
    assert_eq!(message, "value text exceeds maximum byte length");
}

#[test]
fn given_malformed_edn_when_read_then_a_value_text_error_is_returned() {
    for bad in ["(1 2", "foo", "1 2", ""] {
        refused_with(
            KLISP_STATUS_VALUE_TEXT_ERROR,
            Box::new(move |out, err| unsafe {
                klisp_value_from_edn(bad.as_ptr().cast(), bad.len(), out, err)
            }),
        );
    }
}

#[test]
fn given_invalid_utf8_edn_when_read_then_it_is_refused_as_an_invalid_argument() {
    let bytes = [b'"', 0xff, b'"'];
    let message = refused(Box::new(|out, err| unsafe {
        klisp_value_from_edn(bytes.as_ptr().cast(), bytes.len(), out, err)
    }));
    assert_eq!(message, "text is not valid UTF-8");
}

#[test]
fn given_an_empty_record_and_empty_map_when_written_and_read_back_then_they_stay_distinct() {
    let empty_rec = record(&[]);
    assert_eq!(empty_rec.kind(), KLISP_VALUE_KIND_RECORD);
    assert_eq!(to_edn(&empty_rec), "{}");
    let read_rec = from_edn(&to_edn(&empty_rec));
    assert_eq!(read_rec.kind(), KLISP_VALUE_KIND_RECORD);
    assert_eq!(length(&read_rec), 0);

    let empty_map = map(&[], &[]);
    assert_eq!(empty_map.kind(), KLISP_VALUE_KIND_MAP);
    assert_eq!(to_edn(&empty_map), "(hmap)");
    let read_map = from_edn(&to_edn(&empty_map));
    assert_eq!(read_map.kind(), KLISP_VALUE_KIND_MAP);
    assert_eq!(length(&read_map), 0);
}

#[test]
fn given_the_default_limit_constants_then_they_equal_klisp_defaults() {
    let defaults = SourceLimits::default();
    assert_eq!(KLISP_DEFAULT_MAX_SOURCE_BYTES, defaults.max_bytes);
    assert_eq!(KLISP_DEFAULT_MAX_NESTING, defaults.max_nesting);
}

#[test]
fn given_a_null_string_then_get_text_is_refused_and_free_is_a_no_op() {
    let mut text = ptr::dangling();
    let mut len = 9;
    let status = unsafe { klisp_string_get_text(ptr::null(), &mut text, &mut len) };
    assert_eq!(
        (status, text, len),
        (KLISP_STATUS_INVALID_ARGUMENT, ptr::null(), 0)
    );
    unsafe { klisp_string_free(ptr::null_mut()) };
}

fn call_error(source: &str, args: &[Value]) -> *mut klisp_error {
    let compiled = klisp::declare("f", source).expect("source compiles");
    let error = compiled
        .call(args, &Limits::unbounded(10_000))
        .result
        .expect_err("call fails");
    Box::into_raw(Box::new(klisp_error::from(error)))
}

#[test]
fn given_a_call_that_fails_with_a_value_then_the_error_yields_a_clone_of_it() {
    let error = call_error(
        "(fn [^int x] (if (< x 0) (fail {:code x :reason \"negative\"}) x))",
        &[Value::Int(-1)],
    );
    let mut out = ptr::null_mut();
    let status = unsafe { klisp_error_get_failed_value(error, &mut out) };
    unsafe { klisp_error_free(error) };
    assert_eq!(status, KLISP_STATUS_OK);
    let failed = Owned(out);
    let expected = Value::record(BTreeMap::from([
        ("code".into(), Value::Int(-1)),
        ("reason".into(), Value::text("negative")),
    ]));
    assert_eq!(failed.value(), &expected);
}

#[test]
fn given_an_error_without_a_failed_value_then_the_accessor_is_refused_and_writes_null() {
    let arity = call_error("(fn [^int x] x)", &[]);
    let diagnostic = Box::into_raw(Box::new(klisp_error::invalid_argument("x")));
    for error in [arity, diagnostic] {
        let mut out = ptr::dangling_mut();
        let status = unsafe { klisp_error_get_failed_value(error, &mut out) };
        assert_eq!(
            (status, out),
            (KLISP_STATUS_INVALID_ARGUMENT, ptr::null_mut())
        );
        unsafe { klisp_error_free(error) };
    }
}

#[test]
fn given_a_null_error_or_output_then_the_failed_value_accessor_is_refused() {
    let error = Box::into_raw(Box::new(klisp_error::from(CallError::Failed(Value::Int(
        1,
    )))));
    let mut out = ptr::dangling_mut();
    let statuses = unsafe {
        [
            klisp_error_get_failed_value(ptr::null(), &mut out),
            klisp_error_get_failed_value(error, ptr::null_mut()),
        ]
    };
    unsafe { klisp_error_free(error) };
    assert_eq!(statuses, [KLISP_STATUS_INVALID_ARGUMENT; 2]);
    assert!(out.is_null());
}

#[test]
fn given_a_key_then_it_converts_to_the_matching_value() {
    assert_eq!(key_value(&Key::Int(1)), Value::Int(1));
    assert_eq!(key_value(&Key::Bool(true)), Value::Bool(true));
    assert_eq!(key_value(&Key::Char('a')), Value::Char('a'));
    assert_eq!(key_value(&Key::Text("t".into())), Value::text("t"));
}

#[test]
fn given_values_when_heap_bytes_is_queried_then_matches_value_size_and_null_is_refused() {
    let small_text = "hi";
    let big_text = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let small = built(Box::new(move |out, err| unsafe {
        klisp_value_new_text(small_text.as_ptr().cast(), small_text.len(), out, err)
    }));
    let big = built(Box::new(move |out, err| unsafe {
        klisp_value_new_text(big_text.as_ptr().cast(), big_text.len(), out, err)
    }));
    let mut small_bytes = 0;
    let mut big_bytes = 0;
    unsafe {
        assert_eq!(
            klisp_value_get_heap_bytes(small.ptr(), &mut small_bytes, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_value_get_heap_bytes(big.ptr(), &mut big_bytes, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(small_bytes, small.value().heap_bytes());
        assert_eq!(big_bytes, big.value().heap_bytes());
        assert!(big_bytes > small_bytes);

        let mut out = 99;
        assert_eq!(
            klisp_value_get_heap_bytes(ptr::null(), &mut out, ptr::null_mut()),
            KLISP_STATUS_INVALID_ARGUMENT
        );
        assert_eq!(out, 0);
    }
}

#[test]
fn given_bytes_value_and_type_in_capi_when_constructed_inspected_and_keyed_then_round_trips() {
    use crate::build_info::{KLISP_ABI_VERSION, klisp_abi_version};
    use crate::types::{
        KLISP_KEY_KIND_BYTES, KLISP_TYPE_KIND_BYTES, klisp_type_free, klisp_type_get_kind,
    };
    use crate::types_get::klisp_type_get_key_kind;
    use crate::types_new::{
        klisp_type_new_bytes, klisp_type_new_int, klisp_type_new_map, klisp_type_new_set,
    };
    use crate::value_get::klisp_value_get_bytes;
    use crate::value_new::klisp_value_new_bytes;

    assert_eq!(KLISP_ABI_VERSION, 16);
    assert_eq!(klisp_abi_version(), 16);

    let payload = [0u8, 1, 2, 255];
    let v = built(Box::new(move |out, err| unsafe {
        klisp_value_new_bytes(payload.as_ptr(), payload.len(), out, err)
    }));
    assert_eq!(
        unsafe { klisp_value_get_kind(v.ptr()) },
        KLISP_VALUE_KIND_BYTES
    );

    let mut ptr_out = ptr::null();
    let mut len_out = 0;
    unsafe {
        assert_eq!(
            klisp_value_get_bytes(v.ptr(), &mut ptr_out, &mut len_out, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(std::slice::from_raw_parts(ptr_out, len_out), &payload);
    }

    let empty = built(Box::new(|out, err| unsafe {
        klisp_value_new_bytes(ptr::null(), 0, out, err)
    }));
    unsafe {
        assert_eq!(
            klisp_value_get_bytes(empty.ptr(), &mut ptr_out, &mut len_out, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(len_out, 0);

        let mut bad_out = ptr::null_mut();
        assert_eq!(
            klisp_value_new_bytes(ptr::null(), 4, &mut bad_out, ptr::null_mut()),
            KLISP_STATUS_INVALID_ARGUMENT
        );
        assert!(bad_out.is_null());

        let mut bty = ptr::null_mut();
        assert_eq!(
            klisp_type_new_bytes(&mut bty, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_type_get_kind(bty), KLISP_TYPE_KIND_BYTES);

        let mut ity = ptr::null_mut();
        assert_eq!(
            klisp_type_new_int(&mut ity, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut mty = ptr::null_mut();
        assert_eq!(
            klisp_type_new_map(KLISP_KEY_KIND_BYTES, ity, &mut mty, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut kk = 0;
        assert_eq!(
            klisp_type_get_key_kind(mty, &mut kk, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(kk, KLISP_KEY_KIND_BYTES);

        let mut sty = ptr::null_mut();
        assert_eq!(
            klisp_type_new_set(KLISP_KEY_KIND_BYTES, &mut sty, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_type_get_key_kind(sty, &mut kk, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(kk, KLISP_KEY_KIND_BYTES);

        klisp_type_free(sty);
        klisp_type_free(mty);
        klisp_type_free(ity);
        klisp_type_free(bty);
    }
}

#[test]
fn given_dyn_json_and_result_values_when_built_and_inspected_then_round_trip_and_errors_match() {
    let raw_json = r#"{"b":[1,true,null],"a":"hi"}"#;
    let dyn_val = built(Box::new(|out, err| unsafe {
        klisp_value_new_dyn_from_json(raw_json.as_ptr().cast(), raw_json.len(), out, err)
    }));
    assert_eq!(dyn_val.kind(), KLISP_VALUE_KIND_DYN);

    let mut out_str = ptr::null_mut();
    let mut out_err = ptr::null_mut();
    assert_eq!(
        unsafe { klisp_value_dyn_to_json(dyn_val.ptr(), &mut out_str, &mut out_err) },
        KLISP_STATUS_OK
    );
    assert!(out_err.is_null());
    let mut text_ptr = ptr::null();
    let mut text_len = 0;
    assert_eq!(
        unsafe { klisp_string_get_text(out_str, &mut text_ptr, &mut text_len) },
        KLISP_STATUS_OK
    );
    let rendered =
        unsafe { std::str::from_utf8(slice::from_raw_parts(text_ptr.cast(), text_len)) }.unwrap();
    assert_eq!(rendered, r#"{"a":"hi","b":[1,true,null]}"#);
    unsafe { klisp_string_free(out_str) };

    let bounded = built(Box::new(|out, err| unsafe {
        let s = "[[1]]";
        klisp_value_new_dyn_from_json_with(s.as_ptr().cast(), s.len(), 16, 4, out, err)
    }));
    assert_eq!(bounded.kind(), KLISP_VALUE_KIND_DYN);

    let malformed = "{bad";
    refused_with(
        KLISP_STATUS_VALUE_TEXT_ERROR,
        Box::new(|out, err| unsafe {
            klisp_value_new_dyn_from_json(malformed.as_ptr().cast(), malformed.len(), out, err)
        }),
    );
    let too_deep = "[[[1]]]";
    refused_with(
        KLISP_STATUS_VALUE_TEXT_ERROR,
        Box::new(|out, err| unsafe {
            klisp_value_new_dyn_from_json_with(
                too_deep.as_ptr().cast(),
                too_deep.len(),
                64,
                2,
                out,
                err,
            )
        }),
    );
    let too_long = "[1,2,3,4]";
    refused_with(
        KLISP_STATUS_VALUE_TEXT_ERROR,
        Box::new(|out, err| unsafe {
            klisp_value_new_dyn_from_json_with(
                too_long.as_ptr().cast(),
                too_long.len(),
                4,
                16,
                out,
                err,
            )
        }),
    );
    let invalid_utf8: [u8; 2] = [0xff, 0xfe];
    refused(Box::new(|out, err| unsafe {
        klisp_value_new_dyn_from_json(invalid_utf8.as_ptr().cast(), invalid_utf8.len(), out, err)
    }));
    refused(Box::new(|out, err| unsafe {
        klisp_value_new_dyn_from_json(ptr::null(), 3, out, err)
    }));

    let payload = int(42);
    let ok_val = built(Box::new(|out, err| unsafe {
        klisp_value_new_ok(payload.ptr(), out, err)
    }));
    assert_eq!(ok_val.kind(), KLISP_VALUE_KIND_RESULT);
    let mut is_ok = false;
    assert_eq!(
        unsafe { klisp_value_get_is_ok(ok_val.ptr(), &mut is_ok, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(is_ok);
    let ok_inner = built(Box::new(|out, err| unsafe {
        klisp_value_get_result_payload(ok_val.ptr(), out, err)
    }));
    assert_eq!(ok_inner.value(), &Value::Int(42));

    let err_payload = text("boom");
    let err_val = built(Box::new(|out, err| unsafe {
        klisp_value_new_err(err_payload.ptr(), out, err)
    }));
    assert_eq!(err_val.kind(), KLISP_VALUE_KIND_RESULT);
    is_ok = true;
    assert_eq!(
        unsafe { klisp_value_get_is_ok(err_val.ptr(), &mut is_ok, ptr::null_mut()) },
        KLISP_STATUS_OK
    );
    assert!(!is_ok);
    let err_inner = built(Box::new(|out, err| unsafe {
        klisp_value_get_result_payload(err_val.ptr(), out, err)
    }));
    assert_eq!(err_inner.value(), &Value::text("boom"));

    let mut bad_str = ptr::dangling_mut();
    assert_eq!(
        unsafe { klisp_value_dyn_to_json(payload.ptr(), &mut bad_str, ptr::null_mut()) },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(bad_str.is_null());
    let mut bad_bool = true;
    assert_eq!(
        unsafe { klisp_value_get_is_ok(payload.ptr(), &mut bad_bool, ptr::null_mut()) },
        KLISP_STATUS_INVALID_ARGUMENT
    );
    assert!(!bad_bool);
    refused(Box::new(|out, err| unsafe {
        klisp_value_get_result_payload(payload.ptr(), out, err)
    }));
    refused(Box::new(|out, err| unsafe {
        klisp_value_new_ok(ptr::null(), out, err)
    }));
    refused(Box::new(|out, err| unsafe {
        klisp_value_new_err(ptr::null(), out, err)
    }));
}
