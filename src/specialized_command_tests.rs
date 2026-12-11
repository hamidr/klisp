use crate::{
    declare_with, free_symbols, BoundaryType, ChainLimits, CommandSig, CommandType, DiagnosticKind,
    Dialect, Journal, LiteralArg, SpecializedCall, StepResult, Value, DEFAULT_FUEL,
};
use std::collections::BTreeMap;
use std::sync::Arc;

fn tx_dialect() -> Dialect {
    Dialect::new().specialized_command("tx/get", |call: &SpecializedCall<'_>| {
        let Some(LiteralArg::Text(table)) = call.literal_args.first() else {
            return Err("expected literal table name".to_string());
        };
        match table.as_str() {
            "person" => {
                let mut key = BTreeMap::new();
                key.insert("id".to_string(), CommandType::Scalar(BoundaryType::Int));
                let mut row = BTreeMap::new();
                row.insert("id".to_string(), BoundaryType::Int);
                row.insert("name".to_string(), BoundaryType::Text);
                Ok(CommandSig::new(
                    call.command_name,
                    vec![
                        CommandType::Scalar(BoundaryType::Text),
                        CommandType::Record(key),
                    ],
                    CommandType::Option(BoundaryType::Record(row)),
                ))
            }
            "order" => {
                let mut key = BTreeMap::new();
                key.insert("sku".to_string(), CommandType::Scalar(BoundaryType::Text));
                let mut row = BTreeMap::new();
                row.insert("sku".to_string(), BoundaryType::Text);
                row.insert("cents".to_string(), BoundaryType::Int);
                Ok(CommandSig::new(
                    call.command_name,
                    vec![
                        CommandType::Scalar(BoundaryType::Text),
                        CommandType::Record(key),
                    ],
                    CommandType::Option(BoundaryType::Record(row)),
                ))
            }
            other => Err(format!("unknown table `{other}`")),
        }
    })
}

#[test]
fn given_specialized_command_when_checking_is_reserved_name_and_free_symbols_then_it_is_recognized()
{
    let dialect = tx_dialect();

    assert_eq!(
        dialect.specialized_command_names().collect::<Vec<_>>(),
        vec!["tx/get"]
    );
    assert!(dialect.is_reserved_name("tx/get").unwrap());
    let free = free_symbols(&dialect, r#"(fn [id] (tx/get "person" {:id id}))"#).unwrap();
    assert!(free.is_empty(), "expected no free symbols, got {free:?}");
}

#[test]
fn given_two_calls_to_specialized_command_with_different_tables_then_each_unifies_independently_and_dispatches_at_runtime(
) {
    let dialect = tx_dialect();
    let f = declare_with(
        &dialect,
        "fetch_both",
        r#"(fn [pid sku]
             (let [p (tx/get "person" {:id pid})
                   o (tx/get "order" {:sku sku})]
               (tuple (match p (some r) (:name r) nil "missing")
                      (match o (some r) (:cents r) nil 0))))"#,
    )
    .expect("two calls to tx/get with distinct schemas must typecheck");
    assert!(f.signature().effects.io);

    let err_wrong_field = declare_with(
        &dialect,
        "bad_key",
        r#"(fn [sku] (tx/get "person" {:sku sku}))"#,
    )
    .unwrap_err();
    assert_eq!(err_wrong_field.kind(), DiagnosticKind::Type);

    let mut journal = Journal::new();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let args = [Value::Int(42), Value::text("ABC")];

    let step1 = f.step(&args, &journal, &limits).result.unwrap();
    let StepResult::Command { command: cmd1, .. } = step1 else {
        panic!("expected first command, got {step1:?}");
    };
    assert_eq!(cmd1.name, "tx/get");
    assert_eq!(cmd1.args[0], Value::text("person"));
    let mut person_row = BTreeMap::new();
    person_row.insert(Arc::from("id"), Value::Int(42));
    person_row.insert(Arc::from("name"), Value::text("Ada"));
    journal.push(cmd1.name, cmd1.args, Value::some(Value::record(person_row)));

    let step2 = f.step(&args, &journal, &limits).result.unwrap();
    let StepResult::Command { command: cmd2, .. } = step2 else {
        panic!("expected second command, got {step2:?}");
    };
    assert_eq!(cmd2.name, "tx/get");
    assert_eq!(cmd2.args[0], Value::text("order"));
    let mut order_row = BTreeMap::new();
    order_row.insert(Arc::from("sku"), Value::text("ABC"));
    order_row.insert(Arc::from("cents"), Value::Int(999));
    journal.push(cmd2.name, cmd2.args, Value::some(Value::record(order_row)));

    let done = f.step(&args, &journal, &limits).result.unwrap();
    assert_eq!(
        done,
        StepResult::Done(Value::tuple(vec![Value::text("Ada"), Value::Int(999)]))
    );
}

#[test]
fn given_non_literal_arg_to_specialized_command_then_resolver_receives_dynamic_and_reports_host_error_at_call_pos(
) {
    let dialect = tx_dialect();
    let err = declare_with(
        &dialect,
        "dyn_table",
        "(fn [tbl id]\n  (tx/get tbl {:id id}))",
    )
    .unwrap_err();
    assert_eq!(err.kind(), DiagnosticKind::Host);
    assert_eq!(err.pos.map(|p| p.line), Some(2));
    assert!(err.message.contains("expected literal table name"));
}

#[test]
fn given_specializer_returning_invalid_command_sig_then_validation_rejects_it() {
    let dialect = Dialect::new().specialized_command("bad/cmd", |call| {
        Ok(CommandSig::new(call.command_name, vec![], CommandType::Any))
    });
    let err = declare_with(&dialect, "f", "(fn [] (bad/cmd))").unwrap_err();
    assert!(
        err.message.contains("Any") || err.message.contains("return"),
        "expected invalid return type error, got: {}",
        err.message
    );
}

#[test]
fn given_specialized_command_in_value_position_then_rejected_at_compile_time() {
    let dialect = tx_dialect();
    let err = declare_with(&dialect, "f", "(fn [] (let [g tx/get] 1))").unwrap_err();
    assert_eq!(err.kind(), DiagnosticKind::Type);
    assert!(err.message.contains("called directly"));
}

#[test]
fn given_specialized_command_fn_when_round_tripped_through_artifact_and_recompile_then_capabilities_validate(
) {
    let plain = crate::declare("plain", "(fn [^int x] (+ x 1))").unwrap();
    assert!(
        !plain.to_artifact_text().contains(":specialized_commands"),
        "artifacts without specialized commands must omit :specialized_commands"
    );

    let dialect = tx_dialect();
    let orig = declare_with(
        &dialect,
        "fetch_person",
        r#"(fn [pid]
             (match (tx/get "person" {:id pid})
               (some r) (:name r)
               nil "missing"))"#,
    )
    .expect("declare fetch_person");
    let text = orig.to_artifact_text();
    assert!(
        text.contains(":specialized_commands"),
        "expected :specialized_commands in artifact text"
    );

    let info = crate::artifact_fallback_info(&text).expect("fallback info");
    assert_eq!(info.specialized_commands, vec!["tx/get".to_string()]);

    assert!(
        matches!(
            crate::CompiledFn::from_artifact_text(&text),
            Err(crate::ArtifactError::InvalidFormat(_))
        ),
        "from_artifact_text without dialect must reject specialized commands"
    );
    assert!(
        matches!(
            crate::CompiledFn::from_artifact_text_with_dialect(&Dialect::new(), &text),
            Err(crate::ArtifactError::InvalidFormat(_))
        ),
        "from_artifact_text_with_dialect must reject missing specializer"
    );

    let loaded = crate::CompiledFn::from_artifact_text_with_dialect(&dialect, &text)
        .expect("from_artifact_text_with_dialect with specializer must succeed");
    assert_eq!(loaded.signature(), orig.signature());

    let mut journal = Journal::new();
    let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    let step = loaded
        .step(&[Value::Int(7)], &journal, &limits)
        .result
        .unwrap();
    let StepResult::Command { command: cmd, .. } = step else {
        panic!("expected command, got {step:?}");
    };
    assert_eq!(cmd.name, "tx/get");
    journal.push(cmd.name, cmd.args, Value::nil());
    assert_eq!(
        loaded
            .step(&[Value::Int(7)], &journal, &limits)
            .result
            .unwrap(),
        StepResult::Done(Value::text("missing"))
    );

    let stale = text.replacen("{:version 4 ", "{:version 99 ", 1);
    let missing = crate::recompile_artifact(&Dialect::new(), "fetch_person", &stale).unwrap_err();
    assert!(
        matches!(
            missing,
            crate::ArtifactRecompileError::MissingCapability {
                kind: "specialized command",
                ref name,
            } if name == "tx/get"
        ),
        "expected MissingCapability for specialized command, got {missing:?}"
    );

    let recompiled = crate::recompile_artifact(&dialect, "fetch_person", &stale)
        .expect("recompile_artifact with specializer must succeed");
    assert_eq!(recompiled.signature(), orig.signature());
}
