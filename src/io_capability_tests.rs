use crate::{
    declare_with, BoundaryType, CommandSig, CommandType, DiagnosticKind, Dialect, EffectPolicy,
    Effects, IoPolicy, SignatureContract,
};
use std::collections::BTreeSet;

#[test]
fn given_command_sig_new_when_inspected_then_io_caps_is_empty() {
    let sig = CommandSig::new("db/query", vec![], CommandType::unit());
    assert!(sig.io_caps.is_empty());
}

#[test]
fn given_command_sig_builders_when_adding_capabilities_then_io_caps_is_deduplicated_and_sorted() {
    let sig = CommandSig::new("db/query", vec![], CommandType::unit())
        .with_io_capability("db/write")
        .with_io_capabilities(["db/read", "db/write", "audit"]);
    let expected: BTreeSet<String> = ["audit", "db/read", "db/write"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(sig.io_caps, expected);
}

#[test]
fn given_invalid_io_capability_names_when_validating_command_or_dialect_then_rejected() {
    for good in [
        "net",
        "clock",
        "db/read",
        "db/write",
        "fs/read",
        "payment/charge",
        "http-get",
        "audit_log",
    ] {
        let sig = CommandSig::new("cmd", vec![], CommandType::unit()).with_io_capability(good);
        assert!(
            sig.validate("command").is_ok(),
            "valid capability `{good}` must be accepted"
        );
        let dialect = Dialect::new().io_capability(good);
        assert!(
            dialect.validate_io_capabilities().is_ok(),
            "valid dialect capability `{good}` must be accepted"
        );
    }

    for bad in [
        "",
        " ",
        "db/read ",
        " db/read",
        "two words",
        ":keyword",
        "123",
        "true",
        "false",
        "nil",
        "io",
        "fail",
        "|",
        "/",
        "/foo",
        "foo/",
        "foo//bar",
        "a/b/c",
        "^cap",
        "(list int)",
        "'cap",
    ] {
        let sig = CommandSig::new("cmd", vec![], CommandType::unit()).with_io_capability(bad);
        assert!(
            sig.validate("command").is_err(),
            "invalid command capability `{bad}` must be rejected"
        );
        let dialect = Dialect::new().io_capability(bad);
        assert!(
            dialect.validate_io_capabilities().is_err(),
            "invalid dialect capability `{bad}` must be rejected"
        );
    }
}

#[test]
fn given_command_with_invalid_io_capability_when_declaring_then_rejected() {
    let dialect = Dialect::new()
        .command(CommandSig::new("db/get", vec![], CommandType::unit()).with_io_capability("io"));
    let err = declare_with(&dialect, "f", "(fn [] (db/get))").unwrap_err();
    assert!(
        err.message.contains("invalid IO capability"),
        "unexpected error: {err:?}"
    );
}

#[test]
fn given_dialect_with_invalid_io_capability_when_declaring_then_rejected() {
    let dialect = Dialect::new().io_capability("bad cap");
    let err = declare_with(&dialect, "f", "(fn [x] (+ x 1))").unwrap_err();
    assert!(
        err.message.contains("invalid IO capability"),
        "unexpected error: {err:?}"
    );
}

#[test]
fn given_effects_with_io_untagged_and_io_caps_when_formatted_then_matches_adr_054_display() {
    let pure = Effects::default();
    assert!(pure.is_pure());
    assert_eq!(pure.to_string(), "");

    let untagged = Effects {
        io: true,
        io_untagged: true,
        io_caps: BTreeSet::new(),
        fails: Vec::new(),
    };
    assert!(!untagged.is_pure());
    assert_eq!(untagged.to_string(), "! {io}");

    let single_cap = Effects {
        io: true,
        io_untagged: false,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: Vec::new(),
    };
    assert!(!single_cap.is_pure());
    assert_eq!(single_cap.to_string(), "! {db/read}");

    let multi_cap = Effects {
        io: true,
        io_untagged: false,
        io_caps: BTreeSet::from(["db/write".to_string(), "db/read".to_string()]),
        fails: Vec::new(),
    };
    assert_eq!(multi_cap.to_string(), "! {db/read, db/write}");

    let untagged_and_cap = Effects {
        io: true,
        io_untagged: true,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: Vec::new(),
    };
    assert_eq!(untagged_and_cap.to_string(), "! {io, db/read}");

    let cap_and_fail = Effects {
        io: true,
        io_untagged: false,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: vec![BoundaryType::Text],
    };
    assert_eq!(cap_and_fail.to_string(), "! {db/read, fail text}");

    let untagged_cap_fail = Effects {
        io: true,
        io_untagged: true,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: vec![BoundaryType::Text],
    };
    assert_eq!(untagged_cap_fail.to_string(), "! {io, db/read, fail text}");
}

#[test]
fn given_io_policy_allowed_capabilities_when_checking_effects_then_enforces_fail_closed_subset() {
    let policy = IoPolicy::allowed_capabilities(["db/read", "clock"]);
    assert_eq!(
        policy,
        IoPolicy::AllowedCapabilities(BTreeSet::from(["clock".to_string(), "db/read".to_string()]))
    );

    let pure = Effects::default();
    assert!(policy.allows_effects(&pure));
    assert!(IoPolicy::AllowedCapabilities(BTreeSet::new()).allows_effects(&pure));

    let read_only = Effects {
        io: true,
        io_untagged: false,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: Vec::new(),
    };
    assert!(policy.allows_effects(&read_only));

    let read_write = Effects {
        io: true,
        io_untagged: false,
        io_caps: BTreeSet::from(["db/read".to_string(), "db/write".to_string()]),
        fails: Vec::new(),
    };
    assert!(!policy.allows_effects(&read_write));

    let read_and_untagged = Effects {
        io: true,
        io_untagged: true,
        io_caps: BTreeSet::from(["db/read".to_string()]),
        fails: Vec::new(),
    };
    assert!(!policy.allows_effects(&read_and_untagged));

    let untagged = Effects {
        io: true,
        io_untagged: true,
        io_caps: BTreeSet::new(),
        fails: Vec::new(),
    };
    assert!(!policy.allows_effects(&untagged));
}

#[test]
fn given_contract_with_allowed_capabilities_when_declaring_pure_or_untagged_io_or_invalid_cap_then_enforces_policy(
) {
    let contract = SignatureContract::new()
        .with_effects(EffectPolicy::new().with_io(IoPolicy::allowed_capabilities(["db/read"])));
    let dialect = Dialect::new()
        .command(CommandSig::new("raw/io", vec![], CommandType::unit()))
        .with_contract(contract);

    let pure_fn = declare_with(&dialect, "pure_fn", "(fn [x] (+ x 1))").unwrap();
    assert!(pure_fn.signature().effects.is_pure());

    let untagged_err = declare_with(&dialect, "untagged_fn", "(fn [] (raw/io))").unwrap_err();
    assert_eq!(untagged_err.kind, DiagnosticKind::Contract);

    let bad_contract = SignatureContract::new().with_effects(EffectPolicy::new().with_io(
        IoPolicy::AllowedCapabilities(BTreeSet::from(["io".to_string()])),
    ));
    let bad_dialect = Dialect::new().with_contract(bad_contract);
    let bad_err = declare_with(&bad_dialect, "f", "(fn [x] (+ x 1))").unwrap_err();
    assert_eq!(bad_err.kind, DiagnosticKind::Contract);
    assert!(
        bad_err.message.contains("invalid IO capability"),
        "unexpected error: {bad_err:?}"
    );
}
