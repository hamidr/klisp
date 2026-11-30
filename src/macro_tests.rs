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
fn pattern_macros_add_with_ellipsis() {
    let source = r#"
(defsyntax add
  ([?a ?b] (+ ?a ?b))
  ([?a ?b ...] (+ ?a (add ?b ...))))

(fn [x y z] (add x y z 10))
"#;
    let f = declare("sum4", source).unwrap_or_else(|d| panic!("{}", d.render("sum4", source)));
    assert_eq!(f.signature().to_string(), "(int, int, int) -> int");
    let limits = Limits::unbounded(1_000);
    assert_eq!(
        f.call(&[Value::Int(1), Value::Int(2), Value::Int(3)], &limits)
            .result
            .unwrap(),
        Value::Int(16)
    );
}

#[test]
fn pattern_macros_with_tmp_hygiene() {
    let source = r#"
(defsyntax with_tmp
  ([?val ?body]
   (let [tmp ?val] ?body)))

(fn [tmp]
  (with_tmp 10 (+ tmp 1)))
"#;
    let f = declared(&Dialect::new(), "f", source);
    let limits = Limits::unbounded(1_000);
    assert_eq!(
        f.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::Int(6)
    );

    let uses_own_tmp = r#"
(defsyntax add_tmp
  ([?x ?y]
   (let [tmp ?x] (+ tmp ?y))))

(fn [tmp]
  (add_tmp 10 tmp))
"#;
    let g = declared(&Dialect::new(), "g", uses_own_tmp);
    assert_eq!(
        g.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::Int(15)
    );
}

#[test]
fn pattern_macros_hygiene_for_fn_and_match_binders() {
    let fn_source = r#"
(defsyntax apply_twice
  ([?f ?x]
   ((fn [y] (?f (?f y))) ?x)))

(fn [y]
  (apply_twice (fn [z] (+ z y)) 1))
"#;
    let f = declared(&Dialect::new(), "f", fn_source);
    let limits = Limits::unbounded(1_000);
    assert_eq!(
        f.call(&[Value::Int(10)], &limits).result.unwrap(),
        Value::Int(21)
    );

    let match_source = r#"
(defsyntax unwrap_or
  ([?opt ?default]
   (match ?opt
     nil ?default
     (some v) v)))

(fn [v]
  (unwrap_or nil (+ v 1)))
"#;
    let g = declared(&Dialect::new(), "g", match_source);
    assert_eq!(
        g.call(&[Value::Int(41)], &limits).result.unwrap(),
        Value::Int(42)
    );

    let tuple_hygiene_source = r#"
(defsyntax swap_sum
  ([?pair ?body]
   (let [[a b] ?pair]
     (match [b a]
       [x y] (+ (+ x y) ?body)))))

(fn [a b x y]
  (swap_sum [10 20] (+ (+ a b) (+ x y))))
"#;
    let h = declared(&Dialect::new(), "h", tuple_hygiene_source);
    assert_eq!(
        h.call(
            &[Value::Int(1), Value::Int(2), Value::Int(3), Value::Int(4)],
            &limits
        )
        .result
        .unwrap(),
        Value::Int(40)
    );
}

#[test]
fn pattern_macros_pred_in_prelude_matches_role_signature() {
    let dialect =
        Dialect::new().prelude("(defsyntax pred ([?params ?body] (fn ^bool ?params ?body)))");
    let f = declared(&dialect, "adult", "(pred [age] (>= age 18))");
    assert_eq!(f.signature().to_string(), "(int) -> bool");
    let limits = Limits::unbounded(1_000);
    assert_eq!(
        f.call(&[Value::Int(30)], &limits).result.unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        f.call(&[Value::Int(3)], &limits).result.unwrap(),
        Value::Bool(false)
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

#[cfg(feature = "io")]
#[test]
fn pattern_macros_action_in_prelude_pins_io_signature() {
    use crate::{BoundaryType, CommandSig, CommandType};
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "fetch",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .prelude("(defsyntax action ([?params ?body] (fn ^(io _) ?params ?body)))");
    let f = declared(&dialect, "load", "(action [k] (fetch k))");
    assert_eq!(f.signature().to_string(), "(text) -> (io int)");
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
fn macro_shadowed_by_local() {
    let dialect = Dialect::new()
        .prelude("(defsyntax add ([?a ?b] (+ ?a ?b)) ([?a ?b ...] (+ ?a (add ?b ...))))");
    let limits = Limits::unbounded(1_000);

    let via_fn_param = "(fn [x] ((fn [add] (add x 4)) (fn [a b] (* a b))))";
    let f = declared(&dialect, "f", via_fn_param);
    assert_eq!(
        f.call(&[Value::Int(3)], &limits).result.unwrap(),
        Value::Int(12)
    );

    let via_let = "(fn [x] (let [add (fn [a b] (* a b))] (add x 4)))";
    let g = declared(&dialect, "g", via_let);
    assert_eq!(
        g.call(&[Value::Int(3)], &limits).result.unwrap(),
        Value::Int(12)
    );

    let via_match = "(fn [x] (match (some (fn [a b] (* a b))) nil 0 (some add) (add x 4)))";
    let h = declared(&dialect, "h", via_match);
    assert_eq!(
        h.call(&[Value::Int(3)], &limits).result.unwrap(),
        Value::Int(12)
    );

    let top_param = "(fn [add] (add 1 2))";
    let err = refused(&dialect, "p", top_param);
    assert!(
        err.contains("not a boundary type"),
        "expected `add` to be treated as a function parameter rather than expanded, got:\n{err}"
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
fn pattern_macros_first_match_wins_and_zero_ellipsis() {
    let source = r#"
(defsyntax choose
  ([?a] (+ ?a 100))
  ([?a ?b ...] (+ ?a 1)))

(fn [x] (choose x))
"#;
    let f = declared(&Dialect::new(), "f", source);
    let limits = Limits::unbounded(1_000);
    assert_eq!(
        f.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::Int(105)
    );

    let zero_rep = r#"
(defsyntax make_list
  ([?xs ...] '(?xs ...)))

(fn [] (fold + 0 (make_list)))
"#;
    let g = declared(&Dialect::new(), "g", zero_rep);
    assert_eq!(g.call(&[], &limits).result.unwrap(), Value::Int(0));

    let multi_rep = r#"
(defsyntax make_list
  ([?xs ...] '(?xs ...)))

(fn [] (fold + 0 (make_list 1 2 3)))
"#;
    let h = declared(&Dialect::new(), "h", multi_rep);
    assert_eq!(h.call(&[], &limits).result.unwrap(), Value::Int(6));
}

#[test]
fn pattern_macros_unmatched_and_invalid_defsyntax_errors() {
    let unmatched = "(defsyntax only2 ([?a ?b] (+ ?a ?b)))\n(fn [x] (only2 x))";
    let err = refused(&Dialect::new(), "f", unmatched);
    assert!(err.contains("only2"), "{err}");

    let no_rules = "(defsyntax empty)\n(fn [x] x)";
    let err = refused(&Dialect::new(), "f", no_rules);
    assert!(err.contains("empty"), "{err}");

    let dup_var = "(defsyntax bad ([?a ?a] ?a))\n(fn [x] x)";
    let err = refused(&Dialect::new(), "f", dup_var);
    assert!(err.contains("?a"), "{err}");

    let only_def = "(defsyntax id ([?x] ?x))";
    let err = refused(&Dialect::new(), "f", only_def);
    assert!(err.contains("no function form"), "{err}");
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
         (>= ?s 0.0)  (get_or {1 "one" 2 "two"} 1 "other")
         :else        (if (contains #{"x" "y"} "x")
                        (str (map (fn [c] (if (= c \space) \- c)) (chars "a b")))
                        "z"))))

(fn ^text [^float s ^int n ^bool flag ^text label]
  (let [unused '(1 2 3)
        empty '()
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

#[cfg(feature = "io")]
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
        .prelude("(defsyntax action ([?params ?body] (fn ^(io _) ?params ?body)))");
    let f = declared(&with_prelude, "load", "(action [k] (fetch k))");
    let expanded = f.expanded();
    assert!(!expanded.contains("defsyntax"), "got: {expanded}");
    assert!(!expanded.contains("action"), "got: {expanded}");
    assert!(expanded.contains("^(io _)"), "got: {expanded}");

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
  ([?xs ...] '(?xs ...)))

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
    assert_eq!(dialect.preludes(), &[crate::STANDARD_PRELUDE.to_string()]);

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

#[cfg(feature = "io")]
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

#[cfg(feature = "io")]
#[test]
fn io_do_lowering_matches_nested_io_then_signature_and_steps() {
    use crate::{ChainLimits, Command, Journal, StepResult};

    let base = io_do_dialect();
    let with_std = base.clone().with_standard_prelude();

    let via_do = declared(
        &with_std,
        "pipeline_do",
        r#"
(action [k]
  (io/do [id (fetch_id k)
          score (fetch_score id)
          ok (record id score)]
    (io/done ok)))
"#,
    );
    let via_then = declared(
        &base,
        "pipeline_then",
        r#"
(fn ^(io _) [k]
  (io/then (fetch_id k)
           (fn [id]
             (io/then (fetch_score id)
                      (fn [score]
                        (io/then (record id score)
                                 (fn [ok]
                                   (io/done ok))))))))
"#,
    );

    assert_eq!(via_do.signature(), via_then.signature());
    assert_eq!(via_do.signature().to_string(), "(text) -> (io bool)");

    let expanded = via_do.expanded();
    assert!(!expanded.contains("(io/do "), "got: {expanded}");
    assert!(!expanded.contains("action"), "got: {expanded}");
    assert_eq!(expanded, via_then.expanded());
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
        let r_then = via_then.step(&args, &journal, &limits).result.unwrap();
        let r_exp = via_expanded.step(&args, &journal, &limits).result.unwrap();
        assert_eq!(r_do, r_then);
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
    let done_then = via_then.step(&args, &journal, &limits).result.unwrap();
    let done_exp = via_expanded.step(&args, &journal, &limits).result.unwrap();
    assert_eq!(done_do, StepResult::Done(Value::Bool(true)));
    assert_eq!(done_do, done_then);
    assert_eq!(done_do, done_exp);

    let single_do = declared(
        &with_std,
        "single_do",
        "(action [k] (io/do [id (fetch_id k)] (io/done (+ id 1))))",
    );
    let single_then = declared(
        &base,
        "single_then",
        "(fn ^(io _) [k] (io/then (fetch_id k) (fn [id] (io/done (+ id 1)))))",
    );
    assert_eq!(single_do.signature(), single_then.signature());
    let mut single_journal = Journal::new();
    let s0_do = single_do
        .step(&args, &single_journal, &limits)
        .result
        .unwrap();
    let s0_then = single_then
        .step(&args, &single_journal, &limits)
        .result
        .unwrap();
    assert_eq!(s0_do, s0_then);
    single_journal.push("fetch_id", vec![Value::text("user-7")], Value::Int(41));
    assert_eq!(
        single_do
            .step(&args, &single_journal, &limits)
            .result
            .unwrap(),
        StepResult::Done(Value::Int(42))
    );

    let empty_do = declared(
        &with_std,
        "empty_do",
        "(action [n] (io/do [] (io/done (+ n 1))))",
    );
    let empty_direct = declared(&base, "empty_direct", "(fn ^(io _) [n] (io/done (+ n 1)))");
    assert_eq!(empty_do.signature(), empty_direct.signature());
    assert_eq!(
        empty_do
            .step(&[Value::Int(9)], &Journal::new(), &limits)
            .result
            .unwrap(),
        StepResult::Done(Value::Int(10))
    );
}

#[cfg(feature = "io")]
#[test]
fn io_do_lowering_error_in_binding_reports_binding_line() {
    let with_std = io_do_dialect().with_standard_prelude();

    let bad_arg_src = "(action [k]\n  (io/do [a (fetch_id k)\n          b (fetch_score \"wrong\")\n          c (record a 1)]\n    (io/done c)))";
    let err = refused(&with_std, "bad_arg", bad_arg_src);
    assert!(
        err.contains("line 3"),
        "expected binding error on line 3, got:\n{err}"
    );

    let non_io_src =
        "(action [k]\n  (io/do [a (fetch_id k)\n          b (+ a 1)]\n    (io/done b)))";
    let err_non_io = refused(&with_std, "non_io", non_io_src);
    assert!(
        err_non_io.contains("line 3"),
        "expected non-IO binding error on line 3, got:\n{err_non_io}"
    );

    let odd_src = "(action [k]\n  (io/do [a (fetch_id k) dangling]\n    (io/done a)))";
    let err_odd = refused(&with_std, "odd", odd_src);
    assert!(
        err_odd.contains("io/do"),
        "expected io/do error for odd binding list, got:\n{err_odd}"
    );
}
