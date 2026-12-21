use super::*;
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
    ScriptOpaque,
    Option,
    List,
    Tuple,
    Map,
    Record,
    OpenRecord,
    Enum,
    Pipe,
}

const EVERY_KIND: &[Kind] = &[
    Kind::ScriptOpaque,
    Kind::Option,
    Kind::List,
    Kind::Tuple,
    Kind::Map,
    Kind::Record,
    Kind::OpenRecord,
    Kind::Enum,
    Kind::Pipe,
];

const DISPLAY_KINDS: &[Kind] = &[
    Kind::Option,
    Kind::List,
    Kind::Tuple,
    Kind::Map,
    Kind::Record,
    Kind::OpenRecord,
    Kind::Pipe,
];

const MATCH_KINDS: &[Kind] = &[
    Kind::ScriptOpaque,
    Kind::Option,
    Kind::List,
    Kind::Tuple,
    Kind::Map,
    Kind::Record,
    Kind::OpenRecord,
    Kind::Enum,
];

fn every_kind(level: usize) -> Kind {
    EVERY_KIND[level % EVERY_KIND.len()]
}

fn display_kind(level: usize) -> Kind {
    DISPLAY_KINDS[level % DISPLAY_KINDS.len()]
}

fn match_kind(level: usize) -> Kind {
    MATCH_KINDS[level % MATCH_KINDS.len()]
}

fn wrap_type(kind: Kind, inner: BoundaryType) -> BoundaryType {
    match kind {
        Kind::ScriptOpaque => BoundaryType::script_opaque("Wrap", inner),
        Kind::Option => BoundaryType::option(inner),
        Kind::List => BoundaryType::list(inner),
        Kind::Tuple => BoundaryType::tuple(vec![inner, BoundaryType::Bool]),
        Kind::Map => BoundaryType::map(KeyType::Int, inner),
        Kind::Record => BoundaryType::record(BTreeMap::from([("a".to_string(), inner)])),
        Kind::OpenRecord => BoundaryType::open_record(BTreeMap::from([("a".to_string(), inner)])),
        Kind::Enum => {
            BoundaryType::enum_type("E", BTreeMap::from([("V".to_string(), Some(inner))]))
        }
        Kind::Pipe => BoundaryType::pipe(inner),
    }
}

fn wrap_value(kind: Kind, inner: Value) -> Value {
    match kind {
        Kind::ScriptOpaque => Value::variant("Wrap", "Wrap", Some(inner)),
        Kind::Option => Value::some(inner),
        Kind::List => Value::list(vec![inner]),
        Kind::Tuple => Value::tuple(vec![inner, Value::Bool(true)]),
        Kind::Map => Value::map(imbl::OrdMap::unit(Key::Int(1), inner)),
        Kind::Record => Value::record(BTreeMap::from([(Arc::from("a"), inner)])),
        Kind::OpenRecord => Value::record(BTreeMap::from([
            (Arc::from("a"), inner),
            (Arc::from("extra"), Value::Int(9)),
        ])),
        Kind::Enum => Value::variant("E", "V", Some(inner)),
        Kind::Pipe => unreachable!("pipe value not used in match_kind"),
    }
}

fn nested_type(levels: usize, leaf: BoundaryType, kind_at: impl Fn(usize) -> Kind) -> BoundaryType {
    (0..levels).fold(leaf, |inner, level| wrap_type(kind_at(level), inner))
}

fn nested_value(levels: usize, leaf: Value, kind_at: impl Fn(usize) -> Kind) -> Value {
    (0..levels).fold(leaf, |inner, level| wrap_value(kind_at(level), inner))
}

fn display_forms(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::ScriptOpaque => ("Wrap", ""),
        Kind::Option => ("(option ", ")"),
        Kind::List => ("(list ", ")"),
        Kind::Tuple => ("(tuple ", " bool)"),
        Kind::Map => ("(map int ", ")"),
        Kind::Record => ("{:a ", "}"),
        Kind::OpenRecord => ("{:a ", ", ...}"),
        Kind::Enum => ("E", ""),
        Kind::Pipe => ("(pipe ", ")"),
    }
}

fn debug_forms(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::ScriptOpaque => ("ScriptOpaque { name: \"Wrap\", inner: ", " }"),
        Kind::Option => ("Option(", ")"),
        Kind::List => ("List(", ")"),
        Kind::Tuple => ("Tuple([", ", Bool])"),
        Kind::Map => ("Map(Int, ", ")"),
        Kind::Record => ("Record({\"a\": ", "})"),
        Kind::OpenRecord => ("OpenRecord({\"a\": ", "})"),
        Kind::Enum => ("Enum { name: \"E\", variants: {\"V\": Some(", ")} }"),
        Kind::Pipe => ("Pipe(", ")"),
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
fn given_boundary_type_of_every_kind_nested_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    let _guard = one_deep_at_a_time();
    let tree = nested_type(DEEP, BoundaryType::Int, every_kind);
    on_small_stack(move || drop(tree));
}

thread_local! {
    static HELD_BOUNDARY_ACROSS_TEARDOWN: std::cell::RefCell<Vec<BoundaryType>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[test]
fn given_a_thread_local_set_before_the_drain_holding_deep_boundary_types_when_the_thread_exits_then_teardown_frees_them_without_overflow(
) {
    let _guard = one_deep_at_a_time();
    let held = vec![nested_type(DEEP, BoundaryType::Int, every_kind)];

    std::thread::Builder::new()
        .stack_size(SMALL_STACK_BYTES)
        .spawn(move || {
            HELD_BOUNDARY_ACROSS_TEARDOWN.with(|slot| slot.borrow_mut().push(BoundaryType::Int));
            drop(BoundaryType::list(BoundaryType::option(BoundaryType::Int)));
            HELD_BOUNDARY_ACROSS_TEARDOWN.with(|slot| *slot.borrow_mut() = held);
        })
        .expect("spawns a 256 KiB thread")
        .join()
        .expect("tears down without overflowing a 256 KiB stack");
}

#[test]
fn given_boundary_type_of_every_kind_nested_deep_when_cloned_on_a_256_kib_thread_then_clone_preserves_structure(
) {
    let _guard = one_deep_at_a_time();
    let tree = nested_type(DEEP, BoundaryType::Int, every_kind);
    let cloned = on_small_stack(|| tree.clone());
    let equal = on_small_stack(|| tree == cloned);
    assert!(equal);
    on_small_stack(move || {
        drop(tree);
        drop(cloned);
    });
}

#[test]
fn given_boundary_type_of_every_kind_nested_deep_when_compared_for_equality_on_a_256_kib_thread_then_equal_and_differing_trees_agree(
) {
    let _guard = one_deep_at_a_time();
    let a = nested_type(DEEP, BoundaryType::Int, every_kind);
    let b = nested_type(DEEP, BoundaryType::Int, every_kind);
    let c = nested_type(DEEP, BoundaryType::Text, every_kind);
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
fn given_boundary_type_of_every_kind_nested_deep_when_displayed_on_a_256_kib_thread_then_output_matches_expected(
) {
    let _guard = one_deep_at_a_time();
    let tree = nested_type(DEEP, BoundaryType::Int, display_kind);
    let expected = expected_text(DEEP, display_kind, "int", display_forms);
    let shown = on_small_stack(|| tree.to_string());
    assert!(shown == expected);
    on_small_stack(move || drop(tree));
}

#[test]
fn given_boundary_type_of_every_kind_nested_deep_when_debug_formatted_on_a_256_kib_thread_then_output_matches_derive_format(
) {
    let _guard = one_deep_at_a_time();
    let tree = nested_type(DEEP, BoundaryType::Int, every_kind);
    let shown = on_small_stack(|| format!("{tree:?}"));
    assert!(shown == expected_text(DEEP, every_kind, "Int", debug_forms));
    on_small_stack(move || drop(tree));
}

#[test]
fn given_deep_boundary_type_and_value_when_matches_value_and_predicates_run_on_a_256_kib_thread_then_they_succeed_without_overflow(
) {
    let _guard = one_deep_at_a_time();
    let ty = nested_type(DEEP, BoundaryType::Int, match_kind);
    let val_ok = nested_value(DEEP, Value::Int(42), match_kind);
    let val_bad = nested_value(DEEP, Value::Text(Arc::from("nope")), match_kind);

    let (ok, bad, boundary_ok, has_open, has_pipe) = on_small_stack(|| {
        (
            ty.matches_value(&val_ok),
            ty.matches_value(&val_bad),
            is_boundary_value(&val_ok),
            ty.contains_open_record(),
            ty.contains_pipe(),
        )
    });
    assert!(ok);
    assert!(!bad);
    assert!(boundary_ok);
    assert!(has_open);
    assert!(!has_pipe);

    on_small_stack(move || {
        drop(ty);
        drop(val_ok);
        drop(val_bad);
    });
}

#[test]
fn given_boundary_type_of_every_variant_when_debug_and_pretty_debug_formatted_then_matches_derived_debug(
) {
    #[derive(Debug)]
    #[allow(dead_code)]
    enum Mirror {
        Int,
        Float,
        Bool,
        Text,
        Bytes,
        Dyn,
        Unit,
        Opaque(String),
        ScriptOpaque {
            name: String,
            inner: Box<Mirror>,
        },
        Option(Box<Mirror>),
        Result(Box<Mirror>, Box<Mirror>),
        List(Box<Mirror>),
        Tuple(Vec<Mirror>),
        Map(KeyType, Box<Mirror>),
        Set(KeyType),
        Record(BTreeMap<String, Mirror>),
        OpenRecord(BTreeMap<String, Mirror>),
        Enum {
            name: String,
            variants: BTreeMap<String, Option<Mirror>>,
        },
        Pipe(Box<Mirror>),
    }

    fn to_mirror(bt: &BoundaryType) -> Mirror {
        match bt {
            BoundaryType::Int => Mirror::Int,
            BoundaryType::Float => Mirror::Float,
            BoundaryType::Bool => Mirror::Bool,
            BoundaryType::Text => Mirror::Text,
            BoundaryType::Bytes => Mirror::Bytes,
            BoundaryType::Dyn => Mirror::Dyn,
            BoundaryType::Unit => Mirror::Unit,
            BoundaryType::Opaque(name) => Mirror::Opaque(name.clone()),
            BoundaryType::ScriptOpaque { name, inner } => Mirror::ScriptOpaque {
                name: name.clone(),
                inner: Box::new(to_mirror(inner)),
            },
            BoundaryType::Option(inner) => Mirror::Option(Box::new(to_mirror(inner))),
            BoundaryType::Result(ok, err) => {
                Mirror::Result(Box::new(to_mirror(ok)), Box::new(to_mirror(err)))
            }
            BoundaryType::List(inner) => Mirror::List(Box::new(to_mirror(inner))),
            BoundaryType::Tuple(items) => Mirror::Tuple(items.iter().map(to_mirror).collect()),
            BoundaryType::Map(k, v) => Mirror::Map(k.clone(), Box::new(to_mirror(v))),
            BoundaryType::Set(k) => Mirror::Set(k.clone()),
            BoundaryType::Record(fields) => Mirror::Record(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), to_mirror(v)))
                    .collect(),
            ),
            BoundaryType::OpenRecord(fields) => Mirror::OpenRecord(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), to_mirror(v)))
                    .collect(),
            ),
            BoundaryType::Enum { name, variants } => Mirror::Enum {
                name: name.clone(),
                variants: variants
                    .iter()
                    .map(|(k, v)| (k.clone(), v.as_ref().map(to_mirror)))
                    .collect(),
            },
            BoundaryType::Pipe(inner) => Mirror::Pipe(Box::new(to_mirror(inner))),
        }
    }

    let sample = BoundaryType::record(BTreeMap::from([
        ("a".to_string(), BoundaryType::Int),
        ("b".to_string(), BoundaryType::Float),
        ("c".to_string(), BoundaryType::Bool),
        ("d".to_string(), BoundaryType::Text),
        ("e".to_string(), BoundaryType::Unit),
        ("f".to_string(), BoundaryType::set(KeyType::Text)),
        ("g".to_string(), BoundaryType::tuple(vec![])),
        ("h".to_string(), BoundaryType::record(BTreeMap::new())),
        (
            "i".to_string(),
            BoundaryType::open_record(BTreeMap::from([(
                "k".to_string(),
                BoundaryType::map(
                    KeyType::Bool,
                    BoundaryType::enum_type(
                        "Ev",
                        BTreeMap::from([
                            ("Empty".to_string(), None),
                            (
                                "Full".to_string(),
                                Some(BoundaryType::option(BoundaryType::list(BoundaryType::Int))),
                            ),
                        ]),
                    ),
                ),
            )])),
        ),
        ("j".to_string(), BoundaryType::pipe(BoundaryType::Text)),
        ("k".to_string(), BoundaryType::opaque("pg/timestamptz")),
        (
            "l".to_string(),
            BoundaryType::set(KeyType::opaque("pg/uuid")),
        ),
        (
            "m".to_string(),
            BoundaryType::script_opaque("Email", BoundaryType::Text),
        ),
        (
            "n".to_string(),
            BoundaryType::set(KeyType::script_opaque("Email", KeyType::Text)),
        ),
        (
            "o".to_string(),
            BoundaryType::set(KeyType::enum_type(
                "Prio",
                BTreeMap::from([
                    ("Low".to_string(), None),
                    ("Num".to_string(), Some(KeyType::Int)),
                ]),
            )),
        ),
    ]));

    let mirror = to_mirror(&sample);
    assert_eq!(format!("{sample:?}"), format!("{mirror:?}"));
    assert_eq!(format!("{sample:#?}"), format!("{mirror:#?}"));
}

#[test]
fn given_key_type_of_every_kind_nested_deep_when_operated_on_256_kib_thread_then_no_stack_overflow()
{
    let _guard = one_deep_at_a_time();
    const KEY_DEEP: usize = 20_000;
    let build = |leaf: KeyType| {
        let mut cur = leaf;
        for level in 0..KEY_DEEP {
            if level % 2 == 0 {
                cur = KeyType::script_opaque("Wrap", cur);
            } else {
                cur = KeyType::enum_type("E", BTreeMap::from([("V".to_string(), Some(cur))]));
            }
        }
        cur
    };
    let build_key = |leaf: Key| {
        let mut cur = leaf;
        for level in 0..KEY_DEEP {
            if level % 2 == 0 {
                cur = Key::variant("Wrap", "Wrap", Some(cur));
            } else {
                cur = Key::variant("E", "V", Some(cur));
            }
        }
        cur
    };

    let a = build(KeyType::Int);
    let b = build(KeyType::Text);
    let k_ok = build_key(Key::Int(1));
    let k_bad = build_key(Key::Text("x".into()));

    let cloned = on_small_stack(|| a.clone());
    let (same, diff, ord, disp, dbg, ok, bad) = on_small_stack(|| {
        (
            a == cloned,
            a == b,
            a.cmp(&b),
            a.to_string(),
            format!("{a:?}"),
            a.matches_key(&k_ok),
            a.matches_key(&k_bad),
        )
    });
    assert!(same);
    assert!(!diff);
    assert_eq!(ord, std::cmp::Ordering::Less);
    assert_eq!(disp, "E");
    assert!(dbg.starts_with("Enum { name: \"E\""));
    assert!(ok);
    assert!(!bad);

    on_small_stack(move || {
        drop(a);
        drop(b);
        drop(cloned);
        drop(k_ok);
        drop(k_bad);
    });
}
