#![no_main]

use klisp::{
    declare_module, declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, CompiledFn,
    Dialect, IoCache, Journal, Value,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = Journal::from_text(text);
    let _ = CompiledFn::from_artifact_text(text);
    let _ = IoCache::from_text(text);
    let dialect = Dialect::new()
        .with_standard_prelude()
        .command(CommandSig::new(
            "cmd",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ));
    let _ = declare_module(&dialect, "m", text);
    if let Ok(f) = declare_with(&dialect, "f", text) {
        let art = f.to_artifact_text();
        let _ = CompiledFn::from_artifact_text(&art);
        let args: Vec<Value> = f
            .signature()
            .params
            .iter()
            .map(|t| match t {
                BoundaryType::Int => Value::Int(1),
                BoundaryType::Float => Value::Float(1.0),
                BoundaryType::Bool => Value::Bool(true),
                BoundaryType::Text => Value::text("x"),
            })
            .collect();
        let limits = ChainLimits::unbounded(10_000);
        let mut cache = IoCache::new();
        let _ = f.step_cached(&args, &Journal::new(), &mut cache, &limits);
        let snap = cache.to_text();
        let _ = IoCache::from_text(&snap);
        let _ = f.step_batch(&args, &Journal::new(), &limits);
    }
});
