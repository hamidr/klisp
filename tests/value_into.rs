use klisp::{Key, ListVal, OrdMap, OrdSet, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

fn record() -> Value {
    Value::record(BTreeMap::from([(Arc::from("age"), Value::Int(30))]))
}

#[test]
fn given_a_list_value_when_into_list_then_it_returns_the_list() {
    let list = Value::list(vec![Value::Int(1), Value::Int(2)]).into_list();

    assert_eq!(
        list.as_ref().map(ListVal::as_slice),
        Some(&[Value::Int(1), Value::Int(2)][..])
    );
}

#[test]
fn given_a_record_value_when_into_record_then_it_returns_the_fields() {
    let fields = record().into_record().expect("a record");

    assert_eq!(fields.get("age"), Some(&Value::Int(30)));
}

#[test]
fn given_a_map_value_when_into_map_then_it_returns_the_entries() {
    let map = Value::map([(Key::Int(1), Value::text("one"))]).into_map();

    assert_eq!(
        map,
        Some(OrdMap::from_iter([(Key::Int(1), Value::text("one"))]))
    );
}

#[test]
fn given_a_set_value_when_into_set_then_it_returns_the_members() {
    let set = Value::set([Key::Int(1), Key::Int(2)]).into_set();

    assert_eq!(set, Some(OrdSet::from_iter([Key::Int(1), Key::Int(2)])));
}

#[test]
fn given_a_value_of_another_kind_when_taken_as_a_list_record_map_or_set_then_each_returns_none() {
    assert!(Value::Int(1).into_list().is_none());
    assert!(Value::list(Vec::new()).into_record().is_none());
    assert!(record().into_map().is_none());
    assert!(Value::map([]).into_set().is_none());
    assert!(Value::set([]).into_list().is_none());
}

#[test]
fn given_a_record_owned_alone_when_into_record_then_the_fields_stay_owned_alone() {
    let mut fields = record().into_record().expect("a record");

    assert_eq!(Arc::strong_count(&fields), 1);
    assert!(Arc::get_mut(&mut fields).is_some());
}

#[test]
fn given_a_record_shared_with_a_clone_when_into_record_then_the_fields_stay_shared() {
    let value = record();
    let other = value.clone();

    let fields = value.into_record().expect("a record");

    assert_eq!(Arc::strong_count(&fields), 2);
    drop(other);
    assert_eq!(Arc::strong_count(&fields), 1);
}
