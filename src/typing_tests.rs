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
fn given_a_map_or_set_result_when_declared_then_concrete_boundary_types_succeed_and_open_or_char_fail(
) {
    let map = refused("f", "(fn [x] {1 x})");
    assert!(map.contains("open type"), "{map}");
    assert_eq!(sig("f", "(fn [] {1 2})"), "() -> (map int int)");
    assert_eq!(sig("f", "(fn [] #{1 2})"), "() -> (set int)");
    let char_set = refused("f", r"(fn [] #{\a})");
    assert!(
        char_set.contains("the result has type (set char), which is not a boundary type"),
        "{char_set}"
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
fn tuple_typing_inferred_type_and_boundary_acceptance() {
    let c = crate::compile_core("f", r#"(fn [] [1 "a"])"#).unwrap();
    assert_eq!(c.inferred.ret.to_string(), "(tuple int text)");
    assert_eq!(sig("f", r#"(fn [] [1 "a"])"#), "() -> (tuple int text)");
    let text = refused("f", r"(fn [] [1 \a])");
    assert!(
        text.contains("the result has type (tuple int char), which is not a boundary type"),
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

#[cfg(feature = "pipe")]
fn pipe_dialect() -> crate::Dialect {
    use crate::{BoundaryType, CommandSig, CommandType};
    io_dialect().pipe_source(CommandSig::new(
        "sse_events",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Int),
    ))
}

#[cfg(feature = "pipe")]
fn pipe_sig(name: &str, source: &str) -> String {
    let d = pipe_dialect();
    match crate::compile_with(&d, name, source) {
        Ok(c) => c.signature.to_string(),
        Err(diag) => panic!("{}", diag.render(name, source)),
    }
}

#[cfg(feature = "pipe")]
fn pipe_core_ret(name: &str, source: &str) -> String {
    let d = pipe_dialect();
    match crate::compile_core_with(&d, name, source) {
        Ok(c) => c.inferred.ret.to_string(),
        Err(diag) => panic!("{}", diag.render(name, source)),
    }
}

#[cfg(feature = "pipe")]
fn pipe_refused(name: &str, source: &str) -> String {
    let d = pipe_dialect();
    match crate::compile_with(&d, name, source) {
        Ok(c) => panic!("`{source}` was accepted as {}", c.signature),
        Err(diag) => diag.render(name, source),
    }
}

#[cfg(feature = "pipe")]
#[test]
fn pipe_type_rules_sources_operators_and_terminals() {
    // Pure sources
    assert_eq!(
        pipe_core_ret("f", "(fn [x] (pipe/from_list (cons x '())))"),
        "(pipe _)"
    );
    assert_eq!(pipe_core_ret("f", "(fn [] (pipe/empty))"), "(pipe _)");
    assert_eq!(pipe_core_ret("f", "(fn [] (pipe/once 42))"), "(pipe int)");
    assert_eq!(
        pipe_core_ret("f", "(fn [n] (pipe/iterate n (fn [x] (+ x 1))))"),
        "(pipe int)"
    );
    assert_eq!(
        pipe_core_ret(
            "f",
            r#"(fn [n] (pipe/unfold n (fn [s] (if (< s 3) (some ["v" (+ s 1)]) nil))))"#
        ),
        "(pipe text)"
    );
    // Host pipe_source
    assert_eq!(
        pipe_core_ret("f", "(fn [url] (sse_events url))"),
        "(pipe int)"
    );
    // Pure operators
    assert_eq!(
        pipe_core_ret("f", "(fn [] (pipe/map (pipe/once 1) (fn [x] (> x 0))))"),
        "(pipe bool)"
    );
    assert_eq!(
        pipe_core_ret("f", "(fn [] (pipe/filter (pipe/once 1) (fn [x] (> x 0))))"),
        "(pipe int)"
    );
    assert_eq!(
        pipe_core_ret(
            "f",
            r#"(fn [] (pipe/filter_map (pipe/once 1) (fn [x] (if (> x 0) (some "pos") nil))))"#
        ),
        "(pipe text)"
    );
    assert_eq!(
        pipe_core_ret(
            "f",
            "(fn [] (pipe/flat_map (pipe/once 1) (fn [x] (pipe/once (+ x 1)))))"
        ),
        "(pipe int)"
    );
    assert_eq!(
        pipe_core_ret(
            "f",
            "(fn [] (pipe/scan (pipe/once 1) 0 (fn [acc x] (+ acc x))))"
        ),
        "(pipe int)"
    );
    assert_eq!(
        pipe_core_ret("f", "(fn [] (pipe/take (pipe/once 1) 5))"),
        "(pipe int)"
    );
    assert_eq!(
        pipe_core_ret("f", "(fn [] (pipe/drop (pipe/once 1) 2))"),
        "(pipe int)"
    );
    assert_eq!(
        pipe_core_ret(
            "f",
            "(fn [] (pipe/take_while (pipe/once 1) (fn [x] (< x 10))))"
        ),
        "(pipe int)"
    );
    assert_eq!(
        pipe_core_ret("f", "(fn [] (pipe/chunks (pipe/once 1) 3))"),
        "(pipe (list int))"
    );
    assert_eq!(
        pipe_core_ret(
            "f",
            "(fn [] (pipe/merge (cons (pipe/once 1) (cons (pipe/once 2) '()))))"
        ),
        "(pipe int)"
    );
    assert_eq!(
        pipe_core_ret("f", r#"(fn [] (pipe/zip (pipe/once 1) (pipe/once "a")))"#),
        "(pipe (tuple int text))"
    );
    assert_eq!(
        pipe_core_ret("f", r#"(fn [] (pipe/enumerate (pipe/once "a")))"#),
        "(pipe (tuple int text))"
    );
    // Time-based operators
    assert_eq!(
        pipe_core_ret("f", "(fn [] (pipe/chunks_timeout (pipe/once 1) 10 500))"),
        "(pipe (list int))"
    );
    assert_eq!(
        pipe_core_ret("f", "(fn [] (pipe/throttle (pipe/once 1) 100))"),
        "(pipe int)"
    );
    assert_eq!(
        pipe_core_ret("f", "(fn [] (pipe/debounce (pipe/once 1) 100))"),
        "(pipe int)"
    );
    assert_eq!(
        pipe_core_ret("f", "(fn [] (pipe/timeout (pipe/once 1) 100))"),
        "(pipe int)"
    );
    assert_eq!(
        pipe_core_ret("f", "(fn [] (pipe/delay_by (pipe/once 1) 100))"),
        "(pipe int)"
    );
    // Effectful operator & terminals
    assert_eq!(
        pipe_core_ret(
            "f",
            "(fn [] (pipe/eval_map (pipe/once 1) (fn [id] (fetch id))))"
        ),
        "(pipe text)"
    );
    assert_eq!(
        pipe_sig(
            "f",
            "(fn ^(io _) [n]
               (let [p (pipe/take (pipe/iterate n (fn [x] (+ x 1))) 5)
                     [sum cnt] (! (pipe/fold p [0 0] (fn [acc x] (let [[s c] acc] [(+ s x) (+ c 1)]))))]
                 (+ sum cnt)))"
        ),
        "(int) -> (io int)"
    );
    assert_eq!(
        pipe_sig(
            "f",
            "(fn ^(io _) [n]
               (let [xs (! (pipe/collect (pipe/once (+ n 1))))]
                 (fold (fn [x acc] (+ x acc)) 0 xs)))"
        ),
        "(int) -> (io int)"
    );
    assert_eq!(
        pipe_sig("f", "(fn ^(io _) [url] (! (pipe/first (sse_events url))))"),
        "(text) -> (io int?)"
    );
    assert_eq!(
        pipe_sig("f", "(fn ^(io _) [url] (! (pipe/count (sse_events url))))"),
        "(text) -> (io int)"
    );
    assert_eq!(
        pipe_sig(
            "f",
            "(fn ^(io _) [n]
               (pipe/for_each (pipe/once (+ n 1)) (fn [id] (fetch id))))"
        ),
        "(int) -> (io int)"
    );
}

#[cfg(feature = "pipe")]
#[test]
fn pipe_type_rules_equatability_and_boundary_support() {
    let eq_err = pipe_refused("f", "(fn [] (= (pipe/once 1) (pipe/once 1)))");
    assert!(
        eq_err.contains("values of type (pipe int) cannot be compared with `=` or `!=`"),
        "{eq_err}"
    );
    let ne_err = pipe_refused("f", "(fn [] (!= [1 (pipe/once 1)] [1 (pipe/once 2)]))");
    assert!(
        ne_err.contains("cannot be compared with `=` or `!=`"),
        "{ne_err}"
    );
    let pipe_fn =
        crate::declare_with(&pipe_dialect(), "f", "(fn [x] (pipe/once (+ x 1)))").unwrap();
    assert_eq!(pipe_fn.signature().to_string(), "(int) -> (pipe int)");
    assert!(pipe_fn.signature().has_pipe());
    #[cfg(feature = "modules")]
    {
        let mod_src = r#"
(def build_stream
  (fn [start]
    (pipe/take (pipe/filter (pipe/iterate start (fn [x] (+ x 1))) (fn [x] (> x 0))) 5)))

(def run_stream
  (fn ^(io _) [start]
    (! (pipe/fold (build_stream start) 0 (fn [acc x] (+ acc x))))))
"#;
        let module = crate::declare_module(&pipe_dialect(), "m", mod_src).unwrap();
        let build = module.get("build_stream").unwrap();
        assert_eq!(build.signature().to_string(), "(int) -> (pipe int)");
        let run = module.get("run_stream").unwrap();
        assert_eq!(run.signature().to_string(), "(int) -> (io int)");
    }
}

#[cfg(feature = "pipe")]
#[test]
fn pipe_type_rules_callback_purity_enforcement() {
    // Pure stream callbacks must reject `!` and `io/await` even inside a `^(io _)` function
    for (op, expr) in [
        (
            "pipe/iterate",
            "(fn ^(io _) [x] (pipe/count (pipe/iterate x (fn [a] (! (get_balance a))))))",
        ),
        (
            "pipe/unfold",
            "(fn ^(io _) [x] (pipe/count (pipe/unfold x (fn [s] (some [(! (get_balance s)) s])))))",
        ),
        (
            "pipe/map",
            "(fn ^(io _) [x] (pipe/count (pipe/map (pipe/once x) (fn [a] (! (get_balance a))))))",
        ),
        (
            "pipe/filter",
            "(fn ^(io _) [x] (pipe/count (pipe/filter (pipe/once x) (fn [a] (> (io/await (get_balance a)) 0)))))",
        ),
        (
            "pipe/filter_map",
            "(fn ^(io _) [x] (pipe/count (pipe/filter_map (pipe/once x) (fn [a] (some (! (get_balance a)))))))",
        ),
        (
            "pipe/flat_map",
            "(fn ^(io _) [x] (pipe/count (pipe/flat_map (pipe/once x) (fn [a] (pipe/once (! (get_balance a)))))))",
        ),
        (
            "pipe/scan",
            "(fn ^(io _) [x] (pipe/count (pipe/scan (pipe/once x) 0 (fn [acc a] (+ acc (! (get_balance a)))))))",
        ),
        (
            "pipe/take_while",
            "(fn ^(io _) [x] (pipe/count (pipe/take_while (pipe/once x) (fn [a] (> (! (get_balance a)) 0)))))",
        ),
        (
            "pipe/fold",
            "(fn ^(io _) [x] (pipe/fold (pipe/once x) 0 (fn [acc a] (+ acc (! (get_balance a))))))",
        ),
    ] {
        let err = pipe_refused("f", expr);
        assert!(
            err.contains("`!` / `io/await` requires a function hinted `^(io _)`"),
            "expected purity error for {op}, got: {err}"
        );
    }

    // `pipe/eval_map` and `pipe/for_each` allow `^(io _)` callbacks using `!`
    assert_eq!(
        pipe_sig(
            "f",
            "(fn ^(io _) [x]
               (let [p (pipe/eval_map (pipe/once (+ x 1))
                                      (fn ^(io _) [id] (+ (! (get_balance id)) 10)))]
                 (! (pipe/fold p 0 (fn [acc v] (+ acc v))))))"
        ),
        "(int) -> (io int)"
    );
    assert_eq!(
        pipe_sig(
            "f",
            "(fn ^(io _) [x]
               (! (pipe/for_each (pipe/once (+ x 1))
                                 (fn ^(io _) [id] (! (fetch id))))))"
        ),
        "(int) -> (io int)"
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_await_inside_pure_pipe_callback_partial_arg_when_inferred_then_purity_rejects_it() {
    for (op, expr) in [
        (
            "pipe/map",
            "(fn ^(io _) [x] (pipe/count (pipe/map (pipe/once x) (partial + (! (get_balance x))))))",
        ),
        (
            "pipe/filter",
            "(fn ^(io _) [x] (pipe/count (pipe/filter (pipe/once x) (partial < (io/await (get_balance x))))))",
        ),
        (
            "pipe/fold",
            "(fn ^(io _) [x] (pipe/fold (pipe/once x) 0 (partial (fn [k acc a] (+ k (+ acc a))) (! (get_balance x)))))",
        ),
    ] {
        let err = pipe_refused("f", expr);
        assert!(
            err.contains("`!` / `io/await` requires a function hinted `^(io _)`"),
            "expected purity error for {op}, got: {err}"
        );
    }

    assert_eq!(
        pipe_sig(
            "f",
            "(fn ^(io _) [x]
               (let [add_fetched (fn ^(io _) [base id] (+ base (! (get_balance id))))
                     p (pipe/eval_map (pipe/once (+ x 1))
                                      (partial add_fetched (! (get_balance x))))]
                 (! (pipe/fold p 0 +))))"
        ),
        "(int) -> (io int)"
    );
}

#[test]
fn given_map_builtins_when_inferred_then_signatures_match_adr_015() {
    assert_eq!(sig("f", r#"(fn [k] (get {"a" 1} k))"#), "(text) -> int?");
    assert_eq!(
        sig("f", r#"(fn [k v] (get (assoc {"a" 1} k v) "a"))"#),
        "(text, int) -> int?"
    );
    assert_eq!(
        sig("f", r#"(fn [k v] (get (assoc {"a" 1} k v "b" 2) "b"))"#),
        "(text, int) -> int?"
    );
    assert_eq!(
        sig("f", r#"(fn [k] (map_len (dissoc {"a" 1 "b" 2} k)))"#),
        "(text) -> int"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [k1 k2] (map_len (dissoc {"a" 1 "b" 2 "c" 3} k1 k2 "c")))"#
        ),
        "(text, text) -> int"
    );
    assert_eq!(
        sig("f", r#"(fn [k v] (get (merge {"a" 1} {k v} {"c" 3}) k))"#),
        "(text, int) -> int?"
    );
    assert_eq!(sig("f", r#"(fn [] (car (keys {"a" 1})))"#), "() -> text?");
    assert_eq!(
        sig("f", r#"(fn [v] (car (vals {"a" (+ v 1)})))"#),
        "(int) -> int?"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [k v] (get (from_entries (entries {k (+ v 1)})) "a"))"#
        ),
        "(text, int) -> int?"
    );
    assert_eq!(
        sig("f", r#"(fn [k] (has_key {"a" 1} k))"#),
        "(text) -> bool"
    );
    assert_eq!(
        sig("f", r#"(fn [^text k] (map_len {k 1}))"#),
        "(text) -> int"
    );
}

#[test]
fn given_variadic_map_builtins_as_first_class_values_when_inferred_then_canonical_arity_applies() {
    assert_eq!(
        sig(
            "f",
            r#"(fn [] (let [g assoc] (get (g {"a" 1} "b" 2) "b")))"#
        ),
        "() -> int?"
    );
    assert_eq!(
        sig("f", r#"(fn [] (let [g dissoc] (map_len (g {"a" 1} "a"))))"#),
        "() -> int"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [] (let [g merge] (map_len (fold g {} '({"a" 1} {"b" 2})))))"#
        ),
        "() -> int"
    );

    let err = refused(
        "f",
        r#"(fn [] (let [g assoc] (map_len (g {} "a" 1 "b" 2))))"#,
    );
    assert!(err.contains("expected 3 arguments, found 5"), "{err}");

    let err = refused("f", r#"(fn [] (let [g dissoc] (map_len (g {} "a" "b"))))"#);
    assert!(err.contains("expected 2 arguments, found 3"), "{err}");

    let err = refused("f", r#"(fn [] (let [g merge] (map_len (g {} {} {}))))"#);
    assert!(err.contains("expected 2 arguments, found 3"), "{err}");
}

#[test]
fn given_invalid_arity_or_types_for_map_builtins_when_inferred_then_refused() {
    let err = refused("f", r#"(fn [] (map_len (assoc {"a" 1})))"#);
    assert!(err.contains("assoc"), "{err}");

    let err = refused("f", r#"(fn [] (map_len (assoc {"a" 1} "b")))"#);
    assert!(err.contains("assoc"), "{err}");

    let err = refused("f", r#"(fn [] (map_len (assoc {"a" 1} "b" 2 "c")))"#);
    assert!(err.contains("assoc"), "{err}");

    let err = refused("f", r#"(fn [] (map_len (dissoc {"a" 1})))"#);
    assert!(err.contains("dissoc"), "{err}");

    let err = refused("f", r#"(fn [] (map_len (merge {"a" 1})))"#);
    assert!(err.contains("merge"), "{err}");

    let err = refused("f", r#"(fn [] (map_len (from_entries '([1.5 "a"]))))"#);
    assert!(
        err.contains("map keys must be int, text, bool or char, found float"),
        "{err}"
    );

    let err = refused("f", r#"(fn [] (map_len (assoc {"a" 1} "b" "two")))"#);
    assert!(err.contains("expected int, found text"), "{err}");

    assert_eq!(
        sig("f", "(fn [] (let [assoc (fn [x] (+ x 1))] (assoc 41)))"),
        "() -> int"
    );
}

#[test]
fn given_update_and_update_or_when_inferred_then_signatures_match_adr_015() {
    assert_eq!(
        sig(
            "f",
            r#"(fn [k] (get (update {"a" 1} k (fn [v] (+ v 1))) "a"))"#
        ),
        "(text) -> int?"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [k d] (get (update_or {"a" 1} k d (fn [v] (+ v 1))) k))"#
        ),
        "(text, int) -> int?"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [] (let [u update] (get (u {"a" true} "a" not) "a")))"#
        ),
        "() -> bool?"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [] (let [u update_or] (get (u {} "a" false not) "a")))"#
        ),
        "() -> bool?"
    );
    #[cfg(feature = "io")]
    {
        assert_eq!(
            io_sig(
                "f",
                r#"(fn ^(io _) [k] (get (update {"a" 1} k (fn [v] (+ v (! (get_balance v))))) "a"))"#
            ),
            "(text) -> (io int?)"
        );
        assert_eq!(
            io_sig(
                "f",
                r#"(fn ^(io _) [k] (get (update_or {"a" 1} k 0 (fn [v] (+ v (! (get_balance v))))) k))"#
            ),
            "(text) -> (io int?)"
        );
    }
}

#[test]
fn given_invalid_update_or_update_or_calls_when_inferred_then_refused() {
    let err = refused("f", r#"(fn [] (map_len (update {"a" 1} "a")))"#);
    assert!(err.contains("expected 3 arguments, found 2"), "{err}");

    let err = refused("f", r#"(fn [] (map_len (update_or {"a" 1} "a" 0)))"#);
    assert!(err.contains("expected 4 arguments, found 3"), "{err}");

    let err = refused(
        "f",
        r#"(fn [] (map_len (update {"a" 1} "a" (fn [v] "str"))))"#,
    );
    assert!(
        err.contains("expected (fn (int) int), found (fn (int) text)"),
        "{err}"
    );

    let err = refused(
        "f",
        r#"(fn [] (map_len (update_or {"a" 1} "a" "zero" (fn [v] (+ v 1)))))"#,
    );
    assert!(err.contains("expected int, found text"), "{err}");

    let err = refused(
        "f",
        r#"(fn [] (map_len (update_or {} 1.5 0 (fn [v] (+ v 1)))))"#,
    );
    assert!(
        err.contains("map keys must be int, text, bool or char, found float"),
        "{err}"
    );
}

#[test]
fn given_set_builtins_when_inferred_then_signatures_match_adr_015() {
    assert_eq!(
        sig("f", r##"(fn [x] (contains (set/conj #{1 2} x) 3))"##),
        "(int) -> bool"
    );
    assert_eq!(
        sig("f", r##"(fn [x] (set/len (set/disj #{"a" "b"} x)))"##),
        "(text) -> int"
    );
    assert_eq!(
        sig("f", r##"(fn [x] (set/len (set/union #{1} #{x})))"##),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "f",
            r##"(fn [x] (set/len (set/intersection #{1 2} #{x})))"##
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig("f", r##"(fn [x] (set/len (set/difference #{1 2} #{x})))"##),
        "(int) -> int"
    );
    assert_eq!(
        sig("f", r##"(fn [] (car (set/to_list #{"a" "b"})))"##),
        "() -> text?"
    );
    assert_eq!(
        sig(
            "f",
            r##"(fn [x] (contains (set/from_list (cons x '(1 2))) 1))"##
        ),
        "(int) -> bool"
    );
    assert_eq!(
        sig("f", r##"(fn [^int x] (set/len #{x}))"##),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "f",
            r##"(fn [] (let [u set/union] (set/len (fold u #{} '(#{1} #{2})))))"##
        ),
        "() -> int"
    );
    assert_eq!(
        sig("f", r##"(fn [] (let [c set/conj] (set/len (c #{1} 2))))"##),
        "() -> int"
    );
}

#[test]
fn given_invalid_arity_or_types_for_set_builtins_when_inferred_then_refused() {
    let err = refused("f", r##"(fn [] (set/len (set/from_list '(1.5 2.5))))"##);
    assert!(
        err.contains("set members must be int, text, bool or char, found float"),
        "{err}"
    );

    let err = refused(
        "f",
        r##"(fn [] (set/len (set/from_list (cons '(1 2) '()))))"##,
    );
    assert!(
        err.contains("set members must be int, text, bool or char"),
        "{err}"
    );

    let err = refused("f", r##"(fn [] (set/len (set/conj #{} 1.5)))"##);
    assert!(
        err.contains("set members must be int, text, bool or char, found float"),
        "{err}"
    );

    let err = refused("f", r##"(fn [] (set/len (set/disj #{} 1.5)))"##);
    assert!(
        err.contains("set members must be int, text, bool or char, found float"),
        "{err}"
    );

    let err = refused("f", r##"(fn [] (set/len (set/union #{1} #{"a"})))"##);
    assert!(
        err.contains("expected (set int), found (set text)"),
        "{err}"
    );

    let err = refused("f", r##"(fn [] (set/len (set/conj #{1} "a")))"##);
    assert!(err.contains("expected int, found text"), "{err}");

    let err = refused("f", r##"(fn [] (set/len (set/conj #{1})))"##);
    assert!(err.contains("expected 2 arguments, found 1"), "{err}");

    let err = refused("f", r##"(fn [] (set/len (set/union #{1})))"##);
    assert!(err.contains("expected 2 arguments, found 1"), "{err}");

    let err = refused("f", r##"(fn [] (set/len #{1} #{2}))"##);
    assert!(err.contains("expected 1 arguments, found 2"), "{err}");
}

#[test]
fn given_loop_and_recur_in_valid_tail_positions_when_inferred_then_signatures_match() {
    assert_eq!(
        sig(
            "sum_if",
            "(fn [n] (loop [i n acc 0] (if (= i 0) acc (recur (- i 1) (+ acc i)))))"
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "sum_cond",
            "(fn [n] (loop [i n acc 0] (cond (<= i 0) acc :else (recur (- i 1) (+ acc i)))))"
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "walk_match",
            "(fn [s] (loop [xs (chars s) n 0] (match xs '() n (cons _ t) (recur t (+ n 1)))))"
        ),
        "(text) -> int"
    );
    assert_eq!(
        sig(
            "tuple_loop",
            "(fn [n] (loop [[a b] [n 0]] (let [next (- a 1)] (if (= a 0) b (recur [next (+ b a)])))))"
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "fn_recur_opt",
            "(fn [n] (if (= n 0) nil (if (= n 1) 42 (recur (- n 1)))))"
        ),
        "(int) -> int?"
    );
}

#[test]
fn given_recur_outside_tail_position_when_inferred_then_refused() {
    let cases = [
        "(fn [n] (loop [i n] (+ 1 (recur (- i 1)))))",
        "(fn [n] (loop [i n] (let [x (recur (- i 1))] x)))",
        "(fn [n] (loop [i n] (if (recur (- i 1)) 0 1)))",
        "(fn [n] (loop [i n] (cond (recur (- i 1)) 0 :else 1)))",
        "(fn [n] (loop [i n] (match (recur (- i 1)) _ 0)))",
        "(fn [n] (loop [i n] (if (= i 0) 0 (recur (recur (- i 1))))))",
        "(fn [n] (loop [i n] (loop [j (recur (- i 1))] j)))",
    ];
    for src in cases {
        let err = refused("f", src);
        assert!(err.contains("tail position"), "{src} -> {err}");
    }
}

#[test]
fn given_recur_with_wrong_arity_or_type_mismatch_when_inferred_then_refused() {
    let err = refused(
        "f",
        "(fn [n] (loop [i n acc 0] (if (= i 0) acc (recur (- i 1)))))",
    );
    assert!(err.contains("expects 2 arguments"), "{err}");

    let err = refused("f", "(fn [n] (if (= n 0) 0 (recur (- n 1) 0)))");
    assert!(err.contains("expects 1 arguments"), "{err}");

    let err = refused(
        "f",
        r#"(fn [n] (loop [i n] (if (= i 0) i (recur "nope"))))"#,
    );
    assert!(err.contains("expected int, found text"), "{err}");

    let err = refused(
        "f",
        r#"(fn [n] (loop [[a b] [n 0]] (if (= a 0) b (recur ["bad" b]))))"#,
    );
    assert!(
        err.contains("expected (tuple int int), found (tuple text int)"),
        "{err}"
    );

    let err = refused(
        "f",
        "(fn [n] (loop [i n] ((fn [] (if (= i 0) 0 (recur (- i 1)))))))",
    );
    assert!(err.contains("expects 0 arguments"), "{err}");
}

#[test]
fn given_exitless_loop_or_fn_when_inferred_then_refused() {
    let cases = [
        "(fn [n] (loop [i n] (recur (+ i 1))))",
        "(fn [n] (loop [i n] (if (= i 0) (recur 1) (recur 2))))",
        "(fn [n] (loop [i n] (cond (= i 0) (recur 1) :else (recur 2))))",
        "(fn [n] (loop [i n] (match i 0 (recur 1) _ (recur 2))))",
        "(fn [n] (recur (+ n 1)))",
        "(fn [n] (if (= n 0) (recur 1) (recur 2)))",
    ];
    for src in cases {
        let err = refused("f", src);
        assert!(err.contains("no exit path"), "{src} -> {err}");
    }
}

#[test]
fn given_partial_on_builtins_and_closures_when_inferred_then_remaining_signature_matches() {
    assert_eq!(
        sig("f", "(fn [x] (fold + 0 (map (partial + 1) (cons x '()))))"),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "f",
            "(fn [x] (fold + 0.0 (map (partial + 1.5) (cons x '()))))"
        ),
        "(float) -> float"
    );
    assert_eq!(
        sig("f", "(fn [x] ((partial fold + 0) (cons x '())))"),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "f",
            "(fn [a b] ((partial (fn [x y z] (+ x (+ y z))) 1) a b))"
        ),
        "(int, int) -> int"
    );
    assert_eq!(
        sig("f", "(fn [a] ((partial (fn [x y z] (+ x (+ y z))) 1 2) a))"),
        "(int) -> int"
    );
}

#[test]
fn given_partial_on_variadic_builtins_when_inferred_then_canonical_arities_apply_and_str_is_refused(
) {
    assert_eq!(
        sig(
            "f",
            r#"(fn [k v] (get_or ((partial assoc {"z" 0}) k v) k 0))"#
        ),
        "(text, int) -> int"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [v] (get_or ((partial assoc {"z" 0} "a") v) "a" 0))"#
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [k] (get_or ((partial dissoc {"a" 1}) k) "a" 0))"#
        ),
        "(text) -> int"
    );
    assert_eq!(
        sig(
            "f",
            r#"(fn [v] (get_or ((partial merge {"a" 1}) {"b" v}) "b" 0))"#
        ),
        "(int) -> int"
    );

    let refused_cases = [
        r#"(fn [m] (partial assoc m "a" 1))"#,
        r#"(fn [m] (partial dissoc m "a"))"#,
        r#"(fn [m] (partial merge m m))"#,
        r#"(fn [s] (partial str s))"#,
        r#"(fn [] (partial str (chars "a")))"#,
    ];
    for src in refused_cases {
        let err = refused("f", src);
        assert!(
            err.contains("partial") && !err.contains("unknown symbol"),
            "{src} -> {err}"
        );
    }
}

#[test]
fn given_partial_with_invalid_arity_or_non_function_when_inferred_then_refused() {
    let cases = [
        "(fn [] (partial))",
        "(fn [] (partial +))",
        "(fn [] (partial + 1 2))",
        "(fn [] (partial + 1 2 3))",
        "(fn [] (partial (fn [] 1) 1))",
        "(fn [] (partial (fn [x] (+ x 1)) 1))",
        "(fn [] (partial not true))",
        "(fn [] (partial 42 1))",
    ];
    for src in cases {
        let err = refused("f", src);
        assert!(
            err.contains("partial") && !err.contains("unknown symbol"),
            "{src} -> {err}"
        );
    }

    let err = refused("f", r#"(fn [x] ((partial + "a") x))"#);
    assert!(err.contains("expected int or float, found text"), "{err}");
}

#[test]
fn given_bare_unshadowed_partial_when_inferred_then_refused() {
    let cases = [
        "(fn [] partial)",
        "(fn [x] (let [p partial] (p + x)))",
        "(fn [] (partial partial +))",
    ];
    for src in cases {
        let err = refused("f", src);
        assert!(
            err.contains("partial") && !err.contains("unknown symbol"),
            "{src} -> {err}"
        );
    }
}

#[test]
fn given_shadowed_partial_when_inferred_then_local_binding_wins() {
    assert_eq!(
        sig(
            "f",
            "(fn [x] ((fn [partial] (partial x)) (fn [y] (+ y 1))))"
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig("f", "(fn [x] (let [partial (fn [y] (+ y 1))] (partial x)))"),
        "(int) -> int"
    );
    assert_eq!(
        sig("f", "(fn [x] (let [partial (+ x 1)] partial))"),
        "(int) -> int"
    );
    assert_eq!(
        sig("partial", "(fn [n] (if (= n 0) 0 (partial (- n 1))))"),
        "(int) -> int"
    );
}

#[test]
fn given_deferred_partial_arity_when_context_or_target_fixes_it_then_inferred() {
    assert_eq!(
        sig(
            "f",
            "(fn [x] (fold + 0 ((fn [g y ys] (map (partial g y) ys)) + 1 (cons x '()))))"
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "f",
            "(fn [x] (fold + 0 ((fn [g a b ys] (map (partial (partial g a) b) ys)) (fn [p q r] (+ p (+ q r))) 1 2 (cons x '()))))"
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "f",
            "(fn [a b] ((fn [g x y] (let [h (partial g x) _ (g x y)] (h y))) + a b))"
        ),
        "(int, int) -> int"
    );
    assert_eq!(
        sig(
            "rec",
            "(fn [a b] (if (= a 0) b (fold (fn [x acc] (+ x acc)) 0 (map (partial rec (- a 1)) (cons b '())))))"
        ),
        "(int, int) -> int"
    );
}

#[test]
fn given_unresolved_or_invalid_deferred_partial_when_inferred_then_refused() {
    let cases = [
        "(fn [x] (let [fix1 (fn [f a] (partial f a))] (+ x 1)))",
        "(fn [x] ((fn [f a] (let [g (partial f a)] (g))) (fn [y] (+ y 1)) x))",
        "(fn [x] ((fn [f a] (+ 1 (partial f a))) + x))",
        "(fn [x] (let [h (fn [f a] (let [g (partial f a) _ (+ f 1)] (map g '(1))))] (+ x 1)))",
    ];
    for src in cases {
        let err = refused("f", src);
        assert!(
            err.contains("partial") && !err.contains("unknown symbol"),
            "{src} -> {err}"
        );
    }
}

#[test]
fn given_nested_deferred_partials_when_checked_then_side_table_records_expr_ptrs_and_remaining_arities(
) {
    let core = crate::compile_core(
        "nested",
        "(fn [f a b xs] (map (partial (partial f a) b) xs))",
    )
    .expect("nested deferred partial should type-check");

    let crate::ast::Kind::Call(map_items) = &core.lambda.body.kind else {
        panic!("expected map call");
    };
    let outer = &map_items[1];
    let crate::ast::Kind::Call(outer_items) = &outer.kind else {
        panic!("expected outer partial call");
    };
    let inner = &outer_items[1];

    let outer_id = std::ptr::from_ref(outer.as_ref()) as usize;
    let inner_id = std::ptr::from_ref(inner.as_ref()) as usize;
    assert_ne!(outer_id, inner_id);
    assert_eq!(core.inferred.partial_arities.len(), 2);
    assert_eq!(core.inferred.partial_arities.get(&outer_id), Some(&1));
    assert_eq!(core.inferred.partial_arities.get(&inner_id), Some(&2));
}

#[cfg(feature = "modules")]
#[test]
fn given_module_defs_with_partial_when_checked_then_valid_resolves_and_standalone_polymorphic_is_refused(
) {
    use std::sync::Arc;

    let parse_def = |name: &str, src: &str| {
        let form = crate::syntax::parse_prelude_forms_with(src, crate::SourceLimits::default())
            .expect("parse")
            .pop()
            .expect("form");
        let lambda = crate::lower::lower_form(&form).expect("lower");
        (Arc::<str>::from(name), lambda)
    };

    let bad_defs = vec![parse_def("fix1", "(fn [f x] (partial f x))")];
    let err = crate::typer::check_module_defs(
        &bad_defs,
        #[cfg(feature = "io")]
        &[],
        #[cfg(feature = "pipe")]
        &[],
    )
    .expect_err("standalone arity-polymorphic partial helper must be refused");
    assert!(err.msg.contains("partial"), "{}", err.msg);

    let good_defs = vec![
        parse_def("add3", "(fn [a b c] (+ a (+ b c)))"),
        parse_def("main", "(fn [x] ((partial add3 1 2) x))"),
    ];
    let inferred = crate::typer::check_module_defs(
        &good_defs,
        #[cfg(feature = "io")]
        &[],
        #[cfg(feature = "pipe")]
        &[],
    )
    .expect("module partial on def should succeed");
    assert_eq!(inferred.partial_arities.len(), 1);
    assert_eq!(
        inferred
            .partial_arities
            .values()
            .copied()
            .collect::<Vec<_>>(),
        vec![1]
    );

    let shadowed_defs = vec![
        parse_def("partial", "(fn [x] (+ x 1))"),
        parse_def("main", "(fn [x] (partial x))"),
    ];
    let shadowed = crate::typer::check_module_defs(
        &shadowed_defs,
        #[cfg(feature = "io")]
        &[],
        #[cfg(feature = "pipe")]
        &[],
    )
    .expect("module def named partial should shadow core partial");
    assert!(shadowed.partial_arities.is_empty());
}

#[test]
fn given_let_bound_lambdas_when_called_at_multiple_types_then_hm_generalization_instantiates_freshly(
) {
    let c = crate::compile_core("f", r#"(fn [] (let [id (fn [x] x)] [(id 1) (id "a")]))"#)
        .expect("polymorphic let-bound id");
    assert_eq!(c.inferred.ret.to_string(), "(tuple int text)");

    let c_num = crate::compile_core(
        "f",
        "(fn [] (let [dbl (fn [x] (+ x x))] [(dbl 2) (dbl 1.5)]))",
    )
    .expect("polymorphic Num-constrained let-bound fn");
    assert_eq!(c_num.inferred.ret.to_string(), "(tuple int float)");

    let bad_num = refused("f", r#"(fn [] (let [dbl (fn [x] (+ x x))] (dbl "a")))"#);
    assert!(
        bad_num.contains("expected int or float, found text"),
        "{bad_num}"
    );

    assert_eq!(
        sig(
            "f",
            r#"(fn [n] (let [lt (fn [a b] (< a b))] (if (lt n 10) (lt "a" "b") false)))"#
        ),
        "(int) -> bool"
    );
    let bad_ord = refused(
        "f",
        "(fn [] (let [lt (fn [a b] (< a b))] (lt [1 2] [3 4])))",
    );
    assert!(
        bad_ord.contains("expected int, float, text, char or bool, found (tuple int int)"),
        "{bad_ord}"
    );

    assert_eq!(
        sig(
            "f",
            r#"(fn [n] (let [same (fn [a b] (= a b))] (if (same n 1) (same "a" "b") false)))"#
        ),
        "(int) -> bool"
    );
    let bad_eq = refused(
        "f",
        "(fn [] (let [same (fn [a b] (= a b))] (same (fn [x] (+ x 1)) (fn [y] y))))",
    );
    assert!(
        bad_eq.contains("cannot be compared with `=` or `!=`"),
        "{bad_eq}"
    );

    assert_eq!(
        sig(
            "f",
            r#"(fn [n] (let [has (fn [s x] (contains s x))] (if (has #{1 2} n) (has #{"a"} "a") false)))"#
        ),
        "(int) -> bool"
    );
    let bad_key = refused(
        "f",
        "(fn [] (let [mk (fn [x] (set/from_list (cons x '())))] (mk [1 2])))",
    );
    assert!(
        bad_key.contains("set members must be int, text, bool or char, found (tuple int int)"),
        "{bad_key}"
    );

    let value_restr = refused(
        "f",
        r#"(fn [b] (let [x (car '())] [(if b x (some 1)) (if b x (some "a"))]))"#,
    );
    assert!(
        value_restr.contains("expected (option int), found (option text)"),
        "{value_restr}"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_module_defs_when_scc_completes_then_polymorphic_defs_instantiate_per_call_site() {
    let src = r#"
(def id (fn [x] x))
(def dbl (fn [x] (+ x x)))
(def same (fn [a b] (= a b)))
(def use_id (fn [n s] (if (same (id n) 1) (id s) "no")))
(def use_dbl_int (fn [x] (dbl x)))
(def use_dbl_float (fn [x] (+ (dbl x) 0.5)))
"#;
    let m = crate::declare_module(&crate::Dialect::new(), "poly_hm", src)
        .unwrap_or_else(|d| panic!("{}", d.render("poly_hm", src)));
    assert!(m.get("id").is_none());
    assert!(m.get("same").is_none());
    assert_eq!(
        m.get("dbl").unwrap().signature().to_string(),
        "(int) -> int"
    );
    assert_eq!(
        m.get("use_id").unwrap().signature().to_string(),
        "(int, text) -> text"
    );
    assert_eq!(
        m.get("use_dbl_int").unwrap().signature().to_string(),
        "(int) -> int"
    );
    assert_eq!(
        m.get("use_dbl_float").unwrap().signature().to_string(),
        "(float) -> float"
    );

    let uncalled_bad_src = r#"
(def bad (fn [x] (+ "a" x)))
(def main (fn [n] (+ n 1)))
"#;
    let err = crate::declare_module(&crate::Dialect::new(), "poly_bad", uncalled_bad_src)
        .unwrap_err()
        .render("poly_bad", uncalled_bad_src);
    assert!(err.contains("expected int or float, found text"), "{err}");

    let bad_call_src = r#"
(def dbl (fn [x] (+ x x)))
(def bad (fn [] (dbl "a")))
"#;
    let err2 = crate::declare_module(&crate::Dialect::new(), "poly_bad2", bad_call_src)
        .unwrap_err()
        .render("poly_bad2", bad_call_src);
    assert!(err2.contains("expected int or float, found text"), "{err2}");
}

#[test]
fn given_record_literals_and_field_access_when_typed_then_row_polymorphism_and_errors_hold() {
    assert_eq!(
        sig(
            "rec_basic",
            r#"(fn [^int n] (let [u {:name "ada" :age n}] (:age u)))"#
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig("empty_map_stays_map", r#"(fn [^text k] (get_or {} k 0))"#),
        "(text) -> int"
    );
    assert_eq!(
        sig(
            "row_poly_let",
            r#"(fn [n]
                 (let [get_age (fn [u] (:age u))]
                   (+ (get_age {:age n :name "ada"})
                      (get_age {:age 2 :active true}))))"#
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "bare_accessor_in_map_and_filter",
            r#"(fn []
                 (let [users '({:name "ada" :active true :age 30}
                               {:name "lin" :active false :age 25})
                       active (filter :active users)
                       names (map :name active)]
                   (fold (fn [_ acc] (+ acc 1)) 0 names)))"#
        ),
        "() -> int"
    );

    let dup = refused("dup", r#"(fn [] {:a 1 :a 2})"#);
    assert!(dup.contains("duplicate"), "{dup}");

    let mixed = refused("mixed", r#"(fn [] {:a 1 "b" 2})"#);
    assert!(mixed.contains("mix"), "{mixed}");

    let missing = refused("missing", r#"(fn [] (:email {:name "ada" :age 30}))"#);
    assert!(missing.contains("missing field `:email`"), "{missing}");

    let wrong_ty = refused("wrong_ty", r#"(fn [] (+ 1 (:name {:name "ada"})))"#);
    assert!(wrong_ty.contains("expected int, found text"), "{wrong_ty}");
}

#[test]
fn given_record_assoc_and_update_when_typed_then_existing_fields_preserve_types_and_maps_still_work(
) {
    assert_eq!(
        sig(
            "rec_assoc_and_update",
            r#"(fn [delta]
                 (let [u {:name "ada" :age 30 :score 10}
                       u2 (assoc u :age 31 :score (+ 10 delta))
                       u3 (update u2 :age (fn [a] (+ a 1)))]
                   (+ (:age u3) (:score u3))))"#
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "map_assoc_and_update",
            r#"(fn [k]
                 (let [m (assoc {"a" 1} k 2)
                       m2 (update m k (fn [v] (+ v 10)))]
                   (get_or m2 k 0)))"#
        ),
        "(text) -> int"
    );

    let unknown_assoc = refused(
        "unknown_assoc",
        r#"(fn [] (assoc {:name "ada" :age 30} :nmae "lin"))"#,
    );
    assert!(
        unknown_assoc.contains("missing field `:nmae`"),
        "{unknown_assoc}"
    );

    let wrong_assoc_val = refused(
        "wrong_assoc_val",
        r#"(fn [] (assoc {:name "ada" :age 30} :age "thirty"))"#,
    );
    assert!(
        wrong_assoc_val.contains("expected int, found text"),
        "{wrong_assoc_val}"
    );

    let dup_assoc = refused("dup_assoc", r#"(fn [] (assoc {:a 1} :a 2 :a 3))"#);
    assert!(dup_assoc.contains("duplicate"), "{dup_assoc}");

    let mixed_assoc = refused("mixed_assoc", r#"(fn [] (assoc {:a 1} :a 2 "b" 3))"#);
    assert!(mixed_assoc.contains("mix"), "{mixed_assoc}");

    let unknown_update = refused(
        "unknown_update",
        r#"(fn [] (update {:age 30} :missing (fn [x] x)))"#,
    );
    assert!(
        unknown_update.contains("missing field `:missing`"),
        "{unknown_update}"
    );

    let wrong_update_fn = refused(
        "wrong_update_fn",
        r#"(fn [] (update {:age 30} :age (fn [x] "nope")))"#,
    );
    assert!(
        wrong_update_fn.contains("expected (fn (int) int), found (fn (int) text)"),
        "{wrong_update_fn}"
    );
}

#[test]
fn given_closed_record_type_hints_when_typed_then_params_and_returns_are_checked() {
    assert_eq!(
        sig(
            "rec_hints_ok",
            r#"(fn [n]
                 (let [mk (fn ^{:age int :name text} [a] {:name "ada" :age a})
                       read (fn [^{:age int :name text} u] (:age u))]
                   (read (mk n))))"#
        ),
        "(int) -> int"
    );
    assert_eq!(
        sig(
            "nested_rec_hint_ok",
            r#"(fn [n]
                 (let [f (fn ^{:user {:age int} :ok bool} [a] {:user {:age a} :ok true})]
                   (:age (:user (f n)))))"#
        ),
        "(int) -> int"
    );

    let bad_ret = refused(
        "bad_ret_hint",
        r#"(fn []
             (let [mk (fn ^{:age int :name text} [] {:age 1})]
               (:age (mk))))"#,
    );
    assert!(
        bad_ret.contains("hinted ^{:age int :name text}"),
        "{bad_ret}"
    );

    let bad_param = refused(
        "bad_param_hint",
        r#"(fn []
             (let [f (fn [^{:age int} u] (:age u))]
               (f {:age 1 :extra true})))"#,
    );
    assert!(
        bad_param.contains("missing field") || bad_param.contains("expected {:age int}"),
        "{bad_param}"
    );

    let empty_hint = refused("empty_hint", r#"(fn [^{} x] x)"#);
    assert!(empty_hint.contains("empty"), "{empty_hint}");
}

#[cfg(all(feature = "modules", feature = "macros"))]
#[test]
fn given_defn_with_record_return_hint_when_declared_in_module_then_it_expands_and_typechecks() {
    let src = r#"
(defn make_user ^{:age int :name text} [^int a]
  {:name "ada" :age a})
(defn user_age ^int [^int a]
  (:age (make_user a)))
"#;
    let m = crate::declare_module(
        &crate::Dialect::new().with_standard_prelude(),
        "rec_defn",
        src,
    )
    .unwrap_or_else(|d| panic!("{}", d.render("rec_defn", src)));
    assert_eq!(
        m.get("user_age").unwrap().signature().to_string(),
        "(int) -> int"
    );
}

#[test]
fn given_record_destructuring_in_let_fn_loop_match_when_typed_then_row_poly_and_exhaustiveness_hold(
) {
    assert_eq!(
        sig(
            "rec_let_keys_and_explicit",
            r#"(fn [^int n]
                 (let [u {:name "ada" :age n :meta {:ok true :score 10}}
                       {:keys [name age] :meta {:keys [score] :ok flag}} u]
                   (if (and flag (= name "ada")) (+ age score) 0)))"#
        ),
        "(int) -> int"
    );

    assert_eq!(
        sig(
            "rec_fn_row_poly",
            r#"(fn [^int a ^int b]
                 (let [adult? (fn [{:keys [age]}] (>= age 18))]
                   (and (adult? {:age a :name "ada"})
                        (adult? {:age b :active true :role "admin"}))))"#
        ),
        "(int, int) -> bool"
    );

    assert_eq!(
        sig(
            "rec_fn_hinted_param",
            r#"(fn [^int n]
                 (let [read (fn [^{:age int :name text} {:keys [age]}] age)]
                   (read {:age n :name "ada"})))"#
        ),
        "(int) -> int"
    );

    assert_eq!(
        sig(
            "rec_loop_state",
            r#"(fn [^int n]
                 (loop [{:keys [i acc]} {:i n :acc 0}]
                   (if (= i 0)
                     acc
                     (recur {:i (- i 1) :acc (+ acc i)}))))"#
        ),
        "(int) -> int"
    );

    assert_eq!(
        sig(
            "rec_match_irrefutable",
            r#"(fn [^int n]
                 (match {:age n :name "ada"}
                   {:keys [age]} (+ age 1)))"#
        ),
        "(int) -> int"
    );

    assert_eq!(
        sig(
            "rec_match_refutable_option_exhaustive",
            r#"(fn [^bool flag ^int n]
                 (let [r {:val (if flag (some n) nil) :tag "x"}]
                   (match r
                     {:val nil :tag _} 0
                     {:val (some x) :tag _} x)))"#
        ),
        "(bool, int) -> int"
    );

    assert_eq!(
        sig(
            "rec_match_refutable_nested_with_wildcard",
            r#"(fn [^int n]
                 (let [xs '(1 2)]
                   (match {:user {:name "ada" :age n} :ok true :xs xs}
                     {:user {:keys [age]} :ok false :xs _} age
                     {:user {:name "ada" :age a} :ok true :xs (cons h _)} (+ a h)
                     _ 0)))"#
        ),
        "(int) -> int"
    );
}

#[test]
fn given_invalid_record_patterns_when_compiled_then_clear_diagnostics_are_returned() {
    let missing = refused(
        "rec_pat_missing_field",
        r#"(fn [] (let [{:keys [email]} {:name "ada" :age 30}] email))"#,
    );
    assert!(missing.contains("missing field `:email`"), "{missing}");

    let refutable_let = refused(
        "rec_pat_refutable_let",
        r#"(fn [] (let [{:ok true :age a} {:ok true :age 1}] a))"#,
    );
    assert!(refutable_let.contains("irrefutable"), "{refutable_let}");

    let refutable_fn = refused(
        "rec_pat_refutable_fn",
        r#"(fn [] (let [f (fn [{:val (some x)}] x)] (f {:val (some 1)})))"#,
    );
    assert!(refutable_fn.contains("irrefutable"), "{refutable_fn}");

    let refutable_loop = refused(
        "rec_pat_refutable_loop",
        r#"(fn [] (loop [{:i 0} {:i 0}] 1))"#,
    );
    assert!(refutable_loop.contains("irrefutable"), "{refutable_loop}");

    let empty_pat = refused("rec_pat_empty", r#"(fn [] (let [{} {:a 1}] 1))"#);
    assert!(empty_pat.contains("empty"), "{empty_pat}");

    let empty_keys = refused(
        "rec_pat_empty_keys",
        r#"(fn [] (let [{:keys []} {:a 1}] 1))"#,
    );
    assert!(empty_keys.contains("empty"), "{empty_keys}");

    let non_kw = refused("rec_pat_non_kw", r#"(fn [] (let [{"a" x} {:a 1}] x))"#);
    assert!(non_kw.contains("keyword"), "{non_kw}");

    let dup_key = refused(
        "rec_pat_dup_key",
        r#"(fn [] (let [{:a x :a y} {:a 1}] (+ x y)))"#,
    );
    assert!(dup_key.contains("duplicate"), "{dup_key}");

    let dup_keys_vec = refused(
        "rec_pat_dup_keys_vec",
        r#"(fn [] (let [{:keys [a a]} {:a 1}] a))"#,
    );
    assert!(dup_keys_vec.contains("duplicate"), "{dup_keys_vec}");

    let dup_keys_explicit = refused(
        "rec_pat_dup_keys_explicit",
        r#"(fn [] (let [{:keys [a] :a b} {:a 1}] (+ a b)))"#,
    );
    assert!(
        dup_keys_explicit.contains("duplicate"),
        "{dup_keys_explicit}"
    );

    let dup_var = refused(
        "rec_pat_dup_var",
        r#"(fn [] (let [{:a x :b x} {:a 1 :b 2}] x))"#,
    );
    assert!(dup_var.contains("duplicate"), "{dup_var}");

    let dup_var_keys = refused(
        "rec_pat_dup_var_keys",
        r#"(fn [] (let [{:keys [a] :b a} {:a 1 :b 2}] a))"#,
    );
    assert!(dup_var_keys.contains("duplicate"), "{dup_var_keys}");

    let non_exhaustive = refused(
        "rec_pat_non_exhaustive",
        r#"(fn [] (match {:ok true :n 1} {:ok true :n x} x))"#,
    );
    assert!(non_exhaustive.contains("exhaustive"), "{non_exhaustive}");
}

#[cfg(all(feature = "modules", feature = "macros"))]
#[test]
fn given_defn_with_record_destructuring_when_called_on_different_shapes_then_row_poly_succeeds() {
    let src = r#"
(defn adult? [{:keys [age]}]
  (>= age 18))
(defn check_both ^bool [^int a ^int b]
  (and (adult? {:age a :name "ada"})
       (adult? {:age b :active true :role "admin"})))
"#;
    let m = crate::declare_module(
        &crate::Dialect::new().with_standard_prelude(),
        "rec_defn_poly",
        src,
    )
    .unwrap_or_else(|d| panic!("{}", d.render("rec_defn_poly", src)));
    assert_eq!(
        m.get("check_both").unwrap().signature().to_string(),
        "(int, int) -> bool"
    );
    let lim = crate::Limits::unbounded(10_000);
    assert_eq!(
        m.get("check_both")
            .unwrap()
            .call(&[crate::Value::Int(21), crate::Value::Int(18)], &lim)
            .result
            .unwrap(),
        crate::Value::Bool(true)
    );
    assert_eq!(
        m.get("check_both")
            .unwrap()
            .call(&[crate::Value::Int(21), crate::Value::Int(12)], &lim)
            .result
            .unwrap(),
        crate::Value::Bool(false)
    );
}

#[test]
fn given_bare_unit_literal_and_hints_when_declared_then_inferred_evaluated_and_round_tripped() {
    let lim = crate::Limits::unbounded(10_000);

    let f_lit = crate::declare("ret_unit", "(fn [] unit)").expect("bare unit literal");
    assert_eq!(f_lit.signature().to_string(), "() -> unit");
    assert_eq!(f_lit.signature().ret, crate::BoundaryType::Unit);
    let out = f_lit.call(&[], &lim).result.expect("call ret_unit");
    assert_eq!(out, crate::Value::Unit);
    assert_eq!(out.to_string(), "unit");
    assert_eq!(out.type_name(), "unit");
    assert_eq!(crate::Value::from(()), crate::Value::Unit);

    let f_param = crate::declare("id_unit", "(fn [^unit x] x)").expect("^unit param hint");
    assert_eq!(f_param.signature().to_string(), "(unit) -> unit");
    assert_eq!(
        f_param.call(&[crate::Value::Unit], &lim).result.unwrap(),
        crate::Value::Unit
    );
    assert!(f_param.call(&[crate::Value::Int(0)], &lim).result.is_err());

    let f_ret = crate::declare("ret_hint_unit", "(fn ^unit [x] x)").expect("^unit ret hint");
    assert_eq!(f_ret.signature().to_string(), "(unit) -> unit");

    let f_rec = crate::declare("rec_unit", "(fn [^{:done unit} r] (:done r))")
        .expect("record field unit hint");
    assert_eq!(f_rec.signature().to_string(), "({:done unit}) -> unit");

    let bad_ret = crate::declare("bad_unit_ret", "(fn ^unit [] 1)");
    assert!(bad_ret.is_err(), "mismatched ^unit return hint must fail");

    let f_pat = crate::declare("match_unit", "(fn [u] (match u unit 42))")
        .expect("unit pattern should be exhaustive");
    assert_eq!(f_pat.signature().to_string(), "(unit) -> int");
    assert_eq!(
        f_pat.call(&[crate::Value::Unit], &lim).result.unwrap(),
        crate::Value::Int(42)
    );

    let f_let = crate::declare("let_unit", "(fn [u] (let [unit u] 1))")
        .expect("unit pattern should be irrefutable in let");
    assert_eq!(f_let.signature().to_string(), "(unit) -> int");
    assert_eq!(
        f_let.call(&[crate::Value::Unit], &lim).result.unwrap(),
        crate::Value::Int(1)
    );

    let f_const = crate::declare("const_units", "(fn [] '(unit unit))")
        .expect("constant list of unit should compile");
    assert_eq!(f_const.signature().to_string(), "() -> (list unit)");
    let restored_const = crate::CompiledFn::from_artifact_text(&f_const.to_artifact_text())
        .expect("const unit artifact round-trip");
    assert_eq!(restored_const.signature(), f_const.signature());
    assert_eq!(
        restored_const.call(&[], &lim).result.unwrap(),
        crate::Value::list(vec![crate::Value::Unit, crate::Value::Unit])
    );

    let restored_lit = crate::CompiledFn::from_artifact_text(&f_lit.to_artifact_text())
        .expect("LoadUnit artifact round-trip");
    assert_eq!(restored_lit.signature(), f_lit.signature());
    assert_eq!(
        restored_lit.call(&[], &lim).result.unwrap(),
        crate::Value::Unit
    );

    let restored_pat = crate::CompiledFn::from_artifact_text(&f_pat.to_artifact_text())
        .expect("PatRule::Unit artifact round-trip");
    assert_eq!(
        restored_pat
            .call(&[crate::Value::Unit], &lim)
            .result
            .unwrap(),
        crate::Value::Int(42)
    );
}

#[test]
fn given_unit_type_class_constraints_when_checked_then_eq_allowed_and_num_ord_key_rejected() {
    let lim = crate::Limits::unbounded(10_000);

    let f_eq = crate::declare("eq_unit", "(fn [] (= unit unit))").expect("unit is Eq");
    assert_eq!(
        f_eq.call(&[], &lim).result.unwrap(),
        crate::Value::Bool(true)
    );

    let f_ne = crate::declare("ne_unit", "(fn [] (!= unit unit))").expect("unit supports !=");
    assert_eq!(
        f_ne.call(&[], &lim).result.unwrap(),
        crate::Value::Bool(false)
    );

    let f_eq_param = crate::declare("eq_unit_param", "(fn [^unit a ^unit b] (= a b))")
        .expect("unit params are Eq");
    assert_eq!(
        f_eq_param
            .call(&[crate::Value::Unit, crate::Value::Unit], &lim)
            .result
            .unwrap(),
        crate::Value::Bool(true)
    );

    let f_eq_nested = crate::declare(
        "eq_unit_nested",
        "(fn [] (= {:done unit :tag 1} {:done unit :tag 1}))",
    )
    .expect("record containing unit is Eq");
    assert_eq!(
        f_eq_nested.call(&[], &lim).result.unwrap(),
        crate::Value::Bool(true)
    );

    assert!(
        crate::declare("num_unit", "(fn [] (+ unit unit))").is_err(),
        "unit must not satisfy Want::Num"
    );
    assert!(
        crate::declare("ord_lt_unit", "(fn [] (< unit unit))").is_err(),
        "unit must not satisfy Want::Ord"
    );
    assert!(
        crate::declare("ord_ge_unit", "(fn [] (>= unit unit))").is_err(),
        "unit must not satisfy Want::Ord"
    );
    assert!(
        crate::declare("map_key_unit", "(fn [] {unit 1})").is_err(),
        "unit must not be allowed as a map key"
    );
    assert!(
        crate::declare("set_elem_unit", "(fn [] #{unit})").is_err(),
        "unit must not be allowed as a set member"
    );
    assert_eq!(crate::Value::Unit.key(), None);
    assert_eq!(crate::Value::Unit.compare(&crate::Value::Unit), None);
    assert!(crate::BoundaryType::Unit.matches_value(&crate::Value::Unit));
    assert!(!crate::BoundaryType::Unit.matches_value(&crate::Value::Int(0)));
}

#[test]
fn given_compound_container_and_tuple_hints_when_declared_then_signatures_match() {
    assert_eq!(
        sig("opt_hint", r#"(fn ^(option text) [^(option text) x] x)"#),
        "((option text)) -> text?"
    );
    assert_eq!(
        sig("list_hint", r#"(fn ^(list int) [^(list int) xs] xs)"#),
        "((list int)) -> (list int)"
    );
    assert_eq!(
        sig(
            "list_rec_hint",
            r#"(fn ^(list {:id int}) [^(list {:id int}) xs] xs)"#
        ),
        "((list {:id int})) -> (list {:id int})"
    );
    assert_eq!(
        sig(
            "map_hints",
            r#"(fn ^(map text (list bool)) [^(map text (list bool)) m ^(map int text) _ ^(map bool int) _] m)"#
        ),
        "((map text (list bool)), (map int text), (map bool int)) -> (map text (list bool))"
    );
    assert_eq!(
        sig(
            "set_hints",
            r#"(fn ^(set text) [^(set text) s ^(set int) _ ^(set bool) _] s)"#
        ),
        "((set text), (set int), (set bool)) -> (set text)"
    );
    assert_eq!(
        sig(
            "tuple_hints",
            r#"(fn ^[int text bool] [^[int text] p] (let [[a b] p] [a b true]))"#
        ),
        "((tuple int text)) -> (tuple int text bool)"
    );
    assert_eq!(
        sig(
            "rec_compound_fields",
            r#"(fn ^{:items (list int) :opt (option float) :pair [text bool]} [^{:items (list int) :opt (option float) :pair [text bool]} r] r)"#
        ),
        "({:items (list int) :opt (option float) :pair (tuple text bool)}) -> {:items (list int) :opt (option float) :pair (tuple text bool)}"
    );

    let bad_list = refused("bad_list", r#"(fn ^(list text) [] '(1 2))"#);
    assert!(bad_list.contains("hinted ^(list text)"), "{bad_list}");

    let bad_tuple = refused("bad_tuple", r#"(fn ^[int text] [] [1 2])"#);
    assert!(bad_tuple.contains("hinted ^[int text]"), "{bad_tuple}");

    let bad_opt = refused("bad_opt", r#"(fn ^(option int) [] (some "a"))"#);
    assert!(bad_opt.contains("hinted ^(option int)"), "{bad_opt}");
}

#[test]
fn given_open_record_hints_in_params_when_declared_then_row_polymorphism_works() {
    assert_eq!(
        sig(
            "open_basic",
            r#"(fn [^(open {:email text}) ev] (:email ev))"#
        ),
        "({:email text, ...}) -> text"
    );
    assert_eq!(
        sig(
            "open_extra_access",
            r#"(fn [^(open {:email text}) ev] (str (:email ev) ":" (:name ev)))"#
        ),
        "({:email text :name text, ...}) -> text"
    );
    assert_eq!(
        sig(
            "open_in_containers",
            r#"(fn [^(option (open {:email text})) _
                    ^(list (open {:email text})) _
                    ^[(open {:email text}) int] _
                    ^(map text (open {:email text})) _
                    ^{:u (open {:email text})} _
                    ^(open {:u (open {:email text})}) _]
                true)"#
        ),
        "((option {:email text, ...}), (list {:email text, ...}), (tuple {:email text, ...} int), (map text {:email text, ...}), {:u {:email text, ...}}, {:u {:email text, ...}, ...}) -> bool"
    );

    let lim = crate::Limits::unbounded(10_000);
    let f = crate::declare(
        "open_call",
        r#"(fn [^(open {:email text}) ev] (:email ev))"#,
    )
    .expect("open record param should compile");
    let rec = crate::Value::record(std::collections::BTreeMap::from([
        (std::sync::Arc::from("email"), crate::Value::text("a@b.c")),
        (std::sync::Arc::from("extra"), crate::Value::Int(99)),
    ]));
    assert_eq!(
        f.call(&[rec], &lim).result.unwrap(),
        crate::Value::text("a@b.c")
    );
}

#[test]
fn given_invalid_compound_hints_when_compiled_then_compile_time_diagnostics_are_returned() {
    for src in [
        r#"(fn [^(map float int) m] m)"#,
        r#"(fn [^(map unit int) m] m)"#,
        r#"(fn [^(map (list int) int) m] m)"#,
        r#"(fn [^(map {:a int} int) m] m)"#,
    ] {
        let err = refused("bad_map_key", src);
        assert!(err.contains("map key"), "{src} -> {err}");
    }

    for src in [
        r#"(fn [^(set float) s] s)"#,
        r#"(fn [^(set unit) s] s)"#,
        r#"(fn [^(set (list text)) s] s)"#,
    ] {
        let err = refused("bad_set_elem", src);
        assert!(err.contains("set"), "{src} -> {err}");
    }

    for src in [r#"(fn ^[] [] 1)"#, r#"(fn ^[int] [x] x)"#] {
        let err = refused("bad_tuple_len", src);
        assert!(err.contains("tuple"), "{src} -> {err}");
    }

    for src in [r#"(fn [^{} x] x)"#, r#"(fn [^(open {}) x] x)"#] {
        let err = refused("empty_rec", src);
        assert!(err.contains("empty"), "{src} -> {err}");
    }

    for src in [
        r#"(fn ^(open {:email text}) [x] x)"#,
        r#"(fn ^(option (open {:email text})) [x] x)"#,
        r#"(fn ^(list (open {:email text})) [x] x)"#,
        r#"(fn ^[(open {:email text}) int] [x] x)"#,
        r#"(fn ^(map text (open {:email text})) [x] x)"#,
        r#"(fn ^{:u (open {:email text})} [x] x)"#,
    ] {
        let err = refused("open_in_ret", src);
        assert!(err.contains("open"), "{src} -> {err}");
    }

    for src in [
        r#"(fn [^(open int) x] x)"#,
        r#"(fn [^(list) x] x)"#,
        r#"(fn [^(list int text) x] x)"#,
        r#"(fn [^(map text) x] x)"#,
        r#"(fn [^(option) x] x)"#,
        r#"(fn [^(set int text) x] x)"#,
        r#"(fn [^() x] x)"#,
    ] {
        let _ = refused("malformed_hint", src);
    }
}

#[cfg(feature = "io")]
#[test]
fn given_io_compound_hints_when_declared_then_payload_is_checked_and_direct_style_works() {
    assert_eq!(
        sig("io_unit", r#"(fn ^(io unit) [] unit)"#),
        "() -> (io unit)"
    );
    assert_eq!(
        sig("io_text", r#"(fn ^(io text) [] "ok")"#),
        "() -> (io text)"
    );
    assert_eq!(sig("io_wild", r#"(fn ^(io _) [] 42)"#), "() -> (io int)");
    assert_eq!(
        sig(
            "io_opt",
            r#"(fn ^(io (option text)) [^bool b] (if b (some "ok") nil))"#
        ),
        "(bool) -> (io text?)"
    );

    let d = crate::Dialect::new()
        .command(crate::CommandSig::new(
            "notify",
            vec![crate::CommandType::Scalar(crate::BoundaryType::Text)],
            crate::CommandType::unit(),
        ))
        .command(crate::CommandSig::new(
            "fetch",
            vec![crate::CommandType::Scalar(crate::BoundaryType::Text)],
            crate::CommandType::Scalar(crate::BoundaryType::Text),
        ));

    let f_unit = crate::declare_with(
        &d,
        "do_notify",
        r#"(fn ^(io unit) [^text msg] (! (notify msg)))"#,
    )
    .expect("^(io unit) direct-style should compile");
    assert_eq!(f_unit.signature().to_string(), "(text) -> (io unit)");

    let f_text = crate::declare_with(
        &d,
        "do_fetch",
        r#"(fn ^(io text) [^text k] (let [v (! (fetch k))] (str "got:" v)))"#,
    )
    .expect("^(io text) direct-style should compile");
    assert_eq!(f_text.signature().to_string(), "(text) -> (io text)");

    let f_pure_io = crate::declare("pure_io_text", r#"(fn ^(io text) [^text s] (str "hi " s))"#)
        .expect("^(io text) pure body should auto-wrap");
    let step = f_pure_io.step(
        &[crate::Value::text("ada")],
        &crate::Journal::new(),
        &crate::ChainLimits::unbounded(10_000),
    );
    assert_eq!(
        step.result.unwrap(),
        crate::StepResult::Done(crate::Value::text("hi ada"))
    );

    let bad_payload = refused("bad_io_payload", r#"(fn ^(io text) [^int x] x)"#);
    assert!(
        bad_payload.contains("hinted ^(io text)") && bad_payload.contains("(io int)"),
        "{bad_payload}"
    );

    let bad_unit = refused("bad_io_unit", r#"(fn ^(io unit) [] "nope")"#);
    assert!(
        bad_unit.contains("hinted ^(io unit)") && bad_unit.contains("(io text)"),
        "{bad_unit}"
    );

    for src in [
        r#"(fn [^(io text) x] x)"#,
        r#"(fn [^(io _) x] x)"#,
        r#"(fn ^(list (io text)) [x] x)"#,
        r#"(fn ^(option (io int)) [x] x)"#,
        r#"(fn ^[(io int) text] [x] x)"#,
        r#"(fn ^(map text (io int)) [x] x)"#,
        r#"(fn ^{:k (io int)} [x] x)"#,
        r#"(fn [^(open {:k (io int)}) x] x)"#,
        r#"(fn ^(io (io int)) [] 1)"#,
    ] {
        let err = refused("io_disallowed", src);
        assert!(err.contains("io"), "{src} -> {err}");
    }

    let io_open_ret = refused("io_open_ret", r#"(fn ^(io (open {:email text})) [x] x)"#);
    assert!(io_open_ret.contains("open"), "{io_open_ret}");
}

#[cfg(feature = "pipe")]
#[test]
fn given_pipe_compound_hints_when_declared_then_pipe_types_unify() {
    assert_eq!(
        sig("pipe_hint", r#"(fn ^(pipe int) [^(pipe int) p] p)"#),
        "((pipe int)) -> (pipe int)"
    );
    assert_eq!(
        sig(
            "pipe_open_param",
            r#"(fn [^(pipe (open {:email text})) p] (pipe/map p (fn [e] (:email e))))"#
        ),
        "((pipe {:email text, ...})) -> (pipe text)"
    );
    let bad_pipe_ret = refused(
        "pipe_open_ret",
        r#"(fn ^(pipe (open {:email text})) [p] p)"#,
    );
    assert!(bad_pipe_ret.contains("open"), "{bad_pipe_ret}");

    let bad_pipe_io = refused("pipe_io", r#"(fn [^(pipe (io int)) p] p)"#);
    assert!(bad_pipe_io.contains("io"), "{bad_pipe_io}");
}

#[cfg(all(feature = "modules", feature = "macros", feature = "io"))]
#[test]
fn given_defn_with_compound_hints_when_declared_in_module_then_signatures_match() {
    let src = r#"
(defn ping ^(io unit) [^text _msg]
  unit)
(defn greet ^(io text) [^(open {:email text}) ev]
  (str "hi " (:email ev)))
(defn pair ^[int text] [^int n ^text s]
  [n s])
(defn tags ^(list text) [^text t]
  (cons t '()))
"#;
    let m = crate::declare_module(
        &crate::Dialect::new().with_standard_prelude(),
        "compound_defn",
        src,
    )
    .unwrap_or_else(|d| panic!("{}", d.render("compound_defn", src)));
    assert_eq!(
        m.get("ping").unwrap().signature().to_string(),
        "(text) -> (io unit)"
    );
    assert_eq!(
        m.get("greet").unwrap().signature().to_string(),
        "({:email text, ...}) -> (io text)"
    );
    assert_eq!(
        m.get("pair").unwrap().signature().to_string(),
        "(int, text) -> (tuple int text)"
    );
    assert_eq!(
        m.get("tags").unwrap().signature().to_string(),
        "(text) -> (list text)"
    );

    let bad = r#"(defn bad ^(open {:email text}) [x] x)"#;
    let err = crate::declare_module(
        &crate::Dialect::new().with_standard_prelude(),
        "bad_defn",
        bad,
    )
    .expect_err("open record in defn return must fail")
    .render("bad_defn", bad);
    assert!(err.contains("open"), "{err}");
}

#[test]
fn given_adversarial_wide_bool_tuple_match_when_checked_then_complexity_limit_stops_quickly() {
    let cols = 20;
    let params: Vec<String> = (0..cols).map(|i| format!("^bool b{i}")).collect();
    let tuple_expr: Vec<String> = (0..cols).map(|i| format!("b{i}")).collect();
    let mut arms = Vec::new();
    for col in 0..cols {
        for val in ["true", "false"] {
            let mut pat = vec!["_"; cols];
            pat[col] = val;
            arms.push(format!("[{}] 1", pat.join(" ")));
        }
    }
    let src = format!(
        "(fn [{}] (match [{}] {}))",
        params.join(" "),
        tuple_expr.join(" "),
        arms.join(" ")
    );
    let err = crate::declare("wide_match", &src)
        .expect_err("adversarial wide match should hit complexity limit")
        .render("wide_match", &src);
    assert!(err.contains("complexity limit"), "{err}");
}
