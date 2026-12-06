use std::fs;
use std::path::{Path, PathBuf};

use klisp::Dialect;
use klisp_spec::{Coverage, Gap, coverage};

fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("coverage-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, rel: &str, source: &str) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}

fn checked(dir: &Path) -> Coverage {
    coverage(&Dialect::new().with_standard_prelude(), dir).unwrap()
}

fn is_uncovered(report: &Coverage, name: &str) -> bool {
    report
        .gaps
        .iter()
        .any(|gap| matches!(gap, Gap::Uncovered { name: gap_name, .. } if gap_name == name))
}

#[test]
fn given_a_standard_dialect_when_checked_then_builtins_special_forms_and_prelude_macros_are_names()
{
    let report = checked(&fresh_dir("names"));
    for name in [
        "car", "set/conj", "io/done", "if", "match", "deftype", "->", "if_let", "defn",
    ] {
        assert!(report.names.contains(name), "{name} missing");
    }
    assert_eq!(
        report.names.contains("pipe/map"),
        cfg!(feature = "pipe"),
        "pipe names follow the build"
    );
}

#[test]
fn given_no_spec_and_no_uncovered_file_when_checked_then_every_name_is_an_uncovered_gap() {
    let report = checked(&fresh_dir("empty"));
    assert!(!report.names.is_empty());
    assert!(report.covered.is_empty());
    assert_eq!(report.gaps.len(), report.names.len());
}

#[test]
fn given_a_spec_calling_a_builtin_when_checked_then_it_is_covered() {
    let dir = fresh_dir("covered");
    write(
        &dir,
        "lists.spec.klisp",
        "(deftest heads (is (= nil (car '()))))\n",
    );
    let report = checked(&dir);
    assert!(report.covered.contains("car"));
    assert!(!is_uncovered(&report, "car"));
}

#[test]
fn given_a_builtin_passed_as_a_value_when_checked_then_it_is_covered() {
    let dir = fresh_dir("value");
    write(
        &dir,
        "fold.spec.klisp",
        "(deftest sums (is (= 6 (fold + 0 '(1 2 3)))))\n",
    );
    assert!(checked(&dir).covered.contains("+"));
}

#[test]
fn given_a_builtin_only_in_a_comment_or_a_string_when_checked_then_it_stays_uncovered() {
    let dir = fresh_dir("comment");
    write(
        &dir,
        "text.spec.klisp",
        "; (car xs) is not called here\n(deftest t (is (= \"(cdr xs)\" \"(cdr xs)\")))\n",
    );
    let report = checked(&dir);
    assert!(!report.covered.contains("car"));
    assert!(!report.covered.contains("cdr"));
    assert!(is_uncovered(&report, "car"));
    assert!(is_uncovered(&report, "cdr"));
}

#[test]
fn given_a_builtin_inside_a_quoted_list_when_checked_then_it_counts_as_code() {
    let dir = fresh_dir("quoted");
    write(
        &dir,
        "quoted.spec.klisp",
        "(deftest t (is (= 1 (car '((+ 1 0) (car (reverse '(1 2))))))))\n",
    );
    let report = checked(&dir);
    assert!(report.covered.contains("car"));
    assert!(report.covered.contains("reverse"));
}

#[test]
fn given_a_builtin_written_in_an_included_fixture_when_checked_then_it_is_covered() {
    let dir = fresh_dir("fixture");
    write(
        &dir,
        "fixtures/lists.klisp",
        "(defn rev [xs] (reverse xs))\n",
    );
    write(
        &dir,
        "uses.spec.klisp",
        "(include \"fixtures/lists.klisp\")\n(deftest t (is (= '(2 1) (rev '(1 2)))))\n",
    );
    assert!(checked(&dir).covered.contains("reverse"));
}

#[test]
fn given_a_fixture_no_spec_includes_when_checked_then_its_names_do_not_count() {
    let dir = fresh_dir("orphan");
    write(
        &dir,
        "fixtures/lists.klisp",
        "(defn rev [xs] (reverse xs))\n",
    );
    assert!(!checked(&dir).covered.contains("reverse"));
}

#[test]
fn given_a_requires_pipe_spec_when_checked_then_its_names_count_on_every_build() {
    let dir = fresh_dir("requires");
    write(
        &dir,
        "piped.spec.klisp",
        "(requires pipe)\n(deftest t (is (= '(2 1) (reverse '(1 2)))))\n",
    );
    assert!(checked(&dir).covered.contains("reverse"));
}

#[test]
fn given_an_uncovered_file_listing_every_other_name_when_checked_then_there_is_no_gap() {
    let dir = fresh_dir("listed");
    write(
        &dir,
        "lists.spec.klisp",
        "(deftest heads (is (= nil (car '()))))\n",
    );
    let first = checked(&dir);
    let listed: String = first
        .names
        .difference(&first.covered)
        .map(|name| format!("{name} not yet specified\n"))
        .collect();
    write(&dir, "uncovered.txt", &format!("# name reason\n{listed}"));
    assert_eq!(checked(&dir).gaps, vec![]);
}

#[test]
fn given_the_uncovered_file_lists_a_covered_name_when_checked_then_the_stale_entry_is_a_gap() {
    let dir = fresh_dir("stale");
    write(
        &dir,
        "lists.spec.klisp",
        "(deftest heads (is (= nil (car '()))))\n",
    );
    write(&dir, "uncovered.txt", "car not yet migrated\n");
    let gaps: Vec<String> = checked(&dir).gaps.iter().map(ToString::to_string).collect();
    assert!(
        gaps.contains(
            &"uncovered.txt:1: `car` is listed but a spec writes it; remove the entry".to_string()
        ),
        "{gaps:?}"
    );
}
