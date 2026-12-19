use crate::{declare_with, Dialect, OpaqueTypeSpec};

#[test]
fn given_opaque_type_spec_when_built_then_flags_and_accessors_match() {
    let spec = OpaqueTypeSpec::new("Timestamp");
    assert_eq!(spec.name(), "Timestamp");
    assert!(!spec.is_key());
    assert!(!spec.is_ord());

    let keyed = OpaqueTypeSpec::new("pg/uuid").with_key(true);
    assert_eq!(keyed.name(), "pg/uuid");
    assert!(keyed.is_key());
    assert!(!keyed.is_ord());

    let ordered = OpaqueTypeSpec::new("Decimal").with_key(true).with_ord(true);
    assert_eq!(ordered.name(), "Decimal");
    assert!(ordered.is_key());
    assert!(ordered.is_ord());
}

#[test]
fn given_valid_unqualified_and_namespaced_opaque_types_when_registered_then_validation_and_declare_succeed(
) {
    let dialect = Dialect::new()
        .opaque_type(OpaqueTypeSpec::new("Timestamp").with_ord(true))
        .opaque_type(
            OpaqueTypeSpec::new("pg/timestamptz")
                .with_key(true)
                .with_ord(true),
        )
        .opaque_type(OpaqueTypeSpec::new("Uuid").with_key(true));

    assert_eq!(dialect.opaque_types().len(), 3);
    assert_eq!(dialect.opaque_types()[1].name(), "pg/timestamptz");
    assert!(dialect.validate_opaque_types().is_ok());

    let compiled = declare_with(&dialect, "id", "(fn [^int x] x)");
    assert!(compiled.is_ok(), "unexpected error: {compiled:?}");
}

#[test]
fn given_builtin_type_name_when_registered_as_opaque_then_validation_and_declare_reject_it() {
    for builtin in [
        "int", "float", "text", "bool", "char", "unit", "option", "list", "tuple", "map", "set",
        "io", "pipe", "open", "_",
    ] {
        let dialect = Dialect::new().opaque_type(OpaqueTypeSpec::new(builtin));
        let err = dialect
            .validate_opaque_types()
            .expect_err(&format!("builtin `{builtin}` must be rejected"));
        assert!(
            err.message.contains(builtin),
            "expected `{builtin}` in error: {}",
            err.message
        );
        let decl_err = declare_with(&dialect, "f", "(fn [^int x] x)")
            .expect_err(&format!("declare_with must reject builtin `{builtin}`"));
        assert!(decl_err.message.contains(builtin));
    }
}

#[test]
fn given_duplicate_opaque_type_name_when_registered_then_validation_and_declare_reject_it() {
    let dialect = Dialect::new()
        .opaque_type(OpaqueTypeSpec::new("pg/timestamptz"))
        .opaque_type(OpaqueTypeSpec::new("pg/timestamptz").with_key(true));

    let err = dialect
        .validate_opaque_types()
        .expect_err("duplicate opaque type must be rejected");
    assert!(
        err.message.contains("duplicate") && err.message.contains("pg/timestamptz"),
        "unexpected error: {}",
        err.message
    );

    let decl_err = declare_with(&dialect, "f", "(fn [^int x] x)")
        .expect_err("declare_with must reject duplicate opaque type");
    assert!(decl_err.message.contains("pg/timestamptz"));
}

#[test]
fn given_invalid_opaque_type_names_when_registered_then_validation_rejects_each() {
    for bad in [
        "",
        " ",
        "Timestamp ",
        " Timestamp",
        "two words",
        ":keyword",
        "123",
        "true",
        "false",
        "nil",
        "/",
        "/foo",
        "foo/",
        "foo//bar",
        "a/b/c",
        "(list int)",
        "^Timestamp",
        "'Timestamp",
    ] {
        let dialect = Dialect::new().opaque_type(OpaqueTypeSpec::new(bad));
        assert!(
            dialect.validate_opaque_types().is_err(),
            "invalid opaque name `{bad}` must be rejected"
        );
    }
}

#[cfg(feature = "include")]
#[test]
fn given_deftype_or_defdata_colliding_with_opaque_type_in_declaration_then_declare_rejects_it() {
    let dialect = Dialect::new()
        .opaque_type(OpaqueTypeSpec::new("Timestamp"))
        .opaque_type(OpaqueTypeSpec::new("pg/timestamptz"))
        .with_loader(|name| match name {
            "collide_deftype" => Ok("(deftype Timestamp int)".to_string()),
            "collide_ns_deftype" => Ok("(deftype pg/timestamptz text)".to_string()),
            "collide_defdata" => Ok("(defdata Timestamp Now)".to_string()),
            other => Err(format!("missing {other}")),
        });

    let err = declare_with(
        &dialect,
        "f",
        r#"(include "collide_deftype") (fn [^int x] x)"#,
    )
    .expect_err("deftype colliding with opaque type must be rejected");
    assert!(
        err.message.contains("Timestamp") && err.message.contains("opaque"),
        "unexpected error: {}",
        err.message
    );

    let err = declare_with(
        &dialect,
        "f",
        r#"(include "collide_ns_deftype") (fn [^int x] x)"#,
    )
    .expect_err("namespaced deftype colliding with opaque type must be rejected");
    assert!(
        err.message.contains("pg/timestamptz") && err.message.contains("opaque"),
        "unexpected error: {}",
        err.message
    );

    let err = declare_with(
        &dialect,
        "f",
        r#"(include "collide_defdata") (fn [^int x] x)"#,
    )
    .expect_err("defdata colliding with opaque type must be rejected");
    assert!(
        err.message.contains("Timestamp") && err.message.contains("opaque"),
        "unexpected error: {}",
        err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_deftype_or_defdata_colliding_with_opaque_type_in_module_then_declare_module_rejects_it() {
    use crate::declare_module;

    let dialect = Dialect::new()
        .opaque_type(OpaqueTypeSpec::new("Timestamp"))
        .opaque_type(OpaqueTypeSpec::new("pg/timestamptz"));

    let err = declare_module(
        &dialect,
        "m",
        r#"(deftype Timestamp int) (def f (fn [^int x] x))"#,
    )
    .expect_err("module deftype colliding with opaque type must be rejected");
    assert!(
        err.message.contains("Timestamp") && err.message.contains("opaque"),
        "unexpected error: {}",
        err.message
    );

    let err = declare_module(
        &dialect,
        "m",
        r#"(deftype pg/timestamptz text) (def f (fn [^int x] x))"#,
    )
    .expect_err("module namespaced deftype colliding with opaque type must be rejected");
    assert!(
        err.message.contains("pg/timestamptz") && err.message.contains("opaque"),
        "unexpected error: {}",
        err.message
    );

    let err = declare_module(
        &dialect,
        "m",
        r#"(defdata Timestamp Now) (def f (fn [^int x] x))"#,
    )
    .expect_err("module defdata colliding with opaque type must be rejected");
    assert!(
        err.message.contains("Timestamp") && err.message.contains("opaque"),
        "unexpected error: {}",
        err.message
    );

    let dup_dialect = Dialect::new()
        .opaque_type(OpaqueTypeSpec::new("Uuid"))
        .opaque_type(OpaqueTypeSpec::new("Uuid"));
    let err = declare_module(&dup_dialect, "m", r#"(def f (fn [^int x] x))"#)
        .expect_err("module with duplicate opaque type on dialect must be rejected");
    assert!(err.message.contains("Uuid"));
}
