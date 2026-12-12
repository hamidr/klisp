#[cfg(feature = "modules")]
use crate::declare_module;
#[cfg(any(feature = "modules", feature = "include"))]
use crate::Dialect;
#[cfg(any(feature = "modules", feature = "include"))]
use crate::{Limits, Value, DEFAULT_FUEL};

#[cfg(feature = "modules")]
#[test]
fn module_visibility_exposes_boundary_defs_and_hides_non_boundary_helpers() {
    let source = r#"
(def sum_list (fn [xs] (fold (fn [x acc] (+ x acc)) 0 xs)))
(def apply_twice (fn [f x] (f (f x))))
(def first_char (fn [s] \a))
(def sum_pair (fn [a b] (sum_list (cons a (cons b [])))))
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

#[cfg(all(feature = "modules", feature = "include"))]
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

#[cfg(all(feature = "fs-loader", not(feature = "modules")))]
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

#[cfg(feature = "modules")]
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

#[cfg(all(feature = "modules", feature = "include"))]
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

#[cfg(feature = "modules")]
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
(deftype Email text)
(deftype SignupEvent (open {:email Email}))

(defn on_signup ^unit [^SignupEvent ev]
  (log (:email ev)))

(defn on_any ^text [^SignupEvent ev]
  (let [_ (log (:email ev))]
    (:email ev)))
"#;
    let m = declare_module(&dialect, "io_deftype", source)
        .unwrap_or_else(|d| panic!("{}", d.render("io_deftype", source)));

    assert_eq!(
        m.get("on_signup").unwrap().signature().to_string(),
        "({:email text, ...}) -> unit ! {io}"
    );
    assert_eq!(
        m.get("on_any").unwrap().signature().to_string(),
        "({:email text, ...}) -> text ! {io}"
    );

    let bad_payload = r#"
(deftype HookResult unit)
(defn bad ^HookResult [^text msg] msg)
"#;
    let err = declare_module(&dialect, "bad_payload", bad_payload)
        .unwrap_err()
        .render("bad_payload", bad_payload);
    assert!(err.contains("unit") && err.contains("text"), "{err}");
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

#[cfg(feature = "modules")]
#[test]
fn given_defdata_with_io_effect_when_declared_then_enum_io_signature_works() {
    use crate::{BoundaryType, CommandSig, CommandType};
    let dialect = Dialect::new()
        .with_standard_prelude()
        .command(CommandSig::new(
            "audit",
            vec![CommandType::Scalar(BoundaryType::Bool)],
            CommandType::Scalar(BoundaryType::Unit),
        ));
    let source = r#"
(defdata Outcome Ok (Err text))

(defn check ^Outcome [^bool ok]
  (do (audit ok)
      (if ok Outcome/Ok (Outcome/Err "nope"))))

(defn check_alias ^Outcome [^bool ok]
  (check ok))
"#;
    let m = declare_module(&dialect, "io_enum", source)
        .unwrap_or_else(|d| panic!("{}", d.render("io_enum", source)));
    assert_eq!(
        m.get("check").unwrap().signature().to_string(),
        "(bool) -> Outcome ! {io}"
    );
    assert_eq!(
        m.get("check_alias").unwrap().signature().to_string(),
        "(bool) -> Outcome ! {io}"
    );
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
  (cons Status/Active (cons (Status/Paused msg) []))))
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

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn runtime_error_in_included_function_carries_included_source_name() {
    let dialect = Dialect::new().with_loader(|name| match name {
        "helper.klisp" => Ok("; line 1\n(def boom (fn [x]\n  (/ 1 x)))\n".to_string()),
        other => Err(format!("not found: {other}")),
    });
    let src = "(include \"helper.klisp\")\n(def main (fn [x] (boom x)))\n";
    let m = declare_module(&dialect, "app.klisp", src)
        .unwrap_or_else(|d| panic!("{}", d.render("app.klisp", src)));
    let main_fn = m.get("main").unwrap();
    let out = main_fn.call(&[Value::Int(0)], &Limits::unbounded(DEFAULT_FUEL));
    match out.result {
        Err(crate::CallError::Body {
            reason,
            pos,
            source,
        }) => {
            assert_eq!(reason, "division by zero");
            assert_eq!(pos.line, 3);
            assert_eq!(source.as_deref(), Some("helper.klisp"));
        }
        other => panic!("expected body error from helper.klisp, got {other:?}"),
    }
}

#[cfg(feature = "modules")]
#[test]
fn module_refuses_pipe_prefix_defs_and_macros_while_allowing_io_prefix_and_unqualified_shadowing() {
    let dialect = Dialect::new().with_standard_prelude();
    for (prefix, source) in [
        ("pipe/", "(def pipe/map (fn [f p] p))"),
        (
            "pipe/",
            "(defsyntax pipe/my-mac ([?x] ?x))\n(def f (fn [] 1))",
        ),
    ] {
        let err = declare_module(&dialect, "mod", source).unwrap_err();
        assert!(
            err.message.contains("reserved") && err.message.contains(prefix),
            "expected reserved `{prefix}` refusal for `{source}`, got: {}",
            err.message
        );
    }

    let io_ok = "(def io/helper (fn [^int x] (+ x 1)))";
    assert!(declare_module(&dialect, "io_ok", io_ok).is_ok());

    let ok_src = "(def count (fn [^int x] (+ x 1)))";
    let m = declare_module(&dialect, "ok", ok_src)
        .unwrap_or_else(|d| panic!("{}", d.render("ok", ok_src)));
    assert_eq!(
        m.get("count")
            .unwrap()
            .call(&[Value::Int(41)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Int(42)
    );
}

#[test]
fn given_char_hint_when_declared_then_accepts_char_and_rejects_non_char() {
    let ok = crate::declare(
        "char_ok",
        "(fn [s] (let [f (fn ^bool [^char c] (= c \\a))] (match (car (chars s)) nil false (some c) (f c))))",
    );
    assert!(ok.is_ok(), "expected ^char to succeed, got: {ok:?}");

    let bad = crate::declare("char_bad", "(fn [^char x] (+ x 1))").unwrap_err();
    assert!(
        bad.message.contains("char"),
        "expected char mismatch diagnostic, got: {}",
        bad.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_defsig_concrete_and_order_independent_when_declared_then_disambiguates_and_specializes() {
    let source = r#"
(deftype User {:email text})
(defdata Status Ok (Err text))

(defsig no-user [] -> (option int))
(def no-user (fn [] nil))

(def id-int (fn [x] x))
(defsig id-int [int] -> int)

(defsig is-a [char] -> bool)
(def is-a (fn [c] (= c \a)))

(defsig starts-with-a [text] -> bool)
(def starts-with-a (fn [s] (match (chars s) [] false [c & _] (is-a c))))

(defsig user-status [User] -> Status)
(def user-status (fn [u] (if (= (:email u) "") (Status/Err "empty") Status/Ok)))
"#;
    let m = declare_module(&Dialect::new(), "concrete", source)
        .unwrap_or_else(|d| panic!("{}", d.render("concrete", source)));

    let no_user = m.get("no-user").expect("no-user exported");
    assert_eq!(no_user.signature().to_string(), "() -> int?");
    assert_eq!(
        no_user
            .call(&[], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Option(None)
    );

    let id_int = m.get("id-int").expect("id-int exported");
    assert_eq!(id_int.signature().to_string(), "(int) -> int");
    assert_eq!(
        id_int
            .call(&[Value::Int(7)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Int(7)
    );

    assert!(m.get("is-a").is_none(), "char helper stays module-private");
    let starts = m.get("starts-with-a").expect("starts-with-a exported");
    assert_eq!(
        starts
            .call(&[Value::text("abc")], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        starts
            .call(&[Value::text("xyz")], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Bool(false)
    );

    let status = m.get("user-status").expect("user-status exported");
    let rec = Value::record(std::collections::BTreeMap::from([(
        std::sync::Arc::from("email"),
        Value::text("ada@example.test"),
    )]));
    assert_eq!(
        status
            .call(&[rec], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::variant("Status", "Ok", None)
    );
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn given_defsig_in_included_module_file_when_declared_then_checks_across_files() {
    let dialect = Dialect::new().with_loader(|name| match name {
        "sigs" => Ok(r#"
(defsig double-int [int] -> int)
(defsig no-item [] -> (option text))
(def no-item (fn [] nil))
"#
        .to_string()),
        other => Err(format!("missing: {other}")),
    });
    let src = r#"
(include "sigs")
(def double-int (fn [x] (+ x x)))
"#;
    let m =
        declare_module(&dialect, "app", src).unwrap_or_else(|d| panic!("{}", d.render("app", src)));
    assert_eq!(
        m.get("double-int").unwrap().signature().to_string(),
        "(int) -> int"
    );
    assert_eq!(
        m.get("no-item").unwrap().signature().to_string(),
        "() -> text?"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_defsig_with_io_return_when_declared_then_enables_bang_and_wrap_io() {
    use crate::{BoundaryType, CommandSig, CommandType};

    let dialect = Dialect::new()
        .with_standard_prelude()
        .command(CommandSig::new(
            "ping",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Text),
        ));
    let src = r#"
(defsig call-ping [int] -> text ! #{io})
(defn call-ping [n] (ping n))

(defsig pure-io [int] -> int ! #{io})
(defn pure-io [n] (+ n 1))
"#;
    let m = declare_module(&dialect, "io_mod", src)
        .unwrap_or_else(|d| panic!("{}", d.render("io_mod", src)));
    let f1 = m.get("call-ping").expect("call-ping exported");
    assert_eq!(f1.signature().to_string(), "(int) -> text ! {io}");
    let f3 = m.get("pure-io").expect("pure-io exported");
    assert_eq!(f3.signature().to_string(), "(int) -> int ! {io}");

    let step = f3.step(
        &[Value::Int(41)],
        &crate::Journal::new(),
        &crate::ChainLimits::unbounded(DEFAULT_FUEL),
    );
    match step.result {
        Ok(crate::StepResult::Done(v)) => assert_eq!(v, Value::Int(42)),
        other => panic!("expected Done(42), got {other:?}"),
    }
}

#[cfg(feature = "modules")]
#[test]
fn given_defsig_polymorphic_and_higher_order_when_checked_then_enforces_rigidity() {
    let ok_src = r#"
(defsig id [a] -> a)
(def id (fn [x] x))

(defsig opt-map [(fn [a] b) (option a)] -> (option b))
(def opt-map (fn [f opt]
  (match opt
    nil nil
    (some x) (some (f x)))))

(defsig run [int] -> (option text))
(def run (fn [n]
  (opt-map (fn [x] (if (= (id x) 1) (id "one") "other")) (some n))))
"#;
    let m = declare_module(&Dialect::new(), "poly", ok_src)
        .unwrap_or_else(|d| panic!("{}", d.render("poly", ok_src)));
    assert!(m.get("id").is_none());
    assert!(m.get("opt-map").is_none());
    let run = m.get("run").expect("run exported");
    assert_eq!(
        run.call(&[Value::Int(1)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Option(Some(std::sync::Arc::new(Value::text("one"))))
    );

    let bad_id = r#"
(defsig id [a] -> a)
(def id (fn [x] (+ x 1)))
"#;
    let err = declare_module(&Dialect::new(), "bad_id", bad_id).unwrap_err();
    assert!(
        err.message.contains("a") || err.message.contains("int"),
        "expected rigid skolem rejection, got: {}",
        err.message
    );

    let bad_opt_map = r#"
(defsig opt-map [(fn [a] b) (option a)] -> (option b))
(def opt-map (fn [f opt]
  (match opt
    nil nil
    (some x) (some (f (+ x 1))))))
"#;
    assert!(
        declare_module(&Dialect::new(), "bad_opt", bad_opt_map).is_err(),
        "opt-map over-specializing `a` to int must be refused"
    );

    let bad_opt_ret = r#"
(defsig opt-map [(fn [a] b) (option a)] -> (option b))
(def opt-map (fn [f opt]
  (match opt
    nil nil
    (some _) (some 1))))
"#;
    assert!(
        declare_module(&Dialect::new(), "bad_opt_ret", bad_opt_ret).is_err(),
        "opt-map returning concrete int for `b` must be refused"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_defsig_rigid_open_row_when_checked_then_allows_wider_callers_and_refuses_undeclared_fields(
) {
    let ok_src = r#"
(defsig get-email [(open {:email text})] -> text)
(def get-email (fn [u] (:email u)))

(defsig call-wider [] -> text)
(def call-wider (fn [] (get-email {:email "a@b.test" :age 30})))
"#;
    let m = declare_module(&Dialect::new(), "open_ok", ok_src)
        .unwrap_or_else(|d| panic!("{}", d.render("open_ok", ok_src)));
    let get_email = m.get("get-email").expect("get-email exported");
    assert_eq!(
        get_email.signature().to_string(),
        "({:email text, ...}) -> text"
    );
    let wider = Value::record(std::collections::BTreeMap::from([
        (std::sync::Arc::from("email"), Value::text("host@b.test")),
        (std::sync::Arc::from("age"), Value::Int(99)),
    ]));
    assert_eq!(
        get_email
            .call(&[wider], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::text("host@b.test")
    );
    assert_eq!(
        m.get("call-wider")
            .unwrap()
            .call(&[], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::text("a@b.test")
    );

    let bad_src = r#"
(defsig get-email [(open {:email text})] -> text)
(def get-email (fn [u] (:age u)))
"#;
    let err = declare_module(&Dialect::new(), "open_bad", bad_src).unwrap_err();
    assert!(
        err.message.contains("age") || err.message.contains("missing"),
        "expected rigid open row rejection for :age, got: {}",
        err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_defsig_polymorphic_recursion_when_checked_then_succeeds() {
    let src = r#"
(defsig nest [int a] -> int)
(def nest (fn [n x]
  (if (<= n 0)
      0
      (+ 1 (nest (- n 1) [x x])))))

(defsig run [int] -> int)
(def run (fn [n] (nest n "seed")))
"#;
    let m = declare_module(&Dialect::new(), "poly_rec", src)
        .unwrap_or_else(|d| panic!("{}", d.render("poly_rec", src)));
    assert_eq!(
        m.get("run")
            .unwrap()
            .call(&[Value::Int(3)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Int(3)
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_defsig_invalid_forms_when_declared_then_refused_with_diagnostics() {
    let cases: &[(&str, &str)] = &[
        (
            "orphan",
            "(defsig ghost [int] -> int)\n(def real (fn [x] (+ x 1)))",
        ),
        (
            "duplicate",
            "(defsig f [int] -> int)\n(defsig f [int] -> int)\n(def f (fn [x] x))",
        ),
        ("arity", "(defsig f [int int] -> int)\n(def f (fn [x] x))"),
        (
            "mix_param_hint",
            "(defsig f [int] -> int)\n(def f (fn [^int x] x))",
        ),
        (
            "mix_ret_hint",
            "(defsig f [int] -> int)\n(def f (fn ^int [x] x))",
        ),
        (
            "uppercase_typo",
            "(deftype User {:email text})\n(defsig f [Usre] -> text)\n(def f (fn [u] (:email u)))",
        ),
        (
            "poly_map_key",
            "(defsig f [(map a int)] -> int)\n(def f (fn [_] 0))",
        ),
        (
            "poly_set_key",
            "(defsig f [(set a)] -> int)\n(def f (fn [_] 0))",
        ),
        (
            "open_in_return",
            "(defsig f [int] -> (open {:a int}))\n(def f (fn [x] {:a x}))",
        ),
        ("nested_defsig", "(def f (fn [x] (defsig g [int] -> int)))"),
    ];
    for (label, src) in cases {
        assert!(
            declare_module(&Dialect::new(), label, src).is_err(),
            "case `{label}` must be refused"
        );
    }

    let reserved_dialect = Dialect::new().reserve_names(["secret"]);
    let reserved_src = "(defsig secret [int] -> int)\n(def secret (fn [x] x))";
    let err = declare_module(&reserved_dialect, "res", reserved_src).unwrap_err();
    assert!(
        err.message.contains("reserved"),
        "expected reserved name refusal, got: {}",
        err.message
    );

    let decl_err = crate::declare_with(&Dialect::new(), "d", "(defsig f [int] -> int)");
    assert!(decl_err.is_err(), "defsig in declare_with must be refused");

    #[cfg(feature = "include")]
    {
        let inc_dialect = Dialect::new().with_loader(|_| Ok("(defsig f [int] -> int)".to_string()));
        let inc_err = crate::declare_with(&inc_dialect, "d", "(include \"s\")\n(fn [x] x)");
        assert!(
            inc_err.is_err(),
            "defsig in non-module included file must be refused"
        );
    }
}

#[cfg(feature = "modules")]
#[test]
fn given_defsig_rigid_open_row_passed_to_boundary_command_when_called_then_enforces_boundary_safety(
) {
    use crate::{BoundaryType, CommandSig, CommandType};
    use std::collections::BTreeMap;

    let dialect = Dialect::new()
        .with_standard_prelude()
        .command(CommandSig::new(
            "send-email",
            vec![CommandType::OpenRecord(BTreeMap::from([(
                "email".to_string(),
                CommandType::Scalar(BoundaryType::Text),
            )]))],
            CommandType::Scalar(BoundaryType::Unit),
        ));

    let good_src = r#"
(defsig send [(open {:email text})] -> unit ! #{io})
(defn send [u] (send-email u))

(defsig good-caller [] -> unit ! #{io})
(defn good-caller [] (send {:email "a@b.test" :age 30}))
"#;
    let m = declare_module(&dialect, "open_cmd_ok", good_src)
        .unwrap_or_else(|d| panic!("{}", d.render("open_cmd_ok", good_src)));
    assert!(m.get("send").is_some());
    assert!(m.get("good-caller").is_some());

    let bad_cross_scc = r#"
(defsig send [(open {:email text})] -> unit ! #{io})
(defn send [u] (send-email u))

(defsig bad-caller [] -> unit ! #{io})
(defn bad-caller [] (send {:email "a@b.test" :bad (fn [x] x)}))
"#;
    assert!(
        declare_module(&dialect, "open_cmd_bad", bad_cross_scc).is_err(),
        "cross-SCC caller smuggling a closure into open-record IO command must be refused"
    );

    let bad_same_scc = r#"
(defsig send [bool (open {:email text})] -> unit ! #{io})
(defn send [b u]
  (if b
    (send-email u)
    (bad-caller false)))

(defsig bad-caller [bool] -> unit ! #{io})
(defn bad-caller [b]
  (if b
    (send true {:email "a@b.test" :bad (fn [x] x)})
    ()))
"#;
    assert!(
        declare_module(&dialect, "open_cmd_bad_scc", bad_same_scc).is_err(),
        "same-SCC caller smuggling a closure into open-record IO command must be refused"
    );
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn diag_source_declare_module_and_includes_attribute_all_phases() {
    use std::collections::BTreeMap;

    let make_dialect = |files: Vec<(&str, &str)>| {
        let map: BTreeMap<String, String> = files
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Dialect::new().with_loader(move |name| {
            map.get(name)
                .cloned()
                .ok_or_else(|| format!("missing `{name}`"))
        })
    };

    let d_parse_inc = declare_module(
        &make_dialect(vec![("bad_parse.klisp", "\n(def f (fn [x]")]),
        "app",
        "(include \"bad_parse.klisp\")\n(def main (fn ^int [^int x] x))",
    )
    .unwrap_err();
    assert_eq!(d_parse_inc.source.as_deref(), Some("bad_parse.klisp"));
    assert_eq!(d_parse_inc.pos.unwrap().line, 2);

    let d_parse_mod = declare_module(&Dialect::new(), "app", "\n(def main (fn [x]").unwrap_err();
    assert_eq!(d_parse_mod.source.as_deref(), Some("app"));
    assert_eq!(d_parse_mod.pos.unwrap().line, 2);

    let d_nested = declare_module(
        &make_dialect(vec![
            ("mid.klisp", "(include \"leaf.klisp\")"),
            ("leaf.klisp", "\n\n(def f (fn [x] (+ x \"nope\")))"),
        ]),
        "app",
        "(include \"mid.klisp\")\n(def main (fn ^int [^int x] (f x)))",
    )
    .unwrap_err();
    assert_eq!(d_nested.source.as_deref(), Some("leaf.klisp"));
    assert_eq!(d_nested.pos.unwrap().line, 3);

    let d_lower_inc = declare_module(
        &make_dialect(vec![("bad_type.klisp", "\n(deftype Bad UnknownAlias)")]),
        "app",
        "(include \"bad_type.klisp\")\n(def main (fn ^int [^int x] x))",
    )
    .unwrap_err();
    assert_eq!(d_lower_inc.source.as_deref(), Some("bad_type.klisp"));
    assert_eq!(d_lower_inc.pos.unwrap().line, 2);

    let d_dup = declare_module(
        &make_dialect(vec![("dup.klisp", "\n(def f (fn ^int [^int x] x))")]),
        "app",
        "(include \"dup.klisp\")\n\n(def f (fn ^int [^int x] (+ x 1)))",
    )
    .unwrap_err();
    assert_eq!(d_dup.source.as_deref(), Some("app"));
    assert_eq!(d_dup.pos.unwrap().line, 3);

    let d_res = declare_module(
        &make_dialect(vec![("res.klisp", "\n(def secret (fn ^int [^int x] x))")])
            .reserve_names(["secret"]),
        "app",
        "(include \"res.klisp\")\n(def main (fn ^int [^int x] x))",
    )
    .unwrap_err();
    assert_eq!(d_res.source.as_deref(), Some("res.klisp"));
    assert_eq!(d_res.pos.unwrap().line, 2);

    let d_deferred = declare_module(
        &make_dialect(vec![(
            "deferred.klisp",
            "\n(def helper (fn [x] (= x (fn [y] y))))",
        )]),
        "app",
        "(include \"deferred.klisp\")\n(def main (fn ^bool [] (helper (fn [z] z))))",
    )
    .unwrap_err();
    assert_eq!(d_deferred.source.as_deref(), Some("deferred.klisp"));
    assert_eq!(d_deferred.pos.unwrap().line, 2);

    let d_poly_call = declare_module(
        &make_dialect(vec![("poly.klisp", "(def same (fn [x y] (= x y)))")]),
        "app",
        "(include \"poly.klisp\")\n\n(def main (fn ^bool [] (same (fn [a] a) (fn [b] b))))",
    )
    .unwrap_err();
    assert_eq!(d_poly_call.source.as_deref(), Some("app"));
    assert_eq!(d_poly_call.pos.unwrap().line, 3);

    let d_partial = declare_module(
        &make_dialect(vec![("part.klisp", "\n(def bad_p (fn [f] (partial f 1)))")]),
        "app",
        "(include \"part.klisp\")\n(def main (fn [] (bad_p 42)))",
    )
    .unwrap_err();
    assert_eq!(d_partial.source.as_deref(), Some("part.klisp"));
    assert_eq!(d_partial.pos.unwrap().line, 2);

    let d_defsig = declare_module(
        &make_dialect(vec![("sig.klisp", "\n(defsig f [int int] -> int)")]),
        "app",
        "(include \"sig.klisp\")\n(def f (fn [x] x))",
    )
    .unwrap_err();
    assert_eq!(d_defsig.source.as_deref(), Some("sig.klisp"));
    assert_eq!(d_defsig.pos.unwrap().line, 2);
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn diag_source_declare_module_macro_errors() {
    use std::collections::BTreeMap;

    let map: BTreeMap<String, String> = [
        (
            "bad_macro.klisp".to_string(),
            "\n(defsyntax broken)".to_string(),
        ),
        (
            "good_macro.klisp".to_string(),
            "(defsyntax one ([?x] ?x))".to_string(),
        ),
        (
            "bad_call.klisp".to_string(),
            "(include \"good_macro.klisp\")\n(def f (fn ^int [^int x] (one x x)))".to_string(),
        ),
    ]
    .into_iter()
    .collect();
    let dialect = Dialect::new().with_loader(move |name| {
        map.get(name)
            .cloned()
            .ok_or_else(|| format!("missing `{name}`"))
    });

    let d_bad_def = declare_module(
        &dialect,
        "app",
        "(include \"bad_macro.klisp\")\n(def main (fn ^int [^int x] x))",
    )
    .unwrap_err();
    assert_eq!(d_bad_def.source.as_deref(), Some("bad_macro.klisp"));
    assert_eq!(d_bad_def.pos.unwrap().line, 2);

    let d_bad_call = declare_module(
        &dialect,
        "app",
        "(include \"bad_call.klisp\")\n(def main (fn ^int [^int x] (f x)))",
    )
    .unwrap_err();
    assert_eq!(d_bad_call.source.as_deref(), Some("bad_call.klisp"));
    assert_eq!(d_bad_call.pos.unwrap().line, 2);
}

#[cfg(feature = "include")]
#[test]
fn diag_source_declare_with_and_free_symbols_includes() {
    use crate::{declare_with, free_symbols};
    use std::collections::BTreeMap;

    let map: BTreeMap<String, String> = [
        ("good.klisp".to_string(), "(deftype Age int)".to_string()),
        ("bad_parse.klisp".to_string(), "\n(deftype Bad".to_string()),
        (
            "bad_alias.klisp".to_string(),
            "\n(deftype Bad MissingType)".to_string(),
        ),
    ]
    .into_iter()
    .collect();
    let dialect = Dialect::new().with_loader(move |name| {
        map.get(name)
            .cloned()
            .ok_or_else(|| format!("missing `{name}`"))
    });

    let d_inc_parse = declare_with(
        &dialect,
        "f",
        "(include \"bad_parse.klisp\")\n(fn ^int [^int x] x)",
    )
    .unwrap_err();
    assert_eq!(d_inc_parse.source.as_deref(), Some("bad_parse.klisp"));
    assert_eq!(d_inc_parse.pos.unwrap().line, 2);

    let d_inc_alias = declare_with(
        &dialect,
        "f",
        "(include \"bad_alias.klisp\")\n(fn ^int [^int x] x)",
    )
    .unwrap_err();
    assert_eq!(d_inc_alias.source.as_deref(), Some("bad_alias.klisp"));
    assert_eq!(d_inc_alias.pos.unwrap().line, 2);

    let d_main_type = declare_with(
        &dialect,
        "f",
        "(include \"good.klisp\")\n(fn ^Age [^Age x] (+ x \"nope\"))",
    )
    .unwrap_err();
    assert_eq!(d_main_type.source, None);
    assert_eq!(d_main_type.pos.unwrap().line, 2);

    let d_free_inc =
        free_symbols(&dialect, "(include \"bad_parse.klisp\")\n(fn [x] x)").unwrap_err();
    assert_eq!(d_free_inc.source.as_deref(), Some("bad_parse.klisp"));
    assert_eq!(d_free_inc.pos.unwrap().line, 2);

    let d_free_main = free_symbols(&dialect, "(include \"good.klisp\")\n(fn [x]").unwrap_err();
    assert_eq!(d_free_main.source, None);
    assert_eq!(d_free_main.pos.unwrap().line, 2);
}

#[cfg(feature = "modules")]
#[test]
fn helper_compilation_ordering_mutual_recursion_polymorphic_and_runtime_source() {
    use crate::{declare_with_helpers, CallError, Limits, Value, DEFAULT_FUEL};

    let compiled = declare_with_helpers(
        &Dialect::new(),
        "entry",
        "(fn ^text [^int n]\n  (if (is_even n)\n    (id (tag_even (step_a n)))\n    (id \"odd\")))",
        [
            ("step_a", "(fn [x] (step_b (+ x 1)))"),
            ("is_even", "(fn [n] (if (= n 0) true (is_odd (- n 1))))"),
            ("step_b", "(fn [x] (* (id x) 2))"),
            ("is_odd", "(fn [n] (if (= n 0) false (is_even (- n 1))))"),
            ("id", "(fn [x] x)"),
            ("tag_even", "(fn [n] (if (= n 10) \"ten\" \"other\"))"),
        ],
    )
    .expect("arbitrary ordering, transitive calls, mutual recursion, and polymorphic helpers");

    assert_eq!(compiled.name(), "entry");
    assert_eq!(compiled.signature().to_string(), "(int) -> text");

    let out_even = compiled.call(&[Value::Int(4)], &Limits::unbounded(DEFAULT_FUEL));
    assert_eq!(out_even.result.unwrap(), Value::text("ten"));

    let out_odd = compiled.call(&[Value::Int(3)], &Limits::unbounded(DEFAULT_FUEL));
    assert_eq!(out_odd.result.unwrap(), Value::text("odd"));

    let div_fn = declare_with_helpers(
        &Dialect::new(),
        "run",
        "(fn ^int [^int x] (div_helper x))",
        [("div_helper", "(fn [n]\n  (/ n 0))")],
    )
    .expect("div_fn compiles");

    let err = div_fn
        .call(&[Value::Int(5)], &Limits::unbounded(DEFAULT_FUEL))
        .result
        .unwrap_err();
    match err {
        CallError::Body { pos, source, .. } => {
            assert_eq!(source.as_deref(), Some("div_helper"));
            assert_eq!(pos.line, 2);
        }
        other => panic!("expected CallError::Body, got {other:?}"),
    }
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn helper_compilation_error_attribution_all_stages() {
    use crate::{declare_with_helpers, Pos};
    use std::collections::BTreeMap;

    let files: BTreeMap<String, String> = [
        (
            "inc_parse.klisp".to_string(),
            "\n(def x (fn [a]".to_string(),
        ),
        (
            "inc_macro.klisp".to_string(),
            "\n(defsyntax broken)".to_string(),
        ),
        (
            "inc_good_macro.klisp".to_string(),
            "(defsyntax one ([?x] ?x))".to_string(),
        ),
        (
            "inc_type.klisp".to_string(),
            "\n(def bad_inc (fn ^int [^int x] (+ x \"no\")))".to_string(),
        ),
        (
            "inc_deferred.klisp".to_string(),
            "\n(def bad_part (fn [f] (partial f 1)))".to_string(),
        ),
    ]
    .into_iter()
    .collect();
    let dialect = Dialect::new().with_loader(move |name| {
        files
            .get(name)
            .cloned()
            .ok_or_else(|| format!("missing `{name}`"))
    });

    let d = declare_with_helpers(&dialect, "target", "\n  (fn [x]", []).unwrap_err();
    assert_eq!(d.source.as_deref(), Some("target"));
    assert_eq!(d.pos, Some(Pos { line: 2, col: 10 }));

    let d = declare_with_helpers(
        &dialect,
        "target",
        "(fn ^int [^int x] x)",
        [("helper_a", "\n (fn [y]")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("helper_a"));
    assert_eq!(d.pos, Some(Pos { line: 2, col: 9 }));

    let d = declare_with_helpers(
        &dialect,
        "target",
        "(fn ^int [^int x] x)",
        [("helper_a", "(include \"inc_parse.klisp\")\n(fn [y] y)")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("inc_parse.klisp"));
    assert_eq!(d.pos.unwrap().line, 2);

    let d = declare_with_helpers(
        &dialect,
        "target",
        "(include \"inc_good_macro.klisp\")\n(fn ^int [^int x] (one x x))",
        [],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("target"));
    assert_eq!(d.pos.unwrap().line, 2);

    let d = declare_with_helpers(
        &dialect,
        "target",
        "(fn ^int [^int x] (h x))",
        [(
            "h",
            "(include \"inc_good_macro.klisp\")\n(fn [y] (one y y))",
        )],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("h"));
    assert_eq!(d.pos.unwrap().line, 2);

    let d = declare_with_helpers(
        &dialect,
        "target",
        "(fn ^int [^int x] x)",
        [("h", "(include \"inc_macro.klisp\")\n(fn [y] y)")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("inc_macro.klisp"));
    assert_eq!(d.pos.unwrap().line, 2);

    let d = declare_with_helpers(&dialect, "target", "\n  42", []).unwrap_err();
    assert_eq!(d.source.as_deref(), Some("target"));
    assert_eq!(d.pos, Some(Pos { line: 2, col: 3 }));

    let d = declare_with_helpers(
        &dialect,
        "target",
        "(fn ^int [^int x] x)",
        [("h_lower", "\n   42")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("h_lower"));
    assert_eq!(d.pos, Some(Pos { line: 2, col: 4 }));

    let d =
        declare_with_helpers(&dialect, "target", "\n(fn [x]\n  (+ 1 \"bad\"))", []).unwrap_err();
    assert_eq!(d.source.as_deref(), Some("target"));
    assert_eq!(d.pos, Some(Pos { line: 3, col: 8 }));

    let d = declare_with_helpers(
        &dialect,
        "target",
        "(fn ^int [^int x] (h_type x))",
        [("h_type", "\n(fn [y]\n  (+ 1 \"bad\"))")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("h_type"));
    assert_eq!(d.pos, Some(Pos { line: 3, col: 8 }));

    let d = declare_with_helpers(
        &dialect,
        "target",
        "(include \"inc_type.klisp\")\n(fn ^int [^int x] (bad_inc x))",
        [],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("inc_type.klisp"));
    assert_eq!(d.pos.unwrap().line, 2);

    let d = declare_with_helpers(
        &dialect,
        "target",
        "\n(fn ^bool [^int x]\n  (< (fn [a] a) (fn [b] b)))",
        [],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("target"));
    assert_eq!(d.pos.unwrap().line, 3);

    let d = declare_with_helpers(
        &dialect,
        "target",
        "(fn ^int [^int x] (h_part 42))",
        [("h_part", "\n(fn [f]\n  (partial f 1))")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("h_part"));
    assert_eq!(d.pos.unwrap().line, 3);

    let d = declare_with_helpers(
        &dialect,
        "target",
        "(include \"inc_deferred.klisp\")\n(fn ^int [^int x] (bad_part 42))",
        [],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("inc_deferred.klisp"));
    assert_eq!(d.pos.unwrap().line, 2);
}

#[cfg(feature = "modules")]
#[test]
fn helper_compilation_rejections_and_type_defs() {
    use crate::{declare_with_helpers, Limits, SourceLimits, Value, DEFAULT_FUEL};

    let d = declare_with_helpers(
        &Dialect::new(),
        "target",
        "(fn ^int [^int x] (dup x))",
        [("dup", "(fn [x] x)"), ("dup", "(fn [x] (+ x 1))")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("dup"));

    let d = declare_with_helpers(
        &Dialect::new(),
        "target",
        "(fn ^int [^int x] x)",
        [("target", "(fn [x] (+ x 1))")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("target"));

    let reserved = Dialect::new().reserve_names(["secret"]);
    let d = declare_with_helpers(&reserved, "secret", "(fn ^int [^int x] x)", []).unwrap_err();
    assert_eq!(d.source.as_deref(), Some("secret"));
    assert!(d.message.contains("reserved"));

    let d = declare_with_helpers(
        &reserved,
        "target",
        "(fn ^int [^int x] x)",
        [("secret", "(fn [x] x)")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("secret"));
    assert!(d.message.contains("reserved"));

    let d = declare_with_helpers(
        &reserved,
        "target",
        "(fn ^int [^int x] (h x))",
        [("h", "(fn [secret] secret)")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("h"));
    assert!(d.message.contains("reserved"));

    let d = declare_with_helpers(&Dialect::new(), "target", "", []).unwrap_err();
    assert_eq!(d.source.as_deref(), Some("target"));

    let d = declare_with_helpers(
        &Dialect::new(),
        "target",
        "(fn ^int [^int x] x)\n(fn ^int [^int y] y)",
        [],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("target"));
    assert_eq!(d.pos.unwrap().line, 2);

    let d = declare_with_helpers(
        &Dialect::new(),
        "target",
        "(fn ^int [^int x] x)",
        [("h_empty", "(deftype OnlyType int)")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("h_empty"));

    let d = declare_with_helpers(
        &Dialect::new(),
        "target",
        "(fn ^int [^int x] x)",
        [("h_two", "(fn [x] x)\n(fn [y] y)")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("h_two"));
    assert_eq!(d.pos.unwrap().line, 2);

    let tight = Dialect::new().with_source_limits(SourceLimits {
        max_bytes: 32,
        ..SourceLimits::default()
    });
    let d = declare_with_helpers(
        &tight,
        "target",
        "(fn ^int [^int x] (h x))",
        [("h", "(fn [x] (+ x 1))")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("h"));

    let d = declare_with_helpers(&Dialect::new(), "poly_target", "(fn [x] x)", []).unwrap_err();
    assert_eq!(d.source.as_deref(), Some("poly_target"));

    let f = declare_with_helpers(
        &Dialect::new(),
        "describe",
        "(defdata Status Ok (Err text))\n(fn ^text [^Status s] (fmt_status s))",
        [(
            "fmt_status",
            "(deftype Label text)\n(fn ^Label [^Status s] (match s Status/Ok \"ok\" (Status/Err m) m))",
        )],
    )
    .expect("deftype and defdata in target and helper sources");
    assert_eq!(f.signature().to_string(), "(Status) -> text");
    let res = f
        .call(
            &[Value::variant("Status", "Err", Some(Value::text("boom")))],
            &Limits::unbounded(DEFAULT_FUEL),
        )
        .result
        .unwrap();
    assert_eq!(res, Value::text("boom"));
}

#[cfg(feature = "modules")]
#[test]
fn helper_compilation_forbid_user_macros_and_prelude_roles() {
    use crate::{declare_with_helpers, Limits, Value, DEFAULT_FUEL};

    let strict = Dialect::new().forbid_user_macros(true);
    let d = declare_with_helpers(
        &strict,
        "target",
        "(defsyntax m ([?x] ?x))\n(fn ^int [^int x] (m x))",
        [],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("target"));

    let d = declare_with_helpers(
        &strict,
        "target",
        "(fn ^int [^int x] (h x))",
        [("h", "(defsyntax m ([?x] ?x))\n(fn [x] (m x))")],
    )
    .unwrap_err();
    assert_eq!(d.source.as_deref(), Some("h"));

    let with_prelude = Dialect::new()
        .with_standard_prelude()
        .forbid_user_macros(true);
    let is_pos = declare_with_helpers(
        &with_prelude,
        "is_pos",
        "(pred [^int x] (gt_zero x))",
        [("gt_zero", "(pred [n] (> n 0))")],
    )
    .expect("pred role macro allowed under forbid_user_macros");
    assert_eq!(is_pos.signature().to_string(), "(int) -> bool");
    assert_eq!(
        is_pos
            .call(&[Value::Int(3)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Bool(true)
    );
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn helper_compilation_include_dedup_cycles_and_single_source_none() {
    use crate::{declare, declare_with, declare_with_helpers, free_symbols};
    use std::collections::BTreeMap;

    let files: BTreeMap<String, String> = [
        ("types.klisp".to_string(), "(deftype Age int)".to_string()),
        (
            "cyc_a.klisp".to_string(),
            "(include \"cyc_b.klisp\")".to_string(),
        ),
        (
            "cyc_b.klisp".to_string(),
            "(include \"cyc_a.klisp\")".to_string(),
        ),
        ("h1".to_string(), "(deftype Tag text)".to_string()),
        (
            "inc_bad.klisp".to_string(),
            "\n(def bad (fn ^int [^int x] (+ x \"x\")))".to_string(),
        ),
    ]
    .into_iter()
    .collect();
    let dialect = Dialect::new().with_loader(move |name| {
        files
            .get(name)
            .cloned()
            .ok_or_else(|| format!("missing `{name}`"))
    });

    let f = declare_with_helpers(
        &dialect,
        "main",
        "(include \"types.klisp\")\n(fn ^Age [^Age x] (h1 x))",
        [
            ("h1", "(include \"types.klisp\")\n(fn [^Age x] (+ x 1))"),
            ("h2", "(include \"h1\")\n(fn [^Tag t] t)"),
        ],
    )
    .expect("shared include dedup and clean active_stack across siblings");
    assert_eq!(f.signature().to_string(), "(int) -> int");

    let d_cyc = declare_with_helpers(
        &dialect,
        "main",
        "(fn ^int [^int x] x)",
        [("h_cyc", "(include \"cyc_a.klisp\")\n(fn [x] x)")],
    )
    .unwrap_err();
    assert_eq!(d_cyc.source.as_deref(), Some("cyc_b.klisp"));

    let d_mod = declare_module(
        &dialect,
        "app",
        "(include \"inc_bad.klisp\")\n(def main (fn ^int [^int x] (bad x)))",
    )
    .unwrap_err();
    assert_eq!(d_mod.source.as_deref(), Some("inc_bad.klisp"));
    assert_eq!(d_mod.pos.unwrap().line, 2);

    assert_eq!(
        declare("f", "(fn [x] (+ x \"a\"))").unwrap_err().source,
        None
    );
    assert_eq!(
        declare_with(&dialect, "f", "(fn [x] (+ x \"a\"))")
            .unwrap_err()
            .source,
        None
    );
    assert_eq!(free_symbols(&dialect, "(fn [x]").unwrap_err().source, None);
}

#[cfg(feature = "include")]
#[test]
fn given_deep_include_chain_when_declare_with_runs_on_256k_stack_then_it_succeeds_and_detects_cycles(
) {
    use crate::syntax::SourceLimits;
    use crate::value_drop_tests::on_small_stack;

    let depth: usize = 2_000;
    let ok_dialect = Dialect::new()
        .with_source_limits(SourceLimits {
            max_bytes: usize::MAX,
            ..SourceLimits::default()
        })
        .with_loader(move |name| {
            let idx: usize = name
                .strip_prefix('f')
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("unknown {name}"))?;
            if idx + 1 < depth {
                Ok(format!("(include \"f{}\")", idx + 1))
            } else {
                Ok("(deftype Answer int)".to_string())
            }
        });

    let res = on_small_stack(move || {
        let f = crate::declare_with(
            &ok_dialect,
            "entry",
            "(include \"f0\")\n(fn ^Answer [^Answer x] (+ x 1))",
        )
        .expect("deep include chain should succeed");
        f.call(&[Value::Int(41)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .expect("call succeeds")
    });
    assert_eq!(res, Value::Int(42));

    let cyc_dialect = Dialect::new()
        .with_source_limits(SourceLimits {
            max_bytes: usize::MAX,
            ..SourceLimits::default()
        })
        .with_loader(move |name| {
            let idx: usize = name
                .strip_prefix('f')
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("unknown {name}"))?;
            if idx + 1 < depth {
                Ok(format!("(include \"f{}\")", idx + 1))
            } else {
                Ok("(include \"f0\")".to_string())
            }
        });

    let err = on_small_stack(move || {
        crate::declare_with(&cyc_dialect, "entry", "(include \"f0\")\n(fn [x] x)").unwrap_err()
    });
    assert!(err.message.contains("cycle"), "{}", err.message);
    assert_eq!(err.source.as_deref(), Some("f1999"));
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn given_deep_include_chain_when_declare_module_runs_on_256k_stack_then_it_succeeds_and_detects_cycles(
) {
    use crate::syntax::SourceLimits;
    use crate::value_drop_tests::on_small_stack;

    let depth: usize = 2_000;
    let ok_dialect = Dialect::new()
        .with_source_limits(SourceLimits {
            max_bytes: usize::MAX,
            ..SourceLimits::default()
        })
        .with_loader(move |name| {
            let idx: usize = name
                .strip_prefix('m')
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("unknown {name}"))?;
            if idx + 1 < depth {
                Ok(format!("(include \"m{}\")", idx + 1))
            } else {
                Ok("(def leaf (fn [^int x] (+ x 1)))".to_string())
            }
        });

    let res = on_small_stack(move || {
        let m = declare_module(
            &ok_dialect,
            "app",
            "(include \"m0\")\n(def main (fn ^int [^int x] (leaf x)))",
        )
        .expect("deep module include chain should succeed");
        m.get("main")
            .unwrap()
            .call(&[Value::Int(41)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .expect("call succeeds")
    });
    assert_eq!(res, Value::Int(42));

    let cyc_dialect = Dialect::new()
        .with_source_limits(SourceLimits {
            max_bytes: usize::MAX,
            ..SourceLimits::default()
        })
        .with_loader(move |name| {
            let idx: usize = name
                .strip_prefix('m')
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("unknown {name}"))?;
            if idx + 1 < depth {
                Ok(format!("(include \"m{}\")", idx + 1))
            } else {
                Ok("(include \"m0\")".to_string())
            }
        });

    let err = on_small_stack(move || {
        declare_module(
            &cyc_dialect,
            "app",
            "(include \"m0\")\n(def main (fn [x] x))",
        )
        .unwrap_err()
    });
    assert!(err.message.contains("cycle"), "{}", err.message);
    assert_eq!(err.source.as_deref(), Some("m1999"));
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn given_deep_include_chain_when_declare_with_helpers_runs_on_256k_stack_then_it_succeeds() {
    use crate::syntax::SourceLimits;
    use crate::value_drop_tests::on_small_stack;

    let depth: usize = 2_000;
    let dialect = Dialect::new()
        .with_source_limits(SourceLimits {
            max_bytes: usize::MAX,
            ..SourceLimits::default()
        })
        .with_loader(move |name| {
            let idx: usize = name
                .strip_prefix('h')
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("unknown {name}"))?;
            if idx + 1 < depth {
                Ok(format!("(include \"h{}\")", idx + 1))
            } else {
                Ok("(def leaf (fn [^int x] (+ x 1)))".to_string())
            }
        });

    let res = on_small_stack(move || {
        let f = crate::declare_with_helpers(
            &dialect,
            "main",
            "(include \"h0\")\n(fn ^int [^int x] (leaf x))",
            std::iter::empty(),
        )
        .expect("deep helper include chain should succeed");
        f.call(&[Value::Int(41)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .expect("call succeeds")
    });
    assert_eq!(res, Value::Int(42));
}

#[cfg(feature = "modules")]
#[test]
fn given_resolver_options_when_constructed_and_configured_then_defaults_and_builders_match() {
    use crate::{ResolverOptions, DEFAULT_MAX_SOURCE_BYTES};

    let defaults = ResolverOptions::default();
    assert_eq!(defaults, ResolverOptions::new());
    assert!(defaults.allow_cycles());
    assert_eq!(defaults.max_total_bytes(), 16 * DEFAULT_MAX_SOURCE_BYTES);
    assert_eq!(defaults.max_helpers(), 256);

    let custom = ResolverOptions::new()
        .with_allow_cycles(false)
        .with_max_total_bytes(4096)
        .with_max_helpers(12);
    assert!(!custom.allow_cycles());
    assert_eq!(custom.max_total_bytes(), 4096);
    assert_eq!(custom.max_helpers(), 12);
}

#[cfg(feature = "modules")]
#[test]
fn given_multi_hop_catalog_when_declare_with_resolver_runs_then_it_resolves_on_demand_and_reports_deps(
) {
    use crate::{declare_with_resolver, Limits, ResolverOptions, Value, DEFAULT_FUEL};
    use std::collections::BTreeMap;

    let catalog: BTreeMap<&str, &str> = BTreeMap::from([
        ("step_b", "(fn [x] (step_c (+ x 1)))"),
        ("step_c", "(fn [x] (* x 2))"),
        ("unused", "(fn [x] (+ x \"never_parsed\"))"),
    ]);
    let mut queries: Vec<String> = Vec::new();
    let resolved = declare_with_resolver(
        &Dialect::new(),
        &ResolverOptions::default(),
        "step_a",
        "(fn ^int [^int n] (step_b n))",
        |sym| {
            queries.push(sym.to_string());
            Ok(catalog.get(sym).map(|s| (*s).to_string()))
        },
    )
    .expect("multi-hop chain should resolve");

    assert_eq!(resolved.compiled.name(), "step_a");
    assert_eq!(resolved.compiled.signature().to_string(), "(int) -> int");
    assert_eq!(resolved.direct_deps, vec!["step_b".to_string()]);
    assert_eq!(
        resolved.transitive_deps,
        vec!["step_b".to_string(), "step_c".to_string()]
    );
    assert_eq!(queries, vec!["step_b".to_string(), "step_c".to_string()]);

    let out = resolved
        .compiled
        .call(&[Value::Int(20)], &Limits::unbounded(DEFAULT_FUEL));
    assert_eq!(out.result.unwrap(), Value::Int(42));
}

#[cfg(feature = "modules")]
#[test]
fn given_diamond_graph_when_declare_with_resolver_runs_then_shared_helper_is_queried_once() {
    use crate::{declare_with_resolver, Limits, ResolverOptions, Value, DEFAULT_FUEL};
    use std::collections::BTreeMap;

    let catalog: BTreeMap<&str, &str> = BTreeMap::from([
        ("left", "(fn [x] (+ (leaf x) 1))"),
        ("right", "(fn [x] (* (leaf x) 2))"),
        ("leaf", "(fn [x] (+ x 3))"),
    ]);
    let mut query_counts: BTreeMap<String, usize> = BTreeMap::new();
    let resolved = declare_with_resolver(
        &Dialect::new(),
        &ResolverOptions::default(),
        "top",
        "(fn ^int [^int n] (+ (right n) (left n)))",
        |sym| {
            *query_counts.entry(sym.to_string()).or_insert(0) += 1;
            Ok(catalog.get(sym).map(|s| (*s).to_string()))
        },
    )
    .expect("diamond graph should resolve");

    assert_eq!(query_counts.get("left"), Some(&1));
    assert_eq!(query_counts.get("right"), Some(&1));
    assert_eq!(query_counts.get("leaf"), Some(&1));
    assert_eq!(
        resolved.direct_deps,
        vec!["left".to_string(), "right".to_string()]
    );
    assert_eq!(
        resolved.transitive_deps,
        vec!["leaf".to_string(), "left".to_string(), "right".to_string()]
    );

    let out = resolved
        .compiled
        .call(&[Value::Int(2)], &Limits::unbounded(DEFAULT_FUEL));
    assert_eq!(out.result.unwrap(), Value::Int(16));
}

#[cfg(feature = "modules")]
#[test]
fn given_self_recursive_target_and_helper_when_declare_with_resolver_runs_then_self_is_never_queried(
) {
    use crate::{declare_with_resolver, Limits, ResolverOptions, Value, DEFAULT_FUEL};

    let mut queries: Vec<String> = Vec::new();
    let resolved = declare_with_resolver(
        &Dialect::new(),
        &ResolverOptions::default(),
        "sum_down",
        "(fn ^int [^int n] (if (<= n 0) 0 (+ (countdown n) (sum_down (- n 1)))))",
        |sym| {
            queries.push(sym.to_string());
            match sym {
                "countdown" => Ok(Some(
                    "(fn [k] (if (<= k 1) 1 (+ 1 (countdown (- k 1)))))".to_string(),
                )),
                _ => Ok(None),
            }
        },
    )
    .expect("self-recursive target and helper should resolve");

    assert_eq!(queries, vec!["countdown".to_string()]);
    assert_eq!(resolved.direct_deps, vec!["countdown".to_string()]);
    assert_eq!(resolved.transitive_deps, vec!["countdown".to_string()]);

    let out = resolved
        .compiled
        .call(&[Value::Int(3)], &Limits::unbounded(DEFAULT_FUEL));
    assert_eq!(out.result.unwrap(), Value::Int(6));
}

#[cfg(feature = "modules")]
#[test]
fn given_missing_symbol_when_declare_with_resolver_runs_then_miss_is_cached_and_unknown_symbol_reported(
) {
    use crate::{declare_with_resolver, ResolverOptions};
    use std::collections::BTreeMap;

    let mut query_counts: BTreeMap<String, usize> = BTreeMap::new();
    let err = declare_with_resolver(
        &Dialect::new(),
        &ResolverOptions::default(),
        "entry",
        "(fn ^int [^int n] (+ (ghost n) (helper n)))",
        |sym| {
            *query_counts.entry(sym.to_string()).or_insert(0) += 1;
            match sym {
                "helper" => Ok(Some("(fn [x] (ghost x))".to_string())),
                _ => Ok(None),
            }
        },
    )
    .unwrap_err();

    assert_eq!(query_counts.get("ghost"), Some(&1));
    assert!(
        err.message.contains("unknown symbol") && err.message.contains("ghost"),
        "unexpected error: {}",
        err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_resolver_error_when_referenced_by_target_or_helper_then_source_attribution_matches() {
    use crate::{declare_with_resolver, ResolverOptions};

    let err_target = declare_with_resolver(
        &Dialect::new(),
        &ResolverOptions::default(),
        "entry",
        "(fn ^int [^int n] (boom n))",
        |sym| {
            if sym == "boom" {
                Err("catalog unavailable".to_string())
            } else {
                Ok(None)
            }
        },
    )
    .unwrap_err();
    assert_eq!(err_target.source, None);
    assert!(
        err_target.message.contains("catalog unavailable"),
        "{}",
        err_target.message
    );

    let err_helper = declare_with_resolver(
        &Dialect::new(),
        &ResolverOptions::default(),
        "entry",
        "(fn ^int [^int n] (mid n))",
        |sym| match sym {
            "mid" => Ok(Some("(fn [x] (boom x))".to_string())),
            "boom" => Err("io timeout".to_string()),
            _ => Ok(None),
        },
    )
    .unwrap_err();
    assert_eq!(err_helper.source.as_deref(), Some("mid"));
    assert!(
        err_helper.message.contains("io timeout"),
        "{}",
        err_helper.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_per_source_and_closure_limits_when_declare_with_resolver_runs_then_each_limit_is_enforced()
{
    use crate::{
        declare_with_resolver, Limits, ResolverOptions, SourceLimits, Value, DEFAULT_FUEL,
    };

    let dialect = Dialect::new().with_source_limits(SourceLimits {
        max_bytes: 40,
        ..SourceLimits::default()
    });

    let err_oversized = declare_with_resolver(
        &dialect,
        &ResolverOptions::new().with_max_total_bytes(1024),
        "entry",
        "(fn ^int [^int n] (big n))",
        |sym| match sym {
            "big" => Ok(Some(
                "(fn [x] (+ x 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15))".to_string(),
            )),
            _ => Ok(None),
        },
    )
    .unwrap_err();
    assert_eq!(err_oversized.source.as_deref(), Some("big"));

    let ok_closure = declare_with_resolver(
        &dialect,
        &ResolverOptions::new().with_max_total_bytes(128),
        "entry",
        "(fn ^int [^int n] (h1 n))",
        |sym| match sym {
            "h1" => Ok(Some("(fn [x] (h2 (+ x 1)))".to_string())),
            "h2" => Ok(Some("(fn [x] (* x 2))".to_string())),
            _ => Ok(None),
        },
    )
    .expect("closure exceeding single-source max_bytes should succeed under max_total_bytes");
    assert_eq!(
        ok_closure
            .compiled
            .call(&[Value::Int(10)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .unwrap(),
        Value::Int(22)
    );

    let err_total = declare_with_resolver(
        &dialect,
        &ResolverOptions::new().with_max_total_bytes(45),
        "entry",
        "(fn ^int [^int n] (h1 n))",
        |sym| match sym {
            "h1" => Ok(Some("(fn [x] (h2 (+ x 1)))".to_string())),
            "h2" => Ok(Some("(fn [x] (* x 2))".to_string())),
            _ => Ok(None),
        },
    )
    .unwrap_err();
    assert_eq!(err_total.source.as_deref(), Some("h1"));

    let err_helpers = declare_with_resolver(
        &Dialect::new(),
        &ResolverOptions::new().with_max_helpers(1),
        "entry",
        "(fn ^int [^int n] (h1 n))",
        |sym| match sym {
            "h1" => Ok(Some("(fn [x] (h2 (+ x 1)))".to_string())),
            "h2" => Ok(Some("(fn [x] (* x 2))".to_string())),
            _ => Ok(None),
        },
    )
    .unwrap_err();
    assert_eq!(err_helpers.source.as_deref(), Some("h2"));
    assert!(
        err_helpers.message.contains("helper"),
        "{}",
        err_helpers.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_helper_compile_error_when_declare_with_resolver_runs_then_source_and_line_col_are_reported(
) {
    use crate::{declare_with_resolver, Pos, ResolverOptions};

    let err_parse = declare_with_resolver(
        &Dialect::new(),
        &ResolverOptions::default(),
        "entry",
        "(fn ^int [^int n] (bad_parse n))",
        |sym| match sym {
            "bad_parse" => Ok(Some("\n (fn [x]".to_string())),
            _ => Ok(None),
        },
    )
    .unwrap_err();
    assert_eq!(err_parse.source.as_deref(), Some("bad_parse"));
    assert_eq!(err_parse.pos, Some(Pos { line: 2, col: 9 }));

    let err_type = declare_with_resolver(
        &Dialect::new(),
        &ResolverOptions::default(),
        "entry",
        "(fn ^int [^int n] (bad_type n))",
        |sym| match sym {
            "bad_type" => Ok(Some("\n(fn [y]\n  (+ 1 \"bad\"))".to_string())),
            _ => Ok(None),
        },
    )
    .unwrap_err();
    assert_eq!(err_type.source.as_deref(), Some("bad_type"));
    assert_eq!(err_type.pos, Some(Pos { line: 3, col: 8 }));
}

#[cfg(feature = "modules")]
#[test]
fn given_compile_budget_when_declare_with_resolver_runs_then_refuses_small_and_releases_all() {
    use crate::{declare_with_resolver, Budget, BudgetExceeded, ResolverOptions};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct CapBudget {
        limit: usize,
        current: AtomicUsize,
    }
    impl Budget for CapBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            let prev = self.current.fetch_add(bytes, Ordering::Relaxed);
            if prev.saturating_add(bytes) > self.limit {
                self.current.fetch_sub(bytes, Ordering::Relaxed);
                return Err(BudgetExceeded);
            }
            Ok(())
        }
        fn release(&self, bytes: usize) {
            self.current.fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    let tight = Arc::new(CapBudget {
        limit: 64,
        current: AtomicUsize::new(0),
    });
    let dialect = Dialect::new().with_compile_budget(tight.clone());
    let err = declare_with_resolver(
        &dialect,
        &ResolverOptions::default(),
        "entry",
        "(fn ^int [^int n] (h n))",
        |sym| match sym {
            "h" => Ok(Some("(fn [x] (+ x 1))".to_string())),
            _ => Ok(None),
        },
    )
    .expect_err("tiny compile budget must be refused");
    assert!(err.message.contains("budget"), "{}", err.message);
    assert_eq!(tight.current.load(Ordering::Relaxed), 0);
}

#[cfg(feature = "modules")]
#[test]
fn given_mutual_recursion_when_allow_cycles_is_true_then_declare_with_resolver_compiles_and_runs() {
    use crate::{declare_with_resolver, Limits, ResolverOptions, Value, DEFAULT_FUEL};
    use std::collections::BTreeMap;

    let catalog: BTreeMap<&str, &str> = BTreeMap::from([
        ("even", "(fn [n] (if (= n 0) true (odd (- n 1))))"),
        ("odd", "(fn [n] (if (= n 0) false (even (- n 1))))"),
    ]);
    let resolved = declare_with_resolver(
        &Dialect::new(),
        &ResolverOptions::default(),
        "is_even",
        "(fn ^bool [^int n] (even n))",
        |sym| Ok(catalog.get(sym).map(|s| (*s).to_string())),
    )
    .expect("mutual recursion should succeed under default allow_cycles(true)");

    assert_eq!(resolved.direct_deps, vec!["even".to_string()]);
    assert_eq!(
        resolved.transitive_deps,
        vec!["even".to_string(), "odd".to_string()]
    );
    let limits = Limits::unbounded(DEFAULT_FUEL);
    assert_eq!(
        resolved
            .compiled
            .call(&[Value::Int(6)], &limits)
            .result
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        resolved
            .compiled
            .call(&[Value::Int(7)], &limits)
            .result
            .unwrap(),
        Value::Bool(false)
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_cycles_when_allow_cycles_is_false_then_declare_with_resolver_rejects_with_cycle_path() {
    use crate::{declare_with_resolver, ResolverOptions};
    use std::collections::BTreeMap;

    let strict = ResolverOptions::new().with_allow_cycles(false);

    let two_node: BTreeMap<&str, &str> = BTreeMap::from([
        ("a", "(fn [n] (if (<= n 0) 0 (b (- n 1))))"),
        ("b", "(fn [n] (if (<= n 0) 0 (a (- n 1))))"),
    ]);
    let err2 = declare_with_resolver(
        &Dialect::new(),
        &strict,
        "entry",
        "(fn ^int [^int n] (a n))",
        |sym| Ok(two_node.get(sym).map(|s| (*s).to_string())),
    )
    .unwrap_err();
    assert_eq!(err2.message, "cyclic function dependency: a -> b -> a");
    assert_eq!(err2.source.as_deref(), Some("a"));

    let three_node: BTreeMap<&str, &str> = BTreeMap::from([
        ("a", "(fn [n] (if (<= n 0) 0 (b (- n 1))))"),
        ("b", "(fn [n] (if (<= n 0) 0 (c (- n 1))))"),
        ("c", "(fn [n] (if (<= n 0) 0 (a (- n 1))))"),
    ]);
    let err3 = declare_with_resolver(
        &Dialect::new(),
        &strict,
        "entry",
        "(fn ^int [^int n] (a n))",
        |sym| Ok(three_node.get(sym).map(|s| (*s).to_string())),
    )
    .unwrap_err();
    assert_eq!(err3.message, "cyclic function dependency: a -> b -> c -> a");
    assert_eq!(err3.source.as_deref(), Some("a"));

    let target_cycle: BTreeMap<&str, &str> = BTreeMap::from([
        ("a", "(fn [n] (if (<= n 0) 0 (b (- n 1))))"),
        ("b", "(fn [n] (if (<= n 0) 0 (target (- n 1))))"),
    ]);
    let err_target = declare_with_resolver(
        &Dialect::new(),
        &strict,
        "target",
        "(fn ^int [^int n] (if (<= n 0) 0 (a (- n 1))))",
        |sym| Ok(target_cycle.get(sym).map(|s| (*s).to_string())),
    )
    .unwrap_err();
    assert_eq!(
        err_target.message,
        "cyclic function dependency: target -> a -> b -> target"
    );
    assert_eq!(err_target.source, None);
}

#[cfg(feature = "modules")]
#[test]
fn given_self_recursion_and_diamond_dag_when_allow_cycles_is_false_then_declare_with_resolver_succeeds(
) {
    use crate::{declare_with_resolver, Limits, ResolverOptions, Value, DEFAULT_FUEL};
    use std::collections::BTreeMap;

    let strict = ResolverOptions::new().with_allow_cycles(false);
    let limits = Limits::unbounded(DEFAULT_FUEL);

    let self_rec = declare_with_resolver(
        &Dialect::new(),
        &strict,
        "sum_down",
        "(fn ^int [^int n] (if (<= n 0) 0 (+ (countdown n) (sum_down (- n 1)))))",
        |sym| match sym {
            "countdown" => Ok(Some(
                "(fn [k] (if (<= k 1) 1 (+ 1 (countdown (- k 1)))))".to_string(),
            )),
            _ => Ok(None),
        },
    )
    .expect("self-recursion must remain allowed under allow_cycles(false)");
    assert_eq!(
        self_rec
            .compiled
            .call(&[Value::Int(3)], &limits)
            .result
            .unwrap(),
        Value::Int(6)
    );

    let diamond: BTreeMap<&str, &str> = BTreeMap::from([
        ("left", "(fn [x] (+ (leaf x) 1))"),
        ("right", "(fn [x] (* (leaf x) 2))"),
        ("leaf", "(fn [x] (+ x 3))"),
    ]);
    let dag = declare_with_resolver(
        &Dialect::new(),
        &strict,
        "top",
        "(fn ^int [^int n] (+ (left n) (right n)))",
        |sym| Ok(diamond.get(sym).map(|s| (*s).to_string())),
    )
    .expect("diamond DAG must not be flagged as a cycle");
    assert_eq!(
        dag.compiled.call(&[Value::Int(2)], &limits).result.unwrap(),
        Value::Int(16)
    );
}

#[cfg(feature = "modules")]
fn module_export_may_create_lazy(source: &str, export: &str) -> bool {
    let m = declare_module(&Dialect::new(), "lazy_flag", source)
        .unwrap_or_else(|d| panic!("{}", d.render("lazy_flag", source)));
    m.get(export)
        .expect("export is public")
        .program
        .chunks
        .may_create_lazy()
}

#[cfg(feature = "modules")]
#[test]
fn given_module_export_with_lazy_expr_when_built_then_chunks_report_may_create_lazy() {
    let source = "(def lazy_inc (fn [x] (let [t '(+ x 1)] (+ t 0))))";
    assert!(module_export_may_create_lazy(source, "lazy_inc"));
}

#[cfg(feature = "modules")]
#[test]
fn given_module_without_lazy_expr_when_built_then_export_chunks_report_no_lazy() {
    let source = "(def inc (fn [x] (+ x 1)))";
    assert!(!module_export_may_create_lazy(source, "inc"));
}

#[cfg(feature = "modules")]
#[test]
fn given_module_where_one_export_has_lazy_expr_when_built_then_every_export_reports_may_create_lazy(
) {
    let source = r#"
(def lazy_inc (fn [x] (let [t '(+ x 1)] (+ t 0))))
(def inc (fn [x] (+ x 1)))
"#;
    assert!(module_export_may_create_lazy(source, "lazy_inc"));
    assert!(module_export_may_create_lazy(source, "inc"));
}
