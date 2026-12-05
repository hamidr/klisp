use std::fs;
use std::path::{Path, PathBuf};

use klisp::Dialect;
use klisp_spec::{Outcome, TestOutcome, run};

fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, rel: &str, source: &str) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}

#[test]
fn given_one_valid_spec_file_when_run_then_it_is_reported_declared() {
    let dir = fresh_dir("valid");
    write(&dir, "math.spec.klisp", "(def inc1 (fn [x] (+ x 1)))");

    let report = run(&Dialect::new(), &dir).unwrap();

    assert_eq!(report.files.len(), 1);
    assert_eq!(report.files[0].path, PathBuf::from("math.spec.klisp"));
    assert_eq!(report.files[0].outcome, Outcome::Declared);
}

#[test]
fn given_a_malformed_spec_file_when_run_then_its_rendered_diagnostic_is_reported() {
    let dir = fresh_dir("malformed");
    let source = "(def broken (fn [x] (+ x 1))";
    write(&dir, "broken.spec.klisp", source);
    let expected = klisp::declare_module(&Dialect::new(), "broken.spec.klisp", source)
        .unwrap_err()
        .render("broken.spec.klisp", source);

    let report = run(&Dialect::new(), &dir).unwrap();

    assert_eq!(report.files.len(), 1);
    assert_eq!(report.files[0].outcome, Outcome::Refused(expected));
}

#[test]
fn given_files_without_the_spec_suffix_when_run_then_they_are_ignored() {
    let dir = fresh_dir("ignored");
    write(&dir, "plain.klisp", "(def f (fn [x] x))");
    write(&dir, "notes.txt", "not klisp");
    write(&dir, "spec.klisp", "(def g (fn [x] x))");
    write(&dir, "kept.spec.klisp", "(def h (fn [x] x))");

    let report = run(&Dialect::new(), &dir).unwrap();

    let paths: Vec<_> = report.files.iter().map(|f| f.path.clone()).collect();
    assert_eq!(paths, vec![PathBuf::from("kept.spec.klisp")]);
}

#[test]
fn given_spec_files_in_nested_directories_when_run_then_all_are_found_in_sorted_order() {
    let dir = fresh_dir("nested");
    write(&dir, "z.spec.klisp", "(def z (fn [x] x))");
    write(&dir, "b/deep/c.spec.klisp", "(def c (fn [x] x))");
    write(&dir, "a.spec.klisp", "(def a (fn [x] x))");
    write(&dir, "b/a.spec.klisp", "(def ba (fn [x] x))");

    let report = run(&Dialect::new(), &dir).unwrap();

    let paths: Vec<_> = report.files.iter().map(|f| f.path.clone()).collect();
    assert_eq!(
        paths,
        vec![
            PathBuf::from("a.spec.klisp"),
            PathBuf::from("b/a.spec.klisp"),
            PathBuf::from("b/deep/c.spec.klisp"),
            PathBuf::from("z.spec.klisp"),
        ]
    );
    assert!(report.files.iter().all(|f| f.outcome == Outcome::Declared));
}

#[test]
fn given_a_spec_using_prelude_macros_when_run_with_the_standard_prelude_then_it_declares() {
    let dir = fresh_dir("prelude");
    write(&dir, "fixtures.spec.klisp", "(defn inc1 [x] (+ x 1))");

    let bare = run(&Dialect::new(), &dir).unwrap();
    let standard = run(&Dialect::new().with_standard_prelude(), &dir).unwrap();

    assert!(matches!(bare.files[0].outcome, Outcome::Refused(_)));
    assert_eq!(standard.files[0].outcome, Outcome::Declared);
}

#[test]
fn given_a_refused_nested_spec_when_run_then_the_diagnostic_names_its_relative_path() {
    let dir = fresh_dir("nested-refused");
    write(&dir, "io/bad.spec.klisp", "(def broken (fn [x] (+ x 1))");

    let report = run(&Dialect::new(), &dir).unwrap();

    let Outcome::Refused(rendered) = &report.files[0].outcome else {
        panic!("expected a refusal, got {:?}", report.files[0].outcome);
    };
    assert!(rendered.starts_with("fn io/bad.spec.klisp"), "{rendered}");
}

#[test]
fn given_a_spec_including_a_fixture_inside_the_spec_dir_when_run_then_it_declares_and_passes() {
    let dir = fresh_dir("include-inside");
    write(&dir, "shared/numbers.klisp", "(def twice (fn [x] (* 2 x)))");
    write(
        &dir,
        "math/double.spec.klisp",
        "(include \"shared/numbers.klisp\")\n(deftest doubles\n  (is (= 6 (twice 3))))",
    );

    let report = run(&Dialect::new(), &dir).unwrap();

    assert_eq!(
        report.files.len(),
        1,
        "a fixture file must not run as a spec"
    );
    assert_eq!(report.files[0].outcome, Outcome::Declared);
    assert_eq!(report.files[0].tests[0].outcome, TestOutcome::Passed);
}

#[test]
fn given_a_spec_including_a_path_outside_the_spec_dir_when_run_then_it_is_refused() {
    let root = fresh_dir("include-outside");
    write(&root, "secret.klisp", "(def leaked (fn [x] x))");
    let dir = root.join("specs");
    write(
        &dir,
        "escape.spec.klisp",
        "(include \"../secret.klisp\")\n(deftest leaks\n  (is (= 1 (leaked 1))))",
    );

    let report = run(&Dialect::new(), &dir).unwrap();

    let Outcome::Refused(rendered) = &report.files[0].outcome else {
        panic!("expected a refusal, got {:?}", report.files[0].outcome);
    };
    assert!(rendered.contains("escapes root directory"), "{rendered}");
}

#[test]
fn given_a_missing_directory_when_run_then_an_io_error_is_returned() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("does-not-exist");
    let _ = fs::remove_dir_all(&dir);

    assert!(run(&Dialect::new(), &dir).is_err());
}
