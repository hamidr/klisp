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
fn given_a_wrong_argument_type_to_a_built_in_when_declared_then_the_argument_is_blamed() {
    let text = refused("f", r#"(fn [x] (to_float "a"))"#);
    assert!(
        text.contains("line 1, col 19: expected int, found text"),
        "{text}"
    );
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

    let no_sigs = std::collections::BTreeMap::new();
    let bad_defs = vec![parse_def("fix1", "(fn [f x] (partial f x))")];
    let err = crate::typer::check_module_defs(
        &bad_defs,
        &no_sigs,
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
        &no_sigs,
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
        &no_sigs,
        #[cfg(feature = "io")]
        &[],
        #[cfg(feature = "pipe")]
        &[],
    )
    .expect("module def named partial should shadow core partial");
    assert!(shadowed.partial_arities.is_empty());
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
