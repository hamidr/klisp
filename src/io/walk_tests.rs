use super::*;
use crate::value::Key;
use crate::value_drop_tests::{on_small_stack, ONE_DEEP_VALUE_AT_A_TIME, SMALL_STACK_BYTES};
use std::collections::BTreeMap;
use std::sync::{Arc, MutexGuard, PoisonError};

const DEEP: usize = 100_000;

fn one_deep_at_a_time() -> MutexGuard<'static, ()> {
    ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy)]
enum Kind {
    List,
    Map,
    Tuple,
    Record,
    OpenRecord,
}

const EVERY_KIND: &[Kind] = &[
    Kind::List,
    Kind::Map,
    Kind::Tuple,
    Kind::Record,
    Kind::OpenRecord,
];

fn every_kind(level: usize) -> Kind {
    EVERY_KIND[level % EVERY_KIND.len()]
}

fn wrap_cmd(kind: Kind, inner: CommandType) -> CommandType {
    match kind {
        Kind::List => CommandType::list(inner),
        Kind::Map => CommandType::map(KeyType::Int, inner),
        Kind::Tuple => CommandType::tuple(vec![inner, CommandType::Scalar(BoundaryType::Bool)]),
        Kind::Record => CommandType::record(BTreeMap::from([("a".to_string(), inner)])),
        Kind::OpenRecord => CommandType::open_record(BTreeMap::from([("a".to_string(), inner)])),
    }
}

fn wrap_value(kind: Kind, inner: Value) -> Value {
    match kind {
        Kind::List => Value::list(vec![inner]),
        Kind::Map => Value::map(imbl::OrdMap::unit(Key::Int(1), inner)),
        Kind::Tuple => Value::tuple(vec![inner, Value::Bool(true)]),
        Kind::Record => Value::record(BTreeMap::from([(Arc::from("a"), inner)])),
        Kind::OpenRecord => Value::record(BTreeMap::from([
            (Arc::from("a"), inner),
            (Arc::from("extra"), Value::Int(9)),
        ])),
    }
}

fn nested_cmd(levels: usize, leaf: CommandType, kind_at: impl Fn(usize) -> Kind) -> CommandType {
    (0..levels).fold(leaf, |inner, level| wrap_cmd(kind_at(level), inner))
}

fn nested_value(levels: usize, leaf: Value, kind_at: impl Fn(usize) -> Kind) -> Value {
    (0..levels).fold(leaf, |inner, level| wrap_value(kind_at(level), inner))
}

fn debug_forms(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::List => ("List(", ")"),
        Kind::Map => ("Map(Int, ", ")"),
        Kind::Tuple => ("Tuple([", ", Scalar(Bool)])"),
        Kind::Record => ("Record({\"a\": ", "})"),
        Kind::OpenRecord => ("OpenRecord({\"a\": ", "})"),
    }
}

fn expected_text(
    levels: usize,
    kind_at: impl Fn(usize) -> Kind,
    leaf: &str,
    forms: impl Fn(Kind) -> (&'static str, &'static str),
) -> String {
    let mut out = String::new();
    for level in (0..levels).rev() {
        out.push_str(forms(kind_at(level)).0);
    }
    out.push_str(leaf);
    for level in 0..levels {
        out.push_str(forms(kind_at(level)).1);
    }
    out
}

#[test]
fn given_command_type_of_every_kind_nested_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    let _guard = one_deep_at_a_time();
    let tree = nested_cmd(DEEP, CommandType::Scalar(BoundaryType::Int), every_kind);
    on_small_stack(move || drop(tree));
}

thread_local! {
    static HELD_CMD_ACROSS_TEARDOWN: std::cell::RefCell<Vec<CommandType>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[test]
fn given_a_thread_local_set_before_the_drain_holding_deep_command_types_when_the_thread_exits_then_teardown_frees_them_without_overflow(
) {
    let _guard = one_deep_at_a_time();
    let held = vec![nested_cmd(
        DEEP,
        CommandType::Scalar(BoundaryType::Int),
        every_kind,
    )];

    std::thread::Builder::new()
        .stack_size(SMALL_STACK_BYTES)
        .spawn(move || {
            HELD_CMD_ACROSS_TEARDOWN.with(|slot| slot.borrow_mut().push(CommandType::Any));
            drop(CommandType::list(CommandType::Scalar(BoundaryType::Int)));
            HELD_CMD_ACROSS_TEARDOWN.with(|slot| *slot.borrow_mut() = held);
        })
        .expect("spawns a 256 KiB thread")
        .join()
        .expect("tears down without overflowing a 256 KiB stack");
}

#[test]
fn given_command_type_of_every_kind_nested_deep_when_cloned_on_a_256_kib_thread_then_clone_preserves_structure(
) {
    let _guard = one_deep_at_a_time();
    let tree = nested_cmd(DEEP, CommandType::Scalar(BoundaryType::Int), every_kind);
    let cloned = on_small_stack(|| tree.clone());
    let equal = on_small_stack(|| tree == cloned);
    assert!(equal);
    on_small_stack(move || {
        drop(tree);
        drop(cloned);
    });
}

#[test]
fn given_command_type_of_every_kind_nested_deep_when_compared_for_equality_on_a_256_kib_thread_then_equal_and_differing_trees_agree(
) {
    let _guard = one_deep_at_a_time();
    let a = nested_cmd(DEEP, CommandType::Scalar(BoundaryType::Int), every_kind);
    let b = nested_cmd(DEEP, CommandType::Scalar(BoundaryType::Int), every_kind);
    let c = nested_cmd(DEEP, CommandType::Any, every_kind);
    let (same, diff) = on_small_stack(|| (a == b, a == c));
    assert!(same);
    assert!(!diff);
    on_small_stack(move || {
        drop(a);
        drop(b);
        drop(c);
    });
}

#[test]
fn given_command_type_of_every_kind_nested_deep_when_debug_formatted_on_a_256_kib_thread_then_output_matches_derive_format(
) {
    let _guard = one_deep_at_a_time();
    let tree = nested_cmd(DEEP, CommandType::Scalar(BoundaryType::Int), every_kind);
    let shown = on_small_stack(|| format!("{tree:?}"));
    assert!(shown == expected_text(DEEP, every_kind, "Scalar(Int)", debug_forms));
    on_small_stack(move || drop(tree));
}

#[test]
fn given_deep_command_type_and_value_when_matches_value_and_checks_run_on_a_256_kib_thread_then_they_succeed_without_overflow(
) {
    let _guard = one_deep_at_a_time();
    let ty = nested_cmd(DEEP, CommandType::Scalar(BoundaryType::Int), every_kind);
    let val_ok = nested_value(DEEP, Value::Int(7), every_kind);
    let val_bad = nested_value(DEEP, Value::Text(Arc::from("bad")), every_kind);

    let (ok, bad, any_ok, has_b_open, has_c_open, has_any) = on_small_stack(|| {
        (
            ty.matches_value(&val_ok),
            ty.matches_value(&val_bad),
            is_any_command_value(&val_ok),
            ty.contains_boundary_open_record(),
            ty.contains_command_open_record(),
            ty.contains_command_any(),
        )
    });
    assert!(ok);
    assert!(!bad);
    assert!(any_ok);
    assert!(!has_b_open);
    assert!(has_c_open);
    assert!(!has_any);

    on_small_stack(move || {
        drop(ty);
        drop(val_ok);
        drop(val_bad);
    });
}

fn display_forms(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::List => ("(list ", ")"),
        Kind::Map => ("(map int ", ")"),
        Kind::Tuple => ("(tuple ", " bool)"),
        Kind::Record => ("{:a ", "}"),
        Kind::OpenRecord => ("{:a ", ", ...}"),
    }
}

#[test]
fn given_command_type_of_every_kind_nested_deep_when_displayed_on_a_256_kib_thread_then_output_matches_expected(
) {
    let _guard = one_deep_at_a_time();
    let tree = nested_cmd(DEEP, CommandType::Option(BoundaryType::Int), every_kind);
    let expected = expected_text(DEEP, every_kind, "(option int)", display_forms);
    let shown = on_small_stack(|| tree.to_string());
    assert!(shown == expected);
    assert_eq!(CommandType::Any.to_string(), "any");
    assert_eq!(CommandType::any_record().to_string(), "{...}");
    on_small_stack(move || drop(tree));
}

#[test]
fn given_command_type_of_every_variant_when_debug_and_pretty_debug_formatted_then_matches_derived_debug(
) {
    #[derive(Debug)]
    #[allow(dead_code)]
    enum Mirror {
        Scalar(BoundaryType),
        Option(BoundaryType),
        Result(Box<Mirror>, Box<Mirror>),
        List(Box<Mirror>),
        Map(KeyType, Box<Mirror>),
        Tuple(Vec<Mirror>),
        Record(BTreeMap<String, Mirror>),
        OpenRecord(BTreeMap<String, Mirror>),
        Opaque(String),
        Any,
    }

    fn to_mirror(ct: &CommandType) -> Mirror {
        match ct {
            CommandType::Scalar(b) => Mirror::Scalar(b.clone()),
            CommandType::Option(b) => Mirror::Option(b.clone()),
            CommandType::Result(ok, err) => {
                Mirror::Result(Box::new(to_mirror(ok)), Box::new(to_mirror(err)))
            }
            CommandType::List(inner) => Mirror::List(Box::new(to_mirror(inner))),
            CommandType::Map(k, v) => Mirror::Map(k.clone(), Box::new(to_mirror(v))),
            CommandType::Tuple(items) => Mirror::Tuple(items.iter().map(to_mirror).collect()),
            CommandType::Record(fields) => Mirror::Record(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), to_mirror(v)))
                    .collect(),
            ),
            CommandType::OpenRecord(fields) => Mirror::OpenRecord(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), to_mirror(v)))
                    .collect(),
            ),
            CommandType::Opaque(name) => Mirror::Opaque(name.clone()),
            CommandType::Any => Mirror::Any,
        }
    }

    let sample = CommandType::record(BTreeMap::from([
        (
            "a".to_string(),
            CommandType::Scalar(BoundaryType::option(BoundaryType::Int)),
        ),
        (
            "b".to_string(),
            CommandType::Option(BoundaryType::record(BTreeMap::from([(
                "x".to_string(),
                BoundaryType::Text,
            )]))),
        ),
        ("c".to_string(), CommandType::Any),
        ("d".to_string(), CommandType::any_record()),
        (
            "e".to_string(),
            CommandType::list(CommandType::map(
                KeyType::Text,
                CommandType::tuple(vec![
                    CommandType::Scalar(BoundaryType::Bool),
                    CommandType::open_record(BTreeMap::from([(
                        "id".to_string(),
                        CommandType::Scalar(BoundaryType::Int),
                    )])),
                ]),
            )),
        ),
        ("f".to_string(), CommandType::opaque("pg/timestamptz")),
        (
            "g".to_string(),
            CommandType::map(KeyType::opaque("pg/uuid"), CommandType::opaque("Decimal")),
        ),
    ]));

    let mirror = to_mirror(&sample);
    assert_eq!(format!("{sample:?}"), format!("{mirror:?}"));
    assert_eq!(format!("{sample:#?}"), format!("{mirror:#?}"));
}
