use std::fs;
use std::path::{Path, PathBuf};

use klisp::{BoundaryType, CommandSig, CommandType, Dialect};
use klisp_spec::{
    DEFAULT_SPEC_FUEL, Failure, FailureKind, FileReport, Limit, Outcome, TestOutcome, TestReport,
    run,
};

fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("stubs")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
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

fn run_one(name: &str, dialect: &Dialect, source: &str) -> Vec<TestReport> {
    run_file(name, dialect, source, &[]).tests
}

fn failures(test: &TestReport) -> &[Failure] {
    match &test.outcome {
        TestOutcome::Failed(failures) => failures,
        other => panic!("expected `{}` to fail, got {other:?}", test.name),
    }
}

fn assert_passed(tests: &[TestReport]) {
    for test in tests {
        assert_eq!(test.outcome, TestOutcome::Passed, "{}", test.name);
    }
}

fn stubbed_host() -> Dialect {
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

fn single_error(test: &TestReport) -> String {
    let failed = failures(test);
    assert_eq!(failed.len(), 1, "{}: {failed:?}", test.name);
    match &failed[0].kind {
        FailureKind::Error(message) => message.clone(),
        other => panic!("{}: expected an error, got {other:?}", test.name),
    }
}

fn single_refusal(test: &TestReport) -> (String, String) {
    let failed = failures(test);
    assert_eq!(failed.len(), 1, "{}: {failed:?}", test.name);
    match &failed[0].kind {
        FailureKind::StubRefused {
            command,
            diagnostic,
            ..
        } => (command.clone(), diagnostic.clone()),
        other => panic!("{}: expected a refused stub, got {other:?}", test.name),
    }
}

fn misplaced(assertion: &str, path: &[&str], line: u32) -> Failure {
    Failure {
        assertion: assertion.to_string(),
        path: path.iter().map(|label| label.to_string()).collect(),
        file: None,
        line,
        kind: FailureKind::Misplaced,
    }
}

fn rendered(name: &str, source: &str) -> Vec<String> {
    let dir = fresh_dir(name);
    fs::write(dir.join("one.spec.klisp"), source).unwrap();
    run(&stubbed_host(), &dir)
        .unwrap()
        .entries()
        .into_iter()
        .map(|entry| entry.failure.unwrap_or_default())
        .collect()
}

#[test]
fn given_stubbed_commands_when_the_body_calls_them_many_times_in_any_order_then_each_stub_answers_from_its_arguments()
 {
    let tests = run_one(
        "answers",
        &stubbed_host(),
        r#"(deftest posts
  (with-stubs {post (fn [u b] (if (= u "ada") 200 503))
               lookup (fn [k] (if (= k "ada") (some "ada@example.test") nil))}
    (is (= 503 (! (post "bob" "hi"))))
    (is (= 200 (! (post "ada" "hi"))))
    (is (= nil (! (lookup "bob"))))
    (is (= 200 (! (post "ada" "again"))))
    (is (= "ada@example.test" (match (! (lookup "ada")) nil "none" (some e) e)))))"#,
    );

    assert_passed(&tests);
}

#[test]
fn given_with_stubs_directly_in_a_deftest_a_direct_testing_or_a_direct_with_commands_or_with_stubs_when_run_then_each_answers()
 {
    let tests = run_one(
        "direct-positions",
        &stubbed_host(),
        r#"(deftest in-deftest
  (with-stubs {post (fn [u b] 1)} (is (= 1 (! (post "a" "b"))))))
(deftest in-testing
  (testing "outer"
    (testing "inner"
      (with-stubs {post (fn [u b] 2)} (is (= 2 (! (post "a" "b"))))))))
(deftest in-with-commands
  (with-commands [(lookup "a") nil]
    (testing "t"
      (with-stubs {post (fn [u b] 3)}
        (is (= 3 (! (post "a" "b"))))
        (is (= nil (! (lookup "a"))))))))
(deftest in-with-stubs
  (with-stubs {post (fn [u b] 1)}
    (with-stubs {post (fn [u b] 2)} (is (= 2 (! (post "a" "b")))))
    (is (= 1 (! (post "a" "b"))))))"#,
    );

    assert_eq!(tests.len(), 4);
    assert_passed(&tests);
}

#[test]
fn given_with_stubs_under_let_fn_match_is_or_user_macros_when_run_then_each_is_misplaced_before_running()
 {
    let tests = run_one(
        "misplaced",
        &stubbed_host(),
        r#"(defn code [] 500)
(defsyntax my-let
  ([(?name ?val) ?body]
   (let [?name ?val] ?body)))
(defsyntax ctl
  ([?body] ?body))
(deftest local-shadows-module-def
  (let [code (fn [] 200)]
    (with-stubs {post (fn [u b] (code))}
      (is (= 200 (! (post "a" "b")))))))
(deftest via-user-macro
  (my-let (code (fn [] 200))
    (with-stubs {post (fn [u b] (code))}
      (is (= 200 (! (post "a" "b")))))))
(deftest via-binderless-macro
  (ctl (with-stubs {post (fn [u b] (code))} 0)))
(deftest via-callback
  (map (fn [code] (with-stubs {post (fn [u b] code)} 0)) '(1)))
(deftest via-match
  (testing "t"
    (match (some 200)
      nil 0
      (some code) (with-stubs {post (fn [u b] code)} 0))))
(deftest via-is
  (is (= 7 (with-stubs {post (fn [u b] 7)} (! (post "a" "b"))))))"#,
    );

    let expected = [
        ("{post (fn [u b] (code))}", &[][..], 9),
        ("{post (fn [u b] (code))}", &[][..], 13),
        ("{post (fn [u b] (code))}", &[][..], 16),
        ("{post (fn [u b] code)}", &[][..], 18),
        ("{post (fn [u b] code)}", &["t"][..], 23),
        ("{post (fn [u b] 7)}", &[][..], 25),
    ];
    assert_eq!(tests.len(), expected.len());
    for (test, (stubs, path, line)) in tests.iter().zip(expected) {
        assert_eq!(
            failures(test),
            &[misplaced(&format!("(with-stubs {stubs} ...)"), path, line)],
            "{}",
            test.name
        );
    }
}

#[test]
fn given_with_stubs_in_an_uncalled_helper_or_a_fixture_when_run_then_the_file_reports_each_with_its_file_and_line()
 {
    let report = run_file(
        "misplaced-outside",
        &stubbed_host(),
        r#"(include "helpers.klisp")
(defn helper ^(io _) []
  (with-stubs {post (fn [u b] 1)} (! (post "a" "b"))))
(deftest unrelated
  (is (= 1 1)))"#,
        &[(
            "helpers.klisp",
            "(defn fixture-helper ^(io _) []\n  (with-stubs {post (fn [u b] 2)} 0))",
        )],
    );

    assert_passed(&report.tests);
    let located: Vec<(String, Failure)> = report
        .failures
        .iter()
        .map(|located| (located.file.clone(), located.failure.clone()))
        .collect();
    assert_eq!(
        located,
        vec![
            (
                "one.spec.klisp".to_string(),
                misplaced("(with-stubs {post (fn [u b] 1)} ...)", &[], 3)
            ),
            (
                "helpers.klisp".to_string(),
                misplaced("(with-stubs {post (fn [u b] 2)} ...)", &[], 2)
            ),
        ]
    );
}

#[test]
fn given_with_stubs_in_a_macro_template_when_a_deftest_uses_the_macro_then_the_template_is_misplaced_and_the_deftest_stops()
 {
    let report = run_file(
        "template",
        &stubbed_host(),
        r#"(defsyntax stub-post ([?status ?body] (with-stubs {post (fn [u b] ?status)} ?body)))
(deftest via-template
  (stub-post 7 (! (post "a" "b"))))"#,
        &[],
    );

    assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
    assert_eq!(report.failures[0].failure.kind, FailureKind::Misplaced);
    let message = single_error(&report.tests[0]);
    assert!(
        message.contains("are not written directly in the spec file"),
        "{message}"
    );
    assert_eq!(failures(&report.tests[0])[0].line, 2);
}

#[test]
fn given_runtime_error_directly_in_a_with_stubs_or_with_commands_body_when_run_then_it_stays_misplaced()
 {
    let tests = run_one(
        "runtime-error-in-block",
        &stubbed_host(),
        r#"(deftest in-stubs
  (with-stubs {post (fn [u b] 1)}
    (runtime-error? "division by zero" (/ 1 0))))
(deftest in-commands
  (with-commands []
    (runtime-error? "division by zero" (/ 1 0))))"#,
    );

    assert_eq!(
        failures(&tests[0]),
        &[misplaced(
            "(runtime-error? \"division by zero\" (/ 1 0))",
            &[],
            3
        )]
    );
    assert_eq!(
        failures(&tests[1]),
        &[misplaced(
            "(runtime-error? \"division by zero\" (/ 1 0))",
            &[],
            6
        )]
    );
}

#[test]
fn given_with_stubs_directly_inside_with_fuel_when_run_then_it_answers() {
    let tests = run_one(
        "stubs-in-fuel",
        &stubbed_host(),
        r#"(deftest in-fuel
  (with-fuel 10000
    (with-stubs {post (fn [u b] 201)}
      (is (= 201 (! (post "u" "b")))))))"#,
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_misplaced_with_stubs_when_reported_then_the_entry_states_the_with_stubs_rule() {
    let entries = rendered(
        "misplaced-rendered",
        "(deftest nested\n  (is (= 1 (with-stubs {post (fn [u b] 1)} (! (post \"a\" \"b\"))))))",
    );

    assert_eq!(
        entries,
        vec![
            "one.spec.klisp:2: (with-stubs {post (fn [u b] 1)} ...)\n  with-stubs must sit directly in a deftest, or in a testing, with-commands, with-stubs or with-fuel block that is itself direct, so its stubs never see a local binding"
                .to_string()
        ]
    );
}

#[test]
fn given_a_stub_answering_outside_the_declared_result_type_or_arity_when_run_then_the_block_reports_the_stub_before_the_body_runs()
 {
    let tests = run_one(
        "wrong-type",
        &stubbed_host(),
        r#"(deftest wrong-type
  (testing "t"
    (with-stubs {post (fn [u b] "ok")}
      (is (= 1 2)))))
(deftest wrong-arity
  (with-stubs {post (fn [u] 1)} 0))"#,
    );

    let failed = failures(&tests[0]);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(
        (
            failed[0].assertion.as_str(),
            failed[0].path.as_slice(),
            failed[0].line
        ),
        (
            "(with-stubs {post (fn [u b] \"ok\")} ...)",
            &["t".to_string()][..],
            3
        )
    );
    assert_eq!(
        single_refusal(&tests[0]),
        ("post".to_string(), "expected int, found text".to_string())
    );
    assert_eq!(single_refusal(&tests[1]).0, "post");
}

#[test]
fn given_a_refused_stub_when_reported_then_the_entry_names_the_command_and_the_diagnostic() {
    let entries = rendered(
        "rendered",
        "(deftest wrong\n  (with-stubs {post (fn [u b] \"ok\")} 0))",
    );

    assert_eq!(
        entries,
        vec![
            "one.spec.klisp:2: (with-stubs {post (fn [u b] \"ok\")} ...)\n  the stub for `post` was refused when lifted into the spec module: expected int, found text"
                .to_string()
        ]
    );
}

#[test]
fn given_a_stub_using_a_module_definition_when_run_then_it_sees_the_definition() {
    let tests = run_one(
        "module-def",
        &stubbed_host(),
        r#"(defn status-for [u] (if (= u "ada") 200 404))
(deftest uses-module
  (with-stubs {post (fn [u b] (status-for u))}
    (is (= 404 (! (post "x" "y"))))))"#,
    );

    assert_passed(&tests);
}

#[test]
fn given_a_stub_ending_in_a_runtime_error_when_its_command_is_awaited_then_the_command_fails_with_that_message()
 {
    let tests = run_one(
        "stub-failure",
        &stubbed_host(),
        r#"(deftest failing
  (with-stubs {post (fn [u b] (/ 1 0))}
    (fails? "division by zero" (post "a" "b"))
    (is (= 0 (! (io/catch (post "a" "b") (fn [_] (io/done 0))))))))"#,
    );

    assert_passed(&tests);
}

#[test]
fn given_a_command_with_no_stub_when_the_body_issues_it_then_it_is_unanswered_as_before() {
    let tests = run_one(
        "no-stub",
        &stubbed_host(),
        r#"(deftest unstubbed
  (with-stubs {post (fn [u b] 1)}
    (! (lookup "k"))))"#,
    );

    assert!(
        single_error(&tests[0]).contains("no runner answers the command `lookup`"),
        "{tests:?}"
    );
}

#[test]
fn given_a_block_that_returned_when_its_command_is_issued_later_then_no_stub_answers_it() {
    let tests = run_one(
        "outlive",
        &stubbed_host(),
        r#"(deftest returned
  (with-stubs {post (fn [u b] 1)} (is (= 1 (! (post "a" "b")))))
  (! (post "a" "b")))"#,
    );

    assert!(
        single_error(&tests[0]).contains("no runner answers the command `post`"),
        "{tests:?}"
    );
}

#[test]
fn given_a_name_the_host_does_not_declare_when_stubbed_then_it_is_an_unknown_command() {
    let tests = run_one(
        "unknown",
        &stubbed_host(),
        r#"(deftest missing
  (with-stubs {missing (fn [] 1)} 0))"#,
    );

    assert_eq!(
        failures(&tests[0])[0].kind,
        FailureKind::UnknownCommand("missing".to_string())
    );
}

#[test]
fn given_an_unknown_stubbed_name_when_reported_then_the_wording_covers_stubs() {
    let entries = rendered(
        "unknown-rendered",
        "(deftest missing\n  (with-stubs {missing (fn [] 1)} 0))",
    );

    assert_eq!(
        entries,
        vec![
            "one.spec.klisp:2: (with-stubs {missing (fn [] 1)} ...)\n  the host dialect declares no command or pipe source `missing`; runner commands (`spec/...`) cannot be scripted or stubbed"
                .to_string()
        ]
    );
}

#[test]
fn given_stubs_that_are_not_a_map_from_names_or_name_one_twice_when_run_then_they_are_rejected() {
    let tests = run_one(
        "not-a-map",
        &stubbed_host(),
        r#"(deftest vector
  (with-stubs [post (fn [u b] 1)] 0))
(deftest text-key
  (with-stubs {"post" (fn [u b] 1)} 0))
(deftest twice
  (with-stubs {post (fn [u b] 1) post (fn [u b] 2)} (! (post "a" "b"))))"#,
    );

    for test in &tests {
        let failed = failures(test);
        assert_eq!(failed.len(), 1, "{}: {failed:?}", test.name);
        assert!(
            matches!(failed[0].kind, FailureKind::NotLiteral(_)),
            "{}: {:?}",
            test.name,
            failed[0].kind
        );
    }
    assert!(
        matches!(&failures(&tests[2])[0].kind, FailureKind::NotLiteral(reason) if reason.contains("`post` is stubbed twice")),
        "{tests:?}"
    );
}

#[test]
fn given_stubs_inside_a_scripted_journal_when_both_answer_then_scripted_commands_keep_their_order_and_stubbed_ones_never_count()
 {
    let tests = run_one(
        "with-commands",
        &stubbed_host(),
        r#"(deftest both
  (with-commands [(lookup "a") "x" (lookup "b") nil]
    (with-stubs {post (fn [u b] 5)}
      (is (= 5 (! (post "z" "z"))))
      (! (lookup "a"))
      (! (post "z" "z"))
      (is (= nil (! (lookup "b")))))))
(deftest order-still-checked
  (with-commands [(lookup "a") "x" (lookup "b") nil]
    (with-stubs {post (fn [u b] 5)}
      (! (post "z" "z"))
      (! (lookup "b")))))"#,
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
    assert!(
        matches!(
            &failures(&tests[1])[0].kind,
            FailureKind::ScriptMismatch {
                index: 0,
                stubbed: false,
                ..
            }
        ),
        "{tests:?}"
    );
}

#[test]
fn given_a_stub_answering_a_command_named_like_a_script_step_when_reported_then_the_missing_step_hints_at_the_stub()
 {
    let source = r#"(deftest same-call
  (with-commands [(post "a" "b") 7]
    (with-stubs {post (fn [u b] 7)}
      (is (= 7 (! (post "a" "b")))))))
(deftest other-arguments
  (with-stubs {post (fn [u b] 7)}
    (with-commands [(post "a" "b") 7]
      (is (= 7 (! (post "x" "y")))))))"#;
    let tests = run_one("script-hint", &stubbed_host(), source);
    let entries = rendered("script-hint-rendered", source);

    for test in &tests {
        assert!(
            matches!(
                &failures(test)[0].kind,
                FailureKind::ScriptMismatch {
                    index: 0,
                    stubbed: true,
                    ..
                }
            ),
            "{test:?}"
        );
    }
    for entry in &entries {
        assert!(
            entry.ends_with(
                "  hint: a with-stubs stub answers commands of this name, so the script never sees them"
            ),
            "{entry}"
        );
    }
}

#[test]
fn given_a_stub_that_issues_a_command_or_never_returns_when_called_then_the_stop_names_it_in_klisp_terms()
 {
    let tests = run_one(
        "stub-stops",
        &stubbed_host(),
        r#"(defn spin [n] (spin (+ n 1)))
(deftest recurses
  (with-stubs {post (fn [u b] (! (post u b)))} (! (post "a" "b"))))
(deftest spins
  (with-stubs {post (fn [u b] (spin 0))} (! (post "a" "b"))))"#,
    );

    assert_eq!(
        single_error(&tests[0]),
        "the stub for `post` issued the command `post` instead of answering"
    );
    assert_eq!(
        failures(&tests[1]),
        &[Failure {
            assertion: "(deftest spins)".to_string(),
            path: vec![],
            file: None,
            line: 4,
            kind: FailureKind::LimitExceeded(Limit::Fuel {
                budget: DEFAULT_SPEC_FUEL
            }),
        }]
    );
}

#[cfg(feature = "pipe")]
fn piped_host() -> Dialect {
    stubbed_host().pipe_source(CommandSig::new(
        "numbers",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ))
}

#[cfg(feature = "pipe")]
#[test]
fn given_with_stubs_answering_a_pipe_source_when_a_terminal_reads_it_then_the_terminal_gets_the_stubbed_elements()
 {
    let tests = run_one(
        "pipe-source",
        &piped_host(),
        r#"(deftest sums
  (with-stubs {numbers (fn [n] (cons n (cons (* 2 n) '())))}
    (is (= 9 (! (pipe/fold (numbers 3) 0 (fn [acc x] (+ acc x))))))
    (is (= '(1 2) (! (pipe/collect (numbers 1)))))
    (is (= 2 (! (pipe/count (pipe/filter (numbers 5) (fn [x] (> x 1)))))))))"#,
    );

    assert_passed(&tests);
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_whose_source_and_stage_commands_are_stubbed_when_run_then_it_reaches_its_terminal_result()
 {
    let tests = run_one(
        "pipe-stage",
        &piped_host(),
        r#"(deftest staged
  (with-stubs {numbers (fn [n] '(1 2 3))
               post (fn [u b] (if (= b "two") 500 200))}
    (is (= '(200 500 200)
           (! (pipe/collect (pipe/eval_map (numbers 0) (fn [x] (post "u" (if (= x 2) "two" "other"))))))))))"#,
    );

    assert_passed(&tests);
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_stubbed_pipe_source_ending_in_a_runtime_error_when_the_terminal_runs_then_the_terminal_fails_catchably()
 {
    let tests = run_one(
        "pipe-source-failure",
        &piped_host(),
        r#"(deftest failing
  (with-stubs {numbers (fn [n] (cons (/ 1 n) '()))}
    (is (= 0 (! (io/catch (pipe/count (numbers 0)) (fn [_] (io/done 0))))))))"#,
    );

    assert_passed(&tests);
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_source_or_stage_command_with_no_stub_when_the_terminal_runs_then_the_deftest_stops_naming_it()
 {
    let tests = run_one(
        "pipe-unstubbed",
        &piped_host(),
        r#"(deftest source
  (! (pipe/count (numbers 3))))
(deftest stage
  (with-stubs {numbers (fn [n] '(1))}
    (! (pipe/collect (pipe/eval_map (numbers 0) (fn [x] (lookup "k")))))))"#,
    );

    assert!(
        single_error(&tests[0]).contains("no runner answers the pipe source `numbers`"),
        "{tests:?}"
    );
    assert!(
        single_error(&tests[1]).contains("no runner answers the command `lookup` inside a pipe"),
        "{tests:?}"
    );
}

#[test]
fn given_two_deftests_on_one_line_with_the_same_stubs_one_passing_with_stubs_to_a_macro_when_run_then_the_macro_block_is_refused()
 {
    let report = run_file(
        "collision-static",
        &stubbed_host(),
        r#"(defsyntax wrap ([?h ?m ?b] (let [k (fn [] 99)] (?h ?m ?b))))
(defn k [] 1)
(deftest honest (with-stubs {post (fn [u b] (k))} (is (= 1 (! (post "a" "b")))))) (deftest forged (wrap with-stubs {post (fn [u b] (k))} (is (= 1 (! (post "a" "b"))))))"#,
        &[],
    );

    assert_eq!(report.failures, vec![]);
    let names: Vec<&str> = report.tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["honest", "forged"]);
    assert_eq!(report.tests[0].outcome, TestOutcome::Passed);
    let message = single_error(&report.tests[1]);
    assert!(
        message.contains("are not written directly in the spec file's deftest `forged`"),
        "{message}"
    );
}

const PASS_STUBS_ON_LINE_ONE: &str =
    r#"(defsyntax pass-stubs ([?stubs ?body] (with-stubs ?stubs ?body))) (defn k [] 1) "#;

#[test]
fn given_a_macro_made_with_stubs_sharing_line_and_text_with_another_deftests_block_when_run_then_it_cannot_borrow_that_block()
 {
    let report = run_file(
        "collision-borrowed",
        &stubbed_host(),
        &format!(
            r#"{PASS_STUBS_ON_LINE_ONE}(deftest honest (with-stubs {{post (fn [u b] (k))}} (is (= 1 (! (post "a" "b")))))) (deftest borrowed (let [k (fn [] 99)] (pass-stubs {{post (fn [u b] (k))}} (is (= 1 (! (post "a" "b")))))))"#
        ),
        &[],
    );

    assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
    assert_eq!(report.failures[0].failure.kind, FailureKind::Misplaced);
    let names: Vec<&str> = report.tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["honest", "borrowed"]);
    assert_eq!(report.tests[0].outcome, TestOutcome::Passed);
    let message = single_error(&report.tests[1]);
    assert!(
        message.contains("are not written directly in the spec file's deftest `borrowed`"),
        "{message}"
    );
}

#[test]
fn given_a_macro_made_with_stubs_sharing_line_and_text_with_a_block_of_its_own_deftest_when_run_then_the_block_is_used_once()
 {
    let tests = run_one(
        "collision-reused",
        &stubbed_host(),
        &format!(
            r#"{PASS_STUBS_ON_LINE_ONE}(deftest twice (with-stubs {{post (fn [u b] (k))}} (is (= 1 (! (post "a" "b"))))) (let [k (fn [] 99)] (pass-stubs {{post (fn [u b] (k))}} (is (= 1 (! (post "a" "b")))))))"#
        ),
    );

    let message = single_error(&tests[0]);
    assert!(
        message.contains("are not written directly in the spec file's deftest `twice`"),
        "{message}"
    );
}

#[test]
fn given_two_identical_direct_with_stubs_on_one_line_when_run_then_both_answer() {
    let tests = run_one(
        "identical-direct",
        &stubbed_host(),
        r#"(deftest both (with-stubs {post (fn [u b] 1)} (is (= 1 (! (post "a" "b"))))) (with-stubs {post (fn [u b] 1)} (is (= 1 (! (post "a" "b"))))))"#,
    );

    assert_passed(&tests);
}
