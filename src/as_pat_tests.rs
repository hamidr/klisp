use crate::{declare, declare_with, free_symbols, CompiledFn, Dialect, Limits, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

fn compile(source: &str) -> CompiledFn {
    match declare("as_pat_test", source) {
        Ok(f) => f,
        Err(d) => panic!("{}", d.render("as_pat_test", source)),
    }
}

fn call_val(source: &str, args: &[Value]) -> Value {
    let f = compile(source);
    let out = f.call(args, &Limits::unbounded(10_000));
    out.result.unwrap_or_else(|e| panic!("call failed: {e:?}"))
}

fn rec(fields: &[(&str, Value)]) -> Value {
    let mut map: BTreeMap<Arc<str>, Value> = BTreeMap::new();
    for (k, v) in fields {
        map.insert(Arc::from(*k), v.clone());
    }
    Value::record(map)
}

#[test]
fn given_record_keys_as_in_fn_when_called_then_fields_and_whole_record_bind() {
    let v = call_val(
        "(fn [{:keys [a b] :as r}] (tuple (+ a b) (+ (:c r) 0)))",
        &[rec(&[
            ("a", Value::Int(10)),
            ("b", Value::Int(20)),
            ("c", Value::Int(5)),
        ])],
    );
    assert_eq!(v, Value::tuple(vec![Value::Int(30), Value::Int(5)]));
}

#[test]
fn given_record_as_before_keys_when_called_then_fields_and_whole_record_bind() {
    let v = call_val(
        "(fn [{:as r :keys [a b]}] (tuple (+ a b) (+ (:c r) 0)))",
        &[rec(&[
            ("a", Value::Int(3)),
            ("b", Value::Int(4)),
            ("c", Value::Int(9)),
        ])],
    );
    assert_eq!(v, Value::tuple(vec![Value::Int(7), Value::Int(9)]));
}

#[test]
fn given_record_field_map_as_in_fn_let_loop_match_then_all_bind_whole() {
    let r = rec(&[("a", Value::Int(2)), ("b", Value::Int(3))]);

    let v_fn = call_val(
        "(fn [{:a x :as whole :b y}] (+ (+ x y) (:a whole)))",
        std::slice::from_ref(&r),
    );
    assert_eq!(v_fn, Value::Int(7));

    let v_let = call_val(
        "(fn [in] (let [{:a x :b y :as whole} in] (+ (+ x y) (:b whole))))",
        std::slice::from_ref(&r),
    );
    assert_eq!(v_let, Value::Int(8));

    let v_loop = call_val(
        "(fn [in] (loop [{:keys [a] :as cur} in acc 0] (if (= a 0) (+ acc (:b cur)) (recur (assoc cur :a (- a 1)) (+ acc a)))))",
        std::slice::from_ref(&r),
    );
    assert_eq!(v_loop, Value::Int(6));

    let v_match = call_val(
        "(fn [in] (match in {:a 0 :as whole} (:b whole) {:a x :as whole} (+ x (:b whole))))",
        &[r],
    );
    assert_eq!(v_match, Value::Int(5));
}

#[test]
fn given_tuple_as_in_fn_let_loop_match_then_all_bind_whole() {
    let pair = Value::tuple(vec![Value::Int(4), Value::Int(6)]);

    let v_fn = call_val(
        "(fn [(tuple a b :as p)] (+ (+ a b) (fst p)))",
        std::slice::from_ref(&pair),
    );
    assert_eq!(v_fn, Value::Int(14));

    let v_let = call_val(
        "(fn [in] (let [(tuple a b :as p) in] (+ (+ a b) (snd p))))",
        std::slice::from_ref(&pair),
    );
    assert_eq!(v_let, Value::Int(16));

    let v_loop = call_val(
        "(fn [in] (loop [(tuple a b :as p) in] (if (= a 0) (snd p) (recur (tuple (- a 1) (+ b 1))))))",
        std::slice::from_ref(&pair),
    );
    assert_eq!(v_loop, Value::Int(10));

    let v_match = call_val(
        "(fn [in] (match in (tuple 0 _ :as p) (snd p) (tuple a b :as p) (+ a (snd p))))",
        &[pair],
    );
    assert_eq!(v_match, Value::Int(10));
}

#[test]
fn given_nested_as_and_closure_capture_when_called_then_all_binders_resolve() {
    let arg = Value::tuple(vec![
        rec(&[("x", Value::Int(10)), ("extra", Value::Int(7))]),
        Value::Int(3),
    ]);
    let v = call_val(
        "(fn [(tuple {:keys [x] :as r} y :as pair)] (let [f (fn [z] (+ (+ x y) (+ (:extra r) (+ (snd pair) z))))] (f 1)))",
        &[arg],
    );
    assert_eq!(v, Value::Int(24));
}

#[test]
fn given_recover_with_record_and_tuple_as_when_failing_then_whole_is_bound() {
    let v_rec = call_val(
        "(fn [x] (recover (fail {:code x :msg \"boom\"}) {:code c :as err} (if (= (:msg err) \"boom\") (+ c 4) 0)))",
        &[Value::Int(40)],
    );
    assert_eq!(v_rec, Value::Int(44));

    let v_tup = call_val(
        "(fn [x] (recover (fail (tuple x 5)) (tuple a b :as p) (+ (+ a b) (fst p))))",
        &[Value::Int(3)],
    );
    assert_eq!(v_tup, Value::Int(11));
}

#[test]
fn given_match_with_as_then_exhaustiveness_is_preserved() {
    let ok = declare(
        "exh_ok",
        "(fn [p] (match p (tuple true _ :as whole) (+ (snd whole) 0) (tuple false _ :as whole) (+ (snd whole) 1)))",
    );
    assert!(ok.is_ok(), "expected exhaustive match, got {:?}", ok.err());

    let rec_ok = declare(
        "exh_rec_ok",
        "(fn [r] (match r {:flag true :as whole} (+ (:n whole) 0) {:flag false :as whole} (+ (:n whole) 1)))",
    );
    assert!(
        rec_ok.is_ok(),
        "expected exhaustive record match, got {:?}",
        rec_ok.err()
    );

    let non_exh = declare(
        "exh_miss",
        "(fn [p] (match p (tuple true _ :as whole) (+ (snd whole) 0)))",
    );
    assert!(non_exh.is_err(), "expected non-exhaustive match error");
}

#[test]
fn given_artifact_with_out_of_bounds_as_slot_when_loaded_then_rejected() {
    let f = compile("(fn [p] (match p (tuple a b :as whole) (+ a (snd whole))))");
    let text = f.to_artifact_text();
    let needle = "[\"as\" ";
    let at = text.find(needle).expect("artifact should contain as rule");
    let after = &text[at + needle.len()..];
    let space = after.find(' ').expect("slot delimiter");
    let corrupted = format!("{}{}{}{}", &text[..at], needle, "999", &after[space..]);
    let err = CompiledFn::from_artifact_text(&corrupted)
        .expect_err("out-of-bounds as slot must be rejected");
    assert!(
        err.to_string().contains("out of bounds"),
        "unexpected artifact error: {err}"
    );
}

#[test]
fn given_match_with_as_when_round_tripped_through_artifact_text_then_behavior_matches() {
    let f = compile(
        "(fn [x] (match x (tuple {:keys [a] :as r} b :as pair) (+ (+ a b) (+ (:extra r) (snd pair)))))",
    );
    let text = f.to_artifact_text();
    let loaded = CompiledFn::from_artifact_text(&text).expect("artifact round-trip");
    let arg = Value::tuple(vec![
        rec(&[("a", Value::Int(2)), ("extra", Value::Int(5))]),
        Value::Int(3),
    ]);
    let out = loaded
        .call(&[arg], &Limits::unbounded(10_000))
        .result
        .expect("loaded call");
    assert_eq!(out, Value::Int(13));
}

#[test]
fn given_as_patterns_when_collecting_free_symbols_then_as_binders_are_excluded() {
    let dialect = Dialect::new();
    let free_rec = free_symbols(
        &dialect,
        "(fn [{:keys [a] :as whole}] (+ a (+ (:b whole) outer_var)))",
    )
    .expect("free_symbols record");
    assert!(free_rec.contains("outer_var"));
    assert!(!free_rec.contains("whole"));
    assert!(!free_rec.contains("a"));

    let free_tup = free_symbols(
        &dialect,
        "(fn [(tuple a b :as pair)] (+ a (+ (snd pair) outer_var)))",
    )
    .expect("free_symbols tuple");
    assert!(free_tup.contains("outer_var"));
    assert!(!free_tup.contains("pair"));
}

#[test]
fn given_reserved_name_when_used_as_as_target_then_rejected() {
    let dialect = Dialect::new().reserve_names(["secret"]);

    let err_rec = declare_with(&dialect, "t", "(fn [{:keys [a] :as secret}] (:a secret))")
        .expect_err("reserved record :as target must fail");
    assert!(
        err_rec.message.contains("reserved"),
        "unexpected error: {}",
        err_rec.message
    );

    let err_tup = declare_with(&dialect, "t", "(fn [(tuple a b :as secret)] (fst secret))")
        .expect_err("reserved tuple :as target must fail");
    assert!(
        err_tup.message.contains("reserved"),
        "unexpected error: {}",
        err_tup.message
    );
}

#[test]
fn given_invalid_as_patterns_when_declared_then_all_are_refused() {
    let cases = [
        "(fn [{:keys [a] :as r1 :as r2}] a)",
        "(fn [{:keys [a b] :as a}] a)",
        "(fn [{:a x :as x}] x)",
        "(fn [{:keys [a] :as 1}] a)",
        "(fn [{:keys [a] :as _}] a)",
        "(fn [{:keys [a] :as Foo/Bar}] a)",
        "(fn [{:as r}] r)",
        "(fn [(tuple a b :as p1 :as p2)] a)",
        "(fn [(tuple a b :as a)] a)",
        "(fn [(tuple {:keys [x] :as r} y :as r)] x)",
        "(fn [(tuple a b :as 1)] a)",
        "(fn [(tuple a b :as _)] a)",
        "(fn [(tuple a b :as Foo/Bar)] a)",
        "(fn [(tuple a :as p)] a)",
        "(fn [(tuple :as p)] p)",
        "(fn [(tuple a :as p b)] a)",
        "(fn [(tuple a b :as)] a)",
        "(fn [xs] (match xs [a b :as p1 :as p2] a _ 0))",
        "(fn [xs] (match xs [a b :as a] a _ 0))",
        "(fn [xs] (match xs [a :as p b] a _ 0))",
        "(fn [xs] (match xs [a b :as] a _ 0))",
    ];
    for src in cases {
        assert!(
            declare("bad_as", src).is_err(),
            "expected error for invalid pattern: {src}"
        );
    }
}
