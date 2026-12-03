#[cfg(feature = "modules")]
use crate::declare_module;
#[cfg(any(feature = "modules", feature = "include"))]
use crate::Dialect;
#[cfg(any(feature = "modules", all(feature = "fs-loader", feature = "macros")))]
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
