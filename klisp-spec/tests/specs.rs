use std::process::ExitCode;

use klisp::{BoundaryType, CommandSig, CommandType, Dialect};

fn main() -> ExitCode {
    let dir = std::env::var("KLISP_SPEC_DIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../specs").to_string());
    klisp_spec::harness(&spec_host(), dir)
}

fn spec_host() -> Dialect {
    let text = CommandType::Scalar(BoundaryType::Text);
    Dialect::new()
        .with_standard_prelude()
        .command(CommandSig::new(
            "post",
            vec![text.clone(), text.clone()],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "lookup",
            vec![text],
            CommandType::Option(BoundaryType::Text),
        ))
}
