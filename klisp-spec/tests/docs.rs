use std::process::ExitCode;

use klisp::Dialect;

fn main() -> ExitCode {
    let dir = std::env::var("KLISP_DOCS_DIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/guide").to_string());
    klisp_spec::docs_harness(&Dialect::new().with_standard_prelude(), dir)
}
