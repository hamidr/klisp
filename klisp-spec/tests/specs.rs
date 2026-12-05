use std::process::ExitCode;

use klisp::Dialect;

fn main() -> ExitCode {
    klisp_spec::harness(
        &Dialect::new().with_standard_prelude(),
        concat!(env!("CARGO_MANIFEST_DIR"), "/../specs"),
    )
}
