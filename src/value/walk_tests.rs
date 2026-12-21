use super::*;
use crate::edn_codec::{decode_record_key, decode_tuple_items, decode_variant_parts, unescape_str};
use crate::value_drop_tests::closure;
use crate::value_drop_tests::{
    nested, on_small_stack, on_stack, Kind, DEEP, DEEP_MAPS, ONE_DEEP_VALUE_AT_A_TIME,
};
use crate::value_eq_tests::corpus;
use crate::ValueTextError;
use clojure_reader::parse::{parse, Node, NodeKind, SourceReader, Span};
use std::sync::{MutexGuard, PoisonError};

const DATA_KINDS: &[Kind] = &[
    Kind::List,
    Kind::ListTail,
    Kind::Tuple,
    Kind::Map,
    Kind::Record,
    Kind::Option,
    Kind::Variant,
];

const REFERENCE_STACK_BYTES: usize = 64 * 1024 * 1024;
const PRETTY_DEEP: usize = 250;

fn one_deep_value_at_a_time() -> MutexGuard<'static, ()> {
    ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

struct Forms {
    display: (&'static str, &'static str),
    debug: (&'static str, &'static str),
    edn: (&'static str, &'static str),
    heap_bytes: usize,
}

fn forms(kind: Kind) -> Forms {
    let word = std::mem::size_of::<Value>();
    match kind {
        Kind::List => Forms {
            display: ("[", "]"),
            debug: ("List(ListVal { buf: [", "], off: 0 })"),
            edn: ("[", "]"),
            heap_bytes: word,
        },
        Kind::ListTail => Forms {
            display: ("[", "]"),
            debug: ("List(ListVal { buf: [Int(0), ", "], off: 1 })"),
            edn: ("[", "]"),
            heap_bytes: word,
        },
        Kind::Tuple => Forms {
            display: ("(tuple 0 ", ")"),
            debug: ("Tuple([Int(0), ", "])"),
            edn: ("(tuple 0 ", ")"),
            heap_bytes: 2 * word,
        },
        Kind::Map => Forms {
            display: ("{0 ", "}"),
            debug: ("Map({Int(0): ", "})"),
            edn: ("(hmap 0 ", ")"),
            heap_bytes: 2 * word,
        },
        Kind::Record => Forms {
            display: ("{:next ", "}"),
            debug: ("Record({\"next\": ", "})"),
            edn: ("{:next ", "}"),
            heap_bytes: 2 * word + "next".len(),
        },
        Kind::Option => Forms {
            display: ("(some ", ")"),
            debug: ("Option(Some(", "))"),
            edn: ("(some ", ")"),
            heap_bytes: word,
        },
        Kind::Variant => Forms {
            display: ("(Wrap/Next ", ")"),
            debug: (
                "Variant(VariantVal { enum_name: \"Wrap\", tag: \"Next\", ordinal: 0, payload: Some(",
                ") })",
            ),
            edn: ("(variant \"Wrap\" \"Next\" ", ")"),
            heap_bytes: "Wrap".len() + "Next".len() + word,
        },
        _ => unreachable!("only data kinds nest in these walks"),
    }
}

fn expected_text(
    levels: usize,
    kind_at: impl Fn(usize) -> Kind,
    leaf: &str,
    form: impl Fn(&Forms) -> (&'static str, &'static str),
) -> String {
    let mut out = String::new();
    for level in (0..levels).rev() {
        out.push_str(form(&forms(kind_at(level))).0);
    }
    out.push_str(leaf);
    for level in 0..levels {
        out.push_str(form(&forms(kind_at(level))).1);
    }
    out
}

fn every_data_kind(level: usize) -> Kind {
    DATA_KINDS[level % DATA_KINDS.len()]
}

type KindAt = fn(usize) -> Kind;

fn deep_cases() -> Vec<(usize, KindAt)> {
    vec![
        (DEEP, |_| Kind::List),
        (DEEP, |_| Kind::ListTail),
        (DEEP, |_| Kind::Tuple),
        (DEEP_MAPS, |_| Kind::Map),
        (DEEP, |_| Kind::Record),
        (DEEP, |_| Kind::Option),
        (DEEP, |_| Kind::Variant),
        (DEEP, every_data_kind),
    ]
}

#[test]
fn given_values_of_every_kind_nested_a_million_deep_when_displayed_on_a_256_kib_thread_then_the_text_nests_every_level(
) {
    for (levels, kind_at) in deep_cases() {
        let _one_at_a_time = one_deep_value_at_a_time();
        let value = nested(levels, Value::Int(1), kind_at);
        let shown = on_small_stack(|| value.to_string());
        assert!(shown == expected_text(levels, kind_at, "1", |f| f.display));
        on_small_stack(move || drop(value));
    }
}

#[test]
fn given_values_of_every_kind_nested_a_million_deep_when_debug_formatted_on_a_256_kib_thread_then_the_text_nests_every_level(
) {
    for (levels, kind_at) in deep_cases() {
        let _one_at_a_time = one_deep_value_at_a_time();
        let value = nested(levels, Value::Int(1), kind_at);
        let shown = on_small_stack(|| format!("{value:?}"));
        assert!(shown == expected_text(levels, kind_at, "Int(1)", |f| f.debug));
        on_small_stack(move || drop(value));
    }
}

#[test]
fn given_values_of_every_kind_nested_a_million_deep_when_written_as_edn_text_on_a_256_kib_thread_then_the_text_nests_every_level(
) {
    for (levels, kind_at) in deep_cases() {
        let _one_at_a_time = one_deep_value_at_a_time();
        let value = nested(levels, Value::Int(1), kind_at);
        let text = on_small_stack(|| value.to_edn_text());
        assert!(text == expected_text(levels, kind_at, "1", |f| f.edn));
        on_small_stack(move || drop(value));
    }
}

#[test]
fn given_values_of_every_kind_nested_a_million_deep_when_sized_on_a_256_kib_thread_then_every_level_is_counted(
) {
    for (levels, kind_at) in deep_cases() {
        let _one_at_a_time = one_deep_value_at_a_time();
        let value = nested(levels, Value::text("leaf"), kind_at);
        let expected = (0..levels)
            .map(|level| forms(kind_at(level)).heap_bytes)
            .sum::<usize>()
            + "leaf".len();
        let bytes = on_small_stack(|| value.heap_bytes());
        assert_eq!(bytes, expected);
        on_small_stack(move || drop(value));
    }
}

fn node<'e>(kind: NodeKind<'e>) -> Node<'e> {
    Node::no_discards(kind, Span::default())
}

fn record_node_chain(levels: usize) -> Node<'static> {
    (0..levels).fold(node(NodeKind::Int(1)), |inner, _| {
        node(NodeKind::Map(
            vec![(node(NodeKind::Key(":next")), inner)],
            Vec::new(),
        ))
    })
}

fn map_node_chain(levels: usize) -> Node<'static> {
    (0..levels).fold(node(NodeKind::Int(1)), |inner, _| {
        node(NodeKind::List(
            vec![
                node(NodeKind::Symbol("hmap")),
                node(NodeKind::Int(0)),
                inner,
            ],
            Vec::new(),
        ))
    })
}

#[test]
fn given_record_and_map_nodes_nested_100000_deep_when_decoded_and_freed_on_a_256_kib_thread_then_every_level_is_read(
) {
    let _one_at_a_time = one_deep_value_at_a_time();
    for (chain, kind) in [
        (
            record_node_chain as fn(usize) -> Node<'static>,
            Kind::Record,
        ),
        (map_node_chain, Kind::Map),
    ] {
        let equal = on_small_stack(move || {
            let tree = chain(DEEP_MAPS);
            let decoded = crate::edn_codec::decode_value(&tree);
            crate::stored_text::free_nodes([tree]);
            decoded == Ok(nested(DEEP_MAPS, Value::Int(1), |_| kind))
        });
        assert!(equal);
    }
}

#[test]
fn given_pipes_over_a_million_deep_chain_when_built_and_sized_on_a_256_kib_thread_then_every_level_is_counted(
) {
    let _one_at_a_time = one_deep_value_at_a_time();
    let word = std::mem::size_of::<Value>();
    let chain_bytes = DEEP * word;
    type BuildPipe = fn(Value) -> PipeVal;
    let cases: [(BuildPipe, usize); 4] = [
        (|chain| PipeVal::new(PipeHead::Once(chain)), word),
        (
            |chain| {
                PipeVal::new(PipeHead::Source {
                    name: Arc::from("rows"),
                    args: vec![chain],
                })
            },
            word + "rows".len() + word,
        ),
        (
            |chain| {
                PipeVal::new(PipeHead::Iterate {
                    init: chain,
                    step: closure(Vec::new()),
                })
            },
            2 * word,
        ),
        (
            |chain| {
                PipeVal::new(PipeHead::Empty).append(PipeStage::Scan {
                    init: chain,
                    step: closure(Vec::new()),
                })
            },
            word + 3 * word,
        ),
    ];
    for (build, overhead) in cases {
        let bytes = on_small_stack(move || {
            let pipe = Value::pipe(build(nested(DEEP, Value::Int(1), |_| Kind::List)));
            pipe.heap_bytes()
        });
        assert_eq!(bytes, overhead + chain_bytes);
    }
}

#[test]
fn given_a_value_nested_250_deep_when_pretty_debug_formatted_on_a_256_kib_thread_then_it_matches_the_derived_format(
) {
    let _one_at_a_time = one_deep_value_at_a_time();
    let value = nested(PRETTY_DEEP, Value::Int(1), every_data_kind);
    let expected = on_stack(REFERENCE_STACK_BYTES, || format!("{:#?}", Old(&value)));
    let shown = on_small_stack(|| format!("{value:#?}"));
    assert!(shown == expected);
}

#[test]
fn given_a_corpus_of_small_values_when_displayed_then_the_text_matches_the_recursive_display() {
    for value in corpus() {
        assert_eq!(value.to_string(), OldDisplay(&value).to_string());
        assert_eq!(
            format!("{value:>40}"),
            format!("{:>40}", OldDisplay(&value))
        );
    }
}

#[test]
fn given_a_corpus_of_small_values_when_debug_formatted_then_the_text_matches_the_derived_debug() {
    for value in corpus() {
        assert_same_debug(&value, &Old(&value));
    }
    let list = ListVal::new(vec![Value::Int(1), Value::text("a")]);
    assert_same_debug(&list, &OldList(&list));
    let tail = list.tail();
    assert_same_debug(&tail, &OldList(&tail));
    let variant = VariantVal {
        enum_name: Arc::from("E"),
        tag: Arc::from("T"),
        ordinal: 0,
        payload: Some(Value::Int(1)),
    };
    assert_same_debug(&variant, &OldVariant(&variant));
}

#[test]
fn given_values_inside_a_derived_debug_container_when_pretty_formatted_then_their_lines_indent_with_the_container(
) {
    let values: Vec<Value> = corpus().into_iter().step_by(11).collect();
    let old: Vec<Old<'_>> = values.iter().map(Old).collect();
    assert_eq!(format!("{values:#?}"), format!("{old:#?}"));
    assert_eq!(format!("{values:?}"), format!("{old:?}"));
}

fn assert_same_debug(value: &dyn fmt::Debug, old: &dyn fmt::Debug) {
    assert_eq!(format!("{value:?}"), format!("{old:?}"));
    assert_eq!(format!("{value:#?}"), format!("{old:#?}"));
    assert_eq!(format!("{value:>7?}"), format!("{old:>7?}"));
    assert_eq!(format!("{value:#08.2?}"), format!("{old:#08.2?}"));
}

#[test]
fn given_a_corpus_of_small_values_when_sized_then_heap_bytes_matches_the_recursive_sizing() {
    for value in corpus() {
        assert_eq!(value.heap_bytes(), old_heap_bytes(&value), "{value:?}");
    }
}

#[test]
fn given_a_corpus_of_small_values_when_written_as_edn_text_then_the_text_matches_the_recursive_writer(
) {
    for value in corpus() {
        let mut old = String::new();
        old_write_value(&mut old, &value);
        assert_eq!(value.to_edn_text(), old);
    }
}

fn decode_texts() -> Vec<String> {
    let mut texts: Vec<String> = corpus()
        .iter()
        .map(|value| {
            let mut out = String::new();
            old_write_value(&mut out, value);
            out
        })
        .collect();
    texts.extend(
        [
            "{:a 1 :a 2 :b foo}",
            "{:a 1 :a [foo]}",
            "{:a [1 foo] :a 2}",
            "{:a 1 2 3}",
            "{:a 1 2 [foo]}",
            "{1 2 :a 3}",
            "{0 [foo] :a 1}",
            "{0 1 :a [foo]}",
            "{[1] 2}",
            "{[foo] 2}",
            "{1 foo}",
            "{1 2 1 3}",
            "#{[1]}",
            "#{1 foo}",
            "#{[foo] 1}",
            "(tuple 1)",
            "(tuple 1 foo)",
            "(tuple [foo] 1 2)",
            "(variant \"E\")",
            "(variant \"\" \"T\")",
            "(variant \"E\" \"T\" foo)",
            "(variant \"E\" 1 2)",
            r#"(variant "E\q" "T")"#,
            r#"(variant "E\b" "T")"#,
            r#"[1 "a\u0041" foo]"#,
            r#"{:a "x\f"}"#,
            "(some)",
            "(some 1 2)",
            "(some [1 (some foo)])",
            "(foo 1)",
            "()",
            "[1 foo]",
            "[[1] [2 (tuple 3)]]",
            "#klisp/key \"a\"",
            "{#klisp/key \"a b\" 1 :c [2]}",
            "{#klisp/key \"a\" 1 #klisp/key \"a\" 2}",
            "{#klisp/key 1 2}",
            "\"bad\\q\"",
            "[\"ok\" \"bad\\q\"]",
            ":kw",
            "sym",
            "nil",
            "unit",
            "\\a",
            "1.5",
            "1/2",
            "#{}",
            "{}",
            "[]",
        ]
        .map(String::from),
    );
    texts
}

#[test]
fn given_a_corpus_of_value_texts_when_read_then_values_and_errors_match_the_recursive_decoder() {
    for text in decode_texts() {
        let mut reader = SourceReader::new(&text);
        let Ok(tree) = parse(&mut reader) else {
            let read = Value::from_edn_text(&text);
            assert!(matches!(read, Err(ValueTextError::Parse(_))), "{text}");
            continue;
        };
        let expected = old_decode_value(&tree);
        assert_eq!(crate::edn_codec::decode_value(&tree), expected, "{text}");
        let read = Value::from_edn_text(&text);
        if crate::stored_text::read_stored_form(&text).is_err() {
            assert!(matches!(read, Err(ValueTextError::Parse(_))), "{text}");
            continue;
        }
        assert_eq!(
            read,
            expected.map_err(ValueTextError::InvalidFormat),
            "{text}"
        );
    }
}

struct OldDisplay<'a>(&'a Value);

fn old_write_char(f: &mut fmt::Formatter<'_>, c: char) -> fmt::Result {
    match c {
        ' ' => f.write_str("\\space"),
        '\n' => f.write_str("\\newline"),
        '\t' => f.write_str("\\tab"),
        c => write!(f, "\\{c}"),
    }
}

impl fmt::Display for OldDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let show = |v| OldDisplay(v);
        match self.0 {
            Value::Int(n) => write!(f, "{n}"),
            Value::Float(x) => {
                if x.fract() == 0.0 && x.abs() < 1e15 {
                    write!(f, "{x:.1}")
                } else {
                    write!(f, "{x}")
                }
            }
            Value::Bool(b) => write!(f, "{b}"),
            Value::Text(s) => write!(f, "{s:?}"),
            Value::Char(c) => old_write_char(f, *c),
            Value::Unit => f.write_str("unit"),
            Value::List(l) => {
                f.write_str("[")?;
                for (i, v) in l.as_slice().iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{}", show(v))?;
                }
                f.write_str("]")
            }
            Value::Tuple(items) => {
                if items.is_empty() {
                    return f.write_str("(tuple)");
                }
                f.write_str("(tuple ")?;
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{}", show(v))?;
                }
                f.write_str(")")
            }
            Value::Map(m) => {
                f.write_str("{")?;
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{k} {}", show(v))?;
                }
                f.write_str("}")
            }
            Value::Record(r) => {
                f.write_str("{")?;
                for (i, (k, v)) in r.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, ":{k} {}", show(v))?;
                }
                f.write_str("}")
            }
            Value::Set(s) => {
                f.write_str("#{")?;
                for (i, k) in s.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{k}")?;
                }
                f.write_str("}")
            }
            Value::Option(None) => f.write_str("nil"),
            Value::Option(Some(v)) => write!(f, "(some {})", show(v)),
            Value::Result(Ok(v)) => write!(f, "(ok {})", show(v)),
            Value::Result(Err(v)) => write!(f, "(err {})", show(v)),
            Value::Variant(variant) => match &variant.payload {
                None => write!(f, "{}/{}", variant.enum_name, variant.tag),
                Some(v) => write!(f, "({}/{} {})", variant.enum_name, variant.tag, show(v)),
            },
            Value::Func(func) => write!(f, "{func:?}"),
            Value::Pipe(_) => f.write_str("#<pipe>"),
            Value::Opaque(o) => write!(f, "#<{}>", o.tag()),
            Value::Dyn(d) => write!(f, "{d}"),
            Value::Bytes(b) => write!(f, "#<bytes len={}>", b.len()),
            Value::Lazy(_) => f.write_str("#<lazy>"),
        }
    }
}

struct Old<'a>(&'a Value);
struct OldList<'a>(&'a ListVal);
struct OldValues<'a>(&'a [Value]);
struct OldEntries<'a>(&'a OrdMap<Key, Value>);
struct OldFields<'a>(&'a BTreeMap<Arc<str>, Value>);
struct OldVariant<'a>(&'a VariantVal);

impl fmt::Debug for Old<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Value::Int(n) => f.debug_tuple("Int").field(n).finish(),
            Value::Float(x) => f.debug_tuple("Float").field(x).finish(),
            Value::Bool(b) => f.debug_tuple("Bool").field(b).finish(),
            Value::Text(s) => f.debug_tuple("Text").field(s).finish(),
            Value::Bytes(b) => f.debug_tuple("Bytes").field(b).finish(),
            Value::Char(c) => f.debug_tuple("Char").field(c).finish(),
            Value::Unit => f.write_str("Unit"),
            Value::List(l) => f.debug_tuple("List").field(&OldList(l)).finish(),
            Value::Tuple(items) => f.debug_tuple("Tuple").field(&OldValues(items)).finish(),
            Value::Map(m) => f.debug_tuple("Map").field(&OldEntries(m)).finish(),
            Value::Record(r) => f.debug_tuple("Record").field(&OldFields(r)).finish(),
            Value::Set(s) => f.debug_tuple("Set").field(s).finish(),
            Value::Option(o) => f
                .debug_tuple("Option")
                .field(&o.as_deref().map(Old))
                .finish(),
            Value::Result(r) => match r {
                Ok(v) => f.debug_tuple("Result").field(&Ok::<_, ()>(Old(v))).finish(),
                Err(v) => f
                    .debug_tuple("Result")
                    .field(&Err::<(), _>(Old(v)))
                    .finish(),
            },
            Value::Variant(v) => f.debug_tuple("Variant").field(&OldVariant(v)).finish(),
            Value::Func(func) => f.debug_tuple("Func").field(func).finish(),
            Value::Pipe(p) => f.debug_tuple("Pipe").field(p).finish(),
            Value::Opaque(o) => f.debug_tuple("Opaque").field(o).finish(),
            Value::Dyn(d) => f.debug_tuple("Dyn").field(d).finish(),
            Value::Lazy(_) => f.write_str("Lazy"),
        }
    }
}

impl fmt::Debug for OldList<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListVal")
            .field("buf", &OldValues(&self.0.buf))
            .field("off", &self.0.off)
            .finish()
    }
}

impl fmt::Debug for OldValues<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.0.iter().map(Old)).finish()
    }
}

impl fmt::Debug for OldEntries<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.0.iter().map(|(k, v)| (k, Old(v))))
            .finish()
    }
}

impl fmt::Debug for OldFields<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.0.iter().map(|(k, v)| (k, Old(v))))
            .finish()
    }
}

impl fmt::Debug for OldVariant<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VariantVal")
            .field("enum_name", &self.0.enum_name)
            .field("tag", &self.0.tag)
            .field("ordinal", &self.0.ordinal)
            .field("payload", &self.0.payload.as_ref().map(Old))
            .finish()
    }
}

fn old_heap_bytes(value: &Value) -> usize {
    let word = std::mem::size_of::<Value>();
    let each = |extra: usize, v: &Value| extra.saturating_add(old_heap_bytes(v));
    match value {
        Value::Text(s) => s.len(),
        Value::Opaque(o) => o.heap_bytes(),
        Value::Dyn(d) => {
            std::mem::size_of::<crate::dyn_val::DynVal>().saturating_add(d.heap_bytes())
        }
        Value::List(l) => saturating_sum(l.as_slice().iter().map(|v| each(word, v))),
        Value::Tuple(items) => saturating_sum(items.iter().map(|v| each(word, v))),
        Value::Map(m) => saturating_sum(m.iter().map(|(k, v)| {
            let key_extra = match k {
                Key::Opaque(o) => o.heap_bytes(),
                Key::Variant(_) => k.heap_bytes(),
                _ => 0,
            };
            each((word * 2).saturating_add(key_extra), v)
        })),
        Value::Record(r) => saturating_sum(r.iter().map(|(k, v)| each(word * 2 + k.len(), v))),
        Value::Set(s) => saturating_sum(s.iter().map(|k| match k {
            Key::Opaque(o) => word.saturating_add(o.heap_bytes()),
            Key::Variant(_) => word.saturating_add(k.heap_bytes()),
            _ => word,
        })),
        Value::Option(Some(v)) => each(word, v),
        Value::Result(Ok(v) | Err(v)) => each(word, v),
        Value::Variant(variant) => {
            let base = variant.enum_name.len().saturating_add(variant.tag.len());
            match &variant.payload {
                Some(v) => base.saturating_add(each(word, v)),
                None => base,
            }
        }
        Value::Pipe(pipe) => pipe.0.heap_bytes(),
        _ => 0,
    }
}

fn old_write_value(out: &mut String, v: &Value) {
    use crate::edn_codec::{
        write_char, write_float, write_key, write_opaque, write_record_key, write_str,
    };
    match v {
        Value::Int(n) => out.push_str(&n.to_string()),
        Value::Float(x) => write_float(out, *x),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Text(s) => write_str(out, s),
        Value::Char(c) => write_char(out, *c),
        Value::Unit => out.push_str("unit"),
        Value::Option(None) => out.push_str("nil"),
        Value::Opaque(o) => write_opaque(out, o),
        Value::Dyn(d) => {
            out.push_str("#klisp/dyn ");
            write_str(out, &d.to_json());
        }
        Value::Option(Some(inner)) => {
            out.push_str("(some ");
            old_write_value(out, inner);
            out.push(')');
        }
        Value::Result(Ok(inner)) => {
            out.push_str("(ok ");
            old_write_value(out, inner);
            out.push(')');
        }
        Value::Result(Err(inner)) => {
            out.push_str("(err ");
            old_write_value(out, inner);
            out.push(')');
        }
        Value::Variant(variant) => {
            out.push_str("(variant ");
            write_str(out, &variant.enum_name);
            out.push(' ');
            write_str(out, &variant.tag);
            if let Some(inner) = &variant.payload {
                out.push(' ');
                old_write_value(out, inner);
            }
            out.push(')');
        }
        Value::List(l) => {
            out.push('[');
            for (i, item) in l.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                old_write_value(out, item);
            }
            out.push(']');
        }
        Value::Map(m) => {
            if m.is_empty() {
                out.push_str("(hmap)");
            } else {
                out.push_str("(hmap");
                for (k, val) in m.iter() {
                    out.push(' ');
                    write_key(out, k);
                    out.push(' ');
                    old_write_value(out, val);
                }
                out.push(')');
            }
        }
        Value::Record(r) => {
            out.push('{');
            for (i, (k, val)) in r.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_record_key(out, k);
                out.push(' ');
                old_write_value(out, val);
            }
            out.push('}');
        }
        Value::Tuple(items) => {
            out.push_str("(tuple");
            for item in items.iter() {
                out.push(' ');
                old_write_value(out, item);
            }
            out.push(')');
        }
        Value::Set(s) => {
            out.push_str("#{");
            for (i, k) in s.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_key(out, k);
            }
            out.push('}');
        }
        Value::Func(_) => out.push_str("nil"),
        Value::Pipe(_) => out.push_str("nil"),
        Value::Bytes(_) => out.push_str("nil"),
        Value::Lazy(_) => out.push_str("nil"),
    }
}

fn old_decode_value(node: &Node) -> Result<Value, String> {
    match &node.kind {
        NodeKind::Int(n) => Ok(Value::Int(*n)),
        NodeKind::Double(x) if x.0.is_finite() => Ok(Value::Float(x.0)),
        NodeKind::Double(_) => Err("float must be finite".to_string()),
        NodeKind::Bool(b) => Ok(Value::Bool(*b)),
        NodeKind::Str(s) => Ok(Value::Text(Arc::from(
            unescape_str(s).map_err(str::to_string)?,
        ))),
        NodeKind::Char(c) => Ok(Value::Char(*c)),
        NodeKind::Symbol("unit") => Ok(Value::Unit),
        NodeKind::Nil => Ok(Value::nil()),
        NodeKind::List(children, _) => old_decode_list_form(children),
        NodeKind::Vector(items, _) => Ok(Value::list(old_decode_values(items)?)),
        NodeKind::Map(pairs, _) => old_decode_map_form(pairs),
        NodeKind::Set(items, _) => {
            let mut set = imbl::OrdSet::new();
            for item in items {
                set.insert(old_decode_key(item, "invalid set key")?);
            }
            Ok(Value::Set(set))
        }
        _ => Err("unsupported value form".to_string()),
    }
}

fn old_decode_values(items: &[Node]) -> Result<Vec<Value>, String> {
    items.iter().map(old_decode_value).collect()
}

fn old_decode_key(node: &Node, invalid: &str) -> Result<Key, String> {
    old_decode_value(node)?
        .key()
        .ok_or_else(|| invalid.to_string())
}

fn old_decode_list_form(children: &[Node]) -> Result<Value, String> {
    match children {
        [head, inner] if matches!(head.kind, NodeKind::Symbol("some")) => {
            Ok(Value::some(old_decode_value(inner)?))
        }
        [head, inner] if matches!(head.kind, NodeKind::Symbol("ok")) => {
            Ok(Value::ok(old_decode_value(inner)?))
        }
        [head, inner] if matches!(head.kind, NodeKind::Symbol("err")) => {
            Ok(Value::err(old_decode_value(inner)?))
        }
        [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("tuple")) => Ok(Value::tuple(
            old_decode_values(decode_tuple_items(items).map_err(str::to_string)?)?,
        )),
        [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("hmap")) => {
            if !items.len().is_multiple_of(2) {
                return Err("hmap requires an even number of arguments".to_string());
            }
            let mut map = imbl::OrdMap::new();
            for [k, v] in items.as_chunks::<2>().0 {
                map.insert(
                    old_decode_key(k, "invalid map key")?,
                    old_decode_value(v)?,
                );
            }
            Ok(Value::Map(map))
        }
        [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("variant")) => {
            let (enum_name, tag, ordinal, payload_node) =
                decode_variant_parts(items).map_err(str::to_string)?;
            let payload = payload_node.map(old_decode_value).transpose()?;
            Ok(Value::variant_with_ordinal(enum_name, tag, ordinal, payload))
        }
        _ => Err(
            "list value must be (some <value>), (ok <value>), (err <value>), (tuple <v1> <v2> ...), (hmap [k v ...]), or (variant <enum> <tag> [payload])"
                .to_string(),
        ),
    }
}

fn old_decode_map_form(pairs: &[(Node, Node)]) -> Result<Value, String> {
    if pairs.is_empty() {
        return Ok(Value::Record(Arc::new(BTreeMap::new())));
    }
    let mut rec = BTreeMap::new();
    for (k, v) in pairs {
        let Some(field) = decode_record_key(k) else {
            return Err("record keys must be keywords".to_string());
        };
        if rec
            .insert(Arc::from(field.as_str()), old_decode_value(v)?)
            .is_some()
        {
            return Err(format!("duplicate record key :{field}"));
        }
    }
    Ok(Value::Record(Arc::new(rec)))
}

mod pipes {
    use super::*;
    use crate::builtins::Builtin;
    use std::fmt::Write as _;

    struct OldPipe<'a>(&'a PipeVal);
    struct OldHead<'a>(&'a PipeHead);
    struct OldStage<'a>(&'a PipeStage);
    struct OldStages<'a>(&'a StageChain);

    impl fmt::Debug for OldPipe<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            let mut out = f.debug_struct("PipeVal");
            match &*self.0.head {
                PipeHead::Merge(inputs) => {
                    out.field("head", &format_args!("Merge({} inputs)", inputs.len()))
                }
                PipeHead::Zip(..) => out.field("head", &format_args!("Zip(2 inputs)")),
                head => out.field("head", &OldHead(head)),
            };
            out.field("stages", &OldStages(&self.0.chain))
                .field("expanded_operators", &self.0.expanded_operators())
                .finish()
        }
    }

    impl fmt::Debug for OldStages<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_list()
                .entries(self.0.in_order().map(OldStage))
                .finish()
        }
    }

    impl fmt::Debug for OldHead<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self.0 {
                PipeHead::FromList(l) => f.debug_tuple("FromList").field(&OldList(l)).finish(),
                PipeHead::Empty => f.write_str("Empty"),
                PipeHead::Once(v) => f.debug_tuple("Once").field(&Old(v)).finish(),
                PipeHead::Iterate { init, step } => f
                    .debug_struct("Iterate")
                    .field("init", &Old(init))
                    .field("step", step)
                    .finish(),
                PipeHead::Unfold { seed, step } => f
                    .debug_struct("Unfold")
                    .field("seed", &Old(seed))
                    .field("step", step)
                    .finish(),
                PipeHead::Source { name, args } => f
                    .debug_struct("Source")
                    .field("name", name)
                    .field("args", &OldValues(args))
                    .finish(),
                PipeHead::Merge(inputs) => f
                    .debug_tuple("Merge")
                    .field(&inputs.iter().map(|p| OldPipe(p)).collect::<Vec<_>>())
                    .finish(),
                PipeHead::Zip(a, b) => f
                    .debug_tuple("Zip")
                    .field(&OldPipe(a))
                    .field(&OldPipe(b))
                    .finish(),
            }
        }
    }

    impl fmt::Debug for OldStage<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self.0 {
                PipeStage::Map(func) => f.debug_tuple("Map").field(func).finish(),
                PipeStage::Filter(func) => f.debug_tuple("Filter").field(func).finish(),
                PipeStage::FilterMap(func) => f.debug_tuple("FilterMap").field(func).finish(),
                PipeStage::FlatMap(func) => f.debug_tuple("FlatMap").field(func).finish(),
                PipeStage::Scan { init, step } => f
                    .debug_struct("Scan")
                    .field("init", &Old(init))
                    .field("step", step)
                    .finish(),
                PipeStage::Take(n) => f.debug_tuple("Take").field(n).finish(),
                PipeStage::Drop(n) => f.debug_tuple("Drop").field(n).finish(),
                PipeStage::TakeWhile(func) => f.debug_tuple("TakeWhile").field(func).finish(),
                PipeStage::Chunks(n) => f.debug_tuple("Chunks").field(n).finish(),
                PipeStage::Enumerate => f.write_str("Enumerate"),
                PipeStage::ChunksTimeout { size, timeout_ms } => f
                    .debug_struct("ChunksTimeout")
                    .field("size", size)
                    .field("timeout_ms", timeout_ms)
                    .finish(),
                PipeStage::Throttle { ms } => f.debug_struct("Throttle").field("ms", ms).finish(),
                PipeStage::Debounce { ms } => f.debug_struct("Debounce").field("ms", ms).finish(),
                PipeStage::Timeout { ms } => f.debug_struct("Timeout").field("ms", ms).finish(),
                PipeStage::DelayBy { ms } => f.debug_struct("DelayBy").field("ms", ms).finish(),
            }
        }
    }

    fn stages() -> Vec<PipeStage> {
        let step = || closure(vec![Value::Int(1)]);
        vec![
            PipeStage::Map(step()),
            PipeStage::Filter(Func(Callable::Builtin(Builtin::Eq))),
            PipeStage::FilterMap(step()),
            PipeStage::FlatMap(step()),
            PipeStage::Scan {
                init: Value::list(vec![Value::some(Value::Int(1))]),
                step: step(),
            },
            PipeStage::Take(3),
            PipeStage::Drop(-1),
            PipeStage::TakeWhile(step()),
            PipeStage::Chunks(2),
            PipeStage::Enumerate,
            PipeStage::ChunksTimeout {
                size: 4,
                timeout_ms: 5,
            },
            PipeStage::Throttle { ms: 6 },
            PipeStage::Debounce { ms: 7 },
            PipeStage::Timeout { ms: 8 },
            PipeStage::DelayBy { ms: 9 },
        ]
    }

    fn heads() -> Vec<PipeHead> {
        let list = ListVal::new(vec![Value::Int(1), Value::text("a")]);
        let once = Arc::new(PipeVal::new(PipeHead::Once(Value::some(Value::Int(2)))));
        let staged = Arc::new(
            stages()
                .into_iter()
                .fold(PipeVal::new(PipeHead::Empty), |pipe, stage| {
                    pipe.append(stage)
                }),
        );
        vec![
            PipeHead::FromList(list.clone()),
            PipeHead::FromList(list.tail()),
            PipeHead::Empty,
            PipeHead::Once(Value::tuple(vec![Value::Int(1), Value::Unit])),
            PipeHead::Iterate {
                init: Value::Int(0),
                step: closure(Vec::new()),
            },
            PipeHead::Unfold {
                seed: Value::text("s"),
                step: closure(Vec::new()),
            },
            PipeHead::Source {
                name: Arc::from("rows"),
                args: vec![Value::Int(1), Value::nil()],
            },
            PipeHead::Merge(Vec::new()),
            PipeHead::Merge(vec![
                Arc::clone(&once),
                Arc::new(PipeVal::new(PipeHead::Merge(vec![Arc::clone(&staged)]))),
            ]),
            PipeHead::Zip(
                Arc::clone(&staged),
                Arc::new(PipeVal::new(PipeHead::Zip(once, staged))),
            ),
        ]
    }

    #[test]
    fn given_pipes_of_every_head_and_stage_when_debug_formatted_then_the_text_matches_the_old_format(
    ) {
        for stage in stages() {
            assert_same_debug(&stage, &OldStage(&stage));
        }
        for head in heads() {
            assert_same_debug(&head, &OldHead(&head));
            let bare = PipeVal::new(head.clone());
            assert_same_debug(&bare, &OldPipe(&bare));
            let staged = stages()
                .into_iter()
                .fold(PipeVal::new(head), |pipe, stage| pipe.append(stage));
            assert_same_debug(&staged, &OldPipe(&staged));
            let value = Value::pipe(staged.clone());
            assert_same_debug(&value, &Old(&value));
            assert_eq!(value.to_string(), OldDisplay(&value).to_string());
            assert_eq!(value.heap_bytes(), old_heap_bytes(&value));
            let terminal = PipeTerminal::Fold {
                pipe: Arc::new(staged),
                init: Value::Int(0),
                step: closure(Vec::new()),
            };
            let mut expected = String::new();
            let PipeTerminal::Fold { pipe, init, step } = &terminal else {
                unreachable!();
            };
            write!(
                expected,
                "Fold {{ pipe: {:?}, init: {:?}, step: {:?} }}",
                OldPipe(pipe),
                Old(init),
                step
            )
            .expect("writes to a string");
            assert_eq!(format!("{terminal:?}"), expected);
        }
    }

    struct CountingSummaryFolder {
        visits: usize,
        fail_on_int: Option<i64>,
    }

    impl crate::ValueFolder for CountingSummaryFolder {
        type Out = String;
        type Err = &'static str;

        fn unit(&mut self) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok("unit".to_string())
        }

        fn int(&mut self, v: i64) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            if self.fail_on_int == Some(v) {
                return Err("boom");
            }
            Ok(format!("i:{v}"))
        }

        fn float(&mut self, v: f64) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(format!("f:{v}"))
        }

        fn bool(&mut self, v: bool) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(format!("b:{v}"))
        }

        fn text(&mut self, v: &Arc<str>) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(format!("t:{v}"))
        }

        fn bytes(&mut self, v: &Arc<[u8]>) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(format!("bytes:{}", v.len()))
        }

        fn opaque(&mut self, v: &Arc<crate::OpaqueVal>) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(format!("o:{}", v.tag()))
        }

        fn dyn_val(&mut self, value: &crate::DynVal) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(format!("dyn:{}", value.kind_name()))
        }

        fn option(&mut self, inner: Option<Self::Out>) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(match inner {
                None => "none".to_string(),
                Some(s) => format!("some({s})"),
            })
        }

        fn result_ok(&mut self, inner: Self::Out) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(format!("ok({inner})"))
        }

        fn result_err(&mut self, inner: Self::Out) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(format!("err({inner})"))
        }

        fn list(&mut self, items: Vec<Self::Out>) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(format!("list[{}]", items.join(",")))
        }

        fn tuple(&mut self, items: Vec<Self::Out>) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(format!("tuple[{}]", items.join(",")))
        }

        fn map(&mut self, entries: Vec<(&crate::Key, Self::Out)>) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            let parts: Vec<String> = entries
                .into_iter()
                .map(|(k, v)| format!("{k:?}={v}"))
                .collect();
            Ok(format!("map{{{}}}", parts.join(",")))
        }

        fn set(&mut self, items: &imbl::OrdSet<crate::Key>) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(format!("set({})", items.len()))
        }

        fn record(&mut self, fields: Vec<(&Arc<str>, Self::Out)>) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            let parts: Vec<String> = fields
                .into_iter()
                .map(|(k, v)| format!("{k}:{v}"))
                .collect();
            Ok(format!("rec{{{}}}", parts.join(",")))
        }

        fn variant(
            &mut self,
            enum_name: &str,
            tag: &str,
            payload: Option<Self::Out>,
        ) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok(match payload {
                None => format!("{enum_name}/{tag}"),
                Some(p) => format!("{enum_name}/{tag}({p})"),
            })
        }

        fn pipe(&mut self, _pipe: &crate::Pipe) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            Ok("pipe".to_string())
        }

        fn other(&mut self, val: &Value) -> Result<Self::Out, Self::Err> {
            self.visits += 1;
            match val {
                Value::Char(c) => Ok(format!("char:{c}")),
                Value::Func(_) => Ok("func".to_string()),
                _ => Err("unexpected other"),
            }
        }
    }

    #[test]
    fn given_every_value_variant_when_folded_with_try_fold_ref_then_structure_and_order_are_preserved(
    ) {
        let mut fields = BTreeMap::new();
        fields.insert(Arc::from("a"), Value::Int(1));
        fields.insert(Arc::from("b"), Value::some(Value::text("hi")));
        let mut map = imbl::OrdMap::new();
        map.insert(crate::Key::Int(7), Value::Bool(true));
        let mut set = imbl::OrdSet::new();
        set.insert(crate::Key::Int(1));
        set.insert(crate::Key::Int(2));

        let root = Value::tuple(vec![
            Value::Unit,
            Value::Float(1.5),
            Value::nil(),
            Value::list(vec![Value::Int(10), Value::Int(20)]),
            Value::record(fields),
            Value::Map(map),
            Value::Set(set),
            Value::variant("Status", "Pending", None),
            Value::variant("Status", "Done", Some(Value::Int(99))),
            Value::pipe(PipeVal::new(PipeHead::Empty)),
            Value::Char('z'),
            Value::Func(Func(Callable::Builtin(Builtin::Eq))),
        ]);

        let mut folder = CountingSummaryFolder {
            visits: 0,
            fail_on_int: None,
        };
        let out = root.try_fold_ref(&mut folder).expect("fold must succeed");
        assert_eq!(
            out,
            "tuple[unit,f:1.5,none,list[i:10,i:20],rec{a:i:1,b:some(t:hi)},map{Int(7)=b:true},set(2),Status/Pending,Status/Done(i:99),pipe,char:z,func]"
        );
    }

    #[test]
    fn given_folder_returning_err_when_folding_then_traversal_short_circuits_immediately() {
        let list = Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]);
        let mut folder = CountingSummaryFolder {
            visits: 0,
            fail_on_int: Some(2),
        };
        let err = list.try_fold_ref(&mut folder).expect_err("must fail on 2");
        assert_eq!(err, "boom");
        assert_eq!(
            folder.visits, 2,
            "traversal must stop immediately after element 2 fails"
        );
    }

    #[test]
    fn given_50000_deep_nested_value_when_folded_on_256k_stack_then_it_completes_without_overflow()
    {
        struct DepthFolder;
        impl crate::ValueFolder for DepthFolder {
            type Out = usize;
            type Err = ();
            fn unit(&mut self) -> Result<usize, ()> {
                Ok(0)
            }
            fn int(&mut self, _: i64) -> Result<usize, ()> {
                Ok(0)
            }
            fn float(&mut self, _: f64) -> Result<usize, ()> {
                Ok(0)
            }
            fn bool(&mut self, _: bool) -> Result<usize, ()> {
                Ok(0)
            }
            fn text(&mut self, _: &Arc<str>) -> Result<usize, ()> {
                Ok(0)
            }
            fn bytes(&mut self, _: &Arc<[u8]>) -> Result<usize, ()> {
                Ok(0)
            }
            fn opaque(&mut self, _: &Arc<crate::OpaqueVal>) -> Result<usize, ()> {
                Ok(0)
            }
            fn dyn_val(&mut self, _: &crate::DynVal) -> Result<usize, ()> {
                Ok(0)
            }
            fn option(&mut self, inner: Option<usize>) -> Result<usize, ()> {
                Ok(inner.map_or(1, |d| d + 1))
            }
            fn result_ok(&mut self, inner: usize) -> Result<usize, ()> {
                Ok(inner + 1)
            }
            fn result_err(&mut self, inner: usize) -> Result<usize, ()> {
                Ok(inner + 1)
            }
            fn list(&mut self, items: Vec<usize>) -> Result<usize, ()> {
                Ok(items.into_iter().max().unwrap_or(0) + 1)
            }
            fn tuple(&mut self, items: Vec<usize>) -> Result<usize, ()> {
                Ok(items.into_iter().max().unwrap_or(0) + 1)
            }
            fn map(&mut self, entries: Vec<(&crate::Key, usize)>) -> Result<usize, ()> {
                Ok(entries.into_iter().map(|(_, d)| d).max().unwrap_or(0) + 1)
            }
            fn set(&mut self, _: &imbl::OrdSet<crate::Key>) -> Result<usize, ()> {
                Ok(1)
            }
            fn record(&mut self, fields: Vec<(&Arc<str>, usize)>) -> Result<usize, ()> {
                Ok(fields.into_iter().map(|(_, d)| d).max().unwrap_or(0) + 1)
            }
            fn variant(&mut self, _: &str, _: &str, payload: Option<usize>) -> Result<usize, ()> {
                Ok(payload.map_or(1, |d| d + 1))
            }
            fn pipe(&mut self, _: &crate::Pipe) -> Result<usize, ()> {
                Ok(1)
            }
            fn other(&mut self, _: &Value) -> Result<usize, ()> {
                Ok(1)
            }
        }

        let handle = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut v = Value::Int(0);
                for i in 0..50_000 {
                    v = match i % 3 {
                        0 => Value::some(v),
                        1 => Value::list(vec![v]),
                        _ => {
                            let mut fields = BTreeMap::new();
                            fields.insert(Arc::from("n"), v);
                            Value::record(fields)
                        }
                    };
                }
                let depth = v
                    .try_fold_ref(&mut DepthFolder)
                    .expect("50,000-deep fold must succeed on 256 KiB stack");
                assert_eq!(depth, 50_000);
            })
            .expect("spawn 256 KiB stack thread");
        handle.join().expect("thread must not overflow stack");
    }
}
