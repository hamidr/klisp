use crate::eval::{run, Program, Stop};
use crate::ir::{IrArena, LambdaId};
use crate::lower::TypeAliases;
use crate::testkit::IrBuilder;
use crate::typer::{
    check_lambda, EffectfulLambdas, EffectfulPartials, Inferred, PartialArities, RecoverPatTypes,
    TypeError,
};
use crate::types::TypeId;
use crate::value::Value;
use std::sync::Arc;

struct TestProg {
    name: String,
    ir: IrArena,
    root: LambdaId,
    program: Program,
}

fn check_program(p: &TestProg) -> Result<Inferred, TypeError> {
    let aliases = TypeAliases::new();
    check_lambda(
        &p.ir,
        &aliases,
        &p.name,
        p.root,
        #[cfg(feature = "io")]
        &[],
        #[cfg(feature = "pipe")]
        &[],
    )
}

fn program(name: &str, ir: IrArena, root: LambdaId) -> TestProg {
    let prog = Program::new_single(
        Arc::from(name),
        &ir,
        root,
        &PartialArities::new(),
        &RecoverPatTypes::new(),
        &EffectfulLambdas::new(),
        &EffectfulPartials::new(),
        #[cfg(feature = "io")]
        Vec::new(),
        #[cfg(feature = "pipe")]
        Vec::new(),
    )
    .expect("compile");
    TestProg {
        name: name.to_string(),
        ir,
        root,
        program: prog,
    }
}

fn eval(p: &TestProg, args: Vec<Value>) -> Result<Value, Stop> {
    run(&p.program, args, 10_000_000).0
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
    let mut b = IrBuilder::new();
    let n = b.var("n");
    let one = b.int(1);
    let body = b.op("+", vec![n, one]);
    let root = b.lam(&["n"], body);
    let p = program("f", b.ir, root);
    let sig = check_program(&p).unwrap();
    assert_eq!(sig.params, vec![TypeId::INT]);
    assert_eq!(sig.ret, TypeId::INT);
}

#[test]
fn given_an_arithmetic_lambda_when_called_then_it_computes() {
    let mut b = IrBuilder::new();
    let va = b.var("a");
    let vb = b.var("b");
    let two = b.int(2);
    let mul = b.op("*", vec![vb, two]);
    let body = b.op("+", vec![va, mul]);
    let root = b.lam(&["a", "b"], body);
    let p = program("f", b.ir, root);
    check_program(&p).unwrap();
    assert_eq!(as_int(eval(&p, vec![Value::Int(3), Value::Int(4)])), 11);
}

#[test]
fn given_a_self_recursive_tail_loop_when_run_100000_times_then_it_does_not_grow_the_stack() {
    let mut b = IrBuilder::new();
    let n1 = b.var("n");
    let zero = b.int(0);
    let cond = b.op("=", vec![n1, zero]);
    let acc1 = b.var("acc");
    let loop_v = b.var("loop");
    let n2 = b.var("n");
    let one = b.int(1);
    let dec = b.op("-", vec![n2, one]);
    let acc2 = b.var("acc");
    let n3 = b.var("n");
    let add = b.op("+", vec![acc2, n3]);
    let rec = b.call(vec![loop_v, dec, add]);
    let body = b.iff(cond, acc1, rec);
    let root = b.lam(&["n", "acc"], body);
    let p = program("loop", b.ir, root);
    check_program(&p).unwrap();
    assert_eq!(
        as_int(eval(&p, vec![Value::Int(100_000), Value::Int(0)])),
        5_000_050_000
    );
}

#[test]
fn given_branches_of_different_types_when_typed_then_the_error_names_both() {
    let mut b = IrBuilder::new();
    let x = b.var("x");
    let one = b.int(1);
    let a = b.text("a");
    let body = b.iff(x, one, a);
    let root = b.lam(&["x"], body);
    let p = program("f", b.ir, root);
    let err = check_program(&p).unwrap_err();
    assert_eq!(err.msg, "expected int, found text");
}

#[test]
fn given_a_non_bool_condition_when_typed_then_it_is_refused() {
    let mut b = IrBuilder::new();
    let one = b.int(1);
    let x1 = b.var("x");
    let x2 = b.var("x");
    let body = b.iff(one, x1, x2);
    let root = b.lam(&["x"], body);
    let p = program("f", b.ir, root);
    let err = check_program(&p).unwrap_err();
    assert_eq!(err.msg, "expected bool, found int");
}

#[test]
fn given_an_unknown_symbol_when_typed_then_the_error_names_it() {
    let mut b = IrBuilder::new();
    let x = b.var("x");
    let body = b.op("frobnicate", vec![x]);
    let root = b.lam(&["x"], body);
    let p = program("f", b.ir, root);
    let err = check_program(&p).unwrap_err();
    assert_eq!(err.msg, "unknown symbol `frobnicate`");
}

#[test]
fn given_a_wrong_arity_call_when_typed_then_it_is_refused() {
    let mut b = IrBuilder::new();
    let x = b.var("x");
    let body = b.op("+", vec![x]);
    let root = b.lam(&["x"], body);
    let p = program("f", b.ir, root);
    assert!(check_program(&p).is_err());
}

#[test]
fn given_a_match_on_a_list_when_run_then_it_walks_the_list() {
    let mut b = IrBuilder::new();
    let xs = b.var("xs");
    let pnil = b.pnil_list();
    let zero = b.int(0);
    let pw = b.pwild();
    let prest = b.pvar("rest");
    let pc = b.pcons(pw, prest);
    let one = b.int(1);
    let len_v = b.var("len");
    let rest_v = b.var("rest");
    let rec = b.call(vec![len_v, rest_v]);
    let arm2 = b.op("+", vec![one, rec]);
    let body = b.matches(xs, vec![(pnil, zero), (pc, arm2)]);
    let root = b.lam(&["xs"], body);
    let p = program("len", b.ir, root);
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
    let mut b = IrBuilder::new();
    let xs = b.var("xs");
    let pw1 = b.pwild();
    let pw2 = b.pwild();
    let pc = b.pcons(pw1, pw2);
    let one = b.int(1);
    let body = b.matches(xs, vec![(pc, one)]);
    let root = b.lam(&["xs"], body);
    let p = program("f", b.ir, root);
    let err = check_program(&p).unwrap_err();
    assert_eq!(err.msg, "match is not exhaustive: add a `_` arm");
}

#[test]
fn given_map_fold_and_filter_when_run_then_closures_apply_per_element() {
    let mut b = IrBuilder::new();
    let i1 = b.int(1);
    let i2 = b.int(2);
    let i3 = b.int(3);
    let i4 = b.int(4);
    let xs = b.list(vec![i1, i2, i3, i4]);
    let x1 = b.var("x");
    let two = b.int(2);
    let mul = b.op("*", vec![x1, two]);
    let f1 = b.lambda_expr(&["x"], mul);
    let doubled = b.op("map", vec![f1, xs]);
    let x2 = b.var("x");
    let four = b.int(4);
    let gt = b.op(">", vec![x2, four]);
    let f2 = b.lambda_expr(&["x"], gt);
    let evens_of_doubled = b.op("filter", vec![f2, doubled]);
    let plus = b.var("+");
    let zero = b.int(0);
    let body = b.op("fold", vec![plus, zero, evens_of_doubled]);
    let root = b.lam(&[], body);
    let p = program("f", b.ir, root);
    check_program(&p).unwrap();
    assert_eq!(as_int(eval(&p, vec![])), 14);
}

#[test]
fn given_let_when_run_then_the_binding_is_visible_in_the_body() {
    let mut b = IrBuilder::new();
    let x = b.var("x");
    let three = b.int(3);
    let mul = b.op("*", vec![x, three]);
    let m1 = b.var("m");
    let m2 = b.var("m");
    let add = b.op("+", vec![m1, m2]);
    let body = b.let1("m", mul, add);
    let root = b.lam(&["x"], body);
    let p = program("f", b.ir, root);
    check_program(&p).unwrap();
    assert_eq!(as_int(eval(&p, vec![Value::Int(5)])), 30);
}

#[test]
fn given_a_never_ending_loop_when_run_then_it_stops_on_fuel() {
    let mut b = IrBuilder::new();
    let spin = b.var("spin");
    let n = b.var("n");
    let body = b.call(vec![spin, n]);
    let root = b.lam(&["n"], body);
    let p = program("spin", b.ir, root);
    check_program(&p).unwrap();
    let (result, used) = run(&p.program, vec![Value::Int(1)], 1_000);
    assert!(matches!(result, Err(Stop::Fuel)));
    assert_eq!(used, 1_000);
}

#[test]
fn given_text_chars_and_str_when_composed_then_text_round_trips() {
    let mut b = IrBuilder::new();
    let s = b.var("s");
    let cs = b.op("chars", vec![s]);
    let rev = b.op("reverse", vec![cs]);
    let body = b.op("str", vec![rev]);
    let root = b.lam(&["s"], body);
    let p = program("f", b.ir, root);
    let sig = check_program(&p).unwrap();
    assert_eq!(sig.ret, TypeId::TEXT);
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
