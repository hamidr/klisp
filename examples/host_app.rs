//! Example host application embedding klisp as a policy engine and durable workflow runner.
//!
//! Run with:
//!   cargo run --example host_app --all-features

#[cfg(all(
    feature = "io",
    feature = "macros",
    feature = "modules",
    feature = "include"
))]
pub mod app {
    use klisp::{
        declare_module, BatchStepResult, BoundaryType, Budget, BudgetExceeded, CallError,
        ChainLimits, CommandSig, CommandType, CompiledFn, Diagnostic, Dialect, IndexedCommand,
        IoCache, Journal, Limits, Module, StepResult, Value, DEFAULT_FUEL,
    };
    use std::cell::Cell;

    pub struct ByteBudget {
        limit: usize,
        used: Cell<usize>,
    }

    impl ByteBudget {
        pub fn new(limit: usize) -> Self {
            Self {
                limit,
                used: Cell::new(0),
            }
        }
    }

    impl Budget for ByteBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            let next = self.used.get().saturating_add(bytes);
            if next > self.limit {
                return Err(BudgetExceeded);
            }
            self.used.set(next);
            Ok(())
        }

        fn release(&self, bytes: usize) {
            self.used.set(self.used.get().saturating_sub(bytes));
        }
    }

    const PRICING_INCLUDE: &str = r#"
        (defsyntax clamp_min
          ([?val ?floor]
           (let [v ?val f ?floor]
             (if (< v f) f v))))

        (def private_tag_list
          (fn [a b] (cons a (cons b '()))))

        (def apply_vip_discount
          (fn [^int amount ^bool vip]
            (if vip
              (clamp_min (- amount 30) 0)
              amount)))
    "#;

    const HOST_MODULE_SOURCE: &str = r#"
        (include "pricing.klisp")

        (def approve_order
          (pred [^int amount ^bool vip]
            (let [tags (private_tag_list "order" "checked")
                  net  (apply_vip_discount amount vip)]
              (and (not (is_nil (car tags)))
                   (<= net 500)))))

        (def compute_net_total
          (fn [^int amount ^bool vip]
            (apply_vip_discount amount vip)))

        (def enrich_order
          (fn [^text user_id ^int order_id]
            (let [tier (fetch_profile user_id)
                  risk_band (fetch_risk_band order_id)]
              (str tier ":" risk_band))))

        (def process_checkout
          (fn [^int order_id ^int amount]
            (recover
              (let [tx_id (charge_card order_id amount)
                    _     (record_audit order_id "paid")]
                (str "paid:" (if (> tx_id 0) "9001" "0")))
              err
                (do
                  (record_audit order_id err)
                  (str "queued_retry:" err)))))
    "#;

    const BAD_MODULE_SOURCE: &str =
        "(def broken_total\n  (fn [^int amount]\n    (+ amount missing_rate)))\n";

    pub fn host_dialect() -> Dialect {
        Dialect::new()
            .with_standard_prelude()
            .with_loader(|name| match name {
                "pricing.klisp" => Ok(PRICING_INCLUDE.to_string()),
                other => Err(format!("unknown include `{other}`")),
            })
            .command(CommandSig::new(
                "fetch_profile",
                vec![CommandType::Scalar(BoundaryType::Text)],
                CommandType::Scalar(BoundaryType::Text),
            ))
            .command(CommandSig::new(
                "fetch_risk_band",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Text),
            ))
            .command(CommandSig::new(
                "charge_card",
                vec![
                    CommandType::Scalar(BoundaryType::Int),
                    CommandType::Scalar(BoundaryType::Int),
                ],
                CommandType::Scalar(BoundaryType::Int),
            ))
            .command(CommandSig::new(
                "record_audit",
                vec![
                    CommandType::Scalar(BoundaryType::Int),
                    CommandType::Scalar(BoundaryType::Text),
                ],
                CommandType::Scalar(BoundaryType::Bool),
            ))
    }

    pub fn compile_host_module() -> Module {
        declare_module(&host_dialect(), "checkout_engine", HOST_MODULE_SOURCE)
            .expect("valid host module")
    }

    pub fn evaluate_order_policy(
        module: &Module,
        amount: i64,
        vip: bool,
        fuel: u64,
        mem_limit: usize,
    ) -> Result<(bool, i64), CallError> {
        let approve = module.get("approve_order").expect("approve_order");
        let net_total = module.get("compute_net_total").expect("compute_net_total");
        let args = [Value::Int(amount), Value::Bool(vip)];
        let budget = ByteBudget::new(mem_limit);
        let limits = Limits::unbounded(fuel).with_budget(&budget);

        let approved_val = approve.call(&args, &limits).result?;
        let net_val = net_total.call(&args, &limits).result?;
        match (approved_val, net_val) {
            (Value::Bool(ok), Value::Int(total)) => Ok((ok, total)),
            _ => unreachable!("signatures guarantee (bool, int)"),
        }
    }

    pub fn collect_enrichment_batch(
        action_fn: &CompiledFn,
        user_id: &str,
        order_id: i64,
    ) -> Result<Vec<IndexedCommand>, CallError> {
        let args = [Value::text(user_id), Value::Int(order_id)];
        let limits = ChainLimits::unbounded(DEFAULT_FUEL);
        let outcome = action_fn.step_batch(&args, &Journal::new(), &limits);
        match outcome.result? {
            BatchStepResult::Commands(cmds) => Ok(cmds),
            BatchStepResult::Done(_) => Ok(Vec::new()),
            _ => Ok(Vec::new()),
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    pub struct DurableOutbox {
        pub artifact_text: String,
        pub journal_text: String,
        pub cache_text: String,
        pub pending_command: String,
        pub fuel_spent: u64,
    }

    pub fn start_checkout_until_first_command(
        action_fn: &CompiledFn,
        order_id: i64,
        amount: i64,
    ) -> Result<DurableOutbox, CallError> {
        let args = [Value::Int(order_id), Value::Int(amount)];
        let journal = Journal::new();
        let mut cache = IoCache::new();
        let limits = ChainLimits::unbounded(DEFAULT_FUEL);
        let step0 = action_fn.step_cached(&args, &journal, &mut cache, &limits);
        match step0.result? {
            StepResult::Command { command, .. } => Ok(DurableOutbox {
                artifact_text: action_fn.to_artifact_text(),
                journal_text: journal.to_text(),
                cache_text: cache.to_text(),
                pending_command: command.name,
                fuel_spent: step0.fuel_used,
            }),
            StepResult::Done(v) => panic!("expected suspended command, got {v}"),
            other => panic!("expected suspended command, got {other:?}"),
        }
    }

    fn advance_to_audit(
        restored_fn: &CompiledFn,
        args: &[Value],
        journal: &mut Journal,
        cache: &mut IoCache,
        spent: &mut u64,
        audit_ack: bool,
    ) -> Result<(), CallError> {
        let limits1 = ChainLimits::unbounded(DEFAULT_FUEL).with_fuel_spent(*spent);
        let step1 = restored_fn.step_cached(args, journal, cache, &limits1);
        *spent = spent.saturating_add(step1.fuel_used);
        let StepResult::Command { command, .. } = step1.result? else {
            panic!("expected record_audit command after charge_card");
        };
        assert_eq!(command.name, "record_audit");
        journal.push(command.name, command.args, Value::Bool(audit_ack));
        Ok(())
    }

    pub fn resume_checkout_from_outbox(
        outbox: &DurableOutbox,
        order_id: i64,
        amount: i64,
        charge_response: Result<i64, &str>,
        audit_ack: bool,
    ) -> Result<(String, String), CallError> {
        let restored_fn =
            CompiledFn::from_artifact_text(&outbox.artifact_text).expect("valid bytecode artifact");
        let mut journal = Journal::from_text(&outbox.journal_text).expect("valid journal");
        let mut cache = IoCache::from_text(&outbox.cache_text).expect("valid IoCache snapshot");
        let args = [Value::Int(order_id), Value::Int(amount)];

        let charge_args = vec![Value::Int(order_id), Value::Int(amount)];
        match charge_response {
            Ok(tx_id) => journal.push("charge_card", charge_args, Value::Int(tx_id)),
            Err(reason) => journal.push_error("charge_card", charge_args, reason),
        }

        let mut spent = outbox.fuel_spent;
        advance_to_audit(
            &restored_fn,
            &args,
            &mut journal,
            &mut cache,
            &mut spent,
            audit_ack,
        )?;
        let limits2 = ChainLimits::unbounded(DEFAULT_FUEL).with_fuel_spent(spent);
        let step2 = restored_fn.step_cached(&args, &journal, &mut cache, &limits2);
        match step2.result? {
            StepResult::Done(Value::Text(ref status)) => {
                Ok((status.to_string(), journal.to_text()))
            }
            other => panic!("expected final text status, got {other:?}"),
        }
    }

    pub fn reject_bad_module() -> Diagnostic {
        match declare_module(&host_dialect(), "broken_engine", BAD_MODULE_SOURCE) {
            Err(diagnostic) => diagnostic,
            Ok(_) => panic!("bad source is rejected"),
        }
    }

    /// Runs every demo scenario and returns its report, one line per result.
    ///
    /// `render_args` renders the arguments of a frontier command, each with its
    /// leading space; it is the only place the Rust and C ports differ, since C
    /// cannot reproduce `{:?}`.
    pub fn render_demo(render_args: impl Fn(&[Value]) -> String) -> String {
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
                render_args(&cmd.command.args)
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

        let diagnostic = reject_bad_module();
        let pos = diagnostic.pos.expect("diagnostic has a position");
        out += &format!(
            "7. Rejected bad source of `broken_engine`: {} (line {}, column {})\n",
            diagnostic.message, pos.line, pos.col
        );
        out
    }

    pub fn run_demo() {
        print!("{}", render_demo(|args| format!(" {args:?}")));
    }
}

#[cfg(all(
    test,
    feature = "io",
    feature = "macros",
    feature = "modules",
    feature = "include"
))]
mod tests {
    use super::app::*;
    use klisp::{CallError, Value};

    #[test]
    fn given_host_module_with_includes_and_macros_when_compiled_then_public_entries_work_and_helpers_stay_private(
    ) {
        let module = compile_host_module();
        assert!(module.get("private_tag_list").is_none());
        let (approved, discount_total) =
            evaluate_order_policy(&module, 200, true, 50_000, 8_192).expect("policy succeeds");
        assert!(approved);
        assert_eq!(discount_total, 170);
    }

    #[test]
    fn given_tight_fuel_or_memory_budget_when_evaluating_policy_then_bounded_error_is_returned() {
        let module = compile_host_module();
        let fuel_err = evaluate_order_policy(&module, 200, true, 2, 8_192).unwrap_err();
        assert_eq!(fuel_err, CallError::Fuel);

        let mem_err = evaluate_order_policy(&module, 200, true, 50_000, 8).unwrap_err();
        assert_eq!(mem_err, CallError::Memory);
    }

    #[test]
    fn given_enrichment_action_when_step_batch_runs_then_first_frontier_command_is_emitted() {
        let module = compile_host_module();
        let enrich = module.get("enrich_order").expect("enrich_order action");
        let batch = collect_enrichment_batch(enrich, "usr-42", 1001).expect("batch step");
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].index, 0);
        assert_eq!(batch[0].command.name, "fetch_profile");
        assert_eq!(batch[0].command.args, vec![Value::text("usr-42")]);
    }

    #[test]
    fn given_suspended_checkout_workflow_when_restored_from_serialized_artifact_journal_and_cache_then_it_completes_or_recovers_on_error(
    ) {
        let module = compile_host_module();
        let checkout = module
            .get("process_checkout")
            .expect("process_checkout action");
        let outbox = start_checkout_until_first_command(checkout, 1001, 170).expect("first step");
        assert_eq!(outbox.pending_command, "charge_card");

        let (status_ok, journal_ok) =
            resume_checkout_from_outbox(&outbox, 1001, 170, Ok(9001), true).expect("resumed ok");
        assert_eq!(status_ok, "paid:9001");
        assert!(journal_ok.contains(":command \"charge_card\""));
        assert!(journal_ok.contains(":command \"record_audit\""));

        let (status_fallback, journal_err) =
            resume_checkout_from_outbox(&outbox, 1001, 170, Err("card_declined"), true)
                .expect("resumed with catch recovery");
        assert_eq!(status_fallback, "queued_retry:card_declined");
        assert!(journal_err.contains(":failed \"card_declined\""));
    }

    #[test]
    fn given_bad_module_source_when_declared_then_diagnostic_names_the_unknown_symbol_and_its_position(
    ) {
        let diagnostic = reject_bad_module();
        assert_eq!(diagnostic.message, "unknown symbol `missing_rate`");
        let pos = diagnostic.pos.expect("diagnostic has a position");
        assert_eq!((pos.line, pos.col), (3, 15));
    }

    #[test]
    fn given_an_args_renderer_when_demo_is_rendered_then_frontier_steps_use_it_and_all_seven_scenarios_appear(
    ) {
        let rendered = render_demo(|args| format!(" <{} args>", args.len()));
        assert!(rendered.contains("\n   - step 0: (fetch_profile <1 args>)\n"));
        let scenarios: Vec<&str> = rendered
            .lines()
            .filter(|line| !line.starts_with(' '))
            .map(|line| &line[..2])
            .collect();
        assert_eq!(scenarios, ["1.", "2.", "3.", "4.", "5.", "6.", "7."]);
        assert!(rendered.ends_with("(line 3, column 15)\n"));
    }
}

fn main() {
    #[cfg(all(
        feature = "io",
        feature = "macros",
        feature = "modules",
        feature = "include"
    ))]
    app::run_demo();

    #[cfg(not(all(
        feature = "io",
        feature = "macros",
        feature = "modules",
        feature = "include"
    )))]
    eprintln!("Run with: cargo run --example host_app --all-features");
}
