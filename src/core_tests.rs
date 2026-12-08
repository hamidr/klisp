use crate::ast::Lambda;
use crate::eval::{run, Program, Stop};
use crate::testkit::*;
use crate::typer::{check_lambda, Inferred, PartialArities, TypeError};
use crate::types::Type;
use crate::value::Value;
use std::sync::Arc;

fn check_program(p: &(String, Arc<Lambda>, Program)) -> Result<Inferred, TypeError> {
    check_lambda(
        &p.0,
        &p.1,
        #[cfg(feature = "io")]
        &[],
        #[cfg(feature = "pipe")]
        &[],
    )
}

fn program(name: &str, lambda: Arc<Lambda>) -> (String, Arc<Lambda>, Program) {
    let prog = Program::new_single(
        Arc::from(name),
        &lambda,
        &PartialArities::new(),
        &crate::typer::RecoverPatTypes::new(),
        &crate::typer::EffectfulLambdas::new(),
        #[cfg(feature = "io")]
        Vec::new(),
        #[cfg(feature = "pipe")]
        Vec::new(),
    );
    (name.to_string(), lambda, prog)
}

fn eval(p: &(String, Arc<Lambda>, Program), args: Vec<Value>) -> Result<Value, Stop> {
    run(&p.2, args, 10_000_000).0
}

fn as_int(v: Result<Value, Stop>) -> i64 {
    match v {
        Ok(Value::Int(n)) => n,
        Ok(other) => panic!("not an int: {other:?}"),
        Err(_) => panic!("evaluation stopped"),
    }
}

#[test]
fn given_an_arithmetic_lambda_when_typed_then_signature_is_int_to_int() {
    let p = program("f", lam(&["n"], op("+", vec![var("n"), int(1)])));
    let sig = check_program(&p).unwrap();
    assert_eq!(sig.params, vec![Type::Int]);
    assert_eq!(sig.ret, Type::Int);
}

#[test]
fn given_an_arithmetic_lambda_when_called_then_it_computes() {
    let p = program(
        "f",
        lam(
            &["a", "b"],
            op("+", vec![var("a"), op("*", vec![var("b"), int(2)])]),
        ),
    );
    check_program(&p).unwrap();
    assert_eq!(as_int(eval(&p, vec![Value::Int(3), Value::Int(4)])), 11);
}

#[test]
fn given_a_self_recursive_tail_loop_when_run_100000_times_then_it_does_not_grow_the_stack() {
    let body = iff(
        op("=", vec![var("n"), int(0)]),
        var("acc"),
        call(vec![
            var("loop"),
            op("-", vec![var("n"), int(1)]),
            op("+", vec![var("acc"), var("n")]),
        ]),
    );
    let p = program("loop", lam(&["n", "acc"], body));
    check_program(&p).unwrap();
    assert_eq!(
        as_int(eval(&p, vec![Value::Int(100_000), Value::Int(0)])),
        5_000_050_000
    );
}

#[test]
fn given_branches_of_different_types_when_typed_then_the_error_names_both() {
    let p = program("f", lam(&["x"], iff(var("x"), int(1), text("a"))));
    let err = check_program(&p).unwrap_err();
    assert_eq!(err.msg, "expected int, found text");
}

#[test]
fn given_a_non_bool_condition_when_typed_then_it_is_refused() {
    let p = program("f", lam(&["x"], iff(int(1), var("x"), var("x"))));
    let err = check_program(&p).unwrap_err();
    assert_eq!(err.msg, "expected bool, found int");
}

#[test]
fn given_an_unknown_symbol_when_typed_then_the_error_names_it() {
    let p = program("f", lam(&["x"], op("frobnicate", vec![var("x")])));
    let err = check_program(&p).unwrap_err();
    assert_eq!(err.msg, "unknown symbol `frobnicate`");
}

#[test]
fn given_a_wrong_arity_call_when_typed_then_it_is_refused() {
    let p = program("f", lam(&["x"], op("+", vec![var("x")])));
    assert!(check_program(&p).is_err());
}

#[test]
fn given_a_match_on_a_list_when_run_then_it_walks_the_list() {
    let body = matches(
        var("xs"),
        vec![
            (pnil_list(), int(0)),
            (
                pcons(pwild(), pvar("rest")),
                op("+", vec![int(1), call(vec![var("len"), var("rest")])]),
            ),
        ],
    );
    let p = program("len", lam(&["xs"], body));
    check_program(&p).unwrap();
    let xs = Value::List(crate::value::ListVal::new(vec![
        Value::Int(7),
        Value::Int(8),
        Value::Int(9),
    ]));
    assert_eq!(as_int(eval(&p, vec![xs])), 3);
}

#[test]
fn given_a_match_without_a_catch_all_when_typed_then_it_is_refused() {
    let body = matches(var("xs"), vec![(pcons(pwild(), pwild()), int(1))]);
    let p = program("f", lam(&["xs"], body));
    let err = check_program(&p).unwrap_err();
    assert_eq!(err.msg, "match is not exhaustive: add a `_` arm");
}

#[test]
fn given_map_fold_and_filter_when_run_then_closures_apply_per_element() {
    let xs = list(vec![int(1), int(2), int(3), int(4)]);
    let doubled = op(
        "map",
        vec![lambda_expr(&["x"], op("*", vec![var("x"), int(2)])), xs],
    );
    let evens_of_doubled = op(
        "filter",
        vec![
            lambda_expr(&["x"], op(">", vec![var("x"), int(4)])),
            doubled,
        ],
    );
    let body = op("fold", vec![var("+"), int(0), evens_of_doubled]);
    let p = program("f", lam(&[], body));
    check_program(&p).unwrap();
    assert_eq!(as_int(eval(&p, vec![])), 14);
}

#[test]
fn given_let_when_run_then_the_binding_is_visible_in_the_body() {
    let body = let1(
        "m",
        op("*", vec![var("x"), int(3)]),
        op("+", vec![var("m"), var("m")]),
    );
    let p = program("f", lam(&["x"], body));
    check_program(&p).unwrap();
    assert_eq!(as_int(eval(&p, vec![Value::Int(5)])), 30);
}

#[test]
fn given_a_never_ending_loop_when_run_then_it_stops_on_fuel() {
    let body = call(vec![var("spin"), var("n")]);
    let p = program("spin", lam(&["n"], body));
    check_program(&p).unwrap();
    let (result, used) = run(&p.2, vec![Value::Int(1)], 1_000);
    assert!(matches!(result, Err(Stop::Fuel)));
    assert_eq!(used, 1_000);
}

#[test]
fn given_text_chars_and_str_when_composed_then_text_round_trips() {
    let body = op(
        "str",
        vec![op("reverse", vec![op("chars", vec![var("s")])])],
    );
    let p = program("f", lam(&["s"], body));
    let sig = check_program(&p).unwrap();
    assert_eq!(sig.ret, Type::Text);
    let out = eval(&p, vec![Value::text("abc")]);
    assert!(matches!(&out, Ok(Value::Text(t)) if &**t == "cba"));
}

#[test]
fn given_a_long_loop_recur_when_run_with_small_fuel_then_it_stops_on_fuel() {
    let c = crate::compile_core(
        "spin_loop",
        "(fn [n]
           (loop [i n]
             (if (= i 0)
               0
               (recur (- i 1)))))",
    )
    .expect("compile_core");
    let (result, used) = run(&c.program, vec![Value::Int(100_000)], 500);
    assert!(matches!(result, Err(Stop::Fuel)));
    assert_eq!(used, 500);
}

#[test]
fn given_a_loop_recur_when_run_100000_times_then_it_does_not_grow_the_stack() {
    let c = crate::compile_core(
        "big_loop",
        "(fn [n]
           (loop [i n acc 0]
             (if (= i 0)
               acc
               (recur (- i 1) (+ acc i)))))",
    )
    .expect("compile_core");
    let (result, _) = run(&c.program, vec![Value::Int(100_000)], 10_000_000);
    assert_eq!(as_int(result), 5_000_050_000);
}
