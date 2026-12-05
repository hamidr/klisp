use std::process::ExitCode;

use klisp::{BoundaryType, CommandSig, CommandType, Dialect};
use libtest_mimic::{Arguments, Trial};

fn main() -> ExitCode {
    let dir = std::env::var("KLISP_SPEC_DIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../specs").to_string());
    match klisp_spec::trials(&spec_host(), &dir) {
        Ok(trials) => libtest_mimic::run(&Arguments::from_args(), gated(trials)).exit_code(),
        Err(error) => {
            eprintln!("cannot read spec directory `{dir}`: {error}");
            ExitCode::FAILURE
        }
    }
}

// TODO: drop this gate once `(requires pipe)` (ADR-023 T10) reports pipe specs as skipped.
fn gated(trials: Vec<Trial>) -> Vec<Trial> {
    trials
        .into_iter()
        .map(|trial| {
            let pipe_only = cfg!(not(feature = "pipe")) && trial.name().starts_with("pipe/");
            trial.with_ignored_flag(pipe_only)
        })
        .collect()
}

fn spec_host() -> Dialect {
    let text = CommandType::Scalar(BoundaryType::Text);
    let host = Dialect::new()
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
        ));
    #[cfg(feature = "pipe")]
    let host = host.pipe_source(CommandSig::new(
        "numbers",
        vec![CommandType::Scalar(BoundaryType::Int)],
        CommandType::Scalar(BoundaryType::Int),
    ));
    host
}
