use klisp::{declare, CallError, CompiledFn, Limits, Value};

fn declared(name: &str, source: &str) -> CompiledFn {
    match declare(name, source) {
        Ok(f) => f,
        Err(d) => panic!("{}", d.render(name, source)),
    }
}

fn refused(name: &str, source: &str) -> String {
    match declare(name, source) {
        Ok(f) => panic!("`{source}` was accepted as {}", f.signature()),
        Err(d) => d.render(name, source),
    }
}

fn run(f: &CompiledFn, args: &[Value]) -> Value {
    match f.call(args, &Limits::unbounded(100_000)).result {
        Ok(v) => v,
        Err(e) => panic!("{} failed: {e:?}", f.name()),
    }
}

fn float(v: Value) -> f64 {
    match v {
        Value::Float(x) => x,
        other => panic!("not a float: {other}"),
    }
}

const TIER: &str = r#"(fn [score]
  (cond (>= score 90) "gold"
        (>= score 50) "silver"
        :else         "bronze"))"#;

const BMI: &str = "(fn [kg cm]
  (let [m (/ cm 100.0)]
    (/ kg (* m m))))";

const DASHIFY: &str = r"(fn [s]
  (str (map (fn [c] (if (= c \space) \- c)) (chars s))))";

const RATIO: &str = "(fn ^float [^int a ^int b]
  (/ (to_float a) (to_float b)))";

const NICK: &str = r#"(fn [first last]
  (if (= last "") nil (str first "." last)))"#;

const GRADE: &str = r#"(fn [score]
  (get_or {90 "A" 80 "B" 70 "C"} (* 10 (/ score 10)) "F"))"#;

const STOPWORD: &str = r##"(fn ^bool [w]
  (contains #{"a" "an" "the"} w))"##;

const ADULT: &str = "(fn ^bool [age] (>= age 18))";

#[test]
fn given_the_adr_signature_table_when_declared_then_each_reads_as_documented() {
    let rows = [
        ("tier", TIER, "(int) -> text"),
        ("bmi", BMI, "(float, float) -> float"),
        ("dashify", DASHIFY, "(text) -> text"),
        ("ratio", RATIO, "(int, int) -> float"),
        ("nick", NICK, "(text, text) -> text?"),
        ("grade", GRADE, "(int) -> text"),
        ("stopword", STOPWORD, "(text) -> bool"),
        ("adult", ADULT, "(int) -> bool"),
    ];
    for (name, source, signature) in rows {
        let f = declared(name, source);
        assert_eq!(f.signature().to_string(), signature, "{name}");
    }
}

#[test]
fn given_tier_when_called_with_95_then_it_answers_gold() {
    let f = declared("tier", TIER);
    assert_eq!(run(&f, &[Value::Int(95)]), Value::text("gold"));
    assert_eq!(run(&f, &[Value::Int(60)]), Value::text("silver"));
    assert_eq!(run(&f, &[Value::Int(0)]), Value::text("bronze"));
}

#[test]
fn given_bmi_when_called_then_it_matches_the_formula() {
    let f = declared("bmi", BMI);
    let v = float(run(&f, &[Value::Float(90.0), Value::Float(180.0)]));
    assert!((v - 27.777_777).abs() < 1e-4, "{v}");
}

#[test]
fn given_dashify_when_called_then_spaces_become_dashes() {
    let f = declared("dashify", DASHIFY);
    assert_eq!(run(&f, &[Value::text("a b c")]), Value::text("a-b-c"));
}

#[test]
fn given_ratio_when_called_then_it_divides_as_floats() {
    let f = declared("ratio", RATIO);
    assert_eq!(run(&f, &[Value::Int(3), Value::Int(4)]), Value::Float(0.75));
}

#[test]
fn given_nick_when_the_last_name_is_empty_then_it_is_nil() {
    let f = declared("nick", NICK);
    assert_eq!(
        run(&f, &[Value::text("ada"), Value::text("")]),
        Value::nil()
    );
    assert_eq!(
        run(&f, &[Value::text("ada"), Value::text("l")]),
        Value::some(Value::text("ada.l"))
    );
}

#[test]
fn given_grade_when_called_then_the_map_decides() {
    let f = declared("grade", GRADE);
    assert_eq!(run(&f, &[Value::Int(95)]), Value::text("A"));
    assert_eq!(run(&f, &[Value::Int(85)]), Value::text("B"));
    assert_eq!(run(&f, &[Value::Int(75)]), Value::text("C"));
    assert_eq!(run(&f, &[Value::Int(5)]), Value::text("F"));
}

#[test]
fn given_the_preds_when_called_then_they_return_plain_bools() {
    let stop = declared("stopword", STOPWORD);
    assert_eq!(run(&stop, &[Value::text("the")]), Value::Bool(true));
    assert_eq!(run(&stop, &[Value::text("cat")]), Value::Bool(false));
    let adult = declared("adult", ADULT);
    assert_eq!(run(&adult, &[Value::Int(18)]), Value::Bool(true));
    assert_eq!(run(&adult, &[Value::Int(17)]), Value::Bool(false));
}

#[cfg(feature = "macros")]
#[test]
fn given_standard_prelude_preds_when_declared_then_they_pin_bool_and_run() {
    let dialect = klisp::Dialect::new().with_standard_prelude();
    let stop = klisp::declare_with(
        &dialect,
        "stopword",
        r##"(pred [w] (contains #{"a" "an" "the"} w))"##,
    )
    .unwrap();
    assert_eq!(stop.signature().to_string(), "(text) -> bool");
    assert_eq!(run(&stop, &[Value::text("the")]), Value::Bool(true));
    assert_eq!(run(&stop, &[Value::text("cat")]), Value::Bool(false));

    let adult = klisp::declare_with(&dialect, "adult", "(pred [age] (>= age 18))").unwrap();
    assert_eq!(adult.signature().to_string(), "(int) -> bool");
    assert_eq!(run(&adult, &[Value::Int(18)]), Value::Bool(true));
    assert_eq!(run(&adult, &[Value::Int(17)]), Value::Bool(false));

    let err = klisp::declare_with(&dialect, "p", "(pred [x] (+ x 1))")
        .unwrap_err()
        .render("p", "(pred [x] (+ x 1))");
    assert!(
        err.contains("the result is hinted ^bool but the body returns int"),
        "{err}"
    );
}

#[test]
fn given_a_function_that_calls_itself_by_name_when_declared_then_recursion_works() {
    let f = declared(
        "fact",
        "(fn ^int [^int n] (if (<= n 1) 1 (* n (fact (- n 1)))))",
    );
    assert_eq!(run(&f, &[Value::Int(10)]), Value::Int(3_628_800));
}

#[test]
fn given_an_overflowing_factorial_when_called_then_it_is_a_body_error() {
    let f = declared(
        "fact",
        "(fn ^int [^int n] (if (<= n 1) 1 (* n (fact (- n 1)))))",
    );
    match f
        .call(&[Value::Int(30)], &Limits::unbounded(100_000))
        .result
    {
        Err(CallError::Body { reason, .. }) => assert_eq!(reason, "int overflow"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn given_an_open_type_when_declared_then_it_is_refused() {
    let text = refused("id", "(fn [x] x)");
    assert!(text.contains("parameter `x` has an open type"), "{text}");
}

#[test]
fn given_a_form_without_a_fn_head_when_declared_then_it_is_refused() {
    let text = refused("answer", "42");
    assert!(text.contains("expected a function declaration"), "{text}");
}

#[test]
fn given_an_unknown_head_when_declared_then_it_is_named() {
    let text = refused("v", "(proc [x] x)");
    assert!(text.contains("unknown declaration head `proc`"), "{text}");
}

#[test]
fn given_a_bool_hinted_fn_that_returns_int_when_declared_then_it_is_refused() {
    let text = refused("p", "(fn ^bool [x] (+ x 1))");
    assert!(
        text.contains("the result is hinted ^bool but the body returns int"),
        "{text}"
    );
}

#[test]
fn given_results_without_a_boundary_type_when_declared_then_each_is_refused() {
    for source in [
        "(fn [s] (chars s))",
        r"(fn [] #{\a})",
        "(fn [x] (fn [y] (+ x y)))",
    ] {
        let text = refused("r", source);
        assert!(text.contains("not a boundary type"), "{source}: {text}");
    }
}

#[test]
fn given_a_char_result_when_declared_then_it_is_not_a_boundary_type() {
    let text = refused("r", r"(fn [] \a)");
    assert!(
        text.contains("the result has type char, which is not a boundary type"),
        "{text}"
    );
}

#[test]
fn given_a_type_error_in_a_branch_when_declared_then_it_is_refused() {
    let text = refused("t", r#"(fn [x] (if x 1 "a"))"#);
    assert!(text.contains("expected int, found text"), "{text}");
}

#[test]
fn given_a_map_keyed_by_a_list_when_declared_then_it_is_refused() {
    let text = refused("m", "(fn [x] (get_or {(chars x) 1} (chars x) 0))");
    assert!(
        text.contains("map keys must be int, text, bool or char"),
        "{text}"
    );
}

#[test]
fn given_nil_where_a_plain_value_is_required_when_declared_then_it_is_refused() {
    let text = refused("n", "(fn [x] (+ x nil))");
    assert!(text.contains("found (option"), "{text}");
}

#[test]
fn given_clojure_spellings_when_declared_then_the_klisp_name_is_offered() {
    assert!(refused("c", "(fn [x] (to-float x))").contains("did you mean `to_float`"));
    assert!(refused("c", "(fn [x] (nil? x))").contains("did you mean `is_nil`"));
    assert!(refused("c", "(defn c [x] x)").contains("declare a function with `(fn [params] body)`"));
}

#[test]
fn given_a_type_error_on_the_third_line_when_rendered_then_it_carries_line_column_and_caret() {
    let source = "(fn [score]\n  (cond (>= score 90) \"gold\"\n        (>= score \"50\") \"silver\"\n        :else \"bronze\"))";
    let text = refused("tier", source);
    let mut lines = text.lines();
    assert_eq!(
        lines.next().unwrap(),
        "fn tier, line 3, col 19: expected int, found text"
    );
    assert_eq!(
        lines.next().unwrap(),
        "          (>= score \"50\") \"silver\""
    );
    assert_eq!(lines.next().unwrap(), format!("  {}^", " ".repeat(18)));
}
