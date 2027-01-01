use crate::eval::run;
use crate::value::Value;
use crate::{compile_core, Core};

fn compiled(name: &str, source: &str) -> Core {
    match compile_core(name, source) {
        Ok(c) => c,
        Err(d) => panic!("{}", d.render(name, source)),
    }
}

fn refused(name: &str, source: &str) -> String {
    match compile_core(name, source) {
        Ok(_) => panic!("expected `{source}` to be refused"),
        Err(d) => d.render(name, source),
    }
}

fn call(c: &Core, args: Vec<Value>) -> Value {
    match run(&c.program, args, 1_000_000).0 {
        Ok(v) => v,
        Err(_) => panic!("evaluation stopped"),
    }
}

#[test]
fn given_a_cond_declaration_when_called_then_the_first_true_clause_wins() {
    let c = compiled(
        "tier",
        r#"(fn [score]
             (cond (>= score 90) "gold"
                   (>= score 50) "silver"
                   :else         "bronze"))"#,
    );
    assert_eq!(call(&c, vec![Value::Int(95)]), Value::text("gold"));
    assert_eq!(call(&c, vec![Value::Int(50)]), Value::text("silver"));
    assert_eq!(call(&c, vec![Value::Int(3)]), Value::text("bronze"));
}

#[test]
fn given_type_hints_when_lowered_then_each_attaches_to_the_next_form() {
    let c = compiled("add", "(fn ^int [^int a ^int b] (+ a b))");
    let lam = c.ir.lambda(c.root);
    assert_eq!(
        lam.ret_hint.map(|h| c.ir.hint(h)),
        Some(crate::ir::HintNode::Int)
    );
    let hints: Vec<_> =
        c.ir.param_slice(lam.params_start, lam.params_len)
            .iter()
            .map(|p| p.hint.map(|h| c.ir.hint(h)))
            .collect();
    assert_eq!(
        hints,
        vec![
            Some(crate::ir::HintNode::Int),
            Some(crate::ir::HintNode::Int)
        ]
    );
}

#[test]
fn given_a_list_literal_when_called_then_it_is_a_list_value() {
    let c = compiled("total", "(fn [] (fold + 0 [1 2 3]))");
    assert_eq!(call(&c, vec![]), Value::Int(6));
}

#[test]
fn given_let_with_two_bindings_when_called_then_later_bindings_see_earlier_ones() {
    let c = compiled("f", "(fn [x] (let [a (* x 2) b (+ a 1)] (* b b)))");
    assert_eq!(call(&c, vec![Value::Int(2)]), Value::Int(25));
}

#[test]
fn given_a_match_with_list_patterns_when_called_then_it_recurses_by_its_own_name() {
    let c = compiled("len", "(fn [xs] (match xs [] 0 [_ & t] (+ 1 (len t))))");
    let xs = Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]);
    assert_eq!(call(&c, vec![xs]), Value::Int(3));
}

#[test]
fn given_or_when_the_first_operand_is_true_then_the_second_is_not_evaluated() {
    let c = compiled("f", "(fn [x] (or (= x 0) (> (/ 10 x) 1)))");
    assert_eq!(call(&c, vec![Value::Int(0)]), Value::Bool(true));
    assert_eq!(call(&c, vec![Value::Int(20)]), Value::Bool(false));
}

#[test]
fn given_and_when_the_first_operand_is_false_then_the_second_is_not_evaluated() {
    let c = compiled("f", "(fn [x] (and (!= x 0) (> (/ 10 x) 1)))");
    assert_eq!(call(&c, vec![Value::Int(0)]), Value::Bool(false));
    assert_eq!(call(&c, vec![Value::Int(2)]), Value::Bool(true));
}

#[test]
fn given_a_type_error_when_rendered_then_it_names_line_column_and_carets_the_form() {
    let source = "(fn [x]\n  (if x 1 \"a\"))";
    let text = refused("f", source);
    assert_eq!(
        text,
        "fn f, line 2, col 11: expected int, found text\n    (if x 1 \"a\"))\n            ^"
    );
}

#[test]
fn given_an_unknown_symbol_when_rendered_then_the_caret_sits_under_it() {
    let source = "(fn [x]\n  (+ x frob))";
    let text = refused("f", source);
    assert_eq!(
        text,
        "fn f, line 2, col 8: unknown symbol `frob`\n    (+ x frob))\n         ^"
    );
}

#[test]
fn given_a_missing_close_paren_when_compiled_then_the_error_says_a_form_is_not_closed() {
    let text = refused("f", "(fn [x] (+ x 1)");
    assert!(text.contains("not closed"), "{text}");
}

#[test]
fn given_an_extra_close_paren_when_compiled_then_the_error_names_it() {
    let text = refused("f", "(fn [x] (+ x 1)))");
    assert!(text.contains("unmatched `)`"), "{text}");
}

#[test]
fn given_a_second_form_when_compiled_then_it_is_refused() {
    let text = refused("f", "(fn [x] x) (fn [y] y)");
    assert!(text.contains("one form"), "{text}");
}

#[test]
fn given_a_vector_in_expression_position_when_compiled_then_it_lowers_as_a_list() {
    let c = compiled("f", "(fn [x] [1 2 3])");
    assert_eq!(c.inferred.arena.render_type(c.inferred.ret), "(list int)");
}

#[test]
fn given_if_without_else_when_compiled_then_it_is_refused() {
    let text = refused("f", "(fn [x] (if x 1))");
    assert!(
        text.contains("if takes a test, a then branch and an else branch"),
        "{text}"
    );
}

#[test]
fn given_cond_without_else_when_compiled_then_it_is_refused() {
    let text = refused("f", "(fn [x] (cond (= x 1) 1))");
    assert!(text.contains("cond needs a final `:else` clause"), "{text}");
}

#[test]
fn given_an_unknown_hint_when_compiled_then_the_known_ones_are_listed() {
    let text = refused("f", "(fn [^Bogus x] x)");
    assert!(text.contains("unknown type `Bogus`"), "{text}");
}

#[test]
fn given_a_call_with_the_wrong_arity_when_compiled_then_it_is_refused_with_position() {
    let text = refused("f", "(fn [x] (+ x))");
    assert!(
        text.contains("line 1, col 9: expected 2 arguments, found 1"),
        "{text}"
    );
}

#[test]
fn given_an_unknown_declaration_head_when_compiled_then_it_is_refused_naming_it() {
    for head in ["proc", "pred", "check"] {
        let text = refused("v", &format!("({head} [x] true)"));
        assert!(
            text.contains(&format!("unknown declaration head `{head}`; use `fn`")),
            "{text}"
        );
    }
}

#[test]
fn given_a_form_without_a_declaration_head_when_compiled_then_it_is_refused() {
    for src in ["42", "(42 [x] x)", "[x]"] {
        let text = refused("answer", src);
        assert!(text.contains("expected a function declaration"), "{text}");
    }
}

#[test]
fn given_a_clojure_defn_at_the_top_when_compiled_then_the_error_names_the_fn_form() {
    let text = refused("f", "(defn f [x] x)");
    assert!(
        text.contains("declare a function with `(fn [params] body)`"),
        "{text}"
    );
}

#[test]
fn host_parser_composition() {
    use crate::{inspect_form, scan_balanced_form, FormInfo, Pos, SourceLimits};

    let limits = SourceLimits::default();

    // 1. Balanced form prefix scanning with trailing host delimiter `.` and next statement
    let host_slice = r#"(fn [score]
  ; ignore unmatched ( in comment and .) in string
  (cond (>= score 90) "gold.)\"("
        (>= score 50) (str '(\( \. \) \space))
        :else         "bronze")).
+#fn next (fn [x] x)."#;
    let end = scan_balanced_form(host_slice, limits).expect("balanced prefix");
    assert_eq!(
        &host_slice[..end],
        r#"(fn [score]
  ; ignore unmatched ( in comment and .) in string
  (cond (>= score 90) "gold.)\"("
        (>= score 50) (str '(\( \. \) \space))
        :else         "bronze"))"#
    );
    assert_eq!(&host_slice[end..end + 1], ".");

    // Vectors, maps, sets, quotes, and metadata prefixes
    let vec_slice = "[1 #{:a :b} {:k \"v)\"}] trailing";
    let vec_end = scan_balanced_form(vec_slice, limits).expect("balanced vector");
    assert_eq!(&vec_slice[..vec_end], "[1 #{:a :b} {:k \"v)\"}]");

    let quoted_slice = "'(1 2 3) rest";
    let quoted_end = scan_balanced_form(quoted_slice, limits).expect("balanced quote");
    assert_eq!(&quoted_slice[..quoted_end], "'(1 2 3)");

    let meta_slice = "^(list int) (fn [x] x).";
    let meta_end = scan_balanced_form(meta_slice, limits).expect("balanced meta form");
    assert_eq!(&meta_slice[..meta_end], "^(list int) (fn [x] x)");

    // Unclosed opener reports exact 1-based line and column of the opener
    let unclosed = "(fn [x]\n  (+ x 1)";
    let err = scan_balanced_form(unclosed, limits).unwrap_err();
    assert_eq!(err.pos, Some(Pos { line: 1, col: 1 }));
    assert!(err.message.contains("unclosed `(`"), "{}", err.message);

    // Mismatched closer reports exact 1-based line and column of the closer
    let mismatched = "(fn [x)\n  x)";
    let err = scan_balanced_form(mismatched, limits).unwrap_err();
    assert_eq!(err.pos, Some(Pos { line: 1, col: 7 }));
    assert!(err.message.contains("unmatched `)`"), "{}", err.message);

    // Unmatched closer at top level
    let extra_close = ") (fn [x] x)";
    let err = scan_balanced_form(extra_close, limits).unwrap_err();
    assert_eq!(err.pos, Some(Pos { line: 1, col: 1 }));
    assert!(err.message.contains("unmatched `)`"), "{}", err.message);

    // Unterminated string reports opening quote position
    let unterm_str = "(fn [x]\n  \"hello)";
    let err = scan_balanced_form(unterm_str, limits).unwrap_err();
    assert_eq!(err.pos, Some(Pos { line: 2, col: 3 }));
    assert!(
        err.message.contains("unterminated string"),
        "{}",
        err.message
    );

    // Empty input / comment-only input
    let empty_err = scan_balanced_form("   ; only comment\n  ", limits).unwrap_err();
    assert!(empty_err.message.contains("empty"), "{}", empty_err.message);

    // Nesting and byte limits
    let deep_err = scan_balanced_form(
        "((((1))))",
        SourceLimits {
            max_bytes: 1024,
            max_nesting: 3,
            ..SourceLimits::default()
        },
    )
    .unwrap_err();
    assert!(
        deep_err.message.contains("more than 3 levels deep"),
        "{}",
        deep_err.message
    );

    let large_err = scan_balanced_form(
        "(fn [x] (+ x 123456))",
        SourceLimits {
            max_bytes: 10,
            max_nesting: 10,
            ..SourceLimits::default()
        },
    )
    .unwrap_err();
    assert!(
        large_err.message.contains("larger than 10 bytes"),
        "{}",
        large_err.message
    );

    // 2. Pre-expansion form inspection
    let fn_info = inspect_form("  (fn [x] (+ x 1))", limits).expect("inspect fn");
    assert_eq!(
        fn_info,
        FormInfo {
            head: Some("fn".to_string()),
            head_pos: Pos { line: 1, col: 4 },
            form_pos: Pos { line: 1, col: 3 },
            has_defsyntax: false,
            byte_len: 18,
        }
    );

    let pred_info = inspect_form("(pred [x] (> x 0))", limits).expect("inspect pred");
    assert_eq!(pred_info.head.as_deref(), Some("pred"));
    assert_eq!(pred_info.head_pos, Pos { line: 1, col: 2 });
    assert!(!pred_info.has_defsyntax);

    let reserved_info = inspect_form("(trigger [x] x)", limits).expect("inspect trigger");
    assert_eq!(reserved_info.head.as_deref(), Some("trigger"));

    let top_macro_info = inspect_form("(defsyntax m ([?x] ?x))\n(fn [x] (m x))", limits)
        .expect("inspect with top-level defsyntax");
    assert_eq!(top_macro_info.head.as_deref(), Some("fn"));
    assert!(top_macro_info.has_defsyntax);

    let only_macro_info =
        inspect_form("(defsyntax m ([?x] ?x))", limits).expect("inspect standalone defsyntax");
    assert_eq!(only_macro_info.head.as_deref(), Some("defsyntax"));
    assert!(only_macro_info.has_defsyntax);

    let nested_macro_info =
        inspect_form("(fn [x] (defsyntax m ([?y] ?y)))", limits).expect("inspect nested defsyntax");
    assert_eq!(nested_macro_info.head.as_deref(), Some("fn"));
    assert!(nested_macro_info.has_defsyntax);
}

#[test]
fn host_dialect_and_diagnostics() {
    use crate::{compile_core, Pos};

    // 1. Coordinate-frame offsetting on Pos and Diagnostic
    let p_line1 = Pos { line: 1, col: 3 };
    assert_eq!(p_line1.offset_by(3, 12), Pos { line: 3, col: 14 });

    let p_line2 = Pos { line: 2, col: 8 };
    assert_eq!(p_line2.offset_by(3, 12), Pos { line: 4, col: 8 });

    let body = "(fn [score]\n  (cond (>= score 90) \"gold\"\n        (>= score \"50\") \"silver\"\n        :else \"bronze\"))";
    let diag = compile_core("tier", body).err().expect("type error");
    assert_eq!(diag.pos, Some(Pos { line: 3, col: 19 }));

    let shifted = diag.clone().with_base_pos(3, 12);
    assert_eq!(shifted.pos, Some(Pos { line: 5, col: 19 }));

    let rendered = diag.render_with_base("+#fn tier", body, 3, 12);
    assert_eq!(
        rendered,
        "+#fn tier, line 5, col 19: expected int, found text\n          (>= score \"50\") \"silver\"\n                    ^"
    );

    let line1_body = "(fn [score] (if score 1 \"a\"))";
    let line1_diag = compile_core("tier", line1_body)
        .err()
        .expect("line 1 type error");
    assert_eq!(line1_diag.pos, Some(Pos { line: 1, col: 25 }));
    let line1_rendered = line1_diag.render_with_base("+#fn tier", line1_body, 3, 12);
    assert_eq!(
        line1_rendered,
        "+#fn tier, line 3, col 36: expected int, found text\n  (fn [score] (if score 1 \"a\"))\n                          ^"
    );

    // 2. Dialect::forbid_user_macros allows host prelude macros but refuses user defsyntax
    {
        use crate::{declare_with, Dialect};

        let dialect = Dialect::new()
            .with_standard_prelude()
            .forbid_user_macros(true);
        assert!(dialect.user_macros_forbidden());

        let pred_fn = declare_with(&dialect, "positive", "(pred [x] (> x 0))")
            .expect("host prelude macro `pred` must expand when user macros are forbidden");
        assert_eq!(pred_fn.signature().to_string(), "(int) -> bool");

        let top_def = "(defsyntax my_id ([?x] ?x))\n(fn [x] (my_id x))";
        let err = declare_with(&dialect, "f", top_def).unwrap_err();
        assert_eq!(err.pos, Some(Pos { line: 1, col: 1 }));
        assert_eq!(err.message, "defsyntax is not allowed in declarations");

        let standalone_def = "(defsyntax my_id ([?x] ?x))";
        let err = declare_with(&dialect, "f", standalone_def).unwrap_err();
        assert_eq!(err.pos, Some(Pos { line: 1, col: 1 }));
        assert_eq!(err.message, "defsyntax is not allowed in declarations");

        let nested_def = "(fn [x]\n  (defsyntax my_id ([?y] ?y)))";
        let err = declare_with(&dialect, "f", nested_def).unwrap_err();
        assert_eq!(err.pos, Some(Pos { line: 2, col: 3 }));
        assert_eq!(err.message, "defsyntax is not allowed in declarations");
    }
}

#[test]
fn artifact_version_fallback() {
    use crate::{
        artifact_expanded_text, artifact_expanded_text_with, declare, ArtifactError, CompiledFn,
        Limits, SourceLimits, Value, DEFAULT_FUEL,
    };

    let orig = declare(
        "tier",
        r#"(fn [score]
             (cond (>= score 90) "gold"
                   (>= score 50) "silver"
                   :else         "bronze"))"#,
    )
    .expect("declare tier");
    let artifact_v6 = orig.to_artifact_text();
    assert!(artifact_v6.starts_with("{:version 7 "));

    for bumped_ver in [0i64, 1, 2, 3, 4, 5, 6, 8, 999] {
        let bumped = artifact_v6.replacen("{:version 7 ", &format!("{{:version {bumped_ver} "), 1);
        let err =
            CompiledFn::from_artifact_text_with(&bumped, SourceLimits::default()).unwrap_err();
        assert_eq!(err, ArtifactError::UnsupportedVersion(bumped_ver));

        let expanded = artifact_expanded_text_with(&bumped, SourceLimits::default())
            .expect("extract :expanded across artifact version");
        assert_eq!(expanded, orig.expanded());
        assert_eq!(
            artifact_expanded_text(&bumped).expect("default limits"),
            orig.expanded()
        );

        let recompiled = declare("tier", &expanded).expect("recompile from :expanded");
        assert_eq!(recompiled.signature(), orig.signature());
        let lim = Limits::unbounded(DEFAULT_FUEL);
        for s in [95, 60, 10] {
            assert_eq!(
                recompiled.call(&[Value::Int(s)], &lim).result,
                orig.call(&[Value::Int(s)], &lim).result
            );
        }
    }

    {
        use crate::{declare_with, Dialect};

        let dialect = Dialect::new()
            .with_standard_prelude()
            .forbid_user_macros(true);
        let pred_fn =
            declare_with(&dialect, "adult", "(pred [age] (>= age 18))").expect("declare pred");
        let future_artifact =
            pred_fn
                .to_artifact_text()
                .replacen("{:version 7 ", "{:version 42 ", 1);
        assert_eq!(
            CompiledFn::from_artifact_text(&future_artifact).unwrap_err(),
            ArtifactError::UnsupportedVersion(42)
        );
        let expanded =
            artifact_expanded_text(&future_artifact).expect("extract macro-free :expanded");
        // Re-declaring from :expanded succeeds with an empty Dialect (no macro prelude required)
        let recompiled = declare("adult", &expanded).expect("recompile macro-free :expanded");
        assert_eq!(recompiled.signature(), pred_fn.signature());
        let lim = Limits::unbounded(DEFAULT_FUEL);
        assert_eq!(
            recompiled.call(&[Value::Int(21)], &lim).result.unwrap(),
            Value::Bool(true)
        );
    }

    {
        use crate::IoCache;
        let cache = IoCache::new();
        let text = cache.to_text();
        assert!(text.starts_with("{:version 3 "));
        let restored =
            IoCache::from_text_with(&text, SourceLimits::default()).expect("cache from_text_with");
        assert_eq!(restored.to_text(), text);
        let v1_cache = text.replacen("{:version 3 ", "{:version 1 ", 1);
        assert_eq!(
            IoCache::from_text_with(&v1_cache, SourceLimits::default()).unwrap_err(),
            ArtifactError::UnsupportedVersion(1)
        );
    }
}

#[test]
fn given_loop_with_scalar_bindings_when_called_then_it_iterates_in_constant_stack() {
    let c = compiled(
        "sum_to",
        "(fn [n]
           (loop [i n acc 0]
             (if (= i 0)
               acc
               (recur (- i 1) (+ acc i)))))",
    );
    assert_eq!(call(&c, vec![Value::Int(0)]), Value::Int(0));
    assert_eq!(call(&c, vec![Value::Int(10)]), Value::Int(55));
    assert_eq!(call(&c, vec![Value::Int(10_000)]), Value::Int(50_005_000));
}

#[test]
fn given_loop_with_tuple_and_wildcard_bindings_when_called_then_it_destructures_each_iteration() {
    let c = compiled(
        "fib_and_drop",
        "(fn [n]
           (loop [(tuple a b) (tuple 0 1) _ 0 i n]
             (if (= i 0)
               a
               (recur (tuple b (+ a b)) (+ i 10) (- i 1)))))",
    );
    assert_eq!(call(&c, vec![Value::Int(0)]), Value::Int(0));
    assert_eq!(call(&c, vec![Value::Int(1)]), Value::Int(1));
    assert_eq!(call(&c, vec![Value::Int(10)]), Value::Int(55));
}

#[test]
fn given_zero_binding_loop_with_exit_path_when_called_then_it_returns_the_exit_value() {
    let c = compiled(
        "zero_bind",
        "(fn [x]
           (loop []
             (if (= x 0)
               42
               (recur))))",
    );
    assert_eq!(call(&c, vec![Value::Int(0)]), Value::Int(42));
}

#[test]
fn given_nested_loops_when_called_then_inner_recur_targets_inner_loop_and_outer_shadows_cleanly() {
    let c = compiled(
        "grid_sum",
        "(fn [rows cols]
           (loop [r 0 total 0]
             (if (= r rows)
               total
               (let [row_sum (loop [r 0 acc 0]
                               (if (= r cols)
                                 acc
                                 (recur (+ r 1) (+ acc r))))]
                 (recur (+ r 1) (+ total row_sum))))))",
    );
    assert_eq!(call(&c, vec![Value::Int(4), Value::Int(5)]), Value::Int(40));
}

#[test]
fn given_fn_targeted_recur_top_level_and_anonymous_closure_when_called_then_captures_stay_intact() {
    let top = compiled(
        "countdown",
        "(fn [n acc]
           (if (= n 0)
             acc
             (recur (- n 1) (+ acc n))))",
    );
    assert_eq!(
        call(&top, vec![Value::Int(10), Value::Int(0)]),
        Value::Int(55)
    );

    let closure = compiled(
        "scale_sum",
        "(fn [factor n]
           (let [offset 1
                 step (fn [i acc]
                        (if (= i 0)
                          acc
                          (recur (- i 1) (+ acc (* factor (+ i offset))))))]
             (step n 0)))",
    );
    assert_eq!(
        call(&closure, vec![Value::Int(3), Value::Int(4)]),
        Value::Int(42)
    );
}

#[test]
fn given_loop_creating_closures_when_iterated_then_each_closure_captures_its_iteration_value() {
    let c = compiled(
        "capture_loop",
        "(fn [n]
           (let [fns (loop [i 0 acc []]
                       (if (= i n)
                         acc
                         (recur (+ i 1) (cons (fn [x] (+ x i)) acc))))]
             (fold (fn [f sum] (+ sum (f 10))) 0 fns)))",
    );
    assert_eq!(call(&c, vec![Value::Int(4)]), Value::Int(46));

    let recur_capture = compiled(
        "recur_capture",
        "(fn [step limit]
           (let [run (fn [start]
                       (loop [i start acc 0]
                         (if (>= i limit)
                           acc
                           (recur (+ i step) (+ acc i)))))]
             (run 0)))",
    );
    assert_eq!(
        call(&recur_capture, vec![Value::Int(2), Value::Int(10)]),
        Value::Int(20)
    );
}

#[test]
fn given_loop_in_non_tail_position_when_called_then_it_computes_and_returns_to_enclosing_expr() {
    let c = compiled(
        "add_loop",
        "(fn [n]
           (+ 100
              (loop [i 1 acc 0]
                (if (> i n)
                  acc
                  (recur (+ i 1) (+ acc i))))))",
    );
    assert_eq!(call(&c, vec![Value::Int(5)]), Value::Int(115));
}

#[test]
fn given_malformed_loop_forms_when_lowered_then_refused_with_clear_diagnostics() {
    let err = refused("f", "(fn [] (loop [x 1]))");
    assert!(
        err.contains("loop takes a binding vector and at least one body form"),
        "{err}"
    );

    let err = refused("f", "(fn [] (loop 1 2))");
    assert!(err.contains("loop needs a binding vector"), "{err}");

    let err = refused("f", "(fn [] (loop [x 1 y] x))");
    assert!(err.contains("loop bindings come in"), "{err}");

    let err = refused("f", "(fn [] (loop [0 0] 1))");
    assert!(err.contains("irrefutable"), "{err}");

    let err = refused("f", "(fn [xs] (loop [[h & t] xs] h))");
    assert!(err.contains("irrefutable"), "{err}");

    let err = refused("f", "(fn [opt] (loop [(some x) opt] x))");
    assert!(err.contains("irrefutable"), "{err}");
}

#[test]
fn given_loop_and_fn_recur_when_serialized_to_artifact_then_round_trip_verifies_and_matches() {
    use crate::{declare, CompiledFn, Limits, Value, DEFAULT_FUEL};

    let sources = [
        (
            "sum_loop",
            "(fn [n]
               (loop [(tuple i acc) (tuple n 0)]
                 (if (= i 0)
                   acc
                   (recur (tuple (- i 1) (+ acc i))))))",
            vec![Value::Int(20)],
            Value::Int(210),
        ),
        (
            "fn_recur",
            "(fn [n]
               (let [go (fn [k acc]
                          (if (= k 0)
                            acc
                            (recur (- k 1) (+ acc k))))]
                 (go n 0)))",
            vec![Value::Int(20)],
            Value::Int(210),
        ),
        (
            "recur_then_branch",
            "(fn [n]
               (loop [i n acc 0]
                 (if (> i 0)
                   (recur (- i 1) (+ acc i))
                   acc)))",
            vec![Value::Int(20)],
            Value::Int(210),
        ),
    ];

    let lim = Limits::unbounded(DEFAULT_FUEL);
    for (name, src, args, expected) in sources {
        let orig = declare(name, src).expect("declare");
        let text = orig.to_artifact_text();
        let restored = CompiledFn::from_artifact_text(&text).expect("from_artifact_text");
        assert_eq!(restored.signature(), orig.signature());
        assert_eq!(restored.call(&args, &lim).result.unwrap(), expected);
        assert_eq!(orig.call(&args, &lim).result.unwrap(), expected);
    }
}

#[test]
fn given_unknown_qualified_variant_in_pattern_when_compiled_then_it_is_refused() {
    let err_unit = refused("f", "(fn [x] (match x NoSuch/Tag 1 _ 2))");
    assert!(
        err_unit.contains("unknown variant `NoSuch/Tag` in pattern"),
        "{err_unit}"
    );

    let err_payload = refused("f", "(fn [x] (match x (NoSuch/Tag y) y _ 2))");
    assert!(
        err_payload.contains("unknown variant `NoSuch/Tag` in pattern"),
        "{err_payload}"
    );

    let err_param = refused("f", "(fn [NoSuch/Tag] 1)");
    assert!(
        err_param.contains("unknown variant `NoSuch/Tag` in pattern"),
        "{err_param}"
    );
}

#[test]
fn given_syntax_text_of_a_call_when_called_then_it_is_the_canonical_text_of_the_form() {
    let c = compiled("f", "(fn [] (syntax/text (+   1\n 2)))");
    assert_eq!(call(&c, vec![]), Value::text("(+ 1 2)"));
}

#[test]
fn given_syntax_line_on_a_multi_line_form_when_called_then_it_is_the_start_line_of_the_form() {
    let c = compiled("f", "(fn []\n  (syntax/line\n\n    (+ 1\n       2)))");
    assert_eq!(call(&c, vec![]), Value::Int(4));
}

#[test]
fn given_an_unknown_symbol_inside_syntax_text_when_compiled_then_it_is_no_error() {
    let c = compiled("f", "(fn [] (syntax/text (undefined-thing 1)))");
    assert_eq!(call(&c, vec![]), Value::text("(undefined-thing 1)"));
    let c = compiled("g", "(fn [] (syntax/line (undefined-thing 1)))");
    assert_eq!(call(&c, vec![]), Value::Int(1));
}

#[test]
fn given_syntax_text_or_line_with_zero_or_two_forms_when_compiled_then_it_is_a_diagnostic() {
    for head in ["syntax/text", "syntax/line"] {
        for (args, found) in [("", 0), (" 1 2", 2)] {
            let text = refused("f", &format!("(fn [] ({head}{args}))"));
            assert!(
                text.contains(&format!(
                    "line 1, col 8: `{head}` takes exactly one form, found {found}"
                )),
                "{text}"
            );
        }
    }
}

#[test]
fn given_syntax_text_and_syntax_line_when_typed_then_the_results_are_text_and_int() {
    let text = crate::declare("f", "(fn [] (syntax/text (+ 1 2)))").expect("declare");
    assert_eq!(text.signature().to_string(), "() -> text");
    let line = crate::declare("g", "(fn [] (syntax/line (+ 1 2)))").expect("declare");
    assert_eq!(line.signature().to_string(), "() -> int");
}

#[test]
fn given_string_literals_with_reader_escapes_when_parsed_and_evaluated_then_each_decodes() {
    use crate::SyntaxKind;

    let cases = [
        (r#""\t""#, "\t"),
        (r#""\r""#, "\r"),
        (r#""\n""#, "\n"),
        (r#""\\""#, "\\"),
        (r#""\"""#, "\""),
        (r#""a\"b""#, "a\"b"),
        (r#""a\tb\rc\nd\\e\"f""#, "a\tb\rc\nd\\e\"f"),
    ];
    for (src, expected) in cases {
        let form = parsed(src);
        assert!(
            matches!(&form.kind, SyntaxKind::Str(s) if s.as_ref() == expected),
            "parse_form({src}) = {:?}, expected {expected:?}",
            form.kind
        );
        let f = crate::declare("lit", &format!("(fn [] {src})")).expect("declare");
        let out = f
            .call(&[], &crate::Limits::unbounded(crate::DEFAULT_FUEL))
            .result
            .expect("call");
        assert_eq!(out, Value::text(expected), "eval({src})");
    }

    let eq_host = crate::declare("eq_host", r#"(fn [host] (= "a\nb" host))"#).expect("declare");
    let out = eq_host
        .call(
            &[Value::text("a\nb")],
            &crate::Limits::unbounded(crate::DEFAULT_FUEL),
        )
        .result
        .expect("call");
    assert_eq!(out, Value::Bool(true));

    let len_check = crate::declare("q", r#"(fn [] "a\"b")"#).expect("declare");
    let quoted = len_check
        .call(&[], &crate::Limits::unbounded(crate::DEFAULT_FUEL))
        .result
        .expect("call");
    let Value::Text(quoted) = &quoted else {
        panic!("expected text");
    };
    assert_eq!(quoted.len(), 3);
}

#[test]
fn given_string_literals_with_unsupported_escapes_when_parsed_then_they_are_refused() {
    for src in [
        r#""\u0041""#,
        r#""\b""#,
        r#""\f""#,
        r#""\q""#,
        r#""\0""#,
        r#""\101""#,
    ] {
        assert!(
            crate::parse_form(src, crate::SourceLimits::default()).is_err(),
            "expected `{src}` to be refused"
        );
    }
}

#[test]
fn given_escaped_string_literals_when_formatted_then_they_reparse_and_syntax_text_matches_source() {
    for lit in [
        r#""\t""#,
        r#""\r""#,
        r#""\n""#,
        r#""\\""#,
        r#""\"""#,
        r#""a\"b""#,
        r#""a\nb""#,
    ] {
        let original = parsed(lit);
        let formatted = crate::format_syntax(&original);
        assert_eq!(formatted, lit, "format_syntax({lit})");
        let reparsed = parsed(&formatted);
        assert!(
            syntax_kind_eq(&original.kind, &reparsed.kind),
            "reparse mismatch for {lit}: {:?} vs {:?}",
            original.kind,
            reparsed.kind
        );

        let f = crate::declare("st", &format!("(fn [] (syntax/text {lit}))")).expect("declare");
        let out = f
            .call(&[], &crate::Limits::unbounded(crate::DEFAULT_FUEL))
            .result
            .expect("call");
        assert_eq!(out, Value::text(lit), "syntax/text({lit})");
    }

    let multiline = "\"a\nb\"";
    let original = parsed(multiline);
    let formatted = crate::format_syntax(&original);
    assert_eq!(formatted, r#""a\nb""#);
    assert!(syntax_kind_eq(&original.kind, &parsed(&formatted).kind));
}

fn parsed(source: &str) -> crate::Syntax {
    crate::parse_form(source, crate::SourceLimits::default())
        .unwrap_or_else(|d| panic!("{}", d.render("parse", source)))
}

fn canonical(source: &str) -> String {
    crate::syntax::format_syntax(&parsed(source))
}

#[test]
fn given_a_quoted_list_as_a_map_value_when_parsed_then_the_value_is_a_quote() {
    use crate::SyntaxKind;

    let form = parsed("(a {:b '(1)})");
    let SyntaxKind::List(items) = &form.kind else {
        panic!("expected a list, got {form:?}");
    };
    let SyntaxKind::Map(entries) = &items[1].kind else {
        panic!("expected a map, got {:?}", items[1]);
    };
    assert_eq!(entries.len(), 1);
    assert!(
        matches!(&entries[0].1.kind, SyntaxKind::Quote(inner) if matches!(inner.kind, SyntaxKind::List(_))),
        "{entries:?}"
    );
    assert_eq!(entries[0].1.pos, crate::Pos { line: 1, col: 8 });
}

#[test]
fn given_a_top_level_quoted_list_when_parsed_then_it_is_one_quote_form() {
    use crate::SyntaxKind;

    let form = parsed("'(1 2)");
    assert!(
        matches!(&form.kind, SyntaxKind::Quote(inner) if matches!(inner.kind, SyntaxKind::List(_))),
        "{form:?}"
    );
    assert_eq!(form.pos, crate::Pos { line: 1, col: 1 });
}

#[test]
fn given_quotes_in_every_container_when_parsed_then_each_quote_wraps_the_next_form() {
    for source in [
        "{:a '(1) :b '(2)}",
        "{'(1) 2}",
        "[1 '(2)]",
        "#{'(1)}",
        "'(1 '(2))",
        "{:a {:b '(1 '(2))}}",
        "(f '(1) {:k '()})",
        "''(1)",
    ] {
        assert_eq!(canonical(source), source);
    }
    assert_eq!(canonical("{:a ' (1) :b '\n(2)}"), "{:a '(1) :b '(2)}");
}

#[test]
fn given_quote_characters_inside_strings_chars_and_comments_when_parsed_then_they_stay_text() {
    assert_eq!(
        canonical("[\"it's\" \\' '(1) ; don't\n]"),
        "[\"it's\" \\' '(1)]"
    );
}

#[test]
fn given_a_quote_with_no_form_after_it_when_parsed_then_it_is_a_placed_diagnostic() {
    for (source, col) in [("(a ')", 4), ("{:a '}", 5), ("'", 1), ("(a) '", 5)] {
        let err = crate::parse_form(source, crate::SourceLimits::default()).unwrap_err();
        assert_eq!(err.message, "a quote has nothing to quote", "{source}");
        assert_eq!(err.pos, Some(crate::Pos { line: 1, col }), "{source}");
    }
}

#[test]
fn given_a_quoted_map_value_when_formatted_then_the_text_parses_back_to_the_same_form() {
    let first = canonical("(a {:b '(1) :c '(2 3)})");
    assert_eq!(first, "(a {:b '(1) :c '(2 3)})");
    assert_eq!(canonical(&first), first);
}

#[test]
fn given_list_literals_as_record_fields_when_declared_then_they_lower_to_list_values() {
    let c = compiled(
        "f",
        "(fn [] (let [r {:a [1 2] :b [3 4]}] (+ (fold + 0 (:a r)) (fold + 0 (:b r)))))",
    );
    assert_eq!(call(&c, vec![]), Value::Int(10));
    let declared = crate::declare("g", "(fn [] (fold + 0 (:b {:b [1 2 3]})))").expect("declare");
    assert_eq!(declared.signature().to_string(), "() -> int");
}

#[test]
fn given_syntax_text_of_a_map_with_a_quoted_value_when_called_then_the_quote_is_kept() {
    let c = compiled("f", "(fn [] (syntax/text {:b '(1)}))");
    assert_eq!(call(&c, vec![]), Value::text("{:b '(1)}"));
}

#[test]
fn given_a_string_literal_of_101_open_parens_when_parsed_or_declared_then_it_is_accepted() {
    let parens = "(".repeat(101);
    let form = crate::parse_form(&format!("\"{parens}\""), crate::SourceLimits::default())
        .expect("brackets inside a string are not nesting");
    assert_eq!(form.kind, crate::SyntaxKind::Str(parens.as_str().into()));
    let declared = crate::declare("f", &format!("(fn [] \"{parens}\")")).expect("declare");
    assert_eq!(declared.signature().to_string(), "() -> text");
}

#[test]
fn given_a_comment_of_101_open_parens_when_parsed_then_it_is_accepted() {
    let source = format!("; {}\n(1)", "(".repeat(101));
    crate::parse_form(&source, crate::SourceLimits::default())
        .expect("brackets inside a comment are not nesting");
}

#[test]
fn given_char_literal_open_parens_past_the_nesting_limit_when_parsed_then_it_is_accepted() {
    let source = format!("[{}]", "\\( ".repeat(101));
    let form = crate::parse_form(&source, crate::SourceLimits::default())
        .expect("bracket character literals are not nesting");
    let crate::SyntaxKind::Vector(items) = &form.kind else {
        panic!("expected a vector, got {form:?}");
    };
    assert_eq!(items.len(), 101);
}

#[test]
fn given_101_nested_brackets_when_parsed_then_the_bracket_that_crosses_the_limit_is_placed() {
    let source = format!("(\n{}1{}", "(".repeat(100), ")".repeat(101));
    let err = crate::parse_form(&source, crate::SourceLimits::default()).unwrap_err();
    assert_eq!(
        err.message,
        "declaration nests forms more than 100 levels deep"
    );
    assert_eq!(err.pos, Some(crate::Pos { line: 2, col: 100 }));
}

#[test]
fn given_more_quotes_in_a_run_than_the_nesting_limit_when_parsed_then_it_is_the_nesting_diagnostic()
{
    let source = format!("{}(1)", "'".repeat(101));
    let err = crate::parse_form(&source, crate::SourceLimits::default()).unwrap_err();
    assert_eq!(
        err.message,
        "declaration nests forms more than 100 levels deep"
    );
    assert_eq!(err.pos, Some(crate::Pos { line: 1, col: 101 }));
}

#[test]
fn given_quoted_lists_whose_brackets_fit_but_brackets_plus_quotes_do_not_when_parsed_then_it_is_the_nesting_diagnostic(
) {
    let limits = crate::SourceLimits::default();
    let nested = |levels: usize| format!("{}x{}", "('".repeat(levels), ")".repeat(levels));
    crate::parse_form(&nested(50), limits).expect("50 brackets plus 50 quotes fit in 100 levels");
    let err = crate::parse_form(&nested(51), limits).unwrap_err();
    assert_eq!(
        err.message,
        "declaration nests forms more than 100 levels deep"
    );
    assert_eq!(err.pos, Some(crate::Pos { line: 1, col: 101 }));
}

#[test]
fn given_tens_of_thousands_of_quotes_when_parsed_or_declared_then_they_are_refused_without_crashing(
) {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let limits = crate::SourceLimits::default();
            for quotes in ["'".repeat(60_000), vec!["'"; 30_000].join(" ")] {
                let err = crate::parse_form(&format!("{quotes}(1)"), limits).unwrap_err();
                assert!(err.message.contains("levels deep"), "{}", err.message);
                let source = format!("(fn [] {quotes}(1))");
                let Err(err) = crate::declare("deep", &source) else {
                    panic!("expected a run of quotes to be refused");
                };
                assert!(err.message.contains("levels deep"), "{}", err.message);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn given_101_stacked_tags_before_an_atom_when_parsed_then_the_tag_that_crosses_the_limit_is_placed()
{
    let limits = crate::SourceLimits::default();
    let tagged = |tags: usize| format!("{}1", "#a ".repeat(tags));
    crate::parse_form(&tagged(99), limits).expect("99 tags fit in 100 levels");
    crate::parse_form(&tagged(100), limits).expect("100 tags fit in 100 levels");
    let err = crate::parse_form(&tagged(101), limits).unwrap_err();
    assert_eq!(
        err.message,
        "declaration nests forms more than 100 levels deep"
    );
    assert_eq!(err.pos, Some(crate::Pos { line: 1, col: 301 }));
}

#[test]
fn given_101_stacked_discards_when_parsed_then_the_discard_that_crosses_the_limit_is_placed() {
    let limits = crate::SourceLimits::default();
    let discarded =
        |discards: usize| format!("{}{}2", "#_ ".repeat(discards), "1 ".repeat(discards));
    let form = crate::parse_form(&discarded(99), limits).expect("99 discards fit in 100 levels");
    assert_eq!(form.kind, crate::SyntaxKind::Int(2));
    crate::parse_form(&discarded(100), limits).expect("100 discards fit in 100 levels");
    let err = crate::parse_form(&discarded(101), limits).unwrap_err();
    assert_eq!(
        err.message,
        "declaration nests forms more than 100 levels deep"
    );
    assert_eq!(err.pos, Some(crate::Pos { line: 1, col: 301 }));
}

#[test]
fn given_a_discarded_form_when_parsed_then_only_its_own_discard_level_ends() {
    let limits = crate::SourceLimits::default();
    let stacked = |after: usize| {
        format!(
            "{}1 {}{}2",
            "#_ ".repeat(60),
            "#_ ".repeat(after),
            "1 ".repeat(59 + after)
        )
    };
    crate::parse_form(&stacked(41), limits).expect("59 waiting plus 41 discards fit");
    let err = crate::parse_form(&stacked(42), limits).unwrap_err();
    assert_eq!(
        err.message,
        "declaration nests forms more than 100 levels deep"
    );
    assert_eq!(err.pos, Some(crate::Pos { line: 1, col: 306 }));
}

#[test]
fn given_sequential_discards_and_tags_when_parsed_then_they_do_not_accumulate_depth() {
    let limits = crate::SourceLimits::default();
    let source = format!("[{}]", "#_ #_ 1 2 #a 3 ".repeat(200));
    let form = crate::parse_form(&source, limits).expect("siblings are not nesting");
    let crate::SyntaxKind::Vector(items) = &form.kind else {
        panic!("expected a vector, got {form:?}");
    };
    assert_eq!(items.len(), 200);
}

#[test]
fn given_brackets_quotes_tags_and_discards_at_the_limit_when_parsed_then_one_more_is_refused() {
    let limits = crate::SourceLimits::default();
    let mixed = |extra: &str| format!("{}{extra}x{}", "(#_ #a ' ".repeat(25), ")".repeat(25));
    crate::parse_form(&mixed(""), limits).expect("25 of each kind fill exactly 100 levels");
    for extra in ["#b ", "#_ ", "' ", "("] {
        let err = crate::parse_form(&mixed(extra), limits).unwrap_err();
        assert_eq!(
            err.message, "declaration nests forms more than 100 levels deep",
            "{extra}"
        );
        assert_eq!(err.pos, Some(crate::Pos { line: 1, col: 226 }), "{extra}");
    }
}

#[test]
fn given_tens_of_thousands_of_tags_or_discards_when_declared_then_they_are_refused_without_crashing(
) {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let tags = format!("(fn [] {}1)", "#a ".repeat(21_000));
            let discards = format!("{}{}", "#_ ".repeat(13_000), "1 ".repeat(13_000));
            for source in [tags, discards] {
                let err = crate::parse_form(&source, crate::SourceLimits::default()).unwrap_err();
                assert!(err.message.contains("levels deep"), "{}", err.message);
                let Err(err) = crate::declare("deep", &source) else {
                    panic!("expected a chain of tags or discards to be refused");
                };
                assert!(err.message.contains("levels deep"), "{}", err.message);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn given_a_tag_or_discard_before_an_artifact_when_loaded_then_it_is_a_parse_error() {
    use crate::{artifact_expanded_text, ArtifactError, CompiledFn};

    let artifact = crate::declare("one", "(fn [] 1)")
        .expect("declare one")
        .to_artifact_text();
    let invalid_tag = ArtifactError::Parse("InvalidTag".to_string());
    for text in [format!("#a {artifact}"), format!("#_ 1 {artifact}")] {
        assert_eq!(artifact_expanded_text(&text), Err(invalid_tag.clone()));
        assert_eq!(
            CompiledFn::from_artifact_text(&text).err(),
            Some(invalid_tag.clone())
        );
    }
}

#[test]
fn given_nested_vectors_past_the_source_nesting_limit_in_an_artifact_when_its_expanded_text_is_read_then_it_loads(
) {
    let padded = format!(
        r#"{{:version 1 :expanded "x" :pad {}1{}}}"#,
        "[".repeat(5_000),
        "]".repeat(5_000)
    );
    assert_eq!(
        crate::artifact_expanded_text(&padded).expect("stored text has no nesting limit"),
        "x"
    );
}

#[test]
fn given_brackets_inside_an_artifact_string_when_loaded_then_they_do_not_count_toward_depth() {
    use crate::{artifact_expanded_text, CompiledFn, Limits, Value, DEFAULT_FUEL};

    let opens = "([{".repeat(50);
    let source = format!(r#"(fn [] "{opens}")"#);
    let f = crate::declare("opens", &source).expect("brackets in a string literal are not nesting");
    let artifact = f.to_artifact_text();
    let restored =
        CompiledFn::from_artifact_text(&artifact).expect("brackets in strings are not nesting");
    let lim = Limits::unbounded(DEFAULT_FUEL);
    assert_eq!(
        restored.call(&[], &lim).result.unwrap(),
        Value::text(opens.as_str())
    );
    assert_eq!(
        artifact_expanded_text(&artifact).expect("expanded text loads"),
        f.expanded()
    );
}

#[test]
fn given_tens_of_thousands_of_tags_or_discards_when_an_artifact_is_loaded_then_it_is_refused_without_crashing(
) {
    use crate::{artifact_expanded_text, ArtifactError, CompiledFn};

    let tags = format!("{}{{}}", "#a ".repeat(21_000));
    let discards = format!("{}{}{{}}", "#_ ".repeat(13_000), "1 ".repeat(13_000));
    let invalid_tag = ArtifactError::Parse("InvalidTag".to_string());
    for text in [tags, discards] {
        assert_eq!(artifact_expanded_text(&text), Err(invalid_tag.clone()));
        assert_eq!(
            CompiledFn::from_artifact_text(&text).err(),
            Some(invalid_tag.clone())
        );
    }
}

#[test]
fn given_crlf_line_ends_around_a_quote_when_parsed_then_positions_match_the_reader() {
    use crate::{Pos, SyntaxKind};

    let form = parsed("(a\r\n '(1)\r\n b)");
    let SyntaxKind::List(items) = &form.kind else {
        panic!("expected a list, got {form:?}");
    };
    let SyntaxKind::Quote(inner) = &items[1].kind else {
        panic!("expected a quote, got {:?}", items[1]);
    };
    assert_eq!(items[1].pos, Pos { line: 2, col: 2 });
    assert_eq!(inner.pos, Pos { line: 2, col: 3 });
    assert_eq!(items[2].pos, Pos { line: 3, col: 2 });
}

#[test]
fn given_quotes_around_a_discard_when_parsed_then_the_discard_drops_its_quoted_form() {
    assert_eq!(canonical("(a #_ '(1) b)"), "(a b)");
    let err = crate::parse_form("(a ' #_x y)", crate::SourceLimits::default()).unwrap_err();
    assert_eq!(err.message, "a quote has nothing to quote");
    assert_eq!(err.pos, Some(crate::Pos { line: 1, col: 4 }));
}

#[test]
fn given_a_defsyntax_followed_by_a_quoted_form_when_inspected_then_the_quote_is_the_main_form() {
    use crate::{inspect_form, Pos, SourceLimits};

    let source = "(defsyntax m ([?x] ?x))\n'(1)";
    let info = inspect_form(source, SourceLimits::default()).expect("inspect");
    assert_eq!(info.head, None);
    assert_eq!(info.form_pos, Pos { line: 2, col: 1 });
    assert_eq!(info.head_pos, Pos { line: 2, col: 1 });
    assert!(info.has_defsyntax);
    assert_eq!(info.byte_len, source.len());
}

#[cfg(not(feature = "include"))]
#[test]
fn given_a_defsyntax_template_with_a_quoted_map_value_when_read_as_a_declaration_then_the_quote_is_kept(
) {
    let source = "(defsyntax wrap ([?x] {:v '(1 2) :w ?x}))\n(fn [] (wrap 3))";
    let (defs, body) =
        crate::syntax::parse_declaration_forms_with(source, crate::SourceLimits::default(), false)
            .expect("declaration forms");
    assert_eq!(
        crate::syntax::format_syntax(&defs[0]),
        "(defsyntax wrap ([?x] {:v '(1 2) :w ?x}))"
    );
    assert_eq!(crate::syntax::format_syntax(&body), "(fn [] (wrap 3))");
}

#[test]
fn given_a_defsyntax_template_with_a_list_map_value_when_declared_then_it_expands_and_runs() {
    let c = compiled(
        "f",
        "(defsyntax wrap ([?x] {:v [1 2] :w ?x}))\n(fn [] (+ (fold + 0 (:v (wrap 3))) (:w (wrap 4))))",
    );
    assert_eq!(call(&c, vec![]), Value::Int(7));
}

#[test]
fn given_a_syntax_prefixed_local_binding_when_declared_then_it_is_refused() {
    for (label, source) in [
        ("let", "(fn [] (let [syntax/x 1] syntax/x))"),
        ("fn param", "(fn [^int syntax/x] syntax/x)"),
        ("loop", "(fn [] (loop [syntax/x 1] syntax/x))"),
        (
            "tuple pattern",
            "(fn [] (let [[syntax/x _] [1 2]] syntax/x))",
        ),
        (
            "match pattern",
            "(fn [^int n] (match (some n) nil 0 (some syntax/x) syntax/x))",
        ),
        (
            "record pattern",
            "(fn [] (let [{:a syntax/x} {:a 1}] syntax/x))",
        ),
    ] {
        let err = crate::declare("f", source).unwrap_err();
        assert!(
            err.message.contains("syntax/"),
            "case `{label}` expected syntax/ refusal, got: {}",
            err.message
        );
    }
}

#[test]
fn given_io_or_pipe_prefixed_local_binding_when_declared_then_it_is_refused() {
    for (prefix, source) in [
        ("io/", "(fn [] (let [io/x 1] io/x))"),
        ("pipe/", "(fn [] (let [pipe/x 1] pipe/x))"),
        ("io/", "(fn [^int io/x] io/x)"),
        ("pipe/", "(fn [^int pipe/x] pipe/x)"),
        ("io/", "(fn [] (loop [io/x 1] io/x))"),
        ("pipe/", "(fn [] (loop [pipe/x 1] pipe/x))"),
    ] {
        let err = crate::declare("f", source).unwrap_err();
        assert!(
            err.message.contains(prefix),
            "expected `{prefix}` refusal for `{source}`, got: {}",
            err.message
        );
    }
}

#[test]
fn given_a_defsyntax_named_with_syntax_prefix_when_declared_then_it_is_refused() {
    let err = crate::declare_with(
        &crate::Dialect::new(),
        "f",
        "(defsyntax syntax/x ([?a] ?a))\n(fn [] 1)",
    )
    .unwrap_err();
    assert!(
        err.message.contains("syntax/"),
        "expected syntax/ refusal, got: {}",
        err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_a_module_def_or_defsyntax_named_with_syntax_prefix_when_declared_then_it_is_refused() {
    for (label, source) in [
        ("def", "(def syntax/x (fn [] 1))"),
        (
            "defsyntax",
            "(defsyntax syntax/x ([?a] ?a))\n(def f (fn [] 1))",
        ),
    ] {
        let err = crate::declare_module(&crate::Dialect::new(), "m", source).unwrap_err();
        assert!(
            err.message.contains("syntax/"),
            "case `{label}` expected syntax/ refusal, got: {}",
            err.message
        );
    }
}

fn syntax_kind_eq(a: &crate::SyntaxKind, b: &crate::SyntaxKind) -> bool {
    use crate::SyntaxKind;
    match (a, b) {
        (SyntaxKind::Int(x), SyntaxKind::Int(y)) => x == y,
        (SyntaxKind::Float(x), SyntaxKind::Float(y)) => x.to_bits() == y.to_bits(),
        (SyntaxKind::Bool(x), SyntaxKind::Bool(y)) => x == y,
        (SyntaxKind::Char(x), SyntaxKind::Char(y)) => x == y,
        (SyntaxKind::Str(x), SyntaxKind::Str(y)) => x == y,
        (SyntaxKind::Symbol(x), SyntaxKind::Symbol(y)) => x == y,
        (SyntaxKind::Key(x), SyntaxKind::Key(y)) => x == y,
        (SyntaxKind::Nil, SyntaxKind::Nil) | (SyntaxKind::Unit, SyntaxKind::Unit) => true,
        (SyntaxKind::Quote(x), SyntaxKind::Quote(y)) => syntax_kind_eq(&x.kind, &y.kind),
        (SyntaxKind::List(xs), SyntaxKind::List(ys))
        | (SyntaxKind::Vector(xs), SyntaxKind::Vector(ys))
        | (SyntaxKind::Set(xs), SyntaxKind::Set(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(x, y)| syntax_kind_eq(&x.kind, &y.kind))
        }
        (SyntaxKind::Map(xs), SyntaxKind::Map(ys)) => {
            xs.len() == ys.len()
                && xs.iter().zip(ys.iter()).all(|((ak, av), (bk, bv))| {
                    syntax_kind_eq(&ak.kind, &bk.kind) && syntax_kind_eq(&av.kind, &bv.kind)
                })
        }
        _ => false,
    }
}

fn arb_literal_source() -> impl proptest::strategy::Strategy<Value = String> {
    use proptest::prelude::*;
    let atom = prop_oneof![
        (-10_000i64..=10_000).prop_map(|n| n.to_string()),
        (-1000i32..=1000).prop_map(|n| format!("{n}.5")),
        any::<bool>().prop_map(|b| b.to_string()),
        Just("nil".to_string()),
        Just("unit".to_string()),
        prop::sample::select(vec![r"\a", r"\z", r"\0", r"\space", r"\newline", r"\tab"])
            .prop_map(str::to_string),
        "[a-zA-Z0-9 _\\-]{0,10}".prop_map(|s| format!("\"{s}\"")),
        "[a-z][a-z0-9_]{0,6}".prop_map(|k| format!(":{k}")),
    ];
    let key = prop_oneof![
        (-100i64..=100).prop_map(|n| n.to_string()),
        "[a-z][a-z0-9]{0,5}".prop_map(|s| format!("\"{s}\"")),
        "[a-z][a-z0-9]{0,5}".prop_map(|k| format!(":{k}")),
    ];
    atom.prop_recursive(3, 24, 4, move |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..=4)
                .prop_map(|xs| format!("'({})", xs.join(" "))),
            prop::collection::vec(inner.clone(), 0..=4)
                .prop_map(|xs| format!("[{}]", xs.join(" "))),
            prop::collection::vec(key.clone(), 0..=4)
                .prop_map(|xs| format!("#{{{}}}", xs.join(" "))),
            prop::collection::vec((key.clone(), inner), 0..=3).prop_map(|pairs| {
                let body = pairs
                    .into_iter()
                    .map(|(k, v)| format!("{k} {v}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("{{{body}}}")
            }),
        ]
    })
}

proptest::proptest! {
    #[test]
    fn given_generated_literals_when_passed_to_syntax_text_then_parse_form_reproduces_the_form(
        lit in arb_literal_source()
    ) {
        let original = crate::parse_form(&lit, crate::SourceLimits::default())
            .unwrap_or_else(|d| panic!("generated `{lit}` failed parse_form: {d:?}"));
        let src = format!("(fn [] (syntax/text {lit}))");
        let f = crate::declare("rt", &src)
            .unwrap_or_else(|d| panic!("declare `{src}` failed: {}", d.render("rt", &src)));
        let out = f
            .call(&[], &crate::Limits::unbounded(crate::DEFAULT_FUEL))
            .result
            .unwrap();
        let Value::Text(emitted) = &out else {
            panic!("expected text from syntax/text, got {out:?}");
        };
        let reparsed = crate::parse_form(emitted, crate::SourceLimits::default())
            .unwrap_or_else(|d| panic!("emitted `{emitted}` failed parse_form: {d:?}"));
        proptest::prop_assert!(
            syntax_kind_eq(&original.kind, &reparsed.kind),
            "round-trip mismatch for `{lit}` -> `{emitted}`: {:?} vs {:?}",
            original.kind,
            reparsed.kind
        );
    }

    #[test]
    fn given_random_token_stream_when_checked_by_source_and_loader_scanners_then_no_accepted_tree_exceeds_limit(
        tokens in proptest::collection::vec(0usize..24, 1..=40),
        spaces in proptest::collection::vec(0u8..4, 1..=40),
        max_nesting in 1usize..=6,
    ) {
        const TOKENS: &[&str] = &[
            "(", ")", "[", "]", "{", "}", "#{", " ' ", "#a", "#b", "#_", "#_",
            "#a", "x", "1", "\"s\"", "\"a(b\"", ";c\n", "\\(", "\\x", ",", ":k", "'(", "' ",
        ];
        let mut src = String::new();
        for (i, &tok) in tokens.iter().enumerate() {
            src.push_str(TOKENS[tok]);
            if spaces.get(i).copied().unwrap_or(1) != 0 {
                src.push(' ');
            }
        }
        let limits = crate::SourceLimits {
            max_nesting,
            ..crate::SourceLimits::default()
        };
        let oracle_src = format!("{}\n0", src.replace('\'', "#q"));
        let oracle_depth = reader_max_depth(&oracle_src);
        let parsed = crate::parse_form(&src, limits);
        let nest_refused = matches!(&parsed, Err(e) if e.message.contains("levels deep"));
        if !nest_refused {
            proptest::prop_assert!(
                oracle_depth <= max_nesting,
                "source pre-scan undercounted: max_nesting={max_nesting} oracle_depth={oracle_depth} src={src:?}"
            );
            if let Ok(form) = &parsed {
                let sd = syntax_tree_depth(form);
                proptest::prop_assert!(
                    sd <= max_nesting,
                    "Syntax tree exceeded limit: max_nesting={max_nesting} depth={sd} src={src:?}"
                );
            }
        }
    }
}

fn reader_node_depth(n: &clojure_reader::parse::Node) -> usize {
    use clojure_reader::parse::NodeKind;
    let lead = n
        .leading_discards
        .iter()
        .map(|d| 1 + reader_node_depth(&d.0))
        .max()
        .unwrap_or(0);
    let trail = |t: &[clojure_reader::parse::Discard]| {
        t.iter()
            .map(|d| 2 + reader_node_depth(&d.0))
            .max()
            .unwrap_or(0)
    };
    let own = match &n.kind {
        NodeKind::List(c, t) | NodeKind::Vector(c, t) | NodeKind::Set(c, t) => {
            (1 + c.iter().map(reader_node_depth).max().unwrap_or(0)).max(trail(t))
        }
        NodeKind::Map(e, t) => (1 + e
            .iter()
            .map(|(k, v)| reader_node_depth(k).max(reader_node_depth(v)))
            .max()
            .unwrap_or(0))
        .max(trail(t)),
        NodeKind::Tagged(_, _, inner) => 1 + reader_node_depth(inner),
        _ => 0,
    };
    own.max(lead)
}

fn reader_max_depth(text: &str) -> usize {
    use clojure_reader::parse::{parse, NodeKind, SourceReader};
    let mut reader = SourceReader::new(text);
    let mut max = 0;
    loop {
        match parse(&mut reader) {
            Ok(node) => {
                let blank = text[node.span.0.ptr..node.span.1.ptr]
                    .trim_matches(|c: char| c == ',' || c.is_whitespace())
                    .is_empty();
                if matches!(node.kind, NodeKind::Nil) && blank && node.leading_discards.is_empty() {
                    return max;
                }
                max = max.max(reader_node_depth(&node));
            }
            Err(_) => return max,
        }
    }
}

fn syntax_tree_depth(s: &crate::Syntax) -> usize {
    use crate::SyntaxKind;
    match &s.kind {
        SyntaxKind::Quote(i) => 1 + syntax_tree_depth(i),
        SyntaxKind::List(c) | SyntaxKind::Vector(c) | SyntaxKind::Set(c) => {
            1 + c.iter().map(syntax_tree_depth).max().unwrap_or(0)
        }
        SyntaxKind::Map(e) => {
            1 + e
                .iter()
                .map(|(k, v)| syntax_tree_depth(k).max(syntax_tree_depth(v)))
                .max()
                .unwrap_or(0)
        }
        _ => 0,
    }
}

#[test]
fn given_tag_discard_and_quote_chains_when_stored_text_loaders_read_them_on_a_512k_stack_then_they_are_refused_without_overflow(
) {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let invalid_tag = || crate::ArtifactError::Parse("InvalidTag".to_string());
            let trailing =
                || crate::ArtifactError::InvalidFormat("unexpected trailing data".to_string());
            let adversarial = [
                (format!("{}{{}}", "#a ".repeat(21_000)), invalid_tag()),
                (
                    format!("{}{}{{}}", "#_ ".repeat(13_000), "1 ".repeat(13_000)),
                    invalid_tag(),
                ),
                (
                    format!("{}1{}", "#a [".repeat(10_000), "]".repeat(10_000)),
                    invalid_tag(),
                ),
                (format!("{} {{}}", "'".repeat(30_000)), trailing()),
            ];
            for (text, refused) in &adversarial {
                assert_eq!(crate::artifact_expanded_text(text).as_ref(), Err(refused));
                assert_eq!(
                    crate::CompiledFn::from_artifact_text(text).err().as_ref(),
                    Some(refused)
                );
                {
                    let journal_refused = match refused {
                        crate::ArtifactError::Parse(code) => {
                            crate::JournalError::Parse(code.clone())
                        }
                        _ => crate::JournalError::InvalidFormat(
                            "unexpected trailing data".to_string(),
                        ),
                    };
                    assert_eq!(crate::Journal::from_text(text).err(), Some(journal_refused));
                    assert_eq!(
                        crate::IoCache::from_text(text).err().as_ref(),
                        Some(refused)
                    );
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn given_synthetic_syntax_node_when_span_queried_then_returns_none_and_equals_parsed_form() {
    let parsed_sym = parsed("   foo");
    assert_eq!(parsed_sym.span(), Some(3..6));

    let synthetic = crate::Syntax::new(
        crate::SyntaxKind::Symbol(std::sync::Arc::from("foo")),
        crate::Pos { line: 1, col: 1 },
    );
    assert_eq!(synthetic.span(), None);
    assert_eq!(parsed_sym, synthetic);
}

#[test]
fn given_macro_synthesized_nodes_when_expanded_then_span_is_none() {
    let prelude = "(defsyntax double ([?x] (+ ?x ?x)))".to_string();
    let form = parsed("(double 7)");
    assert_eq!(form.span(), Some(0..10));

    let expanded =
        crate::macros::expand_declaration(&[prelude], &[], form, crate::ExpansionLimits::default())
            .expect("expand_declaration");
    assert_eq!(expanded.span(), None);
    let crate::SyntaxKind::List(items) = &expanded.kind else {
        panic!("expected expanded list, got {expanded:?}");
    };
    assert_eq!(items.len(), 3);
    for item in items {
        assert_eq!(
            item.span(),
            None,
            "expected None span on expanded node {item:?}"
        );
    }
}

fn free_syms(
    source: &str,
    aliases: &crate::lower::TypeAliases,
) -> std::collections::BTreeSet<String> {
    let form = parsed(source);
    crate::lower::collect_free_symbols(&form, aliases)
        .unwrap_or_else(|d| panic!("{}", d.render("free", source)))
}

fn sample_enum_aliases() -> crate::lower::TypeAliases {
    let mut aliases = crate::lower::TypeAliases::new();
    aliases.insert_test_enum(
        "Status",
        &[("Ok", None), ("Err", Some(crate::ir::HintNode::Text))],
    );
    aliases
}

#[test]
fn given_permissive_lowering_when_locals_bound_across_forms_then_excluded_and_free_collected() {
    let source = r#"(fn [x (tuple t1 t2) {:keys [k1 k2] :extra ex}]
      (let [a (helper_a x t1)
            (tuple b1 b2) (helper_b t2 k1)
            {:keys [r1]} (helper_c k2 ex)]
        (loop [i 0 (tuple acc _) (tuple a b1)]
          (if (> i 0)
            (recur (- i 1) (tuple (helper_d acc r1) b2))
            (let [m (match (helper_e i)
                      (some v) (helper_f v)
                      [h & t] (helper_g h t)
                      {:keys [m1]} (helper_h m1)
                      _ (helper_i))]
              (recover (helper_j m)
                err_val (helper_k err_val)))))))"#;
    let found = free_syms(source, &crate::lower::TypeAliases::new());
    let expected: std::collections::BTreeSet<String> = [
        "-", ">", "helper_a", "helper_b", "helper_c", "helper_d", "helper_e", "helper_f",
        "helper_g", "helper_h", "helper_i", "helper_j", "helper_k",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(found, expected);
}

#[test]
fn given_permissive_lowering_when_prelude_defdata_and_syntax_literals_appear_then_excluded() {
    let aliases = sample_enum_aliases();
    let pos = crate::Pos { line: 1, col: 1 };
    let sym = |name: &str, origin: crate::syntax::SymbolOrigin| {
        let mut node =
            crate::Syntax::new(crate::SyntaxKind::Symbol(std::sync::Arc::from(name)), pos);
        node.origin = origin;
        node
    };
    let form = crate::Syntax::new(
        crate::SyntaxKind::List(vec![
            sym("fn", crate::syntax::SymbolOrigin::User),
            crate::Syntax::new(
                crate::SyntaxKind::Vector(vec![sym("x", crate::syntax::SymbolOrigin::User)]),
                pos,
            ),
            crate::Syntax::new(
                crate::SyntaxKind::List(vec![
                    sym("prelude_helper", crate::syntax::SymbolOrigin::Prelude),
                    sym("user_helper", crate::syntax::SymbolOrigin::User),
                    sym("x", crate::syntax::SymbolOrigin::User),
                ]),
                pos,
            ),
        ]),
        pos,
    );
    let prelude_found = crate::lower::collect_free_symbols(&form, &aliases).expect("permissive");
    assert_eq!(
        prelude_found,
        std::collections::BTreeSet::from(["user_helper".to_string()])
    );

    let source = r#"(fn [x]
      (let [a Status/Ok
            b (Status/Err x)
            c Status/Err
            d (syntax/text (unseen_in_text unseen_arg))
            e (syntax/line unseen_in_line)]
        (use_all a b c d e ExternalEnum/Tag)))"#;
    let found = free_syms(source, &aliases);
    let expected: std::collections::BTreeSet<String> = ["ExternalEnum/Tag", "use_all"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn given_permissive_lowering_when_unknown_type_hints_appear_then_succeeds() {
    let source = r#"(fn ^MyReturn
      [^MyType a
       ^(list MyType) b
       ^(option MyType) c
       ^(map MyKey MyVal) d
       ^(set MyKey) e
       ^{:x MyType :y (list OtherType)} f
       ^(open {:z MyType}) g
       ^(tuple MyType OtherType) h]
      (let [inner (fn ^InnerRet [^InnerArg y] (inner_helper y))]
        (outer_helper a b c d e f g h inner)))"#;
    let found = free_syms(source, &crate::lower::TypeAliases::new());
    let expected: std::collections::BTreeSet<String> = ["inner_helper", "outer_helper"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn given_permissive_lowering_when_unknown_external_enum_patterns_appear_then_binds_payload_locals()
{
    let aliases = sample_enum_aliases();
    let source = r#"(fn [x]
      (recover
        (match x
          Status/Ok (from_ok)
          (Status/Err msg) (from_status_err msg)
          ExternalEnum/Unit (from_ext_unit)
          (ExternalEnum/Wrap v) (from_ext_wrap v)
          (ExternalEnum/Pair [a {:keys [b]}]) (from_ext_pair a b))
        ExternalErr/Timeout (on_timeout)
        (ExternalErr/Detail detail) (on_detail detail)))"#;
    let found = free_syms(source, &aliases);
    let expected: std::collections::BTreeSet<String> = [
        "from_ext_pair",
        "from_ext_unit",
        "from_ext_wrap",
        "from_ok",
        "from_status_err",
        "on_detail",
        "on_timeout",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(found, expected);

    let bad_in_scope = parsed("(fn [x] (match x Status/Bogus 1))");
    assert!(
        crate::lower::collect_free_symbols(&bad_in_scope, &aliases).is_err(),
        "known in-scope defdata enum should still reject unknown tags"
    );
}

#[test]
fn given_strict_lowering_when_unknown_hint_or_variant_pattern_appears_then_still_rejected() {
    let aliases = crate::lower::TypeAliases::new();
    for source in [
        "(fn [^MyType x] x)",
        "(fn [^(list MyType) x] x)",
        "(fn [x] (match x ExternalEnum/Unit 1))",
        "(fn [x] (recover x (ExternalErr/Detail d) d))",
    ] {
        let form = parsed(source);
        assert!(
            crate::lower::lower_form_to_ir(&form, &aliases, crate::lower::Reservation::none(),)
                .is_err(),
            "expected strict lowering to reject `{source}`"
        );
    }
}

#[test]
fn given_multi_expression_fn_let_and_loop_under_bare_dialect_when_called_then_evaluates_in_order_and_returns_last(
) {
    use crate::{declare_with, Dialect, Limits, DEFAULT_FUEL};

    let dialect = Dialect::new();
    let limits = Limits::unbounded(DEFAULT_FUEL);

    let f_top = declare_with(&dialect, "f_top", r#"(fn [x] "ignored" (+ x 1) (* x 2))"#).unwrap();
    assert_eq!(
        f_top.call(&[Value::Int(7)], &limits).result.unwrap(),
        Value::Int(14)
    );

    let f_hint = declare_with(
        &dialect,
        "f_hint",
        r#"(fn ^int [^int x] true (+ x 1) (+ x 10))"#,
    )
    .unwrap();
    assert_eq!(
        f_hint.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::Int(15)
    );

    let f_inner = declare_with(
        &dialect,
        "f_inner",
        r#"(fn [x]
             (let [g (fn [(tuple a b)] "side" (+ a b) (* a b))]
               "before"
               (g (tuple x (+ x 1)))))"#,
    )
    .unwrap();
    assert_eq!(
        f_inner.call(&[Value::Int(3)], &limits).result.unwrap(),
        Value::Int(12)
    );

    let f_let = declare_with(
        &dialect,
        "f_let",
        r#"(fn [x]
             (let [a (+ x 1)]
               "discard-text"
               (+ a 100)
               (let []
                 false
                 (* a 3))))"#,
    )
    .unwrap();
    assert_eq!(
        f_let.call(&[Value::Int(4)], &limits).result.unwrap(),
        Value::Int(15)
    );

    let f_loop = declare_with(
        &dialect,
        "f_loop",
        r#"(fn [n]
             (loop [i 0 acc 0]
               "step"
               (+ i acc)
               (if (>= i n)
                 acc
                 (recur (+ i 1) (+ acc i)))))"#,
    )
    .unwrap();
    assert_eq!(
        f_loop.call(&[Value::Int(5)], &limits).result.unwrap(),
        Value::Int(10)
    );
}

#[test]
fn given_recur_in_non_final_body_expression_when_compiled_then_refused_as_non_tail() {
    for (name, source) in [
        ("fn_non_tail_recur", "(fn [n] (recur (- n 1)) n)"),
        (
            "let_non_tail_recur",
            "(fn [n] (loop [i n] (let [j (- i 1)] (recur j) j)))",
        ),
        (
            "loop_non_tail_recur",
            "(fn [n] (loop [i n] (if (> i 0) (recur (- i 1)) 0) i))",
        ),
    ] {
        let err = refused(name, source);
        assert!(
            err.contains("tail position"),
            "expected tail-position error for `{source}`, got: {err}"
        );
    }
}

#[test]
fn given_empty_body_in_fn_let_or_loop_when_lowered_then_refused() {
    let err_fn = refused("f", "(fn [x])");
    assert!(
        err_fn.contains("fn takes a parameter vector and at least one body form"),
        "{err_fn}"
    );

    let err_inner_fn = refused("f", "(fn [x] (fn [y]))");
    assert!(
        err_inner_fn.contains("fn takes a parameter vector and at least one body form"),
        "{err_inner_fn}"
    );

    let err_let = refused("f", "(fn [] (let [x 1]))");
    assert!(
        err_let.contains("let takes a binding vector and at least one body form"),
        "{err_let}"
    );

    let err_loop = refused("f", "(fn [] (loop [x 1]))");
    assert!(
        err_loop.contains("loop takes a binding vector and at least one body form"),
        "{err_loop}"
    );
}

#[test]
fn given_io_commands_in_multi_expression_fn_let_and_loop_when_stepped_then_commands_run_in_order() {
    use crate::{
        declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, Journal,
        StepResult, DEFAULT_FUEL,
    };

    let dialect = Dialect::new().command(CommandSig::new(
        "emit",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Int),
    ));

    let run_to_done = |name: &str, source: &str, args: &[Value]| -> (Vec<String>, Value) {
        let f = declare_with(&dialect, name, source).unwrap();
        let mut journal = Journal::new();
        let mut seen = Vec::new();
        loop {
            let step = f.step(args, &journal, &ChainLimits::unbounded(DEFAULT_FUEL));
            match step.result.unwrap() {
                StepResult::Done(v) => return (seen, v),
                StepResult::Command { command, .. } => {
                    let Value::Text(tag) = &command.args[0] else {
                        panic!("expected text arg, got {:?}", command.args);
                    };
                    seen.push(tag.to_string());
                    let next_id = seen.len() as i64;
                    journal.push(command.name, command.args, Value::Int(next_id));
                }
                StepResult::Pipe { .. } => unreachable!(),
            }
        }
    };

    let (seen_fn, val_fn) = run_to_done(
        "io_fn",
        r#"(fn [x] (emit "fn-1") (emit "fn-2") (+ x 10))"#,
        &[Value::Int(5)],
    );
    assert_eq!(seen_fn, vec!["fn-1", "fn-2"]);
    assert_eq!(val_fn, Value::Int(15));

    let (seen_let, val_let) = run_to_done(
        "io_let",
        r#"(fn [x] (let [y (+ x 1)] (emit "let-1") (emit "let-2") (* y 2)))"#,
        &[Value::Int(3)],
    );
    assert_eq!(seen_let, vec!["let-1", "let-2"]);
    assert_eq!(val_let, Value::Int(8));

    let (seen_loop, val_loop) = run_to_done(
        "io_loop",
        r#"(fn [n]
             (loop [i 0]
               (emit (if (= i 0) "loop-0" "loop-1"))
               (if (>= i n)
                 (emit "loop-done")
                 (recur (+ i 1)))))"#,
        &[Value::Int(1)],
    );
    assert_eq!(seen_loop, vec!["loop-0", "loop-1", "loop-done"]);
    assert_eq!(val_loop, Value::Int(3));
}

#[cfg(feature = "modules")]
#[test]
fn given_defn_with_multi_expression_body_when_compiled_and_called_then_runs_all_expressions() {
    use crate::{declare_module, Dialect, Limits, DEFAULT_FUEL};

    let dialect = Dialect::new().with_module_prelude();
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let m = declare_module(
        &dialect,
        "multi_defn",
        r#"(defn double_after [x]
             "ignored"
             (+ x 1)
             (* x 2))
           (defn hinted ^int [^int x]
             true
             (+ x 10))"#,
    )
    .unwrap();
    assert_eq!(
        m.get("double_after")
            .unwrap()
            .call(&[Value::Int(6)], &limits)
            .result
            .unwrap(),
        Value::Int(12)
    );
    assert_eq!(
        m.get("hinted")
            .unwrap()
            .call(&[Value::Int(6)], &limits)
            .result
            .unwrap(),
        Value::Int(16)
    );
    assert!(
        declare_module(&dialect, "empty_defn", "(defn empty [x])").is_err(),
        "defn with zero body forms must still be refused"
    );
}

#[test]
fn given_when_let_with_multi_expression_body_when_called_then_runs_all_expressions() {
    use crate::{declare_with, Dialect, Limits, DEFAULT_FUEL};

    let dialect = Dialect::new().with_core_prelude();
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let f = declare_with(
        &dialect,
        "wl",
        r#"(fn [opt]
             (when-let [v opt]
               "ignored"
               (+ v 1)
               (* v 3)))"#,
    )
    .unwrap();
    assert_eq!(
        f.call(&[Value::some(Value::Int(5))], &limits)
            .result
            .unwrap(),
        Value::some(Value::Int(15))
    );
    assert_eq!(
        f.call(&[Value::nil()], &limits).result.unwrap(),
        Value::nil()
    );
}

#[test]
fn given_empty_record_expr_and_type_annotations_when_declared_and_called_then_accepted() {
    use crate::{declare, BoundaryType, Limits, DEFAULT_FUEL};
    use std::collections::BTreeMap;

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let make_empty = declare("make_empty", "(fn ^ {} [] {})").expect("empty record expr and ret");
    assert_eq!(
        make_empty.signature().ret,
        BoundaryType::record(BTreeMap::new())
    );
    assert_eq!(
        make_empty.call(&[], &limits).result.unwrap(),
        Value::record(BTreeMap::new())
    );

    let id_closed = declare("id_closed", "(fn ^ {} [^ {} r] r)").expect("empty record param");
    assert_eq!(
        id_closed.signature().params,
        vec![BoundaryType::record(BTreeMap::new())]
    );
    assert_eq!(
        id_closed
            .call(&[Value::record(BTreeMap::new())], &limits)
            .result
            .unwrap(),
        Value::record(BTreeMap::new())
    );

    let accept_open =
        declare("accept_open", "(fn ^int [^(open {}) _r] 1)").expect("empty open record param");
    assert_eq!(
        accept_open.signature().params,
        vec![BoundaryType::open_record(BTreeMap::new())]
    );
    assert_eq!(
        accept_open
            .call(&[Value::record(BTreeMap::new())], &limits)
            .result
            .unwrap(),
        Value::Int(1)
    );
    let mut non_empty = BTreeMap::new();
    non_empty.insert(std::sync::Arc::from("a"), Value::Int(1));
    assert_eq!(
        accept_open
            .call(&[Value::record(non_empty)], &limits)
            .result
            .unwrap(),
        Value::Int(1)
    );
}

#[test]
fn given_empty_record_command_types_when_declared_and_stepped_then_accepted() {
    use crate::{
        declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, IoCache,
        Journal, StepResult, DEFAULT_FUEL,
    };
    use std::collections::BTreeMap;

    let dialect = Dialect::new()
        .command(CommandSig::new(
            "emit-any",
            vec![CommandType::any_record()],
            CommandType::record(BTreeMap::new()),
        ))
        .command(CommandSig::new(
            "emit-exact",
            vec![CommandType::record(BTreeMap::new())],
            CommandType::Scalar(BoundaryType::Int),
        ));
    let f = declare_with(
        &dialect,
        "use_empty_cmds",
        "(fn [] (let [r (emit-any {})] (emit-exact r)))",
    )
    .expect("declare empty record commands");
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let step1 = f.step_cached(&[], &journal, &mut cache, &limits);
    match step1.result.unwrap() {
        StepResult::Command { command, .. } => {
            assert_eq!(command.name, "emit-any");
            assert_eq!(command.args, vec![Value::record(BTreeMap::new())]);
            journal.push("emit-any", command.args, Value::record(BTreeMap::new()));
        }
        other => panic!("expected emit-any command, got {other:?}"),
    }
    let journal = Journal::from_text(&journal.to_text()).expect("journal round-trip");
    let mut cache = IoCache::from_text(&cache.to_text()).expect("cache round-trip");
    let step2 = f.step_cached(&[], &journal, &mut cache, &limits);
    match step2.result.unwrap() {
        StepResult::Command { command, .. } => {
            assert_eq!(command.name, "emit-exact");
            assert_eq!(command.args, vec![Value::record(BTreeMap::new())]);
        }
        other => panic!("expected emit-exact command, got {other:?}"),
    }
}

#[test]
fn given_hmap_expressions_when_declared_and_called_then_maps_built_and_odd_arity_refused() {
    use crate::{declare, Key, Limits, DEFAULT_FUEL};

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let empty_m = declare("empty_m", "(fn ^(map text int) [] (hmap))").expect("empty hmap");
    assert_eq!(empty_m.call(&[], &limits).result.unwrap(), Value::map([]));

    let str_m = declare("str_m", r#"(fn [] (hmap "a" 1 "b" 2))"#).expect("string-keyed hmap");
    assert_eq!(
        str_m.call(&[], &limits).result.unwrap(),
        Value::map([
            (Key::Text(std::sync::Arc::from("a")), Value::Int(1)),
            (Key::Text(std::sync::Arc::from("b")), Value::Int(2)),
        ])
    );

    let int_m = declare("int_m", r#"(fn [] (hmap 1 "one"))"#).expect("int-keyed hmap");
    assert_eq!(
        int_m.call(&[], &limits).result.unwrap(),
        Value::map([(Key::Int(1), Value::text("one"))])
    );

    let dyn_m = declare("dyn_m", "(fn [^text k ^int v] (hmap k v))").expect("dynamic hmap");
    assert_eq!(
        dyn_m
            .call(&[Value::text("k"), Value::Int(9)], &limits)
            .result
            .unwrap(),
        Value::map([(Key::Text(std::sync::Arc::from("k")), Value::Int(9))])
    );

    assert!(
        declare("odd1", r#"(fn [] (hmap "a"))"#).is_err(),
        "odd-arity hmap must be refused"
    );
    assert!(
        declare("odd3", r#"(fn [] (hmap "a" 1 "b"))"#).is_err(),
        "odd-arity hmap with 3 args must be refused"
    );
}

#[test]
fn given_legacy_brace_map_literals_when_declared_then_refused_with_diagnostic() {
    use crate::declare;

    for (name, src) in [
        ("str_key", r#"(fn [] {"a" 1})"#),
        ("int_key", r#"(fn [] {1 "x"})"#),
        ("var_key", r#"(fn [^text k ^int v] {k v})"#),
    ] {
        let err = declare(name, src).expect_err(&format!("{name} must be refused"));
        assert!(
            err.message.contains("hmap") || err.message.contains("keyword"),
            "unexpected diagnostic for {name}: {}",
            err.message
        );
    }
}

#[test]
fn given_v2_list_and_tuple_expressions_when_declared_and_called_then_built_and_displayed() {
    use crate::{declare, BoundaryType, Limits, DEFAULT_FUEL};

    let limits = Limits::unbounded(DEFAULT_FUEL);

    let empty_l = declare("empty_l", "(fn ^(list int) [] [])").expect("empty list []");
    assert_eq!(
        empty_l.signature().ret,
        BoundaryType::list(BoundaryType::Int)
    );
    let empty_val = empty_l.call(&[], &limits).result.unwrap();
    assert_eq!(empty_val, Value::list(vec![]));
    assert_eq!(empty_val.to_string(), "[]");

    let nums = declare("nums", "(fn [] [1 2 3])").expect("list literal [1 2 3]");
    let nums_val = nums.call(&[], &limits).result.unwrap();
    assert_eq!(
        nums_val,
        Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)])
    );
    assert_eq!(nums_val.to_string(), "[1 2 3]");

    let single = declare("single", "(fn [] [42])").expect("single-element list [42]");
    assert_eq!(
        single.call(&[], &limits).result.unwrap(),
        Value::list(vec![Value::Int(42)])
    );

    let pair = declare(
        "pair",
        r#"(fn ^(tuple int text) [^int a ^text b] (tuple a b))"#,
    )
    .expect("tuple expr and ^(tuple ...) type");
    assert_eq!(
        pair.signature().ret,
        BoundaryType::tuple(vec![BoundaryType::Int, BoundaryType::Text])
    );
    let pair_val = pair
        .call(&[Value::Int(7), Value::text("ok")], &limits)
        .result
        .unwrap();
    assert_eq!(
        pair_val,
        Value::tuple(vec![Value::Int(7), Value::text("ok")])
    );
    assert_eq!(pair_val.to_string(), "(tuple 7 \"ok\")");
}

#[test]
fn given_v2_list_and_tuple_patterns_with_as_when_matched_then_destructure_and_check_exhaustiveness()
{
    use crate::{declare, Limits, DEFAULT_FUEL};

    let limits = Limits::unbounded(DEFAULT_FUEL);

    let list_match = declare(
        "list_match",
        "(fn [^(list int) xs]
           (match xs
             [] 0
             [a] a
             [a b :as pair] (+ (+ a b) (fold (fn [_ acc] (+ acc 1)) 0 pair))
             [a b & rest :as whole] (+ (+ a b) (+ (fold (fn [_ acc] (+ acc 1)) 0 rest) (fold (fn [_ acc] (+ acc 1)) 0 whole)))))",
    )
    .expect("v2 list patterns with :as and & rest");
    assert_eq!(
        list_match
            .call(&[Value::list(vec![])], &limits)
            .result
            .unwrap(),
        Value::Int(0)
    );
    assert_eq!(
        list_match
            .call(&[Value::list(vec![Value::Int(9)])], &limits)
            .result
            .unwrap(),
        Value::Int(9)
    );
    assert_eq!(
        list_match
            .call(&[Value::list(vec![Value::Int(2), Value::Int(3)])], &limits)
            .result
            .unwrap(),
        Value::Int(7)
    );
    assert_eq!(
        list_match
            .call(
                &[Value::list(vec![
                    Value::Int(2),
                    Value::Int(3),
                    Value::Int(4),
                    Value::Int(5),
                ])],
                &limits,
            )
            .result
            .unwrap(),
        Value::Int(11)
    );

    let tuple_destr = declare(
        "tuple_destr",
        "(fn [^(tuple int int) (tuple a b :as w)]
           (let [(tuple x y) w]
             (+ (+ a b) (+ x y))))",
    )
    .expect("tuple pattern in fn and let with :as");
    assert_eq!(
        tuple_destr
            .call(&[Value::tuple(vec![Value::Int(3), Value::Int(4)])], &limits)
            .result
            .unwrap(),
        Value::Int(14)
    );

    let non_exhaustive = declare(
        "non_exh",
        "(fn [^(list int) xs]
           (match xs
             [] 0
             [a] a))",
    );
    assert!(
        non_exhaustive.is_err(),
        "list match missing 2+ elements must be non-exhaustive"
    );
}

#[test]
fn given_legacy_list_and_tuple_syntax_when_declared_then_refused_with_diagnostic() {
    use crate::declare;

    for (name, src) in [
        ("quoted_list_expr", "(fn [] '(1 2))"),
        ("quoted_empty_expr", "(fn ^(list int) [] '())"),
        ("bracket_tuple_type", "(fn ^[int text] [] (tuple 1 \"a\"))"),
        (
            "quoted_empty_pat",
            "(fn [^(list int) xs] (match xs '() 0 _ 1))",
        ),
        (
            "cons_pat",
            "(fn [^(list int) xs] (match xs (cons h _t) h _ 0))",
        ),
        ("unary_tuple_expr", "(fn [] (tuple 1))"),
        ("empty_tuple_expr", "(fn [] (tuple))"),
        ("unary_tuple_pat", "(fn [x] (match x (tuple a) a))"),
        ("unary_tuple_type", "(fn ^(tuple int) [x] x)"),
        (
            "rest_without_head",
            "(fn [^(list int) xs] (match xs [& rest] (car rest)))",
        ),
        ("meta_quoted_list", "(syntax/meta {:tags '(1 2)} (fn [] 1))"),
    ] {
        assert!(declare(name, src).is_err(), "{name} must be refused");
    }
}
