use std::fs;
use std::path::{Path, PathBuf};

use klisp::{BoundaryType, CommandSig, CommandType, Dialect};
use klisp_spec::{Failure, FailureKind, Outcome, TestOutcome, TestReport, run};

fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("deftest")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_one(name: &str, dialect: &Dialect, source: &str) -> Vec<TestReport> {
    let dir = fresh_dir(name);
    fs::write(dir.join("one.spec.klisp"), source).unwrap();
    let report = run(dialect, &dir).unwrap();
    assert_eq!(report.files.len(), 1);
    assert_eq!(
        report.files[0].outcome,
        Outcome::Declared,
        "spec file was refused"
    );
    report.files[0].tests.clone()
}

fn failures(test: &TestReport) -> &[Failure] {
    match &test.outcome {
        TestOutcome::Failed(failures) => failures,
        other => panic!("expected `{}` to fail, got {other:?}", test.name),
    }
}

#[test]
fn given_a_deftest_whose_assertions_hold_when_run_then_it_is_reported_passed() {
    let tests = run_one(
        "passing",
        &Dialect::new(),
        r#"(def nothing (fn ^(option int) [] nil))
(deftest adds
  (is (= 3 (+ 1 2)))
  (let [x (+ 2 2)]
    (is (= 4 x)))
  (is (> 5 1))
  (is (= [1 "a"] [1 "a"]))
  (is (= {:a 1 :b "x"} {:a 1 :b "x"}))
  (is (= '(1 2 3) '(1 2 3)))
  (is (= #{1 2} #{2 1}))
  (is (= nil (nothing))))"#,
    );

    assert_eq!(
        tests,
        vec![TestReport {
            name: "adds".to_string(),
            line: 2,
            outcome: TestOutcome::Passed,
        }]
    );
}

#[test]
fn given_a_failing_equality_when_run_then_expected_actual_and_line_are_reported() {
    let tests = run_one(
        "failing-equality",
        &Dialect::new(),
        "(deftest sums\n  (is (= 3 (+ 1 2)))\n  (is (= 5\n         (+ 2 2))))",
    );

    assert_eq!(
        failures(&tests[0]),
        &[Failure {
            assertion: "(is (= 5 (+ 2 2)))".to_string(),
            path: vec![],
            line: 3,
            kind: FailureKind::Mismatch {
                expected: "5".to_string(),
                actual: "4".to_string(),
            },
        }]
    );
}

#[test]
fn given_a_non_literal_expected_side_when_run_then_the_assertion_is_rejected() {
    let tests = run_one(
        "non-literal",
        &Dialect::new(),
        "(deftest uses-symbol\n  (let [y 3]\n    (is (= y 3))))\n(deftest uses-call\n  (is (= (+ 1 2) 3)))",
    );

    let symbol = failures(&tests[0]);
    assert_eq!(symbol.len(), 1);
    assert_eq!(symbol[0].line, 3);
    assert!(
        matches!(&symbol[0].kind, FailureKind::NotLiteral(reason) if reason.contains('y')),
        "{:?}",
        symbol[0].kind
    );
    let call = failures(&tests[1]);
    assert_eq!(call.len(), 1);
    assert!(
        matches!(&call[0].kind, FailureKind::NotLiteral(_)),
        "{:?}",
        call[0].kind
    );
}

#[test]
fn given_a_false_predicate_when_run_then_the_assertion_fails() {
    let tests = run_one(
        "false-predicate",
        &Dialect::new(),
        "(deftest compares\n  (is (< 5 1)))",
    );

    assert_eq!(
        failures(&tests[0]),
        &[Failure {
            assertion: "(is (< 5 1))".to_string(),
            path: vec![],
            line: 2,
            kind: FailureKind::Mismatch {
                expected: "true".to_string(),
                actual: "false".to_string(),
            },
        }]
    );
}

#[test]
fn given_nested_testing_blocks_when_assertions_fail_then_each_reports_its_path() {
    let tests = run_one(
        "nested-testing",
        &Dialect::new(),
        r#"(deftest nesting
  (testing "outer"
    (is (= 1 2))
    (testing "inner"
      (is (= 3 4)))
    (is (= 5 6)))
  (is (= 7 8)))"#,
    );

    let paths: Vec<Vec<String>> = failures(&tests[0]).iter().map(|f| f.path.clone()).collect();
    assert_eq!(
        paths,
        vec![
            vec!["outer".to_string()],
            vec!["outer".to_string(), "inner".to_string()],
            vec!["outer".to_string()],
            vec![],
        ]
    );
}

#[test]
fn given_equals_rebound_to_always_true_when_is_equals_runs_then_rust_equality_still_fails_it() {
    let tests = run_one(
        "oracle",
        &Dialect::new(),
        "(deftest oracle\n  (let [= (fn [a b] true)]\n    (is (= 1 2))))",
    );

    assert_eq!(
        failures(&tests[0]),
        &[Failure {
            assertion: "(is (= 1 2))".to_string(),
            path: vec![],
            line: 3,
            kind: FailureKind::Mismatch {
                expected: "1".to_string(),
                actual: "2".to_string(),
            },
        }]
    );
}

#[test]
fn given_fixtures_and_deftests_when_run_then_only_deftests_are_reported_in_source_order() {
    let tests = run_one(
        "discovery",
        &Dialect::new(),
        "(def double (fn [x] (* 2 x)))\n\n; a comment\n(deftest second\n  (is (= 4 (double 2))))\n(deftest first\n  (is (= 0 (double 0))))",
    );

    let names: Vec<(&str, u32)> = tests.iter().map(|t| (t.name.as_str(), t.line)).collect();
    assert_eq!(names, vec![("second", 4), ("first", 6)]);
    assert!(tests.iter().all(|t| t.outcome == TestOutcome::Passed));
}

#[test]
fn given_a_deftest_produced_by_a_user_macro_when_run_then_it_is_reported_as_an_error() {
    let tests = run_one(
        "macro-produced",
        &Dialect::new(),
        "(defsyntax check\n  ([?name ?expr] (deftest ?name (is ?expr))))\n(deftest direct\n  (is true))\n(check made (= 1 1))",
    );

    let names: Vec<(&str, u32)> = tests.iter().map(|t| (t.name.as_str(), t.line)).collect();
    assert_eq!(names, vec![("direct", 3), ("made", 5)]);
    assert_eq!(tests[0].outcome, TestOutcome::Passed);
    let failed = failures(&tests[1]);
    assert_eq!(failed.len(), 1);
    assert!(
        matches!(&failed[0].kind, FailureKind::Error(message) if message.contains("macro")),
        "{:?}",
        failed[0].kind
    );
}

#[test]
fn given_a_deftest_form_that_compiles_to_no_deftest_function_when_run_then_it_is_reported_as_an_error()
 {
    let tests = run_one(
        "uncompiled",
        &Dialect::new(),
        "(defsyntax deftest\n  ([?name ?body ...] (def helper (fn [] 1))))\n(deftest shadowed\n  (is true))",
    );

    assert_eq!(tests.len(), 1);
    assert_eq!((tests[0].name.as_str(), tests[0].line), ("shadowed", 3));
    let failed = failures(&tests[0]);
    assert!(
        matches!(&failed[0].kind, FailureKind::Error(message) if message.contains("no deftest function")),
        "{:?}",
        failed[0].kind
    );
}

#[test]
fn given_more_assertions_than_the_default_step_limit_when_run_then_all_are_answered() {
    let body: String = (0..40).map(|i| format!("\n  (is (= {i} {i}))")).collect();
    let tests = run_one(
        "many-steps",
        &Dialect::new(),
        &format!("(deftest many{body})"),
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_host_command_no_runner_answers_when_run_then_the_deftest_fails_naming_it() {
    let dialect = Dialect::new().command(CommandSig::new(
        "post",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let tests = run_one(
        "host-command",
        &dialect,
        "(deftest posts\n  (is (= 200 (! (post \"hi\")))))",
    );

    let failed = failures(&tests[0]);
    assert_eq!(failed.len(), 1);
    assert!(
        matches!(&failed[0].kind, FailureKind::Error(message) if message.contains("`post`")),
        "{:?}",
        failed[0].kind
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_terminal_no_runner_answers_when_run_then_the_deftest_fails_naming_the_pipe() {
    let tests = run_one(
        "pipe-terminal",
        &Dialect::new(),
        "(deftest counts\n  (is (= 3 (! (pipe/count (pipe/from_list '(1 2 3)))))))",
    );

    let failed = failures(&tests[0]);
    assert_eq!(failed.len(), 1);
    assert!(
        matches!(&failed[0].kind, FailureKind::Error(message) if message.contains("no runner answers the pipe")),
        "{:?}",
        failed[0].kind
    );
}

#[test]
fn given_a_runtime_error_inside_testing_when_run_then_the_deftest_fails_at_that_path() {
    let tests = run_one(
        "runtime-error",
        &Dialect::new(),
        "(deftest divides\n  (testing \"by zero\"\n    (is (= 0 (/ 1 0)))))",
    );

    let failed = failures(&tests[0]);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].path, vec!["by zero".to_string()]);
    assert_eq!(failed[0].line, 3);
    assert!(
        matches!(&failed[0].kind, FailureKind::Error(_)),
        "{:?}",
        failed[0].kind
    );
}
