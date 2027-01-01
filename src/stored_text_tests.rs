use crate::bytecode::{Chunk, ChunkSet, Op, PatRule, PatRuleNode};
use crate::edn_codec::{decode_value, is_blank};
use crate::eval::Program;
use crate::signature::{BoundaryType, Effects, Signature};
use crate::stored_text::{free_nodes, read_stored_form};
use crate::value::Key;
use crate::value_drop_tests::{
    nested, on_small_stack, Kind, DEEP, DEEP_MAPS, ONE_DEEP_VALUE_AT_A_TIME,
};
use crate::value_eq_tests::corpus;
use crate::{ArtifactError, CompiledFn, Pos, SourceLimits, Value, ValueTextError};
use clojure_reader::parse::{parse, Node, NodeKind, SourceReader};
use std::collections::BTreeMap;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const EVERY_DATA_KIND: &[Kind] = &[
    Kind::List,
    Kind::ListTail,
    Kind::Tuple,
    Kind::Map,
    Kind::Record,
    Kind::Option,
    Kind::Variant,
];

const CONST_KINDS: &[Kind] = &[
    Kind::List,
    Kind::ListTail,
    Kind::Tuple,
    Kind::Map,
    Kind::Record,
    Kind::Variant,
];

fn one_deep_value_at_a_time() -> MutexGuard<'static, ()> {
    ONE_DEEP_VALUE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn unbounded() -> SourceLimits {
    SourceLimits {
        max_bytes: usize::MAX,
        ..SourceLimits::default()
    }
}

fn every_data_kind(level: usize) -> Kind {
    EVERY_DATA_KIND[level % EVERY_DATA_KIND.len()]
}

fn wrapped(open: &str, inner: &str, close: &str, levels: usize) -> String {
    let mut text = String::with_capacity(levels * (open.len() + close.len()) + inner.len());
    for _ in 0..levels {
        text.push_str(open);
    }
    text.push_str(inner);
    for _ in 0..levels {
        text.push_str(close);
    }
    text
}

/// A tree `clojure-reader` parsed, freed on the traversal engine.
struct Theirs<'e>(Option<Node<'e>>);

impl Drop for Theirs<'_> {
    fn drop(&mut self) {
        free_nodes(self.0.take());
    }
}

fn assert_reads_like_clojure_reader(text: &str) {
    let theirs = Theirs(Some(
        parse(&mut SourceReader::new(text)).expect("clojure-reader reads what klisp writes"),
    ));
    let ours = read_stored_form(text).expect("klisp reads what it writes");
    assert_eq!(ours.root(), theirs.0.as_ref(), "{text}");
}

fn extra_values() -> Vec<Value> {
    let chars = [
        'a',
        ' ',
        '\n',
        '\t',
        '\r',
        '"',
        '\'',
        '\\',
        '\0',
        ';',
        ',',
        '(',
        ']',
        '#',
        '\u{7f}',
        '\u{e9}',
        '\u{200b}',
        '\u{2028}',
        '\u{1f600}',
        '\u{feff}',
        '\u{10ffff}',
    ];
    let texts = [
        "",
        "a\"b\\c",
        "line\nbreak\ttab\rcr",
        "\0nul\u{1}ctl",
        "\u{2028}ls\u{2029}ps",
        "{:a 1} #{} [x] ; not a comment",
        "emoji \u{1f600}",
    ];
    let floats = [
        0.0,
        -0.0,
        1.5,
        -2.25,
        1e15,
        1e16,
        1e-7,
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut values: Vec<Value> = vec![Value::Int(i64::MIN), Value::Int(i64::MAX)];
    values.extend(chars.map(Value::Char));
    values.extend(texts.map(Value::text));
    values.extend(floats.map(Value::Float));
    values.push(Value::set(
        chars
            .map(Key::Char)
            .into_iter()
            .chain(texts.map(|t| Key::Text(Arc::from(t))))
            .chain([Key::Int(i64::MIN), Key::Bool(true)]),
    ));
    values.push(Value::map(chars.map(|c| (Key::Char(c), Value::Char(c)))));
    values.push(Value::record(BTreeMap::from(
        [
            "a-b?", "x y", ":colon", "1st", "", "a/b", "#tag", "q\"uote", "ok",
        ]
        .map(|name| (Arc::from(name), Value::text(name))),
    )));
    values.push(nested(200, Value::Int(1), every_data_kind));
    values
}

#[test]
fn given_every_value_text_klisp_writes_when_read_then_the_tree_matches_clojure_reader() {
    for value in corpus().into_iter().chain(extra_values()) {
        assert_reads_like_clojure_reader(&value.to_edn_text());
    }
}

fn const_value_chunk(value: Value) -> Chunk {
    let mut pools = crate::bytecode::ChunkPools::default();
    let idx = pools.add_const(value);
    Chunk {
        params_count: 0,
        locals_count: 0,
        code: vec![Op::LoadConst(idx), Op::Return],
        positions: vec![Pos::default(), Pos::default()],
        pools,
        source: None,
        has_effects: false,
    }
}

fn const_artifact(values: Vec<Value>) -> CompiledFn {
    artifact_of(values.into_iter().map(const_value_chunk).collect())
}

fn match_artifact() -> String {
    let mut pools = crate::bytecode::ChunkPools::default();
    let rule = pools.add_pat_rule(PatRule::leaf(PatRuleNode::Wild));
    let code = vec![
        Op::LoadInt(1),
        Op::TryMatch {
            rule,
            fail_target: 4,
        },
        Op::LoadInt(2),
        Op::Return,
        Op::NoMatch,
    ];
    let chunk = Chunk {
        params_count: 0,
        locals_count: 0,
        positions: vec![Pos::default(); code.len()],
        code,
        pools,
        source: None,
        has_effects: false,
    };
    artifact_of(vec![chunk]).to_artifact_text()
}

fn artifact_of(chunks: Vec<Chunk>) -> CompiledFn {
    CompiledFn {
        program: Program::from_bytecode(
            Arc::from("consts"),
            Arc::new(ChunkSet::new(chunks)),
            0,
            Vec::new(),
            Vec::new(),
        ),
        signature: Signature {
            params: vec![],
            ret: BoundaryType::Int,
            ret_optional: false,
            effects: Effects::default(),
        },
        expanded: "(fn [] 0)".to_string(),
        artifact_expanded: None,
        meta: std::collections::BTreeMap::new(),
        linked_from_externs: false,
    }
}

fn ground(value: &Value) -> bool {
    !matches!(value, Value::Func(_) | Value::Option(Some(_)))
        && value
            .children()
            .is_none_or(|mut children| children.all(|child| ground(child.value())))
}

fn artifact_sources() -> Vec<&'static str> {
    vec![
        "(fn [x] (+ x 1))",
        "(fn [] (= \\a \\b))",
        "(fn [] \"tab\\tq\\\" \\\\ ; [{\")",
        "(fn [x] (recover (/ 10 x) _ 0))",
        "(fn [a b] (some (+ (? a) (? b))))",
        "(fn [xs] (map (fn [x] (+ x 1.5)) xs))",
        "(fn [^{:done unit} r] (:done r))",
        "(fn [u] (match u unit 42))",
        "(fn [] [unit unit])",
        "(fn [] (hmap 1 \"one\" 2 \"two\"))",
        "(fn [] #{1 2 3})",
        "(fn [] (fold + 0 (:b {:b [1 2 3]})))",
    ]
}

#[test]
fn given_every_artifact_text_klisp_writes_when_read_then_the_tree_matches_clojure_reader() {
    for source in artifact_sources() {
        let f = crate::declare("probe", source).expect("the probe declares");
        assert_reads_like_clojure_reader(&f.to_artifact_text());
    }
    let consts: Vec<Value> = corpus()
        .into_iter()
        .chain(extra_values())
        .filter(ground)
        .collect();
    assert_reads_like_clojure_reader(&const_artifact(consts).to_artifact_text());
}

/// Today's value text reader: `clojure-reader` and the unchanged decoder.
fn read_with_clojure_reader(text: &str) -> Result<Value, ValueTextError> {
    let parse_error =
        |e: clojure_reader::error::Error| ValueTextError::Parse(format!("{:?}", e.code));
    let eof_blank = |node: &Node| {
        matches!(node.kind, NodeKind::Nil) && is_blank(&text[node.span.0.ptr..node.span.1.ptr])
    };
    let mut reader = SourceReader::new(text);
    let first = Theirs(Some(parse(&mut reader).map_err(parse_error)?));
    let root = first.0.as_ref().expect("parsed");
    if eof_blank(root) {
        return Err(ValueTextError::InvalidFormat(
            "empty value text".to_string(),
        ));
    }
    let next = Theirs(Some(parse(&mut reader).map_err(parse_error)?));
    if !eof_blank(next.0.as_ref().expect("parsed")) {
        return Err(ValueTextError::InvalidFormat(
            "unexpected trailing data".to_string(),
        ));
    }
    decode_value(root).map_err(ValueTextError::InvalidFormat)
}

fn malformed_value_texts() -> Vec<String> {
    let mut texts: Vec<String> = [
        "",
        " ",
        ";c",
        "[",
        "]",
        "[1 2",
        "[1 2]]",
        "(",
        ")",
        "{",
        "}",
        "{1}",
        "{1 2 3}",
        "#{",
        "#{1 1}",
        "#{[1]}",
        "#{1.5}",
        "#{nil}",
        "{[1] 2}",
        "{nil 1}",
        "{1.5 1}",
        "{:a 1 2 3}",
        "{2 3 :a 1}",
        "{:a 1 :a 2}",
        "{:a foo :a 2}",
        "{:a 1 :b foo :a 2}",
        "{:a 1 :a foo}",
        "{1 2 1 3}",
        "{:a 1, :b 2}",
        "{\"a\" 1}",
        "{:a/b 1}",
        "{:A 1}",
        "{:1 1}",
        "{:a-b? 1}",
        "{:- 1}",
        "{: 1}",
        "#foo 1",
        "#foo [1]",
        "#inst \"x\"",
        "#_ 1",
        "#_ 1 2",
        "1 #_ 2",
        "[#_ 1]",
        "[#_ #_ 1 2 3]",
        "1 2",
        "1 x",
        "[1] [2]",
        "nil nil",
        "unit",
        "units",
        "foo",
        ":kw",
        "foo/bar",
        "(some)",
        "(some 1 2)",
        "(some foo)",
        "(tuple)",
        "(tuple 1)",
        "(tuple 1 2)",
        "(tuple foo 1)",
        "(tuple 1 foo)",
        "(variant)",
        "(variant \"E\")",
        "(variant \"E\" \"t\")",
        "(variant \"E\" \"t\" 1)",
        "(variant \"E\" \"t\" 1 2)",
        "(variant E t)",
        "(variant \"E\" \"t\" foo)",
        "(variant 1 2)",
        "(foo 1)",
        "()",
        "(1 2)",
        "1.5",
        "1e999",
        "-1e999",
        "##Inf",
        "##-Inf",
        "##NaN",
        "1N",
        "1M",
        "0x10",
        "077",
        "+5",
        "-0",
        "-0.0",
        "1.",
        ".5",
        "\\a",
        "\\space",
        "\\newline",
        "\\tab",
        "\\return",
        "\\u0041",
        "\\xyz",
        "\\",
        "\"unterminated",
        "\"bad \\q escape\"",
        "\"\\u00e9\"",
        "\"\\u12\"",
        "\"tab\\tq\\\"\"",
        "\"multi\nline\"",
        "true false",
        "[true false nil]",
        "[1 [2 [3 foo] bar]]",
        "[foo (some bar)]",
        "[(tuple 1) foo]",
        "{1 foo [2] 3}",
        "{[2] foo 1 2}",
        "{:a {:b foo} :c [bar]}",
        "#{foo [1]}",
        "#{[1] foo}",
        "[1 2 3",
        "[1 (2 3]",
        "{1 2",
        "(some [1 2)",
        "[\"a\" \\",
        "[1] ]",
        "[1]\n;; trailing comment\n",
        "[1],,,",
        "  [1]  x",
        "[1] #_ 2",
        "[1] #_",
        "@x",
        "^:m [1]",
        "'x",
        "`x",
        "~x",
        "#\"re\"",
        "#(+ 1 2)",
        "#:ns{:a 1}",
        "#?(:clj 1)",
        "[1 2 3]extra",
        "\u{0}",
        "[\"\u{1f600}\" \\\u{e9}]",
        "1/2",
        "2r101",
        "1e5",
        "-9223372036854775808",
        "9223372036854775808",
        "-9223372036854775809",
        "{#klisp/key \"a b\" 1}",
        "{#klisp/key 1 2}",
        "{#klisp/key}",
        "#klisp/key",
        "#klisp/key \"a\"",
        "{#klisp/key ;c\n \"a\" 1}",
        "{#klisp/keys \"a\" 1}",
        "\\\r",
        "[\\a\"x\"]",
        "\r\n[1\r\n2]",
    ]
    .map(String::from)
    .to_vec();
    texts.push(wrapped("{:k ", "1", "}", 50));
    texts
}

/// The texts the stored-text subset reads differently from `clojure-reader`,
/// with what they read as now.
fn subset_changes() -> BTreeMap<&'static str, ValueTextError> {
    let parse = |code: &str| ValueTextError::Parse(code.to_string());
    BTreeMap::from([
        ("#foo 1", parse("InvalidTag")),
        ("#foo [1]", parse("InvalidTag")),
        ("#inst \"x\"", parse("InvalidTag")),
        ("#_ 1", parse("InvalidTag")),
        ("#_ 1 2", parse("InvalidTag")),
        ("1 #_ 2", parse("InvalidTag")),
        ("[#_ 1]", parse("InvalidTag")),
        ("[#_ #_ 1 2 3]", parse("InvalidTag")),
        ("[1] #_ 2", parse("InvalidTag")),
        ("#:ns{:a 1}", parse("InvalidTag")),
        ("#?(:clj 1)", parse("InvalidTag")),
        ("{#klisp/key 1 2}", parse("InvalidTag")),
        ("{#klisp/keys \"a\" 1}", parse("InvalidTag")),
        ("0x10", parse("InvalidNumber")),
        ("+5", parse("InvalidNumber")),
        ("1/2", parse("InvalidNumber")),
        ("2r101", parse("InvalidNumber")),
        ("\\return", parse("InvalidChar")),
    ])
}

#[test]
fn given_malformed_value_texts_when_read_then_results_match_clojure_reader_outside_the_documented_subset_changes(
) {
    let changes = subset_changes();
    for text in malformed_value_texts() {
        let read = Value::from_edn_text(&text);
        match changes.get(text.as_str()) {
            Some(changed) => assert_eq!(read.as_ref(), Err(changed), "{text:?}"),
            None => assert_eq!(read, read_with_clojure_reader(&text), "{text:?}"),
        }
    }
}

#[test]
fn given_value_text_nested_deeper_than_the_source_limit_when_read_under_default_limits_then_it_is_read(
) {
    let text = wrapped("[", "1", "]", 30_000);
    let read = on_small_stack(move || Value::from_edn_text(&text).map(|v| v.to_edn_text()));
    assert_eq!(read, Ok(wrapped("[", "1", "]", 30_000)));
}

fn deep_parse_errors() -> Vec<(String, ValueTextError)> {
    let parse = |code: &str| ValueTextError::Parse(code.to_string());
    let deep = wrapped("[", "1", "]", DEEP);
    vec![
        (wrapped("[", "1x", "]", DEEP), parse("InvalidNumber")),
        ("[".repeat(DEEP), parse("UnexpectedEOF")),
        (
            wrapped("{:k ", "1", "}", DEEP) + "}",
            parse("UnmatchedDelimiter('}')"),
        ),
        (format!("[{deep} )"), parse("UnmatchedDelimiter(')')")),
        (format!("{{{deep}}}"), parse("UnexpectedEOF")),
        (format!("#{{{deep} \"open"), parse("UnexpectedEOF")),
        (format!("({deep} {deep} #_"), parse("UnexpectedEOF")),
        (format!("{deep} ]"), parse("UnmatchedDelimiter(']')")),
        (format!("{deep} [1x]"), parse("InvalidNumber")),
        (
            format!("{deep} x"),
            ValueTextError::InvalidFormat("unexpected trailing data".to_string()),
        ),
    ]
}

#[test]
fn given_a_parse_error_at_the_bottom_or_after_a_million_deep_nest_when_read_on_a_256_kib_thread_then_it_is_refused(
) {
    let _one_at_a_time = one_deep_value_at_a_time();
    for (text, expected) in deep_parse_errors() {
        let read = on_small_stack(move || Value::from_edn_text_with(&text, unbounded()).err());
        assert_eq!(read, Some(expected));
    }
}

#[test]
fn given_64_kib_of_nested_maps_when_read_then_it_reads_in_linear_time() {
    let levels = 64 * 1024 / "{:k }".len();
    let text = wrapped("{:k ", "1", "}", levels);
    let started = Instant::now();
    let read = on_small_stack(move || Value::from_edn_text_with(&text, unbounded()).is_ok());
    let took = started.elapsed();
    assert!(read);
    assert!(took < Duration::from_millis(250), "took {took:?}");
}

fn assert_value_text_round_trips(levels: usize, kind_at: fn(usize) -> Kind) {
    let _one_at_a_time = one_deep_value_at_a_time();
    let equal = on_small_stack(move || {
        let value = nested(levels, Value::Int(1), kind_at);
        let text = value.to_edn_text();
        Value::from_edn_text_with(&text, unbounded()).as_ref() == Ok(&value)
    });
    assert!(equal, "the value read back equals the value written");
}

#[test]
fn given_values_of_every_kind_nested_a_million_deep_when_round_tripped_through_value_text_on_a_256_kib_thread_then_they_are_equal(
) {
    for kind in EVERY_DATA_KIND {
        let levels = if matches!(kind, Kind::Map) {
            DEEP_MAPS
        } else {
            DEEP
        };
        match kind {
            Kind::List => assert_value_text_round_trips(levels, |_| Kind::List),
            Kind::ListTail => assert_value_text_round_trips(levels, |_| Kind::ListTail),
            Kind::Tuple => assert_value_text_round_trips(levels, |_| Kind::Tuple),
            Kind::Map => assert_value_text_round_trips(levels, |_| Kind::Map),
            Kind::Record => assert_value_text_round_trips(levels, |_| Kind::Record),
            Kind::Option => assert_value_text_round_trips(levels, |_| Kind::Option),
            Kind::Variant => assert_value_text_round_trips(levels, |_| Kind::Variant),
            _ => unreachable!("only data kinds"),
        }
    }
    assert_value_text_round_trips(DEEP, every_data_kind);
}

#[test]
fn given_a_constant_of_every_kind_nested_a_million_deep_when_its_artifact_round_trips_on_a_256_kib_thread_then_it_is_equal(
) {
    let _one_at_a_time = one_deep_value_at_a_time();
    let same = on_small_stack(|| {
        let deep = nested(DEEP, Value::Int(1), |level| {
            CONST_KINDS[level % CONST_KINDS.len()]
        });
        let text = const_artifact(vec![deep.clone()]).to_artifact_text();
        let restored = CompiledFn::from_artifact_text_with(&text, unbounded())?;
        let same_code = restored.program.chunks[0].code == [Op::LoadConst(0), Op::Return]
            && restored.program.chunks[0].pools.consts == [deep];
        Ok::<_, ArtifactError>(same_code && restored.to_artifact_text() == text)
    });
    assert_eq!(same, Ok(true));
}

fn int_param_artifact() -> String {
    crate::declare("id", "(fn [^int x] x)")
        .expect("declares")
        .to_artifact_text()
}

const DEEP_TYPES: usize = 20_000;

#[test]
fn given_a_deep_boundary_type_in_an_artifact_when_round_tripped_on_a_256_kib_thread_then_the_text_is_the_same(
) {
    let base = int_param_artifact();
    let param = (0..DEEP_TYPES).fold("\"int\"".to_string(), |acc, i| match i % 6 {
        0 => format!("[\"list\" {acc}]"),
        1 => format!("[\"option\" {acc}]"),
        2 => format!("[\"tuple\" [\"int\" {acc}]]"),
        3 => format!("[\"map\" \"text\" {acc}]"),
        4 => format!("[\"record\" [[\"a\" {acc}]]]"),
        _ => format!("[\"enum\" \"E\" [[\"V\" {acc}]]]"),
    });
    let param = format!("[\"open_record\" [[\"root\" {param}]]]");
    let text = base.replacen(":params [\"int\"]", &format!(":params [{param}]"), 1);
    let same = on_small_stack(move || {
        let restored = CompiledFn::from_artifact_text_with(&text, unbounded())?;
        Ok::<_, ArtifactError>(restored.to_artifact_text() == text)
    });
    assert_eq!(same, Ok(true));
}

#[test]
fn given_a_deep_pattern_in_an_artifact_when_round_tripped_on_a_256_kib_thread_then_the_text_is_the_same(
) {
    let base = match_artifact();
    let rule = wrapped("[\"some\" ", "[\"wild\"]", "]", DEEP_TYPES);
    let text = base.replacen("[\"wild\"]", &rule, 1);
    let same = on_small_stack(move || {
        let restored = CompiledFn::from_artifact_text_with(&text, unbounded())?;
        Ok::<_, ArtifactError>(restored.to_artifact_text() == text)
    });
    assert_eq!(same, Ok(true));
}

#[test]
fn given_a_deep_command_type_in_an_artifact_when_round_tripped_on_a_256_kib_thread_then_the_text_is_the_same(
) {
    let base = int_param_artifact();
    let param = (0..DEEP_TYPES).fold("[\"scalar\" \"int\"]".to_string(), |acc, i| match i % 5 {
        0 => format!("[\"list\" {acc}]"),
        1 => format!("[\"map\" \"text\" {acc}]"),
        2 => format!("[\"tuple\" [[\"any\"] {acc}]]"),
        3 => format!("[\"record\" [[\"a\" {acc}]]]"),
        _ => format!("[\"open_record\" [[\"b\" {acc}]]]"),
    });
    let sig = format!(" :commands [{{:name \"c\" :params [{param}] :ret [\"scalar\" \"unit\"]}}]");
    let text = base.replacen(" :commands []", &sig, 1);
    let same = on_small_stack(move || {
        let restored = CompiledFn::from_artifact_text_with(&text, unbounded())?;
        Ok::<_, ArtifactError>(restored.to_artifact_text() == text)
    });
    assert_eq!(same, Ok(true));
}

mod io {
    use super::*;
    use crate::builtins::Builtin;
    use crate::eval::{CallFrame, FinallyPending, HandlerFrame};
    use crate::io::{CachedSnapshot, IoCache, Journal};
    use crate::value::{Callable, Func};
    use crate::value_drop_tests::closure;

    fn journal_of(values: &[Value]) -> Journal {
        let mut journal = Journal::new();
        for (i, value) in values.iter().enumerate() {
            match i % 3 {
                0 => journal.push("cmd/ok", vec![value.clone(), Value::Int(1)], value.clone()),
                1 => journal.push_failed("cmd/fail", vec![value.clone()], value.clone()),
                _ => journal.push("cmd/none", Vec::new(), value.clone()),
            }
        }
        journal
    }

    fn snapshot_of(values: &[Value], journal: Journal) -> IoCache {
        let value = |i: usize| values[i % values.len()].clone();
        IoCache {
            snapshot: Some(CachedSnapshot {
                chunks_digest: 7,
                args: vec![value(0), value(1)],
                journal,
                journal_lineage: None,
                frames: vec![
                    CallFrame::Bytecode {
                        chunk_id: 0,
                        pc: 3,
                        locals: values.to_vec(),
                        stack_base: 0,
                        handlers: crate::eval::HandlerStack::from_vec(vec![
                            HandlerFrame::Recover {
                                handler_pc: 1,
                                stack_len: 0,
                            },
                            HandlerFrame::FinallyRunning {
                                pending: FinallyPending::Return(value(2)),
                                stack_len: 1,
                            },
                            HandlerFrame::FinallyRunning {
                                pending: FinallyPending::Fail(value(3)),
                                stack_len: 1,
                            },
                        ]),
                    },
                    CallFrame::FoldLoop(Box::new(crate::eval::FoldLoopFrame {
                        func: Value::Func(closure(vec![value(4)])),
                        items: crate::value::ListVal::new(vec![value(5)]),
                        index: 0,
                        pos: Pos { line: 1, col: 2 },
                    })),
                ],
                stack: values.to_vec(),
                pending_name: Arc::from("cmd/next"),
                pending_args: vec![value(6), Value::Func(Func(Callable::Builtin(Builtin::Add)))],
                pending_pipe: None,
            }),
        }
    }

    /// Whether the text of `value` reads back: its floats are finite and its
    /// tuples have two items or more.
    fn storable(value: &Value) -> bool {
        let refused = match value {
            Value::Float(x) => !x.is_finite(),
            Value::Tuple(items) => items.len() < 2,
            _ => false,
        };
        !refused
            && value
                .children()
                .is_none_or(|mut children| children.all(|child| storable(child.value())))
    }

    #[test]
    fn given_every_journal_and_io_cache_text_klisp_writes_when_read_then_the_tree_matches_clojure_reader(
    ) {
        let values: Vec<Value> = corpus().into_iter().chain(extra_values()).collect();
        let journal = journal_of(&values);
        assert_reads_like_clojure_reader(&journal.to_text());
        assert_reads_like_clojure_reader(&snapshot_of(&values, journal).to_text());
        assert_reads_like_clojure_reader(&IoCache { snapshot: None }.to_text());
    }

    #[test]
    fn given_every_io_cache_text_klisp_writes_when_round_tripped_then_the_text_is_the_same() {
        let values: Vec<Value> = corpus()
            .into_iter()
            .chain(extra_values())
            .filter(storable)
            .collect();
        let text = snapshot_of(&values, journal_of(&values)).to_text();
        let restored =
            IoCache::from_text_with(&text, unbounded()).expect("klisp reads the cache it writes");
        assert!(restored.to_text() == text);
    }

    fn every_cache_kind(level: usize) -> Kind {
        [
            Kind::List,
            Kind::ListTail,
            Kind::Tuple,
            Kind::Map,
            Kind::Record,
            Kind::Option,
            Kind::Variant,
            Kind::Closure,
        ][level % 8]
    }

    #[test]
    fn given_values_of_every_kind_nested_a_million_deep_when_their_journal_round_trips_on_a_256_kib_thread_then_the_text_is_the_same(
    ) {
        let _one_at_a_time = one_deep_value_at_a_time();
        let same = on_small_stack(|| {
            let deep = nested(DEEP, Value::Int(1), every_data_kind);
            let text = journal_of(&[deep.clone(), deep.clone(), deep]).to_text();
            let restored = Journal::from_text_with(&text, unbounded())?;
            Ok::<_, crate::JournalError>(restored.to_text() == text)
        });
        assert_eq!(same, Ok(true));
    }

    #[test]
    fn given_values_of_every_kind_nested_a_million_deep_when_their_io_cache_round_trips_on_a_256_kib_thread_then_the_text_is_the_same(
    ) {
        let _one_at_a_time = one_deep_value_at_a_time();
        let same = on_small_stack(|| {
            let deep = nested(DEEP, Value::Int(1), every_cache_kind);
            let data = nested(DEEP, Value::Int(1), every_data_kind);
            let text = snapshot_of(&[deep], journal_of(&[data])).to_text();
            let restored = IoCache::from_text_with(&text, unbounded())?;
            Ok::<_, ArtifactError>(restored.to_text() == text)
        });
        assert_eq!(same, Ok(true));
    }

    #[test]
    fn given_pipes_nested_deeply_in_an_io_cache_when_round_tripped_on_a_256_kib_thread_then_the_text_is_the_same(
    ) {
        let base = snapshot_of(&[Value::Int(424_242)], Journal::new()).to_text();
        let with_stack =
            |inner: String| base.replacen(":stack [424242]", &format!(":stack [{inner}]"), 1);
        let text = with_stack(wrapped("(pipe [\"pipes\" [[\"once\" ", "1", "]] 0])", 500));
        let same = on_small_stack(move || {
            let restored = IoCache::from_text_with(&text, unbounded())?;
            Ok::<_, ArtifactError>(restored.to_text() == text)
        });
        assert_eq!(same, Ok(true));
    }

    #[test]
    fn given_pipes_captured_in_nested_closures_in_an_io_cache_when_round_tripped_on_a_256_kib_thread_then_the_text_is_the_same(
    ) {
        let base = snapshot_of(&[Value::Int(424_242)], Journal::new()).to_text();
        let with_stack =
            |inner: String| base.replacen(":stack [424242]", &format!(":stack [{inner}]"), 1);

        let multi_hop = with_stack(
            "(pipe [\"pipes\" [[\"once\" (func [\"closure\" 0 [(func [\"closure\" 1 [(pipe [\"pipes\" [[\"empty\"]] 0])]])]])]] 0])"
                .to_string(),
        );
        let restored = IoCache::from_text_with(&multi_hop, unbounded()).expect("decode multi-hop");
        assert_eq!(restored.to_text(), multi_hop);

        let deep = with_stack(wrapped(
            "(pipe [\"pipes\" [[\"once\" (func [\"closure\" 0 [",
            "(pipe [\"pipes\" [[\"empty\"]] 0])",
            "]])]] 0])",
            500,
        ));
        let same = on_small_stack(move || {
            let restored = IoCache::from_text_with(&deep, unbounded())?;
            Ok::<_, ArtifactError>(restored.to_text() == deep)
        });
        assert_eq!(same, Ok(true));
    }
}
