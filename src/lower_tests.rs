use crate::ast::Hint;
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
    assert_eq!(c.lambda.ret_hint, Some(Hint::Int));
    let hints: Vec<_> = c.lambda.params.iter().map(|p| p.hint).collect();
    assert_eq!(hints, vec![Some(Hint::Int), Some(Hint::Int)]);
}

#[test]
fn given_a_quoted_list_when_called_then_it_is_a_list_value() {
    let c = compiled("total", "(fn [] (fold + 0 '(1 2 3)))");
    assert_eq!(call(&c, vec![]), Value::Int(6));
}

#[test]
fn given_let_with_two_bindings_when_called_then_later_bindings_see_earlier_ones() {
    let c = compiled("f", "(fn [x] (let [a (* x 2) b (+ a 1)] (* b b)))");
    assert_eq!(call(&c, vec![Value::Int(2)]), Value::Int(25));
}

#[test]
fn given_a_match_with_list_patterns_when_called_then_it_recurses_by_its_own_name() {
    let c = compiled("len", "(fn [xs] (match xs '() 0 (cons _ t) (+ 1 (len t))))");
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
fn given_a_vector_in_expression_position_when_compiled_then_the_error_suggests_a_list() {
    let text = refused("f", "(fn [x] [1 2 3])");
    assert!(text.contains("write a list as '(...)"), "{text}");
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
    let text = refused("f", "(fn [^bogus x] x)");
    assert!(text.contains("^int, ^float, ^text or ^bool"), "{text}");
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
