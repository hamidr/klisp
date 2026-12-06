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
fn given_the_enabled_features_when_listing_builtin_names_then_io_and_pipe_names_follow_them() {
    let names: BTreeSet<&str> = builtin_names().collect();
    for name in ["io/done", "io/catch", "!"] {
        assert_eq!(names.contains(name), cfg!(feature = "io"), "{name}");
    }
    for name in ["pipe/map", "pipe/collect"] {
        assert_eq!(names.contains(name), cfg!(feature = "pipe"), "{name}");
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
        "partial",
        "syntax/text",
        "syntax/line",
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
    assert_eq!(forms.contains("defsyntax"), cfg!(feature = "macros"));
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

#[cfg(all(
    feature = "io",
    feature = "pipe",
    feature = "macros",
    feature = "modules",
    feature = "include"
))]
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

    const HEAD_MATCHES: &[&str] = &["fn list_form(", "fn lower_form_with_aliases("];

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
        ("keys", "the :keys destructuring key"),
        ("else", "the cond fallback keyword"),
        (":else", "the cond fallback keyword"),
        (
            "defn",
            "a prelude macro (prelude/module.klisp), refused as a raw head",
        ),
        ("defn-", "refused as a head with a hint to use fn"),
        ("->", "the return arrow separator in defsig"),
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
        for expected in ["if", "match", "partial", "defsyntax", "include", "def"] {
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
