use crate::{
    declare_with, BoundaryType, Budget, BudgetExceeded, CallError, CommandSig, CommandType,
    Dialect, KeyType, Limits, OpaqueTypeSpec, Value,
};
use std::sync::atomic::{AtomicUsize, Ordering};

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

fn decimal_val(n: i64) -> Value {
    let encoded = (n as u64) ^ (1u64 << 63);
    Value::opaque_bytes("Decimal", encoded.to_be_bytes())
}

fn decode_decimal(v: &Value) -> i64 {
    let bytes = v.as_opaque_bytes("Decimal").expect("Decimal opaque");
    let arr: [u8; 8] = bytes.try_into().expect("8-byte Decimal");
    (u64::from_be_bytes(arr) ^ (1u64 << 63)) as i64
}

fn uuid_val(bytes: [u8; 16]) -> Value {
    Value::opaque_bytes("Uuid", bytes)
}

fn token_val(secret: &[u8]) -> Value {
    Value::opaque_bytes("Token", secret)
}

struct CapBudget {
    cap: usize,
    used: AtomicUsize,
}

impl CapBudget {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            used: AtomicUsize::new(0),
        }
    }
}

impl Budget for CapBudget {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        let prev = self.used.fetch_add(bytes, Ordering::Relaxed);
        if prev.saturating_add(bytes) > self.cap {
            self.used.fetch_sub(bytes, Ordering::Relaxed);
            return Err(BudgetExceeded);
        }
        Ok(())
    }

    fn release(&self, bytes: usize) {
        self.used.fetch_sub(bytes, Ordering::Relaxed);
    }
}

fn domain_dialect() -> Dialect {
    Dialect::new()
        .opaque_type(OpaqueTypeSpec::new("Decimal").with_key(true).with_ord(true))
        .opaque_type(OpaqueTypeSpec::new("Uuid").with_key(true))
        .opaque_type(OpaqueTypeSpec::new("Token"))
        .pure_fn(
            CommandSig::new(
                "dec/add",
                vec![
                    CommandType::opaque("Decimal"),
                    CommandType::opaque("Decimal"),
                ],
                CommandType::opaque("Decimal"),
            ),
            |args: &[Value], _ctx: &mut crate::HostCallContext<'_>| {
                let a = decode_decimal(&args[0]);
                let b = decode_decimal(&args[1]);
                Ok(decimal_val(a + b))
            },
        )
        .pure_fn(
            CommandSig::new(
                "dec/from-int",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::opaque("Decimal"),
            ),
            |args: &[Value], _ctx: &mut crate::HostCallContext<'_>| {
                let Value::Int(n) = args[0] else {
                    panic!("expected int");
                };
                Ok(decimal_val(n))
            },
        )
}

#[test]
fn given_decimal_and_uuid_opaques_with_pure_fn_when_used_then_nominal_safety_and_equality_hold() {
    let dialect = domain_dialect();

    let f = declare_with(
        &dialect,
        "add-and-eq",
        r#"(fn [^Decimal a ^Decimal b]
             (let [sum (dec/add a b)]
               (tuple sum (= sum (dec/from-int 30)) (!= a b))))"#,
    )
    .expect("valid Decimal function must compile");

    assert_eq!(
        f.signature().params,
        vec![
            BoundaryType::Opaque("Decimal".to_string()),
            BoundaryType::Opaque("Decimal".to_string()),
        ]
    );

    let out = f
        .call(
            &[decimal_val(10), decimal_val(20)],
            &Limits::unbounded(10_000),
        )
        .result
        .expect("call with valid Decimals must succeed");
    let expected = Value::Tuple(vec![decimal_val(30), Value::Bool(true), Value::Bool(true)].into());
    assert_eq!(out, expected);

    let bad_runtime = f
        .call(
            &[uuid_val([1u8; 16]), decimal_val(20)],
            &Limits::unbounded(10_000),
        )
        .result
        .expect_err("runtime call with Uuid for Decimal param must fail");
    assert!(
        matches!(bad_runtime, CallError::ArgType { index: 0, .. }),
        "expected CallError::ArgType, got {bad_runtime:?}"
    );

    let err = declare_with(
        &dialect,
        "mix-uuid-into-decimal",
        r#"(fn [^Decimal d ^Uuid u] (dec/add d u))"#,
    )
    .expect_err("passing Uuid where Decimal is expected must fail at compile time");
    assert!(
        err.message.contains("Decimal") && err.message.contains("Uuid"),
        "expected Decimal/Uuid mismatch diagnostic, got: {}",
        err.message
    );
}

#[test]
fn given_key_and_non_key_opaques_when_used_in_map_and_set_then_opt_in_is_enforced() {
    let dialect = domain_dialect();

    let map_fn = declare_with(
        &dialect,
        "uuid-map",
        r#"(fn [^Uuid k1 ^Uuid k2 ^(map Uuid int) m]
             (let [m2 (assoc m k1 42)]
               (tuple (get-or m2 k1 0) (get-or m2 k2 99))))"#,
    )
    .expect("Uuid with key: true must work as map key");

    let u1 = uuid_val([1u8; 16]);
    let u2 = uuid_val([2u8; 16]);
    let empty_map = Value::Map(crate::OrdMap::new());
    let out = map_fn
        .call(
            &[u1.clone(), u2.clone(), empty_map],
            &Limits::unbounded(10_000),
        )
        .result
        .expect("assoc and get-or with Uuid keys must succeed");
    assert_eq!(
        out,
        Value::Tuple(vec![Value::Int(42), Value::Int(99)].into())
    );

    let set_fn = declare_with(
        &dialect,
        "dec-set",
        r#"(fn [^Decimal d1 ^Decimal d2 ^(set Decimal) s]
             (let [s2 (set/conj s d1)]
               (tuple (contains s2 d1) (contains s2 d2))))"#,
    )
    .expect("Decimal with key: true must work as set element");
    let out = set_fn
        .call(
            &[
                decimal_val(5),
                decimal_val(6),
                Value::Set(crate::OrdSet::new()),
            ],
            &Limits::unbounded(10_000),
        )
        .result
        .expect("set/conj and contains with Decimal must succeed");
    assert_eq!(
        out,
        Value::Tuple(vec![Value::Bool(true), Value::Bool(false)].into())
    );

    for (name, src) in [
        ("token-map-ann", "(fn [^(map Token int) m] m)"),
        ("token-set-ann", "(fn [^(set Token) s] s)"),
        ("token-hmap", "(fn [^Token t] (hmap t 1))"),
        ("token-assoc", "(fn [^Token t] (assoc (hmap) t 1))"),
        ("token-set-lit", "(fn [^Token t] #{t})"),
        ("token-set-conj", "(fn [^Token t] (set/conj #{} t))"),
    ] {
        let err = declare_with(&dialect, name, src).expect_err(&format!(
            "{name} must fail at compile time for non-key Token"
        ));
        assert!(
            !err.message.is_empty(),
            "expected non-empty diagnostic for {name}"
        );
    }
}

#[test]
fn given_ord_and_non_ord_opaques_when_compared_then_opt_in_is_enforced() {
    let dialect = domain_dialect();

    let ord_fn = declare_with(
        &dialect,
        "cmp-dec",
        r#"(fn [^Decimal a ^Decimal b]
             (tuple (< a b) (<= a b) (> a b) (>= a b)))"#,
    )
    .expect("Decimal with ord: true must support <, <=, >, >=");

    let out = ord_fn
        .call(
            &[decimal_val(10), decimal_val(20)],
            &Limits::unbounded(10_000),
        )
        .result
        .expect("Decimal ordering call must succeed");
    assert_eq!(
        out,
        Value::Tuple(
            vec![
                Value::Bool(true),
                Value::Bool(true),
                Value::Bool(false),
                Value::Bool(false),
            ]
            .into()
        )
    );

    for (name, src) in [
        ("uuid-lt", "(fn [^Uuid a ^Uuid b] (< a b))"),
        ("uuid-ge", "(fn [^Uuid a ^Uuid b] (>= a b))"),
        ("token-lt", "(fn [^Token a ^Token b] (< a b))"),
        ("token-le", "(fn [^Token a ^Token b] (<= a b))"),
    ] {
        let err = declare_with(&dialect, name, src).expect_err(&format!(
            "{name} must fail at compile time for non-ord opaque"
        ));
        assert!(
            err.message.contains("Uuid") || err.message.contains("Token"),
            "expected opaque type name in diagnostic for {name}, got: {}",
            err.message
        );
    }
}

#[test]
fn given_all_opaque_types_when_compared_with_eq_or_ne_then_all_succeed() {
    let dialect = domain_dialect();

    let eq_fn = declare_with(
        &dialect,
        "eq-token",
        r#"(fn [^Token a ^Token b] (tuple (= a b) (!= a b)))"#,
    )
    .expect("Token with key: false, ord: false must still support = and !=");

    let t1 = token_val(b"secret-alpha");
    let t2 = token_val(b"secret-alpha");
    let t3 = token_val(b"secret-beta");
    assert_eq!(
        eq_fn
            .call(&[t1.clone(), t2], &Limits::unbounded(10_000))
            .result
            .unwrap(),
        Value::Tuple(vec![Value::Bool(true), Value::Bool(false)].into())
    );
    assert_eq!(
        eq_fn
            .call(&[t1, t3], &Limits::unbounded(10_000))
            .result
            .unwrap(),
        Value::Tuple(vec![Value::Bool(false), Value::Bool(true)].into())
    );
}

#[test]
fn given_unregistered_or_non_key_opaque_in_annotations_or_command_sigs_then_compile_fails() {
    let dialect = domain_dialect();

    let err = declare_with(&dialect, "missing-ann", "(fn [^MissingType x] x)")
        .expect_err("unregistered opaque annotation must fail");
    assert!(err.message.contains("MissingType"));

    let err = declare_with(&dialect, "missing-ns-ann", "(fn [^pg/missing x] x)")
        .expect_err("unregistered namespaced opaque annotation must fail");
    assert!(err.message.contains("pg/missing"));

    let bad_pure = Dialect::new().pure_fn(
        CommandSig::new(
            "bad/pure",
            vec![CommandType::opaque("Unregistered")],
            CommandType::unit(),
        ),
        |_args: &[Value], _ctx: &mut crate::HostCallContext<'_>| Ok(Value::Unit),
    );
    let err = declare_with(&bad_pure, "f", "(fn [^int x] x)")
        .expect_err("pure_fn referencing unregistered opaque must fail");
    assert!(err.message.contains("Unregistered"));

    let bad_cmd = Dialect::new().command(CommandSig::new(
        "bad/cmd",
        vec![],
        CommandType::Scalar(BoundaryType::Opaque("Unregistered".to_string())),
    ));
    let err = declare_with(&bad_cmd, "f", "(fn [^int x] x)")
        .expect_err("command referencing unregistered opaque must fail");
    assert!(err.message.contains("Unregistered"));

    let bad_src = Dialect::new().pipe_source(CommandSig::new(
        "bad/src",
        vec![],
        CommandType::opaque("Unregistered"),
    ));
    let err = declare_with(&bad_src, "f", "(fn [^int x] x)")
        .expect_err("pipe_source referencing unregistered opaque must fail");
    assert!(err.message.contains("Unregistered"));

    let bad_key_cmd = Dialect::new()
        .opaque_type(OpaqueTypeSpec::new("Token"))
        .command(CommandSig::new(
            "bad/key-cmd",
            vec![CommandType::map(
                KeyType::Opaque("Token".to_string()),
                CommandType::Scalar(BoundaryType::Int),
            )],
            CommandType::unit(),
        ));
    let err = declare_with(&bad_key_cmd, "f", "(fn [^int x] x)")
        .expect_err("command using non-key opaque in KeyType must fail");
    assert!(err.message.contains("Token"));
}

#[test]
fn given_oversized_opaque_return_or_str_render_then_budget_enforced_and_bytes_redacted() {
    let dialect = Dialect::new()
        .opaque_type(OpaqueTypeSpec::new("Token"))
        .pure_fn(
            CommandSig::new(
                "tok/make-big",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::opaque("Token"),
            ),
            |args: &[Value], _ctx: &mut crate::HostCallContext<'_>| {
                let Value::Int(len) = args[0] else {
                    panic!("expected int");
                };
                Ok(Value::opaque_bytes("Token", vec![b'X'; len as usize]))
            },
        );

    let make_big = declare_with(&dialect, "make-big", "(fn [^int n] (tok/make-big n))")
        .expect("make-big must compile");
    let cap = CapBudget::new(256);
    let tight = Limits::unbounded(10_000).with_budget(&cap);
    let err = make_big
        .call(&[Value::Int(4096)], &tight)
        .result
        .expect_err("oversized opaque return must exceed memory budget");
    assert!(
        matches!(err, CallError::Memory),
        "expected CallError::Memory, got {err:?}"
    );

    let id_fn =
        declare_with(&dialect, "id-tok", "(fn [^Token t] t)").expect("id on opaque must compile");
    let returned = id_fn
        .call(
            &[token_val(b"TOP-SECRET-BYTES")],
            &Limits::unbounded(10_000),
        )
        .result
        .expect("id on opaque must succeed");
    assert_eq!(returned.to_string(), "#<Token>");
    assert!(!returned.to_string().contains("TOP-SECRET"));
}

#[cfg(feature = "modules")]
#[test]
fn given_namespaced_opaque_in_module_when_used_in_defsig_deftype_and_defdata_then_checked() {
    use crate::declare_module;

    let dialect = Dialect::new()
        .opaque_type(
            OpaqueTypeSpec::new("pg/timestamptz")
                .with_key(true)
                .with_ord(true),
        )
        .opaque_type(OpaqueTypeSpec::new("Token"));

    let src = r#"
        (deftype Ts pg/timestamptz)
        (deftype TsMap (map Ts int))
        (defdata Audit (Created pg/timestamptz) Cleared)
        (defsig after? [pg/timestamptz pg/timestamptz] -> bool)
        (def after? (fn [a b] (> a b)))
        (defsig wrap-list [(list pg/timestamptz)] -> (list pg/timestamptz))
        (def wrap-list (fn [xs] xs))
        (defsig index-ts [Ts int TsMap] -> TsMap)
        (def index-ts (fn [t v m] (assoc m t v)))
        (defsig tag-audit [pg/timestamptz] -> Audit)
        (def tag-audit (fn [t] (Audit/Created t)))
    "#;
    let m = declare_module(&dialect, "audit", src)
        .expect("namespaced opaque in defsig/deftype/defdata must compile");

    let after = m.get("after?").expect("after? export");
    let t1 = Value::opaque_bytes("pg/timestamptz", [0u8, 0, 0, 1]);
    let t2 = Value::opaque_bytes("pg/timestamptz", [0u8, 0, 0, 2]);
    assert_eq!(
        after
            .call(&[t2.clone(), t1.clone()], &Limits::unbounded(10_000))
            .result
            .unwrap(),
        Value::Bool(true)
    );

    let index_ts = m.get("index-ts").expect("index-ts export");
    let updated = index_ts
        .call(
            &[t1.clone(), Value::Int(7), Value::Map(crate::OrdMap::new())],
            &Limits::unbounded(10_000),
        )
        .result
        .expect("index-ts call must succeed");
    assert!(matches!(updated, Value::Map(_)));

    let bad_alias_map = r#"
        (deftype BadKey Token)
        (deftype BadMap (map BadKey int))
        (def f (fn [^BadMap m] m))
    "#;
    let err = declare_module(&dialect, "bad_mod", bad_alias_map)
        .expect_err("deftype alias to non-key opaque in map key must fail");
    assert!(!err.message.is_empty());
}
