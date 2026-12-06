use std::fs;
use std::path::{Path, PathBuf};

use klisp::{BoundaryType, CommandSig, CommandType, Dialect};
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
        message.contains(
            "expected: refused with a diagnostic containing \"found text\"\n  actual: \""
        ),
        "{message}"
    );
}

#[test]
fn given_failing_runtime_error_assertions_when_reported_then_each_failure_says_how_the_call_ended()
{
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness-runtime-error");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("raises.spec.klisp"),
        "(deftest raises\n  (runtime-error? \"division by zero\" (+ 1 2))\n  (runtime-error? \"division by zero\" (/ 1 nope)))\n(deftest misplaced\n  (let [zero 0]\n    (runtime-error? \"division by zero\" (/ 1 zero))))\n(def helper (fn [x] (runtime-error? \"overflow\" (+ x 1))))",
    )
    .unwrap();

    let entries = run(&Dialect::new(), &dir).unwrap().entries();

    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "raises.spec.klisp",
            "raises.spec.klisp::raises",
            "raises.spec.klisp::misplaced",
        ]
    );
    let outside = entries[0].failure.as_deref().expect("a file-level failure");
    assert!(
        outside.contains("raises.spec.klisp:7: (runtime-error? \"overflow\" (+ x 1))\n  runtime-error? must sit directly in a deftest, testing or with-fuel block"),
        "{outside}"
    );
    let message = entries[1].failure.as_deref().expect("a failure message");
    assert!(
        message.contains("raises.spec.klisp:2: (runtime-error? \"division by zero\" (+ 1 2))\n  expected: a runtime error containing \"division by zero\"\n  actual: returned 3"),
        "{message}"
    );
    assert!(
        message.contains("raises.spec.klisp:3: (runtime-error? \"division by zero\" (/ 1 nope))\n  the expression does not declare as its own function in the spec module: "),
        "{message}"
    );
    assert!(message.contains("nope"), "{message}");
    let misplaced = entries[2].failure.as_deref().expect("a failure message");
    assert!(
        misplaced.contains("raises.spec.klisp:6: (runtime-error? \"division by zero\" (/ 1 zero))\n  runtime-error? must sit directly in a deftest, testing or with-fuel block"),
        "{misplaced}"
    );
}

#[test]
fn given_failing_fails_assertions_when_reported_then_each_failure_says_how_the_action_ended() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness-fails");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("fails.spec.klisp"),
        "(deftest fails\n  (fails? \"boom\" (io/done 1))\n  (fails? \"boom\" (io/fail \"bang\")))\n(deftest uncaught\n  (let [_ (! (io/fail \"deep\"))] unit))",
    )
    .unwrap();

    let entries = run(&Dialect::new(), &dir).unwrap().entries();

    let message = entries[0].failure.as_deref().expect("a failure message");
    assert!(
        message.contains("fails.spec.klisp:2: (fails? \"boom\" (io/done 1))\n  expected: a failure equal to \"boom\"\n  actual: the action succeeded"),
        "{message}"
    );
    assert!(
        message.contains("fails.spec.klisp:3: (fails? \"boom\" (io/fail \"bang\"))\n  expected: \"boom\"\n  actual: \"bang\""),
        "{message}"
    );
    let uncaught = entries[1].failure.as_deref().expect("a failure message");
    assert!(
        uncaught
            .contains("fails.spec.klisp:4: (deftest uncaught)\n  error: uncaught failure \"deep\""),
        "{uncaught}"
    );
}

#[test]
fn given_failing_scripted_journals_when_reported_then_each_failure_shows_the_index_and_both_commands()
 {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness-scripts");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("scripts.spec.klisp"),
        "(deftest reordered\n  (testing \"t\"\n    (with-commands [(post \"a\") 1 (post \"b\") 2]\n      (! (post \"b\")))))\n(deftest missing\n  (with-commands [(post \"a\") 1] 0))\n(deftest extra\n  (with-commands [] (! (post \"a\"))))\n(deftest unknown\n  (with-commands [(psot \"a\") 1] 0))\n(deftest typed\n  (with-commands [(post \"a\") \"one\"] 0))",
    )
    .unwrap();
    let dialect = Dialect::new().command(CommandSig::new(
        "post",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Int),
    ));

    let entries = run(&dialect, &dir).unwrap().entries();

    let rendered: Vec<&str> = entries
        .iter()
        .map(|entry| entry.failure.as_deref().expect("a failure message"))
        .collect();
    assert_eq!(
        rendered,
        vec![
            "scripts.spec.klisp:3: (with-commands [(post \"a\") 1 (post \"b\") 2] ...)\n  testing: t\n  index: 0\n  expected: (post \"a\")\n  actual: (post \"b\")",
            "scripts.spec.klisp:6: (with-commands [(post \"a\") 1] ...)\n  index: 0\n  expected: (post \"a\")\n  actual: the block ended without issuing it",
            "scripts.spec.klisp:8: (with-commands [] ...)\n  index: 0\n  expected: no further command\n  actual: (post \"a\")",
            "scripts.spec.klisp:10: (with-commands [(psot \"a\") 1] ...)\n  the host dialect declares no command or pipe source `psot`; runner commands (`spec/...`) cannot be scripted or stubbed",
            "scripts.spec.klisp:12: (with-commands [(post \"a\") \"one\"] ...)\n  index: 0\n  the answer \"one\" is not of the declared result type of (post \"a\")",
        ]
    );
}

#[test]
fn given_a_misplaced_runtime_error_in_a_fixture_when_reported_then_the_spec_entry_names_the_fixture_and_line()
 {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness-fixture-misplaced");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("shared")).unwrap();
    fs::write(
        dir.join("shared/helper.klisp"),
        "\n(def helper (fn [] (runtime-error? \"division by zero\" (/ 1 1))))\n",
    )
    .unwrap();
    fs::write(
        dir.join("uses.spec.klisp"),
        "(include \"shared/helper.klisp\")\n(deftest t\n  (is (= 1 (helper))))",
    )
    .unwrap();

    let entries = run(&Dialect::new(), &dir).unwrap().entries();

    assert_eq!(entries[0].name, "uses.spec.klisp");
    let message = entries[0].failure.as_deref().expect("a file-level failure");
    assert!(
        message.starts_with("shared/helper.klisp:2: (runtime-error? \"division by zero\" (/ 1 1))\n  runtime-error? must sit directly"),
        "{message}"
    );
    assert_eq!(entries[1].name, "uses.spec.klisp::t");
    assert_eq!(entries[1].failure, None);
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

#[test]
fn given_a_spec_file_with_no_deftests_when_reported_then_it_gets_a_visible_entry() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness-empty-spec");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("defs_only.spec.klisp"), "(def x (fn [] 1))\n").unwrap();

    let entries = run(&Dialect::new(), &dir).unwrap().entries();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "defs_only.spec.klisp");
    assert_eq!(entries[0].failure, None);
    assert_eq!(entries[0].skipped, None);
}

#[test]
fn given_includes_escaping_the_spec_dir_when_run_then_absolute_nested_and_symlink_escapes_are_refused()
 {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness-include-confinement");
    let _ = fs::remove_dir_all(&base);
    let specs = base.join("specs");
    fs::create_dir_all(specs.join("sub")).unwrap();
    let secret = base.join("secret.klisp");
    fs::write(&secret, "(def secret (fn [] 42))\n").unwrap();

    fs::write(
        specs.join("abs.spec.klisp"),
        format!(
            "(include \"{}\")\n(deftest t (is (= 42 (secret))))\n",
            secret.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    fs::write(
        specs.join("sub/helper.klisp"),
        "(include \"../secret.klisp\")\n",
    )
    .unwrap();
    fs::write(
        specs.join("nested.spec.klisp"),
        "(include \"sub/helper.klisp\")\n(deftest t (is (= 42 (secret))))\n",
    )
    .unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, specs.join("link.klisp")).unwrap();
        fs::write(
            specs.join("symlink_inc.spec.klisp"),
            "(include \"link.klisp\")\n(deftest t (is (= 42 (secret))))\n",
        )
        .unwrap();
        let outside_spec = base.join("outside.spec.klisp");
        fs::write(&outside_spec, "(deftest escaped (is true))\n").unwrap();
        std::os::unix::fs::symlink(&outside_spec, specs.join("outside.spec.klisp")).unwrap();
    }

    let report = run(&Dialect::new(), &specs).unwrap();
    let names: Vec<String> = report
        .files
        .iter()
        .map(|f| f.path.to_string_lossy().replace('\\', "/"))
        .collect();
    assert!(
        !names.iter().any(|n| n == "outside.spec.klisp"),
        "discovery must not follow symlinked spec files: {names:?}"
    );

    for name in ["abs.spec.klisp", "nested.spec.klisp"] {
        let entry = report
            .entries()
            .into_iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("expected refused entry for {name}"));
        assert!(
            entry.failure.is_some(),
            "{name} should be refused, got {entry:?}"
        );
    }

    #[cfg(unix)]
    {
        let entry = report
            .entries()
            .into_iter()
            .find(|e| e.name == "symlink_inc.spec.klisp")
            .expect("expected refused entry for symlink_inc.spec.klisp");
        assert!(
            entry.failure.is_some(),
            "symlink_inc.spec.klisp should be refused, got {entry:?}"
        );
    }
}

#[test]
fn given_trials_built_for_a_spec_dir_when_run_later_then_deftest_bodies_execute_lazily() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness-lazy-trials");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("probe.klisp"), "(def ok (fn [] 1))\n").unwrap();
    fs::write(
        dir.join("lazy.spec.klisp"),
        "(deftest checks-probe\n  (refused? \"not closed\" \"(include \\\"probe.klisp\\\")\"))\n",
    )
    .unwrap();

    let built = trials(&Dialect::new(), &dir).unwrap();
    assert_eq!(built.len(), 1);

    fs::write(dir.join("probe.klisp"), "(def broken (fn [] (\n").unwrap();

    let args = Arguments {
        test_threads: Some(1),
        quiet: true,
        ..Arguments::default()
    };
    let conclusion = libtest_mimic::run(&args, built);
    assert_eq!((conclusion.num_passed, conclusion.num_failed), (1, 0));
}
