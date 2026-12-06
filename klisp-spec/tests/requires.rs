use std::fs;
use std::path::{Path, PathBuf};

use klisp::{BoundaryType, CommandSig, CommandType, Dialect};
use klisp_spec::{FileReport, Outcome, TestOutcome, run, trials};
use libtest_mimic::Arguments;

fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("requires")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn spec_dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = fresh_dir(name);
    for (path, text) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    dir
}

fn host() -> Dialect {
    let host = Dialect::new().with_standard_prelude();
    #[cfg(feature = "pipe")]
    let host = host.pipe_source(CommandSig::new(
        "numbers",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    host.command(CommandSig::new(
        "post",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Int),
    ))
}

fn run_one(name: &str, files: &[(&str, &str)]) -> FileReport {
    let report = run(&host(), spec_dir(name, files)).unwrap();
    assert_eq!(report.files.len(), 1);
    report.files[0].clone()
}

fn refusal(report: &FileReport) -> &str {
    match &report.outcome {
        Outcome::Refused(rendered) => rendered,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn quiet() -> Arguments {
    Arguments {
        test_threads: Some(1),
        quiet: true,
        ..Arguments::default()
    }
}

const PIPE_SPEC: &str = "; sums a stubbed pipe source\n(requires pipe)\n\n(deftest sums\n  (with-stubs {numbers (fn [n] (cons n (cons (* 2 n) '())))}\n    (is (= 9 (! (pipe/fold (numbers 3) 0 (fn [acc x] (+ acc x))))))))\n(deftest collects\n  (with-stubs {numbers (fn [n] '(1 2))}\n    (is (= '(1 2) (! (pipe/collect (numbers 0)))))))\n";

const PIPE_WITHOUT_REQUIRES: &str = "(deftest sums\n  (with-stubs {numbers (fn [n] '(1 2))}\n    (is (= 3 (! (pipe/fold (numbers 3) 0 (fn [acc x] (+ acc x))))))))\n";

#[cfg(not(feature = "pipe"))]
#[test]
fn given_a_file_that_requires_pipe_when_run_without_the_feature_then_it_is_skipped_with_each_written_deftest()
 {
    let report = run_one("skipped", &[("pipe/sums.spec.klisp", PIPE_SPEC)]);

    assert_eq!(report.outcome, Outcome::Skipped("pipe".to_string()));
    let tests: Vec<(&str, u32, &TestOutcome)> = report
        .tests
        .iter()
        .map(|test| (test.name.as_str(), test.line, &test.outcome))
        .collect();
    assert_eq!(
        tests,
        vec![
            ("sums", 4, &TestOutcome::Skipped),
            ("collects", 7, &TestOutcome::Skipped),
        ]
    );
    assert!(report.failures.is_empty(), "{:?}", report.failures);
}

#[cfg(not(feature = "pipe"))]
#[test]
fn given_a_file_that_requires_pipe_when_trials_run_without_the_feature_then_each_deftest_is_ignored_not_failed()
 {
    let dir = spec_dir("skipped-trials", &[("pipe/sums.spec.klisp", PIPE_SPEC)]);

    let built = trials(&host(), &dir).unwrap();
    let listed: Vec<(&str, bool)> = built
        .iter()
        .map(|trial| (trial.name(), trial.has_ignored_flag()))
        .collect();
    assert_eq!(
        listed,
        vec![
            ("pipe/sums.spec.klisp::sums", true),
            ("pipe/sums.spec.klisp::collects", true),
        ]
    );
    let entries = run(&host(), &dir).unwrap().entries();
    assert!(
        entries.iter().all(|entry| entry.failure.is_none()
            && entry.skipped.as_deref()
                == Some("(requires pipe): the runner was built without the `pipe` feature")),
        "{entries:?}"
    );

    let conclusion = libtest_mimic::run(&quiet(), built);
    assert_eq!(
        (
            conclusion.num_failed,
            conclusion.num_passed,
            conclusion.num_ignored
        ),
        (0, 0, 2)
    );
    let forced = libtest_mimic::run(
        &Arguments {
            include_ignored: true,
            ..quiet()
        },
        trials(&host(), &dir).unwrap(),
    );
    assert_eq!(
        (forced.num_failed, forced.num_passed, forced.num_ignored),
        (0, 0, 2)
    );
}

#[cfg(not(feature = "pipe"))]
#[test]
fn given_a_skipped_file_with_no_written_deftest_when_reported_then_one_ignored_entry_names_the_file()
 {
    let dir = spec_dir(
        "skipped-empty",
        &[("only.spec.klisp", "(requires pipe)\n(defn f [] 1)\n")],
    );

    let built = trials(&host(), &dir).unwrap();

    let listed: Vec<(&str, bool)> = built
        .iter()
        .map(|trial| (trial.name(), trial.has_ignored_flag()))
        .collect();
    assert_eq!(listed, vec![("only.spec.klisp", true)]);
}

#[cfg(not(feature = "pipe"))]
#[test]
fn given_a_file_using_pipes_without_requires_when_run_without_the_feature_then_it_fails() {
    let dir = spec_dir("unmarked", &[("sums.spec.klisp", PIPE_WITHOUT_REQUIRES)]);

    let report = run(&host(), &dir).unwrap();

    assert!(
        matches!(report.files[0].outcome, Outcome::Refused(_)),
        "{:?}",
        report.files[0].outcome
    );
    let conclusion = libtest_mimic::run(&quiet(), trials(&host(), &dir).unwrap());
    assert_eq!((conclusion.num_failed, conclusion.num_ignored), (1, 0));
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_file_that_requires_pipe_when_run_with_the_feature_then_its_deftests_run_at_their_written_lines()
 {
    let report = run_one("met", &[("pipe/sums.spec.klisp", PIPE_SPEC)]);

    assert_eq!(report.outcome, Outcome::Declared);
    let tests: Vec<(&str, u32, &TestOutcome)> = report
        .tests
        .iter()
        .map(|test| (test.name.as_str(), test.line, &test.outcome))
        .collect();
    assert_eq!(
        tests,
        vec![
            ("sums", 4, &TestOutcome::Passed),
            ("collects", 7, &TestOutcome::Passed),
        ]
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_file_that_requires_pipe_when_an_assertion_fails_with_the_feature_then_it_reports_its_written_line()
 {
    let report = run_one(
        "met-failing",
        &[(
            "one.spec.klisp",
            "(requires pipe) (deftest off\n  (with-stubs {numbers (fn [n] '(1))}\n    (is (= 2 (! (pipe/count (numbers 0)))))))\n",
        )],
    );

    assert_eq!(report.outcome, Outcome::Declared);
    let TestOutcome::Failed(failures) = &report.tests[0].outcome else {
        panic!("expected a failure, got {:?}", report.tests[0].outcome);
    };
    assert_eq!((report.tests[0].line, failures[0].line), (1, 3));
}

#[cfg(feature = "pipe")]
#[test]
fn given_pipe_files_with_and_without_requires_when_trials_run_with_the_feature_then_every_deftest_passes()
 {
    let dir = spec_dir(
        "met-trials",
        &[
            ("pipe/sums.spec.klisp", PIPE_SPEC),
            ("unmarked.spec.klisp", PIPE_WITHOUT_REQUIRES),
        ],
    );

    let built = trials(&host(), &dir).unwrap();
    assert!(built.iter().all(|trial| !trial.has_ignored_flag()));
    let conclusion = libtest_mimic::run(&quiet(), built);

    assert_eq!(
        (
            conclusion.num_failed,
            conclusion.num_passed,
            conclusion.num_ignored
        ),
        (0, 3, 0)
    );
}

#[test]
fn given_an_unknown_feature_name_when_run_then_the_file_is_refused_naming_the_known_features() {
    for (name, header) in [
        ("unknown-pipes", "(requires pipes)"),
        ("unknown-io", "(requires io)"),
        ("unknown-text", "(requires \"pipe\")"),
        ("unknown-none", "(requires)"),
        ("unknown-two", "(requires pipe pipe)"),
    ] {
        let source = format!("{header}\n(deftest t\n  (is (= 1 1)))\n");
        let report = run_one(name, &[("one.spec.klisp", &source)]);

        assert_eq!(
            refusal(&report),
            format!(
                "one.spec.klisp:1: {header}\n  requires takes one feature name the runner knows: pipe"
            ),
            "{header}"
        );
        assert!(report.tests.is_empty() && report.failures.is_empty());
    }
}

#[test]
fn given_requires_anywhere_but_the_first_form_when_run_then_the_file_is_refused_at_each_misplaced_one()
 {
    let report = run_one(
        "misplaced",
        &[
            (
                "one.spec.klisp",
                "(requires pipe)\n(include \"shared/helper.klisp\")\n(requires pipe)\n(deftest t\n  (testing \"inner\"\n    (requires pipe))\n  (is (= '(requires pipe) '(requires pipe))))\n",
            ),
            (
                "shared/helper.klisp",
                "\n(requires pipe)\n(defn helper [] 1)\n",
            ),
        ],
    );

    let misplaced = "  requires must be the first form of a spec file, written once, outside any deftest, macro or fixture";
    assert_eq!(
        refusal(&report),
        format!(
            "one.spec.klisp:3: (requires pipe)\n{misplaced}\n\none.spec.klisp:6: (requires pipe)\n{misplaced}\n\nshared/helper.klisp:2: (requires pipe)\n{misplaced}"
        )
    );
}

#[test]
fn given_requires_after_another_form_when_run_then_the_file_is_refused_on_every_build() {
    let report = run_one(
        "late",
        &[(
            "one.spec.klisp",
            "(defn f [] 1)\n(requires pipe)\n(deftest t\n  (is (= 1 (f))))\n",
        )],
    );

    assert!(
        refusal(&report).starts_with("one.spec.klisp:2: (requires pipe)\n  requires must be"),
        "{}",
        refusal(&report)
    );
    let entries = run(
        &host(),
        spec_dir(
            "late-entries",
            &[("one.spec.klisp", "(defn f [] 1)\n(requires pipe)\n")],
        ),
    )
    .unwrap()
    .entries();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].failure.is_some() && entries[0].skipped.is_none());
}
