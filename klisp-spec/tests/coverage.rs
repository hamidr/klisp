use std::process::ExitCode;

use klisp::Dialect;

fn main() -> ExitCode {
    let dir = std::env::var("KLISP_SPEC_DIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../specs").to_string());
    klisp_spec::coverage_harness(&Dialect::new().with_standard_prelude(), dir)
}
