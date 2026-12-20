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
        Err(Stop::Body(msg, _, _)) => panic!("body error: {msg}"),
        Err(_) => panic!("evaluation stopped"),
    }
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

    let baseline = compile("f", r#"(fn [] (map-len (hmap "a" 1)))"#).unwrap();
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
        ("get", r#"(fn [] (get (hmap "a" 1) "a"))"#),
        ("assoc", r#"(fn [] (map-len (assoc (hmap "a" 1) "b" 2)))"#),
        (
            "dissoc_shared",
            r#"(fn [] (let [m (hmap "a" 1)] (+ (map-len (dissoc m "a")) (map-len m))))"#,
        ),
        (
            "merge_shared",
            r#"(fn [] (let [m (hmap "a" 1)] (+ (map-len (merge m (hmap))) (map-len m))))"#,
        ),
        ("keys", r#"(fn [] (car (keys (hmap "a" 1))))"#),
        ("vals", r#"(fn [] (car (vals (hmap "a" 1))))"#),
        (
            "entries",
            r#"(fn [] (is-nil (car (entries (hmap "a" 1)))))"#,
        ),
        (
            "from-entries",
            r#"(fn [] (map-len (from-entries [(tuple "a" 1) (tuple "b" 2)])))"#,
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

    let absent_noop = compile(
        "f",
        r#"(fn [] (map-len (update (hmap "a" 1) "z" (fn [v] v))))"#,
    )
    .unwrap();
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
            r#"(fn [] (map-len (update (hmap "a" 1 "b" 2) "a" (fn [v] (+ v 1)))))"#,
        ),
        (
            "update_or_present",
            r#"(fn [] (map-len (update-or (hmap "a" 1 "b" 2) "a" 0 (fn [v] (+ v 1)))))"#,
        ),
        (
            "update_or_absent",
            r#"(fn [] (map-len (update-or (hmap "a" 1 "b" 2) "c" 0 (fn [v] (+ v 1)))))"#,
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
        ("set/to-list", r##"(fn [] (car (set/to-list #{1 2})))"##),
        (
            "set/from-list",
            r##"(fn [] (set/len (set/from-list [1 2 3])))"##,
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
            "(fn [xs] (map-len (fold (fn [^int x m] (assoc m x x)) (hmap) xs)))",
            Value::Int(n),
        ),
        (
            "dissoc_fold",
            "(fn [xs] (let [m (fold (fn [^int x acc] (assoc acc x x)) (hmap) xs)] (map-len (fold (fn [^int x acc] (dissoc acc x)) m xs))))",
            Value::Int(0),
        ),
        (
            "merge_fold",
            "(fn [xs] (map-len (fold (fn [^int x m] (merge m (hmap x x))) (hmap) xs)))",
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
        (let [m (hmap "a" 1 "b" 2)
              m_assoc (assoc m "a" 99)
              m_dissoc (dissoc m "a")
              m_merge (merge m (hmap "a" 50 "c" 3))]
          (+ (* (get-or m "a" 0) 1000)
             (+ (* (get-or m_assoc "a" 0) 10)
                (+ (map-len m_dissoc) (get-or m_merge "c" 0))))))"#;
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
            "(fn [xs] (map-len (fold (fn [^int x m] (update-or m x 0 (fn [v] (+ v 1)))) (hmap) xs)))",
            Value::Int(n),
        ),
        (
            "update_fold",
            "(fn [xs] (get-or (fold (fn [^int x m] (update m x (fn [v] (+ v 1)))) (fold (fn [^int x m] (assoc m x 10)) (hmap) xs) xs) 0 0))",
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
        (map-len
          (loop [m (hmap) i 0]
            (if (>= i n)
              m
              (recur (assoc m i i) (+ i 1))))))"#;

    let loop_update_or = r#"(fn [n]
        (map-len
          (loop [m (hmap) i 0]
            (if (>= i n)
              m
              (recur (update-or m i 0 (fn [v] (+ v 1))) (+ i 1))))))"#;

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
        (get-or
          (loop [m (hmap 0 1) i 1]
            (if (>= i n)
              m
              (recur (assoc m i (+ (get-or m (- i 1) 0) 1)) (+ i 1))))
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
            "(fn [n] (car (loop [acc [] i 0] (if (>= i n) acc (recur (cons i acc) (+ i 1))))))",
            vec![Value::Int(n)],
            Value::some(Value::Int(n - 1)),
        ),
        (
            "cons_fold",
            "(fn [xs] (car (fold (fn [^int x acc] (cons x acc)) [] xs)))",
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
        (let [xs [2 3]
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
        (get-or
          (loop [m (hmap 0 0) i 0]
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
        (let [xs [1 2 3]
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
            (let [v (get-or (hmap 0 1 1 2 2 3 3 4) (% i 4) 0)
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
        (let [snaps (loop [m (hmap) acc [] i 0]
                      (if (>= i n)
                        acc
                        (let [m2 (assoc m i i)]
                          (recur m2 (cons m2 acc) (+ i 1)))))]
          (map-len (match (car snaps) nil (hmap) (some x) x))))"#;

    let shared_set_snaps = r##"(fn [n]
        (let [snaps (loop [s #{} acc [] i 0]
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

#[test]
fn given_bytes_builtins_when_called_on_valid_inputs_then_results_match() {
    let sample = Value::bytes([10u8, 20, 30, 255]);
    assert_eq!(
        ok("(fn [b] (bytes/len b))", vec![sample.clone()]),
        Value::Int(4)
    );
    assert_eq!(
        ok("(fn [b] (bytes/len b))", vec![Value::bytes([])]),
        Value::Int(0)
    );
    assert_eq!(
        ok("(fn [b] (bytes/get b 0))", vec![sample.clone()]),
        Value::some(Value::Int(10))
    );
    assert_eq!(
        ok("(fn [b] (bytes/get b 3))", vec![sample.clone()]),
        Value::some(Value::Int(255))
    );
    assert_eq!(
        ok("(fn [b] (bytes/get b -1))", vec![sample.clone()]),
        Value::nil()
    );
    assert_eq!(
        ok("(fn [b] (bytes/get b 4))", vec![sample.clone()]),
        Value::nil()
    );
    assert_eq!(
        ok("(fn [b] (bytes/slice b 1 3))", vec![sample.clone()]),
        Value::bytes([20u8, 30])
    );
    assert_eq!(
        ok("(fn [b] (bytes/slice b 2 2))", vec![sample.clone()]),
        Value::bytes([])
    );
    assert_eq!(
        ok(
            "(fn [a b] (bytes/concat a b))",
            vec![Value::bytes([1u8, 2]), Value::bytes([3u8, 4])]
        ),
        Value::bytes([1u8, 2, 3, 4])
    );
    assert_eq!(
        ok("(fn [] (bytes/from-list [0 1 255]))", vec![]),
        Value::bytes([0u8, 1, 255])
    );
    assert_eq!(
        ok("(fn [] (bytes/from-list ['1 '2]))", vec![]),
        Value::bytes([1u8, 2])
    );
    assert_eq!(
        ok("(fn [b] (bytes/to-list b))", vec![sample]),
        Value::list(vec![
            Value::Int(10),
            Value::Int(20),
            Value::Int(30),
            Value::Int(255),
        ])
    );
    assert_eq!(
        ok(
            "(fn [s] (bytes/to-utf8 (bytes/from-utf8 s)))",
            vec![Value::text("hello")]
        ),
        Value::some(Value::text("hello"))
    );
    assert_eq!(
        ok(
            "(fn [b] (bytes/to-utf8 b))",
            vec![Value::bytes([0xffu8, 0xfe])]
        ),
        Value::nil()
    );
}

#[test]
fn given_bytes_builtins_when_bounds_or_byte_range_invalid_then_body_error_returned() {
    use crate::eval::{run_with, Stop};

    let sample = Value::bytes([1u8, 2, 3]);
    let limits = crate::budget::Limits::unbounded(crate::DEFAULT_FUEL);

    for (name, src, args) in [
        (
            "neg_start",
            "(fn [b] (bytes/slice b -1 2))",
            vec![sample.clone()],
        ),
        (
            "end_lt_start",
            "(fn [b] (bytes/slice b 2 1))",
            vec![sample.clone()],
        ),
        ("end_gt_len", "(fn [b] (bytes/slice b 0 4))", vec![sample]),
        ("neg_byte", "(fn [] (bytes/from-list [-1]))", vec![]),
        ("big_byte", "(fn [] (bytes/from-list [256]))", vec![]),
    ] {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{name}: {}", d.render("f", src)));
        let (res, _) = run_with(&c.program, args, &limits);
        assert!(
            matches!(res, Err(Stop::Body(..))),
            "{name}: expected Stop::Body, got {res:?}"
        );
    }
}

#[test]
fn given_tight_budget_when_allocating_bytes_builtins_run_then_memory_error_stops_evaluation() {
    use crate::budget::Limits;
    use crate::eval::{run_with, Stop};

    let big = Value::bytes(vec![7u8; 256]);
    let big_text = Value::text(&"a".repeat(256));
    let big_list = Value::list((0..64).map(|i| Value::Int(i % 256)).collect());

    for (name, src, args) in [
        (
            "concat",
            "(fn [a b] (bytes/concat a b))",
            vec![big.clone(), big.clone()],
        ),
        ("slice", "(fn [b] (bytes/slice b 0 256))", vec![big.clone()]),
        ("to-list", "(fn [b] (bytes/to-list b))", vec![big]),
        (
            "from-list",
            "(fn [xs] (bytes/from-list xs))",
            vec![big_list],
        ),
        ("from-utf8", "(fn [s] (bytes/from-utf8 s))", vec![big_text]),
    ] {
        let c = compile("f", src).unwrap_or_else(|d| panic!("{name}: {}", d.render("f", src)));
        let budget = TestCapBudget::new(32);
        let limits = Limits::unbounded(crate::DEFAULT_FUEL).with_budget(&budget);
        let (res, _) = run_with(&c.program, args, &limits);
        assert!(
            matches!(res, Err(Stop::Memory)),
            "{name}: expected Stop::Memory, got {res:?}"
        );
    }
}
