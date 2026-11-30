use crate::compile;

fn sig(name: &str, source: &str) -> String {
    match compile(name, source) {
        Ok(c) => c.signature.to_string(),
        Err(d) => panic!("{}", d.render(name, source)),
    }
}

fn refused(name: &str, source: &str) -> String {
    match compile(name, source) {
        Ok(c) => panic!("`{source}` was accepted as {}", c.signature),
        Err(d) => d.render(name, source),
    }
}

#[test]
fn given_the_tier_example_when_inferred_then_it_is_int_to_text() {
    let s = sig(
        "tier",
        r#"(fn [score]
             (cond (>= score 90) "gold"
                   (>= score 50) "silver"
                   :else         "bronze"))"#,
    );
    assert_eq!(s, "(int) -> text");
}

#[test]
fn given_the_bmi_example_when_inferred_then_a_float_literal_decides_float() {
    let s = sig("bmi", "(fn [kg cm] (let [m (/ cm 100.0)] (/ kg (* m m))))");
    assert_eq!(s, "(float, float) -> float");
}

#[test]
fn given_the_dashify_example_when_inferred_then_it_is_text_to_text() {
    let s = sig(
        "dashify",
        r"(fn [s] (str (map (fn [c] (if (= c \space) \- c)) (chars s))))",
    );
    assert_eq!(s, "(text) -> text");
}

#[test]
fn given_the_ratio_example_with_hints_when_inferred_then_it_is_int_int_to_float() {
    let s = sig(
        "ratio",
        "(fn ^float [^int a ^int b] (/ (to_float a) (to_float b)))",
    );
    assert_eq!(s, "(int, int) -> float");
}

#[test]
fn given_the_nick_example_when_inferred_then_the_result_is_an_optional_text() {
    let s = sig(
        "nick",
        r#"(fn [first last] (if (= last "") nil (str first "." last)))"#,
    );
    assert_eq!(s, "(text, text) -> text?");
}

#[test]
fn given_the_grade_example_when_inferred_then_a_map_literal_types_as_a_lookup() {
    let s = sig(
        "grade",
        r#"(fn [score] (get_or {90 "A" 80 "B" 70 "C"} (* 10 (/ score 10)) "F"))"#,
    );
    assert_eq!(s, "(int) -> text");
}

#[test]
fn given_the_stopword_example_when_inferred_then_a_set_literal_types_as_membership() {
    let s = sig("stopword", r##"(fn [w] (contains #{"a" "an" "the"} w))"##);
    assert_eq!(s, "(text) -> bool");
}

#[test]
fn given_the_adult_example_when_inferred_then_it_is_int_to_bool() {
    assert_eq!(sig("adult", "(fn [age] (>= age 18))"), "(int) -> bool");
}

#[test]
fn given_nothing_decides_between_int_and_float_when_inferred_then_int_is_the_default() {
    assert_eq!(sig("f", "(fn [x] (+ x x))"), "(int) -> int");
}

#[test]
fn given_a_float_operand_when_inferred_then_the_other_operand_is_a_float_too() {
    assert_eq!(sig("f", "(fn [x] (+ x 1.5))"), "(float) -> float");
}

#[test]
fn given_int_and_float_mixed_when_inferred_then_it_is_refused_and_to_float_is_the_way_out() {
    let text = refused("f", "(fn [x] (+ (+ x 1) 2.0))");
    assert!(text.contains("expected int, found float"), "{text}");
    assert_eq!(
        sig("f", "(fn [x] (+ (to_float (+ x 1)) 2.0))"),
        "(int) -> float"
    );
}

#[test]
fn given_ordering_on_text_when_inferred_then_it_is_accepted() {
    assert_eq!(sig("f", r#"(fn [s] (< s "m"))"#), "(text) -> bool");
}

#[test]
fn given_arithmetic_on_text_when_inferred_then_it_is_refused() {
    let text = refused("f", r#"(fn [] (+ "a" "b"))"#);
    assert!(text.contains("expected int or float, found text"), "{text}");
}

#[test]
fn given_a_function_that_returns_its_parameter_when_declared_then_the_open_type_is_refused() {
    let text = refused("id", "(fn [x] x)");
    assert!(text.contains("parameter `x` has an open type"), "{text}");
}

#[test]
fn given_a_char_parameter_when_declared_then_it_is_not_a_boundary_type() {
    let text = refused("f", r"(fn [c] (= c \a))");
    assert!(
        text.contains("parameter `c` has type char, which is not a boundary type"),
        "{text}"
    );
}

#[test]
fn given_a_list_result_when_declared_then_it_is_not_a_boundary_type() {
    let text = refused("f", "(fn [s] (chars s))");
    assert!(
        text.contains("the result has type (list char), which is not a boundary type"),
        "{text}"
    );
}

#[test]
fn given_a_map_or_set_result_when_declared_then_it_is_not_a_boundary_type() {
    let map = refused("f", "(fn [x] {1 x})");
    assert!(
        map.contains("which is not a boundary type") || map.contains("open type"),
        "{map}"
    );
    let set = refused("f", "(fn [] #{1 2})");
    assert!(
        set.contains("the result has type (set int), which is not a boundary type"),
        "{set}"
    );
}

#[test]
fn given_a_map_keyed_by_a_list_when_declared_then_it_is_refused() {
    let text = refused("f", "(fn [x] (get_or {(chars x) 1} (chars x) 0))");
    assert!(
        text.contains("map keys must be int, text, bool or char, found (list char)"),
        "{text}"
    );
}

#[test]
fn given_a_set_of_lists_when_declared_then_it_is_refused() {
    let text = refused("f", "(fn [x] (contains #{(chars x)} (chars x)))");
    assert!(
        text.contains("set members must be int, text, bool or char, found (list char)"),
        "{text}"
    );
}

#[test]
fn given_nil_where_a_plain_value_is_required_when_declared_then_it_is_a_type_error() {
    let text = refused("f", "(fn [x] (+ x nil))");
    assert!(text.contains("found (option"), "{text}");
}

#[test]
fn given_an_if_with_int_and_text_branches_when_declared_then_it_is_a_type_error() {
    let text = refused("f", r#"(fn [x] (if x 1 "a"))"#);
    assert!(text.contains("expected int, found text"), "{text}");
}

#[test]
fn given_match_on_an_option_when_declared_then_both_arms_are_required() {
    assert_eq!(
        sig(
            "f",
            r#"(fn [s] (match (car (chars s)) nil "empty" (some _) "full"))"#
        ),
        "(text) -> text"
    );
    let text = refused("f", r#"(fn [s] (match (car (chars s)) nil "empty"))"#);
    assert!(text.contains("match is not exhaustive"), "{text}");
}

#[test]
fn given_is_nil_when_declared_then_it_takes_an_option_and_returns_bool() {
    assert_eq!(
        sig("f", "(fn [s] (is_nil (car (chars s))))"),
        "(text) -> bool"
    );
}

#[test]
fn given_a_hint_that_contradicts_the_body_when_declared_then_the_error_names_both() {
    let text = refused("f", "(fn [^text x] (+ x 1))");
    assert!(
        text.contains("`x` is hinted ^text but is used as int"),
        "{text}"
    );
    let text = refused("f", "(fn ^text [x] (+ x 1))");
    assert!(
        text.contains("the result is hinted ^text but the body returns int"),
        "{text}"
    );
}

#[test]
fn given_a_hint_pins_an_open_parameter_when_declared_then_the_signature_closes() {
    assert_eq!(sig("f", "(fn [^int x] (= x x))"), "(int) -> bool");
}

#[test]
fn given_clojure_spellings_when_declared_then_the_error_names_the_klisp_one() {
    let text = refused("f", "(fn [x] (to-float x))");
    assert!(text.contains("did you mean `to_float`"), "{text}");
    let text = refused("f", "(fn [x] (nil? x))");
    assert!(text.contains("did you mean `is_nil`"), "{text}");
    let text = refused("f", "(fn [x] (contains? #{1} x))");
    assert!(text.contains("did you mean `contains`"), "{text}");
    let text = refused("f", "(fn [x] (defn g [y] y))");
    assert!(
        text.contains("declare a function with `(fn [params] body)`"),
        "{text}"
    );
}

#[test]
fn given_a_wrong_argument_type_to_a_built_in_when_declared_then_the_argument_is_blamed() {
    let text = refused("f", r#"(fn [x] (to_float "a"))"#);
    assert!(
        text.contains("line 1, col 19: expected int, found text"),
        "{text}"
    );
}

#[test]
fn given_equality_on_functions_when_declared_then_it_is_refused() {
    let text = refused("f", "(fn [x] (= (fn [y] (+ y x)) (fn [z] z)))");
    assert!(text.contains("cannot be compared"), "{text}");
}

#[test]
fn tuple_typing_inferred_type_and_boundary_rejection() {
    let c = crate::compile_core("f", r#"(fn [] [1 "a"])"#).unwrap();
    assert_eq!(c.inferred.ret.to_string(), "(tuple int text)");
    let text = refused("f", r#"(fn [] [1 "a"])"#);
    assert!(
        text.contains("the result has type (tuple int text), which is not a boundary type"),
        "{text}"
    );
}

#[test]
fn tuple_typing_fst_snd_and_let_destructuring() {
    assert_eq!(
        sig("f", r#"(fn [x] (let [p [x "tag"]] (+ (fst p) 1)))"#),
        "(int) -> int"
    );
    assert_eq!(
        sig("f", r#"(fn [^int x] (let [p [x "tag"]] (snd p)))"#),
        "(int) -> text"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [x] (let [[a b c] [(+ x 1) "hi" true]] (if c a 0)))"#
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [x] (let [[a [b c]] [(+ x 1) ["ok" true]]] (if c b "no")))"#
        ),
        "(int) -> text"
    );
}

#[test]
fn tuple_typing_arity_mismatch_and_fst_on_triple_refused() {
    let text = refused("f", r#"(fn [b] (if b (fst [1 2]) (fst [1 2 3])))"#);
    assert!(
        text.contains("expected (tuple _ _), found (tuple int int int)"),
        "{text}"
    );
    let text2 = refused("f", "(fn [x] (let [[a b] [x 1 2]] a))");
    assert!(
        text2.contains("expected (tuple _ _), found (tuple _ int int)"),
        "{text2}"
    );
}

#[test]
fn tuple_typing_zero_and_one_element_vectors_refused() {
    let empty_expr = refused("f", "(fn [] [])");
    assert!(
        empty_expr.contains("a tuple needs at least 2 elements"),
        "{empty_expr}"
    );
    let one_expr = refused("f", "(fn [] [1])");
    assert!(
        one_expr.contains("a tuple needs at least 2 elements"),
        "{one_expr}"
    );
    let empty_pat = refused("f", "(fn [x] (let [[] [1 2]] x))");
    assert!(
        empty_pat.contains("a tuple pattern needs at least 2 elements"),
        "{empty_pat}"
    );
    let one_pat = refused("f", "(fn [x] (let [[a] [1 2]] a))");
    assert!(
        one_pat.contains("a tuple pattern needs at least 2 elements"),
        "{one_pat}"
    );
}

#[test]
fn tuple_typing_equatability_and_exhaustiveness() {
    assert_eq!(
        sig("f", r#"(fn [x] (= [x "a" [true 2]] [1 "a" [false 2]]))"#),
        "(int) -> bool"
    );
    let fn_in_tuple = refused("f", "(fn [x] (= [1 (fn [y] (+ y x))] [1 (fn [z] z)]))");
    assert!(
        fn_in_tuple.contains("cannot be compared with `=` or `!=`"),
        "{fn_in_tuple}"
    );
    #[cfg(feature = "io")]
    {
        let io_in_tuple = refused("f", "(fn [] (= [1 (io/done 2)] [1 (io/done 3)]))");
        assert!(
            io_in_tuple.contains("cannot be compared with `=` or `!=`"),
            "{io_in_tuple}"
        );
    }
    assert_eq!(
        sig(
            "f",
            r#"(fn [x] (match [x "ok"] [a b] (if (> a 0) b "none")))"#
        ),
        "(int) -> text"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [s] (match (car (chars s)) nil 0 (some c) (match [c 1] [a n] n)))"#
        ),
        "(text) -> int"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [s] (match [(car (chars s)) 1] [nil n] 0 [(some _) n] n))"#,
        ),
        "(text) -> int"
    );
    let non_exh = refused("f", r#"(fn [x] (match [x "a"] [1 b] b))"#);
    assert!(non_exh.contains("match is not exhaustive"), "{non_exh}");
}

#[cfg(feature = "io")]
fn io_dialect() -> crate::Dialect {
    use crate::{BoundaryType, CommandSig, CommandType, Dialect};
    Dialect::new()
        .command(CommandSig::new(
            "fetch",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Text),
        ))
        .command(CommandSig::new(
            "get_balance",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ))
}

#[cfg(feature = "io")]
fn io_sig(name: &str, source: &str) -> String {
    let d = io_dialect();
    match crate::compile_with(&d, name, source) {
        Ok(c) => c.signature.to_string(),
        Err(diag) => panic!("{}", diag.render(name, source)),
    }
}

#[cfg(feature = "io")]
fn io_refused(name: &str, source: &str) -> String {
    let d = io_dialect();
    match crate::compile_with(&d, name, source) {
        Ok(c) => panic!("`{source}` was accepted as {}", c.signature),
        Err(diag) => diag.render(name, source),
    }
}

#[cfg(feature = "io")]
#[test]
fn io_await_typing_infers_bang_and_io_await_and_lifts_non_io_return() {
    assert_eq!(
        io_sig("f", "(fn ^(io _) [x] (! (fetch x)))"),
        "(int) -> (io text)"
    );
    assert_eq!(
        io_sig("f", "(fn ^(io _) [x] (io/await (fetch x)))"),
        "(int) -> (io text)"
    );
    assert_eq!(
        io_sig("f", "(fn ^(io _) [x] (+ (! (get_balance x)) 1))"),
        "(int) -> (io int)"
    );
    assert_eq!(
        io_sig("f", "(fn ^(io _) [x] (+ (io/await (get_balance x)) 1))"),
        "(int) -> (io int)"
    );
    assert_eq!(io_sig("f", "(fn ^(io _) [x] (+ x 1))"), "(int) -> (io int)");
    assert_eq!(
        io_sig(
            "f",
            "(fn ^(io _) [a b]
               (let [xs (! (io/both (get_balance a) (get_balance b)))]
                 (fold (fn [x acc] (+ x acc)) 0 xs)))"
        ),
        "(int, int) -> (io int)"
    );
}

#[cfg(feature = "io")]
#[test]
fn io_await_typing_preserves_explicit_io_return_without_double_wrapping() {
    assert_eq!(
        io_sig("f", "(fn ^(io _) [x] (fetch x))"),
        "(int) -> (io text)"
    );
    assert_eq!(
        io_sig("f", "(fn ^(io _) [x] (io/done (+ x 1)))"),
        "(int) -> (io int)"
    );
    assert_eq!(
        io_sig("f", "(fn ^(io _) [x] (io/done (+ (! (get_balance x)) 1)))"),
        "(int) -> (io int)"
    );
}

#[cfg(feature = "io")]
#[test]
fn io_await_typing_allows_bang_inside_higher_order_closures_in_io_scope() {
    assert_eq!(
        io_sig(
            "f",
            "(fn ^(io _) [a b]
               (fold (fn [uid acc] (+ acc (! (get_balance uid))))
                     0
                     (cons a (cons b '()))))"
        ),
        "(int, int) -> (io int)"
    );
    assert_eq!(
        io_sig(
            "f",
            "(fn ^(io _) [x]
               (let [items (map (fn [id] (io/await (get_balance id))) (cons x '()))]
                 (match (car items) nil 0 (some v) v)))"
        ),
        "(int) -> (io int)"
    );
}

#[cfg(feature = "io")]
#[test]
fn io_await_typing_refuses_bang_and_io_await_outside_io_scope_and_non_io_arg() {
    let err_bang = io_refused("f", "(fn [x] (! (fetch x)))");
    assert!(
        err_bang.contains("`!` / `io/await` requires a function hinted `^(io _)`"),
        "{err_bang}"
    );
    let err_await = io_refused("f", "(fn [x] (io/await (fetch x)))");
    assert!(
        err_await.contains("`!` / `io/await` requires a function hinted `^(io _)`"),
        "{err_await}"
    );
    let err_closure = io_refused(
        "f",
        "(fn [x] (fold (fn [uid acc] (+ acc (! (get_balance uid)))) 0 (cons x '())))",
    );
    assert!(
        err_closure.contains("`!` / `io/await` requires a function hinted `^(io _)`"),
        "{err_closure}"
    );
    let err_non_io = io_refused("f", "(fn ^(io _) [x] (! (+ x 1)))");
    assert!(
        err_non_io.contains("expected (io _), found int"),
        "{err_non_io}"
    );
    #[cfg(feature = "modules")]
    {
        let mod_src = r#"
(def bad_helper (fn [x] (! (get_balance x))))
(def entry (fn ^(io _) [x] (bad_helper x)))
"#;
        let mod_err = crate::declare_module(&io_dialect(), "m", mod_src)
            .unwrap_err()
            .render("m", mod_src);
        assert!(
            mod_err.contains("`!` / `io/await` requires a function hinted `^(io _)`"),
            "{mod_err}"
        );
    }
}
