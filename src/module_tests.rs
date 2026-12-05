#[cfg(feature = "modules")]
use crate::declare_module;
#[cfg(any(feature = "modules", feature = "include"))]
use crate::Dialect;
#[cfg(any(feature = "modules", feature = "include"))]
use crate::{Limits, Value, DEFAULT_FUEL};

#[cfg(feature = "modules")]
#[test]
fn module_defs_supports_cross_calls_and_mutual_recursion() {
    let source = r#"
(def double (fn [x] (* x 2)))
(def even_n (fn ^bool [^int n] (if (<= n 0) true (odd_n (- n 1)))))
(def odd_n (fn ^bool [^int n] (if (<= n 0) false (even_n (- n 1)))))
(def check_double (fn [x] (if (even_n (double x)) (double x) 0)))
"#;
    let m = declare_module(&Dialect::new(), "math", source)
        .unwrap_or_else(|d| panic!("{}", d.render("math", source)));

    assert_eq!(
        m.get("double").unwrap().signature().to_string(),
        "(int) -> int"
    );
    assert_eq!(
        m.get("even_n").unwrap().signature().to_string(),
        "(int) -> bool"
    );
    assert_eq!(
        m.get("odd_n").unwrap().signature().to_string(),
        "(int) -> bool"
    );
    let check = m.get("check_double").unwrap();
    assert_eq!(check.signature().to_string(), "(int) -> int");
    let out = check.call(&[Value::Int(7)], &Limits::unbounded(DEFAULT_FUEL));
    assert_eq!(out.result.unwrap(), Value::Int(14));
}

#[cfg(feature = "modules")]
#[test]
fn given_a_module_def_with_a_quoted_map_value_when_declared_then_it_runs() {
    let source = "(def total (fn [] (fold + 0 (:xs {:xs '(1 2 3)}))))";
    let m = declare_module(&Dialect::new(), "quoted", source)
        .unwrap_or_else(|d| panic!("{}", d.render("quoted", source)));
    let out = m
        .get("total")
        .unwrap()
        .call(&[], &Limits::unbounded(DEFAULT_FUEL));
    assert_eq!(out.result.unwrap(), Value::Int(6));
}

#[cfg(feature = "modules")]
#[test]
fn module_visibility_exposes_boundary_defs_and_hides_non_boundary_helpers() {
    let source = r#"
(def sum_list (fn [xs] (fold (fn [x acc] (+ x acc)) 0 xs)))
(def apply_twice (fn [f x] (f (f x))))
(def first_char (fn [s] \a))
(def sum_pair (fn [a b] (sum_list (cons a (cons b '())))))
"#;
    let m = declare_module(&Dialect::new(), "vis", source)
        .unwrap_or_else(|d| panic!("{}", d.render("vis", source)));

    let sum_list = m.get("sum_list").expect("list-typed def is public");
    assert_eq!(sum_list.signature().to_string(), "((list int)) -> int");
    assert!(m.get("apply_twice").is_none());
    assert!(m.get("first_char").is_none());
    let pub_fn = m.get("sum_pair").expect("boundary-typed def is public");
    assert_eq!(pub_fn.signature().to_string(), "(int, int) -> int");
    let out = pub_fn.call(
        &[Value::Int(19), Value::Int(23)],
        &Limits::unbounded(DEFAULT_FUEL),
    );
    assert_eq!(out.result.unwrap(), Value::Int(42));
}

#[cfg(all(feature = "modules", feature = "include", feature = "macros"))]
#[test]
fn include_loader_shares_macros_and_defs_once_and_refuses_cycles_and_duplicates() {
    let dialect = Dialect::new()
        .with_standard_prelude()
        .with_loader(|name| match name {
            "common" => Ok(r#"
(defsyntax inc ([?x] (+ ?x 1)))
(def helper (fn [x] (inc x)))
"#
            .to_string()),
            "mid" => Ok(r#"
(include "common")
(def mid_fn (fn [x] (* 2 (helper x))))
"#
            .to_string()),
            "cycle_a" => Ok(r#"(include "cycle_b") (def a (fn [x] x))"#.to_string()),
            "cycle_b" => Ok(r#"(include "cycle_a") (def b (fn [x] x))"#.to_string()),
            "dup_other" => Ok(r#"(def clash (fn [x] (+ x 1)))"#.to_string()),
            other => Err(format!("not found: {other}")),
        });

    let src = r#"
(include "common")
(include "mid")
(def main (fn [x] (+ (inc x) (mid_fn x))))
"#;
    let m =
        declare_module(&dialect, "app", src).unwrap_or_else(|d| panic!("{}", d.render("app", src)));
    let main_fn = m.get("main").unwrap();
    let out = main_fn.call(&[Value::Int(5)], &Limits::unbounded(DEFAULT_FUEL));
    assert_eq!(out.result.unwrap(), Value::Int(18));

    let cyc_src = r#"(include "cycle_a") (def main (fn [x] x))"#;
    let cyc_err = declare_module(&dialect, "app", cyc_src)
        .unwrap_err()
        .render("app", cyc_src);
    assert!(cyc_err.contains("cycle"), "{cyc_err}");

    let dup_src = r#"
(include "dup_other")
(def clash (fn [x] (* x 2)))
"#;
    let dup_err = declare_module(&dialect, "app", dup_src)
        .unwrap_err()
        .render("app", dup_src);
    assert!(
        dup_err.contains("dup_other") && dup_err.contains("app"),
        "{dup_err}"
    );
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn include_without_loader_refused() {
    let src = r#"(include "common") (def main (fn [x] x))"#;
    let err = declare_module(&Dialect::new(), "app", src)
        .unwrap_err()
        .render("app", src);
    assert!(err.contains("no include loader"), "{err}");
}

#[cfg(all(feature = "modules", feature = "fs-loader"))]
#[test]
fn fs_loader_confined_reads_under_root_and_refuses_escape() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tmp")
        .join(format!("fs_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("lib.klisp"), "(def add10 (fn [x] (+ x 10)))\n").unwrap();

    let dialect = Dialect::new().with_fs_loader(&root);
    let ok_src = r#"(include "lib.klisp") (def run (fn [x] (add10 x)))"#;
    let m = declare_module(&dialect, "app", ok_src)
        .unwrap_or_else(|d| panic!("{}", d.render("app", ok_src)));
    let run_fn = m.get("run").unwrap();
    assert_eq!(
        run_fn
            .call(&[Value::Int(5)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Int(15)
    );

    let esc_src = r#"(include "../escape.klisp") (def run (fn [x] x))"#;
    let esc_err = declare_module(&dialect, "app", esc_src)
        .unwrap_err()
        .render("app", esc_src);
    assert!(esc_err.contains("escapes"), "{esc_err}");

    assert_eq!(
        crate::read_confined_file(&root, "lib.klisp", 1024).unwrap(),
        "(def add10 (fn [x] (+ x 10)))\n"
    );
    assert!(crate::read_confined_file(&root, "../escape.klisp", 1024)
        .unwrap_err()
        .contains("escapes"));
    assert!(crate::read_confined_file(&root, "lib.klisp", 5)
        .unwrap_err()
        .contains("exceeds maximum size"));

    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(all(feature = "include", not(feature = "modules")))]
#[test]
fn include_without_loader_refused_single_fn() {
    let src = r#"(include "common") (fn [x] x)"#;
    let err = crate::declare_with(&Dialect::new(), "app", src)
        .unwrap_err()
        .render("app", src);
    assert!(
        err.contains("no include loader") || err.contains("include"),
        "{err}"
    );
}

#[cfg(all(feature = "fs-loader", feature = "macros", not(feature = "modules")))]
#[test]
fn fs_loader_confined_shares_macros_in_single_fn_mode() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tmp")
        .join(format!("fs_single_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("macros.klisp"),
        "(defsyntax add10 ([?x] (+ ?x 10)))\n",
    )
    .unwrap();

    let dialect = Dialect::new().with_fs_loader(&root);
    let ok_src = r#"(include "macros.klisp") (fn [x] (add10 x))"#;
    let f = crate::declare_with(&dialect, "run", ok_src)
        .unwrap_or_else(|d| panic!("{}", d.render("run", ok_src)));
    assert_eq!(
        f.call(&[Value::Int(5)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Int(15)
    );

    let esc_src = r#"(include "../escape.klisp") (fn [x] x)"#;
    let esc_err = crate::declare_with(&dialect, "run", esc_src)
        .unwrap_err()
        .render("run", esc_src);
    assert!(esc_err.contains("escapes"), "{esc_err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(all(feature = "modules", feature = "macros"))]
#[test]
fn top_level_defsyntax_expands_to_def_before_and_after_definition() {
    let dialect = Dialect::new().with_standard_prelude();
    let source = r#"
(my_defn add1 [x] (+ x 1))

(defsyntax my_defn
  ([?name ?params ?body]
   (def ?name (fn ?params ?body))))

(defsyntax defpred
  ([?name ?params ?body]
   (def ?name (pred ?params ?body))))

(my_defn add2 [x] (add1 (add1 x)))
(defpred is_pos [x] (> x 0))
"#;
    let m = declare_module(&dialect, "top_macros", source)
        .unwrap_or_else(|d| panic!("{}", d.render("top_macros", source)));

    let add2 = m.get("add2").expect("add2 is public");
    assert_eq!(
        add2.call(&[Value::Int(40)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Int(42)
    );
    assert_eq!(add2.expanded(), "(fn [x] (add1 (add1 x)))");

    let is_pos = m.get("is_pos").expect("is_pos is public");
    assert_eq!(is_pos.signature().to_string(), "(int) -> bool");
    assert_eq!(
        is_pos
            .call(&[Value::Int(3)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(is_pos.expanded(), "(fn ^bool [x] (> x 0))");
}

#[cfg(all(feature = "modules", feature = "macros"))]
#[test]
fn top_level_prelude_macro_expands_to_def_with_forbid_user_macros() {
    let dialect = Dialect::new()
        .prelude("(defsyntax my_defn ([?name ?params ?body] (def ?name (fn ?params ?body))))")
        .forbid_user_macros(true);

    let ok_src = r#"
(my_defn double [x] (* x 2))
(def quad (fn [x] (double (double x))))
"#;
    let m = declare_module(&dialect, "prelude_mod", ok_src)
        .unwrap_or_else(|d| panic!("{}", d.render("prelude_mod", ok_src)));
    let quad = m.get("quad").expect("quad is public");
    assert_eq!(
        quad.call(&[Value::Int(5)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Int(20)
    );

    let forbidden_src = r#"
(defsyntax local_m ([?x] ?x))
(my_defn id [x] (local_m x))
"#;
    let err = declare_module(&dialect, "prelude_mod", forbidden_src)
        .unwrap_err()
        .render("prelude_mod", forbidden_src);
    assert!(err.contains("defsyntax is not allowed"), "{err}");

    let nested_forbidden_src = r#"
(my_defn bad [x] (defsyntax local_m ([?y] ?y)))
"#;
    let nested_err = declare_module(&dialect, "prelude_mod", nested_forbidden_src)
        .unwrap_err()
        .render("prelude_mod", nested_forbidden_src);
    assert!(
        nested_err.contains("defsyntax is not allowed"),
        "{nested_err}"
    );
}

#[cfg(all(feature = "modules", feature = "include", feature = "macros"))]
#[test]
fn included_module_exports_top_level_def_macro() {
    let dialect = Dialect::new().with_loader(|name| match name {
        "defs" => Ok(r#"
(defsyntax my_defn ([?name ?params ?body] (def ?name (fn ?params ?body))))
(my_defn helper [x] (+ x 10))
"#
        .to_string()),
        "dup" => Ok(r#"
(include "defs")
(my_defn clash [x] (+ x 1))
"#
        .to_string()),
        other => Err(format!("not found: {other}")),
    });

    let src = r#"
(include "defs")
(my_defn main [x] (helper (* x 2)))
"#;
    let m =
        declare_module(&dialect, "app", src).unwrap_or_else(|d| panic!("{}", d.render("app", src)));
    let main_fn = m.get("main").expect("main is public");
    assert_eq!(
        main_fn
            .call(&[Value::Int(6)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Int(22)
    );

    let dup_src = r#"
(include "dup")
(my_defn clash [x] (* x 2))
"#;
    let dup_err = declare_module(&dialect, "app", dup_src)
        .unwrap_err()
        .render("app", dup_src);
    assert!(
        dup_err.contains("dup") && dup_err.contains("app"),
        "{dup_err}"
    );
}

#[cfg(all(feature = "modules", feature = "macros"))]
#[test]
fn non_def_top_level_form_and_non_def_macro_expansion_fail() {
    let dialect = Dialect::new();

    let unknown_src = "(bogus foo bar)";
    let unknown_err = declare_module(&dialect, "bad", unknown_src)
        .unwrap_err()
        .render("bad", unknown_src);
    assert!(
        unknown_err.contains("unknown module form `bogus`"),
        "{unknown_err}"
    );

    let non_def_macro_src = r#"
(defsyntax plus1 ([?x] (+ ?x 1)))
(plus1 5)
"#;
    let macro_err = declare_module(&dialect, "bad", non_def_macro_src)
        .unwrap_err()
        .render("bad", non_def_macro_src);
    assert!(macro_err.contains("unknown module form `+`"), "{macro_err}");

    let literal_src = "42";
    let literal_err = declare_module(&dialect, "bad", literal_src)
        .unwrap_err()
        .render("bad", literal_src);
    assert!(
        literal_err.contains("expected a `(def name (fn [params] body))` form"),
        "{literal_err}"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_module_defs_with_partial_when_declared_then_calls_work_and_polymorphic_scc_is_refused() {
    let source = r#"
(def pack3 (fn [a b c] (+ (* a 100) (+ (* b 10) c))))
(def sum_packed (fn [a b xs] (fold + 0 (map (partial pack3 a b) xs))))
(def main_flat (fn [x] ((partial pack3 1 2) x)))
(def main_nested (fn [a b c] ((partial (partial pack3 a) b) c)))
(def main_mapped (fn [a b] (sum_packed a b '(1 2 3))))
"#;
    let m = declare_module(&Dialect::new(), "partial_mod", source)
        .unwrap_or_else(|d| panic!("{}", d.render("partial_mod", source)));
    let limits = Limits::unbounded(DEFAULT_FUEL);

    assert_eq!(
        m.get("main_flat")
            .unwrap()
            .call(&[Value::Int(3)], &limits)
            .result
            .unwrap(),
        Value::Int(123)
    );
    assert_eq!(
        m.get("main_nested")
            .unwrap()
            .call(&[Value::Int(4), Value::Int(5), Value::Int(6)], &limits)
            .result
            .unwrap(),
        Value::Int(456)
    );
    assert_eq!(
        m.get("main_mapped")
            .unwrap()
            .call(&[Value::Int(2), Value::Int(3)], &limits)
            .result
            .unwrap(),
        Value::Int(231 + 232 + 233)
    );

    let poly_src = r#"
(def fix1 (fn [f x] (partial f x)))
(def main (fn [x] ((fix1 + 1) x)))
"#;
    let err = declare_module(&Dialect::new(), "poly_mod", poly_src)
        .unwrap_err()
        .render("poly_mod", poly_src);
    assert!(
        err.contains("partial") && err.contains("cannot be inferred"),
        "expected SCC rejection for standalone arity-polymorphic helper, got:\n{err}"
    );
}

#[cfg(feature = "modules")]
#[test]
fn row_polymorphic_module_defs_instantiate_across_distinct_record_shapes() {
    let source = r#"
(def adult? (fn [{:keys [age]}] (>= age 18)))
(def bump_age (fn [r] (update r :age (fn [a] (+ a 1)))))
(def check_two (fn [^int a ^int b]
  (let [u1 (bump_age {:name "ada" :age a})
        u2 (bump_age {:age b :active true :role "guest"})]
    (+ (if (adult? u1) 10 0)
       (if (adult? u2) 1 0)))))
"#;
    let m = declare_module(&Dialect::new(), "row_poly_mod", source)
        .unwrap_or_else(|d| panic!("{}", d.render("row_poly_mod", source)));

    let adult = m
        .get("adult?")
        .expect("open-record param def is now a boundary function");
    assert_eq!(adult.signature().to_string(), "({:age int, ...}) -> bool");
    assert!(m.get("bump_age").is_none());
    let check = m.get("check_two").expect("scalar boundary def is public");
    assert_eq!(check.signature().to_string(), "(int, int) -> int");
    let limits = Limits::unbounded(DEFAULT_FUEL);
    assert_eq!(
        check
            .call(&[Value::Int(17), Value::Int(16)], &limits)
            .result
            .unwrap(),
        Value::Int(10)
    );
    assert_eq!(
        check
            .call(&[Value::Int(10), Value::Int(20)], &limits)
            .result
            .unwrap(),
        Value::Int(1)
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_deftype_aliases_in_module_when_declared_then_forward_refs_nested_and_structural_compat_work(
) {
    let source = r#"
(deftype Team {:lead User :members (list User)})
(deftype User {:id int :email Email :backup Email})
(deftype Email text)
(deftype SignupEvent (open {:email Email}))
(deftype ScoreMap (map Email int))
(deftype EmailSet (set Email))

(def user_email (fn ^Email [^User u]
  (let [extract (fn ^Email [^User x] (:email x))]
    (extract u))))
(def greet_event (fn ^text [^SignupEvent ev] (:email ev)))
(def check_structural (fn ^text [^User u] (greet_event u)))
(def lead_email (fn ^Email [^Team t] (:email (:lead t))))
(def count_scores (fn ^int [^ScoreMap m ^EmailSet s] (if (contains s "a") (match (get m "a") (some n) n nil 0) 0)))
"#;
    let m = declare_module(&Dialect::new(), "deftype_mod", source)
        .unwrap_or_else(|d| panic!("{}", d.render("deftype_mod", source)));

    assert_eq!(
        m.get("user_email").unwrap().signature().to_string(),
        "({:backup text :email text :id int}) -> text"
    );
    assert_eq!(
        m.get("greet_event").unwrap().signature().to_string(),
        "({:email text, ...}) -> text"
    );
    assert_eq!(
        m.get("check_structural").unwrap().signature().to_string(),
        "({:backup text :email text :id int}) -> text"
    );
    assert_eq!(
        m.get("lead_email").unwrap().signature().to_string(),
        "({:lead {:backup text :email text :id int} :members (list {:backup text :email text :id int})}) -> text"
    );
    assert_eq!(
        m.get("count_scores").unwrap().signature().to_string(),
        "((map text int), (set text)) -> int"
    );

    let mut rec = std::collections::BTreeMap::new();
    rec.insert(std::sync::Arc::from("id"), Value::Int(1));
    rec.insert(
        std::sync::Arc::from("email"),
        Value::Text("a@b.test".into()),
    );
    rec.insert(
        std::sync::Arc::from("backup"),
        Value::Text("c@d.test".into()),
    );
    let user_val = Value::Record(std::sync::Arc::new(rec));
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let out = m
        .get("check_structural")
        .unwrap()
        .call(std::slice::from_ref(&user_val), &limits);
    assert_eq!(out.result.unwrap(), Value::Text("a@b.test".into()));
    let out2 = m.get("greet_event").unwrap().call(&[user_val], &limits);
    assert_eq!(out2.result.unwrap(), Value::Text("a@b.test".into()));
}

#[cfg(all(feature = "modules", feature = "macros", feature = "io"))]
#[test]
fn given_io_deftype_aliases_when_used_in_defn_then_return_succeeds_and_bad_positions_fail() {
    use crate::{BoundaryType, CommandSig, CommandType};

    let dialect = Dialect::new()
        .with_standard_prelude()
        .command(CommandSig::new(
            "log",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Unit),
        ));

    let source = r#"
(deftype HookResult (io unit))
(deftype AnyEffect (io _))
(deftype Email text)
(deftype SignupEvent (open {:email Email}))

(defn on_signup ^HookResult [^SignupEvent ev]
  (! (log (:email ev))))

(defn on_any ^AnyEffect [^SignupEvent ev]
  (let [_ (! (log (:email ev)))]
    (:email ev)))
"#;
    let m = declare_module(&dialect, "io_deftype", source)
        .unwrap_or_else(|d| panic!("{}", d.render("io_deftype", source)));

    assert_eq!(
        m.get("on_signup").unwrap().signature().to_string(),
        "({:email text, ...}) -> (io unit)"
    );
    assert_eq!(
        m.get("on_any").unwrap().signature().to_string(),
        "({:email text, ...}) -> (io text)"
    );

    let bad_payload = r#"
(deftype HookResult (io unit))
(defn bad ^HookResult [^text msg] msg)
"#;
    let err = declare_module(&dialect, "bad_payload", bad_payload)
        .unwrap_err()
        .render("bad_payload", bad_payload);
    assert!(err.contains("unit") && err.contains("text"), "{err}");

    let bad_param = r#"
(deftype HookResult (io unit))
(defn bad [^HookResult x] x)
"#;
    let err = declare_module(&dialect, "bad_param", bad_param)
        .unwrap_err()
        .render("bad_param", bad_param);
    assert!(err.contains("io"), "{err}");

    let bad_nested = r#"
(deftype HookResult (io unit))
(deftype BadList (list HookResult))
(defn bad [^BadList xs] xs)
"#;
    let err = declare_module(&dialect, "bad_nested", bad_nested)
        .unwrap_err()
        .render("bad_nested", bad_nested);
    assert!(err.contains("io"), "{err}");

    let bad_open_in_io = r#"
(deftype Ev (open {:email text}))
(deftype IoEv (io Ev))
(defn bad ^IoEv [^Ev e] e)
"#;
    let err = declare_module(&dialect, "bad_open_in_io", bad_open_in_io)
        .unwrap_err()
        .render("bad_open_in_io", bad_open_in_io);
    assert!(err.contains("open"), "{err}");
}

#[cfg(feature = "modules")]
#[test]
fn given_invalid_deftype_uses_and_definitions_when_declared_then_diagnostics_are_reported() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "self_cycle",
            "(deftype Loop Loop)\n(def f (fn [^Loop x] x))",
            "cyclic",
        ),
        (
            "record_cycle",
            "(deftype Node {:next (option Node)})\n(def f (fn [^Node x] x))",
            "cyclic",
        ),
        (
            "mutual_cycle",
            "(deftype A {:b B})\n(deftype B {:a A})\n(def f (fn [^A x] x))",
            "cyclic",
        ),
        (
            "duplicate_type",
            "(deftype Id int)\n(deftype Id text)\n(def f (fn [^Id x] x))",
            "duplicate",
        ),
        (
            "unknown_in_deftype",
            "(deftype User {:id Missing})\n(def f (fn [^User x] x))",
            "Missing",
        ),
        (
            "unknown_in_fn",
            "(def f (fn [^NoSuchType x] x))",
            "NoSuchType",
        ),
        (
            "bad_map_key_alias",
            "(deftype BadKey (list int))\n(deftype M (map BadKey int))\n(def f (fn [^M x] x))",
            "map key",
        ),
        (
            "bad_set_key_alias",
            "(deftype BadKey (list int))\n(deftype S (set BadKey))\n(def f (fn [^S x] x))",
            "set element",
        ),
        (
            "open_alias_return",
            "(deftype Ev (open {:email text}))\n(def f (fn ^Ev [e] e))",
            "open",
        ),
        (
            "open_alias_nested_return_list",
            "(deftype Ev (open {:email text}))\n(def f (fn ^(list Ev) [xs] xs))",
            "open",
        ),
        (
            "open_alias_nested_return_tuple",
            "(deftype Ev (open {:email text}))\n(def f (fn ^[Ev int] [e] [e 1]))",
            "open",
        ),
        ("arity_zero", "(deftype)", "deftype"),
        ("arity_one", "(deftype Foo)", "deftype"),
        ("arity_three", "(deftype Foo int text)", "deftype"),
        ("non_symbol_name", "(deftype 42 int)", "plain symbol"),
        ("quoted_name", "(deftype '(Foo) int)", "quoted"),
        ("quoted_rhs", "(deftype Foo '(list int))", "quoted"),
    ];

    let dialect = Dialect::new();
    for (name, src, expected) in cases {
        let err = declare_module(&dialect, name, src)
            .expect_err(&format!("case `{name}` must fail"))
            .render(name, src);
        assert!(
            err.to_lowercase().contains(&expected.to_lowercase()),
            "case `{name}` expected `{expected}`, got:\n{err}"
        );
    }

    for builtin in [
        "int", "float", "text", "bool", "unit", "option", "list", "map", "set", "io", "pipe",
        "open", "_",
    ] {
        let src = format!("(deftype {builtin} int)\n(def f (fn [x] x))");
        let err = declare_module(&dialect, "shadow", &src)
            .expect_err(&format!("shadowing `{builtin}` must fail"))
            .render("shadow", &src);
        assert!(
            err.contains(builtin) && err.to_lowercase().contains("builtin"),
            "shadowing `{builtin}` expected builtin diagnostic, got:\n{err}"
        );
    }
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn given_deftype_across_module_includes_when_declared_then_diamond_works_and_duplicate_fails() {
    let dialect = Dialect::new().with_loader(|name| match name {
        "base.klisp" => Ok("(deftype Email text)".to_string()),
        "users.klisp" => Ok(r#"
(include "base.klisp")
(deftype User {:id int :email Email})
"#
        .to_string()),
        "events.klisp" => Ok(r#"
(include "base.klisp")
(deftype SignupEvent (open {:email Email}))
"#
        .to_string()),
        "dup.klisp" => Ok("(deftype Email int)".to_string()),
        other => Err(format!("not found: {other}")),
    });

    let src = r#"
(include "users.klisp")
(include "events.klisp")
(def on_signup (fn ^Email [^SignupEvent ev] (:email ev)))
(def check_user (fn ^Email [^User u] (on_signup u)))
"#;
    let m =
        declare_module(&dialect, "app", src).unwrap_or_else(|d| panic!("{}", d.render("app", src)));
    assert_eq!(
        m.get("check_user").unwrap().signature().to_string(),
        "({:email text :id int}) -> text"
    );

    let dup_src = r#"
(include "base.klisp")
(include "dup.klisp")
(def f (fn [^Email e] e))
"#;
    let dup_err = declare_module(&dialect, "app", dup_src)
        .unwrap_err()
        .render("app", dup_src);
    assert!(
        dup_err.contains("base.klisp") && dup_err.contains("dup.klisp"),
        "{dup_err}"
    );
}

#[cfg(feature = "include")]
#[test]
fn given_declare_with_included_deftype_without_modules_then_aliases_expand_and_local_deftype_fails()
{
    let dialect = Dialect::new().with_loader(|name| match name {
        "base.klisp" => Ok("(deftype Email text)".to_string()),
        "types.klisp" => Ok(r#"
(include "base.klisp")
(deftype User {:id int :email Email})
(deftype SignupEvent (open {:email Email}))
"#
        .to_string()),
        "cycle.klisp" => Ok("(deftype A B)\n(deftype B A)".to_string()),
        "dup.klisp" => Ok("(deftype Email int)".to_string()),
        other => Err(format!("not found: {other}")),
    });

    let src = r#"
(include "types.klisp")
(fn ^Email [^User u] (:email u))
"#;
    let compiled = crate::declare_with(&dialect, "user_email", src)
        .unwrap_or_else(|d| panic!("{}", d.render("user_email", src)));
    assert_eq!(
        compiled.signature().to_string(),
        "({:email text :id int}) -> text"
    );
    let mut rec = std::collections::BTreeMap::new();
    rec.insert(std::sync::Arc::from("id"), Value::Int(7));
    rec.insert(
        std::sync::Arc::from("email"),
        Value::Text("ada@klisp.dev".into()),
    );
    let out = compiled.call(
        &[Value::Record(std::sync::Arc::new(rec))],
        &Limits::unbounded(DEFAULT_FUEL),
    );
    assert_eq!(out.result.unwrap(), Value::Text("ada@klisp.dev".into()));

    let open_src = r#"
(include "types.klisp")
(fn ^Email [^SignupEvent ev] (:email ev))
"#;
    let open_fn = crate::declare_with(&dialect, "ev_email", open_src)
        .unwrap_or_else(|d| panic!("{}", d.render("ev_email", open_src)));
    assert_eq!(
        open_fn.signature().to_string(),
        "({:email text, ...}) -> text"
    );

    let cyc_src = "(include \"cycle.klisp\")\n(fn [^A x] x)";
    let cyc_err = crate::declare_with(&dialect, "cyc", cyc_src)
        .unwrap_err()
        .render("cyc", cyc_src);
    assert!(cyc_err.to_lowercase().contains("cyclic"), "{cyc_err}");

    let dup_src = "(include \"base.klisp\")\n(include \"dup.klisp\")\n(fn [^Email x] x)";
    let dup_err = crate::declare_with(&dialect, "dup", dup_src)
        .unwrap_err()
        .render("dup", dup_src);
    assert!(
        dup_err.contains("base.klisp") && dup_err.contains("dup.klisp"),
        "{dup_err}"
    );

    let local_src = "(deftype Local int)\n(fn [^Local x] x)";
    let local_err = crate::declare_with(&dialect, "local", local_src)
        .unwrap_err()
        .render("local", local_src);
    assert!(
        local_err.contains("exactly one form"),
        "local deftype in declare_with must be refused, got:\n{local_err}"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_defdata_module_when_constructing_and_matching_variants_then_values_and_signatures_work() {
    let source = r#"
(deftype EventList (list Event))
(defdata Event
  Pending
  (Signup {:email text})
  (Deleted int))
(defdata UserId (UserId int))
(defdata OrderId (OrderId int))
(defdata Marker Only)

(def make_pending (fn ^Event [] Event/Pending))
(def make_signup (fn ^Event [^text email] (Event/Signup {:email email})))
(def make_deleted_all (fn ^EventList [^(list int) ids] (map Event/Deleted ids)))
(def make_deleted_partial (fn ^EventList [^(list int) ids] ((partial map Event/Deleted) ids)))
(def apply1 (fn [f x] (f x)))
(def make_uid_hof (fn ^UserId [^int n] (apply1 UserId/UserId n)))
(def unwrap_uid_let (fn ^int [^UserId u] (let [(UserId/UserId id) u] id)))
(def unwrap_uid_param (fn ^int [(UserId/UserId id)] id))
(def accept_marker (fn ^int [Marker/Only] 1))
(def describe (fn ^text [^Event ev]
  (match ev
    Event/Pending "waiting"
    (Event/Signup {:email e}) (str "signup:" e)
    (Event/Deleted id) (if (> id 0) "deleted+" "deleted0")
    _ "other")))
"#;
    let m = declare_module(&Dialect::new(), "events", source)
        .unwrap_or_else(|d| panic!("{}", d.render("events", source)));

    assert_eq!(
        m.get("make_pending").unwrap().signature().to_string(),
        "() -> Event"
    );
    assert_eq!(
        m.get("make_signup").unwrap().signature().to_string(),
        "(text) -> Event"
    );
    assert_eq!(
        m.get("make_deleted_all").unwrap().signature().to_string(),
        "((list int)) -> (list Event)"
    );
    assert_eq!(
        m.get("make_deleted_partial")
            .unwrap()
            .signature()
            .to_string(),
        "((list int)) -> (list Event)"
    );
    assert_eq!(
        m.get("make_uid_hof").unwrap().signature().to_string(),
        "(int) -> UserId"
    );
    assert_eq!(
        m.get("unwrap_uid_let").unwrap().signature().to_string(),
        "(UserId) -> int"
    );
    assert_eq!(
        m.get("unwrap_uid_param").unwrap().signature().to_string(),
        "(UserId) -> int"
    );
    assert_eq!(
        m.get("accept_marker").unwrap().signature().to_string(),
        "(Marker) -> int"
    );
    assert_eq!(
        m.get("describe").unwrap().signature().to_string(),
        "(Event) -> text"
    );

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let pending = m
        .get("make_pending")
        .unwrap()
        .call(&[], &limits)
        .result
        .unwrap();
    assert_eq!(pending, Value::variant("Event", "Pending", None));
    assert_eq!(
        m.get("describe")
            .unwrap()
            .call(&[pending], &limits)
            .result
            .unwrap(),
        Value::text("waiting")
    );

    let signup = m
        .get("make_signup")
        .unwrap()
        .call(&[Value::text("ada@klisp.dev")], &limits)
        .result
        .unwrap();
    assert_eq!(
        m.get("describe")
            .unwrap()
            .call(&[signup], &limits)
            .result
            .unwrap(),
        Value::text("signup:ada@klisp.dev")
    );

    let deleted_list = m
        .get("make_deleted_all")
        .unwrap()
        .call(
            &[Value::list(vec![Value::Int(10), Value::Int(20)])],
            &limits,
        )
        .result
        .unwrap();
    assert_eq!(
        deleted_list,
        Value::list(vec![
            Value::variant("Event", "Deleted", Some(Value::Int(10))),
            Value::variant("Event", "Deleted", Some(Value::Int(20))),
        ])
    );

    let deleted_partial = m
        .get("make_deleted_partial")
        .unwrap()
        .call(
            &[Value::list(vec![Value::Int(10), Value::Int(20)])],
            &limits,
        )
        .result
        .unwrap();
    assert_eq!(deleted_partial, deleted_list);

    let uid = m
        .get("make_uid_hof")
        .unwrap()
        .call(&[Value::Int(7)], &limits)
        .result
        .unwrap();
    assert_eq!(uid, Value::variant("UserId", "UserId", Some(Value::Int(7))));
    assert_eq!(
        m.get("unwrap_uid_let")
            .unwrap()
            .call(std::slice::from_ref(&uid), &limits)
            .result
            .unwrap(),
        Value::Int(7)
    );
    assert_eq!(
        m.get("unwrap_uid_param")
            .unwrap()
            .call(&[uid], &limits)
            .result
            .unwrap(),
        Value::Int(7)
    );
    assert_eq!(
        m.get("accept_marker")
            .unwrap()
            .call(&[Value::variant("Marker", "Only", None)], &limits)
            .result
            .unwrap(),
        Value::Int(1)
    );

    let bad_nominal = r#"
(defdata UserId (UserId int))
(defdata OrderId (OrderId int))
(def bad (fn ^OrderId [^UserId u] u))
"#;
    let err = declare_module(&Dialect::new(), "bad_nominal", bad_nominal)
        .unwrap_err()
        .render("bad_nominal", bad_nominal);
    assert!(err.contains("OrderId") && err.contains("UserId"), "{err}");
}

#[cfg(feature = "include")]
#[test]
fn given_declare_with_included_defdata_without_modules_then_variants_work_and_local_defdata_fails()
{
    let dialect = Dialect::new().with_loader(|name| match name {
        "events.klisp" => Ok(r#"
(defdata Event Pending (Signup {:email text}))
(deftype EventList (list Event))
"#
        .to_string()),
        "cycle.klisp" => Ok(r#"
(deftype Box {:ev Ev})
(defdata Ev (Wrap Box))
"#
        .to_string()),
        "dup.klisp" => Ok("(deftype Event int)".to_string()),
        other => Err(format!("not found: {other}")),
    });

    let src = r#"
(include "events.klisp")
(fn ^text [^Event ev]
  (match ev
    Event/Pending "waiting"
    (Event/Signup {:email e}) e))
"#;
    let compiled = crate::declare_with(&dialect, "describe_event", src)
        .unwrap_or_else(|d| panic!("{}", d.render("describe_event", src)));
    assert_eq!(compiled.signature().to_string(), "(Event) -> text");
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let out = compiled.call(&[Value::variant("Event", "Pending", None)], &limits);
    assert_eq!(out.result.unwrap(), Value::text("waiting"));

    let cyc_src = "(include \"cycle.klisp\")\n(fn [^Ev x] x)";
    let cyc_err = crate::declare_with(&dialect, "cyc", cyc_src)
        .unwrap_err()
        .render("cyc", cyc_src);
    assert!(cyc_err.to_lowercase().contains("cyclic"), "{cyc_err}");

    let dup_src = "(include \"events.klisp\")\n(include \"dup.klisp\")\n(fn [^Event x] x)";
    let dup_err = crate::declare_with(&dialect, "dup", dup_src)
        .unwrap_err()
        .render("dup", dup_src);
    assert!(
        dup_err.contains("events.klisp") && dup_err.contains("dup.klisp"),
        "{dup_err}"
    );

    let local_src = "(defdata Local A)\n(fn [^Local x] x)";
    let local_err = crate::declare_with(&dialect, "local", local_src)
        .unwrap_err()
        .render("local", local_src);
    assert!(
        local_err.contains("exactly one form"),
        "local defdata in declare_with must be refused, got:\n{local_err}"
    );
}

#[cfg(all(feature = "modules", feature = "macros", feature = "io"))]
#[test]
fn given_defdata_with_io_return_hint_when_declared_then_io_enum_signature_works() {
    let dialect = Dialect::new().with_standard_prelude();
    let source = r#"
(defdata Outcome Ok (Err text))
(deftype OutcomeIo (io Outcome))

(defn check ^(io Outcome) [^bool ok]
  (if ok (io/done Outcome/Ok) (io/done (Outcome/Err "nope"))))

(defn check_alias ^OutcomeIo [^bool ok]
  (check ok))
"#;
    let m = declare_module(&dialect, "io_enum", source)
        .unwrap_or_else(|d| panic!("{}", d.render("io_enum", source)));
    assert_eq!(
        m.get("check").unwrap().signature().to_string(),
        "(bool) -> (io Outcome)"
    );
    assert_eq!(
        m.get("check_alias").unwrap().signature().to_string(),
        "(bool) -> (io Outcome)"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_invalid_defdata_definitions_when_declared_then_diagnostics_are_reported() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "dup_enum",
            "(defdata E A)\n(defdata E B)\n(def f (fn [^E x] x))",
            "duplicate type definition `E`",
        ),
        (
            "shadow_deftype_then_defdata",
            "(deftype E int)\n(defdata E A)\n(def f (fn [^E x] x))",
            "duplicate type definition `E`",
        ),
        (
            "shadow_defdata_then_deftype",
            "(defdata E A)\n(deftype E int)\n(def f (fn [^E x] x))",
            "duplicate type definition `E`",
        ),
        (
            "shadow_builtin_int",
            "(defdata int A)\n(def f (fn [x] x))",
            "shadows builtin type name",
        ),
        (
            "shadow_builtin_unit",
            "(defdata unit A)\n(def f (fn [x] x))",
            "shadows builtin type name",
        ),
        (
            "non_symbol_name",
            "(defdata () A)\n(def f (fn [x] x))",
            "defdata name must be a plain symbol",
        ),
        (
            "shadow_builtin_list",
            "(defdata list A)\n(def f (fn [x] x))",
            "shadows builtin type name",
        ),
        (
            "shadow_builtin_open",
            "(defdata open A)\n(def f (fn [x] x))",
            "shadows builtin type name",
        ),
        (
            "shadow_builtin_wild",
            "(defdata _ A)\n(def f (fn [x] x))",
            "shadows builtin type name",
        ),
        (
            "empty_variants",
            "(defdata Empty)\n(def f (fn [x] x))",
            "at least one variant",
        ),
        (
            "no_name",
            "(defdata)\n(def f (fn [x] x))",
            "defdata takes a name",
        ),
        (
            "dup_variant_unit",
            "(defdata E A A)\n(def f (fn [x] x))",
            "duplicate variant `A`",
        ),
        (
            "dup_variant_mixed",
            "(defdata E A (A int))\n(def f (fn [x] x))",
            "duplicate variant `A`",
        ),
        (
            "dup_variant_payload",
            "(defdata E (A int) (A text))\n(def f (fn [x] x))",
            "duplicate variant `A`",
        ),
        (
            "direct_self_cycle",
            "(defdata Tree Leaf (Branch [Tree Tree]))\n(def f (fn [^Tree x] x))",
            "cyclic",
        ),
        (
            "mutual_defdata_cycle",
            "(defdata A (WrapB B))\n(defdata B (WrapA A))\n(def f (fn [^A x] x))",
            "cyclic",
        ),
        (
            "mutual_deftype_defdata_cycle",
            "(deftype Box {:a A})\n(defdata A (MkA Box))\n(def f (fn [^A x] x))",
            "cyclic",
        ),
        (
            "forbidden_open_direct",
            "(defdata Bad (Wrap (open {:a int})))\n(def f (fn [^Bad x] x))",
            "(open ...)",
        ),
        (
            "forbidden_open_nested_list",
            "(defdata Bad (Wrap (list (open {:a int}))))\n(def f (fn [^Bad x] x))",
            "(open ...)",
        ),
        (
            "forbidden_open_nested_record",
            "(defdata Bad (Wrap {:inner (open {:a int})}))\n(def f (fn [^Bad x] x))",
            "(open ...)",
        ),
        (
            "forbidden_open_via_deftype",
            "(deftype OpenRec (open {:a int}))\n(defdata Bad (Wrap OpenRec))\n(def f (fn [^Bad x] x))",
            "(open ...)",
        ),
        (
            "forbidden_io_direct",
            "(defdata Bad (Wrap (io int)))\n(def f (fn [^Bad x] x))",
            "(io ...)",
        ),
        (
            "slash_in_enum_name",
            "(defdata A/B C)\n(def f (fn [x] x))",
            "cannot contain `/`",
        ),
        (
            "slash_in_variant_tag",
            "(defdata E A/B)\n(def f (fn [x] x))",
            "invalid variant tag",
        ),
        (
            "wild_variant_tag",
            "(defdata E _)\n(def f (fn [x] x))",
            "invalid variant tag",
        ),
        (
            "malformed_payload_arity",
            "(defdata E (A int text))\n(def f (fn [x] x))",
            "(Tag TypeExpr)",
        ),
        (
            "malformed_variant_literal",
            "(defdata E 123)\n(def f (fn [x] x))",
            "defdata variant must be",
        ),
    ];

    for (name, src, expected) in cases {
        let err = declare_module(&Dialect::new(), name, src)
            .unwrap_err()
            .render(name, src);
        assert!(
            err.to_lowercase().contains(&expected.to_lowercase()),
            "case `{name}`: expected `{expected}` in:\n{err}"
        );
    }

    #[cfg(feature = "io")]
    {
        let src = "(deftype MyIo (io int))\n(defdata Bad (Wrap MyIo))\n(def f (fn [^Bad x] x))";
        let err = declare_module(&Dialect::new(), "io_via_deftype", src)
            .unwrap_err()
            .render("io_via_deftype", src);
        assert!(err.contains("(io ...)"), "{err}");
    }

    #[cfg(feature = "pipe")]
    {
        let pipe_cases: &[(&str, &str)] = &[
            (
                "pipe_direct",
                "(defdata Bad (Wrap (pipe int)))\n(def f (fn [^Bad x] x))",
            ),
            (
                "pipe_nested",
                "(defdata Bad (Wrap (option (pipe int))))\n(def f (fn [^Bad x] x))",
            ),
            (
                "pipe_via_deftype",
                "(deftype IntPipe (pipe int))\n(defdata Bad (Wrap IntPipe))\n(def f (fn [^Bad x] x))",
            ),
        ];
        for (name, src) in pipe_cases {
            let err = declare_module(&Dialect::new(), name, src)
                .unwrap_err()
                .render(name, src);
            assert!(err.contains("(pipe ...)"), "case `{name}`:\n{err}");
        }
    }
}

#[cfg(feature = "modules")]
#[test]
fn given_invalid_enum_constructor_and_pattern_uses_when_declared_then_diagnostics_are_reported() {
    let header = r#"
(defdata Event Pending (Deleted int))
(deftype EvAlias Event)
"#;
    let cases: &[(&str, &str, &str)] = &[
        (
            "call_unit_0_args",
            "(def f (fn [] (Event/Pending)))",
            "takes no arguments",
        ),
        (
            "call_unit_1_arg",
            "(def f (fn [] (Event/Pending 1)))",
            "takes no arguments",
        ),
        (
            "call_payload_0_args",
            "(def f (fn [] (Event/Deleted)))",
            "expects 1 payload argument, found 0",
        ),
        (
            "call_payload_2_args",
            "(def f (fn [] (Event/Deleted 1 2)))",
            "expects 1 payload argument, found 2",
        ),
        (
            "unknown_variant_value",
            "(def f (fn [] Event/Nope))",
            "unknown variant `Event/Nope`",
        ),
        (
            "unknown_variant_call",
            "(def f (fn [] (Event/Nope 1)))",
            "unknown variant `Event/Nope`",
        ),
        (
            "unknown_enum_value",
            "(def f (fn [] NoSuch/Foo))",
            "unknown symbol `NoSuch/Foo`",
        ),
        (
            "deftype_alias_not_constructor",
            "(def f (fn [] EvAlias/Pending))",
            "unknown symbol `EvAlias/Pending`",
        ),
        (
            "unit_pat_with_payload",
            "(def f (fn [^Event ev] (match ev (Event/Pending x) x _ 0)))",
            "takes no payload",
        ),
        (
            "payload_pat_without_payload",
            "(def f (fn [^Event ev] (match ev Event/Deleted 1 _ 0)))",
            "requires a payload pattern",
        ),
        (
            "payload_pat_wrong_arity",
            "(def f (fn [^Event ev] (match ev (Event/Deleted a b) a _ 0)))",
            "expects 1 payload pattern, found 2",
        ),
        (
            "unknown_variant_pat_unit",
            "(def f (fn [^Event ev] (match ev Event/Nope 1 _ 0)))",
            "unknown variant `Event/Nope` in pattern",
        ),
        (
            "unknown_variant_pat_payload",
            "(def f (fn [^Event ev] (match ev (Event/Nope x) 1 _ 0)))",
            "unknown variant `Event/Nope` in pattern",
        ),
        (
            "unknown_enum_pat_unit",
            "(def f (fn [^Event ev] (match ev NoSuch/Foo 1 _ 0)))",
            "unknown variant `NoSuch/Foo` in pattern",
        ),
        (
            "unknown_enum_pat_payload",
            "(def f (fn [^Event ev] (match ev (NoSuch/Foo x) 1 _ 0)))",
            "unknown variant `NoSuch/Foo` in pattern",
        ),
        (
            "refutable_let",
            "(def f (fn [^Event ev] (let [(Event/Deleted id) ev] id)))",
            "irrefutable",
        ),
        (
            "refutable_fn_param",
            "(def f (fn [(Event/Deleted id)] id))",
            "irrefutable",
        ),
        (
            "refutable_fn_unit_param",
            "(def f (fn [Event/Pending] 1))",
            "irrefutable",
        ),
        (
            "unknown_qualified_fn_param",
            "(def f (fn [NoSuch/Tag] 1))",
            "unknown variant `NoSuch/Tag` in pattern",
        ),
        (
            "refutable_loop",
            "(def f (fn [^Event ev] (loop [(Event/Deleted id) ev] id)))",
            "irrefutable",
        ),
    ];

    for (name, body, expected) in cases {
        let src = format!("{header}\n{body}");
        let err = declare_module(&Dialect::new(), name, &src)
            .unwrap_err()
            .render(name, &src);
        assert!(
            err.to_lowercase().contains(&expected.to_lowercase()),
            "case `{name}`: expected `{expected}` in:\n{err}"
        );
    }
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn given_defdata_shared_across_include_with_modules_then_types_and_duplicates_work() {
    let dialect = Dialect::new().with_loader(|name| match name {
        "adt.klisp" => Ok("(defdata Status Active (Paused text))".to_string()),
        "aliases.klisp" => {
            Ok("(include \"adt.klisp\")\n(deftype StatusList (list Status))".to_string())
        }
        "dup.klisp" => Ok("(defdata Status Other)".to_string()),
        other => Err(format!("not found: {other}")),
    });

    let src = r#"
(include "aliases.klisp")
(def make_all (fn ^StatusList [^text msg]
  (cons Status/Active (cons (Status/Paused msg) '()))))
(def label_status (fn ^text [^Status s]
  (match s
    Status/Active "active"
    (Status/Paused msg) msg)))
"#;
    let m =
        declare_module(&dialect, "app", src).unwrap_or_else(|d| panic!("{}", d.render("app", src)));
    assert_eq!(
        m.get("make_all").unwrap().signature().to_string(),
        "(text) -> (list Status)"
    );
    assert_eq!(
        m.get("label_status").unwrap().signature().to_string(),
        "(Status) -> text"
    );
    let out = m
        .get("make_all")
        .unwrap()
        .call(&[Value::text("brb")], &Limits::unbounded(DEFAULT_FUEL))
        .result
        .unwrap();
    assert_eq!(
        out,
        Value::list(vec![
            Value::variant("Status", "Active", None),
            Value::variant("Status", "Paused", Some(Value::text("brb"))),
        ])
    );
    assert_eq!(
        m.get("label_status")
            .unwrap()
            .call(
                &[Value::variant("Status", "Paused", Some(Value::text("brb")))],
                &Limits::unbounded(DEFAULT_FUEL),
            )
            .result
            .unwrap(),
        Value::text("brb")
    );

    let dup_src = "(include \"adt.klisp\")\n(include \"dup.klisp\")\n(def f (fn [^Status s] s))";
    let dup_err = declare_module(&dialect, "dup_app", dup_src)
        .unwrap_err()
        .render("dup_app", dup_src);
    assert!(
        dup_err.contains("adt.klisp") && dup_err.contains("dup.klisp"),
        "{dup_err}"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_defdata_exhaustive_match_when_checked_then_nested_payloads_and_unreachable_arms_are_enforced(
) {
    let valid_src = r#"
(defdata Inner A B)
(defdata Event
  Pending
  (Signup {:email text})
  (Deleted int))
(defdata Wrap
  Empty
  (Opt (option int))
  (Nested Inner)
  (Pair [Inner (option int)])
  (Rec {:inner Inner :flag (option bool)}))

(def describe_exhaustive (fn ^text [^Event ev]
  (match ev
    Event/Pending "waiting"
    (Event/Signup {:email e}) (str "signup:" e)
    (Event/Deleted id) (if (> id 0) "deleted+" "deleted0"))))

(def describe_wildcard (fn ^text [^Event ev]
  (match ev
    Event/Pending "waiting"
    _ "other")))

(def wrap_score (fn ^int [^Wrap w]
  (match w
    Wrap/Empty 0
    (Wrap/Opt (some 0)) 10
    (Wrap/Opt (some n)) n
    (Wrap/Opt nil) -1
    (Wrap/Nested Inner/A) 1
    (Wrap/Nested Inner/B) 2
    (Wrap/Pair [Inner/A (some n)]) (+ n 100)
    (Wrap/Pair [Inner/A nil]) 100
    (Wrap/Pair [Inner/B _]) 200
    (Wrap/Rec {:inner Inner/A :flag (some _)}) 301
    (Wrap/Rec {:inner Inner/A :flag nil}) 300
    (Wrap/Rec {:inner Inner/B}) 400)))
"#;
    let m = declare_module(&Dialect::new(), "exh", valid_src)
        .unwrap_or_else(|d| panic!("{}", d.render("exh", valid_src)));
    let limits = Limits::unbounded(DEFAULT_FUEL);
    assert_eq!(
        m.get("describe_exhaustive")
            .unwrap()
            .call(&[Value::variant("Event", "Pending", None)], &limits)
            .result
            .unwrap(),
        Value::text("waiting")
    );
    assert_eq!(
        m.get("wrap_score")
            .unwrap()
            .call(
                &[Value::variant(
                    "Wrap",
                    "Opt",
                    Some(Value::Option(Some(std::sync::Arc::new(Value::Int(0)))))
                )],
                &limits
            )
            .result
            .unwrap(),
        Value::Int(10)
    );
    assert_eq!(
        m.get("wrap_score")
            .unwrap()
            .call(
                &[Value::variant(
                    "Wrap",
                    "Nested",
                    Some(Value::variant("Inner", "B", None))
                )],
                &limits
            )
            .result
            .unwrap(),
        Value::Int(2)
    );

    let preamble = r#"
(defdata Inner A B)
(defdata Other X Y)
(defdata Event Pending (Signup {:email text}) (Deleted int))
(defdata Wrap Empty (Opt (option int)) (Nested Inner) (Pair [Inner (option int)]) (Rec {:inner Inner :flag (option bool)}))
"#;
    let rejected = [
        (
            "missing_variant",
            "(def f (fn [^Event ev] (match ev Event/Pending 1 (Event/Signup _) 2)))",
            "not exhaustive",
        ),
        (
            "non_exhaustive_option_payload",
            "(def f (fn [^Wrap w] (match w Wrap/Empty 0 (Wrap/Opt (some x)) x (Wrap/Nested _) 1 (Wrap/Pair _) 2 (Wrap/Rec _) 3)))",
            "not exhaustive",
        ),
        (
            "non_exhaustive_nested_enum_payload",
            "(def f (fn [^Wrap w] (match w Wrap/Empty 0 (Wrap/Opt _) 1 (Wrap/Nested Inner/A) 2 (Wrap/Pair _) 3 (Wrap/Rec _) 4)))",
            "not exhaustive",
        ),
        (
            "non_exhaustive_tuple_payload",
            "(def f (fn [^Wrap w] (match w Wrap/Empty 0 (Wrap/Opt _) 1 (Wrap/Nested _) 2 (Wrap/Pair [Inner/A (some n)]) n (Wrap/Pair [Inner/B _]) 3 (Wrap/Rec _) 4)))",
            "not exhaustive",
        ),
        (
            "non_exhaustive_record_payload",
            "(def f (fn [^Wrap w] (match w Wrap/Empty 0 (Wrap/Opt _) 1 (Wrap/Nested _) 2 (Wrap/Pair _) 3 (Wrap/Rec {:inner Inner/A :flag (some _)}) 4 (Wrap/Rec {:inner Inner/B}) 5)))",
            "not exhaustive",
        ),
        (
            "duplicate_unit_variant",
            "(def f (fn [^Event ev] (match ev Event/Pending 1 Event/Pending 2 (Event/Signup _) 3 (Event/Deleted _) 4)))",
            "unreachable",
        ),
        (
            "variant_after_wildcard",
            "(def f (fn [^Event ev] (match ev _ 0 Event/Pending 1)))",
            "unreachable",
        ),
        (
            "variant_after_var_binding",
            "(def f (fn [^Event ev] (match ev x 0 Event/Pending 1)))",
            "unreachable",
        ),
        (
            "duplicate_payload_wildcard_arm",
            "(def f (fn [^Event ev] (match ev Event/Pending 1 (Event/Signup _) 2 (Event/Signup {:email e}) 3 (Event/Deleted _) 4)))",
            "unreachable",
        ),
        (
            "redundant_payload_subpattern_after_irrefutable",
            "(def f (fn [^Wrap w] (match w Wrap/Empty 0 (Wrap/Opt (some x)) x (Wrap/Opt (some 1)) 99 (Wrap/Opt nil) 0 (Wrap/Nested _) 1 (Wrap/Pair _) 2 (Wrap/Rec _) 3)))",
            "unreachable",
        ),
        (
            "redundant_nested_enum_arm",
            "(def f (fn [^Wrap w] (match w Wrap/Empty 0 (Wrap/Opt _) 1 (Wrap/Nested Inner/A) 2 (Wrap/Nested Inner/B) 3 (Wrap/Nested _) 4 (Wrap/Pair _) 5 (Wrap/Rec _) 6)))",
            "unreachable",
        ),
        (
            "wrong_enum_pattern",
            "(def f (fn [^Event ev] (match ev Event/Pending 1 Other/X 2 _ 3)))",
            "expected Event, found Other",
        ),
    ];

    for (name, body, expected) in rejected {
        let src = format!("{preamble}\n{body}");
        let err = declare_module(&Dialect::new(), name, &src)
            .expect_err(&format!("case `{name}` must fail"))
            .render(name, &src);
        assert!(
            err.to_lowercase().contains(&expected.to_lowercase()),
            "case `{name}`: expected `{expected}` in:\n{err}"
        );
    }
}

#[cfg(feature = "modules")]
#[test]
fn given_defdata_nominal_newtypes_first_class_ctors_and_equality_constraints_when_typed_then_rules_hold(
) {
    let valid_src = r#"
(defdata Event Pending (Signup {:email text}) (Deleted int))
(defdata UserId (UserId int))
(defdata OrderId (OrderId int))

(def same_event (fn ^bool [^Event a ^Event b] (= a b)))
(def diff_event (fn ^bool [^Event a ^Event b] (!= a b)))
(def same_uid (fn ^bool [^UserId a ^UserId b] (= a b)))
(def unwrap_uid (fn ^int [^UserId u] (match u (UserId/UserId n) n)))
(def wrap_all_uids (fn [^(list int) xs] (map UserId/UserId xs)))
(def wrap_all_deleted (fn [^(list int) xs] ((partial map Event/Deleted) xs)))
(def apply_ctor (fn [f x] (f x)))
(def make_oid (fn ^OrderId [^int n] (apply_ctor OrderId/OrderId n)))
(def unit_val (fn ^Event [] Event/Pending))
"#;
    let m = declare_module(&Dialect::new(), "nom_eq", valid_src)
        .unwrap_or_else(|d| panic!("{}", d.render("nom_eq", valid_src)));
    let limits = Limits::unbounded(DEFAULT_FUEL);

    assert_eq!(
        m.get("wrap_all_uids").unwrap().signature().to_string(),
        "((list int)) -> (list UserId)"
    );
    assert_eq!(
        m.get("wrap_all_deleted").unwrap().signature().to_string(),
        "((list int)) -> (list Event)"
    );
    assert_eq!(
        m.get("make_oid").unwrap().signature().to_string(),
        "(int) -> OrderId"
    );
    assert_eq!(
        m.get("unit_val").unwrap().signature().to_string(),
        "() -> Event"
    );

    let p = Value::variant("Event", "Pending", None);
    let d1 = Value::variant("Event", "Deleted", Some(Value::Int(1)));
    let d2 = Value::variant("Event", "Deleted", Some(Value::Int(2)));
    assert_eq!(
        m.get("same_event")
            .unwrap()
            .call(&[p.clone(), p.clone()], &limits)
            .result
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        m.get("same_event")
            .unwrap()
            .call(&[d1.clone(), d1.clone()], &limits)
            .result
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        m.get("diff_event")
            .unwrap()
            .call(&[d1.clone(), d2], &limits)
            .result
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        m.get("same_uid")
            .unwrap()
            .call(
                &[
                    Value::variant("UserId", "UserId", Some(Value::Int(5))),
                    Value::variant("UserId", "UserId", Some(Value::Int(5))),
                ],
                &limits
            )
            .result
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        m.get("unwrap_uid")
            .unwrap()
            .call(
                &[Value::variant("UserId", "UserId", Some(Value::Int(42)))],
                &limits
            )
            .result
            .unwrap(),
        Value::Int(42)
    );
    assert_eq!(
        m.get("wrap_all_uids")
            .unwrap()
            .call(&[Value::list(vec![Value::Int(1), Value::Int(2)])], &limits)
            .result
            .unwrap(),
        Value::list(vec![
            Value::variant("UserId", "UserId", Some(Value::Int(1))),
            Value::variant("UserId", "UserId", Some(Value::Int(2))),
        ])
    );
    assert_eq!(
        m.get("make_oid")
            .unwrap()
            .call(&[Value::Int(9)], &limits)
            .result
            .unwrap(),
        Value::variant("OrderId", "OrderId", Some(Value::Int(9)))
    );

    let preamble = r#"
(defdata Event Pending (Signup {:email text}) (Deleted int))
(defdata UserId (UserId int))
(defdata OrderId (OrderId int))
"#;
    let rejected = [
        (
            "nominal_newtype_eq_mismatch",
            "(def f (fn [^UserId u ^OrderId o] (= u o)))",
            "hinted ^OrderId but is used as UserId",
        ),
        (
            "nominal_newtype_vs_int",
            "(def f (fn [^UserId u] (= u 1)))",
            "hinted ^UserId but is used as int",
        ),
        (
            "first_class_ctor_wrong_payload",
            "(def f (fn [^(list text) xs] (map Event/Deleted xs)))",
            "hinted ^(list text) but is used as (list int)",
        ),
        (
            "enum_num_add_rejected",
            "(def f (fn [^Event a ^Event b] (+ a b)))",
            "expected int or float, found Event",
        ),
        (
            "enum_ord_lt_rejected",
            "(def f (fn [^Event a ^Event b] (< a b)))",
            "expected int, float, text, char or bool, found Event",
        ),
        (
            "enum_map_key_rejected",
            "(def f (fn [^Event a] {a 1}))",
            "map keys must be int, text, bool or char, found Event",
        ),
        (
            "enum_set_member_rejected",
            "(def f (fn [^Event a] #{a}))",
            "set members must be int, text, bool or char, found Event",
        ),
        (
            "newtype_non_exhaustive_literal",
            "(def f (fn [^UserId u] (match u (UserId/UserId 0) 0)))",
            "not exhaustive",
        ),
    ];
    for (name, body, expected) in rejected {
        let src = format!("{preamble}\n{body}");
        let err = declare_module(&Dialect::new(), name, &src)
            .expect_err(&format!("case `{name}` must fail"))
            .render(name, &src);
        assert!(
            err.to_lowercase().contains(&expected.to_lowercase()),
            "case `{name}`: expected `{expected}` in:\n{err}"
        );
    }
}

#[cfg(all(feature = "modules", feature = "macros"))]
#[test]
fn given_defsyntax_macro_generating_defdata_match_when_compiled_and_run_then_hygiene_preserves_variant_heads(
) {
    let source = r#"
(defdata Event
  Pending
  (Signup {:email text})
  (Deleted int))

(defsyntax handle_event
  ([?ev ?on_pending ?on_signup ?on_deleted]
   (let [tag "prefix:"]
     (match ?ev
       Event/Pending (str tag ?on_pending)
       (Event/Signup {:email e}) (str tag (?on_signup e))
       (Event/Deleted n) (str tag (?on_deleted n))))))

(def run_event (fn ^text [^Event ev ^text tag]
  (handle_event ev
    tag
    (fn [email] (str "user=" email))
    (fn [n] (if (> n 0) "pos" "zero")))))
"#;
    let m = declare_module(&Dialect::new(), "macro_adt", source)
        .unwrap_or_else(|d| panic!("{}", d.render("macro_adt", source)));
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let f = m.get("run_event").expect("run_event exported");
    assert_eq!(f.signature().to_string(), "(Event, text) -> text");

    assert_eq!(
        f.call(
            &[
                Value::variant("Event", "Pending", None),
                Value::text("wait")
            ],
            &limits
        )
        .result
        .unwrap(),
        Value::text("prefix:wait")
    );
    assert_eq!(
        f.call(
            &[
                Value::variant(
                    "Event",
                    "Signup",
                    Some(Value::record(std::collections::BTreeMap::from([(
                        std::sync::Arc::from("email"),
                        Value::text("a@b.c"),
                    )]))),
                ),
                Value::text("ignored"),
            ],
            &limits
        )
        .result
        .unwrap(),
        Value::text("prefix:user=a@b.c")
    );
    assert_eq!(
        f.call(
            &[
                Value::variant("Event", "Deleted", Some(Value::Int(3))),
                Value::text("ignored"),
            ],
            &limits
        )
        .result
        .unwrap(),
        Value::text("prefix:pos")
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_defdata_module_when_serialized_to_artifact_then_deserialized_module_runs_exhaustive_match()
{
    let source = r#"
(defdata Outcome
  Ok
  (Retry int)
  (Failed {:reason text}))

(def classify (fn ^text [^Outcome o]
  (match o
    Outcome/Ok "ok"
    (Outcome/Retry 0) "retry-now"
    (Outcome/Retry _) "retry-later"
    (Outcome/Failed {:reason r}) (str "fail:" r))))

(def make_retry (fn ^Outcome [^int n] (Outcome/Retry n)))
"#;
    let m = declare_module(&Dialect::new(), "outcomes", source)
        .unwrap_or_else(|d| panic!("{}", d.render("outcomes", source)));
    let limits = Limits::unbounded(DEFAULT_FUEL);

    let classify = m.get("classify").expect("classify");
    let classify_bytes = classify.to_artifact_text();
    let classify_restored = crate::CompiledFn::from_artifact_text(&classify_bytes)
        .expect("classify artifact round-trip");
    assert_eq!(classify_restored.signature(), classify.signature());

    let make_retry = m.get("make_retry").expect("make_retry");
    let make_retry_restored = crate::CompiledFn::from_artifact_text(&make_retry.to_artifact_text())
        .expect("make_retry artifact round-trip");
    assert_eq!(make_retry_restored.signature(), make_retry.signature());

    let r0 = make_retry_restored
        .call(&[Value::Int(0)], &limits)
        .result
        .unwrap();
    let r5 = make_retry_restored
        .call(&[Value::Int(5)], &limits)
        .result
        .unwrap();
    assert_eq!(
        classify_restored
            .call(&[Value::variant("Outcome", "Ok", None)], &limits)
            .result
            .unwrap(),
        Value::text("ok")
    );
    assert_eq!(
        classify_restored.call(&[r0], &limits).result.unwrap(),
        Value::text("retry-now")
    );
    assert_eq!(
        classify_restored.call(&[r5], &limits).result.unwrap(),
        Value::text("retry-later")
    );
    assert_eq!(
        classify_restored
            .call(
                &[Value::variant(
                    "Outcome",
                    "Failed",
                    Some(Value::record(std::collections::BTreeMap::from([(
                        std::sync::Arc::from("reason"),
                        Value::text("timeout"),
                    )]))),
                )],
                &limits
            )
            .result
            .unwrap(),
        Value::text("fail:timeout")
    );
}
