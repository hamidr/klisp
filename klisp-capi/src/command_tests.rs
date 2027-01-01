use std::collections::BTreeMap;
use std::ptr;

use klisp::{BoundaryType, CommandSig, CommandType, Dialect, KeyType};

use super::*;
use crate::compiled_fn::tests::Failure;
use crate::declare::tests::declared_with;
use crate::dialect::tests::{Builder, Built, refused, succeeds};
use crate::status::KLISP_STATUS_DIAGNOSTIC;
use crate::type_node::{Fields, TypeNode};
use crate::types::klisp_type;
use crate::types::tests::Ty;

fn ty(node: TypeNode) -> Ty {
    Ty(klisp_type::into_raw(node))
}

fn fields(items: &[(&str, TypeNode)]) -> Fields {
    items
        .iter()
        .map(|(name, node)| (name.to_string(), node.clone()))
        .collect()
}

fn add(
    builder: &Builder,
    name: &str,
    params: &[&Ty],
    ret: &Ty,
    error: *mut *mut klisp_error,
) -> klisp_status {
    let pointers: Vec<*const klisp_type> = params.iter().map(|param| param.ptr()).collect();
    unsafe {
        klisp_dialect_builder_add_command(
            builder.ptr(),
            name.as_ptr().cast(),
            name.len(),
            pointers.as_ptr(),
            pointers.len(),
            ret.ptr(),
            error,
        )
    }
}

fn user() -> TypeNode {
    TypeNode::record(fields(&[("id", TypeNode::Int), ("name", TypeNode::Text)])).unwrap()
}

fn outcome() -> TypeNode {
    TypeNode::enum_type(
        "Outcome",
        BTreeMap::from([
            ("Ok".to_string(), None),
            ("Err".to_string(), Some(TypeNode::Text)),
        ]),
    )
    .unwrap()
}

fn scalar(ty: BoundaryType) -> CommandType {
    CommandType::Scalar(ty)
}

fn command_fields(items: &[(&str, CommandType)]) -> BTreeMap<String, CommandType> {
    items
        .iter()
        .map(|(name, ty)| (name.to_string(), ty.clone()))
        .collect()
}

fn rust_outcome() -> CommandType {
    CommandType::enum_type(
        "Outcome",
        BTreeMap::from([
            ("Ok".to_string(), None),
            ("Err".to_string(), Some(BoundaryType::Text)),
        ]),
    )
}

fn registered_shapes() -> (Builder, Vec<CommandSig>) {
    let builder = Builder::new();
    let (int, text, unit) = (ty(TypeNode::Int), ty(TypeNode::Text), ty(TypeNode::Unit));
    let user = ty(user());
    let open = ty(TypeNode::open_record(fields(&[("email", TypeNode::Text)])).unwrap());
    let (any, any_record) = (ty(TypeNode::Any), ty(TypeNode::any_record()));
    let outcome = ty(outcome());
    let list_any = ty(TypeNode::List(Box::new(TypeNode::Any)));
    let map_ints = ty(TypeNode::Map(
        KeyType::Text,
        Box::new(TypeNode::List(Box::new(TypeNode::Int))),
    ));
    let maybe_texts = ty(TypeNode::option(TypeNode::List(Box::new(TypeNode::Text))).unwrap());
    let pair = ty(TypeNode::tuple(vec![TypeNode::Int, TypeNode::any_record()]).unwrap());
    let commands: [(&str, Vec<&Ty>, &Ty); 5] = [
        ("db/get", vec![&int], &user),
        ("audit/write", vec![&text, &any_record], &unit),
        ("mail/send", vec![&open, &any], &outcome),
        (
            "batch",
            vec![&list_any, &map_ints, &maybe_texts, &pair],
            &maybe_texts,
        ),
        ("tick", vec![], &int),
    ];
    for (name, params, ret) in commands {
        succeeds(|error| add(&builder, name, &params, ret, error));
    }
    let rust_user = CommandType::record(command_fields(&[
        ("id", scalar(BoundaryType::Int)),
        ("name", scalar(BoundaryType::Text)),
    ]));
    let maybe_texts = CommandType::Option(BoundaryType::list(BoundaryType::Text));
    let expected = vec![
        CommandSig::new("db/get", vec![scalar(BoundaryType::Int)], rust_user),
        CommandSig::new(
            "audit/write",
            vec![scalar(BoundaryType::Text), CommandType::any_record()],
            CommandType::unit(),
        ),
        CommandSig::new(
            "mail/send",
            vec![
                CommandType::open_record(command_fields(&[("email", scalar(BoundaryType::Text))])),
                CommandType::Any,
            ],
            rust_outcome(),
        ),
        CommandSig::new(
            "batch",
            vec![
                CommandType::list(CommandType::Any),
                CommandType::map(KeyType::Text, CommandType::list(scalar(BoundaryType::Int))),
                maybe_texts.clone(),
                CommandType::tuple(vec![scalar(BoundaryType::Int), CommandType::any_record()]),
            ],
            maybe_texts,
        ),
        CommandSig::new("tick", vec![], scalar(BoundaryType::Int)),
    ];
    (builder, expected)
}

#[test]
fn given_commands_of_each_shape_when_registered_then_the_dialect_holds_rusts_signatures() {
    let (builder, expected) = registered_shapes();
    assert_eq!(builder.build().dialect().commands(), expected.as_slice());
}

fn rust_dialect(commands: Vec<CommandSig>) -> Dialect {
    commands
        .into_iter()
        .fold(Dialect::new(), |dialect, sig| dialect.command(sig))
}

fn declared_signature(built: &Built, source: &str) -> Result<String, Failure> {
    declared_with(built, "f", source.as_bytes()).map(|compiled| compiled.signature_text())
}

fn rust_declared_signature(dialect: &Dialect, source: &str) -> Result<String, Failure> {
    klisp::declare_with(dialect, "f", source)
        .map(|compiled| compiled.signature().to_string())
        .map_err(Failure::of)
}

#[test]
fn given_registered_commands_when_functions_call_them_then_signatures_carry_io_as_in_rust() {
    let (builder, expected) = registered_shapes();
    let (built, dialect) = (builder.build(), rust_dialect(expected));
    for source in [
        "(fn [^int id] (:name (db/get id)))",
        r#"(fn [ev] (audit/write "signup" {:email (str "" (:email ev)) :ok true}))"#,
        r#"(fn [^text to] (mail/send {:email to :id 1} [1 2]))"#,
        r#"(fn [] (batch [1 2] (hmap "k" [1 2]) nil (tuple 1 {:x 1})))"#,
        "(fn [] (+ (tick) (tick)))",
    ] {
        let signature = declared_signature(&built, source);
        assert_eq!(
            signature,
            rust_declared_signature(&dialect, source),
            "{source}"
        );
        assert!(signature.unwrap().ends_with(" ! {io}"), "{source}");
    }
    assert_eq!(
        declared_signature(&built, "(fn [^int id] (:name (db/get id)))"),
        Ok("(int) -> text ! {io}".to_string())
    );
}

#[test]
fn given_an_open_record_or_any_in_return_position_when_declaring_then_the_diagnostic_equals_rusts()
{
    let open = TypeNode::open_record(fields(&[("a", TypeNode::Int)])).unwrap();
    let returns = [
        (
            open.clone(),
            CommandType::open_record(command_fields(&[("a", scalar(BoundaryType::Int))])),
        ),
        (TypeNode::any_record(), CommandType::any_record()),
        (TypeNode::Any, CommandType::Any),
        (
            TypeNode::List(Box::new(TypeNode::Any)),
            CommandType::list(CommandType::Any),
        ),
    ];
    for (node, rust_ret) in returns {
        let builder = Builder::new();
        let ret = ty(node);
        succeeds(|error| add(&builder, "bad", &[], &ret, error));
        let dialect = rust_dialect(vec![CommandSig::new("bad", vec![], rust_ret)]);
        let source = "(fn [^int x] (+ x 1))";
        let failure = declared_signature(&builder.build(), source).expect_err("declare refuses");
        assert_eq!(failure.status, KLISP_STATUS_DIAGNOSTIC);
        assert!(
            failure
                .message
                .contains("only allowed in parameter position"),
            "{}",
            failure.message
        );
        assert_eq!(Err(failure), rust_declared_signature(&dialect, source));
    }
}

#[test]
fn given_an_option_holding_an_open_record_when_registered_then_it_is_refused_and_nothing_is_added()
{
    let builder = Builder::new();
    let open = TypeNode::open_record(fields(&[("a", TypeNode::Int)])).unwrap();
    let maybe_open = ty(TypeNode::option(open.clone()).unwrap());
    let nested = ty(TypeNode::List(Box::new(TypeNode::option(open).unwrap())));
    let unit = ty(TypeNode::Unit);
    let reason = "a command type cannot hold an open record inside an option";
    assert_eq!(
        refused(|error| add(&builder, "a", &[&unit, &maybe_open], &unit, error)),
        format!("params[1]: {reason}")
    );
    assert_eq!(
        refused(|error| add(&builder, "b", &[], &nested, error)),
        format!("ret: {reason}")
    );
    assert!(builder.build().dialect().commands().is_empty());
}

#[test]
fn given_null_or_invalid_arguments_when_adding_a_command_then_the_call_is_refused_naming_them() {
    let builder = Builder::new();
    let unit = ty(TypeNode::Unit);
    let units: [*const klisp_type; 1] = [unit.ptr()];
    let nulls: [*const klisp_type; 1] = [ptr::null()];
    let name = b"cmd";
    let call = |builder: *mut klisp_dialect_builder,
                name: *const u8,
                name_len: usize,
                params: *const *const klisp_type,
                len: usize,
                ret: *const klisp_type| {
        move |error| unsafe {
            klisp_dialect_builder_add_command(
                builder,
                name.cast(),
                name_len,
                params,
                len,
                ret,
                error,
            )
        }
    };
    let b = builder.ptr();
    let cases = [
        (
            call(
                ptr::null_mut(),
                name.as_ptr(),
                3,
                units.as_ptr(),
                1,
                unit.ptr(),
            ),
            "builder is null",
        ),
        (
            call(b, ptr::null(), 3, units.as_ptr(), 1, unit.ptr()),
            "name is null but its length is 3",
        ),
        (
            call(b, b"\xff".as_ptr(), 1, units.as_ptr(), 1, unit.ptr()),
            "name is not valid UTF-8",
        ),
        (
            call(b, name.as_ptr(), 0, units.as_ptr(), 1, unit.ptr()),
            "name is empty",
        ),
        (
            call(b, name.as_ptr(), 3, ptr::null(), 1, unit.ptr()),
            "params is null but its length is 1",
        ),
        (
            call(b, name.as_ptr(), 3, nulls.as_ptr(), 1, unit.ptr()),
            "params[0] is null",
        ),
        (
            call(b, name.as_ptr(), 3, units.as_ptr(), 1, ptr::null()),
            "ret is null",
        ),
    ];
    for (case, expected) in cases {
        assert_eq!(refused(case), expected);
    }
    assert!(builder.build().dialect().commands().is_empty());
    succeeds(call(b, name.as_ptr(), 3, ptr::null(), 0, unit.ptr()));
    assert_eq!(
        builder.build().dialect().commands(),
        &[CommandSig::new("cmd", vec![], CommandType::unit())]
    );
}

#[test]
fn given_a_built_dialect_when_the_builder_adds_a_command_later_then_the_dialect_is_unchanged() {
    let builder = Builder::new();
    let before = builder.build();
    let unit = ty(TypeNode::Unit);
    succeeds(|error| add(&builder, "later", &[], &unit, error));
    assert!(before.dialect().commands().is_empty());
    assert_eq!(builder.build().dialect().commands().len(), 1);
}

fn add_with_caps(
    builder: &Builder,
    name: &str,
    params: &[&Ty],
    ret: &Ty,
    caps: &[&str],
    error: *mut *mut klisp_error,
) -> klisp_status {
    let pointers: Vec<*const klisp_type> = params.iter().map(|param| param.ptr()).collect();
    let cap_ptrs: Vec<*const c_char> = caps.iter().map(|cap| cap.as_ptr().cast()).collect();
    let cap_lens: Vec<usize> = caps.iter().map(|cap| cap.len()).collect();
    unsafe {
        klisp_dialect_builder_add_command_with_capabilities(
            builder.ptr(),
            name.as_ptr().cast(),
            name.len(),
            pointers.as_ptr(),
            pointers.len(),
            ret.ptr(),
            cap_ptrs.as_ptr(),
            cap_lens.as_ptr(),
            caps.len(),
            error,
        )
    }
}

#[test]
fn given_commands_with_capabilities_when_registered_then_dialect_and_signatures_carry_them() {
    let builder = Builder::new();
    let (int, text, unit) = (ty(TypeNode::Int), ty(TypeNode::Text), ty(TypeNode::Unit));
    succeeds(|error| add_with_caps(&builder, "db/query", &[&int], &text, &["db/read"], error));
    succeeds(|error| {
        add_with_caps(
            &builder,
            "db/exec",
            &[&text],
            &unit,
            &["db/write", "audit"],
            error,
        )
    });
    succeeds(|error| add_with_caps(&builder, "legacy/empty", &[], &unit, &[], error));
    succeeds(|error| add(&builder, "legacy/plain", &[], &unit, error));

    let built = builder.build();
    let expected = vec![
        CommandSig::new(
            "db/query",
            vec![scalar(BoundaryType::Int)],
            scalar(BoundaryType::Text),
        )
        .with_io_capability("db/read"),
        CommandSig::new(
            "db/exec",
            vec![scalar(BoundaryType::Text)],
            CommandType::unit(),
        )
        .with_io_capabilities(["audit", "db/write"]),
        CommandSig::new("legacy/empty", vec![], CommandType::unit()),
        CommandSig::new("legacy/plain", vec![], CommandType::unit()),
    ];
    assert_eq!(built.dialect().commands(), expected.as_slice());

    assert_eq!(
        declared_signature(&built, "(fn [^int id] (db/query id))"),
        Ok("(int) -> text ! {db/read}".to_string())
    );
    assert_eq!(
        declared_signature(&built, "(fn [^int id] (let [t (db/query id)] (db/exec t)))"),
        Ok("(int) -> unit ! {audit, db/read, db/write}".to_string())
    );
    assert_eq!(
        declared_signature(
            &built,
            "(fn [^int id] (let [_ (legacy/plain)] (db/query id)))"
        ),
        Ok("(int) -> text ! {io, db/read}".to_string())
    );
    assert_eq!(
        declared_signature(&built, "(fn [] (legacy/empty))"),
        Ok("() -> unit ! {io}".to_string())
    );
}

#[test]
fn given_invalid_capabilities_when_adding_a_command_then_it_is_refused_and_nothing_is_added() {
    let builder = Builder::new();
    let unit = ty(TypeNode::Unit);
    let name = b"db/op";
    let b = builder.ptr();

    let bad_utf8: [*const c_char; 1] = [b"\xff".as_ptr().cast()];
    let bad_utf8_len: [usize; 1] = [1];
    let null_item: [*const c_char; 1] = [ptr::null()];
    let one_len: [usize; 1] = [3];

    assert_eq!(
        refused(|error| unsafe {
            klisp_dialect_builder_add_command_with_capabilities(
                b,
                name.as_ptr().cast(),
                name.len(),
                ptr::null(),
                0,
                unit.ptr(),
                ptr::null(),
                one_len.as_ptr(),
                1,
                error,
            )
        }),
        "caps is null but its length is 1"
    );
    assert_eq!(
        refused(|error| unsafe {
            klisp_dialect_builder_add_command_with_capabilities(
                b,
                name.as_ptr().cast(),
                name.len(),
                ptr::null(),
                0,
                unit.ptr(),
                null_item.as_ptr(),
                ptr::null(),
                1,
                error,
            )
        }),
        "cap_lens is null but its length is 1"
    );
    assert_eq!(
        refused(|error| unsafe {
            klisp_dialect_builder_add_command_with_capabilities(
                b,
                name.as_ptr().cast(),
                name.len(),
                ptr::null(),
                0,
                unit.ptr(),
                null_item.as_ptr(),
                one_len.as_ptr(),
                1,
                error,
            )
        }),
        "caps[0] is null but its length is 3"
    );
    assert_eq!(
        refused(|error| unsafe {
            klisp_dialect_builder_add_command_with_capabilities(
                b,
                name.as_ptr().cast(),
                name.len(),
                ptr::null(),
                0,
                unit.ptr(),
                bad_utf8.as_ptr(),
                bad_utf8_len.as_ptr(),
                1,
                error,
            )
        }),
        "caps[0] is not valid UTF-8"
    );
    assert_eq!(
        refused(|error| add_with_caps(&builder, "db/op", &[], &unit, &[""], error)),
        "caps[0] is empty"
    );
    for invalid in ["io", "fail", "|", "db/read/extra", " db/read"] {
        let msg = refused(|error| add_with_caps(&builder, "db/op", &[], &unit, &[invalid], error));
        assert!(
            msg.contains("invalid IO capability"),
            "expected invalid IO capability error for `{invalid}`, got: {msg}"
        );
    }
    assert!(builder.build().dialect().commands().is_empty());

    succeeds(|error| unsafe {
        klisp_dialect_builder_add_command_with_capabilities(
            b,
            name.as_ptr().cast(),
            name.len(),
            ptr::null(),
            0,
            unit.ptr(),
            ptr::null(),
            ptr::null(),
            0,
            error,
        )
    });
    assert_eq!(builder.build().dialect().commands().len(), 1);
}

fn add_effect(builder: &Builder, name: &str, error: *mut *mut klisp_error) -> klisp_status {
    unsafe {
        klisp_dialect_builder_add_effect(builder.ptr(), name.as_ptr().cast(), name.len(), error)
    }
}

fn add_effect_op(
    builder: &Builder,
    effect: &str,
    op: &str,
    params: &[&Ty],
    ret: &Ty,
    error: *mut *mut klisp_error,
) -> klisp_status {
    let pointers: Vec<*const klisp_type> = params.iter().map(|param| param.ptr()).collect();
    unsafe {
        klisp_dialect_builder_add_effect_op(
            builder.ptr(),
            effect.as_ptr().cast(),
            effect.len(),
            op.as_ptr().cast(),
            op.len(),
            pointers.as_ptr(),
            pointers.len(),
            ret.ptr(),
            error,
        )
    }
}

#[test]
fn given_named_effects_and_ops_when_registered_then_capabilities_and_with_handlers_work() {
    use crate::artifact::{
        klisp_compiled_fn_from_artifact_text, klisp_compiled_fn_to_artifact_text,
    };
    use crate::call::klisp_compiled_fn_call;
    use crate::compiled_fn::{klisp_compiled_fn, klisp_compiled_fn_free};
    use crate::io_cache::{
        klisp_io_cache_free, klisp_io_cache_from_text, klisp_io_cache_new, klisp_io_cache_to_text,
    };
    use crate::journal::{klisp_journal_free, klisp_journal_new, klisp_journal_push};
    use crate::status::KLISP_STATUS_OK;
    use crate::step::klisp_compiled_fn_step_cached;
    use crate::step_outcome::{
        KLISP_STEP_KIND_COMMAND, KLISP_STEP_KIND_DONE, klisp_step_outcome_free,
        klisp_step_outcome_get_command_name, klisp_step_outcome_get_kind,
        klisp_step_outcome_get_value,
    };
    use crate::string::{klisp_string, klisp_string_free, klisp_string_get_text};
    use crate::value::klisp_value_free;
    use crate::value_get::klisp_value_get_text;
    use crate::value_new::{klisp_value_new_int, klisp_value_new_text, klisp_value_new_unit};

    let builder = Builder::new();
    let (int, text, unit) = (ty(TypeNode::Int), ty(TypeNode::Text), ty(TypeNode::Unit));

    succeeds(|error| add_effect(&builder, "audit", error));
    succeeds(|error| add_effect_op(&builder, "db/read", "db/fetch", &[&int], &text, error));
    succeeds(|error| add_effect_op(&builder, "db/read", "db/count", &[], &int, error));
    succeeds(|error| add_effect_op(&builder, "audit", "audit/log", &[&text], &unit, error));

    let built = builder.build();
    assert!(built.dialect().io_capabilities().contains("db/read"));
    assert!(built.dialect().io_capabilities().contains("audit"));

    assert_eq!(
        declared_signature(&built, "(fn [^int id] (db/fetch id))"),
        Ok("(int) -> text ! {db/read}".to_string())
    );
    assert_eq!(
        declared_signature(
            &built,
            "(fn [^int id] (with [db/fetch (fn [^int _] \"mock\")] (db/fetch id)))"
        ),
        Ok("(int) -> text".to_string())
    );
    assert_eq!(
        declared_signature(
            &built,
            "(fn [^int id] (with [db/fetch (fn [^int _] \"mock\")] (let [v (db/fetch id)] (audit/log v) v)))"
        ),
        Ok("(int) -> text ! {audit}".to_string())
    );

    let pure_fn = declared_with(
        &built,
        "pure_with",
        b"(fn [^int id] (with [db/fetch (fn [^int n] (if (= n 1) \"one\" \"other\"))] (db/fetch id)))",
    )
    .expect("pure with declares");

    unsafe {
        let mut arg_val = ptr::null_mut();
        assert_eq!(
            klisp_value_new_int(1, &mut arg_val, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let args = [arg_val.cast_const()];
        let mut out_val = ptr::null_mut();
        let mut fuel_used = 0u64;
        assert_eq!(
            klisp_compiled_fn_call(
                pure_fn.0,
                args.as_ptr(),
                1,
                ptr::null(),
                &mut out_val,
                &mut fuel_used,
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        let mut txt_ptr = ptr::null();
        let mut txt_len = 0usize;
        assert_eq!(
            klisp_value_get_text(out_val, &mut txt_ptr, &mut txt_len, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let out_str =
            std::str::from_utf8(std::slice::from_raw_parts(txt_ptr.cast(), txt_len)).unwrap();
        assert_eq!(out_str, "one");
        klisp_value_free(out_val);

        let partial_fn = declared_with(
            &built,
            "partial_with",
            b"(fn [^int id] (with [db/fetch (fn [^int _] \"mocked\")] (let [v (db/fetch id)] (audit/log v) (db/fetch id))))",
        )
        .expect("partial with declares");

        let mut art_str: *mut klisp_string = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_to_artifact_text(partial_fn.0, &mut art_str, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut art_ptr = ptr::null();
        let mut art_len = 0usize;
        klisp_string_get_text(art_str, &mut art_ptr, &mut art_len);
        let art_text =
            std::str::from_utf8(std::slice::from_raw_parts(art_ptr.cast(), art_len)).unwrap();
        assert!(art_text.contains(":version 7"));

        let mut restored_fn: *mut klisp_compiled_fn = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_from_artifact_text(
                art_ptr,
                art_len,
                &mut restored_fn,
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        klisp_string_free(art_str);

        let mut journal = ptr::null_mut();
        let mut cache = ptr::null_mut();
        assert_eq!(
            klisp_journal_new(&mut journal, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_io_cache_new(&mut cache, ptr::null_mut()),
            KLISP_STATUS_OK
        );

        let mut step0 = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_step_cached(
                restored_fn,
                args.as_ptr(),
                1,
                journal,
                cache,
                ptr::null(),
                0,
                &mut step0,
                &mut fuel_used,
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_step_outcome_get_kind(step0), KLISP_STEP_KIND_COMMAND);
        let mut cmd_ptr = ptr::null();
        let mut cmd_len = 0usize;
        assert_eq!(
            klisp_step_outcome_get_command_name(step0, &mut cmd_ptr, &mut cmd_len, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let cmd_name =
            std::str::from_utf8(std::slice::from_raw_parts(cmd_ptr.cast(), cmd_len)).unwrap();
        assert_eq!(cmd_name, "audit/log");
        klisp_step_outcome_free(step0);

        let mut cache_str: *mut klisp_string = ptr::null_mut();
        assert_eq!(
            klisp_io_cache_to_text(cache, &mut cache_str, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let mut c_ptr = ptr::null();
        let mut c_len = 0usize;
        klisp_string_get_text(cache_str, &mut c_ptr, &mut c_len);
        let mut restored_cache = ptr::null_mut();
        assert_eq!(
            klisp_io_cache_from_text(c_ptr, c_len, &mut restored_cache, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        klisp_string_free(cache_str);
        klisp_io_cache_free(cache);

        let mut log_arg = ptr::null_mut();
        let mut unit_val = ptr::null_mut();
        assert_eq!(
            klisp_value_new_text(b"mocked".as_ptr().cast(), 6, &mut log_arg, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_value_new_unit(&mut unit_val, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let log_args = [log_arg.cast_const()];
        assert_eq!(
            klisp_journal_push(
                journal,
                b"audit/log".as_ptr().cast(),
                9,
                log_args.as_ptr(),
                1,
                unit_val,
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        klisp_value_free(log_arg);
        klisp_value_free(unit_val);

        let mut step1 = ptr::null_mut();
        assert_eq!(
            klisp_compiled_fn_step_cached(
                restored_fn,
                args.as_ptr(),
                1,
                journal,
                restored_cache,
                ptr::null(),
                fuel_used,
                &mut step1,
                &mut fuel_used,
                ptr::null_mut(),
            ),
            KLISP_STATUS_OK
        );
        assert_eq!(klisp_step_outcome_get_kind(step1), KLISP_STEP_KIND_DONE);
        let mut done_val = ptr::null_mut();
        assert_eq!(
            klisp_step_outcome_get_value(step1, &mut done_val, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        assert_eq!(
            klisp_value_get_text(done_val, &mut txt_ptr, &mut txt_len, ptr::null_mut()),
            KLISP_STATUS_OK
        );
        let done_str =
            std::str::from_utf8(std::slice::from_raw_parts(txt_ptr.cast(), txt_len)).unwrap();
        assert_eq!(done_str, "mocked");

        klisp_value_free(done_val);
        klisp_step_outcome_free(step1);
        klisp_io_cache_free(restored_cache);
        klisp_journal_free(journal);
        klisp_compiled_fn_free(restored_fn);
        klisp_value_free(arg_val);
    }
}

#[test]
fn given_invalid_effect_arguments_when_registering_then_they_are_refused_without_mutating_builder()
{
    let builder = Builder::new();
    let unit = ty(TypeNode::Unit);

    assert_eq!(
        refused(|error| unsafe {
            klisp_dialect_builder_add_effect(ptr::null_mut(), b"db".as_ptr().cast(), 2, error)
        }),
        "builder is null"
    );
    assert_eq!(
        refused(|error| add_effect(&builder, "", error)),
        "name is empty"
    );
    for invalid in ["io", "fail", "|", "a/b/c"] {
        let msg = refused(|error| add_effect(&builder, invalid, error));
        assert!(msg.contains("invalid IO capability"), "got: {msg}");
        let op_msg = refused(|error| add_effect_op(&builder, invalid, "op", &[], &unit, error));
        assert!(op_msg.contains("invalid IO capability"), "got: {op_msg}");
    }
    assert_eq!(
        refused(|error| add_effect_op(&builder, "db/read", "", &[], &unit, error)),
        "op_name is empty"
    );
    assert_eq!(
        refused(|error| unsafe {
            klisp_dialect_builder_add_effect_op(
                builder.ptr(),
                b"db/read".as_ptr().cast(),
                7,
                b"db/get".as_ptr().cast(),
                6,
                ptr::null(),
                0,
                ptr::null(),
                error,
            )
        }),
        "ret is null"
    );

    let built = builder.build();
    assert!(built.dialect().io_capabilities().is_empty());
    assert!(built.dialect().commands().is_empty());
}
