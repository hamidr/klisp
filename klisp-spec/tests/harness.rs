use std::fs;
use std::path::{Path, PathBuf};

use klisp::Dialect;
use klisp_spec::{run, trials};
use libtest_mimic::Arguments;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/harness")
}

#[test]
fn given_a_spec_directory_when_trials_are_built_then_each_deftest_is_one_file_double_colon_name_entry()
 {
    let names: Vec<String> = trials(&Dialect::new(), fixture())
        .unwrap()
        .iter()
        .map(|trial| trial.name().to_string())
        .collect();

    assert_eq!(
        names,
        vec![
            "math/seeded.spec.klisp::doubles",
            "math/seeded.spec.klisp::seeded-failure",
            "top.spec.klisp::holds",
        ]
    );
}

#[test]
fn given_a_seeded_failing_spec_when_reported_then_the_failure_shows_file_line_testing_path_and_values()
 {
    let report = run(&Dialect::new(), fixture()).unwrap();
    let entries = report.entries();

    let failing = entries
        .iter()
        .find(|entry| entry.name == "math/seeded.spec.klisp::seeded-failure")
        .expect("seeded failure entry");
    let message = failing.failure.as_deref().expect("a failure message");
    assert!(message.contains("math/seeded.spec.klisp:9"), "{message}");
    assert!(message.contains("twice > of two"), "{message}");
    assert!(message.contains("(is (= 5 (twice 2)))"), "{message}");
    assert!(message.contains("expected: 5"), "{message}");
    assert!(message.contains("actual: 4"), "{message}");
    let passing = entries
        .iter()
        .find(|entry| entry.name == "math/seeded.spec.klisp::doubles")
        .expect("passing entry");
    assert_eq!(passing.failure, None);
}

#[test]
fn given_a_name_filter_when_the_trials_run_then_only_the_matching_deftest_runs() {
    let args = Arguments {
        filter: Some("seeded.spec.klisp::doubles".to_string()),
        test_threads: Some(1),
        quiet: true,
        ..Arguments::default()
    };

    let conclusion = libtest_mimic::run(&args, trials(&Dialect::new(), fixture()).unwrap());

    assert_eq!(
        (
            conclusion.num_failed,
            conclusion.num_passed,
            conclusion.num_filtered_out
        ),
        (0, 1, 2)
    );
}

#[test]
fn given_failing_signature_and_refused_assertions_when_reported_then_each_failure_says_what_differed()
 {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness-assertions");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("checks.spec.klisp"),
        "(deftest checks\n  (signature? \"(int) -> int\" missing)\n  (refused? \"found text\" \"(def ok (fn [] 1))\")\n  (refused? \"found text\" \"(def ok (fn [] (\"))",
    )
    .unwrap();

    let entries = run(&Dialect::new(), &dir).unwrap().entries();

    let message = entries[0].failure.as_deref().expect("a failure message");
    assert!(
        message.contains("checks.spec.klisp:2: (signature? \"(int) -> int\" missing)"),
        "{message}"
    );
    assert!(
        message.contains("no public boundary-typed function `missing`"),
        "{message}"
    );
    assert!(
        message.contains("checks.spec.klisp:3: (refused?"),
        "{message}"
    );
    assert!(
        message.contains("expected: refused with a diagnostic containing \"found text\"\n  actual: the source declared"),
        "{message}"
    );
    assert!(
        message.contains("checks.spec.klisp:4: (refused?"),
        "{message}"
    );
    assert!(
        message.contains("expected: \"found text\"\n  actual: \""),
        "{message}"
    );
}

#[test]
fn given_a_refused_spec_file_when_reported_then_it_is_one_failing_entry_named_by_its_path() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness-refused");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("bad.spec.klisp"), "(def broken (fn [x] (+ x 1))").unwrap();

    let entries = run(&Dialect::new(), &dir).unwrap().entries();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "bad.spec.klisp");
    let message = entries[0].failure.as_deref().expect("a failure message");
    assert!(message.contains("bad.spec.klisp"), "{message}");
}
