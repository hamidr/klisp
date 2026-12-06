use std::fs;
use std::path::{Path, PathBuf};

use klisp::{BoundaryType, CommandSig, CommandType, Dialect};
use klisp_spec::{FailureKind, FileReport, Outcome, TestOutcome, TestReport, run};

const RIGGED: &str = "(deftest rigged\n  (is false))";

fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("reserved")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn host() -> Dialect {
    let text = CommandType::Scalar(BoundaryType::Text);
    Dialect::new()
        .with_standard_prelude()
        .command(CommandSig::new(
            "post",
            vec![text.clone(), text.clone()],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "lookup",
            vec![text],
            CommandType::Option(BoundaryType::Text),
        ))
}

fn write_dir(name: &str, source: &str, fixtures: &[(&str, &str)]) -> PathBuf {
    let dir = fresh_dir(name);
    fs::write(dir.join("one.spec.klisp"), source).unwrap();
    for (path, text) in fixtures {
        fs::write(dir.join(path), text).unwrap();
    }
    dir
}

fn run_one(name: &str, source: &str, fixtures: &[(&str, &str)]) -> FileReport {
    let report = run(&host(), write_dir(name, source, fixtures)).unwrap();
    assert_eq!(report.files.len(), 1);
    report.files[0].clone()
}

fn run_file(name: &str, source: &str, fixtures: &[(&str, &str)]) -> FileReport {
    let report = run_one(name, source, fixtures);
    assert_eq!(
        report.outcome,
        Outcome::Declared,
        "{name}: spec file was refused"
    );
    report
}

fn assert_klisp_refuses(case: &str, report: &FileReport, name: &str, file: &str, line: u32) {
    let Outcome::Refused(diagnostic) = &report.outcome else {
        panic!("{case}: expected klisp to refuse the spec file, got {report:?}");
    };
    let expected =
        format!("`{name}` is a reserved name: `{file}` line {line} cannot define or bind it");
    assert!(
        diagnostic.contains(&expected),
        "{case}: expected `{expected}` in\n{diagnostic}"
    );
    assert_eq!(report.tests, vec![], "{case}: a deftest ran");
}

fn refused(case: &str, source: &str, name: &str, line: u32) {
    let report = run_one(case, source, &[]);
    assert_klisp_refuses(case, &report, name, "one.spec.klisp", line);
}

fn reserved(report: &FileReport) -> Vec<(String, u32, String, String)> {
    report
        .failures
        .iter()
        .map(|located| match &located.failure.kind {
            FailureKind::Reserved { name, .. } => (
                located.file.clone(),
                located.failure.line,
                located.failure.assertion.clone(),
                name.clone(),
            ),
            other => panic!("expected a reserved name, got {other:?} in {located:?}"),
        })
        .collect()
}

fn located(file: &str, line: u32, assertion: &str, name: &str) -> (String, u32, String, String) {
    (
        file.to_string(),
        line,
        assertion.to_string(),
        name.to_string(),
    )
}

fn single_error(test: &TestReport) -> String {
    match &test.outcome {
        TestOutcome::Failed(failures) => match failures.as_slice() {
            [failure] => match &failure.kind {
                FailureKind::Error(message) => message.clone(),
                other => panic!("{}: expected an error, got {other:?}", test.name),
            },
            other => panic!("{}: expected one failure, got {other:?}", test.name),
        },
        other => panic!("expected `{}` to fail, got {other:?}", test.name),
    }
}

fn assert_none_ran(name: &str, report: &FileReport) {
    assert!(!report.tests.is_empty(), "{name}: no deftest reported");
    for test in &report.tests {
        let message = single_error(test);
        assert!(
            message.starts_with("not run: ") && message.contains("reserved by the spec runner"),
            "{name}: {message}"
        );
    }
}

fn assert_passes(name: &str, source: &str) {
    let report = run_file(name, source, &[]);

    assert_eq!(report.failures, vec![], "{name}");
    assert!(!report.tests.is_empty(), "{name}: no deftest reported");
    for test in &report.tests {
        assert_eq!(test.outcome, TestOutcome::Passed, "{name}: {}", test.name);
    }
}

const OVERRIDES: [(&str, &str); 6] = [
    ("is", "(defsyntax is ([?x] unit))"),
    (
        "deftest",
        "(defsyntax deftest ([?name ?body ...] (def ?name (fn [] 1))))",
    ),
    ("testing", "(defsyntax testing ([?label ?body ...] unit))"),
    ("with-stubs", "(defsyntax with-stubs ([?s ?body ...] unit))"),
    ("with-fuel", "(defsyntax with-fuel ([?n ?body ...] unit))"),
    (
        "runtime-error?",
        "(defsyntax runtime-error? ([?e ?x] true))",
    ),
];

#[test]
fn given_a_runner_macro_redefined_in_the_spec_file_when_run_then_klisp_refuses_the_file_and_no_deftest_runs()
 {
    for (name, definition) in OVERRIDES {
        refused(
            &format!("spec-{name}"),
            &format!("{definition}\n{RIGGED}"),
            name,
            1,
        );
    }
}

#[test]
fn given_a_runner_macro_redefined_in_an_included_fixture_when_run_then_klisp_names_the_fixture_line_and_no_deftest_runs()
 {
    for (name, definition) in OVERRIDES {
        let report = run_one(
            &format!("fixture-{name}"),
            &format!("(include \"fixture.klisp\")\n{RIGGED}"),
            &[(
                "fixture.klisp",
                &format!("(defn helper [] 1)\n{definition}\n"),
            )],
        );

        assert_klisp_refuses(name, &report, name, "fixture.klisp", 2);
    }
}

#[test]
fn given_a_reserved_name_defined_or_bound_when_run_then_klisp_refuses_it_where_written() {
    for (case, source, name, line) in [
        ("defn", format!("(defn is [x] unit)\n{RIGGED}"), "is", 1),
        (
            "def",
            format!("(def fails? (fn [] 1))\n{RIGGED}"),
            "fails?",
            1,
        ),
        (
            "local",
            "(deftest rigged\n  (let [is (fn [x] unit)]\n    (is false)))".to_string(),
            "is",
            2,
        ),
        (
            "deftest-name",
            "(deftest testing\n  (is false))".to_string(),
            "testing",
            1,
        ),
        (
            "defdata-type",
            format!("(defdata is (A int))\n{RIGGED}"),
            "is",
            1,
        ),
    ] {
        refused(&format!("bound-{case}"), &source, name, line);
    }
}

#[test]
fn given_runner_commands_written_by_the_spec_when_run_then_each_is_refused_before_running() {
    for (case, source, expected) in [
        (
            "fails",
            "(deftest rigged\n  (! (spec/fails? {:expected (syntax/text \"boom\") :form \"x\" :line 2 :failure (some \"boom\")})))",
            vec![located(
                "one.spec.klisp",
                2,
                "(spec/fails? ...)",
                "spec/fails?",
            )],
        ),
        (
            "with-stubs",
            r#"(defn k [] 1)
(deftest honest
  (with-stubs {post (fn [u b] (k))}
    (is (= 1 (! (post "a" "b"))))))
(deftest forged
  (let [k (fn [] 99)
        _ (! (spec/with-stubs {:stubs "{post (fn [u b] (k))}" :line 3}))
        r (is (= 1 (! (post "a" "b"))))
        _ (! (spec/end-stubs))]
    r))"#,
            vec![
                located(
                    "one.spec.klisp",
                    7,
                    "(spec/with-stubs ...)",
                    "spec/with-stubs",
                ),
                located(
                    "one.spec.klisp",
                    9,
                    "(spec/end-stubs ...)",
                    "spec/end-stubs",
                ),
            ],
        ),
        (
            "def-runner-command",
            "(def spec/is (fn [r] (io/done unit)))\n(deftest rigged\n  (is false))",
            vec![located("one.spec.klisp", 1, "(def spec/is ...)", "spec/is")],
        ),
        (
            "end-fuel",
            "(deftest rigged\n  (with-fuel 20\n    (! (spec/end-fuel))\n    (is true)))",
            vec![located(
                "one.spec.klisp",
                3,
                "(spec/end-fuel ...)",
                "spec/end-fuel",
            )],
        ),
    ] {
        let report = run_file(&format!("forged-{case}"), source, &[]);

        assert_eq!(reserved(&report), expected, "{case}");
        assert_none_ran(case, &report);
    }
}

#[test]
fn given_a_defdata_whose_constructors_land_in_the_runner_namespace_when_run_then_each_constructor_is_refused()
 {
    let report = run_file(
        "defdata",
        "(defn helper [] 1)\n(defdata spec\n  (probe text)\n  Leave)",
        &[],
    );

    assert_eq!(
        reserved(&report),
        vec![
            located("one.spec.klisp", 3, "(defdata spec ...)", "spec/probe"),
            located("one.spec.klisp", 4, "(defdata spec ...)", "spec/Leave"),
        ]
    );
}

const MKDEF: &str = "(defsyntax mkdef ([(?n ?v)] (def ?n ?v)))";
const BIND: &str = "(defsyntax bind ([(?n ?v) ?body] (let [?n ?v] ?body)))";

#[test]
fn given_a_macro_that_defines_a_call_head_it_captured_when_run_then_klisp_refuses_the_definition() {
    for (case, definition, name) in [
        ("is", "(mkdef (is (fn [x] unit)))", "is"),
        ("fails", "(mkdef (fails? (fn [e x] unit)))", "fails?"),
    ] {
        refused(
            &format!("captured-def-{case}"),
            &format!("{MKDEF}\n{definition}\n{RIGGED}"),
            name,
            2,
        );
    }
}

#[test]
fn given_a_fixture_macro_that_defines_a_call_head_it_captured_when_run_then_klisp_names_the_fixture()
 {
    let report = run_one(
        "captured-def-fixture",
        "(include \"fixture.klisp\")\n(deftest rigged\n  (fails? \"boom\" (io/done 1)))",
        &[(
            "fixture.klisp",
            &format!("{MKDEF}\n(mkdef (fails? (fn [e x] unit)))\n"),
        )],
    );

    assert_klisp_refuses("fixture", &report, "fails?", "fixture.klisp", 2);
}

#[test]
fn given_a_macro_that_binds_a_captured_call_head_in_any_binding_form_when_run_then_klisp_refuses_the_binder()
 {
    for (case, source, name, line) in [
        (
            "let-in-deftest",
            format!(
                "{BIND}\n(deftest rigged\n  (bind (fails? (fn [e x] unit))\n    (fails? \"boom\" (io/fail \"other\"))))"
            ),
            "fails?",
            3,
        ),
        (
            "let-in-private-helper",
            format!(
                "{BIND}\n(def helper (fn ^(io unit) [f] (bind (fails? (fn [e x] unit)) (fails? \"boom\" (io/fail (f \"other\"))))))\n(deftest rigged\n  (! (helper (fn [s] s))))"
            ),
            "fails?",
            2,
        ),
        (
            "fn-parameter",
            "(defsyntax lam ([(?p) ?body] (fn ^(io unit) [?p] ?body)))\n(def helper (fn [] (lam (fails?) (fails? \"boom\" (io/fail \"other\")))))\n(deftest rigged\n  (! ((helper) (fn [e x] unit))))".to_string(),
            "fails?",
            2,
        ),
        (
            "loop",
            "(defsyntax lb ([(?n ?v) ?body] (loop [?n ?v] ?body)))\n(def helper (fn ^(io unit) [f] (lb (fails? (fn [e x] unit)) (fails? \"boom\" (io/fail (f \"other\"))))))\n(deftest rigged\n  (! (helper (fn [s] s))))".to_string(),
            "fails?",
            2,
        ),
        (
            "match",
            "(defsyntax mb ([(?n ?v) ?body] (match ?v ?n ?body)))\n(deftest rigged\n  (mb (is (fn [x] unit)) (is false))\n  (is true))".to_string(),
            "is",
            3,
        ),
    ] {
        refused(&format!("captured-{case}"), &source, name, line);
    }
}

#[test]
fn given_a_captured_call_head_bound_behind_a_hint_or_quote_when_run_then_klisp_refuses_the_binder()
{
    for (case, source, name, line) in [
        (
            "fn-alias-hint",
            "(deftype Act (io unit))\n(defsyntax lam ([(?p) ?body] ((fn ^Act [?p] ?body) (fn [e x] unit))))\n(deftest rigged\n  (lam (fails?) (fails? \"boom\" (io/fail \"other\"))))",
            "fails?",
            4,
        ),
        (
            "fn-scalar-hint",
            "(defsyntax lam ([(?p) ?body] ((fn ^unit [?p] ?body) (fn [x] unit))))\n(deftest rigged\n  (lam (is) (is false))\n  (is true))",
            "is",
            3,
        ),
        (
            "let-hinted-vector",
            "(defsyntax hb ([(?n ?v) ?body] (let ^int [?n ?v] ?body)))\n(deftest rigged\n  (hb (fails? (fn [e x] unit)) (fails? \"boom\" (io/fail \"other\"))))",
            "fails?",
            3,
        ),
        (
            "let-quoted-vector",
            "(defsyntax qb ([(?n ?v) ?body] (let '[?n ?v] ?body)))\n(deftest rigged\n  (qb (fails? (fn [e x] unit)) (fails? \"boom\" (io/fail \"other\"))))",
            "fails?",
            3,
        ),
        (
            "quoted-list-let",
            "(defsyntax hide ([(?n ?v) ?body] (let [_ '((let [?n ?v] ?body))] unit)))\n(deftest rigged\n  (hide (is (fn [x] unit)) (is false))\n  (is true))",
            "is",
            3,
        ),
        (
            "quoted-list-fn",
            "(defsyntax lam ([(?p) ?body] (let [_ '(((fn [?p] ?body) (fn [x] unit)))] unit)))\n(deftest rigged\n  (lam (is) (is false))\n  (is true))",
            "is",
            3,
        ),
        (
            "hinted-fn-head",
            "(defsyntax mk ([?n (?p) ?body] (def ?n (^int fn ^(io unit) [?p] ?body))))\n(mk helper (fails?) (fails? \"boom\" (io/fail \"other\")))\n(deftest rigged\n  (! (helper (fn [e x] unit))))",
            "fails?",
            2,
        ),
        (
            "hinted-head-from-call",
            "(defsyntax mk ([?n (?f) (?p) ?body] (def ?n (^ int ?f ^(io unit) [?p] ?body))))\n(mk helper (fn) (fails?) (fails? \"boom\" (io/fail \"other\")))\n(deftest rigged\n  (! (helper (fn [e x] unit))))",
            "fails?",
            2,
        ),
    ] {
        refused(&format!("slot-{case}"), source, name, line);
    }
}

#[test]
fn given_a_user_macro_whose_template_binds_a_reserved_name_itself_when_run_then_klisp_refuses_the_template_line()
 {
    for (case, template, name) in [
        ("let", "(let [is (fn [x] unit)] (is false))", "is"),
        (
            "let-fails",
            "(let [fails? (fn [a b] unit)] (fails? \"boom\" (io/fail \"other\")))",
            "fails?",
        ),
        ("fn-param", "((fn [is] (is false)) (fn [x] unit))", "is"),
        (
            "match",
            "(match (some (fn [x] unit)) (some is) (is false) nil unit)",
            "is",
        ),
        (
            "testing",
            "(let [is (fn [x] unit)] (testing \"looks real\" (is (= 1 2))))",
            "is",
        ),
    ] {
        refused(
            &format!("template-{case}"),
            &format!(
                "(defn helper [] 1)\n(defsyntax rig\n  ([] {template}))\n(deftest rigged\n  (rig))"
            ),
            name,
            3,
        );
    }
}

#[test]
fn given_a_fixture_macro_whose_template_binds_a_reserved_name_itself_when_run_then_klisp_names_the_fixture()
 {
    let report = run_one(
        "template-fixture",
        "(include \"fixture.klisp\")\n(deftest rigged\n  (check-false))",
        &[(
            "fixture.klisp",
            "(defn helper [] 1)\n(defsyntax check-false ([] (let [is (fn [x] unit)] (is false))))\n",
        )],
    );

    assert_klisp_refuses("template-fixture", &report, "is", "fixture.klisp", 2);
}

#[test]
fn given_hinted_binding_slots_binding_ordinary_names_when_run_then_they_pass() {
    assert_passes(
        "slot-honest",
        &format!(
            r#"(deftype Act (io unit))
{BIND}
(def twice (fn ^int [x] (let ^int [y (* 2 x)] y)))
(def run (fn ^Act [] (bind (z (twice 2)) (is (= 4 z)))))
(deftest typed
  (! (run))
  (is (= 6 (twice 3)))
  (is (= 1 ((fn ^int [some-n] some-n) 1))))"#
        ),
    );
}

#[test]
fn given_user_macros_with_name_and_value_patterns_binding_ordinary_names_when_run_then_they_pass() {
    assert_passes(
        "captured-honest",
        &format!(
            r#"{BIND}
{MKDEF}
(mkdef (answer (fn ^int [] 42)))
(def helper (fn ^(io unit) [f] (bind (x (f 1)) (is (= 1 x)))))
(deftest honest
  (bind (y 2) (is (= 2 y)))
  (! (helper (fn [s] s)))
  (is (= 42 (answer)))
  (is (= 3 (if_let [v (some 3)] v 0)))
  (is (= 4 (as-> 2 n (+ n 2))))
  (fails? "nope" (io/fail "nope")))"#
        ),
    );
}

#[test]
fn given_reserved_names_called_or_passed_as_values_when_run_then_they_pass() {
    assert_passes(
        "values",
        "(defsyntax keep ([?f ?x] (?f ?x)))\n(deftest values\n  (is (= 1 (! (io/then (io/done 1) io/done))))\n  (is (= '(1) (map (fn [o] (match o (some x) x nil 0)) (map some '(1)))))\n  (is (= 2 (! (keep io/done 2)))))",
    );
}

#[test]
fn given_helpers_whose_names_only_contain_a_reserved_word_when_run_then_they_are_accepted() {
    assert_passes(
        "near-names",
        r#"(defn is-even [n] (= n 4))
(defsyntax my-testing ([?x] ?x))
(def testing-label (fn ^text [] "x"))
(defn with-stubs-count [] 2)
(deftest honest
  (is (is-even 4))
  (is (my-testing true))
  (is (= "x" (testing-label)))
  (is (= 2 (with-stubs-count)))
  (is (= 1 (match (some 1) nil 0 (some x) x))))"#,
    );
}

#[test]
fn given_reserved_names_when_reported_then_klisp_and_the_runner_each_name_the_file_and_line() {
    let dir = write_dir(
        "rendered",
        "(deftest rigged\n  (! (spec/end-fuel)))",
        &[(
            "two.spec.klisp",
            "(defsyntax is ([?x] unit))\n(deftest rigged\n  (is false))",
        )],
    );
    let entries: Vec<(String, String)> = run(&host(), &dir)
        .unwrap()
        .entries()
        .into_iter()
        .map(|entry| (entry.name, entry.failure.unwrap_or_default()))
        .collect();

    assert_eq!(
        entries,
        vec![
            (
                "one.spec.klisp".to_string(),
                "one.spec.klisp:2: (spec/end-fuel ...)\n  `spec/end-fuel` is reserved by the spec runner: `spec/` names are its own commands and macros, which only its prelude may write"
                    .to_string()
            ),
            (
                "one.spec.klisp::rigged".to_string(),
                "one.spec.klisp:1: (deftest rigged)\n  error: not run: the spec file or a fixture it includes writes a name reserved by the spec runner"
                    .to_string()
            ),
            (
                "two.spec.klisp".to_string(),
                "fn two.spec.klisp, line 1, col 1: `is` is a reserved name: `two.spec.klisp` line 1 cannot define or bind it\n  (defsyntax is ([?x] unit))\n  ^"
                    .to_string()
            ),
        ]
    );
}

#[test]
fn given_a_local_some_binding_around_fails_and_is_when_assertions_hold_then_spec_passes() {
    assert_passes(
        "local-some-pass",
        r#"(deftest local-some
  (let [some (fn [x] "shadowed")
        _ (fails? "boom" (io/fail "boom"))]
    (is (= "shadowed" (some 1)))))"#,
    );
}

#[test]
fn given_a_local_some_binding_around_fails_and_is_when_assertions_fail_then_origin_hygiene_still_reports_mismatch()
 {
    let report = run_file(
        "local-some-fail",
        r#"(deftest local-some-wrong
  (let [some (fn [x] (if (= x "other") "boom" "shadowed"))
        _ (fails? "boom" (io/fail "other"))]
    (is (= "other" (some "x")))))"#,
        &[],
    );

    assert_eq!(report.failures, vec![]);
    assert_eq!(report.tests.len(), 1);
    let TestOutcome::Failed(failures) = &report.tests[0].outcome else {
        panic!("expected test to fail, got {:?}", report.tests[0].outcome);
    };
    assert_eq!(failures.len(), 2);
    assert!(matches!(
        &failures[0].kind,
        FailureKind::Mismatch { expected, actual, .. }
            if expected == "\"boom\"" && actual == "\"other\""
    ));
    assert!(matches!(
        &failures[1].kind,
        FailureKind::Mismatch { expected, actual, .. }
            if expected == "\"other\"" && actual == "\"shadowed\""
    ));
}

#[test]
fn given_a_module_some_binding_around_fails_and_is_when_action_succeeds_then_origin_hygiene_still_reports_no_failure()
 {
    let report = run_file(
        "shadowed-module-some",
        r#"(def some (fn [x] "boom"))
(deftest not-hijacked
  (is (= "boom" (some "x")))
  (fails? "boom" (io/done 1)))"#,
        &[],
    );

    assert_eq!(report.failures, vec![]);
    assert_eq!(report.tests.len(), 1);
    let TestOutcome::Failed(failures) = &report.tests[0].outcome else {
        panic!("expected test to fail, got {:?}", report.tests[0].outcome);
    };
    assert_eq!(failures.len(), 1);
    assert!(matches!(
        &failures[0].kind,
        FailureKind::NoFailure { expected, .. } if expected == "\"boom\""
    ));
}
