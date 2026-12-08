use super::*;
use crate::value_drop_tests::{on_small_stack, ONE_DEEP_VALUE_AT_A_TIME, SMALL_STACK_BYTES};
use clojure_reader::parse::{Node, NodeKind, Position, Span};
use std::sync::{Arc, MutexGuard, PoisonError};

const DEEP: usize = 100_000;

fn one_deep_at_a_time() -> MutexGuard<'static, ()> {
    ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy)]
enum Kind {
    Quote,
    List,
    Vector,
    Set,
    MapKey,
    MapVal,
}

const EVERY_KIND: &[Kind] = &[
    Kind::Quote,
    Kind::List,
    Kind::Vector,
    Kind::Set,
    Kind::MapKey,
    Kind::MapVal,
];

fn every_kind(level: usize) -> Kind {
    EVERY_KIND[level % EVERY_KIND.len()]
}

fn pos(line: u32, col: u32) -> Pos {
    Pos { line, col }
}

fn leaf_int(n: i64) -> Syntax {
    Syntax::new(SyntaxKind::Int(n), pos(1, 1))
}

fn leaf_str(s: Arc<str>) -> Syntax {
    Syntax::new(SyntaxKind::Str(s), pos(1, 1))
}

fn wrap(kind: Kind, inner: Syntax) -> Syntax {
    let p = pos(1, 1);
    match kind {
        Kind::Quote => Syntax::new(SyntaxKind::Quote(Box::new(inner)), p),
        Kind::List => Syntax::new(SyntaxKind::List(vec![inner]), p),
        Kind::Vector => Syntax::new(SyntaxKind::Vector(vec![inner]), p),
        Kind::Set => Syntax::new(SyntaxKind::Set(vec![inner]), p),
        Kind::MapKey => Syntax::new(SyntaxKind::Map(vec![(inner, leaf_int(0))]), p),
        Kind::MapVal => Syntax::new(SyntaxKind::Map(vec![(leaf_int(0), inner)]), p),
    }
}

fn nested(levels: usize, leaf: Syntax, kind_at: impl Fn(usize) -> Kind) -> Syntax {
    (0..levels).fold(leaf, |inner, level| wrap(kind_at(level), inner))
}

type KindAt = fn(usize) -> Kind;

fn deep_cases() -> Vec<KindAt> {
    vec![
        |_| Kind::Quote,
        |_| Kind::List,
        |_| Kind::Vector,
        |_| Kind::Set,
        |_| Kind::MapKey,
        |_| Kind::MapVal,
        every_kind,
    ]
}

fn syntax_forms(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Quote => ("'", ""),
        Kind::List => ("(", ")"),
        Kind::Vector => ("[", "]"),
        Kind::Set => ("#{", "}"),
        Kind::MapKey => ("{", " 0}"),
        Kind::MapVal => ("{0 ", "}"),
    }
}

fn debug_forms(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Quote => (
            "Syntax { kind: Quote(",
            "), pos: Pos { line: 1, col: 1 }, origin: User, span: None }",
        ),
        Kind::List => (
            "Syntax { kind: List([",
            "]), pos: Pos { line: 1, col: 1 }, origin: User, span: None }",
        ),
        Kind::Vector => (
            "Syntax { kind: Vector([",
            "]), pos: Pos { line: 1, col: 1 }, origin: User, span: None }",
        ),
        Kind::Set => (
            "Syntax { kind: Set([",
            "]), pos: Pos { line: 1, col: 1 }, origin: User, span: None }",
        ),
        Kind::MapKey => (
            "Syntax { kind: Map([(",
            ", Syntax { kind: Int(0), pos: Pos { line: 1, col: 1 }, origin: User, span: None })]), pos: Pos { line: 1, col: 1 }, origin: User, span: None }",
        ),
        Kind::MapVal => (
            "Syntax { kind: Map([(Syntax { kind: Int(0), pos: Pos { line: 1, col: 1 }, origin: User, span: None }, ",
            ")]), pos: Pos { line: 1, col: 1 }, origin: User, span: None }",
        ),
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
fn given_syntax_of_every_kind_nested_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed(
) {
    for kind_at in deep_cases() {
        let _guard = one_deep_at_a_time();
        let marker: Arc<str> = Arc::from("drop-leaf");
        let tree = nested(DEEP, leaf_str(Arc::clone(&marker)), kind_at);
        on_small_stack(move || drop(tree));
        assert_eq!(Arc::strong_count(&marker), 1);
    }
}

#[test]
fn given_bare_syntax_kind_nested_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed() {
    let _guard = one_deep_at_a_time();
    let marker: Arc<str> = Arc::from("bare-kind-leaf");
    let kinds = vec![
        SyntaxKind::Quote(Box::new(nested(
            DEEP,
            leaf_str(Arc::clone(&marker)),
            every_kind,
        ))),
        SyntaxKind::List(vec![nested(
            DEEP,
            leaf_str(Arc::clone(&marker)),
            every_kind,
        )]),
        SyntaxKind::Map(vec![(
            nested(DEEP, leaf_str(Arc::clone(&marker)), every_kind),
            leaf_int(0),
        )]),
    ];
    on_small_stack(move || drop(kinds));
    assert_eq!(Arc::strong_count(&marker), 1);
}

thread_local! {
    static HELD_SYNTAX_ACROSS_TEARDOWN: std::cell::RefCell<Vec<Syntax>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[test]
fn given_a_thread_local_set_before_the_drain_holding_deep_syntax_when_the_thread_exits_then_teardown_frees_them_without_overflow(
) {
    let _guard = one_deep_at_a_time();
    let marker: Arc<str> = Arc::from("tls-teardown-leaf");
    let held: Vec<Syntax> = deep_cases()
        .into_iter()
        .map(|kind_at| nested(DEEP, leaf_str(Arc::clone(&marker)), kind_at))
        .collect();

    std::thread::Builder::new()
        .stack_size(SMALL_STACK_BYTES)
        .spawn(move || {
            HELD_SYNTAX_ACROSS_TEARDOWN.with(|slot| slot.borrow_mut().push(leaf_int(0)));
            drop(Syntax::new(
                SyntaxKind::List(vec![Syntax::new(
                    SyntaxKind::List(vec![leaf_int(1)]),
                    pos(1, 1),
                )]),
                pos(1, 1),
            ));
            HELD_SYNTAX_ACROSS_TEARDOWN.with(|slot| *slot.borrow_mut() = held);
        })
        .expect("spawns a 256 KiB thread")
        .join()
        .expect("tears down without overflowing a 256 KiB stack");

    assert_eq!(Arc::strong_count(&marker), 1);
}

#[test]
fn given_syntax_of_every_kind_nested_deep_when_cloned_on_a_256_kib_thread_then_clone_preserves_structure(
) {
    for kind_at in deep_cases() {
        let _guard = one_deep_at_a_time();
        let tree = nested(DEEP, leaf_int(7), kind_at);
        let cloned = on_small_stack(|| tree.clone());
        let equal = on_small_stack(|| tree == cloned);
        assert!(equal);
        on_small_stack(move || {
            drop(tree);
            drop(cloned);
        });
    }
}

#[test]
fn given_syntax_of_every_kind_nested_deep_when_compared_for_equality_on_a_256_kib_thread_then_equal_and_differing_trees_agree(
) {
    for kind_at in deep_cases() {
        let _guard = one_deep_at_a_time();
        let a = nested(DEEP, leaf_int(1), kind_at);
        let b = nested(DEEP, leaf_int(1), kind_at);
        let c = nested(DEEP, leaf_int(2), kind_at);
        let (same, diff) = on_small_stack(|| (a == b, a == c));
        assert!(same);
        assert!(!diff);
        on_small_stack(move || {
            drop(a);
            drop(b);
            drop(c);
        });
    }
}

#[test]
fn given_syntax_of_every_kind_nested_deep_when_formatted_on_a_256_kib_thread_then_output_matches_expected(
) {
    for kind_at in deep_cases() {
        let _guard = one_deep_at_a_time();
        let tree = nested(DEEP, leaf_int(1), kind_at);
        let expected = expected_text(DEEP, kind_at, "1", syntax_forms);
        let (formatted, displayed) = on_small_stack(|| (format_syntax(&tree), tree.to_string()));
        assert!(formatted == expected);
        assert!(displayed == expected);
        on_small_stack(move || drop(tree));
    }
}

#[test]
fn given_syntax_of_every_kind_nested_deep_when_debug_formatted_on_a_256_kib_thread_then_output_matches_derive_format(
) {
    for kind_at in deep_cases() {
        let _guard = one_deep_at_a_time();
        let tree = nested(DEEP, leaf_int(1), kind_at);
        let shown = on_small_stack(|| format!("{tree:?}"));
        let leaf =
            "Syntax { kind: Int(1), pos: Pos { line: 1, col: 1 }, origin: User, span: None }";
        assert!(shown == expected_text(DEEP, kind_at, leaf, debug_forms));
        on_small_stack(move || drop(tree));
    }
}

#[test]
fn given_deep_syntax_with_nested_defsyntax_when_checked_on_a_256_kib_thread_then_it_finds_the_pos()
{
    let _guard = one_deep_at_a_time();
    let target = pos(9, 4);
    let defsyntax_form = Syntax::new(
        SyntaxKind::List(vec![Syntax::new(
            SyntaxKind::Symbol(Arc::from("defsyntax")),
            target,
        )]),
        target,
    );
    let with_def = nested(DEEP, defsyntax_form, every_kind);
    let without_def = nested(DEEP, leaf_int(1), every_kind);
    let (found, missing) = on_small_stack(|| {
        (
            with_def.contains_defsyntax(),
            without_def.contains_defsyntax(),
        )
    });
    assert_eq!(found, Some(target));
    assert_eq!(missing, None);
    on_small_stack(move || {
        drop(with_def);
        drop(without_def);
    });
}

fn reader_node<'e>(kind: NodeKind<'e>) -> Node<'e> {
    Node::no_discards(
        kind,
        Span(
            Position {
                line: 1,
                column: 1,
                ptr: 0,
            },
            Position {
                line: 1,
                column: 1,
                ptr: 0,
            },
        ),
    )
}

#[derive(Clone, Copy)]
enum NodeContainer {
    List,
    Vector,
    Set,
    MapKey,
    MapVal,
}

const NODE_CONTAINERS: &[NodeContainer] = &[
    NodeContainer::List,
    NodeContainer::Vector,
    NodeContainer::Set,
    NodeContainer::MapKey,
    NodeContainer::MapVal,
];

fn wrap_reader_node<'e>(kind: NodeContainer, inner: Node<'e>) -> Node<'e> {
    match kind {
        NodeContainer::List => reader_node(NodeKind::List(vec![inner], Vec::new())),
        NodeContainer::Vector => reader_node(NodeKind::Vector(vec![inner], Vec::new())),
        NodeContainer::Set => reader_node(NodeKind::Set(vec![inner], Vec::new())),
        NodeContainer::MapKey => reader_node(NodeKind::Map(
            vec![(inner, reader_node(NodeKind::Int(0)))],
            Vec::new(),
        )),
        NodeContainer::MapVal => reader_node(NodeKind::Map(
            vec![(reader_node(NodeKind::Int(0)), inner)],
            Vec::new(),
        )),
    }
}

fn to_syntax_kind(kind: NodeContainer) -> Kind {
    match kind {
        NodeContainer::List => Kind::List,
        NodeContainer::Vector => Kind::Vector,
        NodeContainer::Set => Kind::Set,
        NodeContainer::MapKey => Kind::MapKey,
        NodeContainer::MapVal => Kind::MapVal,
    }
}

#[test]
fn given_clojure_reader_nodes_nested_100000_deep_when_converted_with_from_node_on_a_256_kib_thread_then_every_level_is_converted_and_freed(
) {
    let _guard = one_deep_at_a_time();
    let equal = on_small_stack(|| {
        let tree = (0..DEEP).fold(reader_node(NodeKind::Int(1)), |inner, level| {
            wrap_reader_node(NODE_CONTAINERS[level % NODE_CONTAINERS.len()], inner)
        });
        let converted = from_node(&tree, &[]);
        crate::stored_text::free_nodes([tree]);
        let expected = nested(DEEP, leaf_int(1), |level| {
            to_syntax_kind(NODE_CONTAINERS[level % NODE_CONTAINERS.len()])
        });
        converted == Ok(expected)
    });
    assert!(equal);
}

#[test]
fn given_deep_reader_node_with_invalid_escape_at_leaf_when_converted_on_a_256_kib_thread_then_it_returns_err_without_overflow(
) {
    let _guard = one_deep_at_a_time();
    let is_err = on_small_stack(|| {
        let bad_leaf = reader_node(NodeKind::Str("\\q"));
        let tree = (0..DEEP).fold(bad_leaf, |inner, level| {
            wrap_reader_node(NODE_CONTAINERS[level % NODE_CONTAINERS.len()], inner)
        });
        let converted = from_node(&tree, &[]);
        crate::stored_text::free_nodes([tree]);
        converted.is_err()
    });
    assert!(is_err);
}

#[test]
fn given_syntax_variants_and_metadata_when_displayed_then_display_matches_format_syntax() {
    let sample = Syntax::new(
        SyntaxKind::List(vec![
            Syntax::new(SyntaxKind::Symbol(Arc::from("^")), pos(1, 2)),
            Syntax::new(SyntaxKind::Symbol(Arc::from("int")), pos(1, 3)),
            Syntax::new(SyntaxKind::Int(42), pos(1, 7)),
            Syntax::new(SyntaxKind::Float(3.0), pos(1, 10)),
            Syntax::new(SyntaxKind::Bool(true), pos(1, 14)),
            Syntax::new(SyntaxKind::Bool(false), pos(1, 19)),
            Syntax::new(SyntaxKind::Char(' '), pos(1, 25)),
            Syntax::new(SyntaxKind::Char('\n'), pos(1, 32)),
            Syntax::new(SyntaxKind::Char('\x01'), pos(1, 41)),
            Syntax::new(SyntaxKind::Char('a'), pos(1, 48)),
            Syntax::new(SyntaxKind::Str(Arc::from("a\"b\nc")), pos(1, 51)),
            Syntax::new(SyntaxKind::Key(Arc::from("bare")), pos(1, 59)),
            Syntax::new(SyntaxKind::Key(Arc::from(":prefixed")), pos(1, 65)),
            Syntax::new(SyntaxKind::Unit, pos(1, 75)),
            Syntax::new(SyntaxKind::Nil, pos(1, 80)),
            Syntax::new(SyntaxKind::Unsupported, pos(1, 84)),
            Syntax::new(
                SyntaxKind::Quote(Box::new(Syntax::new(
                    SyntaxKind::Quote(Box::new(leaf_int(9))),
                    pos(1, 88),
                ))),
                pos(1, 87),
            ),
            Syntax::new(SyntaxKind::Vector(vec![]), pos(1, 91)),
            Syntax::new(SyntaxKind::Set(vec![leaf_int(1), leaf_int(2)]), pos(1, 94)),
            Syntax::new(
                SyntaxKind::Map(vec![(leaf_int(1), leaf_int(2)), (leaf_int(3), leaf_int(4))]),
                pos(1, 102),
            ),
        ]),
        pos(1, 1),
    );
    let expected = "(^int 42 3.0 true false \\space \\newline \\u0001 \\a \"a\\\"b\\nc\" :bare :prefixed unit nil nil ''9 [] #{1 2} {1 2 3 4})";
    assert_eq!(sample.to_string(), expected);
    assert_eq!(format_syntax(&sample), expected);
}

#[test]
fn given_syntax_with_distinct_pos_origin_and_span_when_cloned_and_compared_then_metadata_and_equality_behave_as_specified(
) {
    let inner = Syntax {
        kind: SyntaxKind::Symbol(Arc::from("x")),
        pos: pos(3, 7),
        origin: SymbolOrigin::Prelude,
        span: Some(12..13),
    };
    let outer = Syntax {
        kind: SyntaxKind::List(vec![inner]),
        pos: pos(3, 6),
        origin: SymbolOrigin::User,
        span: Some(11..14),
    };
    let cloned = outer.clone();
    assert_eq!(cloned, outer);
    assert_eq!(cloned.pos, pos(3, 6));
    assert_eq!(cloned.origin, SymbolOrigin::User);
    assert_eq!(cloned.span(), Some(11..14));
    let SyntaxKind::List(items) = &cloned.kind else {
        panic!("expected list");
    };
    assert_eq!(items[0].pos, pos(3, 7));
    assert_eq!(items[0].origin, SymbolOrigin::Prelude);
    assert_eq!(items[0].span(), Some(12..13));

    let same_structure_different_pos = Syntax {
        kind: SyntaxKind::List(vec![Syntax {
            kind: SyntaxKind::Symbol(Arc::from("x")),
            pos: pos(99, 99),
            origin: SymbolOrigin::Prelude,
            span: None,
        }]),
        pos: pos(88, 88),
        origin: SymbolOrigin::User,
        span: None,
    };
    assert_eq!(outer, same_structure_different_pos);

    let different_origin = Syntax {
        kind: SyntaxKind::List(vec![Syntax {
            kind: SyntaxKind::Symbol(Arc::from("x")),
            pos: pos(3, 7),
            origin: SymbolOrigin::User,
            span: Some(12..13),
        }]),
        pos: pos(3, 6),
        origin: SymbolOrigin::User,
        span: Some(11..14),
    };
    assert_ne!(outer, different_origin);

    let nan_a = Syntax::new(SyntaxKind::Float(f64::NAN), pos(1, 1));
    let nan_b = Syntax::new(SyntaxKind::Float(f64::NAN), pos(1, 1));
    assert_ne!(nan_a, nan_b);
    assert_ne!(nan_a.kind, nan_b.kind);

    let cloned_kind = outer.kind.clone();
    assert_eq!(cloned_kind, outer.kind);
}

#[test]
fn given_syntax_when_pretty_debug_formatted_then_output_matches_derive_debug() {
    let sample = Syntax {
        kind: SyntaxKind::Map(vec![(
            Syntax {
                kind: SyntaxKind::Key(Arc::from(":k")),
                pos: pos(1, 2),
                origin: SymbolOrigin::User,
                span: Some(1..3),
            },
            Syntax::new(SyntaxKind::List(vec![]), pos(1, 5)),
        )]),
        pos: pos(1, 1),
        origin: SymbolOrigin::User,
        span: Some(0..8),
    };
    let expected_pretty = "\
Syntax {
    kind: Map(
        [
            (
                Syntax {
                    kind: Key(
                        \":k\",
                    ),
                    pos: Pos {
                        line: 1,
                        col: 2,
                    },
                    origin: User,
                    span: Some(
                        1..3,
                    ),
                },
                Syntax {
                    kind: List(
                        [],
                    ),
                    pos: Pos {
                        line: 1,
                        col: 5,
                    },
                    origin: User,
                    span: None,
                },
            ),
        ],
    ),
    pos: Pos {
        line: 1,
        col: 1,
    },
    origin: User,
    span: Some(
        0..8,
    ),
}";
    assert_eq!(format!("{sample:#?}"), expected_pretty);
    assert_eq!(format!("{:x?}", SyntaxKind::Int(255)), "Int(ff)");
}
