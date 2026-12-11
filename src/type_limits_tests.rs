use crate::{
    compile_core_with, declare, declare_with, Dialect, TypeLimits, DEFAULT_MAX_TYPE_NODES,
};
use std::time::Instant;

#[cfg(any(feature = "modules", feature = "include"))]
fn doubling_deftypes(levels: usize) -> String {
    let mut s = String::from("(deftype A0 int)\n");
    for i in 1..=levels {
        s.push_str(&format!("(deftype A{i} (tuple A{} A{}))\n", i - 1, i - 1));
    }
    s
}

#[cfg(feature = "modules")]
#[test]
fn given_doubling_alias_chain_exported_from_module_when_declared_then_refused_before_copy_out() {
    let mut src = doubling_deftypes(17);
    src.push_str("(def big (fn [^A17 x] x))\n");
    let err = crate::declare_module(&Dialect::new(), "doubling_mod", &src)
        .expect_err("module export whose expanded signature exceeds 100k nodes must be refused");
    assert!(
        err.message.contains("maximum type nodes"),
        "expected type-size diagnostic, got: {}",
        err.message
    );
}

#[cfg(feature = "include")]
#[test]
fn given_doubling_alias_chain_when_declared_for_artifact_signature_then_refused_before_copy_out() {
    let types = doubling_deftypes(17);
    let dialect = Dialect::new().with_loader(move |name| match name {
        "types.klisp" => Ok(types.clone()),
        other => Err(format!("unknown include: {other}")),
    });
    let err = declare_with(
        &dialect,
        "big_fn",
        r#"(include "types.klisp") (fn [^A17 x] x)"#,
    )
    .expect_err("public/artifact signature whose expanded tree exceeds 100k nodes must be refused");
    assert!(
        err.message.contains("maximum type nodes"),
        "expected type-size diagnostic, got: {}",
        err.message
    );
}

#[test]
fn given_doubling_type_mismatch_when_declared_then_diagnostic_is_bounded_by_cutoff() {
    let mut src = String::from("(fn [] (let [a0 1");
    for i in 1..=14 {
        src.push_str(&format!(" a{i} (tuple a{} a{})", i - 1, i - 1));
    }
    src.push_str("] (+ a14 1)))");
    let err = declare("diag_cutoff", &src).expect_err("type mismatch should fail");
    assert!(
        err.message.len() < 1024,
        "expected bounded diagnostic with cutoff, got {} bytes",
        err.message.len()
    );
    assert!(
        err.message.contains("..."),
        "expected truncated type with `...`, got: {}",
        err.message
    );
}

#[test]
fn given_small_type_limits_when_declaring_then_arena_budget_refuses_declaration() {
    let dialect = Dialect::new().with_type_limits(TypeLimits { max_nodes: 8 });
    assert_eq!(dialect.type_limits(), TypeLimits { max_nodes: 8 });
    let err = declare_with(
        &dialect,
        "over_budget",
        "(fn [x] (let [a [x x] b [a a] c {:x a :y b}] c))",
    )
    .expect_err("declaration exceeding max_nodes must be refused");
    assert!(
        err.message.contains("maximum type nodes (8)"),
        "expected budget diagnostic, got: {}",
        err.message
    );

    let zero = Dialect::new().with_type_limits(TypeLimits { max_nodes: 0 });
    let zero_err = declare_with(&zero, "zero_budget", "(fn [x] (+ x 1))")
        .expect_err("zero max_nodes must refuse every declaration");
    assert!(
        zero_err.message.contains("maximum type nodes (0)"),
        "expected zero budget diagnostic, got: {}",
        zero_err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_zero_type_limits_when_declaring_empty_module_then_refused() {
    let zero = Dialect::new().with_type_limits(TypeLimits { max_nodes: 0 });
    let err = crate::declare_module(&zero, "empty_zero", "")
        .expect_err("zero max_nodes must refuse even an empty module");
    assert!(
        err.message.contains("maximum type nodes (0)"),
        "expected zero budget diagnostic, got: {}",
        err.message
    );
}

#[test]
fn given_24_level_doubling_fail_effect_when_declared_or_recovered_then_finishes_under_one_second() {
    let mut prefix = String::from("(fn [^bool flag] (let [a0 1");
    for i in 1..=24 {
        prefix.push_str(&format!(" a{i} (tuple a{} a{})", i - 1, i - 1));
    }

    let bare_src = format!("{prefix}] (if flag (fail a24) (fail \"err\"))))");
    let start = Instant::now();
    let err = declare("fail_doubling_bare", &bare_src)
        .expect_err("bare 24-level doubling fail effect must be refused at copy-out");
    assert!(
        start.elapsed().as_secs_f64() < 1.0,
        "bare 24-level doubling fail effect took {:?}",
        start.elapsed()
    );
    assert!(
        err.message.contains("maximum type nodes"),
        "expected copy-out budget diagnostic, got: {}",
        err.message
    );

    let recovered_src = format!("{prefix}] (recover (if flag (fail a24) (fail \"err\")) _ 0)))");
    let start = Instant::now();
    let f = declare("fail_doubling_recovered", &recovered_src)
        .expect("recovered 24-level doubling fail effect should compile with sharing");
    assert!(
        start.elapsed().as_secs_f64() < 1.0,
        "recovered 24-level doubling fail effect took {:?}",
        start.elapsed()
    );
    assert_eq!(f.signature().to_string(), "(bool) -> int");
}

#[cfg(feature = "modules")]
#[test]
fn given_small_type_limits_when_resolving_deftypes_then_alias_budget_refuses() {
    let dialect = Dialect::new().with_type_limits(TypeLimits { max_nodes: 8 });
    let mut src = doubling_deftypes(10);
    src.push_str("(def f (fn [^int x] x))\n");
    let err = crate::declare_module(&dialect, "alias_budget", &src)
        .expect_err("alias resolution exceeding max_nodes must be refused");
    assert!(
        err.message.contains("maximum type nodes (8)"),
        "expected alias budget diagnostic, got: {}",
        err.message
    );
}

#[test]
fn given_small_type_limits_when_copying_out_doubling_signature_then_refused() {
    let dialect = Dialect::new().with_type_limits(TypeLimits { max_nodes: 40 });
    let src = "(fn [] (let [a0 1 a1 (tuple a0 a0) a2 (tuple a1 a1) a3 (tuple a2 a2) a4 (tuple a3 a3) a5 (tuple a4 a4)] a5))";
    let err = declare_with(&dialect, "small_copyout", src)
        .expect_err("63-node expanded signature must be refused under max_nodes=40");
    assert!(
        err.message.contains("maximum type nodes (40)"),
        "expected copy-out budget diagnostic, got: {}",
        err.message
    );
}

#[test]
fn given_doubling_fail_type_in_recover_when_declared_then_refused_before_copy_out() {
    let mut src = String::from("(fn [^bool flag] (let [a0 1");
    for i in 1..=17 {
        src.push_str(&format!(" a{i} (tuple a{} a{})", i - 1, i - 1));
    }
    src.push_str("] (recover (if flag (fail a17) (fail \"err\")) [l r] (if (= l a16) 1 2) _ 0)))");
    let err = declare("recover_doubling", &src)
        .expect_err("doubling fail type in recover pattern must be refused before copy-out");
    assert!(
        err.message.contains("maximum type nodes"),
        "expected type budget diagnostic, got: {}",
        err.message
    );
}

#[test]
fn given_g3_exponential_let_doubling_when_declared_then_finishes_under_one_second() {
    let mut inner_src = String::from("(fn [] (let [a0 1");
    for i in 1..=26 {
        inner_src.push_str(&format!(" a{i} (tuple a{} a{})", i - 1, i - 1));
    }
    inner_src.push_str("] 0))");

    let start = Instant::now();
    let f = declare("let_doubling_internal", &inner_src)
        .expect("internal 26-level let doubling should compile with sharing");
    assert!(
        start.elapsed().as_secs_f64() < 1.0,
        "26-level let doubling took {:?}",
        start.elapsed()
    );
    assert_eq!(f.signature().to_string(), "() -> int");

    let mut exported_src = String::from("(fn [] (let [a0 1");
    for i in 1..=26 {
        exported_src.push_str(&format!(" a{i} (tuple a{} a{})", i - 1, i - 1));
    }
    exported_src.push_str("] a26))");

    let start = Instant::now();
    let err = declare("let_doubling_exported", &exported_src)
        .expect_err("exported 26-level let doubling must be refused at copy-out");
    assert!(
        start.elapsed().as_secs_f64() < 1.0,
        "exported 26-level let doubling refusal took {:?}",
        start.elapsed()
    );
    assert!(
        err.message.contains("maximum type nodes"),
        "expected copy-out budget diagnostic, got: {}",
        err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_g3_24_level_alias_doubling_when_declared_then_finishes_under_one_second() {
    let mut internal_src = doubling_deftypes(24);
    internal_src.push_str("(def f (fn [^int x] (let [g (fn [^A24 y] 0)] x)))\n");
    let start = Instant::now();
    let m = crate::declare_module(&Dialect::new(), "alias24_ok", &internal_src)
        .expect("internal 24-level alias doubling should compile with sharing");
    assert!(
        start.elapsed().as_secs_f64() < 1.0,
        "internal 24-level alias doubling took {:?}",
        start.elapsed()
    );
    assert!(m.get("f").is_some());

    let mut exported_src = doubling_deftypes(24);
    exported_src.push_str("(def big (fn [^A24 x] x))\n");
    let start = Instant::now();
    let err = crate::declare_module(&Dialect::new(), "alias24_refused", &exported_src)
        .expect_err("exported 24-level alias doubling must be refused at copy-out");
    assert!(
        start.elapsed().as_secs_f64() < 1.0,
        "exported 24-level alias doubling refusal took {:?}",
        start.elapsed()
    );
    assert!(
        err.message.contains("maximum type nodes"),
        "expected copy-out budget diagnostic, got: {}",
        err.message
    );
}

#[test]
fn given_representative_declarations_when_measuring_arena_then_default_is_at_least_10x_largest() {
    let doubling_24 = {
        let mut s = String::from("(fn [] (let [a0 1");
        for i in 1..=24 {
            s.push_str(&format!(" a{i} (tuple a{} a{})", i - 1, i - 1));
        }
        s.push_str("] 0))");
        s
    };
    let cases: &[(&str, &str)] = &[
        (
            "nested_records_and_maps",
            r#"(fn [items]
                 (let [acc (fold (fn [it m]
                                   (assoc m (:id it) {:name (:name it)
                                                      :tags (:tags it)
                                                      :score (+ (:a it) (:b it))}))
                                 (hmap)
                                 items)]
                   {:count (map-len acc) :entries acc}))"#,
        ),
        (
            "loop_and_match",
            r#"(fn [xs]
                 (loop [rem xs acc [] total 0]
                   (match rem
                     [] {:items acc :total total}
                     [h & t] (recur t (cons (tuple h (+ h 1)) acc) (+ total h)))))"#,
        ),
        (
            "higher_order_and_recover",
            r#"(fn [xs]
                 (let [safe (fn [n] (if (= n 0) (fail "zero") (/ 100 n)))]
                   (map (fn [x] (recover (safe x) _ 0)) xs)))"#,
        ),
        ("let_doubling_24", &doubling_24),
    ];

    let dialect = Dialect::new();
    let mut largest_name = "";
    let mut largest_nodes: usize = 0;

    for &(name, src) in cases {
        let core = compile_core_with(&dialect, name, src)
            .unwrap_or_else(|e| panic!("representative case `{name}` failed: {}", e.message));
        let nodes = core.inferred.arena.node_count();
        if nodes > largest_nodes {
            largest_nodes = nodes;
            largest_name = name;
        }
    }

    eprintln!(
        "G4 largest TypeArena node count: {largest_nodes} ({largest_name}), default max_nodes: {DEFAULT_MAX_TYPE_NODES}"
    );
    assert!(
        DEFAULT_MAX_TYPE_NODES >= largest_nodes.saturating_mul(10),
        "DEFAULT_MAX_TYPE_NODES ({DEFAULT_MAX_TYPE_NODES}) must be at least 10x largest arena ({largest_nodes} in {largest_name})"
    );
}

#[cfg(feature = "modules")]
fn open_record_doubling_deftypes(levels: usize) -> String {
    let mut s = String::from("(deftype A0 int)\n(deftype A1 {:l A0 :r A0})\n");
    for i in 2..=levels {
        s.push_str(&format!(
            "(deftype A{i} (open {{:l A{} :r A{}}}))\n",
            i - 1,
            i - 1
        ));
    }
    s
}

#[cfg(feature = "modules")]
#[test]
fn given_open_record_doubling_alias_in_fn_hint_when_declared_then_refused_within_budget() {
    let mut src = open_record_doubling_deftypes(27);
    src.push_str("(def f (fn [^A27 x] 1))\n");

    let tight = Dialect::new().with_type_limits(TypeLimits { max_nodes: 8192 });
    let start = Instant::now();
    let err = crate::declare_module(&tight, "open_alias_hint_tight", &src)
        .expect_err("27-step open-record doubling alias must be refused under max_nodes=8192");
    assert!(
        start.elapsed().as_secs_f64() < 0.5,
        "tight open-record doubling alias refusal took {:?}",
        start.elapsed()
    );
    assert!(
        err.message.contains("maximum type nodes (8192)"),
        "expected tight budget diagnostic, got: {}",
        err.message
    );

    let start = Instant::now();
    let err = crate::declare_module(&Dialect::new(), "open_alias_hint_default", &src)
        .expect_err("27-step open-record doubling alias must be refused under default TypeLimits");
    assert!(
        start.elapsed().as_secs_f64() < 1.0,
        "default open-record doubling alias refusal took {:?}",
        start.elapsed()
    );
    assert!(
        err.message.contains("maximum type nodes"),
        "expected default budget diagnostic, got: {}",
        err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_open_record_doubling_alias_in_defsig_when_declared_then_refused_within_budget() {
    let mut src = open_record_doubling_deftypes(27);
    src.push_str("(defsig f [A27] -> int)\n(def f (fn [x] 1))\n");

    let tight = Dialect::new().with_type_limits(TypeLimits { max_nodes: 8192 });
    let start = Instant::now();
    let err = crate::declare_module(&tight, "open_alias_defsig_tight", &src).expect_err(
        "27-step open-record doubling alias in defsig must be refused under max_nodes=8192",
    );
    assert!(
        start.elapsed().as_secs_f64() < 0.5,
        "tight open-record defsig refusal took {:?}",
        start.elapsed()
    );
    assert!(
        err.message.contains("maximum type nodes (8192)"),
        "expected tight budget diagnostic, got: {}",
        err.message
    );

    let start = Instant::now();
    let err = crate::declare_module(&Dialect::new(), "open_alias_defsig_default", &src).expect_err(
        "27-step open-record doubling alias in defsig must be refused under default TypeLimits",
    );
    assert!(
        start.elapsed().as_secs_f64() < 1.0,
        "default open-record defsig refusal took {:?}",
        start.elapsed()
    );
    assert!(
        err.message.contains("maximum type nodes"),
        "expected default budget diagnostic, got: {}",
        err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_open_record_doubling_alias_hitting_budget_in_sig_rigid_when_declared_then_refused() {
    let mut src = open_record_doubling_deftypes(12);
    src.push_str("(defsig f [A12] -> int)\n(def f (fn [x] 1))\n");

    let dialect = Dialect::new().with_type_limits(TypeLimits { max_nodes: 3000 });
    let err = crate::declare_module(&dialect, "open_alias_rigid_budget", &src)
        .expect_err("second expansion in sig_to_rigid_ir exceeding max_nodes must be refused");
    assert!(
        err.message.contains("maximum type nodes (3000)"),
        "expected budget diagnostic, got: {}",
        err.message
    );
}

#[cfg(feature = "modules")]
#[test]
fn given_doubling_alias_hint_mismatch_when_declared_then_diagnostic_is_bounded() {
    let mut src = doubling_deftypes(27);
    src.push_str("(def f (fn [^A27 x] (+ x 1)))\n");
    let start = Instant::now();
    let err = crate::declare_module(&Dialect::new(), "hint_mismatch_doubling", &src)
        .expect_err("hint mismatch against doubling alias must fail");
    assert!(
        start.elapsed().as_secs_f64() < 1.0,
        "hint mismatch formatting took {:?}",
        start.elapsed()
    );
    assert!(
        err.message.len() < 1024,
        "expected bounded hint mismatch diagnostic, got {} bytes",
        err.message.len()
    );
}
