#![cfg(all(
    feature = "io",
    feature = "macros",
    feature = "modules",
    feature = "include"
))]

#[allow(dead_code)]
#[rustfmt::skip]
#[path = "../../examples/host_app.rs"]
mod host_app;

use host_app::app::render_demo;
use klisp::Value;
use std::path::Path;

fn edn_args(args: &[Value]) -> String {
    args.iter()
        .map(|arg| format!(" {}", arg.to_edn_text()))
        .collect()
}

#[test]
fn given_the_rust_host_app_when_its_demo_is_rendered_as_edn_then_it_matches_host_app_expected() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/host_app.expected");
    let rendered = render_demo(edn_args);
    if std::env::var_os("KLISP_BLESS").is_some() {
        std::fs::write(&path, &rendered).expect("write host_app.expected");
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        committed, rendered,
        "tests/host_app.expected is stale: rerun with KLISP_BLESS=1 and review the diff"
    );
}
