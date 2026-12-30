use crate::{declare, declare_with, Dialect, ExpansionLimits, Limits, Value};
use proptest::prelude::*;

fn declared(dialect: &Dialect, name: &str, source: &str) -> crate::CompiledFn {
    match declare_with(dialect, name, source) {
        Ok(f) => f,
        Err(d) => panic!("{}", d.render(name, source)),
    }
}

fn refused(dialect: &Dialect, name: &str, source: &str) -> String {
    match declare_with(dialect, name, source) {
        Ok(f) => panic!("expected `{source}` to be refused, got {}", f.signature()),
        Err(d) => d.render(name, source),
    }
}

#[test]
fn pattern_macros_error_reports_call_site_line() {
    let source = "(defsyntax bad\n  ([?x] (+ ?x \"oops\")))\n\n(fn [a]\n  (bad a))";
    let err = refused(&Dialect::new(), "f", source);
    assert!(
        err.contains("line 5"),
        "expected call-site line 5, got:\n{err}"
    );

    let arg_err_source = "(defsyntax id\n  ([?x] (+ 1 ?x)))\n\n(fn [a]\n  (id\n    \"oops\"))";
    let arg_err = refused(&Dialect::new(), "g", arg_err_source);
    assert!(
        arg_err.contains("line 6"),
        "expected argument line 6, got:\n{arg_err}"
    );
}

#[test]
fn expansion_bounds_nesting_cap_and_node_budget() {
    let recursive = r#"
(defsyntax spin
  ([?x] (spin ?x)))
(fn [x] (spin x))
"#;
    let err = refused(&Dialect::new(), "f", recursive);
    assert!(
        err.contains("spin") && err.contains("depth"),
        "expected depth error naming `spin`, got:\n{err}"
    );

    let duplicating = r#"
(defsyntax d0 ([?x] (+ ?x ?x)))
(defsyntax d1 ([?x] (+ (d0 ?x) (d0 ?x))))
(defsyntax d2 ([?x] (+ (d1 ?x) (d1 ?x))))
(defsyntax d3 ([?x] (+ (d2 ?x) (d2 ?x))))
(defsyntax d4 ([?x] (+ (d3 ?x) (d3 ?x))))
(defsyntax d5 ([?x] (+ (d4 ?x) (d4 ?x))))
(defsyntax d6 ([?x] (+ (d5 ?x) (d5 ?x))))
(defsyntax d7 ([?x] (+ (d6 ?x) (d6 ?x))))
(defsyntax d8 ([?x] (+ (d7 ?x) (d7 ?x))))
(defsyntax d9 ([?x] (+ (d8 ?x) (d8 ?x))))
(defsyntax d10 ([?x] (+ (d9 ?x) (d9 ?x))))
(defsyntax d11 ([?x] (+ (d10 ?x) (d10 ?x))))
(defsyntax d12 ([?x] (+ (d11 ?x) (d11 ?x))))
(fn [x] (d12 x))
"#;
    let err = refused(&Dialect::new(), "g", duplicating);
    assert!(
        err.contains("node budget") && err.contains("macro `d"),
        "expected node budget error naming a macro, got:\n{err}"
    );

    let tight = Dialect::new().with_expansion_limits(ExpansionLimits {
        max_depth: 2,
        max_nodes: 50,
        ..ExpansionLimits::default()
    });
    let nested3 = r#"
(defsyntax add
  ([?a ?b] (+ ?a ?b))
  ([?a ?b ...] (+ ?a (add ?b ...))))
(fn [x] (add x 1 2 3))
"#;
    let err = refused(&tight, "h", nested3);
    assert!(err.contains("add") && err.contains("depth"), "{err}");
}

fn on_host_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(f)
        .expect("spawns")
        .join()
        .expect("no stack overflow on a host thread")
}

#[test]
fn given_a_macro_whose_expansion_nests_past_the_cap_when_declared_on_a_host_thread_then_it_is_refused(
) {
    let mut step = String::from("(wrap ?r ...)");
    for _ in 0..40 {
        step = format!("(+ 1 {step})");
    }
    let args: Vec<String> = (0..120).map(|i| i.to_string()).collect();
    let source = format!(
        "(defsyntax wrap ([?e] ?e) ([?e ?r ...] {step}))\n(fn [] (wrap {}))",
        args.join(" ")
    );
    let err = on_host_thread(move || refused(&Dialect::new(), "deep", &source));
    assert!(
        err.contains("nests deeper than"),
        "expected the expansion nesting cap, got:\n{err}"
    );
}

#[test]
fn given_a_kind_macro_at_the_source_nesting_cap_when_declared_then_expansion_adds_no_level() {
    let mut body = String::from("1");
    for _ in 0..(crate::DEFAULT_MAX_NESTING - 2) {
        body = format!("(+ 1 {body})");
    }
    let source = format!("(pred [x] (= x {body}))");
    let f = declared(&Dialect::new().with_standard_prelude(), "at_cap", &source);
    assert_eq!(f.signature().to_string(), "(int) -> bool");
}

#[test]
fn expanded_preserves_hygiene_and_excludes_defsyntax() {
    let source = r#"
(defsyntax with_tmp
  ([?val ?body]
   (let [tmp ?val] ?body)))

(fn [tmp]
  (with_tmp 10 (+ tmp 1)))
"#;
    let f = declared(&Dialect::new(), "f", source);
    let expanded = f.expanded();
    assert!(!expanded.contains("defsyntax"), "got: {expanded}");
    assert!(!expanded.contains("with_tmp"), "got: {expanded}");
    assert!(expanded.contains("tmp__m"), "got: {expanded}");

    let redeclared =
        declare("f", expanded).unwrap_or_else(|d| panic!("{}", d.render("f", expanded)));
    assert_eq!(redeclared.signature(), f.signature());
    assert_eq!(redeclared.expanded(), expanded);
    let limits = Limits::unbounded(1_000);
    assert_eq!(
        redeclared.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::Int(6)
    );
}

#[test]
fn expanded_preserves_all_literals_and_hints() {
    let source = r##"
(defsyntax tag_score
  ([?s]
   (cond (>= ?s 90.0) (str "a\"b\\c\nd\te")
         (>= ?s 0.0)  (get-or (hmap 1 "one" 2 "two") 1 "other")
         :else        (if (contains #{"x" "y"} "x")
                        (str (map (fn [c] (if (= c \space) \- c)) (chars "a b")))
                        "z"))))

(fn ^text [^float s ^int n ^bool flag ^text label]
  (let [unused [1 2 3]
        empty []
        opt nil
        ch \newline
        tab \tab]
    (if (and flag (> n 0))
      (tag_score s)
      label)))
"##;
    let f = declared(&Dialect::new(), "f", source);
    let expanded = f.expanded();
    assert!(!expanded.contains("defsyntax"), "got: {expanded}");
    assert!(!expanded.contains("tag_score"), "got: {expanded}");
    assert!(
        expanded.contains("90.0"),
        "whole float lost decimal: {expanded}"
    );
    assert!(
        expanded.contains("0.0"),
        "zero float lost decimal: {expanded}"
    );
    assert!(expanded.contains(":else"), "got: {expanded}");

    let redeclared =
        declare("f", expanded).unwrap_or_else(|d| panic!("{}", d.render("f", expanded)));
    assert_eq!(redeclared.signature(), f.signature());
    let limits = Limits::unbounded(10_000);
    for args in [
        vec![
            Value::Float(95.0),
            Value::Int(1),
            Value::Bool(true),
            Value::text("fallback"),
        ],
        vec![
            Value::Float(10.0),
            Value::Int(1),
            Value::Bool(true),
            Value::text("fallback"),
        ],
        vec![
            Value::Float(-1.0),
            Value::Int(1),
            Value::Bool(true),
            Value::text("fallback"),
        ],
        vec![
            Value::Float(95.0),
            Value::Int(0),
            Value::Bool(false),
            Value::text("fallback"),
        ],
    ] {
        assert_eq!(
            redeclared.call(&args, &limits).result,
            f.call(&args, &limits).result
        );
    }
}

#[test]
fn expanded_round_trip_io_action() {
    use crate::{BoundaryType, ChainLimits, CommandSig, CommandType, Journal};

    let fetch = CommandSig::new(
        "fetch",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Int),
    );
    let with_prelude = Dialect::new()
        .command(fetch.clone())
        .prelude("(defsyntax task ([?params ?body] (fn ?params ?body)))");
    let f = declared(&with_prelude, "load", "(task [k] (fetch k))");
    let expanded = f.expanded();
    assert!(!expanded.contains("defsyntax"), "got: {expanded}");
    assert!(!expanded.contains("task"), "got: {expanded}");

    let no_prelude = Dialect::new().command(fetch);
    let redeclared = declared(&no_prelude, "load", expanded);
    assert_eq!(redeclared.signature(), f.signature());
    let mut journal = Journal::new();
    journal.push("fetch", vec![Value::text("k1")], Value::Int(42));
    let limits = ChainLimits::unbounded(1_000);
    assert_eq!(
        redeclared
            .step(&[Value::text("k1")], &journal, &limits)
            .result,
        f.step(&[Value::text("k1")], &journal, &limits).result
    );
}

proptest! {
    #[test]
    fn expanded_round_trip(
        a in -10_000i64..10_000,
        b in -10_000i64..10_000,
        c in -10_000i64..10_000,
        whole in -100i64..100,
    ) {
        let limits = Limits::unbounded(10_000);
        let empty = Dialect::default();

        let add_src = r#"
(defsyntax add
  ([?a ?b] (+ ?a ?b))
  ([?a ?b ...] (+ ?a (add ?b ...))))

(fn [x y z] (add x y z 10))
"#;
        let with_tmp_src = r#"
(defsyntax with_tmp
  ([?val ?body]
   (let [tmp ?val] ?body)))

(fn [tmp]
  (with_tmp 10 (+ tmp 1)))
"#;
        let apply_twice_src = r#"
(defsyntax apply_twice
  ([?f ?x]
   ((fn [y] (?f (?f y))) ?x)))

(fn [y]
  (apply_twice (fn [z] (+ z y)) 1))
"#;
        let unwrap_or_src = r#"
(defsyntax unwrap_or
  ([?opt ?default]
   (match ?opt
     nil ?default
     (some v) v)))

(fn [v]
  (unwrap_or nil (+ v 1)))
"#;
        let make_list_src = r#"
(defsyntax make_list
  ([?xs ...] [?xs ...]))

(fn [x y z]
  (fold + 0 (make_list x y z)))
"#;
        let float_src = r#"
(defsyntax add_one_f
  ([?x] (+ ?x 1.0)))

(fn [^float x] (add_one_f x))
"#;

        let cases: Vec<(&str, Dialect, &str, Vec<Value>)> = vec![
            (
                "sum4",
                Dialect::new(),
                add_src,
                vec![Value::Int(a), Value::Int(b), Value::Int(c)],
            ),
            ("with_tmp", Dialect::new(), with_tmp_src, vec![Value::Int(a)]),
            (
                "apply_twice",
                Dialect::new(),
                apply_twice_src,
                vec![Value::Int(a)],
            ),
            (
                "unwrap_or",
                Dialect::new(),
                unwrap_or_src,
                vec![Value::Int(a)],
            ),
            (
                "make_list",
                Dialect::new(),
                make_list_src,
                vec![Value::Int(a), Value::Int(b), Value::Int(c)],
            ),
            (
                "pred_adult",
                Dialect::new().prelude("(defsyntax pred ([?params ?body] (fn ^bool ?params ?body)))"),
                "(pred [age] (>= age 18))",
                vec![Value::Int(a)],
            ),
            (
                "float_macro",
                Dialect::new(),
                float_src,
                vec![Value::Float(whole as f64)],
            ),
        ];

        for (name, dialect, src, args) in cases {
            let orig = declared(&dialect, name, src);
            let expanded = orig.expanded();
            prop_assert!(!expanded.contains("defsyntax"));
            let redeclared = declare_with(&empty, name, expanded)
                .unwrap_or_else(|d| panic!("{}", d.render(name, expanded)));
            prop_assert_eq!(redeclared.signature(), orig.signature());
            prop_assert_eq!(
                redeclared.call(&args, &limits).result,
                orig.call(&args, &limits).result
            );
            prop_assert_eq!(redeclared.expanded(), expanded);
        }
    }
}

#[test]
fn standard_prelude_is_opt_in_and_loads_without_io() {
    let default_dialect = Dialect::new();
    assert!(default_dialect.preludes().is_empty());

    let dialect = Dialect::new().with_standard_prelude();
    #[allow(unused_mut)]
    let mut expected = vec![
        crate::PRED_PRELUDE.to_string(),
        crate::CORE_PRELUDE.to_string(),
    ];
    #[cfg(feature = "modules")]
    expected.push(crate::MODULE_PRELUDE.to_string());
    assert_eq!(dialect.preludes(), expected.as_slice());

    #[cfg(not(feature = "modules"))]
    {
        let err = declare_with(&dialect, "no_mod", "(defn f [x] (+ x 1))").unwrap_err();
        assert!(err.message.contains("defn"), "{err:?}");
    }

    let f = declared(&dialect, "adult", "(pred [age] (>= age 18))");
    assert_eq!(f.signature().to_string(), "(int) -> bool");
    let limits = Limits::unbounded(1_000);
    assert_eq!(
        f.call(&[Value::Int(21)], &limits).result.unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        f.call(&[Value::Int(12)], &limits).result.unwrap(),
        Value::Bool(false)
    );

    let expanded = f.expanded();
    assert!(!expanded.contains("pred"), "got: {expanded}");
    let redeclared = declare("adult", expanded).unwrap();
    assert_eq!(redeclared.signature(), f.signature());
    assert_eq!(
        redeclared.call(&[Value::Int(21)], &limits).result.unwrap(),
        Value::Bool(true)
    );

    let err = refused(&dialect, "bad_pred", "(pred [x] (+ x 1))");
    assert!(
        err.contains("hinted ^bool") && err.contains("returns int"),
        "{err}"
    );

    let nil_err = refused(&dialect, "nil_pred", "(pred [x] (if (= x 1) nil true))");
    assert!(
        nil_err.contains("hinted ^bool") && nil_err.contains("returns (option bool)"),
        "{nil_err}"
    );

    let pinned = declared(&dialect, "id_bool", "(pred [x] x)");
    assert_eq!(pinned.signature().to_string(), "(bool) -> bool");
}

fn io_do_dialect() -> Dialect {
    use crate::{BoundaryType, CommandSig, CommandType};
    Dialect::new()
        .command(CommandSig::new(
            "fetch_id",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "fetch_score",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "record",
            vec![
                CommandType::Scalar(BoundaryType::Int),
                CommandType::Scalar(BoundaryType::Int),
            ],
            CommandType::Scalar(BoundaryType::Bool),
        ))
}

#[test]
fn do_sequencing_with_direct_io_matches_nested_let_signature_and_steps() {
    use crate::{ChainLimits, Command, Journal, StepResult};

    let base = io_do_dialect();
    let with_std = base.clone().with_standard_prelude();

    let via_do = declared(
        &with_std,
        "pipeline_do",
        r#"
(fn [k]
  (let [id (fetch_id k)
        score (fetch_score id)]
    (do (record id score)
        (> score 0))))
"#,
    );
    let via_let = declared(
        &base,
        "pipeline_let",
        r#"
(fn [k]
  (let [id (fetch_id k)
        score (fetch_score id)]
    (let [_ (record id score)]
      (> score 0))))
"#,
    );

    assert_eq!(via_do.signature(), via_let.signature());
    assert_eq!(via_do.signature().to_string(), "(text) -> bool ! {io}");

    let expanded = via_do.expanded();
    let via_expanded = declared(&base, "pipeline_expanded", expanded);
    assert_eq!(via_expanded.signature(), via_do.signature());

    let args = [Value::text("user-7")];
    let limits = ChainLimits::unbounded(10_000);
    let mut journal = Journal::new();

    let expected_steps: Vec<(Command, Value)> = vec![
        (
            Command {
                name: "fetch_id".to_string(),
                args: vec![Value::text("user-7")],
            },
            Value::Int(7),
        ),
        (
            Command {
                name: "fetch_score".to_string(),
                args: vec![Value::Int(7)],
            },
            Value::Int(95),
        ),
        (
            Command {
                name: "record".to_string(),
                args: vec![Value::Int(7), Value::Int(95)],
            },
            Value::Bool(true),
        ),
    ];

    for (idx, (expected_cmd, reply)) in expected_steps.into_iter().enumerate() {
        let r_do = via_do.step(&args, &journal, &limits).result.unwrap();
        let r_let = via_let.step(&args, &journal, &limits).result.unwrap();
        let r_exp = via_expanded.step(&args, &journal, &limits).result.unwrap();
        assert_eq!(r_do, r_let);
        assert_eq!(r_do, r_exp);
        assert_eq!(
            r_do,
            StepResult::Command {
                index: idx,
                command: expected_cmd.clone(),
            }
        );
        journal.push(expected_cmd.name, expected_cmd.args, reply);
    }

    let done_do = via_do.step(&args, &journal, &limits).result.unwrap();
    let done_let = via_let.step(&args, &journal, &limits).result.unwrap();
    let done_exp = via_expanded.step(&args, &journal, &limits).result.unwrap();
    assert_eq!(done_do, StepResult::Done(Value::Bool(true)));
    assert_eq!(done_do, done_let);
    assert_eq!(done_do, done_exp);
}

#[test]
fn standard_prelude_new_macros_expanded_round_trip() {
    let with_std = Dialect::new().with_standard_prelude();
    let plain = Dialect::new();
    let limits = Limits::unbounded(10_000);

    let cases: Vec<(&str, &str, Vec<Vec<Value>>)> = vec![
        (
            "rt_thread_first",
            "(fn [^int x] (let [inc (fn [n] (+ n 1))] (-> x inc (+ 2) (* 3))))",
            vec![vec![Value::Int(0)], vec![Value::Int(5)]],
        ),
        (
            "rt_thread_last",
            "(fn [^int x] (let [inc (fn [n] (+ n 1))] (->> x inc (- 10))))",
            vec![vec![Value::Int(0)], vec![Value::Int(4)]],
        ),
        (
            "rt_as_thread",
            "(fn [^int x] (as-> x v (+ v 1) (* v 2) (- 100 v)))",
            vec![vec![Value::Int(3)], vec![Value::Int(10)]],
        ),
        (
            "rt_some_first",
            "(fn [^text k] (some-> (get (hmap \"a\" (hmap \"b\" 9)) \"a\") (get k)))",
            vec![vec![Value::text("b")], vec![Value::text("z")]],
        ),
        (
            "rt_some_last",
            "(fn [^bool ok ^int v] (let [sub (fn [a b] (some (- a b)))] (some->> (if ok (some 3) nil) (sub v))))",
            vec![
                vec![Value::Bool(true), Value::Int(10)],
                vec![Value::Bool(false), Value::Int(10)],
            ],
        ),
        (
            "rt_if_let",
            "(fn [^bool ok] (if-let [n (if ok (some 7) nil)] (+ n 1) 0))",
            vec![vec![Value::Bool(true)], vec![Value::Bool(false)]],
        ),
        (
            "rt_when_let",
            "(fn [^bool ok] (when-let [n (if ok (some 7) nil)] (* n 2)))",
            vec![vec![Value::Bool(true)], vec![Value::Bool(false)]],
        ),
    ];

    for (name, src, arg_sets) in cases {
        let orig = declared(&with_std, name, src);
        let expanded = orig.expanded();
        for macro_name in [
            "->", "->>", "as->", "some->", "some->>", "if-let", "when-let", "defn",
        ] {
            assert!(
                !expanded.contains(macro_name),
                "{name}: expanded still contains `{macro_name}`: {expanded}"
            );
        }
        let redeclared = declared(&plain, name, expanded);
        assert_eq!(redeclared.signature(), orig.signature());
        assert_eq!(redeclared.expanded(), expanded);
        for args in arg_sets {
            assert_eq!(
                redeclared.call(&args, &limits).result,
                orig.call(&args, &limits).result
            );
        }
    }

    #[cfg(feature = "modules")]
    {
        use crate::declare_module;

        let mod_src = r#"
(defn pipeline ^int [^int x]
  (let [inc_opt (fn [a] (some (+ a 1)))]
    (if-let [n (when-let [y (some-> (some x) inc_opt)]
                 (-> y (* 2)))]
      n
      0)))
"#;
        let m = declare_module(&with_std, "rt_mod", mod_src)
            .unwrap_or_else(|d| panic!("{}", d.render("rt_mod", mod_src)));
        let f = m.get("pipeline").unwrap();
        let expanded = f.expanded();
        assert!(!expanded.contains("defn"), "got: {expanded}");
        assert!(!expanded.contains("->"), "got: {expanded}");
        let redeclared = declared(&plain, "pipeline", expanded);
        assert_eq!(redeclared.signature(), f.signature());
        assert_eq!(
            redeclared.call(&[Value::Int(4)], &limits).result,
            f.call(&[Value::Int(4)], &limits).result
        );
    }
}

#[test]
fn given_defsyntax_emitting_loop_when_expanded_then_bare_dialect_round_trips() {
    let limits = Limits::unbounded(10_000);
    let source = r#"
(defsyntax repeat_sum
  ([?n ?expr]
   (loop [acc 0 i ?n]
     (if (<= i 0) acc (recur (+ acc ?expr) (- i 1))))))

(fn [acc i]
  (repeat_sum i (+ acc i)))
"#;
    let f = declared(&Dialect::new(), "repeat_sum_rt", source);
    let expanded = f.expanded();
    assert!(!expanded.contains("defsyntax"), "got: {expanded}");
    assert!(!expanded.contains("repeat_sum"), "got: {expanded}");
    assert!(expanded.contains("(loop "), "got: {expanded}");
    assert!(expanded.contains("(recur "), "got: {expanded}");
    assert!(expanded.contains("acc__m"), "got: {expanded}");
    assert!(expanded.contains("i__m"), "got: {expanded}");

    let redeclared = declared(&Dialect::new(), "repeat_sum_rt", expanded);
    assert_eq!(redeclared.signature(), f.signature());
    assert_eq!(redeclared.expanded(), expanded);
    assert_eq!(
        redeclared
            .call(&[Value::Int(10), Value::Int(4)], &limits)
            .result
            .unwrap(),
        Value::Int(56)
    );
}

#[test]
fn defsyntax_hygiene_with_record_patterns_and_command_type_record_io() {
    use crate::{BoundaryType, ChainLimits, Command, CommandSig, CommandType, Journal, StepResult};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    let user_ty = CommandType::record(BTreeMap::from([
        ("age".to_string(), CommandType::Scalar(BoundaryType::Int)),
        ("bonus".to_string(), CommandType::Scalar(BoundaryType::Int)),
    ]));
    let dialect = Dialect::new()
        .with_standard_prelude()
        .command(CommandSig::new(
            "fetch_user",
            vec![CommandType::Scalar(BoundaryType::Int)],
            user_ty,
        ));

    let src = r#"
(defsyntax with_user_age
  ([?cmd ?extra]
   (let [{:keys [age] :bonus bonus_val} ?cmd]
     (+ (+ age bonus_val) ?extra))))

(fn [^int id ^int age]
  (with_user_age (fetch_user id) age))
"#;
    let f = declared(&dialect, "macro_rec_io", src);
    assert_eq!(f.signature().to_string(), "(int, int) -> int ! {io}");

    let args = [Value::Int(1), Value::Int(5)];
    let limits = ChainLimits::unbounded(10_000);
    let mut journal = Journal::new();

    assert_eq!(
        f.step(&args, &journal, &limits).result.unwrap(),
        StepResult::Command {
            index: 0,
            command: Command {
                name: "fetch_user".to_string(),
                args: vec![Value::Int(1)],
            },
        }
    );
    journal.push(
        "fetch_user",
        vec![Value::Int(1)],
        Value::record(BTreeMap::from([
            (Arc::from("age"), Value::Int(30)),
            (Arc::from("bonus"), Value::Int(7)),
        ])),
    );
    assert_eq!(
        f.step(&args, &journal, &limits).result.unwrap(),
        StepResult::Done(Value::Int(42))
    );
}

#[test]
fn core_prelude_exposes_only_pure_body_macros() {
    let dialect = Dialect::new().with_core_prelude();
    assert_eq!(dialect.preludes(), &[crate::CORE_PRELUDE.to_string()]);

    let limits = Limits::unbounded(1_000);
    let f = declared(
        &dialect,
        "pipe_opt",
        "(fn [x] (if-let [v (some-> (if (> x 0) (some x) nil) ((fn [n] (some (+ n 1)))))] (-> v (* 2)) 0))",
    );
    assert_eq!(
        f.call(&[Value::Int(4)], &limits).result.unwrap(),
        Value::Int(10)
    );
    assert_eq!(
        f.call(&[Value::Int(0)], &limits).result.unwrap(),
        Value::Int(0)
    );

    let no_pred = declare_with(&dialect, "p", "(pred [x] (> x 0))").unwrap_err();
    assert!(no_pred.message.contains("pred"), "{no_pred:?}");
    let no_defn = declare_with(&dialect, "m", "(defn f [x] (+ x 1))").unwrap_err();
    assert!(no_defn.message.contains("defn"), "{no_defn:?}");
}

#[cfg(feature = "modules")]
#[test]
fn module_prelude_works_standalone() {
    let dialect = Dialect::new().with_module_prelude();
    assert_eq!(dialect.preludes(), &[crate::MODULE_PRELUDE.to_string()]);
    let m = crate::declare_module(&dialect, "m", "(defn inc ^int [^int x] (+ x 1))").unwrap();
    let f = m.get("inc").unwrap();
    assert_eq!(
        f.call(&[Value::Int(4)], &Limits::unbounded(1_000))
            .result
            .unwrap(),
        Value::Int(5)
    );
}

#[cfg(feature = "modules")]
#[test]
fn standard_prelude_matches_all_slices() {
    let combined = format!(
        "{}\n\n{}\n\n{}",
        crate::PRED_PRELUDE.trim_end(),
        crate::CORE_PRELUDE.trim_end(),
        crate::MODULE_PRELUDE.trim_end(),
    );
    assert_eq!(crate::STANDARD_PRELUDE.trim_end(), combined);
}

fn expand_for_hygiene_test(source: &str) -> String {
    let mut forms = crate::syntax::parse_prelude_forms_with(source, crate::SourceLimits::default())
        .expect("parse forms");
    let form = forms.pop().expect("body form");
    let expanded = crate::macros::expand_declaration(&[], &forms, form, ExpansionLimits::default())
        .expect("expand declaration");
    crate::syntax::format_syntax(&expanded)
}

#[test]
fn given_defsyntax_with_qualified_enum_variant_patterns_when_expanded_then_ctors_stay_unrenamed_and_payload_vars_are_hygienic(
) {
    let source = r#"
(defsyntax handle_event
  ([?ev ?fallback]
   (match ?ev
     Event/Pending ?fallback
     (Event/Signup {:email e}) (str e ":" ?fallback)
     (Event/Nested (Inner/Wrap v)) (+ v 1))))

(fn [ev e v]
  (handle_event ev e))
"#;
    let rendered = expand_for_hygiene_test(source);

    assert!(
        rendered.contains("Event/Pending"),
        "unit variant constructor should not be renamed: {rendered}"
    );
    assert!(
        !rendered.contains("Event/Pending__m"),
        "unit variant constructor was alpha-renamed: {rendered}"
    );
    assert!(
        rendered.contains("(Event/Signup {:email e__m"),
        "payload variant constructor should stay unrenamed while payload var `e` is alpha-renamed: {rendered}"
    );
    assert!(
        !rendered.contains("Event/Signup__m"),
        "payload variant constructor was alpha-renamed: {rendered}"
    );
    assert!(
        rendered.contains("(Event/Nested (Inner/Wrap v__m"),
        "nested qualified variant constructors should stay unrenamed while `v` is alpha-renamed: {rendered}"
    );
    assert!(
        !rendered.contains("Inner/Wrap__m"),
        "nested qualified variant constructor was alpha-renamed: {rendered}"
    );
    assert!(
        rendered.contains("(str e__m"),
        "arm body should reference hygienically renamed payload binding `e__m*`: {rendered}"
    );
    assert!(
        rendered.contains(":\" e)"),
        "caller-supplied `e` in ?fallback must not be captured by macro pattern binding: {rendered}"
    );
}

#[test]
fn given_match_arm_with_qualified_variant_payload_binding_shadowing_macro_when_expanded_then_local_shadows_macro(
) {
    let source = r#"
(defsyntax ping
  ([] 99))

(fn [ev]
  (match ev
    Event/Pending (ping)
    (Event/Signup {:email ping}) (ping)))
"#;
    let rendered = expand_for_hygiene_test(source);

    assert!(
        rendered.contains("Event/Pending 99"),
        "Event/Pending must not shadow macro `ping`: {rendered}"
    );
    assert!(
        rendered.contains("(Event/Signup {:email ping}) (ping)"),
        "payload binding `ping` inside qualified variant pattern must shadow macro `ping`: {rendered}"
    );
}

fn call_nullary(source: &str) -> Value {
    let f = declared(&Dialect::new(), "f", source);
    f.call(&[], &Limits::unbounded(1_000)).result.unwrap()
}

#[test]
fn given_a_macro_call_inside_syntax_text_when_compiled_then_the_text_is_the_unexpanded_call() {
    let source = "(defsyntax inc1 ([?x] (+ ?x 1)))\n(fn [] (syntax/text (inc1   1)))";
    assert_eq!(call_nullary(source), Value::text("(inc1 1)"));
}

#[test]
fn given_a_template_passing_a_call_site_macro_call_to_syntax_text_when_compiled_then_the_text_is_what_the_caller_wrote(
) {
    let source = "(defsyntax inc1 ([?x] (+ ?x 1)))\n\
                  (defsyntax show ([?x] (syntax/text ?x)))\n\
                  (fn [] (show (inc1   2)))";
    assert_eq!(call_nullary(source), Value::text("(inc1 2)"));
}

#[test]
fn given_a_template_passing_a_call_site_form_to_syntax_line_when_called_then_it_is_the_form_own_line(
) {
    let source =
        "(defsyntax where\n  ([?x] (syntax/line ?x)))\n\n(fn []\n  (where\n    (+ 1\n       2)))";
    assert_eq!(call_nullary(source), Value::Int(6));
}

#[test]
fn given_a_template_built_form_in_syntax_line_when_called_then_it_is_the_macro_call_line() {
    let source =
        "(defsyntax built\n  ([?x]\n   (syntax/line (+ ?x 1))))\n\n(fn []\n\n  (built\n    5))";
    assert_eq!(call_nullary(source), Value::Int(7));
}

#[test]
fn given_a_macro_call_outside_syntax_text_in_the_same_declaration_when_called_then_it_is_still_expanded(
) {
    let source = "(defsyntax inc1 ([?x] (+ ?x 1)))\n\
                  (fn [] (if (= (syntax/text (inc1 1)) \"(inc1 1)\") (inc1 1) 0))";
    assert_eq!(call_nullary(source), Value::Int(2));
}

#[test]
fn given_syntax_text_of_a_macro_call_inside_a_vector_literal_when_called_then_the_text_is_the_unexpanded_call(
) {
    let source =
        "(defsyntax inc1 ([?x] (+ ?x 1)))\n(fn [] (tuple (syntax/text (inc1 1)) (inc1 1)))";
    assert_eq!(
        call_nullary(source),
        Value::tuple(vec![Value::text("(inc1 1)"), Value::Int(2)])
    );
}

#[test]
fn given_syntax_text_of_a_macro_call_as_a_let_binding_value_when_called_then_the_text_is_the_unexpanded_call(
) {
    let source = "(defsyntax inc1 ([?x] (+ ?x 1)))\n(fn [] (let [t (syntax/text (inc1 1))] t))";
    assert_eq!(call_nullary(source), Value::text("(inc1 1)"));
}

#[test]
fn given_caller_let_shadowing_some_let_and_plus_when_calling_standard_prelude_macros_then_prelude_is_not_hijacked(
) {
    let dialect = Dialect::new()
        .with_standard_prelude()
        .prelude("(defsyntax add_ten ([?x] (let [tmp ?x] (+ tmp 10))))");
    let limits = Limits::unbounded(1_000);

    let f_when = declared(
        &dialect,
        "f_when",
        "(fn [opt] (let [some (fn [x] 999) let 0 + (fn [a b] 0)] (when-let [v opt] (add_ten v))))",
    );
    assert_eq!(
        f_when
            .call(&[Value::some(Value::Int(5))], &limits)
            .result
            .unwrap(),
        Value::some(Value::Int(15))
    );
    assert_eq!(
        f_when.call(&[Value::nil()], &limits).result.unwrap(),
        Value::nil()
    );

    let f_if = declared(
        &dialect,
        "f_if",
        "(fn [opt] (let [some (fn [x] 999) let 0 + (fn [a b] 0)] (if-let [v opt] (add_ten v) 0)))",
    );
    assert_eq!(
        f_if.call(&[Value::some(Value::Int(5))], &limits)
            .result
            .unwrap(),
        Value::Int(15)
    );
    assert_eq!(
        f_if.call(&[Value::nil()], &limits).result.unwrap(),
        Value::Int(0)
    );

    let f_as = declared(
        &dialect,
        "f_as",
        "(fn [x] (let [some (fn [y] 999) let 0 + (fn [a b] 0)] (as-> x as-> (add_ten as->) (add_ten as->))))",
    );
    assert_eq!(
        f_as.call(&[Value::Int(2)], &limits).result.unwrap(),
        Value::Int(22)
    );
}

#[test]
fn given_caller_let_shadowing_assoc_and_update_when_calling_prelude_macro_then_builtins_are_not_hijacked(
) {
    let dialect = Dialect::new().prelude(
        "(defsyntax bump_rec ([?r ?k] (let [f (fn [v] (+ 1 v))] (update (assoc ?r :tag 1) :n f))))",
    );
    let limits = Limits::unbounded(1_000);
    let f = declared(
        &dialect,
        "f",
        "(fn [x] (let [assoc 0 update 0 + 0] (:n (bump_rec {:n x :tag 0} :n))))",
    );
    assert_eq!(
        f.call(&[Value::Int(41)], &limits).result.unwrap(),
        Value::Int(42)
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_module_def_shadowing_some_and_plus_when_calling_standard_prelude_macros_then_prelude_is_not_hijacked(
) {
    let dialect = Dialect::new()
        .with_standard_prelude()
        .prelude("(defsyntax add_ten ([?x] (+ ?x 10)))");
    let limits = Limits::unbounded(1_000);
    let source = r#"
(def some (fn [x] 999))
(def + (fn [a b] 0))

(defn use_when [opt]
  (when-let [v opt] (add_ten v)))

(defn use_if [opt]
  (if-let [v opt] (add_ten v) -1))

(defn use_as [x]
  (as-> x n (add_ten n) (add_ten n)))
"#;
    let m = crate::declare_module(&dialect, "m", source).unwrap_or_else(|d| {
        panic!("{}", d.render("m", source));
    });

    assert_eq!(
        m.get("use_when")
            .unwrap()
            .call(&[Value::some(Value::Int(7))], &limits)
            .result
            .unwrap(),
        Value::some(Value::Int(17))
    );
    assert_eq!(
        m.get("use_if")
            .unwrap()
            .call(&[Value::some(Value::Int(7))], &limits)
            .result
            .unwrap(),
        Value::Int(17)
    );
    assert_eq!(
        m.get("use_as")
            .unwrap()
            .call(&[Value::Int(3)], &limits)
            .result
            .unwrap(),
        Value::Int(23)
    );
}

#[test]
fn given_caller_let_shadowing_builtins_when_calling_do_then_prelude_do_is_not_hijacked() {
    use crate::{ChainLimits, Journal, StepResult};

    let dialect = io_do_dialect()
        .with_standard_prelude()
        .prelude("(defsyntax io_inc ([?m] (do (+ ?m 1))))");
    let f = declared(
        &dialect,
        "load",
        "(fn [k] (let [some (fn [x] 0) let 0 + (fn [a b] 0)] (do (io_inc (fetch_id k)))))",
    );
    assert_eq!(f.signature().to_string(), "(text) -> int ! {io}");
    let args = [Value::text("user-7")];
    let limits = ChainLimits::unbounded(10_000);
    let mut journal = Journal::new();
    let StepResult::Command { command, .. } = f.step(&args, &journal, &limits).result.unwrap()
    else {
        panic!("expected fetch_id command");
    };
    assert_eq!(command.name, "fetch_id");
    journal.push(command.name, command.args, Value::Int(7));
    let StepResult::Done(val) = f.step(&args, &journal, &limits).result.unwrap() else {
        panic!("expected Done");
    };
    assert_eq!(val, Value::Int(8));
}

#[test]
fn given_user_defsyntax_overriding_prelude_helper_when_prelude_delegates_to_helper_then_prelude_helper_is_used(
) {
    let dialect = Dialect::new().prelude(
        "(defsyntax helper ([?x] (+ ?x 10)))\n\
         (defsyntax outer ([?x] (helper ?x)))",
    );
    let source = r#"
(defsyntax helper
  ([?x] 999))

(fn [x] (tuple (outer x) (helper x)))
"#;
    let f = declared(&dialect, "f", source);
    let limits = Limits::unbounded(1_000);
    assert_eq!(
        f.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::tuple(vec![Value::Int(15), Value::Int(999)])
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_module_defsyntax_calling_module_helper_when_caller_let_shadows_helper_then_module_helper_wins_and_arg_sees_local(
) {
    let dialect = Dialect::new().with_standard_prelude();
    let limits = Limits::unbounded(1_000);
    let source = r#"
(defsyntax with_helper
  ([?arg]
   (let [tmp (helper ?arg)]
     ((fn [] (+ tmp (helper 1)))))))

(defn main [x]
  (let [helper (fn [n] (* n 100))
        y (+ x 1)]
    (tuple (with_helper y) (helper y))))

(defn helper [n]
  (+ n 10))
"#;
    let m = crate::declare_module(&dialect, "m", source).unwrap_or_else(|d| {
        panic!("{}", d.render("m", source));
    });
    assert_eq!(
        m.get("main")
            .unwrap()
            .call(&[Value::Int(4)], &limits)
            .result
            .unwrap(),
        Value::tuple(vec![Value::Int(26), Value::Int(500)])
    );
}

const TWICE_PRELUDE: &str = "(defsyntax twice ([?x] (* 2 ?x)))";

#[test]
fn given_a_dialect_with_preludes_when_declaring_repeatedly_then_its_preludes_compile_once() {
    let dialect = Dialect::new().with_standard_prelude();
    let before = crate::macros::prelude_compiles_on_this_thread();
    for _ in 0..3 {
        declared(&dialect, "f", "(fn [^int x] (-> x (+ 1)))");
    }
    assert_eq!(crate::macros::prelude_compiles_on_this_thread() - before, 1);
}

#[test]
fn given_a_declared_dialect_when_a_prelude_is_added_then_its_macros_expand() {
    let dialect = Dialect::new().with_core_prelude();
    declared(&dialect, "f", "(fn [^int x] (-> x (+ 1)))");
    let dialect = dialect.prelude(TWICE_PRELUDE);
    let f = declared(&dialect, "g", "(fn [^int x] (twice x))");
    let out = f.call(&[Value::Int(21)], &Limits::unbounded(1_000));
    assert_eq!(out.result.unwrap(), Value::Int(42));
}

#[test]
fn given_a_cloned_dialect_when_the_clone_adds_a_prelude_then_the_original_does_not_expand_it() {
    let original = Dialect::new().with_core_prelude();
    declared(&original, "f", "(fn [^int x] (-> x (+ 1)))");
    let extended = original.clone().prelude(TWICE_PRELUDE);
    declared(&extended, "g", "(fn [^int x] (twice x))");
    refused(&original, "g", "(fn [^int x] (twice x))");
}

#[test]
fn given_a_declared_dialect_when_source_limits_tighten_then_its_preludes_are_checked_again() {
    let dialect = Dialect::new().prelude(TWICE_PRELUDE);
    declared(&dialect, "f", "(fn [] 1)");
    let dialect = dialect.with_source_limits(crate::SourceLimits {
        max_bytes: 16,
        ..crate::SourceLimits::default()
    });
    let err = refused(&dialect, "f", "(fn [] 1)");
    assert!(err.contains("16"), "{err}");
}

mod stack_safety_tests {
    use crate::ast::Pos;
    use crate::macros::{expand_declaration, ExpansionLimits};
    use crate::syntax::{Syntax, SyntaxKind};
    use std::sync::Arc;

    const STACK_BYTES: usize = 256 * 1024;
    const DEEP: usize = 4_000;

    fn pos() -> Pos {
        Pos { line: 1, col: 1 }
    }

    fn sym(name: &str) -> Syntax {
        Syntax::new(SyntaxKind::Symbol(Arc::from(name)), pos())
    }

    fn key(name: &str) -> Syntax {
        Syntax::new(SyntaxKind::Key(Arc::from(name)), pos())
    }

    fn int(n: i64) -> Syntax {
        Syntax::new(SyntaxKind::Int(n), pos())
    }

    fn list(items: Vec<Syntax>) -> Syntax {
        Syntax::new(SyntaxKind::List(items), pos())
    }

    fn vec_syn(items: Vec<Syntax>) -> Syntax {
        Syntax::new(SyntaxKind::Vector(items), pos())
    }

    fn map_syn(entries: Vec<(Syntax, Syntax)>) -> Syntax {
        Syntax::new(SyntaxKind::Map(entries), pos())
    }

    fn quote(inner: Syntax) -> Syntax {
        Syntax::new(SyntaxKind::Quote(Box::new(inner)), pos())
    }

    fn run_on_small_stack<F: FnOnce() + Send + 'static>(f: F) {
        std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn(f)
            .expect("spawn thread")
            .join()
            .expect("thread completed without overflow or panic");
    }

    fn wide_limits() -> ExpansionLimits {
        ExpansionLimits {
            max_depth: 128,
            max_nodes: usize::MAX,
            max_nesting: usize::MAX,
        }
    }

    #[test]
    fn given_deeply_nested_syntax_when_expanded_on_256_kib_stack_then_it_succeeds() {
        run_on_small_stack(|| {
            let def = list(vec![
                sym("defsyntax"),
                sym("id_m"),
                list(vec![vec_syn(vec![sym("?x")]), sym("?x")]),
            ]);
            let mut body = list(vec![sym("id_m"), int(42)]);
            for _ in 0..DEEP {
                body = vec_syn(vec![body]);
            }
            let expanded = expand_declaration(&[], &[def], body, wide_limits())
                .expect("deep syntax expansion succeeds");
            let mut cur = &expanded;
            for _ in 0..DEEP {
                let SyntaxKind::Vector(elems) = &cur.kind else {
                    panic!("expected nested vector");
                };
                assert_eq!(elems.len(), 1);
                cur = &elems[0];
            }
            assert_eq!(cur.kind, SyntaxKind::Int(42));
        });
    }

    #[test]
    fn given_deeply_nested_pattern_when_compiled_and_matched_on_256_kib_stack_then_it_succeeds() {
        run_on_small_stack(|| {
            let mut pat = sym("?x");
            let mut arg = int(7);
            for i in 0..DEEP {
                match i % 3 {
                    0 => {
                        pat = vec_syn(vec![pat]);
                        arg = vec_syn(vec![arg]);
                    }
                    1 => {
                        pat = quote(pat);
                        arg = quote(arg);
                    }
                    _ => {
                        pat = map_syn(vec![(key(":k"), pat)]);
                        arg = map_syn(vec![(key(":k"), arg)]);
                    }
                }
            }
            let def = list(vec![
                sym("defsyntax"),
                sym("unwrap"),
                list(vec![vec_syn(vec![pat]), sym("?x")]),
            ]);
            let call = list(vec![sym("unwrap"), arg]);
            let expanded = expand_declaration(&[], &[def], call, wide_limits())
                .expect("deep pattern match succeeds");
            assert_eq!(expanded.kind, SyntaxKind::Int(7));
        });
    }

    #[test]
    fn given_deeply_nested_ellipsis_pattern_when_matched_and_instantiated_on_256_kib_stack_then_it_succeeds(
    ) {
        run_on_small_stack(|| {
            let depth = 2_000;
            let mut pat = sym("?x");
            let mut tmpl = sym("?x");
            let mut arg = int(9);
            for _ in 0..depth {
                pat = vec_syn(vec![pat, sym("...")]);
                tmpl = vec_syn(vec![tmpl, sym("...")]);
                arg = vec_syn(vec![arg]);
            }
            let def = list(vec![
                sym("defsyntax"),
                sym("deep_rep"),
                list(vec![vec_syn(vec![pat]), tmpl]),
            ]);
            let call = list(vec![sym("deep_rep"), arg]);
            let expanded = expand_declaration(&[], &[def], call, wide_limits())
                .expect("deep ellipsis expansion succeeds");
            let mut cur = &expanded;
            for _ in 0..depth {
                let SyntaxKind::Vector(elems) = &cur.kind else {
                    panic!("expected nested vector");
                };
                assert_eq!(elems.len(), 1);
                cur = &elems[0];
            }
            assert_eq!(cur.kind, SyntaxKind::Int(9));
        });
    }

    #[test]
    fn given_deeply_nested_hygiene_template_and_arg_when_expanded_on_256_kib_stack_then_it_succeeds(
    ) {
        run_on_small_stack(|| {
            let mut tmpl = sym("?v");
            for _ in 0..DEEP {
                tmpl = list(vec![sym("let"), vec_syn(vec![sym("tmp"), int(1)]), tmpl]);
            }
            let mut arg = int(5);
            for _ in 0..DEEP {
                arg = vec_syn(vec![arg]);
            }
            let def = list(vec![
                sym("defsyntax"),
                sym("wrap_let"),
                list(vec![vec_syn(vec![sym("?v")]), tmpl]),
            ]);
            let call = list(vec![sym("wrap_let"), arg]);
            let expanded = expand_declaration(&[], &[def], call, wide_limits())
                .expect("deep hygiene template succeeds");
            let mut cur = &expanded;
            for _ in 0..DEEP {
                let SyntaxKind::List(items) = &cur.kind else {
                    panic!("expected let list");
                };
                assert_eq!(items.len(), 3);
                cur = &items[2];
            }
            for _ in 0..DEEP {
                let SyntaxKind::Vector(elems) = &cur.kind else {
                    panic!("expected arg vector");
                };
                assert_eq!(elems.len(), 1);
                cur = &elems[0];
            }
            assert_eq!(cur.kind, SyntaxKind::Int(5));
        });
    }

    #[test]
    fn given_deeply_nested_match_pattern_when_expanded_on_256_kib_stack_then_it_succeeds() {
        run_on_small_stack(|| {
            let mut pat = sym("leaf");
            for _ in 0..DEEP {
                pat = list(vec![sym("some"), pat]);
            }
            let tmpl = list(vec![sym("match"), sym("?x"), pat, sym("leaf")]);
            let def = list(vec![
                sym("defsyntax"),
                sym("deep_match"),
                list(vec![vec_syn(vec![sym("?x")]), tmpl]),
            ]);
            let call = list(vec![sym("deep_match"), int(1)]);
            let expanded = expand_declaration(&[], &[def], call, wide_limits())
                .expect("deep match pattern succeeds");
            let SyntaxKind::List(items) = &expanded.kind else {
                panic!("expected match list");
            };
            assert_eq!(items.len(), 4);
            let SyntaxKind::Symbol(body_sym) = &items[3].kind else {
                panic!("expected renamed leaf symbol");
            };
            assert!(body_sym.starts_with("leaf__m"), "got {body_sym}");
        });
    }
}

#[test]
fn given_tight_max_nesting_and_prelude_macro_when_expanding_let_or_fn_without_macro_calls_then_prescan_falls_back_and_accepts(
) {
    let dialect = crate::Dialect::new().prelude("(defsyntax dummy ([?x] ?x))");
    let prelude = dialect.prelude_macros().expect("compile prelude");
    let limits = ExpansionLimits {
        max_nesting: 2,
        ..ExpansionLimits::default()
    };
    let reserved = std::collections::BTreeSet::new();

    for src in ["(let [x (a)] x)", "(fn [[x]] 1)"] {
        let form = crate::parse_form(src, crate::SourceLimits::default()).expect("parse form");
        let expanded =
            crate::macros::expand_reserving(prelude, std::iter::empty(), &reserved, form, limits)
                .unwrap_or_else(|d| {
                    panic!("expected `{src}` to succeed at max_nesting=2, got: {d:?}")
                });
        assert_eq!(crate::format_syntax(&expanded), src);
    }
}

#[test]
fn given_literal_keyword_map_pattern_when_keys_are_reordered_then_it_matches_and_binds_values() {
    let source = r#"
(defsyntax combine
  ([{:a ?a :b ?b :c ?c}] (+ (* ?a 100) (+ (* ?b 10) ?c))))
(fn []
  [(combine {:a 1 :b 2 :c 3})
   (combine {:c 3 :a 1 :b 2})
   (combine {:b 2 :c 3 :a 1})])
"#;
    let f = declared(&Dialect::new(), "reordered", source);
    let val = f.call(&[], &Limits::unbounded(10_000)).result.unwrap();
    assert_eq!(
        val,
        Value::list(vec![Value::Int(123), Value::Int(123), Value::Int(123)])
    );
}

#[test]
fn given_duplicate_keys_in_map_pattern_when_defining_defsyntax_then_it_is_rejected_with_diagnostic()
{
    let source = r#"
(defsyntax dup_pat
  ([{:a ?x :a ?y}] (+ ?x ?y)))
(fn [] 0)
"#;
    let err = refused(&Dialect::new(), "dup_pat", source);
    assert!(
        err.contains("duplicate key") && err.contains(":a"),
        "expected duplicate key diagnostic for :a, got:\n{err}"
    );
}

#[test]
fn given_duplicate_keys_in_input_map_when_matching_keyword_map_pattern_then_match_fails() {
    let source = r#"
(defsyntax pick
  ([{:a ?a :b ?b}] (+ ?a ?b))
  ([?other] -1))
(fn []
  [(pick {:a 1 :a 2})
   (pick {:a 1 :a 2 :b 3})])
"#;
    let f = declared(&Dialect::new(), "dup_input", source);
    let val = f.call(&[], &Limits::unbounded(10_000)).result.unwrap();
    assert_eq!(val, Value::list(vec![Value::Int(-1), Value::Int(-1)]));
}

#[test]
fn given_extra_or_missing_keys_in_input_map_when_matching_keyword_map_pattern_then_match_fails() {
    let source = r#"
(defsyntax exact
  ([{:a ?a :b ?b}] (+ ?a ?b))
  ([?other] -1))
(fn []
  [(exact {:a 1})
   (exact {:a 1 :b 2 :c 3})
   (exact {:a 1 :c 2})
   (exact {"a" 1 :b 2})])
"#;
    let f = declared(&Dialect::new(), "extra_missing", source);
    let val = f.call(&[], &Limits::unbounded(10_000)).result.unwrap();
    assert_eq!(
        val,
        Value::list(vec![
            Value::Int(-1),
            Value::Int(-1),
            Value::Int(-1),
            Value::Int(-1),
        ])
    );
}

#[test]
fn given_nested_patterns_and_repeats_in_keyword_map_when_keys_are_reordered_then_it_matches() {
    let nested_src = r#"
(defsyntax nested
  ([{:outer {:x ?x :y ?y} :pair [?p ?q]}] (+ (+ ?x (* ?y 10)) (+ (* ?p 100) (* ?q 1000)))))
(fn []
  (nested {:pair [3 4] :outer {:y 2 :x 1}}))
"#;
    let f_nested = declared(&Dialect::new(), "nested_maps", nested_src);
    let val_nested = f_nested
        .call(&[], &Limits::unbounded(10_000))
        .result
        .unwrap();
    assert_eq!(val_nested, Value::Int(4321));

    let repeat_src = r#"
(defsyntax sum_maps
  ([{:a ?a :b ?b} ...] [(+ ?a ?b) ...]))
(fn []
  (sum_maps {:b 2 :a 1} {:a 10 :b 20}))
"#;
    let f_repeat = declared(&Dialect::new(), "repeat_maps", repeat_src);
    let val_repeat = f_repeat
        .call(&[], &Limits::unbounded(10_000))
        .result
        .unwrap();
    assert_eq!(val_repeat, Value::list(vec![Value::Int(3), Value::Int(30)]));
}

#[test]
fn given_non_keyword_map_pattern_when_keys_are_reordered_then_matching_stays_positional() {
    let source = r#"
(defsyntax int_keys
  ([{1 ?a 2 ?b}] (+ (* ?a 10) ?b))
  ([?other] -1))
(defsyntax mixed_keys
  ([{:a ?a 2 ?b}] (+ (* ?a 10) ?b))
  ([?other] -1))
(defsyntax var_key
  ([{?k ?v}] ?v))
(fn []
  [(int_keys {1 3 2 4})
   (int_keys {2 4 1 3})
   (mixed_keys {:a 3 2 4})
   (mixed_keys {2 4 :a 3})
   (var_key {:anything 99})])
"#;
    let f = declared(&Dialect::new(), "positional_maps", source);
    let val = f.call(&[], &Limits::unbounded(10_000)).result.unwrap();
    assert_eq!(
        val,
        Value::list(vec![
            Value::Int(34),
            Value::Int(-1),
            Value::Int(34),
            Value::Int(-1),
            Value::Int(99),
        ])
    );
}

#[test]
fn given_optional_keyword_entry_when_present_or_absent_then_binds_input_or_default() {
    let source = r#"
(defsyntax cfg
  ([{:a ?a :b (syntax/opt ?b 10)}] (+ (* ?a 100) ?b))
  ([?other] -1))
(defsyntax all_opt
  ([{:x (syntax/opt ?x 1) :y (syntax/opt ?y 2) :z (syntax/opt ?z 3)}]
   (+ (* ?x 100) (+ (* ?y 10) ?z)))
  ([?other] -1))
(fn []
  [(cfg {:a 2 :b 5})
   (cfg {:b 5 :a 2})
   (cfg {:a 2})
   (cfg {:b 5})
   (cfg {:a 2 :c 9})
   (cfg {:a 2 :b 5 :b 6})
   (all_opt {})
   (all_opt {:y 7})
   (all_opt {:z 9 :x 4})
   (all_opt {:z 9 :y 8 :x 7})
   (all_opt {:x 1 :extra 2})])
"#;
    let f = declared(&Dialect::new(), "opt_keys", source);
    let val = f.call(&[], &Limits::unbounded(10_000)).result.unwrap();
    assert_eq!(
        val,
        Value::list(vec![
            Value::Int(205),
            Value::Int(205),
            Value::Int(210),
            Value::Int(-1),
            Value::Int(-1),
            Value::Int(-1),
            Value::Int(123),
            Value::Int(173),
            Value::Int(429),
            Value::Int(789),
            Value::Int(-1),
        ])
    );
}

#[test]
fn given_optional_default_form_when_caller_shadows_symbols_then_default_resolves_at_def_origin() {
    let dialect = Dialect::new().prelude(
        r#"
(defsyntax prelude_opt
  ([{:x ?x :step (syntax/opt ?step (fn [n] (+ n 10)))}] (?step ?x)))
"#,
    );
    let f_prelude = declared(
        &dialect,
        "prelude_opt_hygiene",
        "(fn [v] (let [+ (fn [a b] 0) fn 99] (prelude_opt {:x v})))",
    );
    assert_eq!(
        f_prelude
            .call(&[Value::Int(5)], &Limits::unbounded(10_000))
            .result
            .unwrap(),
        Value::Int(15)
    );

    #[cfg(feature = "modules")]
    {
        let module_src = r#"
(defn mod_helper [n] (* n 10))
(defsyntax mod_opt
  ([{:v (syntax/opt ?v (mod_helper 4))}] ?v))
(defn run []
  (let [mod_helper (fn [n] 0)]
    (mod_opt {})))
"#;
        let module = crate::declare_module(&Dialect::new().with_module_prelude(), "m", module_src)
            .unwrap_or_else(|d| panic!("{}", d.render("m", module_src)));
        let val = module
            .get("run")
            .unwrap()
            .call(&[], &Limits::unbounded(10_000))
            .result
            .unwrap();
        assert_eq!(val, Value::Int(40));
    }
}

#[test]
fn given_malformed_syntax_opt_or_duplicate_var_when_defining_defsyntax_then_rejected_with_diagnostic(
) {
    let cases = [
        (
            "zero_args",
            "(defsyntax m ([{:a (syntax/opt)}] 0)) (fn [] 0)",
            "syntax/opt",
        ),
        (
            "one_arg",
            "(defsyntax m ([{:a (syntax/opt ?a)}] ?a)) (fn [] 0)",
            "syntax/opt",
        ),
        (
            "three_args",
            "(defsyntax m ([{:a (syntax/opt ?a 1 2)}] ?a)) (fn [] 0)",
            "syntax/opt",
        ),
        (
            "non_var_sym",
            "(defsyntax m ([{:a (syntax/opt a 1)}] 0)) (fn [] 0)",
            "pattern variable",
        ),
        (
            "non_var_int",
            "(defsyntax m ([{:a (syntax/opt 1 2)}] 0)) (fn [] 0)",
            "pattern variable",
        ),
        (
            "bare_question_mark",
            "(defsyntax m ([{:a (syntax/opt ? 1)}] 0)) (fn [] 0)",
            "pattern variable",
        ),
        (
            "dup_var_req_opt",
            "(defsyntax m ([{:a ?x :b (syntax/opt ?x 1)}] ?x)) (fn [] 0)",
            "duplicate pattern variable",
        ),
        (
            "dup_var_opt_opt",
            "(defsyntax m ([{:a (syntax/opt ?x 1) :b (syntax/opt ?x 2)}] ?x)) (fn [] 0)",
            "duplicate pattern variable",
        ),
    ];
    for (name, src, expected) in cases {
        let err = refused(&Dialect::new(), name, src);
        assert!(
            err.contains(expected),
            "case `{name}`: expected diagnostic containing `{expected}`, got:\n{err}"
        );
    }
}

#[test]
fn given_optional_keyword_entry_inside_ellipsis_repeat_when_expanded_then_collects_vars_and_defaults(
) {
    let source = r#"
(defsyntax sum_opts
  ([{:a ?a :b (syntax/opt ?b 10)} ...] [(+ ?a ?b) ...]))
(defsyntax count_opts
  ([{:a ?a :b (syntax/opt ?b 10)} ...] [0 0 (+ ?a ?b) ...]))
(fn []
  [(sum_opts {:a 1} {:b 20 :a 2} {:a 3})
   (count_opts)
   (count_opts {:a 5})])
"#;
    let f = declared(&Dialect::new(), "opt_repeat", source);
    let val = f.call(&[], &Limits::unbounded(10_000)).result.unwrap();
    assert_eq!(
        val,
        Value::list(vec![
            Value::list(vec![Value::Int(11), Value::Int(22), Value::Int(13)]),
            Value::list(vec![Value::Int(0), Value::Int(0)]),
            Value::list(vec![Value::Int(0), Value::Int(0), Value::Int(15)]),
        ])
    );
}

#[test]
fn given_keyword_map_with_rest_when_extra_keys_present_then_captures_unmatched_in_order() {
    let source = r#"
(defsyntax pair_order
  ([{?k1 ?v1 ?k2 ?v2}] (tuple (syntax/text ?k1) ?v1 (syntax/text ?k2) ?v2))
  ([{?k1 ?v1 ?k2 ?v2 ?k3 ?v3}] (tuple (syntax/text ?k1) ?v1 (syntax/text ?k2) ?v2 (syntax/text ?k3) ?v3))
  ([{}] "empty"))
(defsyntax split_a
  ([{:a ?a & ?rest}] (tuple ?a (pair_order ?rest))))
(defsyntax only_rest
  ([{& ?rest}] (pair_order ?rest)))
(fn []
  (tuple (split_a {:c 3 :a 1 :b 2})
         (split_a {:a 10 "x" 20 :z 30 4 40})
         (split_a {:a 7})
         (only_rest {:y 2 :x 1})
         (only_rest {})))
"#;
    let f = declared(&Dialect::new(), "rest_capture", source);
    let val = f.call(&[], &Limits::unbounded(10_000)).result.unwrap();
    assert_eq!(
        val,
        Value::tuple(vec![
            Value::tuple(vec![
                Value::Int(1),
                Value::tuple(vec![
                    Value::text(":c"),
                    Value::Int(3),
                    Value::text(":b"),
                    Value::Int(2),
                ]),
            ]),
            Value::tuple(vec![
                Value::Int(10),
                Value::tuple(vec![
                    Value::text("\"x\""),
                    Value::Int(20),
                    Value::text(":z"),
                    Value::Int(30),
                    Value::text("4"),
                    Value::Int(40),
                ]),
            ]),
            Value::tuple(vec![Value::Int(7), Value::text("empty")]),
            Value::tuple(vec![
                Value::text(":y"),
                Value::Int(2),
                Value::text(":x"),
                Value::Int(1),
            ]),
            Value::text("empty"),
        ])
    );
}

#[test]
fn given_keyword_map_with_opt_and_rest_when_matched_then_binds_opt_default_and_rest() {
    let source = r#"
(defsyntax map-len
  ([{}] 0)
  ([{?k1 ?v1}] 1)
  ([{?k1 ?v1 ?k2 ?v2}] 2))
(defsyntax cfg
  ([{:a ?a :b (syntax/opt ?b 100) & ?rest}] [?a ?b (map-len ?rest)]))
(fn []
  [(cfg {:a 1})
   (cfg {:b 2 :a 1})
   (cfg {:c 3 :a 1 :d 4})
   (cfg {:c 3 :b 20 :a 1})])
"#;
    let f = declared(&Dialect::new(), "opt_and_rest", source);
    let val = f.call(&[], &Limits::unbounded(10_000)).result.unwrap();
    assert_eq!(
        val,
        Value::list(vec![
            Value::list(vec![Value::Int(1), Value::Int(100), Value::Int(0)]),
            Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(0)]),
            Value::list(vec![Value::Int(1), Value::Int(100), Value::Int(2)]),
            Value::list(vec![Value::Int(1), Value::Int(20), Value::Int(1)]),
        ])
    );
}

#[test]
fn given_malformed_rest_entry_or_duplicate_var_when_defining_defsyntax_then_rejected_with_diagnostic(
) {
    let cases = [
        (
            "duplicate_rest",
            "(defsyntax m ([{:a ?a & ?r1 & ?r2}] ?a)) (fn [] 0)",
            "&",
        ),
        (
            "only_duplicate_rest",
            "(defsyntax m ([{& ?r1 & ?r2}] ?r1)) (fn [] 0)",
            "&",
        ),
        (
            "non_var_sym",
            "(defsyntax m ([{:a ?a & rest}] ?a)) (fn [] 0)",
            "pattern variable",
        ),
        (
            "non_var_int",
            "(defsyntax m ([{:a ?a & 42}] ?a)) (fn [] 0)",
            "pattern variable",
        ),
        (
            "bare_question_mark",
            "(defsyntax m ([{:a ?a & ?}] ?a)) (fn [] 0)",
            "pattern variable",
        ),
        (
            "dup_var_req_rest",
            "(defsyntax m ([{:a ?x & ?x}] ?x)) (fn [] 0)",
            "duplicate pattern variable",
        ),
        (
            "dup_var_opt_rest",
            "(defsyntax m ([{:a (syntax/opt ?x 1) & ?x}] ?x)) (fn [] 0)",
            "duplicate pattern variable",
        ),
    ];
    for (name, src, expected) in cases {
        let err = refused(&Dialect::new(), name, src);
        assert!(
            err.contains(expected),
            "case `{name}`: expected diagnostic containing `{expected}`, got:\n{err}"
        );
    }
}

#[test]
fn given_duplicate_keyword_in_input_map_when_matching_rest_map_pattern_then_match_fails() {
    let source = r#"
(defsyntax pick
  ([{:a ?a & ?rest}] ?a)
  ([?other] -1))
(defsyntax pick_all
  ([{& ?rest}] 1)
  ([?other] -1))
(fn []
  [(pick {:a 1 :b 2})
   (pick {:a 1 :a 2})
   (pick {:a 1 :b 2 :b 3})
   (pick_all {:x 1 :y 2})
   (pick_all {:x 1 :x 2})])
"#;
    let f = declared(&Dialect::new(), "dup_input_rest", source);
    let val = f.call(&[], &Limits::unbounded(10_000)).result.unwrap();
    assert_eq!(
        val,
        Value::list(vec![
            Value::Int(1),
            Value::Int(-1),
            Value::Int(-1),
            Value::Int(1),
            Value::Int(-1),
        ])
    );
}

#[test]
fn given_rest_map_pattern_inside_ellipsis_repeat_when_expanded_then_collects_rest_maps() {
    let source = r#"
(defsyntax map-len
  ([{}] 0)
  ([{?k1 ?v1}] 1)
  ([{?k1 ?v1 ?k2 ?v2}] 2))
(defsyntax rest_counts
  ([{:a ?a & ?rest} ...] [(+ ?a (map-len ?rest)) ...]))
(defsyntax rest_counts_with_zero
  ([{:a ?a & ?rest} ...] [0 0 (+ ?a (map-len ?rest)) ...]))
(fn []
  [(rest_counts {:a 1} {:b 2 :a 10 :c 3} {:a 100 :d 4})
   (rest_counts_with_zero)
   (rest_counts_with_zero {:a 5 :x 1})])
"#;
    let f = declared(&Dialect::new(), "rest_repeat", source);
    let val = f.call(&[], &Limits::unbounded(10_000)).result.unwrap();
    assert_eq!(
        val,
        Value::list(vec![
            Value::list(vec![Value::Int(1), Value::Int(12), Value::Int(101)]),
            Value::list(vec![Value::Int(0), Value::Int(0)]),
            Value::list(vec![Value::Int(0), Value::Int(0), Value::Int(6)]),
        ])
    );
}

#[test]
fn given_core_and_standard_preludes_when_using_when_with_pure_bodies_then_returns_unit_and_skips_falsy(
) {
    use crate::CallError;

    let limits = Limits::unbounded(10_000);
    for dialect in [
        Dialect::new().with_core_prelude(),
        Dialect::new().with_standard_prelude(),
    ] {
        let single = declared(&dialect, "when_single", "(fn [ok x] (when ok (+ x 1)))");
        assert_eq!(single.signature().to_string(), "(bool, int) -> unit");
        assert!(single.signature().effects.is_pure());
        assert_eq!(
            single
                .call(&[Value::Bool(true), Value::Int(5)], &limits)
                .result,
            Ok(Value::Unit)
        );
        assert_eq!(
            single
                .call(&[Value::Bool(false), Value::Int(5)], &limits)
                .result,
            Ok(Value::Unit)
        );

        let multi = declared(
            &dialect,
            "when_multi",
            "(fn [ok x] (when ok (+ x 1) (* x 2)))",
        );
        assert_eq!(multi.signature().to_string(), "(bool, int) -> unit");
        assert!(multi.signature().effects.is_pure());
        assert_eq!(
            multi
                .call(&[Value::Bool(true), Value::Int(3)], &limits)
                .result,
            Ok(Value::Unit)
        );

        let guarded_fail = declared(
            &dialect,
            "when_guard",
            r#"(fn [ok] (when ok (fail "boom")))"#,
        );
        assert_eq!(
            guarded_fail.signature().to_string(),
            "(bool) -> unit ! {fail text}"
        );
        assert_eq!(
            guarded_fail.call(&[Value::Bool(false)], &limits).result,
            Ok(Value::Unit)
        );
        assert_eq!(
            guarded_fail.call(&[Value::Bool(true)], &limits).result,
            Err(CallError::Failed(Value::text("boom")))
        );

        let bad_cond = refused(&dialect, "when_bad_cond", "(fn [x] (when (+ x 1) unit))");
        assert!(bad_cond.contains("bool"), "{bad_cond}");

        let no_body = refused(&dialect, "when_no_body", "(fn [ok] (when ok))");
        assert!(no_body.contains("when"), "{no_body}");
    }
}

#[test]
fn given_core_and_standard_preludes_when_using_for_with_pure_bodies_then_returns_unit_and_handles_empty_and_destructuring(
) {
    use crate::CallError;

    let limits = Limits::unbounded(10_000);
    for dialect in [
        Dialect::new().with_core_prelude(),
        Dialect::new().with_standard_prelude(),
    ] {
        let single = declared(&dialect, "for_single", "(fn [xs] (for [x xs] (+ x 1)))");
        assert_eq!(single.signature().to_string(), "((list int)) -> unit");
        assert!(single.signature().effects.is_pure());
        assert_eq!(
            single
                .call(&[Value::list(vec![Value::Int(1), Value::Int(2)])], &limits)
                .result,
            Ok(Value::Unit)
        );
        assert_eq!(
            single.call(&[Value::list(vec![])], &limits).result,
            Ok(Value::Unit)
        );

        let multi = declared(
            &dialect,
            "for_multi",
            "(fn [xs] (for [x xs] (+ x 1) (* x 2)))",
        );
        assert_eq!(multi.signature().to_string(), "((list int)) -> unit");
        assert!(multi.signature().effects.is_pure());
        assert_eq!(
            multi
                .call(&[Value::list(vec![Value::Int(4)])], &limits)
                .result,
            Ok(Value::Unit)
        );

        let empty_skips = declared(
            &dialect,
            "for_empty",
            r#"(fn [xs] (for [x xs] (when (> x 0) (fail "positive"))))"#,
        );
        assert_eq!(
            empty_skips.signature().to_string(),
            "((list int)) -> unit ! {fail text}"
        );
        assert_eq!(
            empty_skips.call(&[Value::list(vec![])], &limits).result,
            Ok(Value::Unit)
        );
        assert_eq!(
            empty_skips
                .call(&[Value::list(vec![Value::Int(-1), Value::Int(0)])], &limits)
                .result,
            Ok(Value::Unit)
        );
        assert_eq!(
            empty_skips
                .call(&[Value::list(vec![Value::Int(-1), Value::Int(2)])], &limits)
                .result,
            Err(CallError::Failed(Value::text("positive")))
        );

        let destructure = declared(
            &dialect,
            "for_destructure",
            "(fn [rows] (for [{:keys [id]} rows] (+ id 1)))",
        );
        assert_eq!(
            destructure
                .call(
                    &[Value::list(vec![Value::record(
                        std::collections::BTreeMap::from([(
                            std::sync::Arc::from("id"),
                            Value::Int(7),
                        )]),
                    )])],
                    &limits,
                )
                .result,
            Ok(Value::Unit)
        );

        let no_body = refused(&dialect, "for_no_body", "(fn [xs] (for [x xs]))");
        assert!(no_body.contains("for"), "{no_body}");
    }
}

#[test]
fn given_io_and_capability_commands_when_using_when_and_for_then_effects_propagate_and_execute_in_order(
) {
    use crate::{BoundaryType, ChainLimits, CommandSig, CommandType, Journal, StepResult};
    use std::collections::BTreeSet;

    let dialect = Dialect::new()
        .with_core_prelude()
        .io_capability("db/write")
        .io_capability("audit")
        .command(CommandSig::new(
            "emit",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(
            CommandSig::new(
                "db/put",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            )
            .with_io_capability("db/write"),
        )
        .command(
            CommandSig::new(
                "audit/log",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::unit(),
            )
            .with_io_capability("audit"),
        );

    let limits = ChainLimits::unbounded(10_000);

    let f_when = declared(
        &dialect,
        "when_io",
        "(fn [ok x] (when ok (emit x) (emit (+ x 1))))",
    );
    assert_eq!(f_when.signature().to_string(), "(bool, int) -> unit ! {io}");

    let step_false = f_when
        .step(
            &[Value::Bool(false), Value::Int(10)],
            &Journal::new(),
            &limits,
        )
        .result
        .unwrap();
    assert_eq!(step_false, StepResult::Done(Value::Unit));

    let mut j = Journal::new();
    let step1 = f_when
        .step(&[Value::Bool(true), Value::Int(10)], &j, &limits)
        .result
        .unwrap();
    match step1 {
        StepResult::Command { command: cmd, .. } => {
            assert_eq!(cmd.name, "emit");
            assert_eq!(cmd.args, vec![Value::Int(10)]);
            j.push(cmd.name, cmd.args, Value::Int(100));
        }
        other => panic!("expected first emit, got {other:?}"),
    }
    let step2 = f_when
        .step(&[Value::Bool(true), Value::Int(10)], &j, &limits)
        .result
        .unwrap();
    match step2 {
        StepResult::Command { command: cmd, .. } => {
            assert_eq!(cmd.name, "emit");
            assert_eq!(cmd.args, vec![Value::Int(11)]);
            j.push(cmd.name, cmd.args, Value::Int(101));
        }
        other => panic!("expected second emit, got {other:?}"),
    }
    let step3 = f_when
        .step(&[Value::Bool(true), Value::Int(10)], &j, &limits)
        .result
        .unwrap();
    assert_eq!(step3, StepResult::Done(Value::Unit));

    let f_for = declared(
        &dialect,
        "for_caps",
        r#"(fn [xs]
             (for [x xs]
               (when (= x 0) (fail "zero"))
               (audit/log x)
               (db/put x)))"#,
    );
    assert_eq!(f_for.signature().ret, BoundaryType::Unit);
    assert_eq!(
        f_for.signature().effects.io_caps,
        BTreeSet::from(["audit".to_string(), "db/write".to_string()])
    );
    assert!(!f_for.signature().effects.io_untagged);
    assert_eq!(f_for.signature().effects.fails, vec![BoundaryType::Text]);

    let empty_step = f_for
        .step(&[Value::list(vec![])], &Journal::new(), &limits)
        .result
        .unwrap();
    assert_eq!(empty_step, StepResult::Done(Value::Unit));

    let args = [Value::list(vec![Value::Int(10), Value::Int(20)])];
    let mut jf = Journal::new();
    let expected = [
        ("audit/log", Value::Int(10), Value::Unit),
        ("db/put", Value::Int(10), Value::Int(1)),
        ("audit/log", Value::Int(20), Value::Unit),
        ("db/put", Value::Int(20), Value::Int(2)),
    ];
    for (name, arg, reply) in expected {
        match f_for.step(&args, &jf, &limits).result.unwrap() {
            StepResult::Command { command: cmd, .. } => {
                assert_eq!(cmd.name, name);
                assert_eq!(cmd.args, vec![arg]);
                jf.push(cmd.name, cmd.args, reply);
            }
            other => panic!("expected command {name}, got {other:?}"),
        }
    }
    assert_eq!(
        f_for.step(&args, &jf, &limits).result.unwrap(),
        StepResult::Done(Value::Unit)
    );
}

#[test]
fn given_caller_shadowing_core_names_when_using_when_and_for_then_hygiene_preserves_semantics() {
    let dialect = Dialect::new().with_core_prelude();
    let limits = Limits::unbounded(10_000);
    let f = declared(
        &dialect,
        "when_for_hygiene",
        r#"(fn [ok xs]
             (let [fold (fn [a b c] 0)
                   do (fn [x] 0)]
               (when ok
                 (for [x xs]
                   (+ x 1)))))"#,
    );
    assert_eq!(f.signature().to_string(), "(bool, (list int)) -> unit");
    assert_eq!(
        f.call(
            &[
                Value::Bool(true),
                Value::list(vec![Value::Int(1), Value::Int(2)])
            ],
            &limits
        )
        .result,
        Ok(Value::Unit)
    );
}
