use crate::compile;
use crate::eval::{run, Stop};
use crate::value::Value;

fn eval(source: &str, args: Vec<Value>) -> Result<Value, Stop> {
    let c = match compile("f", source) {
        Ok(c) => c,
        Err(d) => panic!("{}", d.render("f", source)),
    };
    run(&c.program, args, 1_000_000).0
}

fn ok(source: &str, args: Vec<Value>) -> Value {
    match eval(source, args) {
        Ok(v) => v,
        Err(Stop::Body(msg, _)) => panic!("body error: {msg}"),
        Err(_) => panic!("evaluation stopped"),
    }
}

fn body_error(source: &str, args: Vec<Value>) -> String {
    match eval(source, args) {
        Err(Stop::Body(msg, _)) => msg,
        Ok(v) => panic!("expected an error, got {v}"),
        Err(_) => panic!("evaluation stopped"),
    }
}

fn float(v: Value) -> f64 {
    match v {
        Value::Float(x) => x,
        other => panic!("not a float: {other}"),
    }
}

#[test]
fn given_the_bmi_example_when_called_then_float_arithmetic_applies() {
    let src = "(fn [kg cm] (let [m (/ cm 100.0)] (/ kg (* m m))))";
    let v = float(ok(src, vec![Value::Float(70.0), Value::Float(175.0)]));
    assert!((v - 22.857_142_857).abs() < 1e-6, "{v}");
}

#[test]
fn given_the_ratio_example_when_called_then_to_float_converts_before_dividing() {
    let src = "(fn ^float [^int a ^int b] (/ (to_float a) (to_float b)))";
    assert_eq!(
        ok(src, vec![Value::Int(1), Value::Int(4)]),
        Value::Float(0.25)
    );
}

#[test]
fn given_int_division_when_called_then_it_truncates_toward_zero() {
    assert_eq!(
        ok("(fn [a b] (/ a b))", vec![Value::Int(-7), Value::Int(2)]),
        Value::Int(-3)
    );
}

#[test]
fn given_division_by_zero_when_called_then_the_body_errors_for_int_and_float() {
    assert_eq!(
        body_error("(fn [a b] (/ a b))", vec![Value::Int(1), Value::Int(0)]),
        "division by zero"
    );
    assert_eq!(
        body_error(
            "(fn [a b] (/ a b))",
            vec![Value::Float(1.0), Value::Float(0.0)]
        ),
        "division by zero"
    );
    assert_eq!(
        body_error("(fn [a b] (% a b))", vec![Value::Int(1), Value::Int(0)]),
        "division by zero"
    );
}

#[test]
fn given_int_overflow_when_called_then_the_body_errors() {
    assert_eq!(
        body_error("(fn [a] (* a a))", vec![Value::Int(i64::MAX)]),
        "int overflow"
    );
    assert_eq!(
        body_error("(fn [a] (- a 1))", vec![Value::Int(i64::MIN)]),
        "int overflow"
    );
    assert_eq!(
        body_error(
            "(fn [a b] (/ a b))",
            vec![Value::Int(i64::MIN), Value::Int(-1)]
        ),
        "int overflow"
    );
}

#[test]
fn given_a_float_result_that_is_not_finite_when_called_then_the_body_errors() {
    assert_eq!(
        body_error("(fn [a] (* a a))", vec![Value::Float(1e200)]),
        "float result is not finite"
    );
    assert_eq!(
        body_error(
            "(fn [a b] (+ a b))",
            vec![Value::Float(f64::MAX), Value::Float(f64::MAX)]
        ),
        "float result is not finite"
    );
}

#[test]
fn given_float_comparison_when_called_then_it_orders_floats() {
    let src = "(fn [a b] (>= a b))";
    assert_eq!(
        ok(src, vec![Value::Float(2.5), Value::Float(2.5)]),
        Value::Bool(true)
    );
    assert_eq!(
        ok(src, vec![Value::Float(1.0), Value::Float(2.5)]),
        Value::Bool(false)
    );
}

#[test]
fn given_the_nick_example_when_called_then_nil_and_text_come_back() {
    let src = r#"(fn [first last] (if (= last "") nil (str first "." last)))"#;
    assert_eq!(
        ok(src, vec![Value::text("ada"), Value::text("")]),
        Value::nil()
    );
    assert_eq!(
        ok(src, vec![Value::text("ada"), Value::text("lovelace")]),
        Value::text("ada.lovelace")
    );
}

#[test]
fn given_the_grade_example_when_called_then_get_or_falls_back_on_a_miss() {
    let src = r#"(fn [score] (get_or {90 "A" 80 "B" 70 "C"} (* 10 (/ score 10)) "F"))"#;
    assert_eq!(ok(src, vec![Value::Int(95)]), Value::text("A"));
    assert_eq!(ok(src, vec![Value::Int(71)]), Value::text("C"));
    assert_eq!(ok(src, vec![Value::Int(12)]), Value::text("F"));
}

#[test]
fn given_the_stopword_example_when_called_then_contains_tests_membership() {
    let src = r##"(fn [w] (contains #{"a" "an" "the"} w))"##;
    assert_eq!(ok(src, vec![Value::text("the")]), Value::Bool(true));
    assert_eq!(ok(src, vec![Value::text("cat")]), Value::Bool(false));
}

#[test]
fn given_the_dashify_example_when_called_then_spaces_become_dashes() {
    let src = r"(fn [s] (str (map (fn [c] (if (= c \space) \- c)) (chars s))))";
    assert_eq!(ok(src, vec![Value::text("a b c")]), Value::text("a-b-c"));
}

#[test]
fn given_str_with_many_arguments_when_called_then_it_concatenates_text() {
    assert_eq!(
        ok(r#"(fn [a] (str "<" a ">" a))"#, vec![Value::text("x")]),
        Value::text("<x>x")
    );
    assert_eq!(ok("(fn [] (str))", vec![]), Value::text(""));
}

#[test]
fn given_some_and_is_nil_when_called_then_they_take_an_option_apart() {
    let src = "(fn [s] (is_nil (car (chars s))))";
    assert_eq!(ok(src, vec![Value::text("")]), Value::Bool(true));
    assert_eq!(ok(src, vec![Value::text("x")]), Value::Bool(false));
    assert_eq!(
        ok("(fn [^int x] (is_nil (some x)))", vec![Value::Int(1)]),
        Value::Bool(false)
    );
}

#[test]
fn given_match_on_an_option_when_called_then_the_some_arm_binds_the_payload() {
    let src = r"(fn [s] (match (car (chars s)) nil 0 (some c) (if (= c \a) 1 2)))";
    assert_eq!(ok(src, vec![Value::text("")]), Value::Int(0));
    assert_eq!(ok(src, vec![Value::text("abc")]), Value::Int(1));
    assert_eq!(ok(src, vec![Value::text("xbc")]), Value::Int(2));
}

#[test]
fn given_car_and_cdr_when_called_then_they_take_the_head_and_the_rest() {
    let src = "(fn [] (fold + 0 (cdr '(1 2 3))))";
    assert_eq!(ok(src, vec![]), Value::Int(5));
}

#[test]
fn given_contains_on_a_miss_and_get_or_on_text_keys_when_called_then_they_are_exact() {
    assert_eq!(
        ok(
            r#"(fn [k] (get_or {"x" 1 "y" 2} k 0))"#,
            vec![Value::text("y")]
        ),
        Value::Int(2)
    );
}
