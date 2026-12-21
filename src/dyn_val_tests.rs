use crate::{
    DynVal, IoCache, Journal, JsonError, Key, OpaqueVal, OrdSet, Pipe, SourceLimits, Value,
    ValueFolder, ValueTextError,
};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn given_dyn_val_constructors_when_inspected_then_kinds_eq_display_and_send_sync_hold() {
    assert_send_sync::<DynVal>();
    assert_eq!(std::mem::size_of::<Value>(), 32);

    let null = DynVal::null();
    let b = DynVal::bool(true);
    let i = DynVal::int(-42);
    let f = DynVal::float(3.5).expect("finite float");
    let t = DynVal::text("hello");
    let a = DynVal::array(vec![DynVal::int(1), DynVal::null()]);
    let mut obj_map = BTreeMap::new();
    obj_map.insert("b".to_string(), DynVal::int(2));
    obj_map.insert("a".to_string(), DynVal::bool(false));
    let o = DynVal::object(obj_map);

    assert_eq!(null.kind_name(), "null");
    assert_eq!(b.kind_name(), "bool");
    assert_eq!(i.kind_name(), "int");
    assert_eq!(f.kind_name(), "float");
    assert_eq!(t.kind_name(), "text");
    assert_eq!(a.kind_name(), "array");
    assert_eq!(o.kind_name(), "object");

    assert_eq!(DynVal::float(f64::NAN), None);
    assert_eq!(DynVal::float(f64::INFINITY), None);
    assert_eq!(DynVal::float(f64::NEG_INFINITY), None);

    assert_eq!(o.to_json(), r#"{"a":false,"b":2}"#);
    assert_eq!(format!("{o}"), r#"#<dyn {"a":false,"b":2}>"#);
    assert_eq!(o.clone(), o);
    assert_ne!(o, a);
    assert_eq!(DynVal::float(0.0), DynVal::float(-0.0));
}

#[test]
fn given_all_json_kinds_and_escapes_when_round_tripped_then_values_are_preserved() {
    let cases = [
        ("null", DynVal::null(), "null"),
        ("true", DynVal::bool(true), "true"),
        ("false", DynVal::bool(false), "false"),
        ("0", DynVal::int(0), "0"),
        ("-0", DynVal::int(0), "0"),
        ("42", DynVal::int(42), "42"),
        (
            "-9223372036854775808",
            DynVal::int(i64::MIN),
            "-9223372036854775808",
        ),
        (
            "9223372036854775807",
            DynVal::int(i64::MAX),
            "9223372036854775807",
        ),
        ("1.0", DynVal::Float(1.0), "1.0"),
        ("-0.5", DynVal::Float(-0.5), "-0.5"),
        ("1e5", DynVal::Float(100000.0), "100000.0"),
        (
            r#""hello\n\r\t\b\f\"\\\/""#,
            DynVal::text("hello\n\r\t\u{0008}\u{000C}\"\\/"),
            r#""hello\n\r\t\b\f\"\\/""#,
        ),
        (
            r#""\u0041\u0001""#,
            DynVal::text("A\u{0001}"),
            r#""A\u0001""#,
        ),
        (
            r#""\uD83D\uDE00""#,
            DynVal::text("\u{1F600}"),
            "\"\u{1F600}\"",
        ),
        ("[]", DynVal::array(vec![]), "[]"),
        ("{}", DynVal::object(BTreeMap::new()), "{}"),
    ];

    for (input, expected, canonical) in cases {
        let parsed = DynVal::from_json(input).unwrap_or_else(|e| panic!("parse {input}: {e}"));
        assert_eq!(parsed, expected, "input: {input}");
        let json = parsed.to_json();
        assert_eq!(json, canonical, "canonical for {input}");
        let reparsed = DynVal::from_json(&json).expect("reparse canonical json");
        assert_eq!(reparsed, expected, "round-trip for {input}");
    }

    let big_int = DynVal::from_json("99999999999999999999").expect("overflowing int -> float");
    assert_eq!(big_int.kind_name(), "float");

    let nested_input = r#" { "z" : [ 1 , 2.5 , { "inner" : true } ] , "a" : null } "#;
    let nested = DynVal::from_json(nested_input).expect("parse nested");
    assert_eq!(nested.to_json(), r#"{"a":null,"z":[1,2.5,{"inner":true}]}"#);
    assert_eq!(DynVal::from_json(&nested.to_json()), Ok(nested));
}

#[test]
fn given_invalid_json_or_limit_violation_when_parsed_then_rejected() {
    let invalid = [
        "",
        "   \t\r\n ",
        "null true",
        "1 2",
        "[1,]",
        r#"{"a":1,}"#,
        "{1:2}",
        "01",
        "-01",
        "+1",
        "1.",
        ".5",
        "1e",
        "1e+",
        "NaN",
        "Infinity",
        "-Infinity",
        "1e99999",
        "\"unterminated",
        "\"raw\nnewline\"",
        "\"raw\tcontrol\"",
        r#""\x20""#,
        r#""\u123""#,
        r#""\uD83D""#,
        r#""\uDE00""#,
        r#""\uD83D\u0041""#,
        "[1, 2",
        r#"{"a": 1"#,
    ];

    for bad in invalid {
        let res = DynVal::from_json(bad);
        assert!(res.is_err(), "expected error for {bad:?}, got {res:?}");
    }

    let tight_bytes = SourceLimits {
        max_bytes: 5,
        max_nesting: 64,
        ..SourceLimits::default()
    };
    assert_eq!(
        DynVal::from_json_with("[1,2,3]", tight_bytes),
        Err(JsonError::TooLarge)
    );

    let tight_nesting = SourceLimits {
        max_bytes: 1024,
        max_nesting: 2,
        ..SourceLimits::default()
    };
    assert!(DynVal::from_json_with("[[1]]", tight_nesting).is_ok());
    assert_eq!(
        DynVal::from_json_with("[[[1]]]", tight_nesting),
        Err(JsonError::TooDeep)
    );
    assert_eq!(
        DynVal::from_json_with(r#"{"a":{"b":{"c":1}}}"#, tight_nesting),
        Err(JsonError::TooDeep)
    );
}

#[test]
fn given_value_dyn_and_result_when_formatted_compared_and_folded_then_semantics_hold() {
    let d1 = Value::dyn_val(DynVal::from_json(r#"{"x":1}"#).unwrap());
    let d2 = Value::dyn_val(DynVal::from_json(r#"{"x":1}"#).unwrap());
    let d3 = Value::dyn_val(DynVal::from_json(r#"{"x":2}"#).unwrap());

    assert_eq!(d1.type_name(), "dyn");
    assert_eq!(d1, d2);
    assert_ne!(d1, d3);
    assert_eq!(format!("{d1}"), r#"#<dyn {"x":1}>"#);

    let ok1 = Value::ok(Value::Int(7));
    let ok2 = Value::ok(Value::Int(7));
    let err1 = Value::err(Value::text("boom"));

    assert_eq!(ok1.type_name(), "result");
    assert_eq!(err1.type_name(), "result");
    assert_eq!(ok1, ok2);
    assert_ne!(ok1, err1);
    assert_ne!(ok1, Value::err(Value::Int(7)));
    assert_eq!(format!("{ok1}"), "(ok 7)");
    assert_eq!(format!("{err1}"), r#"(err "boom")"#);

    struct TagFolder;
    impl ValueFolder for TagFolder {
        type Out = String;
        type Err = Infallible;

        fn unit(&mut self) -> Result<Self::Out, Self::Err> {
            Ok("unit".to_string())
        }
        fn int(&mut self, v: i64) -> Result<Self::Out, Self::Err> {
            Ok(v.to_string())
        }
        fn float(&mut self, v: f64) -> Result<Self::Out, Self::Err> {
            Ok(v.to_string())
        }
        fn bool(&mut self, v: bool) -> Result<Self::Out, Self::Err> {
            Ok(v.to_string())
        }
        fn text(&mut self, v: &Arc<str>) -> Result<Self::Out, Self::Err> {
            Ok(v.to_string())
        }
        fn bytes(&mut self, v: &Arc<[u8]>) -> Result<Self::Out, Self::Err> {
            Ok(format!("bytes:{}", v.len()))
        }
        fn opaque(&mut self, v: &Arc<OpaqueVal>) -> Result<Self::Out, Self::Err> {
            Ok(format!("opaque:{}", v.tag()))
        }
        fn dyn_val(&mut self, value: &DynVal) -> Result<Self::Out, Self::Err> {
            Ok(format!("dyn:{}", value.to_json()))
        }
        fn option(&mut self, inner: Option<Self::Out>) -> Result<Self::Out, Self::Err> {
            Ok(inner.unwrap_or_else(|| "nil".to_string()))
        }
        fn result_ok(&mut self, inner: Self::Out) -> Result<Self::Out, Self::Err> {
            Ok(format!("ok({inner})"))
        }
        fn result_err(&mut self, inner: Self::Out) -> Result<Self::Out, Self::Err> {
            Ok(format!("err({inner})"))
        }
        fn list(&mut self, items: Vec<Self::Out>) -> Result<Self::Out, Self::Err> {
            Ok(format!("[{}]", items.join(",")))
        }
        fn tuple(&mut self, items: Vec<Self::Out>) -> Result<Self::Out, Self::Err> {
            Ok(format!("({})", items.join(",")))
        }
        fn map(&mut self, entries: Vec<(&Key, Self::Out)>) -> Result<Self::Out, Self::Err> {
            Ok(format!("map:{}", entries.len()))
        }
        fn set(&mut self, items: &OrdSet<Key>) -> Result<Self::Out, Self::Err> {
            Ok(format!("set:{}", items.len()))
        }
        fn record(&mut self, fields: Vec<(&Arc<str>, Self::Out)>) -> Result<Self::Out, Self::Err> {
            Ok(format!("rec:{}", fields.len()))
        }
        fn variant(
            &mut self,
            enum_name: &str,
            tag: &str,
            payload: Option<Self::Out>,
        ) -> Result<Self::Out, Self::Err> {
            Ok(format!("{enum_name}/{tag}:{payload:?}"))
        }
        fn pipe(&mut self, _: &Pipe) -> Result<Self::Out, Self::Err> {
            Ok("pipe".to_string())
        }
        fn other(&mut self, _: &Value) -> Result<Self::Out, Self::Err> {
            Ok("other".to_string())
        }
    }

    let composite = Value::list(vec![Value::ok(d1), Value::err(Value::Int(5))]);
    let folded = composite
        .try_fold_ref(&mut TagFolder)
        .expect("fold succeeds");
    assert_eq!(folded, r#"[ok(dyn:{"x":1}),err(5)]"#);
}

#[test]
fn given_dyn_and_result_values_when_round_tripped_through_edn_journal_and_iocache_then_equal() {
    let payload = Value::dyn_val(
        DynVal::from_json(r#"{"msg":"hi \"there\"\nline2","nums":[1,2.5,null,true]}"#).unwrap(),
    );
    let ok_val = Value::ok(payload.clone());
    let err_val = Value::err(Value::list(vec![Value::text("bad"), payload.clone()]));
    let wrapped = Value::tuple(vec![ok_val.clone(), err_val.clone(), payload.clone()]);

    let edn = wrapped.to_edn_text();
    assert!(edn.contains("#klisp/dyn "));
    assert!(edn.contains("(ok "));
    assert!(edn.contains("(err "));
    assert_eq!(Value::from_edn_text(&edn), Ok(wrapped.clone()));

    let deep_dyn_edn = r#"#klisp/dyn "[[[1]]]""#;
    let tight = SourceLimits {
        max_bytes: 1024,
        max_nesting: 2,
        ..SourceLimits::default()
    };
    assert!(matches!(
        Value::from_edn_text_with(deep_dyn_edn, tight),
        Err(ValueTextError::InvalidFormat(_))
    ));

    let mut journal = Journal::new();
    journal.push(
        "fetch",
        vec![payload.clone(), err_val.clone()],
        ok_val.clone(),
    );
    let jtext = journal.to_text();
    let jdecoded = Journal::from_text(&jtext).expect("decode journal");
    assert_eq!(jdecoded.entries().len(), 1);
    assert_eq!(
        jdecoded.entries()[0].args,
        vec![payload.clone(), err_val.clone()]
    );
    assert_eq!(jdecoded.entries()[0].result, ok_val);

    let cache = IoCache {
        snapshot: Some(crate::io::CachedSnapshot {
            chunks_digest: 42,
            args: vec![payload.clone()],
            journal: journal.clone(),
            journal_lineage: None,
            frames: Vec::new(),
            stack: vec![ok_val.clone(), err_val.clone()],
            pending_name: Arc::from("fetch"),
            pending_args: vec![payload.clone()],
            pending_pipe: None,
        }),
    };
    let ctext = cache.to_text();
    assert!(ctext.contains("#klisp/dyn "));
    assert!(ctext.contains("(ok "));
    assert!(ctext.contains("(err "));
    let cdecoded = IoCache::from_text(&ctext).expect("decode IoCache");
    let snap = cdecoded.snapshot.expect("snapshot present");
    assert_eq!(snap.args, vec![payload.clone()]);
    assert_eq!(snap.stack, vec![ok_val, err_val]);
    assert_eq!(snap.pending_args, vec![payload]);
}

#[test]
fn given_dyn_and_result_when_heap_bytes_checked_then_nested_allocations_are_counted() {
    let text = DynVal::text("hello");
    assert_eq!(text.heap_bytes(), 5);

    let arr = DynVal::array(vec![DynVal::int(1), DynVal::text("abc")]);
    assert_eq!(arr.heap_bytes(), 2 * std::mem::size_of::<DynVal>() + 3);

    let mut map = BTreeMap::new();
    map.insert("key".to_string(), DynVal::text("val"));
    let obj = DynVal::object(map);
    assert_eq!(
        obj.heap_bytes(),
        "key".len() + std::mem::size_of::<Arc<str>>() + std::mem::size_of::<DynVal>() + "val".len()
    );

    let val_dyn = Value::dyn_val(obj.clone());
    assert_eq!(
        val_dyn.heap_bytes(),
        std::mem::size_of::<DynVal>() + obj.heap_bytes()
    );

    let val_ok = Value::ok(Value::text("abcd"));
    assert_eq!(val_ok.heap_bytes(), std::mem::size_of::<Value>() + 4);

    let val_err = Value::err(val_ok.clone());
    assert_eq!(val_err.heap_bytes(), 2 * std::mem::size_of::<Value>() + 4);
}

#[test]
fn given_deep_dyn_val_and_result_when_operated_on_256_kib_thread_then_no_stack_overflow() {
    const SMALL_STACK: usize = 256 * 1024;
    const DEPTH: usize = 2000;

    std::thread::Builder::new()
        .name("deep-dyn-and-result".into())
        .stack_size(SMALL_STACK)
        .spawn(|| {
            let mut deep_json = String::with_capacity(DEPTH * 2 + 1);
            for _ in 0..DEPTH {
                deep_json.push('[');
            }
            deep_json.push('1');
            for _ in 0..DEPTH {
                deep_json.push(']');
            }

            let limits = SourceLimits {
                max_bytes: 1024 * 1024,
                max_nesting: DEPTH + 10,
                ..SourceLimits::default()
            };
            let parsed = DynVal::from_json_with(&deep_json, limits).expect("parse deep json");
            let serialized = parsed.to_json();
            assert_eq!(serialized, deep_json);
            let cloned = parsed.clone();
            assert_eq!(parsed, cloned);
            assert!(parsed.heap_bytes() >= DEPTH * std::mem::size_of::<DynVal>());
            let _ = format!("{parsed}");
            let _ = format!("{parsed:?}");
            drop(cloned);
            drop(parsed);

            let mut deep_obj = DynVal::int(0);
            for _ in 0..DEPTH {
                let mut m = BTreeMap::new();
                m.insert("n".to_string(), deep_obj);
                deep_obj = DynVal::object(m);
            }
            let obj_json = deep_obj.to_json();
            let obj_reparsed = DynVal::from_json_with(&obj_json, limits).expect("reparse deep obj");
            assert_eq!(deep_obj, obj_reparsed);
            drop(obj_reparsed);
            drop(deep_obj);

            let mut deep_res = Value::Int(1);
            for i in 0..DEPTH {
                deep_res = if i % 2 == 0 {
                    Value::ok(deep_res)
                } else {
                    Value::err(deep_res)
                };
            }
            let res_clone = deep_res.clone();
            assert_eq!(deep_res, res_clone);
            assert!(deep_res.heap_bytes() >= DEPTH * std::mem::size_of::<Value>());
            let edn = deep_res.to_edn_text();
            let edn_decoded = Value::from_edn_text_with(&edn, limits).expect("decode deep result");
            assert_eq!(edn_decoded, deep_res);
            let _ = format!("{deep_res}");
            let _ = format!("{deep_res:?}");
            drop(edn_decoded);
            drop(res_clone);
            drop(deep_res);
        })
        .expect("spawn 256 KiB thread")
        .join()
        .expect("thread completed without panic");
}

#[test]
fn given_dyn_and_result_annotations_when_declared_then_signature_and_call_round_trip() {
    use crate::{declare, BoundaryType, Limits, DEFAULT_FUEL};

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let f = declare("id_dyn", "(fn [^dyn d] d)").expect("declare ^dyn");
    assert_eq!(f.signature().to_string(), "(dyn) -> dyn");
    assert_eq!(f.signature().params, vec![BoundaryType::Dyn]);
    assert_eq!(f.signature().ret, BoundaryType::Dyn);

    let d = Value::dyn_val(DynVal::from_json(r#"{"a": 1, "b": [true, null]}"#).unwrap());
    let out = f
        .call(std::slice::from_ref(&d), &limits)
        .result
        .expect("call id_dyn");
    assert_eq!(out, d);

    let g = declare(
        "wrap_res",
        "(fn [^bool flag ^int x] (if flag (ok x) (err \"bad\")))",
    )
    .expect("declare result");
    assert_eq!(
        g.signature().to_string(),
        "(bool, int) -> (result int text)"
    );
    assert_eq!(
        g.signature().ret,
        BoundaryType::result(BoundaryType::Int, BoundaryType::Text)
    );
    assert_eq!(
        g.call(&[Value::Bool(true), Value::Int(42)], &limits)
            .result
            .unwrap(),
        Value::ok(Value::Int(42))
    );
    assert_eq!(
        g.call(&[Value::Bool(false), Value::Int(42)], &limits)
            .result
            .unwrap(),
        Value::err(Value::text("bad"))
    );
}

#[test]
fn given_decode_error_annotation_when_declared_then_resolves_to_record() {
    use crate::{declare, Limits, DEFAULT_FUEL};
    use std::sync::Arc;

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let f = declare(
        "mk_err",
        r#"(fn [^(result int DecodeError) r ^DecodeError e] (match r (ok n) (ok n) (err _) (err e)))"#,
    )
    .expect("declare with ^DecodeError");
    let expected_err = Value::record(BTreeMap::from([
        (Arc::from("expected"), Value::text("int")),
        (Arc::from("found"), Value::text("text")),
        (
            Arc::from("path"),
            Value::list(vec![Value::text("user"), Value::text("age")]),
        ),
    ]));
    assert_eq!(
        f.signature().params[1].to_string(),
        "{:expected text :found text :path (list text)}"
    );
    assert!(f.signature().params[1].matches_value(&expected_err));

    let g = declare(
        "mk_res",
        r#"(fn [^bool flag ^text msg]
             (if flag
               (ok 1)
               (err {:path ["user" "age"] :expected "int" :found msg})))"#,
    )
    .expect("declare mk_res");
    let out = g
        .call(&[Value::Bool(false), Value::text("text")], &limits)
        .result
        .expect("call mk_res");
    assert_eq!(out, Value::err(expected_err));
}

#[cfg(feature = "modules")]
#[test]
fn given_decode_error_alias_in_defsig_and_shadowing_when_declared_then_resolved_and_protected() {
    use crate::{declare_module, Dialect, Limits, DEFAULT_FUEL};
    use std::sync::Arc;

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let m = declare_module(
        &Dialect::new(),
        "decode_err_mod",
        r#"
        (defsig mk_err [text] -> (result int DecodeError))
        (def mk_err (fn [msg]
          (err {:path ["user" "age"] :expected "int" :found msg})))
        "#,
    )
    .expect("declare_module with DecodeError");
    let f = m.get("mk_err").expect("mk_err");
    assert_eq!(
        f.signature().to_string(),
        "(text) -> (result int {:expected text :found text :path (list text)})"
    );
    let out = f
        .call(&[Value::text("text")], &limits)
        .result
        .expect("call mk_err");
    let expected_err = Value::record(BTreeMap::from([
        (Arc::from("expected"), Value::text("int")),
        (Arc::from("found"), Value::text("text")),
        (
            Arc::from("path"),
            Value::list(vec![Value::text("user"), Value::text("age")]),
        ),
    ]));
    assert_eq!(out, Value::err(expected_err));

    for src in [
        "(deftype dyn int) (def f (fn [^int x] x))",
        "(deftype result int) (def f (fn [^int x] x))",
        "(deftype DecodeError int) (def f (fn [^int x] x))",
        "(defdata DecodeError A) (def f (fn [^int x] x))",
    ] {
        assert!(
            declare_module(&Dialect::new(), "shadow", src).is_err(),
            "expected shadowing to be rejected: {src}"
        );
    }
}

#[test]
fn given_result_match_when_exhaustive_and_non_exhaustive_then_typed_and_checked() {
    use crate::{declare, Limits, DEFAULT_FUEL};

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let f = declare(
        "unwrap_or",
        r#"
        (fn [^(result int text) r]
          (match r
            (ok n) n
            (err msg) (if (= msg "oops") 4 0)))
        "#,
    )
    .expect("declare exhaustive result match");
    assert_eq!(
        f.call(&[Value::ok(Value::Int(7))], &limits).result.unwrap(),
        Value::Int(7)
    );
    assert_eq!(
        f.call(&[Value::err(Value::text("oops"))], &limits)
            .result
            .unwrap(),
        Value::Int(4)
    );

    let missing_err = declare("bad1", "(fn [^(result int text) r] (match r (ok n) n))");
    assert!(
        missing_err.is_err(),
        "missing (err ...) must fail exhaustiveness"
    );

    let missing_ok = declare("bad2", "(fn [^(result int text) r] (match r (err e) e))");
    assert!(
        missing_ok.is_err(),
        "missing (ok ...) must fail exhaustiveness"
    );

    let with_wildcard = declare("wild", "(fn [^(result int text) r] (match r (ok n) n _ 0))")
        .expect("wildcard covers err");
    assert_eq!(
        with_wildcard
            .call(&[Value::err(Value::text("x"))], &limits)
            .result
            .unwrap(),
        Value::Int(0)
    );
}

#[test]
fn given_dyn_equality_and_ordering_when_checked_then_eq_works_and_ord_key_rejected() {
    use crate::{declare, Limits, DEFAULT_FUEL};

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let eq_fn = declare("eq_dyn", "(fn [^dyn a ^dyn b] (= a b))").expect("eq_dyn");
    let d1 = Value::dyn_val(DynVal::from_json("[1, 2]").unwrap());
    let d2 = Value::dyn_val(DynVal::from_json("[1, 2]").unwrap());
    let d3 = Value::dyn_val(DynVal::from_json("[1, 3]").unwrap());
    assert_eq!(
        eq_fn.call(&[d1.clone(), d2], &limits).result.unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        eq_fn.call(&[d1, d3], &limits).result.unwrap(),
        Value::Bool(false)
    );

    assert!(
        declare("lt_dyn", "(fn [^dyn a ^dyn b] (< a b))").is_err(),
        "dyn must not be Ord"
    );
    assert!(
        declare("map_dyn_key", "(fn [^dyn k] (hmap k 1))").is_err(),
        "dyn must not be a map key"
    );
    assert!(
        declare("set_dyn_elem", "(fn [^dyn k] (hset k))").is_err(),
        "dyn must not be a set element"
    );
}

#[test]
fn given_dyn_navigation_builtins_when_called_across_all_kinds_then_expected_results() {
    use crate::{declare, Limits, DEFAULT_FUEL};

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let kind_fn = declare("k", "(fn [^dyn d] (dyn/kind d))").expect("dyn/kind");
    let cases = [
        (DynVal::Null, "null"),
        (DynVal::Bool(true), "bool"),
        (DynVal::Int(1), "int"),
        (DynVal::Float(1.5), "float"),
        (DynVal::text("hi"), "text"),
        (DynVal::array(vec![]), "array"),
        (DynVal::object(BTreeMap::new()), "object"),
    ];
    for (val, expected) in cases {
        let out = kind_fn
            .call(&[Value::dyn_val(val)], &limits)
            .result
            .expect("call dyn/kind");
        assert_eq!(out, Value::text(expected));
    }

    let get_fn = declare("g", "(fn [^dyn d ^text k] (dyn/get d k))").expect("dyn/get");
    let obj = Value::dyn_val(DynVal::from_json(r#"{"v": 2, "name": "ok"}"#).unwrap());
    assert_eq!(
        get_fn
            .call(&[obj.clone(), Value::text("v")], &limits)
            .result
            .unwrap(),
        Value::some(Value::dyn_val(DynVal::Int(2)))
    );
    assert_eq!(
        get_fn
            .call(&[obj.clone(), Value::text("missing")], &limits)
            .result
            .unwrap(),
        Value::nil()
    );
    assert_eq!(
        get_fn
            .call(&[Value::dyn_val(DynVal::Int(1)), Value::text("v")], &limits)
            .result
            .unwrap(),
        Value::nil()
    );

    let at_fn = declare("a", "(fn [^dyn d ^int i] (dyn/at d i))").expect("dyn/at");
    let arr = Value::dyn_val(DynVal::from_json(r#"[10, "twenty"]"#).unwrap());
    assert_eq!(
        at_fn
            .call(&[arr.clone(), Value::Int(0)], &limits)
            .result
            .unwrap(),
        Value::some(Value::dyn_val(DynVal::Int(10)))
    );
    assert_eq!(
        at_fn
            .call(&[arr.clone(), Value::Int(1)], &limits)
            .result
            .unwrap(),
        Value::some(Value::dyn_val(DynVal::text("twenty")))
    );
    assert_eq!(
        at_fn
            .call(&[arr.clone(), Value::Int(-1)], &limits)
            .result
            .unwrap(),
        Value::nil()
    );
    assert_eq!(
        at_fn
            .call(&[arr.clone(), Value::Int(2)], &limits)
            .result
            .unwrap(),
        Value::nil()
    );
    assert_eq!(
        at_fn.call(&[obj, Value::Int(0)], &limits).result.unwrap(),
        Value::nil()
    );
}

#[test]
fn given_dyn_and_result_fn_when_round_tripped_through_artifact_and_command_then_works() {
    use crate::{
        declare, declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, CompiledFn,
        Dialect, Journal, Limits, StepResult, DEFAULT_FUEL,
    };

    let f = declare(
        "res_art",
        r#"
        (fn [^(result dyn text) r]
          (match r
            (ok d) (dyn/kind d)
            (err msg) msg))
        "#,
    )
    .expect("declare res_art");
    let text = f.to_artifact_text();
    let restored = CompiledFn::from_artifact_text(&text).expect("reload artifact");
    let limits = Limits::unbounded(DEFAULT_FUEL);
    assert_eq!(
        restored
            .call(&[Value::ok(Value::dyn_val(DynVal::Int(5)))], &limits)
            .result
            .unwrap(),
        Value::text("int")
    );
    assert_eq!(
        restored
            .call(&[Value::err(Value::text("nope"))], &limits)
            .result
            .unwrap(),
        Value::text("nope")
    );

    let dialect = Dialect::new().command(CommandSig::new(
        "fetch_json",
        vec![CommandType::Scalar(BoundaryType::Dyn)],
        CommandType::result(
            CommandType::Scalar(BoundaryType::Dyn),
            CommandType::Scalar(BoundaryType::Text),
        ),
    ));
    let cmd_fn = declare_with(&dialect, "run_cmd", "(fn [^dyn d] (fetch_json d))")
        .expect("declare_with dyn/result command");
    assert_eq!(
        cmd_fn.signature().to_string(),
        "(dyn) -> (result dyn text) ! {io}"
    );
    let arg = Value::dyn_val(DynVal::from_json(r#"{"q": 1}"#).unwrap());
    let mut journal = Journal::new();
    let climits = ChainLimits::unbounded(DEFAULT_FUEL);
    let step0 = cmd_fn.step(std::slice::from_ref(&arg), &journal, &climits);
    let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
        panic!("expected fetch_json command");
    };
    let reply = Value::ok(Value::dyn_val(DynVal::from_json(r#"[1, 2]"#).unwrap()));
    journal.push(command.name, command.args, reply.clone());
    let step1 = cmd_fn.step(&[arg], &journal, &climits);
    assert_eq!(step1.result.unwrap(), StepResult::Done(reply));
}
