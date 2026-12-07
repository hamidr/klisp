use std::collections::BTreeSet;

use crate::{free_symbols, Dialect, SourceLimits};

fn sym_set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn given_bindings_across_forms_when_querying_free_symbols_then_locals_excluded_and_helpers_and_self_kept(
) {
    let source = r#"(fn [x [t1 t2] {:keys [k1 k2] :extra ex}]
      (let [a (helper_a x t1)
            [b1 b2] (helper_b t2 k1)
            {:keys [r1]} (helper_c k2 ex)]
        (loop [i 0 [acc _] [a b1]]
          (if (> i 0)
            (recur (- i 1) [(self_fn acc r1) b2])
            (let [m (match (helper_e i)
                      (some v) (helper_f v)
                      (cons h t) (helper_g h t)
                      {:keys [m1]} (helper_h m1)
                      _ (helper_i))]
              (recover (partial helper_j m)
                err_val (helper_k err_val)))))))"#;
    let found = free_symbols(&Dialect::new(), source).expect("valid function");
    assert_eq!(
        found,
        sym_set(&[
            "helper_a", "helper_b", "helper_c", "helper_e", "helper_f", "helper_g", "helper_h",
            "helper_i", "helper_j", "helper_k", "self_fn",
        ])
    );
}

#[test]
fn given_builtins_special_forms_and_syntax_literals_when_querying_free_symbols_then_excluded() {
    let source = r#"(fn [xs]
      (let [a (+ 1 2)
            b (map car xs)
            c (and true (or false (not false)))
            d (cond (= a 3) (str "ok") :else "no")
            e (syntax/text (ignored_in_text ignored_arg))
            f (syntax/line ignored_in_line)
            #_ (ignored_by_discard x)]
        (keep_me a b c d e f)))"#;
    let found = free_symbols(&Dialect::new(), source).expect("valid function");
    assert_eq!(found, sym_set(&["keep_me"]));
}

#[test]
fn given_unresolved_type_hints_and_external_enum_patterns_when_querying_free_symbols_then_succeeds_and_binds_payload(
) {
    let source = r#"(fn ^MyReturn [^MyType a ^(list MyType) b ^(open {:k OtherType}) c]
      (recover
        (match a
          ExternalEnum/Unit (on_unit b)
          (ExternalEnum/Tag x) (on_tag x c))
        ExternalErr/Timeout (on_timeout)
        (ExternalErr/Detail msg) (on_detail msg ExternalExpr/Tag)))"#;
    let found = free_symbols(&Dialect::new(), source).expect("permissive discovery");
    assert_eq!(
        found,
        sym_set(&[
            "ExternalExpr/Tag",
            "on_detail",
            "on_tag",
            "on_timeout",
            "on_unit",
        ])
    );
}

#[test]
fn given_reserve_names_when_querying_free_symbols_then_discovery_is_not_blocked() {
    let dialect = Dialect::new().reserve_names(["check", "x", "local"]);
    let source = "(fn [check x] (let [local (+ check x)] (helper local)))";
    let found = free_symbols(&dialect, source).expect("reserve_names skipped");
    assert_eq!(found, sym_set(&["helper"]));
}

#[test]
fn given_source_limits_when_querying_free_symbols_then_oversized_and_deep_sources_fail() {
    let oversized = Dialect::new().with_source_limits(SourceLimits {
        max_bytes: 16,
        ..SourceLimits::default()
    });
    let err = free_symbols(&oversized, "(fn [x] (helper_with_long_name x))")
        .expect_err("oversized source must fail");
    assert!(err.message.contains("16"), "unexpected: {}", err.message);

    let shallow = Dialect::new().with_source_limits(SourceLimits {
        max_nesting: 2,
        ..SourceLimits::default()
    });
    let err = free_symbols(&shallow, "(fn [x] (a (b x)))").expect_err("deep source must fail");
    assert!(
        err.message.contains("deep") || err.message.contains("nesting"),
        "unexpected: {}",
        err.message
    );
}

#[test]
fn given_malformed_input_when_querying_free_symbols_then_exact_diagnostics_returned() {
    for (source, label) in [
        ("(fn [x] (+ x 1", "unclosed delimiter"),
        ("42", "non-function form"),
        ("(defn f [x] x)", "disallowed defn head"),
        ("(fn [x] x) (fn [y] y)", "second top-level form"),
    ] {
        let err = free_symbols(&Dialect::new(), source).expect_err(label);
        assert!(!err.message.is_empty(), "{label}: {err:?}");
    }
}

#[cfg(feature = "io")]
#[test]
fn given_io_commands_when_querying_free_symbols_then_dialect_commands_excluded() {
    use crate::{BoundaryType, CommandSig, CommandType};

    let dialect = Dialect::new().command(CommandSig::new(
        "db/fetch",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Scalar(BoundaryType::Text),
    ));
    let source = "(fn [id] (format_row (db/fetch id)))";
    let found = free_symbols(&dialect, source).expect("valid io function");
    assert_eq!(found, sym_set(&["format_row"]));
}

#[cfg(feature = "pipe")]
#[test]
fn given_pipe_sources_when_querying_free_symbols_then_pipe_sources_and_builtins_excluded() {
    use crate::{BoundaryType, CommandSig, CommandType};

    let dialect = Dialect::new().pipe_source(CommandSig::new(
        "events/stream",
        vec![],
        CommandType::Scalar(BoundaryType::Int),
    ));
    let source = r#"(fn []
      (pipe/collect
        (pipe/map (fn [x] (transform x)) (events/stream))))"#;
    let found = free_symbols(&dialect, source).expect("valid pipe function");
    assert_eq!(found, sym_set(&["transform"]));
}

#[cfg(feature = "macros")]
#[test]
fn given_prelude_macros_when_querying_free_symbols_then_prelude_origin_excluded_and_user_args_kept()
{
    let dialect = Dialect::new()
        .with_standard_prelude()
        .prelude("(defsyntax wrap_prelude ([?x] (prelude_internal ?x)))");
    let source = r#"(pred [x]
      (-> x
          (helper_one)
          (wrap_prelude)
          (helper_two)))"#;
    let found = free_symbols(&dialect, source).expect("valid prelude macro usage");
    assert_eq!(found, sym_set(&["helper_one", "helper_two"]));
}

#[cfg(feature = "macros")]
#[test]
fn given_macro_policy_and_limits_when_querying_free_symbols_then_enforced_without_reserve_names() {
    use crate::ExpansionLimits;

    let forbid = Dialect::new().forbid_user_macros(true);
    let err = free_symbols(&forbid, "(defsyntax m ([?x] ?x))\n(fn [x] (m x))")
        .expect_err("forbid_user_macros must reject defsyntax");
    assert!(
        err.message.contains("defsyntax is not allowed"),
        "unexpected: {}",
        err.message
    );

    let limited = Dialect::new()
        .prelude("(defsyntax loop_m ([?x] (loop_m ?x)))")
        .with_expansion_limits(ExpansionLimits {
            max_depth: 4,
            max_nodes: 64,
            ..ExpansionLimits::default()
        });
    let err = free_symbols(&limited, "(fn [x] (loop_m x))")
        .expect_err("expansion limits must reject runaway macro");
    assert!(!err.message.is_empty());

    let reserved = Dialect::new().reserve_names(["my_mac", "tmp"]);
    let found = free_symbols(
        &reserved,
        "(defsyntax my_mac ([?x] (let [tmp ?x] (helper tmp))))\n(fn [v] (my_mac v))",
    )
    .expect("reserve_names must not block user defsyntax in free_symbols");
    assert_eq!(found, sym_set(&["helper"]));
}

#[cfg(feature = "include")]
#[test]
fn given_included_defdata_and_deftype_when_querying_free_symbols_then_constructors_excluded_and_unknown_external_types_allowed(
) {
    let dialect = Dialect::new()
        .reserve_names(["Status", "Status/Ok", "Wrapper"])
        .with_loader(|name| match name {
            "types.klisp" => Ok(r#"
                (deftype Wrapper {:inner ExternalType})
                (defdata Status Ok (Err ExternalType))
            "#
            .to_string()),
            other => Err(format!("missing: {other}")),
        });
    let source = r#"(include "types.klisp")
      (fn [^Wrapper w ^Status s]
        (let [a Status/Ok
              b (Status/Err w)]
          (match s
            Status/Ok (handle_ok a b)
            (Status/Err e) (handle_err e))))"#;
    let found = free_symbols(&dialect, source).expect("included types resolved permissively");
    assert_eq!(found, sym_set(&["handle_err", "handle_ok"]));

    let no_loader_err = free_symbols(&Dialect::new(), r#"(include "types.klisp") (fn [] 1)"#)
        .expect_err("missing loader must fail");
    assert!(
        no_loader_err.message.contains("no include loader"),
        "unexpected: {}",
        no_loader_err.message
    );

    let missing_err = free_symbols(&dialect, r#"(include "nope.klisp") (fn [] 1)"#)
        .expect_err("missing include target must fail");
    assert!(
        missing_err.message.contains("missing: nope.klisp"),
        "unexpected: {}",
        missing_err.message
    );
}
