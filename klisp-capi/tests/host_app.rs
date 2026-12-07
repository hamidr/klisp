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

use host_app::app::{
    collect_enrichment_batch, compile_host_module, evaluate_order_policy, host_dialect,
    resume_checkout_from_outbox, start_checkout_until_first_command,
};
use klisp::Value;
use std::path::Path;

const BAD_MODULE_SOURCE: &str =
    "(def broken_total\n  (fn [^int amount]\n    (+ amount missing_rate)))\n";

fn edn_args(args: &[Value]) -> String {
    args.iter()
        .map(|arg| format!(" {}", arg.to_edn_text()))
        .collect()
}

fn run_demo_as_edn() -> String {
    let mut out = String::new();
    let module = compile_host_module();
    out += &format!(
        "1. Compiled module `{}` with public functions:\n",
        module.name()
    );
    for (name, f) in module.functions() {
        out += &format!("   - {name} : {}\n", f.signature());
    }

    let (approved, net) =
        evaluate_order_policy(&module, 200, true, 50_000, 8_192).expect("policy check");
    out += &format!(
        "2. Policy check for (amount=200, vip=true): approved={approved}, net_total={net}\n"
    );

    let enrich = module.get("enrich_order").expect("enrich_order");
    let batch = collect_enrichment_batch(enrich, "usr-42", 1001).expect("batch");
    out += "3. Frontier command batch for `enrich_order`:\n";
    for cmd in &batch {
        out += &format!(
            "   - step {}: ({}{})\n",
            cmd.index,
            cmd.command.name,
            edn_args(&cmd.command.args)
        );
    }

    let checkout = module.get("process_checkout").expect("process_checkout");
    let outbox = start_checkout_until_first_command(checkout, 1001, net).expect("start");
    out += &format!(
        "4. Suspended `process_checkout` at `{}` (artifact={}B, cache={}B)\n",
        outbox.pending_command,
        outbox.artifact_text.len(),
        outbox.cache_text.len()
    );

    let (ok_status, _) =
        resume_checkout_from_outbox(&outbox, 1001, net, Ok(9001), true).expect("resume ok");
    out += &format!("5. Resumed from serialized outbox (payment succeeded) -> {ok_status}\n");

    let (err_status, _) =
        resume_checkout_from_outbox(&outbox, 1001, net, Err("card_declined"), true)
            .expect("resume err");
    out += &format!(
        "6. Resumed from serialized outbox (payment failed, caught by recover) -> {err_status}\n"
    );

    let Err(diagnostic) =
        klisp::declare_module(&host_dialect(), "broken_engine", BAD_MODULE_SOURCE)
    else {
        panic!("bad source is rejected");
    };
    let pos = diagnostic.pos.expect("diagnostic has a position");
    out += &format!(
        "7. Rejected bad source of `broken_engine`: {} (line {}, column {})\n",
        diagnostic.message, pos.line, pos.col
    );
    out
}

#[test]
fn given_the_rust_host_app_when_its_demo_is_rendered_as_edn_then_it_matches_host_app_expected() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/host_app.expected");
    let rendered = run_demo_as_edn();
    if std::env::var_os("KLISP_BLESS").is_some() {
        std::fs::write(&path, &rendered).expect("write host_app.expected");
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        committed, rendered,
        "tests/host_app.expected is stale: rerun with KLISP_BLESS=1 and review the diff"
    );
}
