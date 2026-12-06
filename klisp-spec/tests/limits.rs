use std::fs;
use std::path::{Path, PathBuf};

use klisp::{BoundaryType, CommandSig, CommandType, Dialect};
use klisp_spec::{
    DEFAULT_MEMORY_BYTES, DEFAULT_SPEC_FUEL, Failure, FailureKind, Limit, MAX_COMMANDS, Outcome,
    TestOutcome, TestReport, run,
};

const SPIN: &str = "(defn spin-to [n] (loop [i 0] (if (< i n) (recur (+ i 1)) i)))\n";

fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("limits")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_one(name: &str, source: &str) -> Vec<TestReport> {
    let dir = fresh_dir(name);
    fs::write(dir.join("one.spec.klisp"), source).unwrap();
    let report = run(&host(), &dir).unwrap();
    assert_eq!(report.files.len(), 1);
    assert_eq!(
        report.files[0].outcome,
        Outcome::Declared,
        "spec file was refused"
    );
    report.files[0].tests.clone()
}

fn host() -> Dialect {
    let text = CommandType::Scalar(BoundaryType::Text);
    Dialect::new()
        .with_standard_prelude()
        .command(CommandSig::new(
            "post",
            vec![text.clone(), text],
            CommandType::Scalar(BoundaryType::Int),
        ))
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

fn exceeded(assertion: &str, path: &[&str], line: u32, limit: Limit) -> Failure {
    Failure {
        assertion: assertion.to_string(),
        path: path.iter().map(|label| label.to_string()).collect(),
        file: None,
        line,
        kind: FailureKind::LimitExceeded(limit),
    }
}

#[test]
fn given_an_infinite_loop_in_a_deftest_when_run_then_it_stops_with_a_fuel_failure_naming_the_deftest_budget()
 {
    let tests = run_one(
        "infinite-loop",
        "(defn forever [i] (if (< i 0) i (forever (+ i 1))))\n(deftest loops\n  (testing \"forever\"\n    (is (= 0 (forever 0)))))",
    );

    assert_eq!(
        failures(&tests[0]),
        &[exceeded(
            "(deftest loops)",
            &["forever"],
            2,
            Limit::Fuel {
                budget: DEFAULT_SPEC_FUEL
            }
        )]
    );
}

#[test]
fn given_a_memory_blow_up_in_a_deftest_when_run_then_it_stops_with_a_memory_failure() {
    let key = "k".repeat(4_000);
    let tests = run_one(
        "memory-blow-up",
        &format!(
            "(defn hog [n acc] (if (= n 0) n (hog (- n 1) (cons {{:{key} n}} acc))))\n(deftest hogs\n  (is (= 0 (hog 100000 '()))))"
        ),
    );

    assert_eq!(
        failures(&tests[0]),
        &[exceeded(
            "(deftest hogs)",
            &[],
            2,
            Limit::Memory {
                bytes: DEFAULT_MEMORY_BYTES
            }
        )]
    );
}

#[test]
fn given_with_fuel_lower_than_a_loop_needs_when_run_then_the_deftest_fails_naming_the_with_fuel_while_the_default_budget_fits_it()
 {
    let tests = run_one(
        "with-fuel-lowers",
        &format!(
            "{SPIN}(deftest unbounded\n  (is (= 20000 (spin-to 20000))))\n(deftest lowered\n  (with-fuel 1000\n    (is (= 20000 (spin-to 20000)))))"
        ),
    );

    assert_eq!(tests[0].outcome, TestOutcome::Passed);
    assert_eq!(
        failures(&tests[1]),
        &[exceeded(
            "(with-fuel 1000 ...)",
            &[],
            5,
            Limit::Fuel { budget: 1000 }
        )]
    );
}

#[test]
fn given_with_fuel_large_enough_for_its_body_when_run_then_the_body_passes_and_the_deftest_goes_on()
{
    let tests = run_one(
        "with-fuel-suffices",
        &format!(
            "{SPIN}(deftest fits\n  (with-fuel 1000\n    (is (= 10 (spin-to 10))))\n  (testing \"after the block the deftest budget is back\"\n    (is (= 20000 (spin-to 20000)))))"
        ),
    );

    assert_passed(&tests);
}

#[test]
fn given_a_stub_that_burns_fuel_when_called_many_times_then_its_calls_exhaust_the_deftest_budget() {
    let tests = run_one(
        "stub-charged",
        &format!(
            "{SPIN}(def post-many (fn ^(io int) [n] (if (= n 0) 0 (let [_ (! (post \"a\" \"b\"))] (! (post-many (- n 1)))))))\n(deftest burns\n  (with-stubs {{post (fn [u b] (spin-to 60000))}}\n    (is (= 0 (! (post-many 40))))))"
        ),
    );

    assert_eq!(
        failures(&tests[0]),
        &[exceeded(
            "(deftest burns)",
            &[],
            3,
            Limit::Fuel {
                budget: DEFAULT_SPEC_FUEL
            }
        )]
    );
}

#[test]
fn given_a_stub_inside_with_fuel_when_it_burns_more_than_the_block_allows_then_the_with_fuel_is_named()
 {
    let tests = run_one(
        "stub-in-with-fuel",
        &format!(
            "{SPIN}(deftest burns\n  (with-stubs {{post (fn [u b] (spin-to 5000))}}\n    (with-fuel 2000\n      (is (= 5000 (! (post \"a\" \"b\")))))))"
        ),
    );

    assert_eq!(
        failures(&tests[0]),
        &[exceeded(
            "(with-fuel 2000 ...)",
            &[],
            4,
            Limit::Fuel { budget: 2000 }
        )]
    );
}

#[test]
fn given_a_non_literal_or_non_positive_fuel_when_with_fuel_runs_then_it_is_rejected_before_the_body()
 {
    let tests = run_one(
        "with-fuel-literal",
        "(deftest named\n  (with-fuel (+ 50 50)\n    (is (= 1 1))))\n(deftest zero\n  (with-fuel 0\n    (is (= 1 1))))\n(deftest text\n  (with-fuel \"100\"\n    (is (= 1 1))))",
    );

    for (test, line) in tests.iter().zip([2, 5, 8]) {
        let failed = failures(test);
        assert_eq!(failed.len(), 1, "{}: {failed:?}", test.name);
        assert_eq!(failed[0].line, line, "{}", test.name);
        assert!(
            matches!(&failed[0].kind, FailureKind::NotLiteral(_)),
            "{}: {:?}",
            test.name,
            failed[0].kind
        );
    }
}

#[test]
fn given_with_fuel_above_its_enclosing_budget_when_run_then_it_is_rejected_since_it_would_not_lower_it()
 {
    let tests = run_one(
        "with-fuel-raises",
        &format!(
            "(deftest outer\n  (with-fuel {}\n    (is (= 1 1))))\n(deftest nested\n  (with-fuel 500\n    (with-fuel 600\n      (is (= 1 1)))))",
            DEFAULT_SPEC_FUEL + 1
        ),
    );

    for (test, line) in tests.iter().zip([2, 6]) {
        let failed = failures(test);
        assert_eq!(failed.len(), 1, "{}: {failed:?}", test.name);
        assert_eq!(failed[0].line, line, "{}", test.name);
        assert!(
            matches!(&failed[0].kind, FailureKind::Error(message) if message.contains("would not lower")),
            "{}: {:?}",
            test.name,
            failed[0].kind
        );
    }
}

#[test]
fn given_runtime_error_directly_in_with_fuel_when_the_lift_runs_out_of_that_budget_then_out_of_fuel_matches_as_text()
 {
    let tests = run_one(
        "runtime-error-fuel",
        &format!(
            "{SPIN}(deftest limits\n  (with-fuel 1000\n    (runtime-error? \"out of fuel\" (spin-to 100000))\n    (testing \"the body still has its budget after the lift\"\n      (is (= 10 (spin-to 10))))))"
        ),
    );

    assert_passed(&tests);
}

#[test]
fn given_runtime_error_in_with_fuel_whose_text_contains_out_of_fuel_when_the_lift_runs_that_budget_out_then_it_passes()
 {
    let tests = run_one(
        "runtime-error-fuel-named",
        &format!(
            "{SPIN}(deftest prefix\n  (with-fuel 1000\n    (runtime-error? \"out of fuel\" (spin-to 100000))))\n(deftest full\n  (with-fuel 1000\n    (runtime-error? \"out of fuel: the budget of 1000 ran out\" (spin-to 100000))))"
        ),
    );

    assert_passed(&tests);
}

#[test]
fn given_runtime_error_in_with_fuel_whose_text_lacks_out_of_fuel_when_the_lift_runs_that_budget_out_then_it_fails_as_no_runtime_error_and_the_deftest_goes_on()
 {
    let tests = run_one(
        "runtime-error-fuel-unnamed",
        &format!(
            "{SPIN}(deftest of\n  (with-fuel 1000\n    (runtime-error? \"of\" (spin-to 100000))\n    (is (= 10 (spin-to 10))))\n  (is (= 1 2)))\n(deftest budget\n  (with-fuel 1000\n    (runtime-error? \"budget\" (spin-to 100000))))"
        ),
    );

    for (test, (expected, line)) in tests.iter().zip([("of", 4), ("budget", 9)]) {
        let failed = &failures(test)[0];
        assert_eq!(
            (failed.assertion.as_str(), failed.line),
            (
                format!("(runtime-error? \"{expected}\" (spin-to 100000))").as_str(),
                line
            ),
            "{}",
            test.name
        );
        assert!(
            matches!(
                &failed.kind,
                FailureKind::NoRuntimeError { expected: text, actual, .. }
                    if text == expected
                        && actual == "stopped with out of fuel: the budget of 1000 ran out"
            ),
            "{}: {:?}",
            test.name,
            failed.kind
        );
    }
    assert_eq!(failures(&tests[0]).len(), 2, "{:?}", failures(&tests[0]));
    assert_eq!(failures(&tests[0])[1].line, 6);
}

#[test]
fn given_runtime_error_in_a_with_fuel_as_large_as_the_deftest_budget_when_the_lift_runs_the_deftest_budget_out_then_the_deftest_stops()
 {
    let tests = run_one(
        "runtime-error-fuel-deftest-owns",
        &format!(
            "(defn forever [i] (if (< i 0) i (forever (+ i 1))))\n(deftest limits\n  (with-fuel {DEFAULT_SPEC_FUEL}\n    (runtime-error? \"out of fuel\" (forever 0))))"
        ),
    );

    assert_eq!(
        failures(&tests[0]),
        &[exceeded(
            "(deftest limits)",
            &[],
            2,
            Limit::Fuel {
                budget: DEFAULT_SPEC_FUEL
            }
        )]
    );
}

#[test]
fn given_with_stubs_directly_inside_a_direct_with_fuel_when_run_then_its_stub_answers() {
    let tests = run_one(
        "stubs-in-with-fuel",
        "(deftest stubbed\n  (with-fuel 1000\n    (with-stubs {post (fn [u b] 7)}\n      (is (= 7 (! (post \"a\" \"b\")))))))",
    );

    assert_passed(&tests);
}

#[test]
fn given_runtime_error_whose_lift_exhausts_the_deftest_budget_when_run_then_the_deftest_stops_instead_of_passing()
 {
    let tests = run_one(
        "runtime-error-deftest-fuel",
        "(defn forever [i] (if (< i 0) i (forever (+ i 1))))\n(deftest limits\n  (runtime-error? \"out of fuel\" (forever 0)))",
    );

    assert_eq!(
        failures(&tests[0]),
        &[exceeded(
            "(deftest limits)",
            &[],
            2,
            Limit::Fuel {
                budget: DEFAULT_SPEC_FUEL
            }
        )]
    );
}

#[test]
fn given_with_fuel_inside_a_let_or_left_by_a_caught_failure_when_the_block_ends_then_the_deftest_budget_is_restored()
 {
    let tests = run_one(
        "with-fuel-restored",
        &format!(
            "{SPIN}(deftest in-let\n  (let [x (with-fuel 500 (spin-to 10))]\n    (is (= 10 x)))\n  (is (= 20000 (spin-to 20000))))\n(deftest caught\n  (fails? \"boom\" (io/then (io/done 0) (fn [_] (with-fuel 500 (! (io/fail \"boom\"))))))\n  (is (= 20000 (spin-to 20000))))"
        ),
    );

    assert_passed(&tests);
}

#[test]
fn given_runtime_error_in_with_fuel_under_a_let_when_run_then_it_is_misplaced() {
    let tests = run_one(
        "with-fuel-misplaced",
        "(deftest nested\n  (let [x 1]\n    (with-fuel 500\n      (runtime-error? \"division by zero\" (/ x 0)))))",
    );

    let failed = failures(&tests[0]);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].kind, FailureKind::Misplaced);
    assert_eq!(failed[0].line, 4);
}

#[test]
fn given_more_commands_than_the_cap_of_8192_when_run_then_the_deftest_stops_naming_the_command_cap()
{
    let tests = run_one(
        "command-cap",
        "(defn post-many [n] (if (= n 0) (io/done 0) (io/then (post \"a\" \"b\") (fn [_] (post-many (- n 1))))))\n(deftest floods\n  (with-stubs {post (fn [u b] 1)}\n    (is (= 0 (! (post-many 8193))))))",
    );

    assert_eq!(MAX_COMMANDS, 8_192);
    assert_eq!(
        failures(&tests[0]),
        &[exceeded(
            "(deftest floods)",
            &[],
            2,
            Limit::Commands { max: 8_192 }
        )]
    );
}

#[test]
fn given_more_commands_than_the_old_cap_of_2048_but_fewer_than_the_cap_when_run_then_the_deftest_passes()
 {
    let tests = run_one(
        "command-cap-raised",
        "(defn post-many [n] (if (= n 0) (io/done 0) (io/then (post \"a\" \"b\") (fn [_] (post-many (- n 1))))))\n(deftest floods\n  (with-stubs {post (fn [u b] 1)}\n    (is (= 0 (! (post-many 4096))))))",
    );

    assert_passed(&tests);
}

#[cfg(feature = "pipe")]
fn run_piped(name: &str, source: &str) -> Vec<TestReport> {
    let dir = fresh_dir(name);
    fs::write(dir.join("one.spec.klisp"), source).unwrap();
    let host = host().pipe_source(CommandSig::new(
        "numbers",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let report = run(&host, &dir).unwrap();
    assert_eq!(
        report.files[0].outcome,
        Outcome::Declared,
        "spec file was refused"
    );
    report.files[0].tests.clone()
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_source_stub_inside_with_fuel_when_it_burns_more_than_the_block_allows_then_the_with_fuel_is_named()
 {
    let tests = run_piped(
        "pipe-stub-charged",
        &format!(
            "{SPIN}(deftest sums\n  (with-stubs {{numbers (fn [n] (cons (spin-to 5000) '()))}}\n    (with-fuel 2000\n      (is (= '(5000) (! (pipe/collect (numbers 1))))))))"
        ),
    );

    assert_eq!(
        failures(&tests[0]),
        &[exceeded(
            "(with-fuel 2000 ...)",
            &[],
            4,
            Limit::Fuel { budget: 2000 }
        )]
    );
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_stage_callback_that_never_ends_when_the_terminal_runs_then_the_pipe_limit_fails_the_terminal_catchably()
 {
    let tests = run_piped(
        "pipe-limit-catchable",
        "(defn forever [i] (if (< i 0) i (forever (+ i 1))))\n(deftest stage\n  (with-stubs {numbers (fn [n] (cons n '()))}\n    (fails? \"pipe budget exceeded: max_total_fuel\"\n            (pipe/collect (pipe/map (numbers 1) (fn [x] (forever x)))))))",
    );

    assert_passed(&tests);
}

#[cfg(feature = "pipe")]
#[test]
fn given_a_pipe_stage_inside_with_fuel_when_it_exceeds_the_block_budget_then_the_terminal_fails() {
    let tests = run_piped(
        "pipe-stage-with-fuel",
        &format!(
            "{SPIN}(deftest stage-fuel\n  (with-stubs {{numbers (fn [n] (cons n '()))}}\n    (with-fuel 200\n      (fails? \"pipe budget exceeded: max_total_fuel\"\n              (pipe/collect (pipe/map (numbers 1) (fn [x] (+ x (spin-to 500)))))))))"
        ),
    );

    assert_passed(&tests);
}
