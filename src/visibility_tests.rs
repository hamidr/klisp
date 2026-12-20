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

#[cfg(all(feature = "modules", feature = "include"))]
fn dialect_with_files(files: &'static [(&'static str, &'static str)]) -> Dialect {
    Dialect::new()
        .with_module_prelude()
        .with_loader(move |name| {
            files
                .iter()
                .find(|&&(k, _)| k == name)
                .map(|&(_, v)| v.to_string())
                .ok_or_else(|| format!("missing file `{name}`"))
        })
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn given_private_defn_and_def_when_used_locally_then_ok_and_excluded_from_module_and_rejected_cross_file(
) {
    let dialect = dialect_with_files(&[(
        "lib.klisp",
        r#"
(def ^:private base (fn ^int [^int x] (+ x 10)))
(defn ^:private secret-add ^int [^int x] (base x))
(defn public-add ^int [^int x] (secret-add x))
"#,
    )]);
    let m = crate::declare_module(
        &dialect,
        "main.klisp",
        r#"
(include "lib.klisp")
(defn entry ^int [^int x] (public-add x))
"#,
    )
    .expect("public-add should be callable from main.klisp");
    assert!(m.get("entry").is_some());
    assert!(m.get("public-add").is_some());
    assert!(
        m.get("secret-add").is_none(),
        "^:private defn must be excluded from Module::get"
    );
    assert!(
        m.get("base").is_none(),
        "^:private def must be excluded from Module::get"
    );
    assert!(!m.functions().contains_key("secret-add"));
    assert!(!m.functions().contains_key("base"));

    let out = m.get("entry").unwrap().call(
        &[crate::Value::Int(5)],
        &crate::Limits::unbounded(crate::DEFAULT_FUEL),
    );
    assert_eq!(out.result.unwrap(), crate::Value::Int(15));

    let err_defn = crate::declare_module(
        &dialect,
        "main.klisp",
        r#"
(include "lib.klisp")
(defn bad ^int [^int x] (secret-add x))
"#,
    )
    .expect_err("cross-file call to ^:private defn must fail");
    assert!(
        err_defn.message.contains("secret-add") && err_defn.message.contains("lib.klisp"),
        "unexpected error: {}",
        err_defn.message
    );

    let err_def = crate::declare_module(
        &dialect,
        "main.klisp",
        r#"
(include "lib.klisp")
(defn bad ^int [^int x] (base x))
"#,
    )
    .expect_err("cross-file call to ^:private def must fail");
    assert!(
        err_def.message.contains("base") && err_def.message.contains("lib.klisp"),
        "unexpected error: {}",
        err_def.message
    );
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn given_private_deftype_and_defdata_when_referenced_cross_file_then_rejected() {
    let dialect = dialect_with_files(&[(
        "types.klisp",
        r#"
(deftype ^:private SecretAlias int)
(defdata ^:private SecretState Idle (Active int))
(defn use-local ^int [^SecretAlias n]
  (let [s (SecretState/Active n)]
    (match s
      SecretState/Idle 0
      (SecretState/Active v) v)))
"#,
    )]);
    let m = crate::declare_module(
        &dialect,
        "main.klisp",
        r#"
(include "types.klisp")
(defn ok ^int [^int x] (use-local x))
"#,
    )
    .expect("private types should work inside their defining file");
    let out = m.get("ok").unwrap().call(
        &[crate::Value::Int(7)],
        &crate::Limits::unbounded(crate::DEFAULT_FUEL),
    );
    assert_eq!(out.result.unwrap(), crate::Value::Int(7));

    let bad_cases = [
        r#"(include "types.klisp") (defn bad ^int [^SecretAlias x] x)"#,
        r#"(include "types.klisp") (deftype Leak SecretAlias) (defn f ^int [^int x] x)"#,
        r#"(include "types.klisp") (defdata Wrap (W SecretAlias)) (defn f ^int [^int x] x)"#,
        r#"(include "types.klisp") (defn bad ^int [^SecretState s] 0)"#,
        r#"(include "types.klisp") (defn bad ^int [^int x] (match (SecretState/Active x) SecretState/Idle 0 (SecretState/Active n) n))"#,
        r#"(include "types.klisp") (defn bad ^int [^int x] (let [v SecretState/Idle] x))"#,
        r#"(include "types.klisp") (defsig bad [SecretAlias] -> int) (defn bad [x] x)"#,
    ];
    for src in bad_cases {
        let err = crate::declare_module(&dialect, "main.klisp", src)
            .err()
            .unwrap_or_else(|| panic!("expected cross-file private type error for `{src}`"));
        assert!(
            err.message.contains("private") && err.message.contains("types.klisp"),
            "for `{src}` expected private + types.klisp, got: {}",
            err.message
        );
    }
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn given_opaque_deftype_when_used_locally_and_cross_file_then_encapsulation_and_capabilities_hold()
{
    let dialect = dialect_with_files(&[(
        "domain.klisp",
        r#"
(deftype ^:opaque ^:key Email text)
(deftype ^:opaque ^:key ^:ord Score int)
(deftype ^:opaque Token text)

(defn make-email ^Email [^text s] (Email s))
(defn email-text ^text [^Email e] (match e (Email s) s))
(defn make-score ^Score [^int n] (Score n))
(defn score-val ^int [^Score s] (match s (Score n) n))
(defn make-token ^Token [^text s] (Token s))
(defn token-text ^text [^Token t] (match t (Token s) s))
"#,
    )]);
    let m = crate::declare_module(
        &dialect,
        "app.klisp",
        r#"
(include "domain.klisp")
(defn same-email ^bool [^Email a ^Email b] (= a b))
(defn diff-token ^bool [^Token a ^Token b] (!= a b))
(defn pass-email ^Email [^Email e] (match e x x))
(defn lookup-email ^int [^(map Email int) tbl ^Email k]
  (match (get tbl k)
    nil 0
    (some n) n))
(defn email-in-set ^bool [^(set Email) s ^Email e] (contains s e))
(defn score-lt ^bool [^Score a ^Score b] (< a b))
(defn score-ge ^bool [^Score a ^Score b] (>= a b))
(defn score-map-get ^int [^(map Score int) tbl ^Score k]
  (match (get tbl k)
    nil 0
    (some n) n))
(defn roundtrip-email ^text [^text raw] (email-text (pass-email (make-email raw))))
"#,
    )
    .expect("valid opaque usage across files should compile");

    let limits = crate::Limits::unbounded(crate::DEFAULT_FUEL);
    let rt = m
        .get("roundtrip-email")
        .unwrap()
        .call(&[crate::Value::text("a@b.c")], &limits);
    assert_eq!(rt.result.unwrap(), crate::Value::text("a@b.c"));

    let s1 = crate::Value::variant("Score", "Score", Some(crate::Value::Int(10)));
    let s2 = crate::Value::variant("Score", "Score", Some(crate::Value::Int(20)));
    assert_eq!(
        m.get("score-lt")
            .unwrap()
            .call(&[s1.clone(), s2.clone()], &limits)
            .result
            .unwrap(),
        crate::Value::Bool(true)
    );
    assert_eq!(
        m.get("score-ge")
            .unwrap()
            .call(&[s2, s1], &limits)
            .result
            .unwrap(),
        crate::Value::Bool(true)
    );

    let bad_cross_file = [
        (
            r#"(include "domain.klisp") (defn bad ^Email [^text s] (Email s))"#,
            "Email",
            "domain.klisp",
        ),
        (
            r#"(include "domain.klisp") (defn bad ^text [^Email e] (match e (Email s) s))"#,
            "Email",
            "domain.klisp",
        ),
        (
            r#"(include "domain.klisp") (defn bad ^(list Email) [^(list text) xs] (map Email xs))"#,
            "Email",
            "domain.klisp",
        ),
        (
            r#"(include "domain.klisp") (defn bad ^bool [^Email a ^Email b] (< a b))"#,
            "Email",
            "ordering",
        ),
        (
            r#"(include "domain.klisp") (defn bad ^bool [^Token a ^Token b] (< a b))"#,
            "Token",
            "ordering",
        ),
        (
            r#"(include "domain.klisp") (defn bad ^bool [^(set Token) s ^Token t] (contains s t))"#,
            "Token",
            "set element",
        ),
        (
            r#"(include "domain.klisp") (defn bad ^int [^Token t] (match (get (hmap t 1) t) nil 0 (some n) n))"#,
            "Token",
            "map keys",
        ),
    ];
    for (src, needle1, needle2) in bad_cross_file {
        let err = crate::declare_module(&dialect, "app.klisp", src)
            .err()
            .unwrap_or_else(|| panic!("expected compile error for `{src}`"));
        assert!(
            err.message.contains(needle1) || err.message.contains(needle2),
            "for `{src}` expected `{needle1}`/`{needle2}`, got: {}",
            err.message
        );
    }
}

#[cfg(feature = "modules")]
#[test]
fn given_key_ord_defdata_when_compared_and_used_as_keys_then_declaration_order_holds() {
    let dialect = Dialect::new().with_module_prelude();
    let m = crate::declare_module(
        &dialect,
        "prio.klisp",
        r#"
(defdata ^:key ^:ord Priority Low Medium High)
(defdata ^:key ^:ord Tagged (A int) (B text))
(defdata Plain One Two)

(defn prio-lt ^bool [^Priority a ^Priority b] (< a b))
(defn prio-le ^bool [^Priority a ^Priority b] (<= a b))
(defn prio-gt ^bool [^Priority a ^Priority b] (> a b))
(defn prio-ge ^bool [^Priority a ^Priority b] (>= a b))
(defn check-order ^bool []
  (and (< Priority/Low Priority/Medium)
       (< Priority/Medium Priority/High)
       (< Priority/Low Priority/High)
       (not (< Priority/High Priority/Low))
       (< (Tagged/A 1) (Tagged/A 2))
       (< (Tagged/A 99) (Tagged/B "a"))))
(defn prio-map ^int [^Priority p]
  (let [tbl (hmap Priority/Low 1 Priority/Medium 2 Priority/High 3)]
    (match (get tbl p)
      nil 0
      (some n) n)))
(defn prio-set-has ^bool [^Priority p]
  (contains #{Priority/Low Priority/High} p))
"#,
    )
    .expect("valid ^:key ^:ord defdata module should compile");

    let limits = crate::Limits::unbounded(crate::DEFAULT_FUEL);
    assert_eq!(
        m.get("check-order")
            .unwrap()
            .call(&[], &limits)
            .result
            .unwrap(),
        crate::Value::Bool(true)
    );
    assert_eq!(
        m.get("prio-map")
            .unwrap()
            .call(
                &[crate::Value::variant_with_ordinal(
                    "Priority", "Medium", 1, None
                )],
                &limits
            )
            .result
            .unwrap(),
        crate::Value::Int(2)
    );
    assert_eq!(
        m.get("prio-set-has")
            .unwrap()
            .call(
                &[crate::Value::variant_with_ordinal(
                    "Priority", "High", 2, None
                )],
                &limits
            )
            .result
            .unwrap(),
        crate::Value::Bool(true)
    );
    assert_eq!(
        m.get("prio-set-has")
            .unwrap()
            .call(
                &[crate::Value::variant_with_ordinal(
                    "Priority", "Medium", 1, None
                )],
                &limits
            )
            .result
            .unwrap(),
        crate::Value::Bool(false)
    );

    let invalid_uses = [
        r#"(defdata Plain One Two) (defn bad ^bool [^Plain a ^Plain b] (< a b))"#,
        r#"(defdata Plain One Two) (defn bad ^bool [^Plain a] (contains #{a} a))"#,
        r#"(defdata ^:key BadFloat (F float)) (defn f ^int [^int x] x)"#,
        r#"(defdata ^:key BadList (L (list int))) (defn f ^int [^int x] x)"#,
        r#"(defdata ^:key BadRec (R {:a int})) (defn f ^int [^int x] x)"#,
        r#"(defdata ^:ord BadList (L (list int))) (defn f ^int [^int x] x)"#,
        r#"(defdata ^:ord BadRec (R {:a int})) (defn f ^int [^int x] x)"#,
        r#"(deftype ^:opaque ^:key BadOpaqueFloat float) (defn f ^int [^int x] x)"#,
        r#"(deftype ^:opaque ^:key BadOpaqueRec {:a int}) (defn f ^int [^int x] x)"#,
        r#"(deftype ^:opaque ^:key BadOpaqueFn (fn [int] int)) (defn f ^int [^int x] x)"#,
        r#"(deftype ^:opaque ^:ord BadOpaqueList (list int)) (defn f ^int [^int x] x)"#,
        r#"(deftype ^:opaque ^:ord BadOpaqueFn (fn [int] int)) (defn f ^int [^int x] x)"#,
        r#"(defdata ^:key RecKey (Node RecKey) Leaf) (defn f ^int [^int x] x)"#,
        r#"(defdata ^:ord RecOrd (Node RecOrd) Leaf) (defn f ^int [^int x] x)"#,
    ];
    for src in invalid_uses {
        assert!(
            crate::declare_module(&dialect, "bad.klisp", src).is_err(),
            "expected compile error for `{src}`"
        );
    }
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn given_opaque_multi_variant_adt_pattern_when_used_then_exhaustive_locally_and_opaque_outside() {
    let dialect = dialect_with_files(&[(
        "payment.klisp",
        r#"
(defdata ^:private PaymentInner Pending (Paid int) Failed)
(deftype ^:opaque PaymentState PaymentInner)

(defn new-payment ^PaymentState [] (PaymentState PaymentInner/Pending))
(defn mark-paid ^PaymentState [^int cents] (PaymentState (PaymentInner/Paid cents)))
(defn describe ^int [^PaymentState st]
  (match st
    (PaymentState PaymentInner/Pending) 0
    (PaymentState (PaymentInner/Paid n)) n
    (PaymentState PaymentInner/Failed) -1))
"#,
    )]);
    let m = crate::declare_module(
        &dialect,
        "checkout.klisp",
        r#"
(include "payment.klisp")
(defn run-checkout ^int [^int cents] (describe (mark-paid cents)))
"#,
    )
    .expect("opaque multi-variant ADT pattern should compile and be exhaustive");
    let out = m.get("run-checkout").unwrap().call(
        &[crate::Value::Int(42)],
        &crate::Limits::unbounded(crate::DEFAULT_FUEL),
    );
    assert_eq!(out.result.unwrap(), crate::Value::Int(42));

    assert!(
        crate::declare_module(
            &dialect,
            "checkout.klisp",
            r#"(include "payment.klisp") (defn bad ^text [^PaymentState s] (match s (PaymentState _) "x"))"#,
        )
        .is_err(),
        "cross-file match on opaque ADT wrapper must fail"
    );
    assert!(
        crate::declare_module(
            &Dialect::new().with_module_prelude(),
            "inexhaustive.klisp",
            r#"
(defdata ^:private PaymentInner Pending (Paid int) Failed)
(deftype ^:opaque PaymentState PaymentInner)
(defn bad ^text [^PaymentState st]
  (match st
    (PaymentState PaymentInner/Pending) "pending"
    (PaymentState (PaymentInner/Paid n)) (str "paid:" (to-text n))))
"#,
        )
        .is_err(),
        "missing inner variant inside opaque match must fail exhaustiveness"
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_non_boundary_opaque_deftype_when_declared_then_exposing_fn_stays_module_private() {
    let dialect = Dialect::new().with_module_prelude();
    let m = crate::declare_module(
        &dialect,
        "fnbox.klisp",
        r#"
(deftype ^:opaque FnBox (fn [int] int))
(defn wrap-inc ^FnBox [] (FnBox (fn [x] (+ x 1))))
(defn apply-box ^int [^FnBox b ^int x]
  (match b
    (FnBox f) (f x)))
(defn public-inc ^int [^int x] (apply-box (wrap-inc) x))
"#,
    )
    .expect("non-boundary opaque deftype should compile inside module");
    assert!(m.get("public-inc").is_some());
    assert!(
        m.get("wrap-inc").is_none(),
        "function returning non-boundary ScriptOpaque must stay module-private"
    );
    assert!(
        m.get("apply-box").is_none(),
        "function taking non-boundary ScriptOpaque must stay module-private"
    );
    let out = m.get("public-inc").unwrap().call(
        &[crate::Value::Int(41)],
        &crate::Limits::unbounded(crate::DEFAULT_FUEL),
    );
    assert_eq!(out.result.unwrap(), crate::Value::Int(42));
}

#[cfg(feature = "modules")]
#[test]
fn given_script_opaque_and_keyed_enum_at_host_boundary_then_signature_and_call_validate_nominally()
{
    use crate::{BoundaryType, KeyType, Limits, Value, DEFAULT_FUEL};
    use std::collections::BTreeMap;

    let dialect = Dialect::new().with_module_prelude();
    let m = crate::declare_module(
        &dialect,
        "boundary.klisp",
        r#"
(deftype ^:opaque ^:key Email text)
(defdata ^:key ^:ord Priority Low High)
(defn echo-email ^Email [^Email e] e)
(defn map-email ^(map Email int) [^(map Email int) tbl] tbl)
(defn set-prio ^(set Priority) [^(set Priority) s] s)
"#,
    )
    .expect("boundary module should compile");

    let echo = m.get("echo-email").expect("echo-email");
    let expected_email = BoundaryType::script_opaque("Email", BoundaryType::Text);
    assert_eq!(echo.signature().params, vec![expected_email.clone()]);
    assert_eq!(echo.signature().ret, expected_email);

    let map_fn = m.get("map-email").expect("map-email");
    let expected_map = BoundaryType::map(
        KeyType::script_opaque("Email", KeyType::Text),
        BoundaryType::Int,
    );
    assert_eq!(map_fn.signature().params, vec![expected_map.clone()]);
    assert_eq!(map_fn.signature().ret, expected_map);

    let set_fn = m.get("set-prio").expect("set-prio");
    let expected_set = BoundaryType::set(KeyType::enum_type(
        "Priority",
        BTreeMap::from([("High".to_string(), None), ("Low".to_string(), None)]),
    ));
    assert_eq!(set_fn.signature().params, vec![expected_set.clone()]);
    assert_eq!(set_fn.signature().ret, expected_set);

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let valid_email = Value::variant("Email", "Email", Some(Value::text("a@b.c")));
    assert_eq!(
        echo.call(std::slice::from_ref(&valid_email), &limits)
            .result
            .unwrap(),
        valid_email
    );
    assert!(
        echo.call(&[Value::text("a@b.c")], &limits).result.is_err(),
        "raw underlying text must be rejected at host boundary"
    );
    assert!(
        echo.call(
            &[Value::variant("Other", "Other", Some(Value::text("a@b.c")))],
            &limits
        )
        .result
        .is_err(),
        "wrong enum_name must be rejected at host boundary"
    );
}

#[test]
fn given_variant_keys_with_ordinals_and_nesting_when_edn_round_tripped_then_values_maps_sets_journals_and_caches_match(
) {
    use crate::io::{CachedSnapshot, IoCache, Journal};
    use crate::{Key, Value};

    let low = Key::variant_with_ordinal("Priority", "Low", 0, None);
    let med = Key::variant_with_ordinal("Priority", "Medium", 1, None);
    let high = Key::variant_with_ordinal("Priority", "High", 2, None);
    let email = Key::variant(
        "Email",
        "Email",
        Some(Key::Text(std::sync::Arc::from("a@b.c"))),
    );
    let nested = Key::variant_with_ordinal(
        "Envelope",
        "Tagged",
        2,
        Some(Key::variant_with_ordinal(
            "Priority",
            "Medium",
            1,
            Some(email.clone()),
        )),
    );

    let mut prio_map = imbl::OrdMap::new();
    prio_map.insert(low.clone(), Value::Int(1));
    prio_map.insert(med.clone(), Value::Int(2));
    prio_map.insert(high.clone(), Value::Int(3));
    let prio_map_val = Value::Map(prio_map);

    let mut email_map = imbl::OrdMap::new();
    email_map.insert(email.clone(), Value::text("alice"));
    let email_map_val = Value::Map(email_map);

    let mut key_set = imbl::OrdSet::new();
    key_set.insert(low.clone());
    key_set.insert(med.clone());
    key_set.insert(high.clone());
    key_set.insert(nested.clone());
    let key_set_val = Value::Set(key_set);

    let med_val = Value::variant_with_ordinal("Priority", "Medium", 1, None);
    let high_val = Value::variant_with_ordinal("Priority", "High", 2, None);

    let limits = SourceLimits::default();
    for val in [
        &prio_map_val,
        &email_map_val,
        &key_set_val,
        &med_val,
        &high_val,
    ] {
        let text = val.to_edn_text();
        let decoded = Value::from_edn_text_with(&text, limits)
            .unwrap_or_else(|e| panic!("failed to decode EDN `{text}`: {e}"));
        assert_eq!(&decoded, val, "EDN round-trip mismatch for `{text}`");
    }

    let decoded_med = Value::from_edn_text(&med_val.to_edn_text()).expect("decode med");
    let decoded_high = Value::from_edn_text(&high_val.to_edn_text()).expect("decode high");
    assert_eq!(
        decoded_med.compare(&decoded_high),
        Some(std::cmp::Ordering::Less),
        "decoded variant ordinal must preserve Medium < High"
    );

    let decoded_map = Value::from_edn_text(&prio_map_val.to_edn_text()).expect("decode prio_map");
    match &decoded_map {
        Value::Map(m) => {
            assert_eq!(m.get(&med), Some(&Value::Int(2)));
            assert_eq!(m.get(&high), Some(&Value::Int(3)));
        }
        other => panic!("expected map, got {other:?}"),
    }

    let mut journal = Journal::new();
    journal.push("lookup", vec![email_map_val.clone()], prio_map_val.clone());
    journal.push("tags", vec![key_set_val.clone()], med_val.clone());
    let j_text = journal.to_text();
    let j_decoded = Journal::from_text_with(&j_text, limits).expect("decode journal");
    assert_eq!(j_decoded.to_text(), j_text);

    let cache = IoCache {
        snapshot: Some(CachedSnapshot {
            chunks_digest: 7,
            args: vec![email_map_val],
            journal: j_decoded,
            journal_lineage: None,
            frames: Vec::new(),
            stack: vec![prio_map_val, key_set_val, med_val],
            pending_name: std::sync::Arc::from("lookup"),
            pending_args: Vec::new(),
            pending_pipe: None,
        }),
    };
    let c_text = cache.to_text();
    let c_decoded = IoCache::from_text_with(&c_text, limits).expect("decode IoCache");
    assert_eq!(c_decoded.to_text(), c_text);
}

#[cfg(feature = "modules")]
#[test]
fn given_script_opaque_and_keyed_enum_module_when_artifact_round_tripped_and_recompiled_then_signature_and_ord_preserved(
) {
    use crate::{
        recompile_artifact_with, BoundaryType, CompiledFn, Key, KeyType, Limits, Value,
        DEFAULT_FUEL,
    };
    use std::collections::BTreeMap;

    let dialect = Dialect::new().with_module_prelude();
    let source = r#"
(deftype ^:opaque ^:key Email text)
(deftype ^:opaque ^:key ^:ord Score int)
(defdata ^:key ^:ord Priority Low Medium High)

(defn echo-email ^Email [^Email e] e)
(defn map-email ^(map Email int) [^(map Email int) tbl] tbl)
(defn set-prio ^(set Priority) [^(set Priority) s] s)
(defn cmp-score ^bool [^Score a ^Score b] (< a b))
(defn cmp-prio ^bool [^Priority a ^Priority b] (< a b))
(defn make-med ^Priority [] Priority/Medium)
(defn make-high ^Priority [] Priority/High)
"#;
    let m = crate::declare_module(&dialect, "g4.klisp", source)
        .unwrap_or_else(|d| panic!("{}", d.render("g4.klisp", source)));
    let limits = Limits::unbounded(DEFAULT_FUEL);
    let src_limits = SourceLimits::default();

    let round_trip_and_recompile = |fn_name: &str| -> (CompiledFn, CompiledFn) {
        let orig = m
            .get(fn_name)
            .unwrap_or_else(|| panic!("missing {fn_name}"));
        let text = orig.to_artifact_text();
        let loaded = CompiledFn::from_artifact_text(&text)
            .unwrap_or_else(|e| panic!("from_artifact_text failed for {fn_name}: {e}"));
        assert_eq!(loaded.signature(), orig.signature());
        let loaded_with_dialect = CompiledFn::from_artifact_text_with_dialect(&dialect, &text)
            .unwrap_or_else(|e| {
                panic!("from_artifact_text_with_dialect failed for {fn_name}: {e}")
            });
        assert_eq!(loaded_with_dialect.signature(), orig.signature());
        let stale = text.replacen(":version 1", ":version 999", 1);
        let recompiled = recompile_artifact_with(&dialect, fn_name, &stale, src_limits)
            .unwrap_or_else(|e| panic!("recompile_artifact_with failed for {fn_name}: {e}"));
        assert_eq!(recompiled.signature(), orig.signature());
        (loaded, recompiled)
    };

    let (echo_loaded, echo_recompiled) = round_trip_and_recompile("echo-email");
    assert_eq!(
        echo_recompiled.signature().ret,
        BoundaryType::script_opaque("Email", BoundaryType::Text)
    );
    let email_val = Value::variant("Email", "Email", Some(Value::text("a@b.c")));
    assert_eq!(
        echo_loaded
            .call(std::slice::from_ref(&email_val), &limits)
            .result
            .unwrap(),
        email_val
    );
    assert_eq!(
        echo_recompiled
            .call(std::slice::from_ref(&email_val), &limits)
            .result
            .unwrap(),
        email_val
    );

    let (_, map_recompiled) = round_trip_and_recompile("map-email");
    assert_eq!(
        map_recompiled.signature().ret,
        BoundaryType::map(
            KeyType::script_opaque("Email", KeyType::Text),
            BoundaryType::Int
        )
    );

    let (_, set_recompiled) = round_trip_and_recompile("set-prio");
    assert_eq!(
        set_recompiled.signature().ret,
        BoundaryType::set(KeyType::enum_type(
            "Priority",
            BTreeMap::from([
                ("High".to_string(), None),
                ("Low".to_string(), None),
                ("Medium".to_string(), None),
            ])
        ))
    );

    let (_, cmp_score) = round_trip_and_recompile("cmp-score");
    let s1 = Value::variant("Score", "Score", Some(Value::Int(1)));
    let s2 = Value::variant("Score", "Score", Some(Value::Int(2)));
    assert_eq!(
        cmp_score
            .call(&[s1.clone(), s2.clone()], &limits)
            .result
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        cmp_score.call(&[s2, s1], &limits).result.unwrap(),
        Value::Bool(false)
    );

    let (_, cmp_prio) = round_trip_and_recompile("cmp-prio");
    let (_, make_med) = round_trip_and_recompile("make-med");
    let (_, make_high) = round_trip_and_recompile("make-high");
    let low = Value::variant_with_ordinal("Priority", "Low", 0, None);
    let med = make_med.call(&[], &limits).result.unwrap();
    let high = make_high.call(&[], &limits).result.unwrap();
    assert_eq!(
        cmp_prio
            .call(&[low.clone(), med.clone()], &limits)
            .result
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        cmp_prio
            .call(&[med.clone(), high.clone()], &limits)
            .result
            .unwrap(),
        Value::Bool(true),
        "recompiled defdata must preserve declaration-order Medium < High"
    );
    assert_eq!(
        cmp_prio.call(&[high, low], &limits).result.unwrap(),
        Value::Bool(false)
    );
    let _ = Key::variant_with_ordinal("Priority", "Medium", 1, None);
}

#[cfg(all(feature = "modules", feature = "include"))]
#[test]
fn given_multi_file_included_private_helpers_and_opaque_types_when_recompiled_from_artifact_then_behavior_and_signature_match(
) {
    use crate::{recompile_artifact_with, BoundaryType, CompiledFn, Limits, Value, DEFAULT_FUEL};

    let build_dialect = Dialect::new()
        .with_module_prelude()
        .with_loader(|name| match name {
            "email.klisp" => Ok(r#"
(deftype ^:opaque ^:key Email text)
(defn ^:private wrap-prefix ^text [^text s] (str "mail:" s))
(defn make-email ^Email [^text s] (Email (wrap-prefix s)))
"#
            .to_string()),
            other => Err(format!("unknown include: {other}")),
        });
    let app_src = r#"
(include "email.klisp")
(defn register-email ^Email [^text s] (make-email s))
"#;
    let m = crate::declare_module(&build_dialect, "app.klisp", app_src)
        .unwrap_or_else(|d| panic!("{}", d.render("app.klisp", app_src)));
    assert!(m.get("wrap-prefix").is_none());
    let reg = m.get("register-email").expect("register-email");
    let artifact = reg.to_artifact_text();

    let loaded = CompiledFn::from_artifact_text(&artifact).expect("load artifact");
    assert_eq!(loaded.signature(), reg.signature());

    let stale = artifact.replacen(":version 1", ":version 999", 1);
    let recompiled = recompile_artifact_with(
        &Dialect::new(),
        "register-email",
        &stale,
        SourceLimits::default(),
    )
    .expect("recompile multi-file artifact without loader");
    assert_eq!(recompiled.signature(), reg.signature());
    assert_eq!(
        recompiled.signature().ret,
        BoundaryType::script_opaque("Email", BoundaryType::Text)
    );

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let expected = Value::variant("Email", "Email", Some(Value::text("mail:a@b.c")));
    assert_eq!(
        recompiled
            .call(&[Value::text("a@b.c")], &limits)
            .result
            .unwrap(),
        expected
    );
}

#[cfg(feature = "include")]
#[test]
fn given_include_declaration_with_opaque_and_defdata_when_recompiled_from_artifact_then_signature_and_ord_preserved(
) {
    use crate::{recompile_artifact_with, BoundaryType, CompiledFn, Limits, Value, DEFAULT_FUEL};

    let build_dialect = Dialect::new().with_loader(|name| match name {
        "types.klisp" => Ok(r#"
(deftype ^:opaque ^:key Email text)
(defdata ^:key ^:ord Priority Low Medium High)
"#
        .to_string()),
        other => Err(format!("unknown include: {other}")),
    });

    let f = crate::declare_with(
        &build_dialect,
        "cmp-prio",
        r#"(include "types.klisp") (fn ^bool [^Priority a ^Priority b] (< a b))"#,
    )
    .expect("declare_with included defdata");
    let text = f.to_artifact_text();
    let loaded = CompiledFn::from_artifact_text(&text).expect("load artifact");
    assert_eq!(loaded.signature(), f.signature());

    let stale = text.replacen(":version 1", ":version 999", 1);
    let recompiled =
        recompile_artifact_with(&Dialect::new(), "cmp-prio", &stale, SourceLimits::default())
            .expect("recompile include declaration without loader");
    assert_eq!(recompiled.signature(), f.signature());

    let limits = Limits::unbounded(DEFAULT_FUEL);
    let med = Value::variant_with_ordinal("Priority", "Medium", 1, None);
    let high = Value::variant_with_ordinal("Priority", "High", 2, None);
    assert_eq!(
        recompiled.call(&[med, high], &limits).result.unwrap(),
        Value::Bool(true)
    );

    let echo = crate::declare_with(
        &build_dialect,
        "echo-email",
        r#"(include "types.klisp") (fn ^Email [^Email e] e)"#,
    )
    .expect("declare_with included opaque");
    let echo_stale = echo
        .to_artifact_text()
        .replacen(":version 1", ":version 999", 1);
    let echo_recompiled = recompile_artifact_with(
        &Dialect::new(),
        "echo-email",
        &echo_stale,
        SourceLimits::default(),
    )
    .expect("recompile include opaque declaration without loader");
    assert_eq!(
        echo_recompiled.signature().ret,
        BoundaryType::script_opaque("Email", BoundaryType::Text)
    );
}
