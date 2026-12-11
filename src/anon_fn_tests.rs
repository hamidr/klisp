use crate::declare;

#[test]
fn given_hash_fn_unary_when_declared_then_refused_with_diagnostic() {
    let err = declare("anon_unary", "#fn (+ % 1)").expect_err("#fn must be rejected");
    assert!(
        !err.message.is_empty(),
        "expected diagnostic message for #fn refusal"
    );
}

#[test]
fn given_hash_fn_binary_when_declared_then_refused_with_diagnostic() {
    let err = declare("anon_binary", "#fn (+ %1 %2)").expect_err("#fn must be rejected");
    assert!(!err.message.is_empty());
}

#[test]
fn given_hash_fn_in_higher_order_call_when_declared_then_refused_with_diagnostic() {
    let err = declare("anon_hof", "(fn [xs] (map #fn (+ % 1) xs))")
        .expect_err("nested #fn in expression must be rejected");
    assert!(!err.message.is_empty());
}
