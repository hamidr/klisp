use klisp::{
    declare, declare_with, CompiledFn, Dialect, Limits, OrdMap, SourceLimits, TypeLimits, Value,
    VariantVal,
};
use std::collections::BTreeMap;
use std::sync::Arc;

const KLISP_MIN_STACK_BYTES: usize = 65_536;
const KLISP_MIN_STACK_DEBUG_MULTIPLIER: usize = 3;
const KLISP_MIN_STACK_ASAN_MULTIPLIER: usize = 4;

const DEEP: usize = 100_000;
const DEEP_LET: usize = if cfg!(debug_assertions) {
    10_000
} else {
    60_000
};

fn min_stack_bytes() -> usize {
    if let Ok(raw) = std::env::var("KLISP_TEST_STACK_MULT") {
        if raw.eq_ignore_ascii_case("asan") {
            return KLISP_MIN_STACK_BYTES * KLISP_MIN_STACK_ASAN_MULTIPLIER;
        }
        let mult: usize = raw
            .parse()
            .expect("KLISP_TEST_STACK_MULT must be \"asan\" or a positive integer");
        assert!(mult > 0, "KLISP_TEST_STACK_MULT must be positive");
        return KLISP_MIN_STACK_BYTES * mult;
    }
    if cfg!(debug_assertions) {
        KLISP_MIN_STACK_BYTES * KLISP_MIN_STACK_DEBUG_MULTIPLIER
    } else {
        KLISP_MIN_STACK_BYTES
    }
}

fn on_min_stack(f: impl FnOnce() + Send + 'static) {
    let stack = min_stack_bytes();
    std::thread::Builder::new()
        .name(format!("klisp-min-stack-{stack}"))
        .stack_size(stack)
        .spawn(f)
        .expect("spawns min-stack thread")
        .join()
        .expect("completed on min-stack thread without overflow or panic");
}

fn nested_value(levels: usize, core: i64) -> Value {
    let mut value = Value::Int(core);
    let key = klisp::Key::Text(Arc::from("k"));
    let field: Arc<str> = Arc::from("f");
    let ty: Arc<str> = Arc::from("Box");
    let tag: Arc<str> = Arc::from("Wrap");
    for level in 0..levels {
        value = match level % 6 {
            0 => Value::list(vec![value]),
            1 => Value::Tuple(Arc::new(vec![Value::Int(level as i64), value])),
            2 => {
                let mut fields = BTreeMap::new();
                fields.insert(Arc::clone(&field), value);
                Value::Record(Arc::new(fields))
            }
            3 => Value::Option(Some(Arc::new(value))),
            4 => Value::Variant(Arc::new(VariantVal {
                enum_name: Arc::clone(&ty),
                tag: Arc::clone(&tag),
                payload: Some(value),
            })),
            _ => {
                let mut map = OrdMap::new();
                map.insert(key.clone(), value);
                Value::Map(map)
            }
        };
    }
    value
}

#[cfg(feature = "modules")]
fn nested_lists(levels: usize, core: i64) -> Value {
    let mut value = Value::Int(core);
    for _ in 0..levels {
        value = Value::list(vec![value]);
    }
    value
}

fn nested_somes(levels: usize, core: i64) -> Value {
    let mut value = Value::Int(core);
    for _ in 0..levels {
        value = Value::Option(Some(Arc::new(value)));
    }
    value
}

fn let_chain_source(bindings: usize) -> String {
    let mut src = String::with_capacity(bindings * 10 + 32);
    src.push_str("(fn [] (let [a 1");
    for _ in 1..bindings {
        src.push_str(" a [a 0]");
    }
    src.push_str("] a))");
    src
}

#[cfg(feature = "modules")]
fn deftype_alias_chain_source(levels: usize) -> String {
    let mut src = String::with_capacity(levels * 28 + 64);
    for i in 0..levels {
        use std::fmt::Write;
        let _ = writeln!(src, "(deftype A{i} (list A{}))", i + 1);
    }
    use std::fmt::Write;
    let _ = writeln!(src, "(deftype A{levels} int)");
    src.push_str("(def f (fn ^A0 [^A0 x] x))");
    src
}

fn source_caps(bytes: usize) -> SourceLimits {
    SourceLimits {
        max_bytes: bytes,
        ..SourceLimits::default()
    }
}

#[test]
fn given_a_5000_binding_let_chain_within_default_source_limits_when_declared_called_and_dropped_on_min_stack_then_it_answers(
) {
    let source = let_chain_source(5_000);
    on_min_stack(move || {
        let f = declare("let_5000", &source).expect("declares within default limits");
        let artifact = f.to_artifact_text();
        let restored = CompiledFn::from_artifact_text_with(&artifact, source_caps(artifact.len()))
            .expect("restores artifact");
        let out = restored
            .call(&[], &Limits::unbounded(10_000_000))
            .result
            .expect("calls restored");
        assert!(matches!(out, Value::Tuple(_)));
    });
}

#[test]
fn given_a_deep_let_chain_with_raised_limits_when_declared_called_and_dropped_on_min_stack_then_it_answers(
) {
    let source = let_chain_source(DEEP_LET);
    on_min_stack(move || {
        let dialect = Dialect::new()
            .with_source_limits(source_caps(source.len()))
            .with_type_limits(TypeLimits {
                max_nodes: DEEP_LET * 4,
            });
        let f = declare_with(&dialect, "let_deep", &source).expect("declares deep let chain");
        let artifact = f.to_artifact_text();
        let restored = CompiledFn::from_artifact_text_with(&artifact, source_caps(artifact.len()))
            .expect("restores deep let artifact");
        assert_eq!(restored.to_artifact_text(), artifact);
        let out = restored
            .call(&[], &Limits::unbounded(10_000_000))
            .result
            .expect("calls deep let chain");
        assert!(matches!(out, Value::Tuple(_)));
    });
}

#[cfg(feature = "modules")]
#[test]
fn given_a_100k_deftype_alias_chain_when_declared_called_and_dropped_on_min_stack_then_it_answers()
{
    let source = deftype_alias_chain_source(DEEP);
    on_min_stack(move || {
        let dialect = Dialect::new()
            .with_source_limits(source_caps(source.len()))
            .with_type_limits(TypeLimits {
                max_nodes: DEEP * 4,
            });
        let module = klisp::declare_module(&dialect, "alias_100k", &source)
            .expect("declares 100k alias chain");
        let f = module.get("f").expect("exports f");
        let artifact = f.to_artifact_text();
        let restored = CompiledFn::from_artifact_text_with(&artifact, source_caps(artifact.len()))
            .expect("restores 100k alias artifact");
        assert_eq!(restored.to_artifact_text(), artifact);
        let arg = nested_lists(DEEP, 7);
        let out = restored
            .call(std::slice::from_ref(&arg), &Limits::unbounded(10_000_000))
            .result
            .expect("calls 100k alias fn");
        assert_eq!(out, arg);
    });
}

#[cfg(feature = "include")]
#[test]
fn given_a_100k_include_chain_when_declared_called_and_dropped_on_min_stack_then_it_answers() {
    on_min_stack(move || {
        let dialect = Dialect::new()
            .with_source_limits(source_caps(DEEP * 64))
            .with_loader(move |name: &str| {
                let idx: usize = name
                    .strip_prefix('m')
                    .and_then(|s| s.strip_suffix(".klisp"))
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("unknown include {name}"))?;
                if idx + 1 < DEEP {
                    Ok(format!("(include \"m{}.klisp\")", idx + 1))
                } else {
                    Ok("(deftype Leaf int)".to_string())
                }
            });
        let f = declare_with(
            &dialect,
            "inc_100k",
            "(include \"m0.klisp\") (fn ^Leaf [^Leaf x] (+ x 1))",
        )
        .expect("declares 100k include chain");
        let out = f
            .call(&[Value::Int(41)], &Limits::unbounded(10_000_000))
            .result
            .expect("calls 100k include fn");
        assert_eq!(out, Value::Int(42));
    });
}

#[test]
fn given_a_100k_deep_value_when_encoded_decoded_formatted_compared_and_dropped_on_min_stack_then_it_round_trips(
) {
    on_min_stack(move || {
        let deep = nested_value(DEEP, 7);
        let other = nested_value(DEEP, 8);
        let cloned = deep.clone();
        assert_eq!(deep, cloned);
        assert_ne!(deep, other);

        let edn = deep.to_edn_text();
        let decoded = Value::from_edn_text_with(&edn, source_caps(edn.len()))
            .expect("decodes 100k value text");
        assert_eq!(decoded, deep);
        assert_eq!(decoded.to_edn_text(), edn);

        let display = format!("{deep}");
        assert!(!display.is_empty());
        let debug = format!("{deep:?}");
        assert!(!debug.is_empty());
    });
}

#[test]
fn given_a_deep_pattern_match_when_declared_and_called_on_min_stack_then_it_matches() {
    let mut source = String::from("(fn ^int [^int x] (match x");
    for i in 0..1_000 {
        use std::fmt::Write;
        let _ = write!(source, " {i} {}", i + 1);
    }
    source.push_str(" _ -1))");

    let base_artifact = declare("pat_100k", "(fn ^int [^int x] (match x _ 1))")
        .expect("declares base match")
        .to_artifact_text();
    let mut deep_rule = String::with_capacity(DEEP * 10 + 16);
    for _ in 0..DEEP {
        deep_rule.push_str("[\"some\" ");
    }
    deep_rule.push_str("[\"wild\"]");
    for _ in 0..DEEP {
        deep_rule.push(']');
    }
    let mut deep_type = String::with_capacity(DEEP * 12 + 8);
    for _ in 0..DEEP {
        deep_type.push_str("[\"option\" ");
    }
    deep_type.push_str("\"int\"");
    for _ in 0..DEEP {
        deep_type.push(']');
    }
    let deep_artifact = base_artifact
        .replacen(":params [\"int\"]", &format!(":params [{deep_type}]"), 1)
        .replacen("[\"wild\"]", &deep_rule, 1);

    on_min_stack(move || {
        let arms_fn = declare("arms", &source).expect("declares 1000-arm match");
        let arms_out = arms_fn
            .call(&[Value::Int(999)], &Limits::unbounded(10_000_000))
            .result
            .expect("calls 1000-arm match");
        assert_eq!(arms_out, Value::Int(1000));

        let restored =
            CompiledFn::from_artifact_text_with(&deep_artifact, source_caps(deep_artifact.len()))
                .expect("restores 100k pattern artifact");
        assert_eq!(restored.to_artifact_text(), deep_artifact);
        let arg = nested_somes(DEEP, 42);
        let matched = restored
            .call(&[arg], &Limits::unbounded(10_000_000))
            .result
            .expect("matches 100k nested pattern");
        assert_eq!(matched, Value::Int(1));
    });
}

#[cfg(feature = "io")]
#[test]
fn given_a_100k_deep_journal_when_round_tripped_on_min_stack_then_it_matches() {
    on_min_stack(move || {
        let deep = nested_value(DEEP, 11);
        let mut journal = klisp::Journal::new();
        journal.push("cmd/ok", vec![deep.clone()], deep.clone());
        journal.push_failed("cmd/fail", vec![deep.clone()], deep);
        let text = journal.to_text();
        let restored = klisp::Journal::from_text_with(&text, source_caps(text.len()))
            .expect("restores 100k journal");
        assert_eq!(restored.to_text(), text);
    });
}

#[cfg(feature = "io")]
#[test]
fn given_a_100k_deep_io_cache_when_round_tripped_and_resumed_on_min_stack_then_it_returns_the_value(
) {
    let input = Value::text(&"a".repeat(DEEP));
    on_min_stack(move || {
        let dialect = Dialect::new().command(klisp::CommandSig::new(
            "ping",
            vec![klisp::CommandType::Scalar(klisp::BoundaryType::Int)],
            klisp::CommandType::Scalar(klisp::BoundaryType::Int),
        ));
        let f = declare_with(
            &dialect,
            "suspend_deep",
            "(fn ^int [^text s] (let [h (fold (fn [_ acc] (fn [y] (acc y))) (fn [y] (+ y 0)) (chars s)) _ (ping 1)] (if true 42 (h 0))))",
        )
        .expect("declares io fn");
        let mut journal = klisp::Journal::new();
        let mut cache = klisp::IoCache::new();
        let limits = klisp::ChainLimits::new(Limits::unbounded(10_000_000));

        let step = f
            .step_cached(std::slice::from_ref(&input), &journal, &mut cache, &limits)
            .result
            .expect("suspends on ping");
        assert!(matches!(step, klisp::StepResult::Command { .. }));

        let cache_text = cache.to_text();
        let mut restored_cache =
            klisp::IoCache::from_text_with(&cache_text, source_caps(cache_text.len()))
                .expect("restores 100k io cache");
        assert_eq!(restored_cache.to_text(), cache_text);

        journal.push("ping", vec![Value::Int(1)], Value::Int(2));
        let done = f
            .step_cached(
                std::slice::from_ref(&input),
                &journal,
                &mut restored_cache,
                &limits,
            )
            .result
            .expect("resumes from 100k io cache");
        match done {
            klisp::StepResult::Done(val) => assert_eq!(val, Value::Int(42)),
            other => panic!("expected Done, got {other:?}"),
        }
    });
}

#[cfg(feature = "modules")]
#[test]
fn given_a_24_step_alias_doubling_chain_when_declared_on_min_stack_then_it_is_refused() {
    let mut source = String::from("(deftype A0 int)\n");
    for i in 1..=24 {
        use std::fmt::Write;
        let _ = writeln!(source, "(deftype A{i} [A{} A{}])", i - 1, i - 1);
    }
    source.push_str("(def f (fn ^A24 [^A24 x] x))");

    on_min_stack(move || {
        let err = klisp::declare_module(&Dialect::new(), "double_24", &source)
            .expect_err("refuses exponential alias expansion");
        assert!(
            err.message.contains("maximum type nodes"),
            "unexpected diagnostic: {err:?}"
        );
    });
}
