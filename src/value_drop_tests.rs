use crate::value::{Callable, Func, Key, ListVal, Value};
#[cfg(feature = "pipe")]
use crate::value::{PipeHead, PipeStage, PipeVal};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

pub(crate) const SMALL_STACK_BYTES: usize = 256 * 1024;
pub(crate) const DEEP: usize = 1_000_000;
pub(crate) const DEEP_MAPS: usize = 100_000;

pub(crate) static ONE_DEEP_VALUE_AT_A_TIME: Mutex<()> = Mutex::new(());

pub(crate) fn on_small_stack<T: Send>(walk: impl FnOnce() -> T + Send) -> T {
    on_stack(SMALL_STACK_BYTES, walk)
}

pub(crate) fn on_stack<T: Send>(bytes: usize, walk: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name(format!("walk-on-{}-kib", bytes / 1024))
            .stack_size(bytes)
            .spawn_scoped(scope, walk)
            .expect("spawns a walk thread")
            .join()
            .expect("walks without overflowing its stack")
    })
}

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    List,
    ListTail,
    Tuple,
    Map,
    Record,
    Option,
    Variant,
    Closure,
    #[cfg(feature = "pipe")]
    PipeOnce,
    #[cfg(feature = "pipe")]
    PipeStage,
    #[cfg(feature = "pipe")]
    PipeMerge,
    #[cfg(feature = "pipe")]
    PipeZip,
    #[cfg(feature = "pipe")]
    PipeSource,
    #[cfg(feature = "pipe")]
    PipeIterate,
    #[cfg(feature = "pipe")]
    PipeUnfold,
    #[cfg(feature = "pipe")]
    PipeScan,
}

const EVERY_KIND: &[Kind] = &[
    Kind::List,
    Kind::ListTail,
    Kind::Tuple,
    Kind::Map,
    Kind::Record,
    Kind::Option,
    Kind::Variant,
    Kind::Closure,
    #[cfg(feature = "pipe")]
    Kind::PipeOnce,
    #[cfg(feature = "pipe")]
    Kind::PipeStage,
    #[cfg(feature = "pipe")]
    Kind::PipeMerge,
    #[cfg(feature = "pipe")]
    Kind::PipeZip,
    #[cfg(feature = "pipe")]
    Kind::PipeSource,
    #[cfg(feature = "pipe")]
    Kind::PipeIterate,
    #[cfg(feature = "pipe")]
    Kind::PipeUnfold,
    #[cfg(feature = "pipe")]
    Kind::PipeScan,
];

struct Names {
    field: Arc<str>,
    enum_name: Arc<str>,
    tag: Arc<str>,
}

pub(crate) fn closure(captures: Vec<Value>) -> Func {
    Func(Callable::Closure {
        chunk_id: 0,
        captures: Arc::new(captures),
    })
}

fn wrap(kind: Kind, inner: Value, names: &Names) -> Value {
    match kind {
        Kind::List => Value::list(vec![inner]),
        Kind::ListTail => Value::List(ListVal::new(vec![Value::Int(0), inner]).tail()),
        Kind::Tuple => Value::tuple(vec![Value::Int(0), inner]),
        Kind::Map => Value::map([(Key::Int(0), inner)]),
        Kind::Record => Value::record(BTreeMap::from([(names.field.clone(), inner)])),
        Kind::Option => Value::some(inner),
        Kind::Variant => Value::variant(names.enum_name.clone(), names.tag.clone(), Some(inner)),
        Kind::Closure => Value::Func(closure(vec![inner])),
        #[cfg(feature = "pipe")]
        Kind::PipeOnce => Value::pipe(PipeVal::new(PipeHead::Once(inner))),
        #[cfg(feature = "pipe")]
        Kind::PipeStage => {
            Value::pipe(PipeVal::new(PipeHead::Empty).append(PipeStage::Map(closure(vec![inner]))))
        }
        #[cfg(feature = "pipe")]
        Kind::PipeMerge => {
            let once = PipeVal::new(PipeHead::Once(inner));
            let other = PipeVal::new(PipeHead::Empty);
            Value::pipe(PipeVal::new(PipeHead::Merge(vec![
                Arc::new(once),
                Arc::new(other),
            ])))
        }
        #[cfg(feature = "pipe")]
        Kind::PipeZip => Value::pipe(PipeVal::new(PipeHead::Zip(
            Arc::new(PipeVal::new(PipeHead::Empty)),
            Arc::new(PipeVal::new(PipeHead::Once(inner))),
        ))),
        #[cfg(feature = "pipe")]
        Kind::PipeSource => Value::pipe(PipeVal::new(PipeHead::Source {
            name: names.field.clone(),
            args: vec![Value::Int(0), inner],
        })),
        #[cfg(feature = "pipe")]
        Kind::PipeIterate => Value::pipe(PipeVal::new(PipeHead::Iterate {
            init: inner,
            step: closure(Vec::new()),
        })),
        #[cfg(feature = "pipe")]
        Kind::PipeUnfold => Value::pipe(PipeVal::new(PipeHead::Unfold {
            seed: Value::Int(0),
            step: closure(vec![inner]),
        })),
        #[cfg(feature = "pipe")]
        Kind::PipeScan => Value::pipe(PipeVal::new(PipeHead::Empty).append(PipeStage::Scan {
            init: inner,
            step: closure(Vec::new()),
        })),
    }
}

pub(crate) fn nested(levels: usize, leaf: Value, kind_at: impl Fn(usize) -> Kind) -> Value {
    let names = Names {
        field: Arc::from("next"),
        enum_name: Arc::from("Wrap"),
        tag: Arc::from("Next"),
    };
    (0..levels).fold(leaf, |inner, level| wrap(kind_at(level), inner, &names))
}

fn drop_on_small_stack(value: Value) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    std::thread::Builder::new()
        .name("drop-on-256-kib".into())
        .stack_size(SMALL_STACK_BYTES)
        .spawn(move || drop(value))
        .expect("spawns a 256 KiB thread")
        .join()
        .expect("drops without overflowing a 256 KiB stack");
}

fn marker() -> Arc<str> {
    Arc::from("leaf")
}

fn assert_nested_value_frees_every_level(kind: Kind, levels: usize) {
    let leaf = marker();
    let value = nested(levels, Value::Text(leaf.clone()), |_| kind);
    assert_eq!(Arc::strong_count(&leaf), 2);

    drop_on_small_stack(value);

    assert_eq!(Arc::strong_count(&leaf), 1, "the innermost level was freed");
}

#[test]
fn given_a_list_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed() {
    assert_nested_value_frees_every_level(Kind::List, DEEP);
}

#[test]
fn given_a_list_tail_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::ListTail, DEEP);
}

#[test]
fn given_a_tuple_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed()
{
    assert_nested_value_frees_every_level(Kind::Tuple, DEEP);
}

#[test]
fn given_a_map_nested_100000_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed() {
    assert_nested_value_frees_every_level(Kind::Map, DEEP_MAPS);
}

#[test]
fn given_a_record_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed()
{
    assert_nested_value_frees_every_level(Kind::Record, DEEP);
}

#[test]
fn given_an_option_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::Option, DEEP);
}

#[test]
fn given_a_variant_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::Variant, DEEP);
}

#[test]
fn given_closures_capturing_closures_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::Closure, DEEP);
}

#[cfg(feature = "pipe")]
#[test]
fn given_once_pipes_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::PipeOnce, DEEP);
}

#[cfg(feature = "pipe")]
#[test]
fn given_pipe_stages_capturing_pipes_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::PipeStage, DEEP);
}

#[cfg(feature = "pipe")]
#[test]
fn given_merge_pipes_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::PipeMerge, DEEP);
}

#[cfg(feature = "pipe")]
#[test]
fn given_zip_pipes_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::PipeZip, DEEP);
}

#[cfg(feature = "pipe")]
#[test]
fn given_source_pipe_args_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::PipeSource, DEEP);
}

#[cfg(feature = "pipe")]
#[test]
fn given_iterate_pipe_seeds_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::PipeIterate, DEEP);
}

#[cfg(feature = "pipe")]
#[test]
fn given_unfold_steps_capturing_pipes_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::PipeUnfold, DEEP);
}

#[cfg(feature = "pipe")]
#[test]
fn given_scan_stage_seeds_nested_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    assert_nested_value_frees_every_level(Kind::PipeScan, DEEP);
}

thread_local! {
    static HELD_ACROSS_TEARDOWN: std::cell::RefCell<Vec<Value>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[test]
fn given_a_thread_local_set_before_the_drain_holding_deep_values_of_every_kind_when_the_thread_exits_then_teardown_frees_them_without_overflow(
) {
    let leaf = marker();
    let mut held: Vec<Value> = EVERY_KIND
        .iter()
        .map(|&kind| nested(DEEP_MAPS, Value::Text(leaf.clone()), |_| kind))
        .collect();
    held.push(nested(DEEP_MAPS, Value::Text(leaf.clone()), |level| {
        EVERY_KIND[level % EVERY_KIND.len()]
    }));
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    std::thread::Builder::new()
        .stack_size(SMALL_STACK_BYTES)
        .spawn(move || {
            HELD_ACROSS_TEARDOWN.with(|slot| slot.borrow_mut().push(Value::Int(0)));
            drop(Value::list(vec![Value::list(vec![Value::Int(1)])]));
            HELD_ACROSS_TEARDOWN.with(|slot| *slot.borrow_mut() = held);
        })
        .expect("spawns a 256 KiB thread")
        .join()
        .expect("tears down without overflowing a 256 KiB stack");

    assert_eq!(Arc::strong_count(&leaf), 1);
}

#[test]
fn given_every_kind_nested_in_turn_a_million_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    let leaf = marker();
    let value = nested(DEEP, Value::Text(leaf.clone()), |level| {
        EVERY_KIND[level % EVERY_KIND.len()]
    });

    drop_on_small_stack(value);

    assert_eq!(Arc::strong_count(&leaf), 1);
}

#[test]
fn given_a_func_outside_any_value_capturing_a_million_deep_chain_when_dropped_on_a_256_kib_thread_then_the_chain_is_freed(
) {
    let leaf = marker();
    let func = closure(vec![nested(DEEP, Value::Text(leaf.clone()), |level| {
        EVERY_KIND[level % EVERY_KIND.len()]
    })]);
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    std::thread::Builder::new()
        .stack_size(SMALL_STACK_BYTES)
        .spawn(move || drop(func))
        .expect("spawns a 256 KiB thread")
        .join()
        .expect("drops without overflowing a 256 KiB stack");

    assert_eq!(Arc::strong_count(&leaf), 1);
}

#[test]
fn given_a_list_of_a_million_nested_elements_when_dropped_on_a_256_kib_thread_then_every_element_is_freed(
) {
    let leaf = marker();
    let items = (0..DEEP)
        .map(|n| match n % 3 {
            0 => Value::some(Value::Text(leaf.clone())),
            1 => Value::list(vec![Value::tuple(vec![Value::Text(leaf.clone())])]),
            _ => Value::Text(leaf.clone()),
        })
        .collect();
    let value = Value::list(items);

    drop_on_small_stack(value);

    assert_eq!(Arc::strong_count(&leaf), 1);
}

#[test]
fn given_a_wide_map_of_nested_values_when_dropped_on_a_256_kib_thread_then_every_entry_is_freed() {
    let leaf = marker();
    let value = Value::map((0..DEEP_MAPS as i64).map(|n| {
        let inner = nested(3, Value::Text(leaf.clone()), |level| {
            EVERY_KIND[(n as usize + level) % EVERY_KIND.len()]
        });
        (Key::Int(n), inner)
    }));

    drop_on_small_stack(value);

    assert_eq!(Arc::strong_count(&leaf), 1);
}

#[test]
fn given_a_deep_chain_shared_by_two_owners_when_the_first_is_dropped_then_the_chain_lives_and_the_second_drop_frees_it(
) {
    let leaf = marker();
    let shared = nested(DEEP, Value::Text(leaf.clone()), |level| {
        EVERY_KIND[level % EVERY_KIND.len()]
    });
    let first = Value::tuple(vec![shared.clone(), Value::Int(1)]);
    let second = Value::list(vec![shared]);

    drop_on_small_stack(first);
    assert_eq!(
        Arc::strong_count(&leaf),
        2,
        "the second owner keeps the chain"
    );
    let Value::List(list) = &second else {
        panic!("the second owner is a list");
    };
    assert_eq!(list.len(), 1);

    drop_on_small_stack(second);
    assert_eq!(Arc::strong_count(&leaf), 1);
}

#[test]
fn given_maps_sharing_nodes_when_each_is_dropped_then_shared_entries_live_until_the_last_map() {
    let leaf = marker();
    let deep = nested(DEEP_MAPS, Value::Text(leaf.clone()), |_| Kind::Map);
    let base: imbl::OrdMap<Key, Value> = (0..64).map(|n| (Key::Int(n), Value::Int(n))).collect();
    let first = Value::Map(base.update(Key::Int(1000), deep));
    let Value::Map(first_map) = &first else {
        panic!("a map");
    };
    let second = Value::Map(first_map.update(Key::Int(1001), Value::Int(0)));

    drop_on_small_stack(first);
    assert_eq!(
        Arc::strong_count(&leaf),
        2,
        "the second map keeps the entry"
    );

    drop_on_small_stack(second);
    assert_eq!(Arc::strong_count(&leaf), 1);
}

#[test]
fn given_a_deep_chain_shared_by_two_threads_when_both_owners_drop_at_once_then_neither_overflows_and_it_is_freed(
) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for _ in 0..4 {
        let leaf = marker();
        let shared = nested(DEEP / 10, Value::Text(leaf.clone()), |level| {
            EVERY_KIND[level % EVERY_KIND.len()]
        });
        let owners = [Value::list(vec![shared.clone()]), Value::some(shared)];
        let start = Arc::new(std::sync::Barrier::new(owners.len()));
        let threads: Vec<_> = owners
            .into_iter()
            .map(|owner| {
                let start = Arc::clone(&start);
                std::thread::Builder::new()
                    .stack_size(SMALL_STACK_BYTES)
                    .spawn(move || {
                        start.wait();
                        drop(owner);
                    })
                    .expect("spawns a 256 KiB thread")
            })
            .collect();
        for thread in threads {
            thread
                .join()
                .expect("drops without overflowing a 256 KiB stack");
        }
        assert_eq!(Arc::strong_count(&leaf), 1);
    }
}

#[test]
fn given_large_imbl_btree_and_sort_when_run_on_a_256_kib_thread_then_logarithmic_recursion_does_not_overflow(
) {
    let _one_at_a_time = ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    std::thread::Builder::new()
        .stack_size(SMALL_STACK_BYTES)
        .spawn(|| {
            let mut map = imbl::OrdMap::new();
            for i in 0..20_000i64 {
                map.insert(Key::Int(i), Value::Int(i));
            }
            for i in (0..20_000i64).step_by(2) {
                map.remove(&Key::Int(i));
            }
            assert_eq!(map.len(), 10_000);
            drop(map);

            let mut set = imbl::OrdSet::new();
            for i in 0..20_000i64 {
                set.insert(Key::Int(i));
            }
            for i in (0..20_000i64).step_by(2) {
                set.remove(&Key::Int(i));
            }
            assert_eq!(set.len(), 10_000);
            drop(set);

            let mut record: BTreeMap<Arc<str>, Value> = BTreeMap::new();
            for i in 0..5_000usize {
                record.insert(Arc::from(format!("f{i}")), Value::Int(i as i64));
            }
            let cloned = record.clone();
            assert_eq!(cloned.len(), 5_000);
            drop(cloned);
            drop(record);

            let mut items: Vec<(String, usize)> = (0..20_000usize)
                .map(|i| (format!("k{:05}", (i * 7919) % 20_000), i))
                .collect();
            items.sort_by(|a, b| a.0.cmp(&b.0));
            assert!(items.windows(2).all(|w| w[0].0 <= w[1].0));
        })
        .expect("spawns a 256 KiB thread")
        .join()
        .expect("std-log operations finish within a 256 KiB stack");
}
