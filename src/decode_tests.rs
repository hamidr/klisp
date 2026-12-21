use crate::{
    declare, declare_with, Budget, BudgetExceeded, CallError, CompiledFn, Dialect, DynVal,
    HostDynCodec, Limits, OpaqueTypeSpec, Value, DEFAULT_FUEL,
};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct UuidCodec;

impl HostDynCodec for UuidCodec {
    fn decode(&self, value: &DynVal) -> Result<Vec<u8>, String> {
        let DynVal::Text(s) = value else {
            return Err(format!("expected uuid string, found {}", value.kind_name()));
        };
        if s.len() != 36 || !s.starts_with("uuid:") {
            return Err(format!("invalid uuid `{s}`"));
        }
        Ok(s.as_bytes().to_vec())
    }

    fn encode(&self, bytes: &[u8]) -> Result<DynVal, String> {
        let s = std::str::from_utf8(bytes).map_err(|_| "invalid utf-8 in uuid".to_string())?;
        if !s.starts_with("uuid:") {
            return Err("corrupt uuid bytes".to_string());
        }
        Ok(DynVal::text(s))
    }
}

struct CapBudget {
    max: usize,
    used: AtomicUsize,
}

impl CapBudget {
    fn new(max: usize) -> Self {
        Self {
            max,
            used: AtomicUsize::new(0),
        }
    }
}

impl Budget for CapBudget {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        let prev = self.used.fetch_add(bytes, Ordering::Relaxed);
        if prev.saturating_add(bytes) > self.max {
            self.used.fetch_sub(bytes, Ordering::Relaxed);
            return Err(BudgetExceeded);
        }
        Ok(())
    }

    fn release(&self, bytes: usize) {
        self.used.fetch_sub(bytes, Ordering::Relaxed);
    }
}

#[test]
fn given_scalars_and_containers_when_decoded_and_encoded_then_round_trip_matches() {
    let limits = Limits::unbounded(DEFAULT_FUEL);

    let f_int = declare("dec_int", "(fn [^dyn d] (decode int d))").unwrap();
    assert_eq!(
        f_int.signature().to_string(),
        "(dyn) -> (result int {:expected text :found text :path (list text)})"
    );
    assert_eq!(
        f_int
            .call(&[Value::dyn_val(DynVal::Int(42))], &limits)
            .result
            .unwrap(),
        Value::ok(Value::Int(42))
    );

    let f_enc_int = declare("enc_int", "(fn [^int x] (encode x))").unwrap();
    assert_eq!(f_enc_int.signature().to_string(), "(int) -> dyn");
    assert_eq!(
        f_enc_int.call(&[Value::Int(42)], &limits).result.unwrap(),
        Value::dyn_val(DynVal::Int(42))
    );

    let f_float = declare("dec_float", "(fn [^dyn d] (decode float d))").unwrap();
    assert_eq!(
        f_float
            .call(&[Value::dyn_val(DynVal::Int(7))], &limits)
            .result
            .unwrap(),
        Value::ok(Value::Float(7.0))
    );
    assert_eq!(
        f_float
            .call(&[Value::dyn_val(DynVal::float(2.5).unwrap())], &limits)
            .result
            .unwrap(),
        Value::ok(Value::Float(2.5))
    );

    let err_int_from_float = f_int
        .call(&[Value::dyn_val(DynVal::float(1.0).unwrap())], &limits)
        .result
        .unwrap();
    assert!(matches!(err_int_from_float, Value::Result(Err(_))));

    let f_unit = declare("dec_unit", "(fn [^dyn d] (decode unit d))").unwrap();
    assert_eq!(
        f_unit
            .call(&[Value::dyn_val(DynVal::Null)], &limits)
            .result
            .unwrap(),
        Value::ok(Value::Unit)
    );
    let f_enc_unit = declare("enc_unit", "(fn [^unit u] (encode u))").unwrap();
    assert_eq!(
        f_enc_unit.call(&[Value::Unit], &limits).result.unwrap(),
        Value::dyn_val(DynVal::Null)
    );

    let f_opt = declare("dec_opt", "(fn [^dyn d] (decode (option int) d))").unwrap();
    assert_eq!(
        f_opt
            .call(&[Value::dyn_val(DynVal::Null)], &limits)
            .result
            .unwrap(),
        Value::ok(Value::nil())
    );
    assert_eq!(
        f_opt
            .call(&[Value::dyn_val(DynVal::Int(9))], &limits)
            .result
            .unwrap(),
        Value::ok(Value::some(Value::Int(9)))
    );

    let f_rt = declare(
        "rt_complex",
        "(fn [^dyn d] (match (decode {:nums (list int) :pair (tuple bool text) :m (map text int) :raw dyn} d) (ok v) (ok (encode v)) (err e) (err e)))",
    )
    .unwrap();
    let input = DynVal::from_json(
        r#"{"m":{"a":1,"b":2},"nums":[10,20],"pair":[true,"hi"],"raw":{"k":[null,3]}}"#,
    )
    .unwrap();
    let out = f_rt
        .call(&[Value::dyn_val(input.clone())], &limits)
        .result
        .unwrap();
    assert_eq!(out, Value::ok(Value::dyn_val(input)));
}

#[test]
fn given_closed_record_when_extra_keys_or_missing_optional_then_decodes_cleanly() {
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let f = declare(
        "dec_user",
        "(fn [^dyn d] (decode {:name text :nick (option text)} d))",
    )
    .unwrap();

    let with_extra =
        DynVal::from_json(r#"{"name":"ada","extra":123,"nested":{"x":true}}"#).unwrap();
    let res = f
        .call(&[Value::dyn_val(with_extra)], &limits)
        .result
        .unwrap();
    let expected = Value::ok(Value::record(BTreeMap::from([
        (Arc::from("name"), Value::text("ada")),
        (Arc::from("nick"), Value::nil()),
    ])));
    assert_eq!(res, expected);

    let missing_req = DynVal::from_json(r#"{"nick":"a"}"#).unwrap();
    let res = f
        .call(&[Value::dyn_val(missing_req)], &limits)
        .result
        .unwrap();
    let expected_err = Value::err(Value::record(BTreeMap::from([
        (Arc::from("expected"), Value::text("text")),
        (Arc::from("found"), Value::text("missing")),
        (Arc::from("path"), Value::list(vec![Value::text("name")])),
    ])));
    assert_eq!(res, expected_err);
}

#[test]
fn given_nested_mismatch_when_decoded_then_error_reports_exact_path() {
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let f = declare(
        "dec_nested",
        "(fn [^dyn d] (decode {:users (list {:age int})} d))",
    )
    .unwrap();
    let bad = DynVal::from_json(r#"{"users":[{"age":30},{"age":"nope"}]}"#).unwrap();
    let res = f.call(&[Value::dyn_val(bad)], &limits).result.unwrap();
    let expected = Value::err(Value::record(BTreeMap::from([
        (Arc::from("expected"), Value::text("int")),
        (Arc::from("found"), Value::text("text")),
        (
            Arc::from("path"),
            Value::list(vec![
                Value::text("users"),
                Value::text("[1]"),
                Value::text("age"),
            ]),
        ),
    ])));
    assert_eq!(res, expected);
}

#[cfg(feature = "modules")]
#[test]
fn given_defdata_enum_when_decoded_and_encoded_then_unit_and_payload_variants_work() {
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let m = crate::declare_module(
        &Dialect::new().with_standard_prelude(),
        "enum_codec",
        r#"
(defdata Event Ping (Order int))
(defn dec-event [^dyn d] (decode Event d))
(defn enc-event [^Event e] (encode e))
"#,
    )
    .unwrap();
    let dec = m.get("dec-event").unwrap();
    let enc = m.get("enc-event").unwrap();

    let ping_dyn = DynVal::from_json(r#""Ping""#).unwrap();
    let ping_val = dec
        .call(&[Value::dyn_val(ping_dyn.clone())], &limits)
        .result
        .unwrap();
    assert_eq!(
        ping_val,
        Value::ok(Value::variant_with_ordinal("Event", "Ping", 0, None))
    );
    let re_ping = enc
        .call(
            &[Value::variant_with_ordinal("Event", "Ping", 0, None)],
            &limits,
        )
        .result
        .unwrap();
    assert_eq!(re_ping, Value::dyn_val(ping_dyn));

    let order_dyn = DynVal::from_json(r#"{"tag":"Order","value":99}"#).unwrap();
    let order_val = dec
        .call(&[Value::dyn_val(order_dyn.clone())], &limits)
        .result
        .unwrap();
    assert_eq!(
        order_val,
        Value::ok(Value::variant_with_ordinal(
            "Event",
            "Order",
            1,
            Some(Value::Int(99))
        ))
    );
    let re_order = enc
        .call(
            &[Value::variant_with_ordinal(
                "Event",
                "Order",
                1,
                Some(Value::Int(99)),
            )],
            &limits,
        )
        .result
        .unwrap();
    assert_eq!(re_order, Value::dyn_val(order_dyn));

    let bad_payload = DynVal::from_json(r#"{"tag":"Order","value":"bad"}"#).unwrap();
    let bad_res = dec
        .call(&[Value::dyn_val(bad_payload)], &limits)
        .result
        .unwrap();
    assert_eq!(
        bad_res,
        Value::err(Value::record(BTreeMap::from([
            (Arc::from("expected"), Value::text("int")),
            (Arc::from("found"), Value::text("text")),
            (Arc::from("path"), Value::list(vec![Value::text("value")])),
        ])))
    );
}

#[test]
fn given_unsupported_codec_types_when_compiled_then_rejected_at_compile_time() {
    let err_fn = declare("bad_fn", "(fn [^dyn d] (decode (fn [int] int) d))").unwrap_err();
    assert!(err_fn.message.contains("function"), "{err_fn:?}");
    let err_pipe = declare("bad_pipe", "(fn [^dyn d] (decode (pipe int) d))").unwrap_err();
    assert!(err_pipe.message.contains("pipe"), "{err_pipe:?}");
    let err_open = declare("bad_open", "(fn [^dyn d] (decode (open {:a int}) d))").unwrap_err();
    assert!(err_open.message.contains("open record"), "{err_open:?}");
    let err_map = declare("bad_map_key", "(fn [^dyn d] (decode (map int text) d))").unwrap_err();
    assert!(err_map.message.contains("text"), "{err_map:?}");
    let err_set = declare("bad_set", "(fn [^dyn d] (decode (set int) d))").unwrap_err();
    assert!(err_set.message.contains("set"), "{err_set:?}");
    let err_poly = declare("bad_poly_enc", "(fn [x] (encode x))").unwrap_err();
    assert!(err_poly.message.contains("monomorphic"), "{err_poly:?}");
    assert!(declare("bad_dec_arg", "(fn [^int x] (decode int x))").is_err());

    let no_codec_dialect = Dialect::new().opaque_type(OpaqueTypeSpec::new("pg/uuid"));
    let err_dec_opaque = declare_with(
        &no_codec_dialect,
        "dec_no_codec",
        "(fn [^dyn d] (decode pg/uuid d))",
    )
    .unwrap_err();
    assert!(
        err_dec_opaque.message.contains("opaque_dyn_codec"),
        "{err_dec_opaque:?}"
    );
    let err_enc_opaque = declare_with(
        &no_codec_dialect,
        "enc_no_codec",
        "(fn [^pg/uuid u] (encode u))",
    )
    .unwrap_err();
    assert!(
        err_enc_opaque.message.contains("opaque_dyn_codec"),
        "{err_enc_opaque:?}"
    );
}

#[test]
fn given_dialect_opaque_dyn_codec_validation_when_invalid_then_rejected() {
    let unregistered = Dialect::new().opaque_dyn_codec("pg/uuid", UuidCodec);
    assert!(unregistered.validate_opaque_types().is_err());

    let duplicate = Dialect::new()
        .opaque_type(OpaqueTypeSpec::new("pg/uuid"))
        .opaque_dyn_codec("pg/uuid", UuidCodec)
        .opaque_dyn_codec("pg/uuid", UuidCodec);
    assert!(duplicate.validate_opaque_types().is_err());
}

#[test]
fn given_host_opaque_dyn_codec_when_decoded_encoded_and_reloaded_then_works_and_checks_dialect() {
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let dialect = Dialect::new()
        .opaque_type(OpaqueTypeSpec::new("pg/uuid"))
        .opaque_dyn_codec("pg/uuid", UuidCodec);

    let f_dec = declare_with(
        &dialect,
        "dec_row",
        "(fn [^dyn d] (decode {:id pg/uuid :label text} d))",
    )
    .unwrap();
    let f_enc = declare_with(
        &dialect,
        "enc_row",
        "(fn [^{:id pg/uuid :label text} r] (encode r))",
    )
    .unwrap();

    let valid_uuid = "uuid:1234567890123456789012345678901";
    let input = DynVal::from_json(&format!(r#"{{"id":"{valid_uuid}","label":"ok"}}"#)).unwrap();
    let decoded = f_dec
        .call(&[Value::dyn_val(input.clone())], &limits)
        .result
        .unwrap();
    let expected_rec = Value::record(BTreeMap::from([
        (
            Arc::from("id"),
            Value::opaque_bytes("pg/uuid", valid_uuid.as_bytes().to_vec()),
        ),
        (Arc::from("label"), Value::text("ok")),
    ]));
    assert_eq!(decoded, Value::ok(expected_rec.clone()));

    let encoded = f_enc.call(&[expected_rec], &limits).result.unwrap();
    assert_eq!(encoded, Value::dyn_val(input.clone()));

    let bad_uuid = DynVal::from_json(r#"{"id":"not-a-uuid","label":"ok"}"#).unwrap();
    let dec_err = f_dec
        .call(&[Value::dyn_val(bad_uuid)], &limits)
        .result
        .unwrap();
    assert_eq!(
        dec_err,
        Value::err(Value::record(BTreeMap::from([
            (Arc::from("expected"), Value::text("pg/uuid")),
            (Arc::from("found"), Value::text("invalid uuid `not-a-uuid`")),
            (Arc::from("path"), Value::list(vec![Value::text("id")])),
        ])))
    );

    let bad_opaque = Value::record(BTreeMap::from([
        (
            Arc::from("id"),
            Value::opaque_bytes("pg/uuid", b"bad-bytes".to_vec()),
        ),
        (Arc::from("label"), Value::text("ok")),
    ]));
    let enc_err = f_enc.call(&[bad_opaque], &limits).result.unwrap_err();
    assert!(matches!(enc_err, CallError::Body { .. }));

    let artifact = f_dec.to_artifact_text();
    assert!(artifact.contains(":dyn_schemas"));
    assert!(artifact.contains(":opaque_codecs"));

    assert!(CompiledFn::from_artifact_text(&artifact).is_err());

    let missing_codec_dialect = Dialect::new().opaque_type(OpaqueTypeSpec::new("pg/uuid"));
    assert!(
        CompiledFn::from_artifact_text_with_dialect(&missing_codec_dialect, &artifact).is_err()
    );

    let reloaded = CompiledFn::from_artifact_text_with_dialect(&dialect, &artifact).unwrap();
    assert_eq!(
        reloaded
            .call(&[Value::dyn_val(input)], &limits)
            .result
            .unwrap(),
        decoded
    );
}

#[test]
fn given_memory_budget_when_decoding_or_encoding_large_dyn_then_charges_budget() {
    let f = declare("dec_list", "(fn [^dyn d] (decode (list text) d))").unwrap();
    let big = DynVal::array(
        (0..200)
            .map(|i| DynVal::text(format!("item-{i:04}")))
            .collect(),
    );
    let tiny = CapBudget::new(64);
    let limits = Limits::unbounded(DEFAULT_FUEL).with_budget(&tiny);
    let err = f.call(&[Value::dyn_val(big)], &limits).result.unwrap_err();
    assert!(matches!(err, CallError::Memory));
}

#[test]
fn given_non_opaque_codec_fn_when_serialized_to_artifact_then_reloads_without_dialect() {
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let f = declare("rt_rec", "(fn [^dyn d] (decode {:a int :b text} d))").unwrap();
    let text = f.to_artifact_text();
    assert!(text.contains(":dyn_schemas"));
    assert!(!text.contains(":opaque_codecs"));
    let reloaded = CompiledFn::from_artifact_text(&text).unwrap();
    let input = DynVal::from_json(r#"{"a":7,"b":"ok"}"#).unwrap();
    assert_eq!(
        reloaded
            .call(&[Value::dyn_val(input)], &limits)
            .result
            .unwrap(),
        Value::ok(Value::record(BTreeMap::from([
            (Arc::from("a"), Value::Int(7)),
            (Arc::from("b"), Value::text("ok")),
        ])))
    );
}

#[test]
fn given_lazy_values_when_passed_to_decode_and_encode_then_forced_cleanly() {
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let f_dec = declare("dec_lazy", "(fn [^dyn d] (let [x 'd] (decode int x)))").unwrap();
    assert_eq!(
        f_dec
            .call(&[Value::dyn_val(DynVal::Int(12))], &limits)
            .result
            .unwrap(),
        Value::ok(Value::Int(12))
    );

    let f_enc = declare(
        "enc_lazy",
        "(fn [^int n] (let [x '(+ n 1)] (encode {:v x :xs [x]})))",
    )
    .unwrap();
    assert_eq!(
        f_enc.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::dyn_val(DynVal::from_json(r#"{"v":6,"xs":[6]}"#).unwrap())
    );
}

#[test]
fn given_deep_dyn_schema_when_dropped_on_small_stack_then_no_overflow() {
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut s = crate::decode::DynSchema::Int;
            for _ in 0..10_000 {
                s = crate::decode::DynSchema::List(Box::new(s));
            }
            let cloned = s.clone();
            assert_eq!(s, cloned);
            drop(cloned);
            drop(s);
        })
        .expect("spawn small-stack thread");
    handle.join().expect("deep DynSchema drop/clone/eq");
}
