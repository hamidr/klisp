use crate::builtins::Builtin;
use crate::value::{Callable, Func, Key, ListVal, Value};
#[cfg(feature = "pipe")]
use crate::value::{PipeHead, PipeStage, PipeVal};
use crate::value_drop_tests::{
    closure, nested, Kind, DEEP, DEEP_MAPS, ONE_DEEP_VALUE_AT_A_TIME, SMALL_STACK_BYTES,
};
use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError};

const DATA_KINDS: &[Kind] = &[
    Kind::List,
    Kind::ListTail,
    Kind::Tuple,
    Kind::Map,
    Kind::Record,
    Kind::Option,
    Kind::Variant,
];

const ARC_KINDS: &[Kind] = &[
    Kind::List,
    Kind::Tuple,
    Kind::Record,
    Kind::Option,
    Kind::Variant,
];

fn on_small_stack<T: Send>(compare: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("eq-on-256-kib".into())
            .stack_size(SMALL_STACK_BYTES)
            .spawn_scoped(scope, compare)
            .expect("spawns a 256 KiB thread")
            .join()
            .expect("compares without overflowing a 256 KiB stack")
    })
}

struct DeepTriple<T> {
    left: T,
    right: T,
    differing: T,
}

fn deep_triple<T>(build: impl Fn(Value) -> T) -> DeepTriple<T> {
    DeepTriple {
        left: build(Value::Int(1)),
        right: build(Value::Int(1)),
        differing: build(Value::Int(2)),
    }
}

fn assert_equal_and_differing_on_small_stack<T: PartialEq + Sync>(triple: &DeepTriple<T>) {
    let (equal, differ) =
        on_small_stack(|| (triple.left == triple.right, triple.left != triple.differing));
    assert!(equal, "two equal deep values compare equal");
    assert!(
        differ,
        "values differing only at the deepest leaf compare unequal"
    );
}

fn assert_deep_values_compare(levels: usize, kind_at: impl Fn(usize) -> Kind + Copy) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let triple = deep_triple(|leaf| nested(levels, leaf, kind_at));
    assert_equal_and_differing_on_small_stack(&triple);
}

#[test]
fn given_lists_nested_a_million_deep_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_values_compare(DEEP, |_| Kind::List);
}

#[test]
fn given_list_tails_nested_a_million_deep_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_values_compare(DEEP, |_| Kind::ListTail);
}

#[test]
fn given_tuples_nested_a_million_deep_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_values_compare(DEEP, |_| Kind::Tuple);
}

#[test]
fn given_maps_nested_100000_deep_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_values_compare(DEEP_MAPS, |_| Kind::Map);
}

#[test]
fn given_records_nested_a_million_deep_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_values_compare(DEEP, |_| Kind::Record);
}

#[test]
fn given_options_nested_a_million_deep_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_values_compare(DEEP, |_| Kind::Option);
}

#[test]
fn given_variants_nested_a_million_deep_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_values_compare(DEEP, |_| Kind::Variant);
}

#[test]
fn given_every_data_kind_nested_in_turn_a_million_deep_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_values_compare(DEEP, |level| DATA_KINDS[level % DATA_KINDS.len()]);
}

#[test]
fn given_list_vals_holding_a_million_deep_chain_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let triple = deep_triple(|leaf| {
        ListVal::new(vec![nested(DEEP, leaf, |level| {
            DATA_KINDS[level % DATA_KINDS.len()]
        })])
    });
    assert_equal_and_differing_on_small_stack(&triple);
}

#[test]
fn given_closures_capturing_a_million_deep_chain_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let triple = deep_triple(|leaf| {
        closure(vec![nested(DEEP, leaf, |level| {
            DATA_KINDS[level % DATA_KINDS.len()]
        })])
    });
    assert_equal_and_differing_on_small_stack(&triple);
}

/// TODO: raise to DEEP and build on the test thread once Value::heap_bytes
/// is iterative (ADR-032 T5): PipeVal::new sizes its head by recursion, so
/// the pipe is built on a large stack and a deeper chain cannot be built.
#[cfg(feature = "pipe")]
const PIPE_CHAIN_DEEP: usize = 10_000;

#[cfg(feature = "pipe")]
const PIPE_BUILD_STACK_BYTES: usize = 256 * 1024 * 1024;

#[cfg(feature = "pipe")]
fn assert_deep_pipes_compare<T: PartialEq + Send + Sync>(build: impl Fn(Value) -> T + Sync) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let triple = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(PIPE_BUILD_STACK_BYTES)
            .spawn_scoped(scope, || {
                deep_triple(|leaf| {
                    build(nested(PIPE_CHAIN_DEEP, leaf, |level| {
                        DATA_KINDS[level % DATA_KINDS.len()]
                    }))
                })
            })
            .expect("spawns a large-stack thread")
            .join()
            .expect("builds the pipes")
    });
    assert_equal_and_differing_on_small_stack(&triple);
}

#[cfg(feature = "pipe")]
#[test]
fn given_once_pipes_over_a_10000_deep_chain_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_pipes_compare(|chain| PipeVal::new(PipeHead::Once(chain)));
}

#[cfg(feature = "pipe")]
#[test]
fn given_source_pipes_with_a_10000_deep_argument_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_pipes_compare(|chain| {
        PipeVal::new(PipeHead::Source {
            name: Arc::from("rows"),
            args: vec![chain],
        })
    });
}

#[cfg(feature = "pipe")]
#[test]
fn given_scan_stages_seeded_with_a_10000_deep_chain_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_pipes_compare(|chain| {
        PipeVal::new(PipeHead::Empty).append(PipeStage::Scan {
            init: chain,
            step: closure(Vec::new()),
        })
    });
}

#[cfg(feature = "pipe")]
#[test]
fn given_merges_nested_a_million_deep_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let triple = deep_triple(|leaf| {
        (0..DEEP).fold(PipeVal::new(PipeHead::Once(leaf)), |inner, _| {
            PipeVal::new(PipeHead::Merge(vec![Arc::new(inner)]))
        })
    });
    assert_equal_and_differing_on_small_stack(&triple);
}

#[cfg(feature = "pipe")]
#[test]
fn given_merge_heads_over_a_10000_deep_chain_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    assert_deep_pipes_compare(|chain| {
        PipeHead::Merge(vec![Arc::new(PipeVal::new(PipeHead::Once(chain)))])
    });
}

#[cfg(feature = "pipe")]
#[test]
fn given_zip_heads_over_merges_nested_a_million_deep_when_compared_on_a_256_kib_thread_then_equal_and_leaf_differences_are_found(
) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let triple = deep_triple(|leaf| {
        let inner = (0..DEEP).fold(PipeVal::new(PipeHead::Once(leaf)), |inner, _| {
            PipeVal::new(PipeHead::Merge(vec![Arc::new(inner)]))
        });
        PipeHead::Zip(Arc::new(PipeVal::new(PipeHead::Empty)), Arc::new(inner))
    });
    assert_equal_and_differing_on_small_stack(&triple);
}

#[test]
fn given_a_list_of_a_million_nested_elements_when_compared_on_a_256_kib_thread_then_equal_and_last_element_differences_are_found(
) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let triple = deep_triple(|last| {
        let mut items: Vec<Value> = (0..DEEP as i64)
            .map(|n| {
                nested(3, Value::Int(n), |level| {
                    DATA_KINDS[(n as usize + level) % DATA_KINDS.len()]
                })
            })
            .collect();
        items.push(Value::some(last));
        Value::list(items)
    });
    assert_equal_and_differing_on_small_stack(&triple);
}

#[test]
fn given_a_wide_map_of_nested_values_when_compared_on_a_256_kib_thread_then_equal_and_last_entry_differences_are_found(
) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let triple = deep_triple(|last| {
        Value::map((0..DEEP_MAPS as i64).map(|n| {
            let leaf = if n + 1 == DEEP_MAPS as i64 {
                last.clone()
            } else {
                Value::Int(n)
            };
            let inner = nested(3, leaf, |level| {
                DATA_KINDS[(n as usize + level) % DATA_KINDS.len()]
            });
            (Key::Int(n), inner)
        }))
    });
    assert_equal_and_differing_on_small_stack(&triple);
}

#[test]
fn given_two_values_sharing_a_million_deep_chain_when_compared_on_a_256_kib_thread_then_they_are_equal(
) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let shared = nested(DEEP, Value::Int(1), |level| {
        ARC_KINDS[level % ARC_KINDS.len()]
    });
    let left = Value::tuple(vec![shared.clone(), Value::Int(1)]);
    let right = Value::tuple(vec![shared.clone(), Value::Int(1)]);
    let other = Value::tuple(vec![shared, Value::Int(2)]);

    let (equal, differ) = on_small_stack(|| (left == right, left != other));

    assert!(equal);
    assert!(differ);
}

#[test]
fn given_values_holding_nan_or_functions_when_compared_with_their_own_clones_then_only_maps_sharing_a_root_are_equal(
) {
    let nan_list = Value::list(vec![Value::Float(f64::NAN)]);
    let func_tuple = Value::tuple(vec![Value::Func(Func(Callable::Builtin(Builtin::Eq)))]);
    let nan_some = Value::some(Value::Float(f64::NAN));
    let nan_map = Value::map([(Key::Int(0), Value::Float(f64::NAN))]);
    let nan_map_built_apart = Value::map([(Key::Int(0), Value::Float(f64::NAN))]);

    assert_ne!(nan_list, nan_list.clone());
    assert_ne!(func_tuple, func_tuple.clone());
    assert_ne!(nan_some, nan_some.clone());
    assert_eq!(nan_map, nan_map.clone());
    assert_ne!(nan_map, nan_map_built_apart);
}

fn reference_eq(a: &Value, b: &Value) -> bool {
    let all = |x: &[Value], y: &[Value]| {
        x.len() == y.len() && x.iter().zip(y).all(|(x, y)| reference_eq(x, y))
    };
    match (a, b) {
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Char(a), Value::Char(b)) => a == b,
        (Value::Text(a), Value::Text(b)) => a == b,
        (Value::Unit, Value::Unit) => true,
        (Value::List(a), Value::List(b)) => all(a.as_slice(), b.as_slice()),
        (Value::Tuple(a), Value::Tuple(b)) => all(a, b),
        (Value::Map(a), Value::Map(b)) => {
            a.len() == b.len()
                && (a.ptr_eq(b)
                    || a.iter()
                        .zip(b.iter())
                        .all(|((ka, va), (kb, vb))| ka == kb && reference_eq(va, vb)))
        }
        (Value::Record(a), Value::Record(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|((ka, va), (kb, vb))| ka == kb && reference_eq(va, vb))
        }
        (Value::Set(a), Value::Set(b)) => a == b,
        (Value::Option(None), Value::Option(None)) => true,
        (Value::Option(Some(a)), Value::Option(Some(b))) => reference_eq(a, b),
        (Value::Variant(a), Value::Variant(b)) => {
            a.enum_name == b.enum_name
                && a.tag == b.tag
                && match (&a.payload, &b.payload) {
                    (None, None) => true,
                    (Some(a), Some(b)) => reference_eq(a, b),
                    _ => false,
                }
        }
        _ => false,
    }
}

fn scalars() -> Vec<Value> {
    vec![
        Value::Int(0),
        Value::Int(1),
        Value::Float(0.0),
        Value::Float(-0.0),
        Value::Float(1.5),
        Value::Float(f64::NAN),
        Value::Bool(true),
        Value::Bool(false),
        Value::Char('a'),
        Value::text("a"),
        Value::text("b"),
        Value::Unit,
        Value::nil(),
        Value::set([]),
        Value::set([Key::Int(1)]),
        Value::set([Key::Text(Arc::from("a"))]),
        Value::Func(Func(Callable::Builtin(Builtin::Eq))),
        Value::Func(closure(vec![Value::Int(1)])),
    ]
}

fn containers_of(items: &[Value]) -> Vec<Value> {
    let field = |name: &str| -> Arc<str> { Arc::from(name) };
    let mut out = vec![
        Value::list(Vec::new()),
        Value::tuple(Vec::new()),
        Value::map([]),
        Value::record(BTreeMap::new()),
        Value::variant("E", "T", None),
        Value::variant("E", "U", None),
        Value::variant("F", "T", None),
    ];
    for (n, x) in items.iter().enumerate() {
        let y = &items[(n + 1) % items.len()];
        out.extend([
            Value::list(vec![x.clone()]),
            Value::list(vec![x.clone(), y.clone()]),
            Value::List(ListVal::new(vec![y.clone(), x.clone()]).tail()),
            Value::tuple(vec![x.clone()]),
            Value::tuple(vec![x.clone(), y.clone()]),
            Value::map([(Key::Int(0), x.clone())]),
            Value::map([(Key::Int(1), x.clone())]),
            Value::map([(Key::Int(0), x.clone()), (Key::Int(1), y.clone())]),
            Value::record(BTreeMap::from([(field("a"), x.clone())])),
            Value::record(BTreeMap::from([(field("b"), x.clone())])),
            Value::record(BTreeMap::from([
                (field("a"), x.clone()),
                (field("b"), y.clone()),
            ])),
            Value::some(x.clone()),
            Value::variant("E", "T", Some(x.clone())),
            Value::variant("E", "U", Some(x.clone())),
        ]);
    }
    out
}

fn corpus() -> Vec<Value> {
    let scalars = scalars();
    let first = containers_of(&scalars);
    let picked: Vec<Value> = first.iter().step_by(7).cloned().collect();
    let second = containers_of(&picked);
    scalars.into_iter().chain(first).chain(second).collect()
}

#[test]
fn given_a_corpus_of_small_values_when_each_pair_is_compared_then_equality_agrees_with_the_recursive_reference(
) {
    let built = corpus();
    let built_apart = corpus();
    let clones: Vec<Value> = built.iter().map(Value::clone).collect();
    let mut compared = 0usize;
    let mut equal = 0usize;
    for a in &built {
        for b in built_apart.iter().chain(&clones) {
            let expected = reference_eq(a, b);
            assert_eq!(a == b, expected, "{a:?} == {b:?}");
            assert_eq!(a != b, !expected, "{a:?} != {b:?}");
            if let (Value::List(x), Value::List(y)) = (a, b) {
                assert_eq!(x == y, expected, "list {a:?} == {b:?}");
            }
            compared += 1;
            equal += usize::from(expected);
        }
    }
    assert!(compared > 100_000, "compared {compared} pairs");
    assert!(equal > built.len(), "found {equal} equal pairs");
}
