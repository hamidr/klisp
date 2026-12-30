#[cfg(feature = "modules")]
use crate::{declare_module, declare_with_externs, Effects, Signature};
use crate::{
    declare_with, special_forms, BoundaryType, CommandSig, CommandType, Dialect, LiteralArg,
};
use std::collections::BTreeSet;

fn ct_int() -> CommandType {
    CommandType::Scalar(BoundaryType::Int)
}

fn ct_text() -> CommandType {
    CommandType::Scalar(BoundaryType::Text)
}

fn db_dialect() -> Dialect {
    Dialect::new()
        .effect("db/read", |e| {
            e.op(CommandSig::new("db/fetch", vec![ct_int()], ct_text()))
                .op(CommandSig::new(
                    "db/list",
                    vec![],
                    CommandType::list(ct_text()),
                ))
        })
        .effect("db/write", |e| {
            e.op(CommandSig::new(
                "db/patch",
                vec![ct_int(), ct_text()],
                CommandType::unit(),
            ))
        })
        .effect("audit", |e| {
            e.op(CommandSig::new(
                "audit/log",
                vec![ct_text()],
                CommandType::unit(),
            ))
        })
}

fn caps(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn given_special_forms_when_listed_then_with_is_present() {
    let forms: Vec<&str> = special_forms().collect();
    assert!(
        forms.contains(&"with"),
        "expected `with` in special_forms(), got {forms:?}"
    );
}

#[test]
fn given_all_invoked_ops_handled_when_typing_with_then_discharges_to_pure() {
    let d = db_dialect();
    let f = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/fetch (fn [_] \"mock\")] (db/fetch id)))",
    )
    .expect("should compile");
    let eff = &f.signature().effects;
    assert!(!eff.io, "expected pure effects, got {eff:?}");
    assert!(eff.io_caps.is_empty(), "expected empty caps, got {eff:?}");
    assert!(!eff.io_untagged);
}

#[test]
fn given_multi_op_effect_when_only_called_op_is_handled_then_discharges_cap() {
    let d = db_dialect();
    let f = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/fetch (fn [_] \"mock\")] (db/fetch id)))",
    )
    .expect("should compile");
    assert!(f.signature().effects.io_caps.is_empty());
    assert!(!f.signature().effects.io);
}

#[test]
fn given_multi_op_effect_when_sibling_op_also_called_then_keeps_cap() {
    let d = db_dialect();
    let f = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/fetch (fn [_] \"mock\")] (let [_ (db/list)] (db/fetch id))))",
    )
    .expect("should compile");
    let eff = &f.signature().effects;
    assert!(eff.io);
    assert_eq!(eff.io_caps, caps(&["db/read"]));
}

#[test]
fn given_multi_cap_command_when_handled_then_discharges_all_its_caps() {
    let d = db_dialect().command(
        CommandSig::new("db/tx", vec![ct_int()], ct_text())
            .with_io_capabilities(["db/read", "db/write"]),
    );

    let pure = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/tx (fn [_] \"ok\")] (db/tx id)))",
    )
    .expect("should compile");
    assert!(!pure.signature().effects.io);
    assert!(pure.signature().effects.io_caps.is_empty());

    let partial = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/tx (fn [_] \"ok\")] (let [_ (db/fetch id)] (db/tx id))))",
    )
    .expect("should compile");
    assert_eq!(partial.signature().effects.io_caps, caps(&["db/read"]));
}

#[test]
fn given_implicit_do_body_in_with_when_typed_then_all_body_forms_checked_and_discharged() {
    let d = db_dialect();
    let f = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/fetch (fn [_] \"a\") db/patch (fn [_ _] unit)] (db/patch id \"v\") (db/fetch id)))",
    )
    .expect("should compile");
    assert_eq!(f.signature().ret, BoundaryType::Text);
    assert!(!f.signature().effects.io);
    assert!(f.signature().effects.io_caps.is_empty());
}

#[test]
fn given_handler_body_with_effects_when_typed_then_handler_effects_propagate_outward() {
    let d = db_dialect();
    let f = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/patch (fn [_ msg] (audit/log msg))] (let [cur (db/fetch id)] (db/patch id cur))))",
    )
    .expect("should compile");
    let eff = &f.signature().effects;
    assert!(eff.io);
    assert_eq!(eff.io_caps, caps(&["db/read", "audit"]));
}

#[test]
fn given_handler_expr_with_eval_effect_when_typed_then_eval_effect_not_discharged() {
    let d = db_dialect();
    let f = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/fetch (let [v (db/fetch id)] (fn [_] v))] (db/fetch id)))",
    )
    .expect("should compile");
    let eff = &f.signature().effects;
    assert!(eff.io);
    assert_eq!(eff.io_caps, caps(&["db/read"]));
}

#[test]
fn given_handler_arity_or_type_mismatch_when_typed_then_rejected() {
    let d = db_dialect();
    let arity_err = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/fetch (fn [a b] \"x\")] (db/fetch id)))",
    )
    .expect_err("wrong arity must fail");
    assert!(!arity_err.message.is_empty());

    let param_err = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/fetch (fn [^text s] s)] (db/fetch id)))",
    )
    .expect_err("wrong param type must fail");
    assert!(!param_err.message.is_empty());

    let ret_err = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/fetch (fn [_] 42)] (db/fetch id)))",
    )
    .expect_err("wrong return type must fail");
    assert!(!ret_err.message.is_empty());
}

#[test]
fn given_invalid_op_or_binding_syntax_when_lowering_or_typing_then_rejected() {
    let d = db_dialect()
        .pure_fn(
            CommandSig::new("math/double", vec![ct_int()], ct_int()),
            |args: &[crate::Value], _: &mut crate::HostCallContext<'_>| Ok(args[0].clone()),
        )
        .pipe_source(CommandSig::new("rows/all", vec![], ct_int()));

    for src in [
        "(fn [] (with [no/such (fn [] 1)] 1))",
        "(fn [] (with [math/double (fn [x] x)] 1))",
        "(fn [] (with [rows/all (fn [] 1)] 1))",
        "(fn [] (with [fail (fn [x] x)] 1))",
        "(fn [id] (with [db/fetch (fn [_] \"a\") db/fetch (fn [_] \"b\")] (db/fetch id)))",
        "(fn [] (with [] 1))",
        "(fn [] (with [db/fetch] 1))",
        "(fn [] (with (db/fetch (fn [_] \"a\")) 1))",
        "(fn [] (with [123 (fn [_] \"a\")] 1))",
        "(fn [] (with [db/fetch (fn [_] \"a\")]))",
    ] {
        assert!(
            declare_with(&d, "f", src).is_err(),
            "expected error for invalid with form: {src}"
        );
    }
}

fn specialized_dialect() -> Dialect {
    Dialect::new().effect("db/read", |e| {
        e.specialized_op("tx/get", |call| {
            let table = match call.literal_args.first() {
                Some(LiteralArg::Text(t)) => t.as_str(),
                _ => return Err("tx/get requires a literal table name".to_string()),
            };
            match table {
                "users" => Ok(CommandSig::new(
                    "tx/get",
                    vec![ct_text(), ct_int()],
                    ct_text(),
                )),
                "counts" => Ok(CommandSig::new(
                    "tx/get",
                    vec![ct_text(), ct_int()],
                    ct_int(),
                )),
                other => Err(format!("unknown table `{other}`")),
            }
        })
    })
}

#[test]
fn given_specialized_op_homogeneous_call_sites_when_handled_then_discharges_to_pure() {
    let d = specialized_dialect();
    let f = declare_with(
        &d,
        "f",
        "(fn [a b] (with [tx/get (fn [_ _] \"alice\")] (let [x (tx/get \"users\" a) _ (tx/get \"users\" b)] x)))",
    )
    .expect("homogeneous specialized sites should compile");
    let eff = &f.signature().effects;
    assert!(!eff.io, "expected pure effects, got {eff:?}");
    assert!(eff.io_caps.is_empty());
}

#[test]
fn given_specialized_op_heterogeneous_call_sites_when_handled_then_rejected() {
    let d = specialized_dialect();
    let err = declare_with(
        &d,
        "f",
        "(fn [a b] (with [tx/get (fn [_ _] \"alice\")] (let [_ (tx/get \"users\" a) _ (tx/get \"counts\" b)] 1)))",
    )
    .expect_err("heterogeneous specialized call sites must fail");
    assert!(!err.message.is_empty());
}

#[test]
fn given_specialized_op_without_resolved_call_site_when_handled_then_rejected() {
    let d = specialized_dialect();
    let err = declare_with(&d, "f", "(fn [] (with [tx/get (fn [_ _] \"alice\")] 1))")
        .expect_err("specialized op with no call site must fail");
    assert!(
        err.message.contains("tx/get"),
        "expected error mentioning tx/get, got: {}",
        err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_opaque_extern_boundary_when_partially_vs_fully_handled_then_fails_closed_or_discharges() {
    let ext_sig = Signature {
        params: vec![BoundaryType::Int],
        ret: BoundaryType::Text,
        ret_optional: false,
        effects: Effects {
            io: true,
            io_untagged: false,
            io_caps: caps(&["db/read"]),
            fails: vec![],
        },
    };
    let d = db_dialect();
    let resolver = |sym: &str| -> Result<Option<Signature>, String> {
        if sym == "ext/read" {
            Ok(Some(ext_sig.clone()))
        } else {
            Ok(None)
        }
    };

    let partial = declare_with_externs(
        &d,
        "f",
        "(fn [id] (with [db/fetch (fn [_] \"mock\")] (ext/read id)))",
        resolver,
    )
    .expect("should compile");
    assert_eq!(partial.signature().effects.io_caps, caps(&["db/read"]));

    let full = declare_with_externs(
        &d,
        "f",
        "(fn [id] (with [db/fetch (fn [_] \"mock\") db/list (fn [] [])] (ext/read id)))",
        resolver,
    )
    .expect("should compile");
    assert!(!full.signature().effects.io);
    assert!(full.signature().effects.io_caps.is_empty());
}

#[cfg(feature = "modules")]
#[test]
fn given_opaque_defsig_boundary_when_partially_vs_fully_handled_then_fails_closed_or_discharges() {
    let d = db_dialect();
    let partial_src = r#"
        (defsig helper [int] -> text ! #{db/read})
        (def helper (fn [id] (db/fetch id)))
        (def main (fn [id] (with [db/fetch (fn [_] "mock")] (helper id))))
    "#;
    let partial_mod = declare_module(&d, "m", partial_src).expect("should compile");
    let main_fn = partial_mod.get("main").expect("main");
    assert_eq!(main_fn.signature().effects.io_caps, caps(&["db/read"]));

    let full_src = r#"
        (defsig helper [int] -> text ! #{db/read})
        (def helper (fn [id] (db/fetch id)))
        (def main (fn [id] (with [db/fetch (fn [_] "mock") db/list (fn [] [])] (helper id))))
    "#;
    let full_mod = declare_module(&d, "m", full_src).expect("should compile");
    let main_full = full_mod.get("main").expect("main");
    assert!(!main_full.signature().effects.io);
    assert!(main_full.signature().effects.io_caps.is_empty());
}

#[test]
fn given_escaping_closure_or_lazy_when_inside_with_then_effects_are_not_discharged() {
    let d = db_dialect();

    let escaped = declare_with(
        &d,
        "f",
        "(fn [id] (let [thunk (with [db/fetch (fn [_] \"mock\")] (fn [] (db/fetch id)))] (thunk)))",
    )
    .expect("should compile");
    assert!(escaped.signature().effects.io);
    assert_eq!(escaped.signature().effects.io_caps, caps(&["db/read"]));

    let lazy_err = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/fetch (fn [_] \"mock\")] '(db/fetch id)))",
    )
    .expect_err("lazy thunk with effect inside with must remain rejected");
    assert!(!lazy_err.message.is_empty());
}

#[test]
fn given_open_effect_tail_and_untagged_io_when_inside_with_then_preserved() {
    let d = db_dialect().command(CommandSig::new("raw/io", vec![], ct_int()));

    let untagged = declare_with(
        &d,
        "f",
        "(fn [id] (with [db/fetch (fn [_] \"mock\") raw/io (fn [] 1)] (let [_ (db/fetch id)] (raw/io))))",
    )
    .expect("should compile");
    let eff = &untagged.signature().effects;
    assert!(eff.io);
    assert!(eff.io_untagged);
    assert!(eff.io_caps.is_empty());

    let poly_preserved = declare_with(
        &d,
        "f",
        "(fn [id] (let [run (fn [g] (with [db/fetch (fn [_] \"mock\")] (g id)))] (run (fn [x] (let [_ (db/fetch x)] (audit/log \"hi\"))))))",
    )
    .expect("should compile");
    assert_eq!(
        poly_preserved.signature().effects.io_caps,
        caps(&["db/read", "audit"])
    );

    let hof_discharged = declare_with(
        &d,
        "f",
        "(fn [id] (let [apply-it (fn [g] (g id))] (with [db/fetch (fn [_] \"mock\")] (apply-it (fn [x] (db/fetch x))))))",
    )
    .expect("should compile");
    assert!(!hof_discharged.signature().effects.io);
    assert!(hof_discharged.signature().effects.io_caps.is_empty());
}

#[test]
fn given_specialized_command_when_intercepted_by_with_then_runs_pure_handler() {
    let d = specialized_dialect();
    let f = declare_with(
        &d,
        "f",
        "(fn [id] (with [tx/get (fn [_ k] (if (= k 1) \"alice\" \"guest\"))] (tx/get \"users\" id)))",
    )
    .expect("compiles");
    let limits = crate::Limits::unbounded(crate::DEFAULT_FUEL);
    assert_eq!(
        f.call(&[crate::Value::Int(1)], &limits).result,
        Ok(crate::Value::text("alice"))
    );
    assert_eq!(
        f.call(&[crate::Value::Int(2)], &limits).result,
        Ok(crate::Value::text("guest"))
    );
}
