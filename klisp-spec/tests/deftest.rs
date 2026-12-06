use std::fs;
use std::path::{Path, PathBuf};

use klisp::{BoundaryType, CommandSig, CommandType, Dialect};
use klisp_spec::{
    Failure, FailureKind, FileFailure, FileReport, Outcome, TestOutcome, TestReport, run,
};

#[derive(Debug)]
enum Kind {
    Mismatch {
        expected: String,
        actual: String,
    },
    NoRuntimeError {
        expected: String,
        actual: String,
    },
    NoFailure {
        expected: String,
    },
    Declared {
        expected: String,
    },
    ScriptMismatch {
        index: usize,
        expected: Option<String>,
        actual: Option<String>,
        stubbed: bool,
    },
    AnswerType {
        index: usize,
        command: String,
        answer: String,
    },
    Other(FailureKind),
}

impl From<FailureKind> for Kind {
    fn from(kind: FailureKind) -> Self {
        Kind::Other(kind)
    }
}

impl PartialEq<Kind> for FailureKind {
    fn eq(&self, other: &Kind) -> bool {
        match (self, other) {
            (
                FailureKind::Mismatch {
                    expected, actual, ..
                },
                Kind::Mismatch {
                    expected: e,
                    actual: a,
                },
            )
            | (
                FailureKind::NoRuntimeError {
                    expected, actual, ..
                },
                Kind::NoRuntimeError {
                    expected: e,
                    actual: a,
                },
            ) => expected == e && actual == a,
            (FailureKind::NoFailure { expected, .. }, Kind::NoFailure { expected: e })
            | (FailureKind::Declared { expected, .. }, Kind::Declared { expected: e }) => {
                expected == e
            }
            (
                FailureKind::ScriptMismatch {
                    index,
                    expected,
                    actual,
                    stubbed,
                    ..
                },
                Kind::ScriptMismatch {
                    index: i,
                    expected: e,
                    actual: a,
                    stubbed: s,
                },
            ) => index == i && expected == e && actual == a && stubbed == s,
            (
                FailureKind::AnswerType {
                    index,
                    command,
                    answer,
                    ..
                },
                Kind::AnswerType {
                    index: i,
                    command: c,
                    answer: a,
                },
            ) => index == i && command == c && answer == a,
            (kind, Kind::Other(other)) => kind == other,
            _ => false,
        }
    }
}

#[derive(Debug)]
struct Expect {
    assertion: String,
    path: Vec<String>,
    line: u32,
    kind: Kind,
}

impl PartialEq<Expect> for Failure {
    fn eq(&self, other: &Expect) -> bool {
        self.assertion == other.assertion
            && self.path == other.path
            && self.line == other.line
            && self.kind == other.kind
    }
}

fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("deftest")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_one(name: &str, dialect: &Dialect, source: &str) -> Vec<TestReport> {
    run_with_fixtures(name, dialect, source, &[])
}

fn run_with_fixtures(
    name: &str,
    dialect: &Dialect,
    source: &str,
    fixtures: &[(&str, &str)],
) -> Vec<TestReport> {
    run_file(name, dialect, source, fixtures).tests
}

fn run_file(name: &str, dialect: &Dialect, source: &str, fixtures: &[(&str, &str)]) -> FileReport {
    let dir = fresh_dir(name);
    fs::write(dir.join("one.spec.klisp"), source).unwrap();
    for (path, text) in fixtures {
        fs::write(dir.join(path), text).unwrap();
    }
    let report = run(dialect, &dir).unwrap();
    assert_eq!(report.files.len(), 1);
    assert_eq!(
        report.files[0].outcome,
        Outcome::Declared,
        "spec file was refused"
    );
    report.files[0].clone()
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
        &[Expect {
            assertion: "(is (= 5 (+ 2 2)))".to_string(),
            path: vec![],
            line: 3,
            kind: Kind::Mismatch {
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
        &[Expect {
            assertion: "(is (< 5 1))".to_string(),
            path: vec![],
            line: 2,
            kind: Kind::Mismatch {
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
        &[Expect {
            assertion: "(is (= 1 2))".to_string(),
            path: vec![],
            line: 3,
            kind: Kind::Mismatch {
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
fn given_a_pipe_over_pure_sources_when_its_terminal_is_awaited_then_the_runner_runs_it_as_the_pipe_host()
 {
    let tests = run_one(
        "pipe-terminal",
        &Dialect::new(),
        "(deftest counts\n  (is (= 3 (! (pipe/count (pipe/from_list '(1 2 3)))))))",
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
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

const INC: &str = "(def inc (fn [x] (+ x 1)))\n";

#[test]
fn given_the_displayed_signature_when_signature_is_asserted_then_it_passes() {
    let tests = run_one(
        "signature-match",
        &Dialect::new(),
        &format!(
            "{INC}(deftest typed\n  (signature? \"(int) -> int\" inc)\n  (signature? \"  (int) -> int \" inc))"
        ),
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_different_signature_when_signature_is_asserted_then_both_texts_are_reported() {
    let tests = run_one(
        "signature-mismatch",
        &Dialect::new(),
        &format!(
            "{INC}(deftest typed\n  (testing \"inc\"\n    (signature? \"(int) -> text\" inc)))"
        ),
    );

    assert_eq!(
        failures(&tests[0]),
        &[Expect {
            assertion: "(signature? \"(int) -> text\" inc)".to_string(),
            path: vec!["inc".to_string()],
            line: 4,
            kind: Kind::Mismatch {
                expected: "\"(int) -> text\"".to_string(),
                actual: "\"(int) -> int\"".to_string(),
            },
        }]
    );
}

#[test]
fn given_an_unknown_name_when_signature_is_asserted_then_the_failure_names_it() {
    let tests = run_one(
        "signature-unknown",
        &Dialect::new(),
        &format!("{INC}(deftest typed\n  (signature? \"(int) -> int\" missing))"),
    );

    assert_eq!(
        failures(&tests[0]),
        &[Failure {
            assertion: "(signature? \"(int) -> int\" missing)".to_string(),
            path: vec![],
            file: None,
            line: 3,
            kind: FailureKind::UnknownFunction("missing".to_string()),
        }]
    );
}

const TYPE_ERROR: &str = r#""(def bad (fn [] (+ 1 \"a\")))""#;

#[test]
fn given_a_source_with_a_type_error_when_refused_is_asserted_with_part_of_its_message_then_it_passes()
 {
    let tests = run_one(
        "refused-match",
        &Dialect::new(),
        &format!("(deftest refuses\n  (refused? \"found text\" {TYPE_ERROR}))"),
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_source_that_declares_when_refused_is_asserted_then_it_fails_saying_so() {
    let tests = run_one(
        "refused-declares",
        &Dialect::new(),
        "(deftest refuses\n  (refused? \"found text\" \"(def ok (fn [] (+ 1 2)))\"))",
    );

    assert_eq!(
        failures(&tests[0]),
        &[Expect {
            assertion: "(refused? \"found text\" \"(def ok (fn [] (+ 1 2)))\")".to_string(),
            path: vec![],
            line: 2,
            kind: Kind::Declared {
                expected: "found text".to_string(),
            },
        }]
    );
}

#[test]
fn given_a_refusal_with_a_different_message_when_refused_is_asserted_then_both_messages_are_reported()
 {
    let tests = run_one(
        "refused-differs",
        &Dialect::new(),
        &format!("(deftest refuses\n  (refused? \"unbound symbol\" {TYPE_ERROR}))"),
    );

    let failed = failures(&tests[0]);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].line, 2);
    assert!(
        matches!(
            &failed[0].kind,
            FailureKind::Mismatch { expected, actual, .. }
                if expected == "\"unbound symbol\"" && actual.contains("found text")
        ),
        "{:?}",
        failed[0].kind
    );
}

#[test]
fn given_a_refused_source_that_includes_a_fixture_when_refused_is_asserted_then_the_confined_loader_serves_it()
 {
    let tests = run_with_fixtures(
        "refused-include",
        &Dialect::new(),
        r#"(deftest refuses
  (refused? "found text" "(include \"inc.klisp\")\n(def bad (fn [] (inc \"a\")))")
  (refused? "`../outside.klisp` escapes root directory" "(include \"../outside.klisp\")"))"#,
        &[("inc.klisp", INC)],
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_non_literal_text_arguments_when_signature_or_refused_is_asserted_then_they_are_rejected() {
    let tests = run_one(
        "assertion-non-literal",
        &Dialect::new(),
        &format!(
            "{INC}(deftest authoring\n  (let [s \"(int) -> int\"]\n    (testing \"non-literal\"\n      (signature? s inc)\n      (refused? s {TYPE_ERROR})\n      (refused? \"found text\" s)\n      (refused? \"\" {TYPE_ERROR})\n      (signature? \"(int) -> int\" (inc 1)))))"
        ),
    );

    let failed = failures(&tests[0]);
    let lines: Vec<u32> = failed.iter().map(|failure| failure.line).collect();
    assert_eq!(lines, vec![5, 6, 7, 8, 9]);
    assert!(
        failed
            .iter()
            .all(|failure| matches!(failure.kind, FailureKind::NotLiteral(_))),
        "{failed:?}"
    );
}

fn runtime_error_failure(
    assertion: &str,
    path: &[&str],
    line: u32,
    kind: impl Into<Kind>,
) -> Expect {
    Expect {
        assertion: assertion.to_string(),
        path: path.iter().map(|label| label.to_string()).collect(),
        line,
        kind: kind.into(),
    }
}

#[test]
fn given_division_by_zero_or_overflow_when_runtime_error_is_asserted_with_its_message_then_it_passes()
 {
    let tests = run_one(
        "runtime-error-match",
        &Dialect::new(),
        "(deftest raises\n  (runtime-error? \"division by zero\" (/ 1 0))\n  (is (= 1 1))\n  (runtime-error? \"overflow\" (+ 9223372036854775807 1)))",
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_different_runtime_error_when_runtime_error_is_asserted_then_both_messages_are_reported()
{
    let tests = run_one(
        "runtime-error-differs",
        &Dialect::new(),
        "(deftest raises\n  (runtime-error? \"int overflow\"\n    (/ 1 0)))",
    );

    assert_eq!(
        failures(&tests[0]),
        &[runtime_error_failure(
            "(runtime-error? \"int overflow\" (/ 1 0))",
            &[],
            3,
            Kind::Mismatch {
                expected: "\"int overflow\"".to_string(),
                actual: "\"division by zero\"".to_string(),
            },
        )]
    );
}

#[test]
fn given_an_expression_that_returns_a_value_when_runtime_error_is_asserted_then_it_fails_showing_the_value()
 {
    let tests = run_one(
        "runtime-error-returns",
        &Dialect::new(),
        "(deftest raises\n  (runtime-error? \"division by zero\" (/ 6 2)))",
    );

    assert_eq!(
        failures(&tests[0]),
        &[runtime_error_failure(
            "(runtime-error? \"division by zero\" (/ 6 2))",
            &[],
            2,
            Kind::NoRuntimeError {
                expected: "division by zero".to_string(),
                actual: "returned 3".to_string(),
            },
        )]
    );
}

#[test]
fn given_an_expression_that_calls_a_host_command_when_runtime_error_is_asserted_then_it_fails_saying_it_suspended()
 {
    let dialect = Dialect::new().command(CommandSig::new(
        "post",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let tests = run_one(
        "runtime-error-suspends",
        &dialect,
        "(deftest raises\n  (runtime-error? \"boom\" (! (post \"hi\"))))",
    );

    assert_eq!(
        failures(&tests[0]),
        &[runtime_error_failure(
            "(runtime-error? \"boom\" (! (post \"hi\")))",
            &[],
            2,
            Kind::NoRuntimeError {
                expected: "boom".to_string(),
                actual: "suspended on the command `post`".to_string(),
            },
        )]
    );
}

#[test]
fn given_a_module_definition_when_the_lifted_expression_uses_it_then_it_is_visible() {
    let tests = run_with_fixtures(
        "runtime-error-module-def",
        &Dialect::new(),
        "(include \"inc.klisp\")\n(def divide (fn [x y] (/ x y)))\n(deftest raises\n  (runtime-error? \"division by zero\" (divide (inc 0) 0)))",
        &[("inc.klisp", INC)],
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_let_local_when_a_later_runtime_error_names_it_then_the_lifted_expression_does_not_declare()
 {
    let tests = run_one(
        "runtime-error-let-local",
        &Dialect::new(),
        "(deftest raises\n  (let [zero 0]\n    (is (= 0 zero)))\n  (runtime-error? \"division by zero\" (/ 1 zero)))",
    );

    let failed = failures(&tests[0]);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].line, 4);
    assert!(
        matches!(&failed[0].kind, FailureKind::NotLifted(message) if message.contains("zero")),
        "{:?}",
        failed[0].kind
    );
}

#[test]
fn given_runtime_error_inside_let_is_fn_or_a_user_macro_when_run_then_each_is_an_authoring_error_naming_the_form_and_line()
 {
    let file = run_file(
        "runtime-error-misplaced",
        &Dialect::new(),
        r#"(defsyntax raises-zero-division
  ([?expr] (runtime-error? "division by zero" ?expr)))
(deftest in-let
  (let [zero 0]
    (runtime-error? "division by zero" (/ 1 zero)))
  (is (= 1 2)))
(deftest in-is
  (testing "wrapped"
    (is (= 0 (runtime-error? "division by zero" (/ 1 0))))))
(deftest in-fn
  (is (= '(1) (map (fn [x] (runtime-error? "division by zero" (/ 1 x))) '(0)))))
(deftest in-user-macro
  (raises-zero-division (/ 1 0)))"#,
        &[],
    );

    assert_eq!(
        file.failures,
        vec![misplaced_in(
            "one.spec.klisp",
            "(runtime-error? \"division by zero\" ?expr)",
            2,
        )]
    );
    let reported: Vec<&[Failure]> = file.tests.iter().map(failures).collect();
    assert_eq!(
        reported,
        vec![
            &[runtime_error_failure(
                "(runtime-error? \"division by zero\" (/ 1 zero))",
                &[],
                5,
                FailureKind::Misplaced,
            )][..],
            &[runtime_error_failure(
                "(runtime-error? \"division by zero\" (/ 1 0))",
                &["wrapped"],
                9,
                FailureKind::Misplaced,
            )][..],
            &[runtime_error_failure(
                "(runtime-error? \"division by zero\" (/ 1 x))",
                &[],
                11,
                FailureKind::Misplaced,
            )][..],
            &[runtime_error_failure(
                "(deftest in-user-macro)",
                &[],
                13,
                FailureKind::Error("division by zero".to_string()),
            )][..],
        ]
    );
}

#[test]
fn given_runtime_error_directly_under_nested_testing_when_it_fails_then_the_failure_reports_the_path_and_the_deftest_goes_on()
 {
    let tests = run_one(
        "runtime-error-testing",
        &Dialect::new(),
        r#"(deftest raises
  (testing "outer"
    (testing "inner"
      (runtime-error? "division by zero" (/ 1 0))
      (runtime-error? "division by zero" (+ 1 1)))
    (is (= 1 2))))"#,
    );

    assert_eq!(
        failures(&tests[0]),
        &[
            runtime_error_failure(
                "(runtime-error? \"division by zero\" (+ 1 1))",
                &["outer", "inner"],
                5,
                Kind::NoRuntimeError {
                    expected: "division by zero".to_string(),
                    actual: "returned 2".to_string(),
                },
            ),
            runtime_error_failure(
                "(is (= 1 2))",
                &["outer"],
                6,
                Kind::Mismatch {
                    expected: "1".to_string(),
                    actual: "2".to_string(),
                },
            ),
        ]
    );
}

#[test]
fn given_non_literal_or_empty_expected_text_when_runtime_error_is_asserted_then_it_is_rejected() {
    let tests = run_one(
        "runtime-error-non-literal",
        &Dialect::new(),
        "(deftest raises\n  (runtime-error? message (/ 1 0))\n  (runtime-error? \"\" (/ 1 0)))",
    );

    let failed = failures(&tests[0]);
    let lines: Vec<u32> = failed.iter().map(|failure| failure.line).collect();
    assert_eq!(lines, vec![2, 3]);
    assert!(
        failed
            .iter()
            .all(|failure| matches!(failure.kind, FailureKind::NotLiteral(_))),
        "{failed:?}"
    );
}

#[test]
fn given_runtime_error_in_code_that_never_runs_when_run_then_each_form_is_reported_misplaced_before_running()
 {
    let tests = run_one(
        "runtime-error-dead-code",
        &Dialect::new(),
        r#"(deftest dead-misplaced
  (map (fn [x] (runtime-error? "division by zero" (/ 1 x))) '())
  (if false (runtime-error? "division by zero" (/ 1 0)) 1)
  (is true))"#,
    );

    assert_eq!(
        failures(&tests[0]),
        &[
            runtime_error_failure(
                "(runtime-error? \"division by zero\" (/ 1 x))",
                &[],
                2,
                FailureKind::Misplaced,
            ),
            runtime_error_failure(
                "(runtime-error? \"division by zero\" (/ 1 0))",
                &[],
                3,
                FailureKind::Misplaced,
            ),
        ]
    );
}

#[test]
fn given_runtime_error_in_an_uncalled_helper_or_a_macro_template_when_run_then_the_file_reports_each_as_misplaced()
 {
    let file = run_file(
        "runtime-error-helper",
        &Dialect::new(),
        r#"(def helper (fn [x]
  (runtime-error? "division by zero" (/ 1 x))))
(defsyntax raises
  ([?expr] (runtime-error? "overflow" ?expr)))
(deftest passes
  (is true))"#,
        &[],
    );

    assert_eq!(file.tests[0].outcome, TestOutcome::Passed);
    assert_eq!(
        file.failures,
        vec![
            misplaced_in(
                "one.spec.klisp",
                "(runtime-error? \"division by zero\" (/ 1 x))",
                2,
            ),
            misplaced_in("one.spec.klisp", "(runtime-error? \"overflow\" ?expr)", 4),
        ]
    );
}

fn misplaced_in(file: &str, assertion: &str, line: u32) -> FileFailure {
    FileFailure {
        file: file.to_string(),
        failure: Failure {
            assertion: assertion.to_string(),
            path: vec![],
            file: None,
            line,
            kind: FailureKind::Misplaced,
        },
    }
}

const HELPER_FIXTURE: &str = "(def helper (fn [] (runtime-error? \"division by zero\" (/ 1 1))))\n";

#[test]
fn given_runtime_error_in_an_included_fixture_helper_when_run_then_the_file_reports_it_naming_the_fixture()
 {
    let file = run_file(
        "runtime-error-fixture-helper",
        &Dialect::new(),
        "(include \"helper.klisp\")\n(deftest t\n  (is (= 1 (helper))))",
        &[("helper.klisp", HELPER_FIXTURE)],
    );

    assert_eq!(file.tests[0].outcome, TestOutcome::Passed);
    assert_eq!(
        file.failures,
        vec![misplaced_in(
            "helper.klisp",
            "(runtime-error? \"division by zero\" (/ 1 1))",
            1,
        )]
    );
}

#[test]
fn given_runtime_error_under_let_in_a_fixture_macro_template_when_run_then_the_file_reports_it_naming_the_fixture()
 {
    let file = run_file(
        "runtime-error-fixture-macro",
        &Dialect::new(),
        "(include \"macros.klisp\")\n(deftest t\n  (is (= 2 (checked 2))))",
        &[(
            "macros.klisp",
            "(defsyntax checked\n  ([?x] (let [y 1]\n          (runtime-error? \"division by zero\" (/ ?x y)))))\n",
        )],
    );

    assert_eq!(
        file.failures,
        vec![misplaced_in(
            "macros.klisp",
            "(runtime-error? \"division by zero\" (/ ?x y))",
            3,
        )]
    );
}

#[test]
fn given_an_include_name_with_an_escape_sequence_when_run_then_the_walk_reads_the_decoded_name_as_klisp_does()
 {
    let file = run_file(
        "runtime-error-decoded-include",
        &Dialect::new(),
        "(include \"a\\\\b.klisp\")\n(deftest t\n  (is (= 2 (w))))",
        &[(
            "a\\b.klisp",
            "(def w (fn [] (runtime-error? \"x\" (+ 1 1))))\n",
        )],
    );

    assert_eq!(file.tests[0].outcome, TestOutcome::Passed);
    assert_eq!(
        file.failures,
        vec![misplaced_in(
            "a\\b.klisp",
            "(runtime-error? \"x\" (+ 1 1))",
            1
        )]
    );
}

#[test]
fn given_a_fixture_that_includes_another_when_run_then_the_nested_fixture_is_walked_once() {
    let file = run_file(
        "runtime-error-nested-include",
        &Dialect::new(),
        "(include \"outer.klisp\")\n(include \"helper.klisp\")\n(deftest t\n  (is (= 1 (helper))))",
        &[
            ("outer.klisp", "(include \"helper.klisp\")\n"),
            ("helper.klisp", HELPER_FIXTURE),
        ],
    );

    assert_eq!(
        file.failures,
        vec![misplaced_in(
            "helper.klisp",
            "(runtime-error? \"division by zero\" (/ 1 1))",
            1,
        )]
    );
}

#[test]
fn given_private_fixture_defs_taking_many_generated_names_when_runtime_error_is_asserted_then_the_lift_picks_a_free_name()
 {
    let fixture: String = (0..20)
        .map(|n| format!("(def spec-lifted-{n} (fn [] (fn [x] (+ x {n}))))\n"))
        .collect();
    let tests = run_with_fixtures(
        "runtime-error-private-names",
        &Dialect::new(),
        "(include \"lifted.klisp\")\n(deftest raises\n  (runtime-error? \"division by zero\" (/ 1 0)))",
        &[("lifted.klisp", &fixture)],
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_testing_under_a_let_that_shadows_a_module_def_when_run_then_runtime_error_is_misplaced_not_lifted()
 {
    let tests = run_one(
        "runtime-error-shadowed",
        &Dialect::new(),
        r#"(def d (fn [] 0))
(deftest shadowed
  (let [d (fn [] 1)]
    (testing "t"
      (runtime-error? "division by zero" (/ 1 (d))))))"#,
    );

    assert_eq!(
        failures(&tests[0]),
        &[runtime_error_failure(
            "(runtime-error? \"division by zero\" (/ 1 (d)))",
            &["t"],
            5,
            FailureKind::Misplaced,
        )]
    );
}

#[test]
fn given_a_fixture_that_defines_the_generated_lift_names_when_runtime_error_is_asserted_then_the_lift_still_declares()
 {
    let tests = run_with_fixtures(
        "runtime-error-name-clash",
        &Dialect::new(),
        "(include \"lifted.klisp\")\n(deftest raises\n  (runtime-error? \"division by zero\" (/ 1 0)))",
        &[(
            "lifted.klisp",
            "(def spec-lifted-0 (fn [x] (+ x 0)))\n(def spec-lifted-1 (fn [] (fn [x] (+ x 0))))\n",
        )],
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_failures_raised_directly_in_helpers_in_io_then_and_under_let_when_fails_is_asserted_with_their_text_then_it_passes()
 {
    let tests = run_one(
        "fails-match",
        &Dialect::new(),
        r#"(def boom (fn [why] (io/fail why)))
(def deep (fn [why] (io/then (io/done 1) (fn [n] (boom why)))))
(deftest fails
  (fails? "boom" (io/fail "boom"))
  (fails? "helper" (boom "helper"))
  (fails? "deep" (deep "deep"))
  (fails? "late" (io/then (io/done 1) (fn [n] (io/fail "late"))))
  (fails? "say \"hi\"\n" (io/fail "say \"hi\"\n"))
  (fails? "" (io/fail ""))
  (let [why "local"]
    (fails? "local" (io/fail why)))
  (testing "in a callback"
    (! (io/then (io/done 2) (fn [n] (io/done (fails? "cb" (io/fail "cb"))))))))"#,
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_failure_awaited_inside_a_direct_style_helper_when_fails_is_asserted_then_it_is_caught_and_never_vanishes()
 {
    let tests = run_one(
        "fails-direct-style",
        &Dialect::new(),
        r#"(def deep (fn ^(io int) [] (! (io/fail "deep"))))
(deftest catches-direct-style
  (fails? "deep" (deep)))
(deftest wrong-expected-cannot-vanish-under-outer-catch
  (! (io/catch
       (io/then (io/done 1)
                (fn [_]
                  (let [_ (fails? "WRONG" (deep))]
                    (io/done 1))))
       (fn [_] (io/done 0)))))"#,
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
    assert_eq!(
        failures(&tests[1]),
        &[Expect {
            assertion: r#"(fails? "WRONG" (deep))"#.to_string(),
            path: vec![],
            line: 8,
            kind: Kind::Mismatch {
                expected: r#""WRONG""#.to_string(),
                actual: r#""deep""#.to_string(),
            },
        }]
    );
}

#[test]
fn given_a_failure_with_different_text_when_fails_is_asserted_then_both_texts_are_reported() {
    let tests = run_one(
        "fails-differs",
        &Dialect::new(),
        "(deftest fails\n  (testing \"t\"\n    (fails? \"boom\"\n      (io/fail \"boom!\")))\n  (map (fn [why] (fails? \"a\" (io/fail why))) '(\"b\")))",
    );

    assert_eq!(
        failures(&tests[0]),
        &[
            Expect {
                assertion: "(fails? \"boom\" (io/fail \"boom!\"))".to_string(),
                path: vec!["t".to_string()],
                line: 4,
                kind: Kind::Mismatch {
                    expected: "\"boom\"".to_string(),
                    actual: "\"boom!\"".to_string(),
                },
            },
            Expect {
                assertion: "(fails? \"a\" (io/fail why))".to_string(),
                path: vec![],
                line: 5,
                kind: Kind::Mismatch {
                    expected: "\"a\"".to_string(),
                    actual: "\"b\"".to_string(),
                },
            },
        ]
    );
}

#[test]
fn given_an_action_that_succeeds_when_fails_is_asserted_then_it_fails_saying_so_and_the_deftest_goes_on()
 {
    let tests = run_one(
        "fails-succeeds",
        &Dialect::new(),
        "(deftest fails\n  (fails? \"boom\" (io/done 42))\n  (fails? \"boom\" (io/done inc))\n  (is (= 1 2)))\n(def inc (fn [x] (+ x 1)))",
    );

    let failed = failures(&tests[0]);
    assert_eq!(
        failed[..2],
        [
            Expect {
                assertion: "(fails? \"boom\" (io/done 42))".to_string(),
                path: vec![],
                line: 2,
                kind: Kind::NoFailure {
                    expected: "\"boom\"".to_string(),
                },
            },
            Expect {
                assertion: "(fails? \"boom\" (io/done inc))".to_string(),
                path: vec![],
                line: 3,
                kind: Kind::NoFailure {
                    expected: "\"boom\"".to_string(),
                },
            },
        ]
    );
    assert_eq!(failed.len(), 3);
}

#[test]
fn given_a_non_literal_or_non_text_expected_side_when_fails_is_asserted_then_it_is_rejected() {
    let tests = run_one(
        "fails-non-literal",
        &Dialect::new(),
        "(deftest fails\n  (let [why \"boom\"]\n    (fails? why (io/fail \"boom\")))\n  (fails? 1 (io/fail \"boom\"))\n  (fails? {:why \"boom\"} (io/fail \"boom\")))",
    );

    let failed = failures(&tests[0]);
    let lines: Vec<u32> = failed.iter().map(|failure| failure.line).collect();
    assert_eq!(lines, vec![3, 4, 5]);
    assert!(
        matches!(&failed[0].kind, FailureKind::NotLiteral(reason) if reason.contains("why")),
        "{:?}",
        failed[0].kind
    );
    assert!(
        failed[1..].iter().all(|failure| matches!(
            &failure.kind,
            FailureKind::NotLiteral(reason) if reason.contains("not a text literal")
        )),
        "{failed:?}"
    );
}

#[test]
fn given_a_runtime_error_inside_the_action_when_fails_is_asserted_then_the_deftest_reports_the_error()
 {
    let tests = run_one(
        "fails-runtime-error",
        &Dialect::new(),
        "(deftest fails\n  (testing \"t\"\n    (fails? \"division by zero\"\n      (io/then (io/done 0) (fn [n] (io/done (/ 1 n)))))))",
    );

    let failed = failures(&tests[0]);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].assertion, "(deftest fails)");
    assert_eq!(failed[0].path, vec!["t".to_string()]);
    assert!(
        matches!(&failed[0].kind, FailureKind::Error(message) if message.contains("division by zero")),
        "{:?}",
        failed[0].kind
    );
}

fn scripted_host() -> Dialect {
    let text = CommandType::Scalar(BoundaryType::Text);
    Dialect::new()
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

fn script_mismatch(index: usize, expected: Option<&str>, actual: Option<&str>) -> Kind {
    Kind::ScriptMismatch {
        index,
        expected: expected.map(str::to_string),
        actual: actual.map(str::to_string),
        stubbed: false,
    }
}

fn script_failure(script: &str, path: &[&str], line: u32, kind: impl Into<Kind>) -> Expect {
    Expect {
        assertion: format!("(with-commands {script} ...)"),
        path: path.iter().map(|label| label.to_string()).collect(),
        line,
        kind: kind.into(),
    }
}

#[test]
fn given_a_body_issuing_exactly_the_scripted_commands_when_run_then_it_passes_and_the_answers_are_its_command_results()
 {
    let tests = run_one(
        "script-match",
        &scripted_host(),
        r#"(deftest posts
  (let [total (with-commands [(post "u" "hi") 201
                              (post "u" "bye") 202]
                (+ (! (post "u" "hi")) (! (post "u" "bye"))))]
    (is (= 403 total)))
  (is (= nil (with-commands [(lookup "k") nil] (! (lookup "k")))))
  (is (= 0 (with-commands [] 0))))
(deftest sees-answers
  (is (= 0 (with-commands [(post "u" "hi") 201] (! (post "u" "hi"))))))"#,
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
    assert_eq!(
        failures(&tests[1]),
        &[Expect {
            assertion:
                "(is (= 0 (with-commands [(post \"u\" \"hi\") 201] (! (post \"u\" \"hi\")))))"
                    .to_string(),
            path: vec![],
            line: 9,
            kind: Kind::Mismatch {
                expected: "0".to_string(),
                actual: "201".to_string(),
            },
        }]
    );
}

#[test]
fn given_a_wrong_argument_at_index_1_when_run_then_the_deftest_stops_showing_both_commands_at_index_1()
 {
    let tests = run_one(
        "script-wrong-argument",
        &scripted_host(),
        r#"(deftest posts
  (testing "t"
    (with-commands [(post "u" "hi") 201
                    (post "u" "bye") 202]
      (! (post "u" "hi"))
      (! (post "u" "BYE"))))
  (is (= 1 2)))"#,
    );

    assert_eq!(
        failures(&tests[0]),
        &[script_failure(
            "[(post \"u\" \"hi\") 201 (post \"u\" \"bye\") 202]",
            &["t"],
            3,
            script_mismatch(
                1,
                Some("(post \"u\" \"bye\")"),
                Some("(post \"u\" \"BYE\")")
            ),
        )]
    );
}

#[test]
fn given_commands_in_another_order_when_run_then_it_fails_at_the_first_differing_index() {
    let tests = run_one(
        "script-order",
        &scripted_host(),
        r#"(deftest ordered
  (with-commands [(post "a" "1") 1
                  (lookup "k") nil
                  (post "b" "2") 2]
    (! (post "a" "1"))
    (! (post "b" "2"))
    (! (lookup "k"))))"#,
    );

    assert_eq!(
        failures(&tests[0]),
        &[script_failure(
            "[(post \"a\" \"1\") 1 (lookup \"k\") nil (post \"b\" \"2\") 2]",
            &[],
            2,
            script_mismatch(1, Some("(lookup \"k\")"), Some("(post \"b\" \"2\")")),
        )]
    );
}

#[test]
fn given_more_or_fewer_commands_than_scripted_when_run_then_the_extra_or_the_missing_command_is_shown()
 {
    let tests = run_one(
        "script-extra-missing",
        &scripted_host(),
        r#"(deftest extra
  (with-commands [(post "u" "hi") 201]
    (! (post "u" "hi"))
    (! (post "u" "again"))))
(deftest missing
  (with-commands [(post "u" "hi") 201
                  (lookup "k") nil]
    (! (post "u" "hi")))
  (is (= 1 2)))"#,
    );

    assert_eq!(
        failures(&tests[0]),
        &[script_failure(
            "[(post \"u\" \"hi\") 201]",
            &[],
            2,
            script_mismatch(1, None, Some("(post \"u\" \"again\")")),
        )]
    );
    let missing = failures(&tests[1]);
    assert_eq!(
        missing[0],
        script_failure(
            "[(post \"u\" \"hi\") 201 (lookup \"k\") nil]",
            &[],
            6,
            script_mismatch(1, Some("(lookup \"k\")"), None),
        )
    );
    assert_eq!(
        missing.len(),
        2,
        "the deftest goes on after the body returns"
    );
}

#[test]
fn given_a_scripted_failing_answer_when_the_body_runs_then_fails_sees_it_and_an_uncaught_one_ends_the_deftest()
 {
    let tests = run_one(
        "script-fail",
        &scripted_host(),
        r#"(deftest retries
  (with-commands [(post "u" "hi") (fail "timeout")
                  (post "u" "hi") 200
                  (post "u" "esc") (fail "say \"no\"")]
    (fails? "timeout" (post "u" "hi"))
    (is (= 200 (! (post "u" "hi"))))
    (fails? "say \"no\"" (post "u" "esc"))))
(deftest uncaught
  (with-commands [(post "u" "hi") (fail "timeout")]
    (! (post "u" "hi"))))"#,
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
    assert_eq!(
        failures(&tests[1]),
        &[Failure {
            assertion: "(deftest uncaught)".to_string(),
            path: vec![],
            file: None,
            line: 8,
            kind: FailureKind::Error("uncaught failure \"timeout\"".to_string()),
        }]
    );
}

#[test]
fn given_runner_commands_inside_the_body_when_run_then_they_never_count_toward_the_script() {
    let tests = run_one(
        "script-runner-commands",
        &scripted_host(),
        r#"(deftest counted
  (with-commands [(post "u" "hi") 201]
    (is (= 1 1))
    (testing "inner"
      (is (= 201 (! (post "u" "hi"))))
      (fails? "boom" (io/fail "boom")))
    (signature? "(int) -> int" inc)
    (is true)))
(def inc (fn [x] (+ x 1)))"#,
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_scripted_name_the_host_does_not_declare_when_run_then_it_is_reported_as_unknown() {
    let tests = run_one(
        "script-unknown",
        &scripted_host(),
        r#"(deftest typo
  (with-commands [(psot "u" "hi") 201]
    (! (post "u" "hi")))
  (is (= 1 2)))"#,
    );

    assert_eq!(
        failures(&tests[0]),
        &[script_failure(
            "[(psot \"u\" \"hi\") 201]",
            &[],
            2,
            FailureKind::UnknownCommand("psot".to_string()),
        )]
    );
}

#[test]
fn given_a_script_that_is_not_command_and_literal_pairs_when_run_then_each_is_rejected_as_not_literal()
 {
    let tests = run_one(
        "script-not-literal",
        &scripted_host(),
        r#"(deftest symbol-argument
  (let [u "u"]
    (with-commands [(post u "hi") 201] 0)))
(deftest call-answer
  (with-commands [(post "u" "hi") (+ 1 2)] 0))
(deftest odd
  (with-commands [(post "u" "hi")] 0))
(deftest not-a-vector
  (with-commands (post "u" "hi") 0))
(deftest bare-name
  (with-commands [post 201] 0))
(deftest failure-not-text
  (with-commands [(post "u" "hi") (fail 1)] 0))"#,
    );

    assert_eq!(tests.len(), 6);
    for test in &tests {
        let failed = failures(test);
        assert_eq!(failed.len(), 1, "{}: {failed:?}", test.name);
        assert!(
            matches!(&failed[0].kind, FailureKind::NotLiteral(_)),
            "{}: {:?}",
            test.name,
            failed[0].kind
        );
    }
}

#[test]
fn given_an_answer_outside_the_declared_result_type_when_run_then_it_is_rejected_before_the_body_runs()
 {
    let tests = run_one(
        "script-answer-type",
        &scripted_host(),
        r#"(deftest typed
  (with-commands [(post "u" "hi") 201
                  (post "u" "bye") "ok"]
    (is (= 1 2))))"#,
    );

    assert_eq!(
        failures(&tests[0]),
        &[script_failure(
            "[(post \"u\" \"hi\") 201 (post \"u\" \"bye\") \"ok\"]",
            &[],
            2,
            Kind::AnswerType {
                index: 1,
                command: "(post \"u\" \"bye\")".to_string(),
                answer: "\"ok\"".to_string(),
            },
        )]
    );
}

#[test]
fn given_with_commands_in_let_callbacks_and_in_sequence_when_run_then_each_block_has_its_own_script()
 {
    let tests = run_one(
        "script-scopes",
        &scripted_host(),
        r#"(deftest scoped
  (testing "in let"
    (let [n (with-commands [(post "a" "1") 1] (! (post "a" "1")))]
      (is (= 1 n))))
  (testing "in a callback"
    (is (= '(7 7) (map (fn [x] (with-commands [(post "a" "x") 7] (! (post "a" "x")))) '(1 2))))))
(deftest sequential
  (is (= 1 (with-commands [(post "a" "1") 1] (! (post "a" "1")))))
  (is (= 2 (with-commands [(post "a" "1") 2] (! (post "a" "1"))))))"#,
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
    assert_eq!(tests[1].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_with_commands_nested_in_another_when_run_then_the_deftest_stops_with_an_authoring_error()
{
    let tests = run_one(
        "script-nested",
        &scripted_host(),
        r#"(deftest nested
  (with-commands [(post "a" "1") 1]
    (with-commands [(post "b" "2") 2]
      (! (post "b" "2")))))"#,
    );

    let failed = failures(&tests[0]);
    assert_eq!(failed.len(), 1);
    assert_eq!(
        failed[0].assertion,
        "(with-commands [(post \"b\" \"2\") 2] ...)"
    );
    assert_eq!(failed[0].line, 3);
    assert!(
        matches!(&failed[0].kind, FailureKind::Error(message) if message.contains("cannot nest")),
        "{:?}",
        failed[0].kind
    );
}

#[test]
fn given_a_scripted_failure_caught_outside_the_block_when_commands_are_left_then_the_first_missing_one_fails_the_deftest()
 {
    let tests = run_one(
        "script-escape-missing",
        &scripted_host(),
        r#"(deftest caught-outside
  (fails? "boom"
    (io/then (io/done 0)
      (fn [_] (io/done (with-commands [(post "a" "b") (fail "boom") (lookup "k") nil]
                         (! (post "a" "b"))))))))"#,
    );

    assert_eq!(
        failures(&tests[0]),
        &[script_failure(
            "[(post \"a\" \"b\") (fail \"boom\") (lookup \"k\") nil]",
            &[],
            4,
            script_mismatch(1, Some("(lookup \"k\")"), None),
        )]
    );
}

#[test]
fn given_a_block_left_by_a_caught_failure_when_a_later_command_is_issued_then_the_closed_script_never_answers_it()
 {
    let tests = run_one(
        "script-escape-stale",
        &scripted_host(),
        r#"(deftest stale
  (is (= 5 (! (io/catch (io/then (io/done 0)
                          (fn [_] (io/done (with-commands [(post "a" "b") (fail "boom") (post "c" "d") 9]
                                             (! (post "a" "b"))))))
                        (fn [_] (io/done 5))))))
  (is (= 9 (! (post "c" "d")))))"#,
    );

    let failed = failures(&tests[0]);
    assert_eq!(failed.len(), 2, "{failed:?}");
    assert_eq!(
        failed[0],
        script_failure(
            "[(post \"a\" \"b\") (fail \"boom\") (post \"c\" \"d\") 9]",
            &[],
            3,
            script_mismatch(1, Some("(post \"c\" \"d\")"), None),
        )
    );
    assert!(
        matches!(&failed[1].kind, FailureKind::Error(message) if message.contains("no runner answers the command `post`")),
        "{:?}",
        failed[1].kind
    );
}

#[test]
fn given_a_block_left_by_a_caught_failure_after_its_whole_script_when_another_block_runs_then_both_pass()
 {
    let tests = run_one(
        "script-escape-again",
        &scripted_host(),
        r#"(deftest again
  (fails? "boom" (io/then (io/done 0) (fn [_] (io/done (with-commands [(post "a" "b") (fail "boom")] (! (post "a" "b")))))))
  (is (= 1 (with-commands [(post "z" "z") 1] (! (post "z" "z"))))))"#,
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_command_declared_with_an_option_result_when_scripted_with_a_present_literal_then_the_body_receives_some()
 {
    let tests = run_one(
        "script-option",
        &scripted_host(),
        r#"(deftest present
  (is (= "x" (match (with-commands [(lookup "k") "x"] (! (lookup "k")))
               nil "none"
               (some s) s))))
(deftest wrong-inner-type
  (with-commands [(lookup "k") 1] 0))"#,
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
    assert_eq!(
        failures(&tests[1]),
        &[script_failure(
            "[(lookup \"k\") 1]",
            &[],
            6,
            Kind::AnswerType {
                index: 0,
                command: "(lookup \"k\")".to_string(),
                answer: "1".to_string(),
            },
        )]
    );
}

#[test]
fn given_scripted_arguments_outside_the_declared_parameters_when_run_then_the_script_is_rejected_before_the_body_runs()
 {
    let tests = run_one(
        "script-argument-types",
        &scripted_host(),
        r#"(deftest arity
  (with-commands [(post "a") 1] (! (post "a" "b"))))
(deftest typed-argument
  (with-commands [(post "a" 2) 1] (! (post "a" "b"))))"#,
    );

    for test in &tests {
        let failed = failures(test);
        assert_eq!(failed.len(), 1, "{}: {failed:?}", test.name);
        assert!(
            matches!(&failed[0].kind, FailureKind::NotLiteral(reason) if reason.contains("declared")),
            "{}: {:?}",
            test.name,
            failed[0].kind
        );
    }
}

#[test]
fn given_a_deftest_that_records_no_assertion_when_run_then_it_fails_at_its_line_with_no_assertion()
{
    let tests = run_one(
        "no-assertion",
        &scripted_host(),
        r#"(deftest zero
  (! (io/done 1)))
(deftest blocks-only
  (testing "looks real"
    (with-fuel 1000
      (with-stubs {post (fn [u b] 1)}
        (! (post "a" "b"))))))"#,
    );

    for (test, line) in tests.iter().zip([1, 3]) {
        assert_eq!(
            test.outcome,
            TestOutcome::Failed(vec![Failure {
                assertion: format!("(deftest {})", test.name),
                path: vec![],
                file: None,
                line,
                kind: FailureKind::NoAssertion,
            }]),
            "{}",
            test.name
        );
    }
}

#[test]
fn given_a_deftest_whose_only_check_is_one_assertion_or_one_ended_script_when_run_then_it_passes() {
    let tests = run_one(
        "one-assertion",
        &scripted_host(),
        r#"(def answer (fn ^int [] 42))
(deftest is-true
  (is true))
(deftest is-equal
  (is (= 42 (answer))))
(deftest signature
  (signature? "() -> int" answer))
(deftest refused
  (refused? "found text" "(def bad (fn [] (+ 1 \"a\")))"))
(deftest runtime-error
  (runtime-error? "division by zero" (/ 1 0)))
(deftest fails
  (fails? "boom" (io/fail "boom")))
(deftest script
  (with-commands [(post "u" "hi") 201]
    (! (post "u" "hi"))))
(deftest empty-script
  (with-commands []
    (! (io/done 1))))
(deftest in-callback
  (! (io/done (map (fn [x] (is (= 1 x))) '(1)))))"#,
    );

    assert_eq!(tests.len(), 9);
    for test in &tests {
        assert_eq!(test.outcome, TestOutcome::Passed, "{}", test.name);
    }
}

#[test]
fn given_a_deftest_with_no_assertion_when_reported_then_its_entry_says_it_checked_nothing() {
    let dir = fresh_dir("no-assertion-rendered");
    fs::write(
        dir.join("one.spec.klisp"),
        "(deftest zero\n  (! (io/done 1)))",
    )
    .unwrap();
    let entries: Vec<(String, Option<String>)> = run(&Dialect::new(), &dir)
        .unwrap()
        .entries()
        .into_iter()
        .map(|entry| (entry.name, entry.failure))
        .collect();

    assert_eq!(
        entries,
        vec![(
            "one.spec.klisp::zero".to_string(),
            Some(
                "one.spec.klisp:1: (deftest zero)\n  no assertion: the deftest ran to its end without checking anything; add an is, signature?, refused?, runtime-error?, fails? or with-commands"
                    .to_string()
            )
        )]
    );
}

#[test]
fn given_char_and_polymorphic_empty_actuals_when_asserted_with_is_equals_then_they_pass_and_report_mismatch()
 {
    let tests = run_one(
        "any-actuals",
        &Dialect::new(),
        r#"(deftest chars-pass
  (is (= \a \a))
  (is (= '(\a \b) (chars "ab")))
  (is (= {\a 1} {\a 1}))
  (is (= #{\a \b} #{\a \b})))
(deftest chars-fail
  (is (= \a \b)))
(deftest empties-pass
  (is (= nil (car '())))
  (is (= '() (cdr '())))
  (is (= {} (from_entries '())))
  (is (= #{} (set/from_list '()))))
(deftest truthiness-checks-non-bool
  (is \a)
  (is nil))
(deftest lifted-runtime-error-with-char-or-nil
  (runtime-error? "division by zero" (let [_ (/ 1 0)] \a))
  (runtime-error? "division by zero" (let [_ (/ 1 0)] nil)))"#,
    );

    assert_eq!(tests.len(), 5);
    assert_eq!(tests[0].outcome, TestOutcome::Passed);
    assert_eq!(
        failures(&tests[1]),
        &[Expect {
            assertion: r"(is (= \a \b))".to_string(),
            path: vec![],
            line: 7,
            kind: Kind::Mismatch {
                expected: r"\a".to_string(),
                actual: r"\b".to_string(),
            },
        }]
    );
    assert_eq!(tests[2].outcome, TestOutcome::Passed);
    assert_eq!(
        failures(&tests[3]),
        &[
            Expect {
                assertion: r"(is \a)".to_string(),
                path: vec![],
                line: 14,
                kind: Kind::Mismatch {
                    expected: "true".to_string(),
                    actual: r"\a".to_string(),
                },
            },
            Expect {
                assertion: "(is nil)".to_string(),
                path: vec![],
                line: 15,
                kind: Kind::Mismatch {
                    expected: "true".to_string(),
                    actual: "nil".to_string(),
                },
            },
        ]
    );
    assert_eq!(tests[4].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_function_value_in_is_equals_when_declared_then_the_file_is_refused_naming_functions() {
    let dir = fresh_dir("fn-actual-refused");
    fs::write(
        dir.join("fn.spec.klisp"),
        "(deftest bad\n  (is (= 1 (fn [x] (+ x 1)))))",
    )
    .unwrap();
    let report = run(&Dialect::new(), &dir).unwrap();
    let Outcome::Refused(diagnostic) = &report.files[0].outcome else {
        panic!("expected refused file, got {:?}", report.files[0].outcome);
    };
    assert!(
        diagnostic.contains("function"),
        "expected function refusal, got:\n{diagnostic}"
    );
}

#[test]
fn given_some_literals_in_is_equals_and_with_commands_then_present_and_nested_options_work() {
    let text = CommandType::Scalar(BoundaryType::Text);
    let dialect = Dialect::new()
        .command(CommandSig::new(
            "lookup",
            vec![text.clone()],
            CommandType::Option(BoundaryType::Text),
        ))
        .command(CommandSig::new(
            "lookup2",
            vec![text.clone()],
            CommandType::Option(BoundaryType::option(BoundaryType::Text)),
        ))
        .command(CommandSig::new(
            "fetch_rec",
            vec![text],
            CommandType::record(std::collections::BTreeMap::from([(
                "v".to_string(),
                CommandType::Option(BoundaryType::Text),
            )])),
        ));

    let tests = run_one(
        "some-literals",
        &dialect,
        r#"(deftest present-option-in-is-equals
  (is (= (some 10) (get {"a" 10} "a")))
  (is (= (some 10) (get {"a" 99} "a"))))
(deftest scripted-option-answers
  (with-commands [(lookup "a") (some "v")
                  (lookup2 "b") (some nil)
                  (lookup2 "c") (some (some "deep"))
                  (fetch_rec "d") {:v (some "in-rec")}]
    (is (= (some "v") (! (lookup "a"))))
    (is (= (some nil) (! (lookup2 "b"))))
    (is (= (some (some "deep")) (! (lookup2 "c"))))
    (is (= {:v (some "in-rec")} (! (fetch_rec "d"))))))"#,
    );

    assert_eq!(tests.len(), 2);
    assert_eq!(
        failures(&tests[0]),
        &[Expect {
            assertion: r#"(is (= (some 10) (get {"a" 99} "a")))"#.to_string(),
            path: vec![],
            line: 3,
            kind: Kind::Mismatch {
                expected: "(some 10)".to_string(),
                actual: "(some 99)".to_string(),
            },
        }]
    );
    assert_eq!(tests[1].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_caught_failure_inside_testing_when_a_later_assertion_fails_then_the_testing_path_does_not_leak()
 {
    let tests = run_one(
        "testing-path-catch",
        &Dialect::new(),
        r#"(deftest path-restored
  (! (io/catch
       (io/then (io/done 1)
                (fn [_]
                  (io/done
                    (testing "inner"
                      (! (io/fail "boom"))
                      1))))
       (fn [_] (io/done unit))))
  (is (= 1 2)))"#,
    );

    assert_eq!(
        failures(&tests[0]),
        &[Expect {
            assertion: "(is (= 1 2))".to_string(),
            path: vec![],
            line: 10,
            kind: Kind::Mismatch {
                expected: "1".to_string(),
                actual: "2".to_string(),
            },
        }]
    );
}

#[test]
fn given_a_helper_returning_the_marker_as_a_string_when_run_then_it_is_not_treated_as_a_deftest() {
    let tests = run_one(
        "marker-string-not-deftest",
        &Dialect::new(),
        r#"(def helper (fn [] "(! (spec/deftest))"))
(deftest ok
  (is (= "(! (spec/deftest))" (helper))))"#,
    );
    assert_eq!(tests.len(), 1);
    assert_eq!(tests[0].name, "ok");
    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_deftest_with_assertions_inside_a_loop_when_run_then_it_compiles_and_passes() {
    let tests = run_one(
        "assertions-in-loop",
        &Dialect::new(),
        r#"(deftest loop-assertions
  (loop [i 0]
    (if (= i 3)
      unit
      (let [_ (is (< i 3))]
        (recur (+ i 1))))))"#,
    );
    assert_eq!(tests.len(), 1);
    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_deftest_reached_through_include_when_run_then_it_reports_include_or_macro_at_the_include_line()
 {
    let dir = fresh_dir("included-deftest");
    fs::write(
        dir.join("fixture.klisp"),
        "(deftest from-fixture (is (= 1 1)))",
    )
    .unwrap();
    fs::write(
        dir.join("main.spec.klisp"),
        "(def x (fn [] 1))\n(include \"fixture.klisp\")\n(deftest local (is (= 1 (x))))",
    )
    .unwrap();

    let report = run(&Dialect::new(), &dir).unwrap();
    let tests = &report.files[0].tests;
    assert_eq!(tests.len(), 2);
    let from_fixture = tests.iter().find(|t| t.name == "from-fixture").unwrap();
    let local = tests.iter().find(|t| t.name == "local").unwrap();
    assert_eq!(local.outcome, TestOutcome::Passed);
    assert_eq!(from_fixture.line, 2);
    let [
        Failure {
            kind: FailureKind::Error(msg),
            line,
            ..
        },
    ] = failures(from_fixture)
    else {
        panic!(
            "expected single error failure, got {:?}",
            from_fixture.outcome
        );
    };
    assert_eq!(*line, 2);
    assert!(
        msg.contains("came from an include or a macro"),
        "unexpected error: {msg}"
    );
}

#[test]
fn given_a_runtime_error_in_a_fixture_when_run_then_the_entry_reports_the_fixture_file() {
    let dir = fresh_dir("s118_fixture_runtime_error");
    fs::create_dir_all(dir.join("fixtures")).unwrap();
    fs::write(
        dir.join("fixtures/helper.klisp"),
        "; line 1\n(defn boom [x]\n  (/ 1 x))\n",
    )
    .unwrap();
    fs::write(
        dir.join("main.spec.klisp"),
        "(include \"fixtures/helper.klisp\")\n(deftest calls-fixture\n  (is (= 1 (boom 0))))\n",
    )
    .unwrap();

    let report = run(&Dialect::new().with_standard_prelude(), &dir).unwrap();
    let entry = report
        .entries()
        .into_iter()
        .find(|e| e.name == "main.spec.klisp::calls-fixture")
        .expect("entry for calls-fixture");
    let failure = entry.failure.expect("expected failure");
    assert!(
        failure.starts_with("fixtures/helper.klisp:3:"),
        "expected fixture file and line, got:\n{failure}"
    );
}
