use std::collections::BTreeSet;

use crate::{builtin_names, declare, special_forms};

const UNKNOWN: &str = "zzz_no_such_name";

fn declared(source: &str) -> Option<String> {
    declare("t", source).err().map(|d| d.message)
}

#[cfg(feature = "modules")]
fn module_declared(source: &str) -> Option<String> {
    crate::declare_module(&crate::Dialect::new(), "m", source)
        .err()
        .map(|d| d.message)
}

#[cfg(feature = "include")]
fn included(source: &str) -> Option<String> {
    let fixture = source.to_string();
    let dialect = crate::Dialect::new().with_loader(move |_| Ok(fixture.clone()));
    crate::declare_with(&dialect, "t", "(include \"f\")\n(fn [] 1)")
        .err()
        .map(|d| d.message)
}

fn read_as_special(name: &str) -> bool {
    let differs = |read: &dyn Fn(&str) -> Option<String>, template: &str| {
        let unknown =
            read(&template.replace("NAME", UNKNOWN)).map(|message| message.replace(UNKNOWN, name));
        read(&template.replace("NAME", name)) != unknown
    };
    let core = differs(&declared, "(NAME)") || differs(&declared, "(fn [] (NAME))");
    #[cfg(feature = "modules")]
    let in_module = differs(&module_declared, "(NAME)");
    #[cfg(not(feature = "modules"))]
    let in_module = false;
    #[cfg(feature = "include")]
    let in_include = differs(&included, "(NAME)");
    #[cfg(not(feature = "include"))]
    let in_include = false;
    core || in_module || in_include
}

#[test]
fn given_any_build_when_listing_builtin_names_then_the_core_builtins_are_listed() {
    let names: BTreeSet<&str> = builtin_names().collect();
    for name in [
        "+", "=", "not", "car", "map", "fold", "str", "get", "set/conj", "fst",
    ] {
        assert!(names.contains(name), "{name} missing from {names:?}");
    }
}

#[test]
fn given_the_enabled_features_when_listing_builtin_names_then_pipe_names_follow_them() {
    let names: BTreeSet<&str> = builtin_names().collect();
    for name in ["pipe/map", "pipe/collect"] {
        assert!(names.contains(name), "{name}");
    }
}

#[test]
fn given_the_builtin_names_when_listed_then_none_repeats() {
    let listed: Vec<&str> = builtin_names().collect();
    let unique: BTreeSet<&str> = listed.iter().copied().collect();
    assert_eq!(listed.len(), unique.len(), "{listed:?}");
}

#[test]
fn given_any_build_when_listing_special_forms_then_the_expression_forms_are_listed() {
    let forms: BTreeSet<&str> = special_forms().collect();
    for name in [
        "fn",
        "let",
        "loop",
        "recur",
        "if",
        "cond",
        "match",
        "and",
        "or",
        "hmap",
        "tuple",
        "syntax/text",
        "syntax/line",
        "syntax/meta",
    ] {
        assert!(forms.contains(name), "{name} missing from {forms:?}");
    }
}

#[test]
fn given_the_enabled_features_when_listing_special_forms_then_top_level_forms_follow_them() {
    let forms: BTreeSet<&str> = special_forms().collect();
    for name in ["def", "defsig"] {
        assert_eq!(forms.contains(name), cfg!(feature = "modules"), "{name}");
    }
    for name in ["deftype", "defdata"] {
        assert_eq!(
            forms.contains(name),
            cfg!(any(feature = "modules", feature = "include")),
            "{name}"
        );
    }
    assert_eq!(forms.contains("include"), cfg!(feature = "include"));
    assert!(forms.contains("defsyntax"));
}

#[test]
fn given_each_special_form_when_written_as_a_head_then_klisp_does_not_read_it_as_an_unknown_name() {
    let forms: Vec<&str> = special_forms().collect();
    assert!(!forms.is_empty());
    for name in forms {
        assert!(read_as_special(name), "{name} is read as an unknown name");
    }
}

#[test]
fn given_an_unknown_name_when_written_as_a_head_then_the_special_form_probe_rejects_it() {
    assert!(!read_as_special("frobnicate"));
}

#[test]
fn given_builtins_and_special_forms_when_listed_then_no_name_is_both() {
    let builtins: BTreeSet<&str> = builtin_names().collect();
    let both: Vec<&str> = special_forms()
        .filter(|name| builtins.contains(name))
        .collect();
    assert!(both.is_empty(), "{both:?}");
}

#[cfg(all(feature = "modules", feature = "include"))]
mod drift {
    use std::collections::BTreeSet;

    use crate::{builtin_names, special_forms};

    const SOURCES: &[(&str, &str)] = &[
        ("lower.rs", include_str!("lower.rs")),
        ("typer.rs", include_str!("typer.rs")),
        ("syntax.rs", include_str!("syntax.rs")),
        ("module.rs", include_str!("module.rs")),
        ("macros.rs", include_str!("macros.rs")),
    ];

    const HEAD_MATCHES: &[&str] = &["fn visit_list_form<", "fn lower_form_to_ir_in("];

    const ITEM_STARTS: &[&str] = &[
        "\n    fn ",
        "\n    pub(crate) fn ",
        "\nfn ",
        "\npub",
        "\n#[",
    ];

    const NOT_FORMS: &[(&str, &str)] = &[
        ("_", "the wildcard pattern"),
        ("'", "the quote marker of a quoted form"),
        ("^", "the type hint marker"),
        ("...", "the ellipsis of macro patterns"),
        (
            "syntax/opt",
            "the optional key marker of defsyntax map patterns",
        ),
        ("&", "the rest entry marker of defsyntax map patterns"),
        ("keys", "the :keys destructuring key"),
        ("as", "the :as destructuring key"),
        ("else", "the cond fallback keyword"),
        (":else", "the cond fallback keyword"),
        ("when", "the match guard keyword"),
        (":when", "the match guard keyword"),
        (
            "defn",
            "a prelude macro (prelude/module.klisp), refused as a raw head",
        ),
        ("defn-", "refused as a head with a hint to use fn"),
        ("->", "the return arrow separator in defsig"),
        ("!", "the effect row separator in defsig"),
        ("io", "the io effect name in defsig effect rows"),
        ("|", "the open row tail separator in defsig effect rows"),
    ];

    fn quoted(text: &str) -> impl Iterator<Item = &str> {
        text.split('"').skip(1).step_by(2)
    }

    fn item_body<'a>(source: &'a str, start: &str) -> &'a str {
        let Some(at) = source.find(start) else {
            panic!("`{start}` is gone; update the drift check");
        };
        let rest = &source[at + start.len()..];
        let end = ITEM_STARTS
            .iter()
            .filter_map(|marker| rest.find(marker))
            .min()
            .unwrap_or(rest.len());
        &rest[..end]
    }

    fn arm_heads(body: &str) -> Vec<&str> {
        let lines: Vec<&str> = body.lines().map(str::trim_start).collect();
        let mut names = Vec::new();
        for (i, &line) in lines.iter().enumerate() {
            let is_arm_line = line.starts_with('|')
                || (line.starts_with('"')
                    && (line.contains("=>")
                        || lines.get(i + 1).is_some_and(|next| next.starts_with('|'))));
            if !is_arm_line {
                continue;
            }
            let pattern = line.split_once("=>").map_or(line, |(pat, _)| pat);
            let pattern = pattern.split(" if ").next().unwrap_or(pattern);
            names.extend(quoted(pattern));
        }
        names
    }

    #[test]
    fn given_rustfmt_wrapped_alternation_arms_when_scanned_then_all_heads_are_collected() {
        let snippet = r#"
            "alpha"
            | "beta"
            | "gamma" if guard => handle(),
        "#;
        assert_eq!(arm_heads(snippet), vec!["alpha", "beta", "gamma"]);
    }

    fn compared_names(source: &str) -> Vec<&str> {
        let mut names = Vec::new();
        for marker in ["as_ref() == \"", "as_ref() != \""] {
            for (at, _) in source.match_indices(marker) {
                let rest = &source[at + marker.len()..];
                names.extend(rest.split('"').next());
            }
        }
        for (at, _) in source.match_indices("as_ref(), \"") {
            let rest = &source[at + "as_ref(), ".len()..];
            names.extend(quoted(rest.split(')').next().unwrap_or("")));
        }
        names
    }

    fn heads_read_by_name() -> BTreeSet<&'static str> {
        let mut heads = BTreeSet::new();
        for (_, source) in SOURCES {
            heads.extend(compared_names(source));
            for start in HEAD_MATCHES {
                if source.contains(start) {
                    heads.extend(arm_heads(item_body(source, start)));
                }
            }
        }
        heads
    }

    #[test]
    fn given_klisps_head_name_matches_when_scanned_then_each_is_a_listed_name_or_a_known_non_form()
    {
        let known: BTreeSet<&str> = special_forms()
            .chain(builtin_names())
            .chain(NOT_FORMS.iter().map(|(name, _)| *name))
            .collect();
        let heads = heads_read_by_name();
        for expected in ["if", "match", "defsyntax", "include", "def"] {
            assert!(heads.contains(expected), "the scan missed `{expected}`");
        }
        let unlisted: Vec<&str> = heads
            .iter()
            .copied()
            .filter(|head| !known.contains(head))
            .collect();
        assert!(
            unlisted.is_empty(),
            "klisp reads these heads by name, but they are neither special forms, builtins nor known non-forms: {unlisted:?}"
        );
    }
}

mod prelude_macros {
    use std::collections::BTreeSet;

    use crate::{Dialect, SourceLimits};

    #[test]
    fn given_an_empty_dialect_when_querying_prelude_macro_names_then_set_is_empty() {
        let names = Dialect::new()
            .prelude_macro_names()
            .expect("empty dialect has no malformed preludes");
        assert!(names.is_empty(), "{names:?}");
    }

    #[test]
    fn given_standard_prelude_when_querying_prelude_macro_names_then_enabled_slice_names_are_returned(
    ) {
        let names = Dialect::new()
            .with_standard_prelude()
            .prelude_macro_names()
            .expect("standard prelude parses");
        let mut expected: BTreeSet<String> = [
            "->", "->>", "as->", "do", "for", "if-let", "or-fail", "pred", "some->", "some->>",
            "try-opt", "when", "when-let",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        if cfg!(feature = "modules") {
            expected.insert("defn".to_string());
        }
        assert_eq!(names, expected);
    }

    #[test]
    fn given_custom_preludes_when_querying_prelude_macro_names_then_all_names_are_returned_deterministically(
    ) {
        let dialect = Dialect::new()
            .prelude("(defsyntax zeta ([?x] ?x))\n(defsyntax alpha ([?x] ?x))")
            .prelude("(defsyntax mid ([?x] ?x))\n(defsyntax alpha ([?x ?y] ?y))");
        let names: Vec<String> = dialect
            .prelude_macro_names()
            .expect("custom preludes parse")
            .into_iter()
            .collect();
        assert_eq!(names, vec!["alpha", "mid", "zeta"]);
    }

    #[test]
    fn given_malformed_custom_prelude_when_querying_prelude_macro_names_then_diagnostic_is_returned(
    ) {
        let cases = [
            ("(defsyntax broken ([?x] ?x", "unclosed delimiter"),
            ("(fn [x] x)", "non-defsyntax form"),
            ("(defsyntax no-rules)", "missing rules"),
            ("(defsyntax bad (not-a-vector ?x))", "invalid rule pattern"),
            (
                "(defsyntax syntax/bad ([?x] ?x))",
                "reserved syntax/ prefix",
            ),
        ];
        for (source, label) in cases {
            let err = Dialect::new()
                .prelude(source)
                .prelude_macro_names()
                .expect_err(label);
            assert!(!err.message.is_empty(), "{label}: {err:?}");
        }
    }

    #[test]
    fn given_strict_source_limits_when_querying_prelude_macro_names_then_oversized_prelude_is_rejected(
    ) {
        let dialect = Dialect::new()
            .with_source_limits(SourceLimits {
                max_bytes: 16,
                ..SourceLimits::default()
            })
            .prelude("(defsyntax too-long ([?x] ?x))");
        let err = dialect
            .prelude_macro_names()
            .expect_err("oversized prelude must fail source limits");
        assert!(
            err.message.contains("16"),
            "unexpected diagnostic: {}",
            err.message
        );
    }

    #[test]
    fn given_strict_source_limits_when_declaring_then_oversized_prelude_is_rejected_like_names_query(
    ) {
        let dialect = Dialect::new()
            .with_source_limits(SourceLimits {
                max_bytes: 16,
                ..SourceLimits::default()
            })
            .prelude("(defsyntax too-long ([?x] ?x))");
        let names_err = dialect
            .prelude_macro_names()
            .expect_err("oversized prelude must fail source limits");
        let declare_err = crate::declare_with(&dialect, "f", "(fn [] 1)")
            .expect_err("declaring under an oversized prelude must fail source limits");
        assert_eq!(declare_err.message, names_err.message);
    }

    #[test]
    fn given_precompiled_dialect_when_cloned_with_commands_and_contract_then_preludes_are_not_recompiled(
    ) {
        let dialect = Dialect::new()
            .with_core_prelude()
            .prelude("(defsyntax inc ([?x] (+ ?x 1)))");
        let before = crate::macros::prelude_compiles_on_this_thread();
        dialect
            .precompile_preludes()
            .expect("valid preludes must precompile");
        assert_eq!(
            crate::macros::prelude_compiles_on_this_thread() - before,
            1,
            "precompile_preludes must compile preludes once"
        );

        let cloned = dialect
            .clone()
            .command(crate::CommandSig::new(
                "io/ping",
                vec![],
                crate::CommandType::Scalar(crate::BoundaryType::Int),
            ))
            .with_contract(
                crate::SignatureContract::new()
                    .with_arity(crate::ArityConstraint::Exact(1))
                    .with_return(crate::ReturnConstraint::Exact(crate::BoundaryType::Int)),
            );
        crate::declare_with(&cloned, "f", "(fn [x] (inc x))")
            .expect("declaration on cloned dialect must succeed");
        assert_eq!(
            crate::macros::prelude_compiles_on_this_thread() - before,
            1,
            "cloning and declaring must reuse the precompiled prelude cache"
        );
    }

    #[test]
    fn given_malformed_prelude_when_precompiling_preludes_then_diagnostic_is_returned() {
        let dialect = Dialect::new().prelude("(defsyntax broken)");
        let err = dialect
            .precompile_preludes()
            .expect_err("malformed prelude must fail precompile_preludes");
        assert!(!err.message.is_empty());
    }

    #[test]
    fn given_dialect_with_all_name_sources_when_checking_is_reserved_name_then_categories_match() {
        let int_ty = crate::CommandType::Scalar(crate::BoundaryType::Int);
        let dialect = Dialect::new()
            .with_core_prelude()
            .prelude("(defsyntax custom-mac ([?x] ?x))")
            .command(crate::CommandSig::new("io/get", vec![], int_ty.clone()))
            .pipe_source(crate::CommandSig::new("src/rows", vec![], int_ty.clone()))
            .pure_fn(
                crate::CommandSig::new("host/double", vec![int_ty.clone()], int_ty),
                |args: &[crate::Value], _ctx: &mut crate::HostCallContext<'_>| match args {
                    [crate::Value::Int(n)] => Ok(crate::Value::Int(n * 2)),
                    _ => unreachable!(),
                },
            )
            .reserve_names(["host_reserved"]);

        for reserved in [
            "+",
            "if",
            "->",
            "custom-mac",
            "io/get",
            "src/rows",
            "host/double",
            "host_reserved",
        ] {
            assert!(
                dialect
                    .is_reserved_name(reserved)
                    .expect("valid dialect must not error"),
                "expected `{reserved}` to be reserved"
            );
        }

        assert!(
            !dialect
                .is_reserved_name("user_defined_fn")
                .expect("valid dialect must not error"),
            "expected free user name not to be reserved"
        );
    }

    #[test]
    fn given_malformed_prelude_when_checking_is_reserved_name_then_diagnostic_is_returned() {
        let dialect = Dialect::new().prelude("(defsyntax broken)");
        let err = dialect
            .is_reserved_name("user_defined_fn")
            .expect_err("malformed prelude must fail is_reserved_name");
        assert!(!err.message.is_empty());
    }
}

mod adr_048_t1_kebab_case_and_v4 {
    use crate::{declare, declare_with, ArtifactError, CompiledFn, Dialect, Limits, Value};

    #[test]
    fn given_v4_artifact_when_decoding_v3_then_unsupported_version_3_is_returned() {
        let compiled = declare("inc", "(fn [^int x] (+ x 1))").expect("compile succeeds");
        let text = compiled.to_artifact_text();
        assert!(
            text.starts_with("{:version 6 "),
            "expected v6 artifact, got: {text}"
        );
        let v3 = text.replacen("{:version 6 ", "{:version 3 ", 1);
        assert_eq!(
            CompiledFn::from_artifact_text(&v3).unwrap_err(),
            ArtifactError::UnsupportedVersion(3)
        );
    }

    #[test]
    fn given_kebab_case_builtins_and_prelude_macros_when_compiled_then_all_succeed() {
        let dialect = Dialect::new().with_core_prelude();
        let limits = Limits::unbounded(100_000);
        let cases: &[(&str, &str, Value)] = &[
            ("is_nil", "(fn [] (is-nil nil))", Value::Bool(true)),
            ("to_float", "(fn [] (to-float 3))", Value::Float(3.0)),
            (
                "get_or",
                r#"(fn [] (get-or (hmap "a" 1) "b" 7))"#,
                Value::Int(7),
            ),
            (
                "update_or",
                r#"(fn [] (get-or (update-or (hmap "a" 1) "b" 2 (fn [v] (+ v 3))) "b" 0))"#,
                Value::Int(5),
            ),
            (
                "from_entries",
                r#"(fn [] (map-len (from-entries [(tuple "a" 1) (tuple "b" 2)])))"#,
                Value::Int(2),
            ),
            (
                "has_key",
                r#"(fn [] (has-key (hmap "a" 1) "a"))"#,
                Value::Bool(true),
            ),
            (
                "set_roundtrip",
                r##"(fn [] (set/len (set/from-list (set/to-list #{1 2 3}))))"##,
                Value::Int(3),
            ),
            (
                "if_let",
                "(fn [] (if-let [x (some 4)] (+ x 1) 0))",
                Value::Int(5),
            ),
            (
                "when_let",
                "(fn [] (when-let [x (some 4)] (+ x 1)))",
                Value::Option(Some(std::sync::Arc::new(Value::Int(5)))),
            ),
        ];
        for (name, src, expected) in cases {
            let compiled = declare_with(&dialect, name, src)
                .unwrap_or_else(|d| panic!("{name} failed to compile: {}", d.render(name, src)));
            let out = compiled.call(&[], &limits).result.unwrap();
            assert_eq!(out, *expected, "case {name}");
        }

        let pipe_src = r#"(fn []
            (let [p1 (pipe/from-list [1 2 3 4])
                  p2 (pipe/filter-map p1 (fn [x] (if (> x 1) (some x) nil)))
                  p3 (pipe/flat-map p2 (fn [x] (pipe/once x)))
                  p4 (pipe/take-while p3 (fn [x] (< x 4)))
                  p5 (pipe/delay-by (pipe/chunks-timeout p4 2 50) 1)]
              (pipe/for-each p5 (fn [chunk] (car chunk)))))"#;
        declare_with(&dialect, "pipe_kebab", pipe_src)
            .unwrap_or_else(|d| panic!("pipe_kebab failed: {}", d.render("pipe_kebab", pipe_src)));
    }

    #[test]
    fn given_legacy_snake_case_names_when_compiled_then_rejected_with_diagnostic() {
        let dialect = Dialect::new().with_standard_prelude();
        let legacy_cases = [
            "(fn [] (is_nil nil))",
            "(fn [] (to_float 1))",
            r#"(fn [] (get_or {"a" 1} "a" 0))"#,
            r#"(fn [] (update_or {"a" 1} "a" 0 (fn [v] v)))"#,
            r#"(fn [] (from_entries '(["a" 1])))"#,
            r#"(fn [] (has_key {"a" 1} "a"))"#,
            r#"(fn [] (map_len {"a" 1}))"#,
            r##"(fn [] (set/to_list #{1}))"##,
            "(fn [] (set/from_list '(1)))",
            "(fn [] (pipe/count (pipe/from_list '(1))))",
            "(fn [] (pipe/count (pipe/filter_map (pipe/from-list '(1)) (fn [x] (some x)))))",
            "(fn [] (pipe/count (pipe/flat_map (pipe/from-list '(1)) (fn [x] (pipe/once x)))))",
            "(fn [] (pipe/count (pipe/take_while (pipe/from-list '(1)) (fn [x] (> x 0)))))",
            "(fn [] (pipe/count (pipe/chunks_timeout (pipe/from-list '(1)) 2 10)))",
            "(fn [] (pipe/count (pipe/delay_by (pipe/from-list '(1)) 1)))",
            "(fn [] (pipe/for_each (pipe/from-list '(1)) (fn [x] x)))",
            "(fn [] (if_let [x (some 1)] x 0))",
            "(fn [] (when_let [x (some 1)] x))",
        ];
        for src in legacy_cases {
            assert!(
                declare_with(&dialect, "legacy", src).is_err(),
                "expected legacy snake_case form to fail with Diagnostic: {src}"
            );
        }
    }

    #[test]
    fn given_pipe_stage_tags_when_encoding_then_kebab_case_tags_are_emitted() {
        use crate::builtins::Builtin;
        use crate::value::{Callable, Func, PipeStage};
        let f = Func(Callable::Builtin(Builtin::Reverse));
        let cases = [
            (PipeStage::FilterMap(f.clone()), "filter-map"),
            (PipeStage::FlatMap(f.clone()), "flat-map"),
            (PipeStage::TakeWhile(f), "take-while"),
            (
                PipeStage::ChunksTimeout {
                    size: 2,
                    timeout_ms: 10,
                },
                "chunks-timeout",
            ),
            (PipeStage::DelayBy { ms: 5 }, "delay-by"),
        ];
        for (stage, expected) in cases {
            assert_eq!(stage.tag(), expected);
        }
    }
}
