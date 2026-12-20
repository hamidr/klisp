use std::collections::BTreeSet;

use crate::ir::TypeDefEntry;
use crate::lower::resolve_type_aliases_with_limit;
use crate::syntax::{parse_form, SourceLimits};
#[cfg(feature = "modules")]
use crate::Dialect;
use crate::OpaqueTypeSpec;

fn parse(src: &str) -> crate::syntax::Syntax {
    parse_form(src, SourceLimits::default()).unwrap_or_else(|d| panic!("parse failed: {d:?}"))
}

fn resolve_defs(
    defs: &[(&str, &str)],
    opaque_types: &[OpaqueTypeSpec],
) -> Result<crate::lower::TypeAliases, crate::Diagnostic> {
    let parsed: Vec<(String, crate::syntax::Syntax)> = defs
        .iter()
        .map(|(src_name, code)| ((*src_name).to_string(), parse(code)))
        .collect();
    let mut budget = crate::budget::CompileBudgetGuard::new(None);
    resolve_type_aliases_with_limit(
        &parsed,
        &BTreeSet::new(),
        opaque_types,
        crate::types::DEFAULT_MAX_TYPE_NODES,
        &mut budget,
    )
}

#[test]
fn given_deftype_meta_prefixes_when_valid_then_entry_flags_match() {
    let aliases = resolve_defs(
        &[
            ("a.klisp", "(deftype Plain int)"),
            ("a.klisp", "(deftype ^:private PrivAlias text)"),
            ("a.klisp", "(deftype ^:opaque Email text)"),
            ("a.klisp", "(deftype ^:opaque ^:key UserId text)"),
            ("a.klisp", "(deftype ^:key ^:opaque KeyFirst text)"),
            ("a.klisp", "(deftype ^:opaque ^:ord Score int)"),
            ("a.klisp", "(deftype ^:ord ^:key ^:opaque Full int)"),
        ],
        &[],
    )
    .expect("valid deftype metadata forms must resolve");

    let ir = aliases.ir();
    let plain_id = ir.lookup_str("Plain").expect("Plain");
    assert!(matches!(
        ir.type_defs.get(&plain_id),
        Some(TypeDefEntry::Alias { private: false, .. })
    ));

    let priv_id = ir.lookup_str("PrivAlias").expect("PrivAlias");
    assert!(matches!(
        ir.type_defs.get(&priv_id),
        Some(TypeDefEntry::Alias { private: true, .. })
    ));

    let email_id = ir.lookup_str("Email").expect("Email");
    assert!(matches!(
        ir.type_defs.get(&email_id),
        Some(TypeDefEntry::ScriptOpaque {
            key: false,
            ord: false,
            ..
        })
    ));

    let uid_id = ir.lookup_str("UserId").expect("UserId");
    assert!(matches!(
        ir.type_defs.get(&uid_id),
        Some(TypeDefEntry::ScriptOpaque {
            key: true,
            ord: false,
            ..
        })
    ));

    let kf_id = ir.lookup_str("KeyFirst").expect("KeyFirst");
    assert!(matches!(
        ir.type_defs.get(&kf_id),
        Some(TypeDefEntry::ScriptOpaque {
            key: true,
            ord: false,
            ..
        })
    ));

    let score_id = ir.lookup_str("Score").expect("Score");
    assert!(matches!(
        ir.type_defs.get(&score_id),
        Some(TypeDefEntry::ScriptOpaque {
            key: false,
            ord: true,
            ..
        })
    ));

    let full_id = ir.lookup_str("Full").expect("Full");
    assert!(matches!(
        ir.type_defs.get(&full_id),
        Some(TypeDefEntry::ScriptOpaque {
            key: true,
            ord: true,
            ..
        })
    ));
}

#[test]
fn given_deftype_invalid_meta_prefixes_when_resolved_then_rejected() {
    let cases = [
        (
            "(deftype ^:private ^:opaque Bad text)",
            "cannot combine `^:private` and `^:opaque`",
        ),
        (
            "(deftype ^:opaque ^:private Bad text)",
            "cannot combine `^:private` and `^:opaque`",
        ),
        ("(deftype ^:key Bad text)", "requires `^:opaque`"),
        ("(deftype ^:ord Bad text)", "requires `^:opaque`"),
        ("(deftype ^:private ^:key Bad text)", "requires `^:opaque`"),
        ("(deftype ^:bogus Bad text)", "unknown metadata tag"),
        (
            "(deftype ^:opaque ^:opaque Bad text)",
            "duplicate metadata tag",
        ),
        (
            "(deftype ^:private ^:private Bad text)",
            "duplicate metadata tag",
        ),
        (
            "(deftype ^:opaque ^:key ^:key Bad text)",
            "duplicate metadata tag",
        ),
        (
            "(deftype ^:opaque ^:ord ^:ord Bad text)",
            "duplicate metadata tag",
        ),
        ("(deftype ^int Bad text)", "misplaced"),
        ("(deftype ^(list int) Bad text)", "misplaced"),
    ];
    for (src, expected) in cases {
        let err = resolve_defs(&[("a.klisp", src)], &[])
            .err()
            .unwrap_or_else(|| panic!("expected error for `{src}`"));
        assert!(
            err.message.contains(expected),
            "for `{src}` expected `{expected}` in `{}`",
            err.message
        );
    }
}

#[test]
fn given_recursive_opaque_deftype_when_resolved_then_rejected() {
    let direct_self = resolve_defs(&[("a.klisp", "(deftype ^:opaque Loop Loop)")], &[])
        .err()
        .expect("direct self-recursive opaque deftype must fail");
    assert!(
        direct_self.message.contains("cyclic type definition"),
        "unexpected error: {}",
        direct_self.message
    );

    let direct_opt = resolve_defs(&[("a.klisp", "(deftype ^:opaque Node (option Node))")], &[])
        .err()
        .expect("option self-recursive opaque deftype must fail");
    assert!(
        direct_opt.message.contains("cyclic type definition"),
        "unexpected error: {}",
        direct_opt.message
    );

    let mutual_opaque = resolve_defs(
        &[
            ("a.klisp", "(deftype ^:opaque A B)"),
            ("a.klisp", "(deftype ^:opaque B A)"),
        ],
        &[],
    )
    .err()
    .expect("mutually recursive opaque deftypes must fail");
    assert!(
        mutual_opaque.message.contains("cyclic type definition"),
        "unexpected error: {}",
        mutual_opaque.message
    );

    let mutual_alias = resolve_defs(
        &[
            ("a.klisp", "(deftype ^:opaque A Box)"),
            ("a.klisp", "(deftype Box {:a A})"),
        ],
        &[],
    )
    .err()
    .expect("opaque deftype mutually recursive through alias must fail");
    assert!(
        mutual_alias.message.contains("cyclic type definition"),
        "unexpected error: {}",
        mutual_alias.message
    );
}

#[test]
fn given_defdata_meta_prefixes_when_valid_then_flags_and_declaration_ordinals_preserved() {
    let aliases = resolve_defs(
        &[
            ("a.klisp", "(defdata Plain A B)"),
            ("a.klisp", "(defdata ^:private Priv Only)"),
            ("a.klisp", "(defdata ^:key ^:ord Priority Low Medium High)"),
            (
                "a.klisp",
                "(defdata ^:ord ^:private ^:key Mixed Z (A int) M)",
            ),
        ],
        &[],
    )
    .expect("valid defdata metadata forms must resolve");

    let ir = aliases.ir();
    let plain_id = ir.lookup_str("Plain").expect("Plain");
    assert!(matches!(
        ir.type_defs.get(&plain_id),
        Some(TypeDefEntry::Enum {
            private: false,
            key: false,
            ord: false,
            ..
        })
    ));

    let priv_id = ir.lookup_str("Priv").expect("Priv");
    assert!(matches!(
        ir.type_defs.get(&priv_id),
        Some(TypeDefEntry::Enum {
            private: true,
            key: false,
            ord: false,
            ..
        })
    ));

    let prio_id = ir.lookup_str("Priority").expect("Priority");
    let Some(TypeDefEntry::Enum {
        enum_id,
        private: false,
        key: true,
        ord: true,
        ..
    }) = ir.type_defs.get(&prio_id)
    else {
        panic!("expected Priority enum entry");
    };
    assert_eq!(ir.enum_variant_ordinal(*enum_id, "Low"), Some(0));
    assert_eq!(ir.enum_variant_ordinal(*enum_id, "Medium"), Some(1));
    assert_eq!(ir.enum_variant_ordinal(*enum_id, "High"), Some(2));
    assert_eq!(ir.enum_variant_ordinal(*enum_id, "Missing"), None);

    let mixed_id = ir.lookup_str("Mixed").expect("Mixed");
    let Some(TypeDefEntry::Enum {
        enum_id: mixed_enum_id,
        private: true,
        key: true,
        ord: true,
        ..
    }) = ir.type_defs.get(&mixed_id)
    else {
        panic!("expected Mixed enum entry");
    };
    assert_eq!(ir.enum_variant_ordinal(*mixed_enum_id, "Z"), Some(0));
    assert_eq!(ir.enum_variant_ordinal(*mixed_enum_id, "A"), Some(1));
    assert_eq!(ir.enum_variant_ordinal(*mixed_enum_id, "M"), Some(2));
}

#[test]
fn given_defdata_invalid_meta_prefixes_when_resolved_then_rejected() {
    let opaque_err = resolve_defs(&[("a.klisp", "(defdata ^:opaque Bad A B)")], &[])
        .err()
        .expect("^:opaque on defdata must fail");
    assert!(
        opaque_err.message.contains("^:opaque") && opaque_err.message.contains("deftype ^:opaque"),
        "expected guidance to wrap ^:private defdata in (deftype ^:opaque ...), got: {}",
        opaque_err.message
    );

    let cases = [
        ("(defdata ^:bogus Bad A)", "unknown metadata tag"),
        (
            "(defdata ^:private ^:private Bad A)",
            "duplicate metadata tag",
        ),
        ("(defdata ^:key ^:key Bad A)", "duplicate metadata tag"),
        ("(defdata ^:ord ^:ord Bad A)", "duplicate metadata tag"),
        ("(defdata ^int Bad A)", "misplaced"),
        ("(defdata ^(list int) Bad A)", "misplaced"),
    ];
    for (src, expected) in cases {
        let err = resolve_defs(&[("a.klisp", src)], &[])
            .err()
            .unwrap_or_else(|| panic!("expected error for `{src}`"));
        assert!(
            err.message.contains(expected),
            "for `{src}` expected `{expected}` in `{}`",
            err.message
        );
    }
}

#[test]
fn given_meta_tagged_type_name_collisions_when_resolved_then_rejected() {
    let builtin_cases = [
        "(deftype ^:opaque int text)",
        "(deftype ^:private unit int)",
        "(defdata ^:private text A)",
        "(defdata ^:key unit A)",
    ];
    for src in builtin_cases {
        let err = resolve_defs(&[("a.klisp", src)], &[])
            .err()
            .unwrap_or_else(|| panic!("builtin collision must fail for `{src}`"));
        assert!(
            err.message.contains("shadows builtin type name"),
            "for `{src}` got `{}`",
            err.message
        );
    }

    let host_opaques = [OpaqueTypeSpec::new("Timestamp")];
    for src in [
        "(deftype ^:opaque Timestamp int)",
        "(deftype ^:private Timestamp int)",
        "(defdata ^:private Timestamp Now)",
    ] {
        let err = resolve_defs(&[("a.klisp", src)], &host_opaques)
            .err()
            .unwrap_or_else(|| panic!("host opaque collision must fail for `{src}`"));
        assert!(
            err.message.contains("host opaque type"),
            "for `{src}` got `{}`",
            err.message
        );
    }

    let dup_same = resolve_defs(
        &[
            ("a.klisp", "(deftype ^:opaque Foo int)"),
            ("a.klisp", "(defdata Foo Bar)"),
        ],
        &[],
    )
    .err()
    .expect("deftype ^:opaque colliding with defdata must fail");
    assert!(
        dup_same.message.contains("duplicate type definition"),
        "unexpected error: {}",
        dup_same.message
    );

    let dup_cross = resolve_defs(
        &[
            ("a.klisp", "(deftype ^:private Foo int)"),
            ("b.klisp", "(deftype ^:opaque Foo text)"),
        ],
        &[],
    )
    .err()
    .expect("cross-file type collision must fail");
    assert!(
        dup_cross.message.contains("defined in both"),
        "unexpected error: {}",
        dup_cross.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_def_header_meta_prefixes_when_parsed_then_private_recorded_and_invalid_rejected() {
    let (name, is_private, _) =
        crate::lower::parse_def_header(&parse("(def helper (fn [x] x))")).expect("plain def");
    assert_eq!(name.as_ref(), "helper");
    assert!(!is_private);

    let (name, is_private, _) =
        crate::lower::parse_def_header(&parse("(def ^:private secret (fn [x] x))"))
            .expect("private def");
    assert_eq!(name.as_ref(), "secret");
    assert!(is_private);

    let invalid = [
        ("(def ^:opaque f (fn [x] x))", "not allowed"),
        ("(def ^:key f (fn [x] x))", "not allowed"),
        ("(def ^:ord f (fn [x] x))", "not allowed"),
        ("(def ^:bogus f (fn [x] x))", "unknown metadata tag"),
        (
            "(def ^:private ^:private f (fn [x] x))",
            "duplicate metadata tag",
        ),
        ("(def ^int f (fn [x] x))", "misplaced"),
        ("(def ^(list int) f (fn [x] x))", "misplaced"),
        ("(def f ^:private (fn [x] x))", "unknown type"),
    ];
    for (src, expected) in invalid {
        let err = crate::lower::parse_def_header(&parse(src))
            .err()
            .unwrap_or_else(|| panic!("expected error for `{src}`"));
        assert!(
            err.message.contains(expected),
            "for `{src}` expected `{expected}` in `{}`",
            err.message
        );
    }
}

#[cfg(feature = "modules")]
#[test]
fn given_defn_meta_prefixes_when_declared_in_module_then_private_works_and_invalid_rejected() {
    for dialect in [
        Dialect::new().with_module_prelude(),
        Dialect::new().with_standard_prelude(),
        Dialect::new().prelude(crate::STANDARD_PRELUDE),
    ] {
        let src = r#"
(defn ^:private helper [x] (+ x 1))
(defn ^:private typed-helper ^int [^int x] (+ x 2))
(defn ^:private list-helper ^(list int) [^int x] [x])
(defn pub-fn ^int [^int x] (+ (helper x) (typed-helper x)))
"#;
        crate::declare_module(&dialect, "mod_priv", src).unwrap_or_else(|d| {
            panic!("valid ^:private defn failed: {}", d.render("mod_priv", src))
        });

        let invalid = [
            ("(defn ^:opaque f [x] x)", "not allowed"),
            ("(defn ^:opaque f ^int [^int x] x)", "not allowed"),
            ("(defn ^:key f [x] x)", "not allowed"),
            ("(defn ^:ord f [x] x)", "not allowed"),
            ("(defn ^:bogus f [x] x)", "unknown metadata tag"),
            ("(defn ^:bogus f ^int [^int x] x)", "unknown metadata tag"),
            (
                "(defn ^:private ^:private f [x] x)",
                "duplicate metadata tag",
            ),
            (
                "(defn ^:private ^:private f ^int [^int x] x)",
                "duplicate metadata tag",
            ),
            ("(defn ^:private ^:opaque f [x] x)", "not allowed"),
            ("(defn ^int f [x] x)", "misplaced"),
            ("(defn ^(list int) f [x] x)", "misplaced"),
        ];
        for (bad_src, expected) in invalid {
            let err = crate::declare_module(&dialect, "bad_mod", bad_src)
                .err()
                .unwrap_or_else(|| panic!("expected error for `{bad_src}`"));
            assert!(
                err.message.contains(expected),
                "for `{bad_src}` expected `{expected}` in `{}`",
                err.message
            );
        }
        assert!(
            crate::declare_module(&dialect, "bad_fn_form", "(defn ^:private f (fn [x] x))")
                .is_err(),
            "defn without parameter vector must still be refused"
        );
    }
}
