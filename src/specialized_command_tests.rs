use crate::{
    free_symbols, BoundaryType, CommandSig, CommandType, Dialect, LiteralArg, SpecializedCall,
};

#[test]
fn given_specialized_command_when_checking_is_reserved_name_and_free_symbols_then_it_is_recognized()
{
    let dialect = Dialect::new().specialized_command("tx/get", |call: &SpecializedCall<'_>| {
        match call.literal_args.first() {
            Some(LiteralArg::Text(_)) => Ok(CommandSig::new(
                call.command_name,
                vec![
                    CommandType::Scalar(BoundaryType::Text),
                    CommandType::any_record(),
                ],
                CommandType::Scalar(BoundaryType::Int),
            )),
            _ => Err("expected literal table name".to_string()),
        }
    });

    assert_eq!(
        dialect.specialized_command_names().collect::<Vec<_>>(),
        vec!["tx/get"]
    );
    assert!(dialect.is_reserved_name("tx/get").unwrap());
    let free = free_symbols(&dialect, r#"(fn [id] (tx/get "person" {:id id}))"#).unwrap();
    assert!(free.is_empty(), "expected no free symbols, got {free:?}");
}
