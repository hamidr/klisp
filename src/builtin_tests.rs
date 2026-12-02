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

#[test]
fn given_get_when_called_then_returns_some_on_hit_and_nil_on_miss() {
    let src = r#"(fn [k] (get {"a" 10 "b" 20} k))"#;
    assert_eq!(ok(src, vec![Value::text("a")]), Value::some(Value::Int(10)));
    assert_eq!(ok(src, vec![Value::text("z")]), Value::nil());
    assert_eq!(
        ok(
            r#"(fn [^text k] (is_nil (get {} k)))"#,
            vec![Value::text("a")]
        ),
        Value::Bool(true)
    );
}

#[test]
fn given_assoc_when_called_then_inserts_overwrites_and_supports_variadic_left_to_right() {
    let src = r#"(fn []
        (let [m {"a" 1}
              m2 (assoc m "b" 2 "a" 10 "c" 3 "b" 20)]
          (+ (get_or m "a" 0)
             (+ (get_or m2 "a" 0)
                (+ (get_or m2 "b" 0)
                   (get_or m2 "c" 0))))))"#;
    assert_eq!(ok(src, vec![]), Value::Int(1 + 10 + 20 + 3));

    let first_class = r#"(fn [] (let [f assoc] (get (f {"a" 1} "b" 2) "b")))"#;
    assert_eq!(ok(first_class, vec![]), Value::some(Value::Int(2)));
}

#[test]
fn given_dissoc_when_called_then_removes_keys_ignores_missing_and_supports_variadic() {
    let src = r#"(fn []
        (let [m {"a" 1 "b" 2 "c" 3}
              m2 (dissoc m "a" "missing" "c")]
          (+ (map_len m) (+ (map_len m2) (get_or m2 "b" 0)))))"#;
    assert_eq!(ok(src, vec![]), Value::Int(3 + 1 + 2));

    let empty = r#"(fn [^text k] (map_len (dissoc {} k)))"#;
    assert_eq!(ok(empty, vec![Value::text("x")]), Value::Int(0));

    let first_class = r#"(fn [] (let [f dissoc] (map_len (f {"a" 1 "b" 2} "a"))))"#;
    assert_eq!(ok(first_class, vec![]), Value::Int(1));
}

#[test]
fn given_merge_when_called_then_merges_right_biased_and_supports_variadic_and_first_class() {
    let src = r#"(fn []
        (let [m (merge {"a" 1 "b" 2} {"b" 20 "c" 3} {"c" 30 "d" 4})]
          (+ (get_or m "a" 0)
             (+ (get_or m "b" 0)
                (+ (get_or m "c" 0)
                   (get_or m "d" 0))))))"#;
    assert_eq!(ok(src, vec![]), Value::Int(1 + 20 + 30 + 4));

    let fold_merge = r#"(fn []
        (let [m (fold merge {} '({"a" 1 "b" 2} {"a" 10} {"c" 3}))]
          (+ (get_or m "a" 0) (+ (get_or m "b" 0) (get_or m "c" 0)))))"#;
    assert_eq!(ok(fold_merge, vec![]), Value::Int(1 + 2 + 3));
}

#[test]
fn given_keys_vals_entries_when_called_then_order_is_deterministic_btreemap_order() {
    let ks = r#"(fn [] (fold (fn [k acc] (str acc k)) "" (keys {"c" 3 "a" 1 "b" 2})))"#;
    assert_eq!(ok(ks, vec![]), Value::text("abc"));

    let vs = r#"(fn [] (fold (fn [v acc] (+ (* acc 10) v)) 0 (vals {"c" 3 "a" 1 "b" 2})))"#;
    assert_eq!(ok(vs, vec![]), Value::Int(123));

    let es = r#"(fn []
        (fold (fn [p acc] (str acc (fst p)))
              ""
              (entries {"c" 3 "a" 1 "b" 2})))"#;
    assert_eq!(ok(es, vec![]), Value::text("abc"));

    let empty = r#"(fn []
        (+ (if (is_nil (car (keys {}))) 1 0)
           (+ (if (is_nil (car (vals {}))) 1 0)
              (if (is_nil (car (entries {}))) 1 0))))"#;
    assert_eq!(ok(empty, vec![]), Value::Int(3));
}

#[test]
fn given_from_entries_when_called_then_builds_map_with_last_duplicate_winning() {
    let dup = r#"(fn []
        (let [m (from_entries '(["a" 1] ["b" 2] ["a" 9]))]
          (+ (* (map_len m) 100)
             (+ (get_or m "a" 0) (get_or m "b" 0)))))"#;
    assert_eq!(ok(dup, vec![]), Value::Int(211));

    let round_trip = r#"(fn []
        (let [m {"z" 26 "a" 1 "m" 13}]
          (= m (from_entries (entries m)))))"#;
    assert_eq!(ok(round_trip, vec![]), Value::Bool(true));

    let empty = r#"(fn [] (map_len (from_entries '())))"#;
    assert_eq!(ok(empty, vec![]), Value::Int(0));
}

#[test]
fn given_has_key_and_map_len_when_called_then_they_report_membership_and_size() {
    let src = r#"(fn [k] (has_key {"a" 1 "b" 2} k))"#;
    assert_eq!(ok(src, vec![Value::text("a")]), Value::Bool(true));
    assert_eq!(ok(src, vec![Value::text("c")]), Value::Bool(false));
    assert_eq!(
        ok(r#"(fn [^text k] (has_key {} k))"#, vec![Value::text("a")]),
        Value::Bool(false)
    );

    let sizes = r#"(fn []
        (let [m0 {}
              m1 (assoc m0 "a" 1)
              m2 (assoc m1 "a" 2)
              m3 (dissoc m2 "missing")
              m4 (dissoc m3 "a")]
          (+ (* (map_len m0) 10000)
             (+ (* (map_len m1) 1000)
                (+ (* (map_len m2) 100)
                   (+ (* (map_len m3) 10)
                      (map_len m4)))))))"#;
    assert_eq!(ok(sizes, vec![]), Value::Int(1110));
}

#[test]
fn given_tight_budget_when_allocating_map_builtins_run_then_budget_exceeded_stops_evaluation() {
    use crate::eval::run_with;
    use crate::{Budget, BudgetExceeded, Limits};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CapBudget {
        used: AtomicUsize,
        cap: usize,
    }

    impl Budget for CapBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            let next = self.used.fetch_add(bytes, Ordering::Relaxed) + bytes;
            if next > self.cap {
                Err(BudgetExceeded)
            } else {
                Ok(())
            }
        }

        fn release(&self, bytes: usize) {
            self.used.fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    let baseline = compile("f", r#"(fn [] (map_len {"a" 1}))"#).unwrap();
    let cap = 0;
    let base_budget = CapBudget {
        used: AtomicUsize::new(0),
        cap,
    };
    let base_limits = Limits::unbounded(1_000_000).with_budget(&base_budget);
    assert!(matches!(
        run_with(&baseline.program, vec![], &base_limits).0,
        Ok(Value::Int(1))
    ));

    let cases = [
        ("get", r#"(fn [] (get {"a" 1} "a"))"#),
        ("assoc", r#"(fn [] (map_len (assoc {"a" 1} "b" 2)))"#),
        (
            "dissoc_shared",
            r#"(fn [] (let [m {"a" 1}] (+ (map_len (dissoc m "a")) (map_len m))))"#,
        ),
        (
            "merge_shared",
            r#"(fn [] (let [m {"a" 1}] (+ (map_len (merge m {})) (map_len m))))"#,
        ),
        ("keys", r#"(fn [] (car (keys {"a" 1})))"#),
        ("vals", r#"(fn [] (car (vals {"a" 1})))"#),
        ("entries", r#"(fn [] (is_nil (car (entries {"a" 1}))))"#),
        (
            "from_entries",
            r#"(fn [] (map_len (from_entries '(["a" 1] ["b" 2]))))"#,
        ),
    ];

    for (name, src) in cases {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
        let budget = CapBudget {
            used: AtomicUsize::new(0),
            cap,
        };
        let limits = Limits::unbounded(1_000_000).with_budget(&budget);
        let (res, _) = run_with(&c.program, vec![], &limits);
        assert!(
            matches!(res, Err(Stop::Memory)),
            "expected Stop::Memory for {name}, got {res:?}"
        );
    }
}

#[test]
fn given_update_when_key_present_then_updates_immutably_and_when_absent_then_skips_callback() {
    let present = r#"(fn []
        (let [m {"a" 10 "b" 20}
              m2 (update m "a" (fn [v] (+ v 5)))]
          (+ (* (get_or m "a" 0) 100)
             (+ (get_or m2 "a" 0) (get_or m2 "b" 0)))))"#;
    assert_eq!(ok(present, vec![]), Value::Int(1035));

    let absent_skips_cb = r#"(fn []
        (let [m {"a" 10}
              m2 (update m "missing" (fn [v] (/ v 0)))]
          (+ (map_len m2) (get_or m2 "a" 0))))"#;
    assert_eq!(ok(absent_skips_cb, vec![]), Value::Int(11));

    let tail_and_builtin_cb = r#"(fn [k] (get (update {"a" true "b" false} k not) "a"))"#;
    assert_eq!(
        ok(tail_and_builtin_cb, vec![Value::text("a")]),
        Value::some(Value::Bool(false))
    );
    assert_eq!(
        ok(tail_and_builtin_cb, vec![Value::text("z")]),
        Value::some(Value::Bool(true))
    );

    let first_class = r#"(fn []
        (let [u update
              m (u {"a" 3} "a" (fn [v] (* v 4)))]
          (get_or m "a" 0)))"#;
    assert_eq!(ok(first_class, vec![]), Value::Int(12));
}

#[test]
fn given_update_or_when_called_then_applies_callback_to_existing_or_default_value() {
    let present = r#"(fn []
        (let [m {"a" 10}
              m2 (update_or m "a" 100 (fn [v] (+ v 1)))]
          (+ (* (get_or m "a" 0) 100) (get_or m2 "a" 0))))"#;
    assert_eq!(ok(present, vec![]), Value::Int(1011));

    let absent = r#"(fn []
        (let [m {"a" 10}
              m2 (update_or m "b" 5 (fn [v] (* v 3)))]
          (+ (* (map_len m2) 100) (get_or m2 "b" 0))))"#;
    assert_eq!(ok(absent, vec![]), Value::Int(215));

    let empty = r#"(fn [] (get_or (update_or {} "k" 7 (fn [v] (+ v 2))) "k" 0))"#;
    assert_eq!(ok(empty, vec![]), Value::Int(9));

    let nested_and_first_class = r#"(fn []
        (let [u update_or
              m (fold (fn [k acc] (u acc k 0 (fn [n] (+ n 1))))
                      {}
                      '("a" "b" "a" "c" "a"))]
          (+ (* (get_or m "a" 0) 100)
             (+ (* (get_or m "b" 0) 10)
                (get_or m "c" 0)))))"#;
    assert_eq!(ok(nested_and_first_class, vec![]), Value::Int(311));
}

#[test]
fn given_tight_budget_when_update_and_update_or_allocate_then_budget_exceeded_stops_evaluation() {
    use crate::eval::run_with;
    use crate::{Budget, BudgetExceeded, Limits};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CapBudget {
        used: AtomicUsize,
        cap: usize,
    }

    impl Budget for CapBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            let next = self.used.fetch_add(bytes, Ordering::Relaxed) + bytes;
            if next > self.cap {
                Err(BudgetExceeded)
            } else {
                Ok(())
            }
        }

        fn release(&self, bytes: usize) {
            self.used.fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    let cap = 0;

    let absent_noop = compile("f", r#"(fn [] (map_len (update {"a" 1} "z" (fn [v] v))))"#).unwrap();
    let noop_budget = CapBudget {
        used: AtomicUsize::new(0),
        cap,
    };
    let noop_limits = Limits::unbounded(1_000_000).with_budget(&noop_budget);
    assert!(matches!(
        run_with(&absent_noop.program, vec![], &noop_limits).0,
        Ok(Value::Int(1))
    ));

    let cases = [
        (
            "update",
            r#"(fn [] (map_len (update {"a" 1 "b" 2} "a" (fn [v] (+ v 1)))))"#,
        ),
        (
            "update_or_present",
            r#"(fn [] (map_len (update_or {"a" 1 "b" 2} "a" 0 (fn [v] (+ v 1)))))"#,
        ),
        (
            "update_or_absent",
            r#"(fn [] (map_len (update_or {"a" 1 "b" 2} "c" 0 (fn [v] (+ v 1)))))"#,
        ),
    ];

    for (name, src) in cases {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
        let budget = CapBudget {
            used: AtomicUsize::new(0),
            cap,
        };
        let limits = Limits::unbounded(1_000_000).with_budget(&budget);
        let (res, _) = run_with(&c.program, vec![], &limits);
        assert!(
            matches!(res, Err(Stop::Memory)),
            "expected Stop::Memory for {name}, got {res:?}"
        );
    }
}

#[test]
fn given_set_conj_and_disj_when_called_then_sets_update_immutably() {
    let conj_src = r##"(fn []
        (let [enc (fn [s] (fold (fn [x acc] (+ (* acc 100) x)) 0 (set/to_list s)))
              s0 #{}
              s1 (set/conj s0 10)
              s2 (set/conj s1 20)
              s3 (set/conj s2 10)]
          (+ (* (enc s0) 100000000)
             (+ (* (enc s1) 1000000)
                (+ (* (enc s2) 1000)
                   (enc s3))))))"##;
    assert_eq!(
        ok(conj_src, vec![]),
        Value::Int(10 * 1_000_000 + 1020 * 1000 + 1020)
    );

    let disj_src = r##"(fn []
        (let [enc (fn [s] (fold (fn [x acc] (+ (* acc 10) x)) 0 (set/to_list s)))
              s0 #{1 2 3}
              s1 (set/disj s0 2)
              s2 (set/disj s1 99)
              s3 (set/disj #{} 1)]
          (+ (* (enc s0) 100000)
             (+ (* (enc s1) 1000)
                (+ (* (enc s2) 10)
                   (enc s3))))))"##;
    assert_eq!(
        ok(disj_src, vec![]),
        Value::Int(123 * 100_000 + 13 * 1000 + 13 * 10)
    );
}

#[test]
fn given_set_union_intersection_difference_when_called_then_algebra_and_edge_cases_hold() {
    let overlap = r##"(fn []
        (let [enc (fn [s] (fold (fn [x acc] (+ (* acc 10) x)) 0 (set/to_list s)))
              a #{1 2 3}
              b #{2 3 4}]
          (+ (* (enc (set/union a b)) 10000)
             (+ (* (enc (set/intersection a b)) 100)
                (+ (* (enc (set/difference a b)) 10)
                   (enc (set/difference b a)))))))"##;
    assert_eq!(
        ok(overlap, vec![]),
        Value::Int(1234 * 10_000 + 23 * 100 + 10 + 4)
    );

    let disjoint = r##"(fn []
        (let [enc (fn [s] (fold (fn [x acc] (+ (* acc 10) x)) 0 (set/to_list s)))
              a #{1 2}
              b #{3 4}]
          (+ (* (enc (set/union a b)) 1000)
             (+ (* (enc (set/intersection a b)) 100)
                (enc (set/difference a b))))))"##;
    assert_eq!(ok(disjoint, vec![]), Value::Int(1234 * 1000 + 12));

    let empty_cases = r##"(fn []
        (let [fmt (fn [s] (fold (fn [x acc] (str acc x ",")) "" (set/to_list s)))
              e #{}
              s #{"a" "b"}]
          (str (fmt (set/union e s)) "|"
               (fmt (set/union s e)) "|"
               (fmt (set/intersection e s)) "|"
               (fmt (set/difference e s)) "|"
               (fmt (set/difference s e)) "|"
               (fmt (set/difference s s)))))"##;
    assert_eq!(ok(empty_cases, vec![]), Value::text("a,b,|a,b,|||a,b,|"));
}

#[test]
fn given_set_to_list_and_from_list_when_called_then_order_is_deterministic_and_duplicates_deduplicate(
) {
    let sorted_ints = r##"(fn []
        (fold (fn [x acc] (+ (* acc 100) x)) 0 (set/to_list #{30 10 20})))"##;
    assert_eq!(ok(sorted_ints, vec![]), Value::Int(102030));

    let sorted_texts = r##"(fn []
        (fold (fn [x acc] (str acc x ",")) "" (set/to_list #{"c" "a" "b"})))"##;
    assert_eq!(ok(sorted_texts, vec![]), Value::text("a,b,c,"));

    let sorted_bools = r##"(fn []
        (fold (fn [x acc] (+ (* acc 10) (if x 2 1))) 0 (set/to_list #{true false})))"##;
    assert_eq!(ok(sorted_bools, vec![]), Value::Int(12));

    let from_list = r##"(fn []
        (let [s (set/from_list '(3 1 2 1 3 2))
              e (set/from_list '())
              enc (fold (fn [x acc] (+ (* acc 10) x)) 0 (set/to_list s))]
          (+ (* enc 100) (+ (* (set/len s) 10) (set/len e)))))"##;
    assert_eq!(ok(from_list, vec![]), Value::Int(12330));

    let first_class = r##"(fn []
        (fold (fn [x acc] (+ (* acc 10) x)) 0
              (set/to_list (fold (fn [x acc] (set/conj acc x)) #{} '(3 1 2 1)))))"##;
    assert_eq!(ok(first_class, vec![]), Value::Int(123));
}

#[test]
fn given_set_len_when_called_then_it_reports_size() {
    let sizes = r##"(fn []
        (let [s0 #{}
              s1 (set/conj s0 "a")
              s2 (set/conj s1 "a")
              s3 (set/disj s2 "missing")
              s4 (set/disj s3 "a")]
          (+ (* (set/len s0) 10000)
             (+ (* (set/len s1) 1000)
                (+ (* (set/len s2) 100)
                   (+ (* (set/len s3) 10)
                      (set/len s4))))))) "##;
    assert_eq!(ok(sizes, vec![]), Value::Int(1110));
}

#[test]
fn given_tight_budget_when_allocating_set_builtins_run_then_budget_exceeded_stops_evaluation() {
    use crate::eval::run_with;
    use crate::{Budget, BudgetExceeded, Limits};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CapBudget {
        used: AtomicUsize,
        cap: usize,
    }

    impl Budget for CapBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            let next = self.used.fetch_add(bytes, Ordering::Relaxed) + bytes;
            if next > self.cap {
                Err(BudgetExceeded)
            } else {
                Ok(())
            }
        }

        fn release(&self, bytes: usize) {
            self.used.fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    let baseline = compile("f", r##"(fn [] (set/len #{1 2}))"##).unwrap();
    let cap = 0;
    let base_budget = CapBudget {
        used: AtomicUsize::new(0),
        cap,
    };
    let base_limits = Limits::unbounded(1_000_000).with_budget(&base_budget);
    assert!(matches!(
        run_with(&baseline.program, vec![], &base_limits).0,
        Ok(Value::Int(2))
    ));

    let cases = [
        ("set/conj", r##"(fn [] (set/len (set/conj #{1 2} 3)))"##),
        (
            "set/disj_shared",
            r##"(fn [] (let [s #{1 2}] (+ (set/len (set/disj s 1)) (set/len s))))"##,
        ),
        ("set/union", r##"(fn [] (set/len (set/union #{1} #{2})))"##),
        (
            "set/difference_shared",
            r##"(fn [] (let [s #{1 2}] (+ (set/len (set/difference s #{2})) (set/len s))))"##,
        ),
        ("set/to_list", r##"(fn [] (car (set/to_list #{1 2})))"##),
        (
            "set/from_list",
            r##"(fn [] (set/len (set/from_list '(1 2 3))))"##,
        ),
    ];

    for (name, src) in cases {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
        let budget = CapBudget {
            used: AtomicUsize::new(0),
            cap,
        };
        let limits = Limits::unbounded(1_000_000).with_budget(&budget);
        let (res, _) = run_with(&c.program, vec![], &limits);
        assert!(
            matches!(res, Err(Stop::Memory)),
            "expected Stop::Memory for {name}, got {res:?}"
        );
    }
}

struct TestCapBudget {
    used: std::sync::atomic::AtomicUsize,
    cap: usize,
}

impl TestCapBudget {
    fn new(cap: usize) -> Self {
        Self {
            used: std::sync::atomic::AtomicUsize::new(0),
            cap,
        }
    }
}

impl crate::budget::Budget for TestCapBudget {
    fn charge(&self, bytes: usize) -> Result<(), crate::budget::BudgetExceeded> {
        use std::sync::atomic::Ordering;
        let next = self.used.fetch_add(bytes, Ordering::Relaxed) + bytes;
        if next > self.cap {
            Err(crate::budget::BudgetExceeded)
        } else {
            Ok(())
        }
    }

    fn release(&self, bytes: usize) {
        use std::sync::atomic::Ordering;
        self.used.fetch_sub(bytes, Ordering::Relaxed);
    }
}

#[test]
fn given_unique_map_in_fold_when_assoc_dissoc_merge_run_then_cost_is_linear_and_shared_maps_stay_pure(
) {
    use crate::budget::Limits;
    use crate::eval::run_with;

    let n = 200i64;
    let xs = Value::list((0..n).map(Value::Int).collect());
    let linear_cap = std::mem::size_of::<Value>() * (n as usize) * 16;
    let linear_fuel = 10_000;

    let cases = [
        (
            "assoc_fold",
            "(fn [xs] (map_len (fold (fn [^int x m] (assoc m x x)) {} xs)))",
            Value::Int(n),
        ),
        (
            "dissoc_fold",
            "(fn [xs] (let [m (fold (fn [^int x acc] (assoc acc x x)) {} xs)] (map_len (fold (fn [^int x acc] (dissoc acc x)) m xs))))",
            Value::Int(0),
        ),
        (
            "merge_fold",
            "(fn [xs] (map_len (fold (fn [^int x m] (merge m {x x})) {} xs)))",
            Value::Int(n),
        ),
    ];

    for (name, src, expected) in cases {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
        let budget = TestCapBudget::new(linear_cap);
        let limits = Limits::unbounded(linear_fuel).with_budget(&budget);
        let (res, _) = run_with(&c.program, vec![xs.clone()], &limits);
        match res {
            Ok(v) => assert_eq!(v, expected, "{name} returned wrong value"),
            Err(err) => {
                panic!("{name} should run within linear fuel and memory budget, got {err:?}")
            }
        }
    }

    let shared_src = r#"(fn []
        (let [m {"a" 1 "b" 2}
              m_assoc (assoc m "a" 99)
              m_dissoc (dissoc m "a")
              m_merge (merge m {"a" 50 "c" 3})]
          (+ (* (get_or m "a" 0) 1000)
             (+ (* (get_or m_assoc "a" 0) 10)
                (+ (map_len m_dissoc) (get_or m_merge "c" 0))))))"#;
    assert_eq!(ok(shared_src, vec![]), Value::Int(1994));
}

#[test]
fn given_unique_map_in_fold_when_update_and_update_or_run_then_cost_is_linear_and_shared_maps_stay_pure(
) {
    use crate::budget::Limits;
    use crate::eval::run_with;

    let n = 200i64;
    let xs = Value::list((0..n).map(Value::Int).collect());
    let linear_cap = std::mem::size_of::<Value>() * (n as usize) * 20;
    let linear_fuel = 15_000;

    let cases = [
        (
            "update_or_fold",
            "(fn [xs] (map_len (fold (fn [^int x m] (update_or m x 0 (fn [v] (+ v 1)))) {} xs)))",
            Value::Int(n),
        ),
        (
            "update_fold",
            "(fn [xs] (get_or (fold (fn [^int x m] (update m x (fn [v] (+ v 1)))) (fold (fn [^int x m] (assoc m x 10)) {} xs) xs) 0 0))",
            Value::Int(11),
        ),
    ];

    for (name, src, expected) in cases {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
        let budget = TestCapBudget::new(linear_cap);
        let limits = Limits::unbounded(linear_fuel).with_budget(&budget);
        let (res, _) = run_with(&c.program, vec![xs.clone()], &limits);
        match res {
            Ok(v) => assert_eq!(v, expected, "{name} returned wrong value"),
            Err(err) => {
                panic!("{name} should run within linear fuel and memory budget, got {err:?}")
            }
        }
    }
}

#[test]
fn given_unique_map_in_loop_recur_when_updated_then_move_local_keeps_cost_linear_and_branches_stay_sound(
) {
    use crate::budget::Limits;
    use crate::eval::run_with;

    let n = 200i64;
    let linear_cap = std::mem::size_of::<Value>() * (n as usize) * 16;
    let linear_fuel = 10_000;

    let loop_assoc = r#"(fn [n]
        (map_len
          (loop [m {} i 0]
            (if (>= i n)
              m
              (recur (assoc m i i) (+ i 1))))))"#;

    let loop_update_or = r#"(fn [n]
        (map_len
          (loop [m {} i 0]
            (if (>= i n)
              m
              (recur (update_or m i 0 (fn [v] (+ v 1))) (+ i 1))))))"#;

    for (name, src) in [
        ("loop_assoc", loop_assoc),
        ("loop_update_or", loop_update_or),
    ] {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
        let budget = TestCapBudget::new(linear_cap);
        let limits = Limits::unbounded(linear_fuel).with_budget(&budget);
        let (res, _) = run_with(&c.program, vec![Value::Int(n)], &limits);
        match res {
            Ok(v) => assert_eq!(v, Value::Int(n), "{name} returned wrong value"),
            Err(err) => {
                panic!("{name} should run within linear fuel and memory budget, got {err:?}")
            }
        }
    }

    let read_twice_in_recur = r#"(fn [n]
        (get_or
          (loop [m {0 1} i 1]
            (if (>= i n)
              m
              (recur (assoc m i (+ (get_or m (- i 1) 0) 1)) (+ i 1))))
          5 0))"#;
    assert_eq!(ok(read_twice_in_recur, vec![Value::Int(10)]), Value::Int(6));

    let match_fallthrough = r#"(fn [x]
        (match x
          0 100
          1 200
          n (+ n 1)))"#;
    assert_eq!(ok(match_fallthrough, vec![Value::Int(5)]), Value::Int(6));

    let captured_in_loop = r#"(fn [n]
        (loop [f (fn [x] x) i 0]
          (if (>= i n)
            (f 10)
            (recur (let [prev f] (fn [x] (+ (prev x) 1))) (+ i 1)))))"#;
    assert_eq!(ok(captured_in_loop, vec![Value::Int(4)]), Value::Int(14));
}

#[test]
fn given_unique_set_in_loop_and_fold_when_updated_then_cost_is_linear_and_shared_sets_stay_pure() {
    use crate::budget::Limits;
    use crate::eval::run_with;

    let n = 200i64;
    let xs = Value::list((0..n).map(Value::Int).collect());
    let linear_cap = std::mem::size_of::<Value>() * (n as usize) * 16;
    let linear_fuel = 10_000;

    let cases = [
        (
            "set_conj_fold",
            "(fn [xs] (set/len (fold (fn [^int x s] (set/conj s x)) #{} xs)))",
            vec![xs.clone()],
            Value::Int(n),
        ),
        (
            "set_conj_loop",
            "(fn [n] (set/len (loop [s #{} i 0] (if (>= i n) s (recur (set/conj s i) (+ i 1))))))",
            vec![Value::Int(n)],
            Value::Int(n),
        ),
        (
            "set_disj_fold",
            "(fn [xs] (set/len (fold (fn [^int x s] (set/disj s x)) (fold (fn [^int x s] (set/conj s x)) #{} xs) xs)))",
            vec![xs.clone()],
            Value::Int(0),
        ),
        (
            "set_union_fold",
            "(fn [xs] (set/len (fold (fn [^int x s] (set/union s #{x})) #{} xs)))",
            vec![xs.clone()],
            Value::Int(n),
        ),
        (
            "set_diff_fold",
            "(fn [xs] (set/len (fold (fn [^int x s] (set/difference s #{x})) (fold (fn [^int x s] (set/conj s x)) #{} xs) xs)))",
            vec![xs],
            Value::Int(0),
        ),
    ];

    for (name, src, args, expected) in cases {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
        let budget = TestCapBudget::new(linear_cap);
        let limits = Limits::unbounded(linear_fuel).with_budget(&budget);
        let (res, _) = run_with(&c.program, args, &limits);
        match res {
            Ok(v) => assert_eq!(v, expected, "{name} returned wrong value"),
            Err(err) => {
                panic!("{name} should run within linear fuel and memory budget, got {err:?}")
            }
        }
    }

    let shared_src = r##"(fn []
        (let [s #{1 2}
              s_conj (set/conj s 3)
              s_disj (set/disj s 1)
              s_union (set/union s #{4})
              s_diff (set/difference s #{1})]
          (+ (* (set/len s) 1000)
             (+ (* (set/len s_conj) 100)
                (+ (* (set/len s_disj) 10)
                   (+ (set/len s_union) (set/len s_diff)))))))"##;
    assert_eq!(ok(shared_src, vec![]), Value::Int(2314));
}

#[test]
fn given_unique_record_in_loop_when_assoc_and_update_run_then_cost_is_constant_alloc_and_shared_records_stay_pure(
) {
    use crate::budget::Limits;
    use crate::eval::run_with;

    let n = 200i64;
    let constant_cap = std::mem::size_of::<Value>() * 128;
    let linear_fuel = 10_000;

    let loop_set_fields = r#"(fn [n]
        (:a
          (loop [r {:a 0 :b 1 :c 2 :d 3 :e 4 :f 5 :g 6 :h 7 :i 8 :j 9} k 0]
            (if (>= k n)
              r
              (recur (assoc r :a (+ k 1)) (+ k 1))))))"#;

    let loop_update_field = r#"(fn [n]
        (:a
          (loop [r {:a 0 :b 1 :c 2 :d 3 :e 4 :f 5 :g 6 :h 7 :i 8 :j 9} k 0]
            (if (>= k n)
              r
              (recur (update r :a (fn [v] (+ v 1))) (+ k 1))))))"#;

    for (name, src) in [
        ("loop_set_fields", loop_set_fields),
        ("loop_update_field", loop_update_field),
    ] {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
        let budget = TestCapBudget::new(constant_cap);
        let limits = Limits::unbounded(linear_fuel).with_budget(&budget);
        let (res, _) = run_with(&c.program, vec![Value::Int(n)], &limits);
        match res {
            Ok(v) => assert_eq!(v, Value::Int(n), "{name} returned wrong value"),
            Err(err) => {
                panic!("{name} should run within constant memory budget, got {err:?}")
            }
        }
    }

    let shared_src = r#"(fn []
        (let [r {:a 1 :b 2}
              r2 (assoc r :a 99)
              r3 (update r :b (fn [v] (+ v 10)))]
          (+ (* (:a r) 1000) (+ (* (:a r2) 10) (:b r3)))))"#;
    assert_eq!(ok(shared_src, vec![]), Value::Int(2002));
}

#[test]
fn given_unique_list_in_loop_and_fold_when_cons_runs_then_cost_is_linear_and_shared_lists_stay_pure(
) {
    use crate::budget::Limits;
    use crate::eval::run_with;

    let n = 400i64;
    let xs = Value::list((0..n).map(Value::Int).collect());
    let linear_cap = std::mem::size_of::<Value>() * (n as usize) * 12;
    let linear_fuel = 10_000;

    let cases = [
        (
            "cons_loop",
            "(fn [n] (car (loop [acc '() i 0] (if (>= i n) acc (recur (cons i acc) (+ i 1))))))",
            vec![Value::Int(n)],
            Value::some(Value::Int(n - 1)),
        ),
        (
            "cons_fold",
            "(fn [xs] (car (fold (fn [^int x acc] (cons x acc)) '() xs)))",
            vec![xs],
            Value::some(Value::Int(n - 1)),
        ),
    ];

    for (name, src, args, expected) in cases {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
        let budget = TestCapBudget::new(linear_cap);
        let limits = Limits::unbounded(linear_fuel).with_budget(&budget);
        let (res, _) = run_with(&c.program, args, &limits);
        match res {
            Ok(v) => assert_eq!(v, expected, "{name} returned wrong value"),
            Err(err) => {
                panic!("{name} should run within linear fuel and memory budget, got {err:?}")
            }
        }
    }

    let shared_src = r#"(fn []
        (let [xs '(2 3)
              a (cons 1 xs)
              b (cons 9 xs)]
          (+ (* (match (car xs) nil 0 (some x) x) 100)
             (+ (* (match (car a) nil 0 (some x) x) 10)
                (match (car b) nil 0 (some x) x)))))"#;
    assert_eq!(ok(shared_src, vec![]), Value::Int(219));
}

#[test]
fn given_unique_map_in_loop_when_assoc_overwrites_existing_key_then_zero_allocation_is_charged() {
    use crate::budget::Limits;
    use crate::eval::run_with;

    let n = 500i64;
    let src = r#"(fn [n]
        (get_or
          (loop [m {0 0} i 0]
            (if (>= i n)
              m
              (recur (assoc m 0 (+ i 1)) (+ i 1))))
          0 0))"#;
    let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
    let constant_cap = std::mem::size_of::<Value>() * 16;
    let budget = TestCapBudget::new(constant_cap);
    let limits = Limits::unbounded(20_000).with_budget(&budget);
    let (res, _) = run_with(&c.program, vec![Value::Int(n)], &limits);
    match res {
        Ok(v) => assert_eq!(v, Value::Int(n)),
        Err(err) => panic!("overwrite loop should run within constant memory budget, got {err:?}"),
    }
}

#[test]
fn given_unique_list_when_reversed_in_loop_then_zero_allocation_is_charged_and_shared_lists_stay_pure(
) {
    use crate::budget::Limits;
    use crate::eval::run_with;

    let n = 50i64;
    let xs = Value::list((0..100i64).map(Value::Int).collect());
    let src = r#"(fn [xs n]
        (match (car
          (loop [l xs i 0]
            (if (>= i n)
              l
              (recur (reverse l) (+ i 1)))))
          nil -1
          (some x) (+ x 0)))"#;
    let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
    let constant_cap = std::mem::size_of::<Value>() * 32;
    let budget = TestCapBudget::new(constant_cap);
    let limits = Limits::unbounded(20_000).with_budget(&budget);
    let (res, _) = run_with(&c.program, vec![xs, Value::Int(n)], &limits);
    match res {
        Ok(v) => assert_eq!(v, Value::Int(0)),
        Err(err) => {
            panic!("unique reverse loop should run within constant memory budget, got {err:?}")
        }
    }

    let shared_src = r#"(fn []
        (let [xs '(1 2 3)
              rev (reverse xs)]
          (+ (* (match (car xs) nil 0 (some x) x) 10)
             (match (car rev) nil 0 (some x) x))))"#;
    assert_eq!(ok(shared_src, vec![]), Value::Int(13));
}

#[test]
fn given_constant_map_and_set_literals_when_used_in_loop_then_zero_allocation_is_charged() {
    use crate::budget::Limits;
    use crate::eval::run_with;

    let src = r#"(fn [n]
        (loop [acc 0 i 0]
          (if (>= i n)
            acc
            (let [v (get_or {0 1 1 2 2 3 3 4} (% i 4) 0)
                  hit (contains #{1 3} v)]
              (recur (+ acc (if hit v 0)) (+ i 1))))))"#;
    let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
    let budget = TestCapBudget::new(std::mem::size_of::<Value>() * 16);
    let limits = Limits::unbounded(50_000).with_budget(&budget);
    let (res, _) = run_with(&c.program, vec![Value::Int(100)], &limits);
    match res {
        Ok(v) => assert_eq!(v, Value::Int(100)),
        Err(err) => panic!(
            "constant collection literals in loop should not allocate per iteration, got {err:?}"
        ),
    }
}

#[test]
fn given_unique_set_when_intersected_in_loop_then_zero_allocation_is_charged_and_shared_sets_stay_pure(
) {
    use crate::budget::Limits;
    use crate::eval::run_with;

    let set_a: imbl::OrdSet<crate::value::Key> = (0..100i64).map(crate::value::Key::Int).collect();
    let set_b: imbl::OrdSet<crate::value::Key> = (50..150i64).map(crate::value::Key::Int).collect();
    let src = r#"(fn [a b n]
        (let [_ (contains b 0)]
          (set/len
            (loop [s a i 0]
              (if (>= i n)
                s
                (recur (set/intersection s b) (+ i 1)))))))"#;
    let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
    let budget = TestCapBudget::new(std::mem::size_of::<Value>() * 32);
    let limits = Limits::unbounded(50_000).with_budget(&budget);
    let (res, _) = run_with(
        &c.program,
        vec![Value::Set(set_a), Value::Set(set_b), Value::Int(50)],
        &limits,
    );
    match res {
        Ok(v) => assert_eq!(v, Value::Int(50)),
        Err(err) => panic!("unique set/intersection loop should not allocate, got {err:?}"),
    }

    let shared_src = r##"(fn []
        (let [a #{1 2 3}
              b #{2 3 4}
              c (set/intersection a b)]
          (+ (* (set/len a) 100) (+ (* (set/len b) 10) (set/len c)))))"##;
    assert_eq!(ok(shared_src, vec![]), Value::Int(332));
}

#[test]
fn given_shared_map_and_set_snapshots_in_loop_when_updated_then_persistent_sharing_keeps_cost_linear(
) {
    use crate::budget::Limits;
    use crate::eval::run_with;

    let n = 200i64;
    let linear_cap = std::mem::size_of::<Value>() * (n as usize) * 16;
    let linear_fuel = 20_000;

    let shared_map_snaps = r#"(fn [n]
        (let [snaps (loop [m {} acc '() i 0]
                      (if (>= i n)
                        acc
                        (let [m2 (assoc m i i)]
                          (recur m2 (cons m2 acc) (+ i 1)))))]
          (map_len (match (car snaps) nil {} (some x) x))))"#;

    let shared_set_snaps = r##"(fn [n]
        (let [snaps (loop [s #{} acc '() i 0]
                      (if (>= i n)
                        acc
                        (let [s2 (set/conj s i)]
                          (recur s2 (cons s2 acc) (+ i 1)))))]
          (set/len (match (car snaps) nil #{} (some x) x))))"##;

    for (name, src) in [
        ("shared_map_snaps", shared_map_snaps),
        ("shared_set_snaps", shared_set_snaps),
    ] {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{}", d.render("f", src)));
        let budget = TestCapBudget::new(linear_cap);
        let limits = Limits::unbounded(linear_fuel).with_budget(&budget);
        let (res, _) = run_with(&c.program, vec![Value::Int(n)], &limits);
        match res {
            Ok(v) => assert_eq!(v, Value::Int(n), "{name} returned wrong value"),
            Err(err) => {
                panic!("{name} should run within linear budget via structural sharing, got {err:?}")
            }
        }
    }
}
