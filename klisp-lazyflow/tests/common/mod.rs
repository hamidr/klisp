//! Runs one ignored test of the current test binary in a child process.
//!
//! A stack overflow aborts the whole process, so the cap tests run each case
//! that might overflow in a child: they re-invoke this binary on an ignored
//! test with `--exact --ignored` and read the exit status and output.

#![allow(dead_code)]

use std::process::{Command, ExitStatus};

/// The exit status and output of an ignored test run in a child process.
pub struct ChildRun {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

impl ChildRun {
    /// True when the child exited cleanly after running exactly one test.
    pub fn passed(&self) -> bool {
        self.status.success() && self.stdout.contains("1 passed")
    }

    /// True when the child aborted on a stack overflow.
    pub fn overflowed_its_stack(&self) -> bool {
        self.stderr.contains("has overflowed its stack")
    }
}

/// Re-invokes the current test binary on the ignored test `test`, with `envs`
/// set in the child's environment.
pub fn run_ignored_test(test: &str, envs: &[(&str, &str)]) -> ChildRun {
    let exe = std::env::current_exe().expect("test binary path");
    let output = Command::new(exe)
        .args([test, "--exact", "--ignored", "--nocapture"])
        .envs(envs.iter().copied())
        .output()
        .expect("run child test");
    ChildRun {
        status: output.status,
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Runs the ignored test `child_test` in a child process and fails unless it
/// ran and passed, naming a stack overflow when the child aborted on one.
pub fn assert_child_passes(child_test: &str) {
    let run = run_ignored_test(child_test, &[]);
    assert!(
        !run.overflowed_its_stack(),
        "{child_test} overflowed its stack ({}):\n{}",
        run.status,
        run.stderr
    );
    assert!(
        run.passed(),
        "child ended with {}:\n{}",
        run.status,
        run.stderr
    );
}
