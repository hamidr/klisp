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
    #[allow(unused_mut)]
    let mut expected = vec![
        crate::PRED_PRELUDE.to_string(),
        crate::CORE_PRELUDE.to_string(),
    ];
    #[cfg(feature = "io")]
    expected.push(crate::IO_PRELUDE.to_string());
    #[cfg(feature = "modules")]
    expected.push(crate::MODULE_PRELUDE.to_string());
    assert_eq!(dialect.preludes(), expected.as_slice());

    #[cfg(not(feature = "io"))]
    {
        let err = declare_with(&dialect, "no_io", "(fn [x] (io/do [y (+ x 1)] y))").unwrap_err();
        assert!(err.message.contains("io/do"), "{err:?}");
    }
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

#[test]
fn standard_prelude_thread_first_expands_and_executes() {
    let dialect = Dialect::new().with_standard_prelude();
    let limits = Limits::unbounded(10_000);

    let zero = declared(&dialect, "t0", "(fn [^int x] (-> x))");
    assert_eq!(zero.expanded(), "(fn [^int x] x)");
    assert_eq!(
        zero.call(&[Value::Int(7)], &limits).result.unwrap(),
        Value::Int(7)
    );

    let steps = declared(
        &dialect,
        "t_steps",
        r#"
(fn [^int x]
  (let [inc (fn [n] (+ n 1))
        dbl (fn [n] (* n 2))]
    (-> x inc (- 3) (dbl) (+ 5))))
"#,
    );
    assert!(
        !steps.expanded().contains("->"),
        "got: {}",
        steps.expanded()
    );
    assert_eq!(
        steps.call(&[Value::Int(10)], &limits).result.unwrap(),
        Value::Int(21)
    );

    let map_pipe = declared(
        &dialect,
        "t_map",
        r#"
(fn [^text k]
  (-> {"a" 1}
      (assoc "b" 2)
      (assoc "c" 3)
      (get_or k 0)))
"#,
    );
    assert_eq!(
        map_pipe.call(&[Value::text("b")], &limits).result.unwrap(),
        Value::Int(2)
    );
}

#[test]
fn standard_prelude_thread_last_expands_and_executes() {
    let dialect = Dialect::new().with_standard_prelude();
    let limits = Limits::unbounded(10_000);

    let zero = declared(&dialect, "tl0", "(fn [^int x] (->> x))");
    assert_eq!(zero.expanded(), "(fn [^int x] x)");
    assert_eq!(
        zero.call(&[Value::Int(9)], &limits).result.unwrap(),
        Value::Int(9)
    );

    let steps = declared(
        &dialect,
        "tl_steps",
        r#"
(fn [^int x]
  (let [inc (fn [n] (+ n 1))
        neg (fn [n] (- 0 n))]
    (->> x inc (- 20) (neg))))
"#,
    );
    assert!(
        !steps.expanded().contains("->>"),
        "got: {}",
        steps.expanded()
    );
    assert_eq!(
        steps.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::Int(-14)
    );

    let list_pipe = declared(
        &dialect,
        "tl_list",
        r#"
(fn [^int offset]
  (->> '(1 2 3)
       (map (fn [n] (+ n offset)))
       (filter (fn [n] (> n 2)))
       (fold + 0)))
"#,
    );
    assert_eq!(
        list_pipe.call(&[Value::Int(1)], &limits).result.unwrap(),
        Value::Int(7)
    );
}

#[test]
fn standard_prelude_as_thread_expands_and_executes() {
    let dialect = Dialect::new().with_standard_prelude();
    let limits = Limits::unbounded(10_000);

    let zero = declared(&dialect, "as0", "(fn [^int x] (as-> x v))");
    assert_eq!(zero.expanded(), "(fn [^int x] x)");
    assert_eq!(
        zero.call(&[Value::Int(4)], &limits).result.unwrap(),
        Value::Int(4)
    );

    let one = declared(&dialect, "as1", "(fn [x] (as-> x v (+ v 1)))");
    assert_eq!(one.expanded(), "(fn [x] (let [v x] (+ v 1)))");
    assert_eq!(
        one.call(&[Value::Int(4)], &limits).result.unwrap(),
        Value::Int(5)
    );

    let multi = declared(
        &dialect,
        "as_multi",
        r#"
(fn [^int x]
  (as-> x v
    (+ v 2)
    (- 20 v)
    (* v v)
    v))
"#,
    );
    assert!(
        !multi.expanded().contains("as->"),
        "got: {}",
        multi.expanded()
    );
    assert_eq!(
        multi.call(&[Value::Int(3)], &limits).result.unwrap(),
        Value::Int(225)
    );
}

#[test]
fn standard_prelude_some_thread_first_short_circuits_and_is_hygienic() {
    let dialect = Dialect::new().with_standard_prelude();
    let limits = Limits::unbounded(10_000);

    let zero = declared(&dialect, "s0", "(fn [^int x] (some-> (some x)))");
    assert_eq!(zero.signature().to_string(), "(int) -> int?");
    assert_eq!(
        zero.call(&[Value::Int(3)], &limits).result.unwrap(),
        Value::some(Value::Int(3))
    );

    let nested = declared(
        &dialect,
        "s_nested",
        r#"
(fn [^text k1 ^text k2]
  (let [m {"a" {"b" 42}}]
    (some-> (get m k1)
            (get k2))))
"#,
    );
    assert_eq!(nested.signature().to_string(), "(text, text) -> int?");
    assert_eq!(
        nested
            .call(&[Value::text("a"), Value::text("b")], &limits)
            .result
            .unwrap(),
        Value::some(Value::Int(42))
    );
    assert_eq!(
        nested
            .call(&[Value::text("missing"), Value::text("b")], &limits)
            .result
            .unwrap(),
        Value::nil()
    );
    assert_eq!(
        nested
            .call(&[Value::text("a"), Value::text("missing")], &limits)
            .result
            .unwrap(),
        Value::nil()
    );

    let short_and_bare = declared(
        &dialect,
        "s_short",
        r#"
(fn [^bool flag ^int v]
  (let [sub_opt (fn [a b] (some (- a b)))
        safe_div (fn [n] (some (/ n v)))
        start (if flag (some 20) nil)]
    (some-> start
            (sub_opt v)
            safe_div)))
"#,
    );
    assert_eq!(
        short_and_bare.signature().to_string(),
        "(bool, int) -> int?"
    );
    assert_eq!(
        short_and_bare
            .call(&[Value::Bool(false), Value::Int(0)], &limits)
            .result
            .unwrap(),
        Value::nil()
    );
    assert_eq!(
        short_and_bare
            .call(&[Value::Bool(true), Value::Int(4)], &limits)
            .result
            .unwrap(),
        Value::some(Value::Int(4))
    );
}

#[test]
fn standard_prelude_some_thread_last_short_circuits_and_is_hygienic() {
    let dialect = Dialect::new().with_standard_prelude();
    let limits = Limits::unbounded(10_000);

    let zero = declared(&dialect, "sl0", "(fn [^int x] (some->> (some x)))");
    assert_eq!(zero.signature().to_string(), "(int) -> int?");
    assert_eq!(
        zero.call(&[Value::Int(8)], &limits).result.unwrap(),
        Value::some(Value::Int(8))
    );

    let pipe = declared(
        &dialect,
        "sl_pipe",
        r#"
(fn [^bool flag ^int v]
  (let [sub_opt (fn [a b] (some (- a b)))
        div_opt (fn [d] (some (/ 100 d)))
        start (if flag (some 5) nil)]
    (some->> start
             (sub_opt v)
             div_opt)))
"#,
    );
    assert_eq!(pipe.signature().to_string(), "(bool, int) -> int?");
    assert_eq!(
        pipe.call(&[Value::Bool(false), Value::Int(5)], &limits)
            .result
            .unwrap(),
        Value::nil()
    );
    assert_eq!(
        pipe.call(&[Value::Bool(true), Value::Int(25)], &limits)
            .result
            .unwrap(),
        Value::some(Value::Int(5))
    );
}

#[test]
fn standard_prelude_if_let_and_when_let_bind_short_circuit_and_are_hygienic() {
    let dialect = Dialect::new().with_standard_prelude();
    let limits = Limits::unbounded(10_000);

    let if_fn = declared(
        &dialect,
        "if_let_fn",
        r#"
(fn [^int x ^bool flag]
  (let [opt (if flag (some (+ x 10)) nil)]
    (if_let [x opt]
      (* x 2)
      (+ x 1))))
"#,
    );
    assert_eq!(
        if_fn
            .call(&[Value::Int(5), Value::Bool(true)], &limits)
            .result
            .unwrap(),
        Value::Int(30)
    );
    assert_eq!(
        if_fn
            .call(&[Value::Int(5), Value::Bool(false)], &limits)
            .result
            .unwrap(),
        Value::Int(6)
    );

    let if_short = declared(
        &dialect,
        "if_let_short",
        r#"
(fn [^bool flag]
  (let [opt (if flag (some [3 4]) nil)]
    (if_let [[a b] opt]
      (+ a b)
      0)))
"#,
    );
    assert_eq!(
        if_short.call(&[Value::Bool(true)], &limits).result.unwrap(),
        Value::Int(7)
    );
    assert_eq!(
        if_short
            .call(&[Value::Bool(false)], &limits)
            .result
            .unwrap(),
        Value::Int(0)
    );

    let when_fn = declared(
        &dialect,
        "when_let_fn",
        r#"
(fn [^int d ^bool flag]
  (let [opt (if flag (some 20) nil)]
    (when_let [n opt]
      (/ n d))))
"#,
    );
    assert_eq!(when_fn.signature().to_string(), "(int, bool) -> int?");
    assert_eq!(
        when_fn
            .call(&[Value::Int(0), Value::Bool(false)], &limits)
            .result
            .unwrap(),
        Value::nil()
    );
    assert_eq!(
        when_fn
            .call(&[Value::Int(4), Value::Bool(true)], &limits)
            .result
            .unwrap(),
        Value::some(Value::Int(5))
    );
}

#[cfg(feature = "modules")]
#[test]
fn standard_prelude_defn_supports_plain_scalar_hint_and_io_in_modules() {
    use crate::declare_module;

    let dialect = Dialect::new().with_standard_prelude();
    let limits = Limits::unbounded(10_000);

    let source = r#"
(defn zero [] 0)

(defn inc ^int [^int x] (+ x 1))

(defn adult ^bool [age] (>= age 18))

(defn compute [x]
  (-> x inc (+ 10)))

(defn lookup_plus [k]
  (if_let [n (some-> (get {"a" {"b" 5}} "a") (get k))]
    (inc n)
    (zero)))
"#;
    let m = declare_module(&dialect, "defn_mod", source)
        .unwrap_or_else(|d| panic!("{}", d.render("defn_mod", source)));

    assert_eq!(m.get("zero").unwrap().signature().to_string(), "() -> int");
    assert_eq!(
        m.get("inc").unwrap().signature().to_string(),
        "(int) -> int"
    );
    assert_eq!(
        m.get("adult").unwrap().signature().to_string(),
        "(int) -> bool"
    );
    assert_eq!(
        m.get("compute")
            .unwrap()
            .call(&[Value::Int(5)], &limits)
            .result
            .unwrap(),
        Value::Int(16)
    );
    assert_eq!(
        m.get("lookup_plus")
            .unwrap()
            .call(&[Value::text("b")], &limits)
            .result
            .unwrap(),
        Value::Int(6)
    );
    assert_eq!(
        m.get("lookup_plus")
            .unwrap()
            .call(&[Value::text("missing")], &limits)
            .result
            .unwrap(),
        Value::Int(0)
    );

    let bad_hint = "(defn bad ^bool [x] (+ x 1))";
    let err = declare_module(&dialect, "bad_hint", bad_hint)
        .unwrap_err()
        .render("bad_hint", bad_hint);
    assert!(
        err.contains("hinted ^bool") && err.contains("returns int"),
        "{err}"
    );

    #[cfg(feature = "io")]
    {
        use crate::{ChainLimits, Command, Journal, StepResult};

        let io_dialect = io_do_dialect().with_standard_prelude();
        let io_src = r#"
(defn load ^(io _) [k]
  (io/do [id (fetch_id k)]
    (io/done (+ id 1))))
"#;
        let io_mod = declare_module(&io_dialect, "io_defn_mod", io_src)
            .unwrap_or_else(|d| panic!("{}", d.render("io_defn_mod", io_src)));
        let load = io_mod.get("load").unwrap();
        assert_eq!(load.signature().to_string(), "(text) -> (io int)");
        assert!(
            !load.expanded().contains("defn"),
            "got: {}",
            load.expanded()
        );
        assert!(
            load.expanded().contains("^(io _)"),
            "got: {}",
            load.expanded()
        );

        let chain_limits = ChainLimits::unbounded(10_000);
        let mut journal = Journal::new();
        let step0 = load
            .step(&[Value::text("u1")], &journal, &chain_limits)
            .result
            .unwrap();
        assert_eq!(
            step0,
            StepResult::Command {
                index: 0,
                command: Command {
                    name: "fetch_id".to_string(),
                    args: vec![Value::text("u1")],
                },
            }
        );
        journal.push("fetch_id", vec![Value::text("u1")], Value::Int(41));
        assert_eq!(
            load.step(&[Value::text("u1")], &journal, &chain_limits)
                .result
                .unwrap(),
            StepResult::Done(Value::Int(42))
        );
    }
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
            "(fn [^text k] (some-> (get {\"a\" {\"b\" 9}} \"a\") (get k)))",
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
            "(fn [^bool ok] (if_let [n (if ok (some 7) nil)] (+ n 1) 0))",
            vec![vec![Value::Bool(true)], vec![Value::Bool(false)]],
        ),
        (
            "rt_when_let",
            "(fn [^bool ok] (when_let [n (if ok (some 7) nil)] (* n 2)))",
            vec![vec![Value::Bool(true)], vec![Value::Bool(false)]],
        ),
    ];

    for (name, src, arg_sets) in cases {
        let orig = declared(&with_std, name, src);
        let expanded = orig.expanded();
        for macro_name in [
            "->", "->>", "as->", "some->", "some->>", "if_let", "when_let", "defn",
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
    (if_let [n (when_let [y (some-> (some x) inc_opt)]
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
fn given_defsyntax_emitting_loop_when_caller_has_same_names_then_bindings_are_hygienic() {
    let limits = Limits::unbounded(10_000);

    let scalar_source = r#"
(defsyntax repeat_sum
  ([?n ?expr]
   (loop [acc 0 i ?n]
     (if (<= i 0) acc (recur (+ acc ?expr) (- i 1))))))

(fn [acc i]
  (repeat_sum i (+ acc i)))
"#;
    let f = declared(&Dialect::new(), "repeat_sum_fn", scalar_source);
    assert_eq!(
        f.call(&[Value::Int(10), Value::Int(4)], &limits)
            .result
            .unwrap(),
        Value::Int(56)
    );

    let seq_init_source = r#"
(defsyntax loop_seq
  ([?x ?body]
   (loop [a ?x b (+ a 1)]
     (if (<= b 0) (+ a ?body) (recur (- a 1) (- b 1))))))

(fn [a b]
  (loop_seq a (+ a b)))
"#;
    let g = declared(&Dialect::new(), "loop_seq_fn", seq_init_source);
    assert_eq!(
        g.call(&[Value::Int(2), Value::Int(10)], &limits)
            .result
            .unwrap(),
        Value::Int(11)
    );

    let tuple_source = r#"
(defsyntax loop_pair
  ([?pair ?body]
   (loop [[a b] ?pair]
     (if (<= b 0) (+ a ?body) (recur [(+ a 1) (- b 1)])))))

(fn [a b]
  (loop_pair [10 3] (+ a b)))
"#;
    let h = declared(&Dialect::new(), "loop_pair_fn", tuple_source);
    assert_eq!(
        h.call(&[Value::Int(100), Value::Int(200)], &limits)
            .result
            .unwrap(),
        Value::Int(313)
    );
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
fn given_loop_binding_shadowing_macro_when_expanded_then_local_shadows_macro() {
    let dialect = Dialect::new()
        .prelude("(defsyntax add ([?a ?b] (+ ?a ?b)) ([?a ?b ...] (+ ?a (add ?b ...))))");
    let limits = Limits::unbounded(1_000);

    let via_loop = "(fn [x] (loop [add (fn [a b] (* a b))] (add x 4)))";
    let f = declared(&dialect, "loop_shadow", via_loop);
    assert_eq!(
        f.call(&[Value::Int(3)], &limits).result.unwrap(),
        Value::Int(12)
    );

    let sequential = "(fn [x] (loop [y (add x 4) add (fn [a b] (* a b))] (+ y (add x 4))))";
    let g = declared(&dialect, "loop_shadow_seq", sequential);
    assert_eq!(
        g.call(&[Value::Int(3)], &limits).result.unwrap(),
        Value::Int(19)
    );
}

#[test]
fn given_defsyntax_emitting_multiple_partials_with_different_arities_when_compiled_then_no_pos_collision_and_round_trips(
) {
    let limits = Limits::unbounded(10_000);
    let source = r#"
(defsyntax dual_partial
  ([?f2 ?f3 ?a ?b ?c]
   (+ ((partial ?f2 ?a) ?b)
      ((partial ?f3 ?a) ?b ?c))))

(fn [x y z]
  (let [pack3 (fn [a b c] (+ (* a 100) (+ (* b 10) c)))]
    (dual_partial - pack3 x y z)))
"#;

    let f = declared(&Dialect::new(), "dual_partial_fn", source);
    let args = [Value::Int(7), Value::Int(3), Value::Int(2)];
    let expected = Value::Int((7 - 3) + (7 * 100 + 3 * 10 + 2));
    assert_eq!(f.call(&args, &limits).result.unwrap(), expected);

    let expanded = f.expanded();
    assert!(!expanded.contains("defsyntax"), "got: {expanded}");
    assert!(!expanded.contains("dual_partial"), "got: {expanded}");
    assert!(expanded.contains("(partial - x)"), "got: {expanded}");
    assert!(expanded.contains("(partial pack3 x)"), "got: {expanded}");

    let via_empty_dialect = declared(&Dialect::new(), "dual_partial_fn", expanded);
    assert_eq!(via_empty_dialect.signature(), f.signature());
    assert_eq!(via_empty_dialect.expanded(), expanded);
    assert_eq!(
        via_empty_dialect.call(&args, &limits).result.unwrap(),
        expected
    );

    let via_declare = declare("dual_partial_fn", expanded).unwrap();
    assert_eq!(via_declare.signature(), f.signature());
    assert_eq!(via_declare.call(&args, &limits).result.unwrap(), expected);

    let artifact_text = f.to_artifact_text();
    let restored = crate::CompiledFn::from_artifact_text(&artifact_text).unwrap();
    assert_eq!(restored.signature(), f.signature());
    assert_eq!(restored.expanded(), expanded);
    assert_eq!(restored.call(&args, &limits).result.unwrap(), expected);
}

#[test]
fn defsyntax_hygiene_preserves_record_field_keys_and_avoids_capture() {
    let src = r#"
(defsyntax add_age_let
  ([?rec ?x]
   (let [{:keys [age]} ?rec]
     (+ age ?x))))

(defsyntax add_age_fn
  ([?rec ?x]
   ((fn [{:keys [age]}] (+ age ?x)) ?rec)))

(defsyntax add_age_match
  ([?rec ?x]
   (match ?rec
     {:user {:keys [age]} :bonus b} (+ (+ age b) ?x))))

(defsyntax with_rec_pat
  ([?pat ?rec ?body]
   (let [?pat ?rec] ?body)))

(defsyntax with_keys_ellipsis
  ([?rec [?ks ...] ?body]
   (let [{:keys [?ks ...]} ?rec] ?body)))

(fn [^int age ^int b]
  (+ (+ (add_age_let {:age 10} age)
        (add_age_fn {:age 20} age))
     (+ (+ (add_age_match {:user {:age 30} :bonus 4} (+ age b))
           (with_rec_pat {:keys [age]} {:age 5} age))
        (with_keys_ellipsis {:x 6 :y 7} [x y] (+ x y)))))
"#;
    let f = declared(&Dialect::new(), "rec_hygiene", src);
    let limits = Limits::unbounded(10_000);
    assert_eq!(
        f.call(&[Value::Int(3), Value::Int(2)], &limits)
            .result
            .unwrap(),
        Value::Int(93)
    );
}

#[test]
fn record_destructured_bindings_shadow_macros_in_let_fn_loop_and_match() {
    let src = r#"
(defsyntax bump
  ([?x] (+ ?x 1000)))

(fn [^int n]
  (let [r {:bump (fn [x] (+ x 1)) :inner {:bump (fn [x] (+ x 2))}}
        via_let (let [{:keys [bump]} r] (bump n))
        via_fn ((fn [{:keys [bump]}] (bump n)) r)
        via_loop (loop [{:keys [bump]} r i 0 acc 0]
                   (if (= i 1)
                     acc
                     (recur r (+ i 1) (bump n))))
        via_match (match r
                    {:inner {:bump bump}} (bump n))]
    (+ (+ via_let via_fn) (+ via_loop via_match))))
"#;
    let f = declared(&Dialect::new(), "rec_shadow_macro", src);
    let limits = Limits::unbounded(10_000);
    assert_eq!(
        f.call(&[Value::Int(10)], &limits).result.unwrap(),
        Value::Int(45)
    );
}

#[cfg(feature = "io")]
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
   (let [{:keys [age] :bonus bonus_val} (! ?cmd)]
     (+ (+ age bonus_val) ?extra))))

(fn ^(io _) [^int id ^int age]
  (with_user_age (fetch_user id) age))
"#;
    let f = declared(&dialect, "macro_rec_io", src);
    assert_eq!(f.signature().to_string(), "(int, int) -> (io int)");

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
        "(fn [x] (if_let [v (some-> (if (> x 0) (some x) nil) ((fn [n] (some (+ n 1)))))] (-> v (* 2)) 0))",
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
    let no_io = declare_with(&dialect, "d", "(fn [x] (io/do [y (+ x 1)] y))").unwrap_err();
    assert!(no_io.message.contains("io/do"), "{no_io:?}");
    let no_defn = declare_with(&dialect, "m", "(defn f [x] (+ x 1))").unwrap_err();
    assert!(no_defn.message.contains("defn"), "{no_defn:?}");
}

#[cfg(feature = "io")]
#[test]
fn io_prelude_works_standalone() {
    let dialect = io_do_dialect().with_io_prelude();
    assert_eq!(dialect.preludes(), &[crate::IO_PRELUDE.to_string()]);
    let f = declared(
        &dialect,
        "load",
        "(action [k] (io/do [id (fetch_id k)] (io/done (+ id 1))))",
    );
    assert_eq!(f.signature().to_string(), "(text) -> (io int)");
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

#[cfg(all(feature = "io", feature = "modules"))]
#[test]
fn standard_prelude_matches_all_slices() {
    let combined = format!(
        "{}\n\n{}\n\n{}\n\n{}",
        crate::PRED_PRELUDE.trim_end(),
        crate::IO_PRELUDE.trim_end(),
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
    let source = "(defsyntax inc1 ([?x] (+ ?x 1)))\n(fn [] [(syntax/text (inc1 1)) (inc1 1)])";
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
