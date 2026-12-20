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
    let map = refused("f", "(fn [x] (hmap 1 x))");
    assert!(map.contains("open type"), "{map}");
    assert_eq!(sig("f", "(fn [] (hmap 1 2))"), "() -> (map int int)");
    assert_eq!(sig("f", "(fn [] #{1 2})"), "() -> (set int)");
    let char_set = refused("f", r"(fn [] #{\a})");
    assert!(
        char_set.contains("the result has type (set char), which is not a boundary type"),
        "{char_set}"
    );
}

#[test]
fn given_a_wrong_argument_type_to_a_built_in_when_declared_then_the_argument_is_blamed() {
    let text = refused("f", r#"(fn [x] (to-float "a"))"#);
    assert!(
        text.contains("line 1, col 19: expected int, found text"),
        "{text}"
    );
}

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

fn io_sig(name: &str, source: &str) -> String {
    let d = io_dialect();
    match crate::compile_with(&d, name, source) {
        Ok(c) => c.signature.to_string(),
        Err(diag) => panic!("{}", diag.render(name, source)),
    }
}

#[test]
fn io_effect_typing_infers_io_row_for_commands_and_higher_order_callbacks() {
    assert_eq!(io_sig("f", "(fn [x] (fetch x))"), "(int) -> text ! {io}");
    assert_eq!(
        io_sig("f", "(fn [x] (+ (get_balance x) 1))"),
        "(int) -> int ! {io}"
    );
    assert_eq!(io_sig("f", "(fn [x] (+ x 1))"), "(int) -> int");
    assert_eq!(
        io_sig(
            "f",
            "(fn [a b]
               (fold (fn [uid acc] (+ acc (get_balance uid)))
                     0
                     (cons a (cons b []))))"
        ),
        "(int, int) -> int ! {io}"
    );
    assert_eq!(
        io_sig(
            "f",
            "(fn [x]
               (let [items (map (fn [id] (get_balance id)) (cons x []))]
                 (match (car items) nil 0 (some v) v)))"
        ),
        "(int) -> int ! {io}"
    );
}

fn pipe_dialect() -> crate::Dialect {
    use crate::{BoundaryType, CommandSig, CommandType};
    io_dialect().pipe_source(CommandSig::new(
        "sse_events",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Int),
    ))
}

fn pipe_sig(name: &str, source: &str) -> String {
    let d = pipe_dialect();
    match crate::compile_with(&d, name, source) {
        Ok(c) => c.signature.to_string(),
        Err(diag) => panic!("{}", diag.render(name, source)),
    }
}

fn pipe_core_ret(name: &str, source: &str) -> String {
    let d = pipe_dialect();
    match crate::compile_core_with(&d, name, source) {
        Ok(c) => c.inferred.arena.render_type(c.inferred.ret),
        Err(diag) => panic!("{}", diag.render(name, source)),
    }
}

fn pipe_refused(name: &str, source: &str) -> String {
    let d = pipe_dialect();
    match crate::compile_with(&d, name, source) {
        Ok(c) => panic!("`{source}` was accepted as {}", c.signature),
        Err(diag) => diag.render(name, source),
    }
}

#[test]
fn pipe_type_rules_sources_operators_and_terminals() {
    // Pure sources
    assert_eq!(
        pipe_core_ret("f", "(fn [x] (pipe/from-list (cons x [])))"),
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
            r#"(fn [n] (pipe/unfold n (fn [s] (if (< s 3) (some (tuple "v" (+ s 1))) nil))))"#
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
            r#"(fn [] (pipe/filter-map (pipe/once 1) (fn [x] (if (> x 0) (some "pos") nil))))"#
        ),
        "(pipe text)"
    );
    assert_eq!(
        pipe_core_ret(
            "f",
            "(fn [] (pipe/flat-map (pipe/once 1) (fn [x] (pipe/once (+ x 1)))))"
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
            "(fn [] (pipe/take-while (pipe/once 1) (fn [x] (< x 10))))"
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
            "(fn [] (pipe/merge (cons (pipe/once 1) (cons (pipe/once 2) []))))"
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
        pipe_core_ret("f", "(fn [] (pipe/chunks-timeout (pipe/once 1) 10 500))"),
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
        pipe_core_ret("f", "(fn [] (pipe/delay-by (pipe/once 1) 100))"),
        "(pipe int)"
    );
    // Effectful operator & terminals
    assert_eq!(
        pipe_core_ret("f", "(fn [] (pipe/map (pipe/once 1) (fn [id] (fetch id))))"),
        "(pipe text)"
    );
    assert_eq!(
        pipe_sig(
            "f",
            "(fn [n]
               (let [p (pipe/take (pipe/iterate n (fn [x] (+ x 1))) 5)
                     (tuple sum cnt) (pipe/fold p (tuple 0 0) (fn [acc x] (let [(tuple s c) acc] (tuple (+ s x) (+ c 1)))))]
                 (+ sum cnt)))"
        ),
        "(int) -> int ! {io}"
    );
    assert_eq!(
        pipe_sig(
            "f",
            "(fn [n]
               (let [xs (pipe/collect (pipe/once (+ n 1)))]
                 (fold (fn [x acc] (+ x acc)) 0 xs)))"
        ),
        "(int) -> int ! {io}"
    );
    assert_eq!(
        pipe_sig("f", "(fn [url] (pipe/first (sse_events url)))"),
        "(text) -> int? ! {io}"
    );
    assert_eq!(
        pipe_sig("f", "(fn [url] (pipe/count (sse_events url)))"),
        "(text) -> int ! {io}"
    );
    assert_eq!(
        pipe_sig(
            "f",
            "(fn [n]
               (pipe/for-each (pipe/once (+ n 1)) (fn [id] (fetch id))))"
        ),
        "(int) -> int ! {io}"
    );
}

#[test]
fn pipe_type_rules_equatability_and_boundary_support() {
    let eq_err = pipe_refused("f", "(fn [] (= (pipe/once 1) (pipe/once 1)))");
    assert!(
        eq_err.contains("values of type (pipe int) cannot be compared with `=` or `!=`"),
        "{eq_err}"
    );
    let ne_err = pipe_refused(
        "f",
        "(fn [] (!= (tuple 1 (pipe/once 1)) (tuple 1 (pipe/once 2))))",
    );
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
  (fn [start]
    (pipe/fold (build_stream start) 0 (fn [acc x] (+ acc x)))))
"#;
        let module = crate::declare_module(&pipe_dialect(), "m", mod_src).unwrap();
        let build = module.get("build_stream").unwrap();
        assert_eq!(build.signature().to_string(), "(int) -> (pipe int)");
        let run = module.get("run_stream").unwrap();
        assert_eq!(run.signature().to_string(), "(int) -> int ! {io}");
    }
}

#[test]
fn pipe_type_rules_allow_io_and_fail_in_every_stage_callback() {
    for (op, expr) in [
        (
            "pipe/iterate",
            "(fn [x] (pipe/count (pipe/iterate x (fn [a] (get_balance a)))))",
        ),
        (
            "pipe/unfold",
            "(fn [x] (pipe/count (pipe/unfold x (fn [s] (some (tuple (get_balance s) s))))))",
        ),
        (
            "pipe/map",
            "(fn [x] (pipe/count (pipe/map (pipe/once x) (fn [a] (get_balance a)))))",
        ),
        (
            "pipe/filter",
            "(fn [x] (pipe/count (pipe/filter (pipe/once x) (fn [a] (> (get_balance a) 0)))))",
        ),
        (
            "pipe/filter-map",
            "(fn [x] (pipe/count (pipe/filter-map (pipe/once x) (fn [a] (some (get_balance a))))))",
        ),
        (
            "pipe/flat-map",
            "(fn [x] (pipe/count (pipe/flat-map (pipe/once x) (fn [a] (pipe/once (get_balance a))))))",
        ),
        (
            "pipe/scan",
            "(fn [x] (pipe/count (pipe/scan (pipe/once x) 0 (fn [acc a] (+ acc (get_balance a))))))",
        ),
        (
            "pipe/take-while",
            "(fn [x] (pipe/count (pipe/take-while (pipe/once x) (fn [a] (> (get_balance a) 0)))))",
        ),
        (
            "pipe/fold",
            "(fn [x] (pipe/fold (pipe/once x) 0 (fn [acc a] (+ acc (get_balance a)))))",
        ),
    ] {
        assert_eq!(
            pipe_sig("f", expr),
            "(int) -> int ! {io}",
            "expected io effect on {op}"
        );
    }

    assert_eq!(
        pipe_sig(
            "f",
            "(fn [x]
               (let [p (pipe/map (pipe/once (+ x 1))
                                 (fn [id] (if (< id 0) (fail \"neg\") (+ (get_balance id) 10))))]
                 (pipe/fold p 0 (fn [acc v] (+ acc v)))))"
        ),
        "(int) -> int ! {io, fail text}"
    );
    assert_eq!(
        pipe_sig(
            "f",
            "(fn [x]
               (let [p (pipe/map (pipe/once (+ x 1))
                                 (fn [id] (if (< id 0) (fail \"neg\") id)))]
                 (recover (pipe/fold p 0 (fn [acc v] (+ acc v)))
                   _ 0)))"
        ),
        "(int) -> int ! {io}"
    );
    assert_eq!(
        pipe_sig(
            "f",
            "(fn [x]
               (pipe/for-each (pipe/once (+ x 1))
                              (fn [id] (fetch id))))"
        ),
        "(int) -> int ! {io}"
    );
    assert_eq!(
        pipe_sig(
            "f",
            "(fn [x]
               (let [add_fetched (fn [base id] (+ base (get_balance id)))
                     p (pipe/map (pipe/once (+ x 1))
                                 (fn [v] (add_fetched (get_balance x) v)))]
                 (pipe/fold p 0 +)))"
        ),
        "(int) -> int ! {io}"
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

    let f_const = crate::declare("const_units", "(fn [] [unit unit])")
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
fn given_io_commands_with_return_hints_when_declared_then_payload_and_io_effect_are_checked() {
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

    let f_unit = crate::declare_with(&d, "do_notify", r#"(fn ^unit [^text msg] (notify msg))"#)
        .expect("^unit direct-style should compile");
    assert_eq!(f_unit.signature().to_string(), "(text) -> unit ! {io}");

    let f_text = crate::declare_with(
        &d,
        "do_fetch",
        r#"(fn ^text [^text k] (let [v (fetch k)] (str "got:" v)))"#,
    )
    .expect("^text direct-style should compile");
    assert_eq!(f_text.signature().to_string(), "(text) -> text ! {io}");
}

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
            arms.push(format!("(tuple {}) 1", pat.join(" ")));
        }
    }
    let src = format!(
        "(fn [{}] (match (tuple {}) {}))",
        params.join(" "),
        tuple_expr.join(" "),
        arms.join(" ")
    );
    let err = crate::declare("wide_match", &src)
        .expect_err("adversarial wide match should hit complexity limit")
        .render("wide_match", &src);
    assert!(err.contains("complexity limit"), "{err}");
}

#[test]
fn given_5000_binding_let_chain_when_inferred_on_256kib_stack_then_succeeds() {
    let mut binds = String::from("a 1");
    for _ in 0..5000 {
        binds.push_str(" a (tuple a 0)");
    }
    let src = format!("(fn [] (let [{binds}] a))");
    let limits = crate::SourceLimits {
        max_bytes: 128 * 1024,
        ..crate::SourceLimits::default()
    };
    let form = crate::syntax::parse_form(&src, limits).expect("parse");
    let aliases = crate::lower::TypeAliases::new();
    let lowered =
        crate::lower::lower_form_to_ir(&form, &aliases, crate::lower::Reservation::none())
            .expect("lower");
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let inf = crate::typer::check_lambda(
                &lowered.ir,
                &aliases,
                "let5000",
                lowered.root,
                &[],
                &[],
                &[],
            )
            .expect("infer let5000");
            assert!(
                inf.arena.node_count() < 20_000,
                "nodes: {}",
                inf.arena.node_count()
            );
        })
        .expect("spawn");
    handle.join().expect("thread should not overflow");
}

#[test]
fn given_600_distinct_binding_let_chain_when_inferred_on_256kib_stack_then_succeeds() {
    let mut binds = String::from("a0 1");
    for i in 1..=600 {
        binds.push_str(&format!(" a{i} (tuple a{} 0)", i - 1));
    }
    let src = format!("(fn [] (let [{binds}] a600))");
    let form = crate::syntax::parse_form(&src, crate::SourceLimits::default()).expect("parse");
    let aliases = crate::lower::TypeAliases::new();
    let lowered =
        crate::lower::lower_form_to_ir(&form, &aliases, crate::lower::Reservation::none())
            .expect("lower");
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let inf = crate::typer::check_lambda(
                &lowered.ir,
                &aliases,
                "let600",
                lowered.root,
                &[],
                &[],
                &[],
            )
            .expect("infer let600");
            let sig = crate::signature::from_inferred(&inf, None, &lowered.ir, lowered.root)
                .expect("copy out boundary signature");
            assert!(sig.params.is_empty());
        })
        .expect("spawn");
    handle.join().expect("thread should not overflow");
}

#[cfg(any(feature = "modules", feature = "include"))]
#[test]
fn given_250_level_deftype_alias_chain_when_inferred_on_256kib_stack_then_succeeds() {
    let mut defs = Vec::new();
    for i in 0..250 {
        let src = format!("(deftype A{i} (list A{}))", i + 1);
        let form = crate::syntax::parse_form(&src, crate::SourceLimits::default()).expect("parse");
        defs.push(("alias_chain".to_string(), form));
    }
    let leaf = crate::syntax::parse_form("(deftype A250 int)", crate::SourceLimits::default())
        .expect("parse leaf");
    defs.push(("alias_chain".to_string(), leaf));
    let aliases = crate::lower::resolve_type_aliases(&defs, &std::collections::BTreeSet::new())
        .expect("resolve 250-level alias chain");
    let form = crate::syntax::parse_form("(fn [^A0 x] x)", crate::SourceLimits::default())
        .expect("parse fn");
    let lowered =
        crate::lower::lower_form_to_ir(&form, &aliases, crate::lower::Reservation::none())
            .expect("lower");
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let inf = crate::typer::check_lambda(
                &lowered.ir,
                &aliases,
                "alias250",
                lowered.root,
                &[],
                &[],
                &[],
            )
            .expect("infer alias250");
            let sig =
                crate::signature::from_inferred(&inf, Some(&aliases), &lowered.ir, lowered.root)
                    .expect("copy out signature");
            assert_eq!(sig.params.len(), 1);
            assert_eq!(sig.params[0], sig.ret);
        })
        .expect("spawn");
    handle.join().expect("thread should not overflow");
}

#[cfg(any(feature = "modules", feature = "include"))]
#[test]
fn given_25_level_alias_doubling_when_inferred_then_under_100ms_and_under_100_arena_nodes() {
    let mut defs = Vec::new();
    defs.push((
        "doubling".to_string(),
        crate::syntax::parse_form("(deftype A0 int)", crate::SourceLimits::default()).expect("A0"),
    ));
    for i in 1..=25 {
        let src = format!("(deftype A{i} (tuple A{} A{}))", i - 1, i - 1);
        defs.push((
            "doubling".to_string(),
            crate::syntax::parse_form(&src, crate::SourceLimits::default()).expect("Ai"),
        ));
    }
    let start = std::time::Instant::now();
    let aliases = crate::lower::resolve_type_aliases(&defs, &std::collections::BTreeSet::new())
        .expect("resolve doubling aliases");
    let form = crate::syntax::parse_form(
        "(fn [^A25 x] (let [y x] 0))",
        crate::SourceLimits::default(),
    )
    .expect("parse fn");
    let lowered =
        crate::lower::lower_form_to_ir(&form, &aliases, crate::lower::Reservation::none())
            .expect("lower");
    let inf = crate::typer::check_lambda(
        &lowered.ir,
        &aliases,
        "doubling25",
        lowered.root,
        &[],
        &[],
        &[],
    )
    .expect("infer doubling25");
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_millis(100),
        "25-level alias doubling took {elapsed:?}"
    );
    assert!(
        inf.arena.node_count() < 100,
        "expected < 100 TypeArena nodes, got {}",
        inf.arena.node_count()
    );
}

#[test]
fn given_deep_forms_in_ir_when_inferred_on_256kib_stack_then_succeeds() {
    use crate::ast::Pos;
    use crate::ir::{ExprNode, IrArena, LambdaNode, ParamNode, PatNode};
    use crate::syntax::SymbolOrigin;

    let pos = Pos { line: 1, col: 1 };
    let depth = 500;

    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let aliases = crate::lower::TypeAliases::new();

            let mut ir = IrArena::new();
            let x = ir.intern_str("x");
            let a = ir.intern_str("a");
            let mut cur = ir.push_expr(ExprNode::Int(0), pos);
            for _ in 0..depth {
                let cond = ir.push_expr(ExprNode::Bool(true), pos);
                let alt = ir.push_expr(ExprNode::Int(1), pos);
                cur = ir.push_expr(
                    ExprNode::If {
                        cond,
                        then_br: cur,
                        else_br: alt,
                    },
                    pos,
                );
            }
            for _ in 0..depth {
                let pat = ir.push_pat(PatNode::Wild, pos);
                let (arms_start, arms_len) = ir.push_match_arm_slice(&[crate::ir::MatchArm {
                    pat,
                    guard: None,
                    body: cur,
                }]);
                let scrut = ir.push_expr(ExprNode::Int(0), pos);
                cur = ir.push_expr(
                    ExprNode::Match {
                        scrutinee: scrut,
                        arms_start,
                        arms_len,
                    },
                    pos,
                );
            }
            for _ in 0..depth {
                let pat = ir.push_pat(PatNode::Var(x, SymbolOrigin::User), pos);
                let init = ir.push_expr(ExprNode::Int(0), pos);
                let (binds_start, binds_len) = ir.push_pat_expr_slice(&[(pat, init)]);
                cur = ir.push_expr(
                    ExprNode::Loop {
                        binds_start,
                        binds_len,
                        body: cur,
                    },
                    pos,
                );
            }
            for _ in 0..depth {
                let (fields_start, fields_len) = ir.push_field_expr_slice(&[(a, cur)]);
                let rec = ir.push_expr(
                    ExprNode::Record {
                        fields_start,
                        fields_len,
                    },
                    pos,
                );
                cur = ir.push_expr(
                    ExprNode::GetField {
                        target: rec,
                        field: a,
                    },
                    pos,
                );
            }
            for _ in 0..depth {
                let err_val = ir.push_expr(ExprNode::Text(a), pos);
                let fail_e = ir.push_expr(ExprNode::Fail(err_val), pos);
                let cond = ir.push_expr(ExprNode::Bool(true), pos);
                let body = ir.push_expr(
                    ExprNode::If {
                        cond,
                        then_br: cur,
                        else_br: fail_e,
                    },
                    pos,
                );
                let wild = ir.push_pat(PatNode::Wild, pos);
                let fallback = ir.push_expr(ExprNode::Int(0), pos);
                let (arms_start, arms_len) = ir.push_pat_expr_slice(&[(wild, fallback)]);
                cur = ir.push_expr(
                    ExprNode::Recover {
                        body,
                        arms_start,
                        arms_len,
                    },
                    pos,
                );
            }
            let mut root = ir.push_lambda(LambdaNode {
                params_start: 0,
                params_len: 0,
                body: cur,
                ret_hint: None,
                pos,
            });
            for _ in 0..depth {
                let (pstart, plen) = ir.push_params(&[ParamNode {
                    name: x,
                    origin: SymbolOrigin::User,
                    hint: None,
                    pos,
                }]);
                let lam_e = ir.push_expr(ExprNode::Lambda(root), pos);
                root = ir.push_lambda(LambdaNode {
                    params_start: pstart,
                    params_len: plen,
                    body: lam_e,
                    ret_hint: None,
                    pos,
                });
            }
            let inf = crate::typer::check_lambda(&ir, &aliases, "deep_all", root, &[], &[], &[])
                .expect("infer deep forms");
            assert_eq!(inf.params.len(), 1);
        })
        .expect("spawn");
    handle.join().expect("thread should not overflow");
}

#[test]
fn given_partial_call_when_declared_then_refused_with_diagnostic() {
    let err = crate::declare("use_partial", "(fn [x] ((partial + 1) x))")
        .expect_err("partial must be rejected after ADR-048 T2");
    assert!(
        !err.message.is_empty(),
        "expected diagnostic message for partial refusal"
    );
}

#[test]
fn given_hash_fn_shorthand_when_declared_then_refused_with_diagnostic() {
    let err = crate::declare("use_hash_fn", "#fn (+ % 1)")
        .expect_err("#fn must be rejected after ADR-048 T2");
    assert!(
        !err.message.is_empty(),
        "expected diagnostic message for #fn refusal"
    );
}

#[test]
fn given_inline_fn_type_hint_when_declared_then_checks_higher_order_fn() {
    let lim = crate::Limits::unbounded(10_000);
    crate::compile_core("apply_int", "(fn ^int [^(fn [int] int) f ^int x] (f x))")
        .expect("inline ^(fn [int] int) must typecheck");
    let use_apply = crate::declare(
        "use_apply",
        "(fn [x] (let [apply (fn ^int [^(fn [int] int) f ^int n] (f n))] (apply (fn [v] (+ v 1)) x)))",
    )
    .expect("inline ^(fn [int] int) in let must compile");
    assert_eq!(
        use_apply.call(&[crate::Value::Int(41)], &lim).result,
        Ok(crate::Value::Int(42))
    );

    crate::compile_core("apply_poly", "(fn ^a [^(fn [a] a) f ^a x] (f x))")
        .expect("inline ^(fn [a] a) must typecheck");
    assert_eq!(
        crate::declare(
            "use_apply_poly",
            "(fn [] (let [ap (fn ^a [^(fn [a] a) f ^a x] (f x))] (tuple (ap (fn [n] (+ n 1)) 41) (ap (fn [s] s) \"ok\"))))",
        )
        .expect("polymorphic inline fn hint must be reusable at int and text")
        .call(&[], &lim)
        .result,
        Ok(crate::Value::tuple(vec![
            crate::Value::Int(42),
            crate::Value::text("ok"),
        ]))
    );

    let bad_ret = crate::compile_core("bad_fn_hint", "(fn ^int [^(fn [int] text) f ^int x] (f x))");
    assert!(
        bad_ret.is_err(),
        "inline ^(fn [int] text) returning into ^int must be rejected"
    );
}

#[test]
fn given_inline_fn_effect_row_hints_when_declared_then_enforces_io_fail_and_row_var() {
    let with_io = crate::compile_core(
        "with_io",
        "(fn ^int [^(fn [int] int ! #{io}) f ^int x] (f x))",
    )
    .expect("inline ^(fn [int] int ! #{io}) must typecheck");
    assert!(
        with_io
            .inferred
            .arena
            .effect_row(with_io.inferred.effects)
            .has_io(),
        "calling ^(fn [int] int ! #{{io}}) must propagate io effect"
    );

    let with_fail = crate::compile_core(
        "with_fail",
        "(fn ^int [^(fn [int] int ! #{(fail text)}) f ^int x] (f x))",
    )
    .expect("inline ^(fn [int] int ! #{(fail text)}) must typecheck");
    assert!(
        !with_fail
            .inferred
            .arena
            .effect_row(with_fail.inferred.effects)
            .fails
            .is_empty(),
        "calling ^(fn [int] int ! #{{(fail text)}}) must propagate fail effect"
    );

    let with_row_var = crate::compile_core(
        "with_row_var",
        "(fn ^int [^(fn [int] int ! e) f ^int x] (f x))",
    )
    .expect("inline ^(fn [int] int ! e) must typecheck");
    assert!(
        with_row_var
            .inferred
            .arena
            .effect_row(with_row_var.inferred.effects)
            .tail
            .is_some(),
        "calling ^(fn [int] int ! e) must propagate effect row variable"
    );

    let pure_cb_called_with_fail = crate::declare(
        "pure_cb_bad",
        "(fn [] (let [run (fn ^int [^(fn [int] int) f ^int x] (f x))] (run (fn [n] (fail \"boom\")) 1)))",
    );
    assert!(
        pure_cb_called_with_fail.is_err(),
        "passing effectful fn to pure ^(fn [int] int) parameter must be rejected"
    );
}

#[test]
fn given_inline_rigid_type_var_on_fn_when_polymorphic_then_succeeds_and_rejects_int_unification() {
    let lim = crate::Limits::unbounded(10_000);
    crate::compile_core("first_poly", "(fn ^a [^a x ^a y] x)")
        .expect("(fn ^a [^a x ^a y] x) must typecheck");

    let let_poly = crate::declare(
        "let_first_poly",
        "(fn [] (let [first (fn ^a [^a x ^a y] x)] (tuple (first 1 2) (first \"a\" \"b\"))))",
    )
    .expect("let-bound fn with rigid ^a must generalize for multiple call sites");
    assert_eq!(
        let_poly.call(&[], &lim).result,
        Ok(crate::Value::tuple(vec![
            crate::Value::Int(1),
            crate::Value::text("a"),
        ]))
    );

    let bad_add = crate::compile_core("bad_rigid_add", "(fn ^a [^a x ^a y] (+ x y))");
    assert!(
        bad_add.is_err(),
        "rigid ^a in (fn ^a [^a x ^a y] (+ x y)) must not unify with int"
    );

    let bad_mismatch = crate::compile_core("bad_rigid_mismatch", "(fn ^a [^a x ^b y] y)");
    assert!(
        bad_mismatch.is_err(),
        "rigid ^b must not unify with rigid ^a return hint"
    );

    let bad_escape = crate::compile_core(
        "bad_rigid_escape",
        "(fn [outer] (let [bad (fn ^a [^a x] (if true x outer))] (bad 1)))",
    );
    assert!(
        bad_escape.is_err(),
        "rigid ^a must not escape into outer fn parameter"
    );
}
