use crate::ast::{Expr, Kind, Lambda, Pat, PatKind};
use crate::eval::{run, Program, Stop};
use crate::ir::{ExprId, ExprNode, IrArena, LambdaId, LambdaNode, ParamNode, PatId, PatNode};
use crate::lower::TypeAliases;
use crate::testkit::*;
use crate::typer::{check_lambda, Inferred, PartialArities, TypeError};
use crate::types::TypeId;
use crate::value::Value;
use std::sync::Arc;

fn pat_to_ir(pat: &Pat, ir: &mut IrArena) -> PatId {
    let node = match &pat.kind {
        PatKind::Wild => PatNode::Wild,
        PatKind::Var(name, origin) => PatNode::Var(ir.intern_str(name), *origin),
        PatKind::Int(n) => PatNode::Int(*n),
        PatKind::Bool(b) => PatNode::Bool(*b),
        PatKind::Text(s) => PatNode::Text(ir.intern_str(s)),
        PatKind::Char(c) => PatNode::Char(*c),
        PatKind::Unit => PatNode::Unit,
        PatKind::EmptyList => PatNode::EmptyList,
        PatKind::Cons(a, b) => {
            let a = pat_to_ir(a, ir);
            let b = pat_to_ir(b, ir);
            PatNode::Cons(a, b)
        }
        PatKind::Nil => PatNode::Nil,
        PatKind::Some(inner) => {
            let inner = pat_to_ir(inner, ir);
            PatNode::Some(inner)
        }
        PatKind::Tuple(ps) => {
            let ids: Vec<PatId> = ps.iter().map(|p| pat_to_ir(p, ir)).collect();
            let (start, len) = ir.push_pat_slice(&ids);
            PatNode::Tuple { start, len }
        }
        _ => panic!("unsupported test pat"),
    };
    ir.push_pat(node, pat.pos)
}

fn expr_to_ir(e: &Expr, ir: &mut IrArena) -> ExprId {
    let node = match &e.kind {
        Kind::Int(n) => ExprNode::Int(*n),
        Kind::Float(f) => ExprNode::Float(f.to_bits()),
        Kind::Bool(b) => ExprNode::Bool(*b),
        Kind::Text(s) => ExprNode::Text(ir.intern_str(s)),
        Kind::Char(c) => ExprNode::Char(*c),
        Kind::Unit => ExprNode::Unit,
        Kind::Nil => ExprNode::Nil,
        Kind::Var(s, o) => ExprNode::Var(ir.intern_str(s), *o),
        Kind::If(c, t, f) => {
            let cond = expr_to_ir(c, ir);
            let then_br = expr_to_ir(t, ir);
            let else_br = expr_to_ir(f, ir);
            ExprNode::If {
                cond,
                then_br,
                else_br,
            }
        }
        Kind::Let(binds, body) => {
            let pairs: Vec<(PatId, ExprId)> = binds
                .iter()
                .map(|(p, v)| (pat_to_ir(p, ir), expr_to_ir(v, ir)))
                .collect();
            let (binds_start, binds_len) = ir.push_pat_expr_slice(&pairs);
            let body = expr_to_ir(body, ir);
            ExprNode::Let {
                binds_start,
                binds_len,
                body,
            }
        }
        Kind::Call(items) => {
            let ids: Vec<ExprId> = items.iter().map(|i| expr_to_ir(i, ir)).collect();
            let (args_start, args_len) = ir.push_expr_slice(&ids);
            ExprNode::Call {
                args_start,
                args_len,
            }
        }
        Kind::List(items) => {
            let ids: Vec<ExprId> = items.iter().map(|i| expr_to_ir(i, ir)).collect();
            let (elems_start, elems_len) = ir.push_expr_slice(&ids);
            ExprNode::List {
                elems_start,
                elems_len,
            }
        }
        Kind::Match(scrut, arms) => {
            let scrutinee = expr_to_ir(scrut, ir);
            let pairs: Vec<(PatId, ExprId)> = arms
                .iter()
                .map(|(p, b)| (pat_to_ir(p, ir), expr_to_ir(b, ir)))
                .collect();
            let (arms_start, arms_len) = ir.push_pat_expr_slice(&pairs);
            ExprNode::Match {
                scrutinee,
                arms_start,
                arms_len,
            }
        }
        Kind::Lambda(lam) => ExprNode::Lambda(lambda_to_ir(lam, ir)),
        _ => panic!("unsupported test expr"),
    };
    ir.push_expr(node, e.pos)
}

fn lambda_to_ir(lam: &Lambda, ir: &mut IrArena) -> LambdaId {
    let params: Vec<ParamNode> = lam
        .params
        .iter()
        .map(|p| ParamNode {
            name: ir.intern_str(&p.name),
            origin: p.origin,
            hint: None,
            pos: p.pos,
        })
        .collect();
    let (params_start, params_len) = ir.push_params(&params);
    let body = expr_to_ir(&lam.body, ir);
    ir.push_lambda(LambdaNode {
        params_start,
        params_len,
        body,
        ret_hint: None,
        pos: lam.pos,
    })
}

fn check_program(p: &(String, Arc<Lambda>, Program)) -> Result<Inferred, TypeError> {
    let mut ir = IrArena::new();
    let root = lambda_to_ir(&p.1, &mut ir);
    let aliases = TypeAliases::new();
    check_lambda(
        &ir,
        &aliases,
        &p.0,
        root,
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
    assert_eq!(sig.params, vec![TypeId::INT]);
    assert_eq!(sig.ret, TypeId::INT);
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
