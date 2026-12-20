use crate::ast::Pos;
use crate::types::{
    free_effect_vars, free_vars, substitute_vars_and_effects, ArenaEffectRow, ArenaFailEffect,
    EffectOrigin, EffectRow, EffectRowId, FailEffect, Infer, Type, TypeArena, TypeId, TypeNode,
    UnifyError,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const STACK_BYTES: usize = 256 * 1024;
const DEEP_LEVELS: usize = 100_000;

fn run_on_small_stack<F>(name: &str, f: F)
where
    F: FnOnce() + Send + 'static,
{
    let handle = std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(STACK_BYTES)
        .spawn(f)
        .expect("spawn 256 KiB test thread");
    handle
        .join()
        .expect("256 KiB thread completed without overflow");
}

#[test]
fn given_type_node_when_sized_then_copy_and_at_most_16_bytes() {
    fn assert_copy<T: Copy>() {}
    assert_copy::<TypeNode>();
    assert_copy::<TypeId>();
    assert_copy::<EffectRowId>();
    assert!(
        std::mem::size_of::<TypeNode>() <= 16,
        "TypeNode size {} exceeds 16 bytes",
        std::mem::size_of::<TypeNode>()
    );
}

#[test]
fn given_doubling_alias_chain_when_interned_then_nodes_stay_linear_and_count_refuses_expansion() {
    let mut arena = TypeArena::new();
    let mut cur = TypeId::INT;
    for _ in 0..24 {
        cur = arena.intern_tuple(&[cur, cur]);
    }
    assert_eq!(arena.node_count(), 7 + 24);

    let counted = arena.count_tree_nodes(cur, 100_000);
    assert!(
        matches!(counted, Err(n) if n > 100_000),
        "expected expansion refusal over 100,000 nodes, got {counted:?}"
    );

    let rendered = arena.render_type_with_limit(cur, 80);
    assert!(
        rendered.ends_with("..."),
        "expected cutoff render, got {rendered}"
    );
    assert!(
        rendered.len() <= 96,
        "cutoff render too long: {}",
        rendered.len()
    );
}

#[test]
fn given_open_records_with_distinct_row_vars_when_interned_then_ids_remain_distinct() {
    let mut arena = TypeArena::new();
    let a = arena.intern_name("a");

    let open_r1 = arena.intern_record(&[(a, TypeId::INT)], Some(1));
    let open_r2 = arena.intern_record(&[(a, TypeId::INT)], Some(2));
    let open_r1_again = arena.intern_record(&[(a, TypeId::INT)], Some(1));
    let closed_1 = arena.intern_record(&[(a, TypeId::INT)], None);
    let closed_2 = arena.intern_record(&[(a, TypeId::INT)], None);

    assert_ne!(open_r1, open_r2);
    assert_eq!(open_r1, open_r1_again);
    assert_eq!(closed_1, closed_2);
    assert_ne!(open_r1, closed_1);
}

#[test]
fn given_max_nodes_limit_when_arena_grows_past_it_then_exceeds_max_nodes_reports_true() {
    let mut arena = TypeArena::with_max_nodes(9);
    assert_eq!(arena.max_nodes(), Some(9));
    assert!(!arena.exceeds_max_nodes());

    let l1 = arena.intern_list(TypeId::INT);
    let l2 = arena.intern_list(l1);
    assert!(!arena.exceeds_max_nodes());

    let _l3 = arena.intern_list(l2);
    assert!(arena.exceeds_max_nodes());

    arena.set_max_nodes(Some(100));
    assert!(!arena.exceeds_max_nodes());
    arena.set_max_nodes(None);
    assert_eq!(arena.max_nodes(), None);
}

#[test]
fn given_arena_effect_row_and_fresh_id_when_rendered_and_unified_then_matches_owned() {
    let mut inf = Infer::default();
    let fresh = inf.fresh_id();
    assert_eq!(inf.unify_id(fresh, TypeId::TEXT), Ok(()));
    assert_eq!(inf.resolve_id(fresh), TypeId::TEXT);

    let eff = inf.arena.intern_effect_row(ArenaEffectRow {
        io: true,
        io_origin: None,
        fails: vec![ArenaFailEffect {
            ty: TypeId::TEXT,
            origin: None,
        }],
        tail: Some(0),
        tail_origin: None,
    });
    assert_eq!(inf.arena.render_effect_row(eff), "! {io, fail text | e}");
    assert_eq!(inf.arena.render_effect_row(EffectRowId::PURE), "");
}

#[cfg(feature = "modules")]
#[test]
fn given_skolem_in_arena_when_checked_then_contains_skolem_id_detects_it() {
    let mut arena = TypeArena::new();
    let name = arena.intern_name("a");
    let sk = arena.intern_skolem(0, name);
    let wrapped = arena.intern_list(sk);
    assert!(arena.contains_skolem_id(wrapped));
    let int_list = arena.intern_list(TypeId::INT);
    assert!(!arena.contains_skolem_id(int_list));
}

#[test]
fn given_100k_deep_types_when_unify_resolve_substitute_occurs_free_vars_render_on_256k_stack_then_all_succeed(
) {
    run_on_small_stack("t12-deep-arena-ops", || {
        let mut inf = Infer::default();
        let v0 = inf.fresh_var();
        let v1 = inf.fresh_var();
        let tv0 = inf.arena.intern_var(v0);
        let tv1 = inf.arena.intern_var(v1);

        let mut deep_a = tv0;
        let mut deep_b = tv1;
        for _ in 0..DEEP_LEVELS {
            deep_a = inf.arena.intern_list(deep_a);
            deep_b = inf.arena.intern_list(deep_b);
        }

        let mut fvs = BTreeSet::new();
        inf.arena.free_vars_id(deep_a, &mut fvs);
        assert_eq!(fvs, BTreeSet::from([v0]));

        let mut eff_fvs = BTreeSet::new();
        inf.arena.free_effect_vars_id(deep_a, &mut eff_fvs);
        assert!(eff_fvs.is_empty());

        let v2 = inf.fresh_var();
        let sub_map = BTreeMap::from([(v0, v2)]);
        let subbed = inf.arena.substitute_id(deep_a, &sub_map, &BTreeMap::new());
        let mut sub_fvs = BTreeSet::new();
        inf.arena.free_vars_id(subbed, &mut sub_fvs);
        assert_eq!(sub_fvs, BTreeSet::from([v2]));

        assert!(inf.occurs_id(v0, deep_a));
        assert!(!inf.occurs_id(v1, deep_a));

        assert_eq!(inf.unify_id(deep_a, deep_b), Ok(()));
        assert_eq!(inf.unify_id(tv1, TypeId::INT), Ok(()));

        let resolved_a = inf.resolve_id(deep_a);
        let resolved_b = inf.resolve_id(deep_b);
        assert_eq!(resolved_a, resolved_b);

        let rendered = inf.arena.render_type(resolved_a);
        assert!(rendered.starts_with("(list (list "));
        assert!(rendered.contains("int"));

        let short = inf.arena.render_type_with_limit(resolved_a, 40);
        assert!(short.ends_with("..."));
    });
}

#[test]
fn given_100k_deep_effect_fn_chain_when_rendered_on_256k_stack_then_no_overflow() {
    run_on_small_stack("t12-deep-effect-render", || {
        let mut arena = TypeArena::new();
        let mut cur = TypeId::INT;
        for _ in 0..50_000 {
            let eff = arena.intern_effect_row(ArenaEffectRow {
                io: false,
                io_origin: None,
                fails: vec![ArenaFailEffect {
                    ty: cur,
                    origin: None,
                }],
                tail: None,
                tail_origin: None,
            });
            cur = arena.intern_fn(&[], TypeId::UNIT, eff);
        }
        let s = arena.render_type_with_limit(cur, 128);
        assert!(s.starts_with("(fn () unit ! {fail "));
        assert!(s.ends_with("..."));
    });
}

#[test]
fn given_row_tail_bound_during_common_field_unification_when_unifying_rows_then_recheck_handles_new_fields(
) {
    let mut inf = Infer::default();
    let r1 = inf.fresh_var();
    let r2 = inf.fresh_var();
    let k_self = inf.arena.intern_name("self");
    let k_x = inf.arena.intern_name("x");
    let k_y = inf.arena.intern_name("y");

    let rec_x_int = inf.arena.intern_record(&[(k_x, TypeId::INT)], None);
    let tv_r1 = inf.arena.intern_var(r1);

    let a = inf.arena.intern_record(&[(k_self, tv_r1)], Some(r1));
    let b = inf
        .arena
        .intern_record(&[(k_self, rec_x_int), (k_y, TypeId::TEXT)], Some(r2));

    let res = inf.unify_id(a, b);
    assert_eq!(
        res,
        Err(UnifyError::MissingField {
            field: Arc::from("y"),
            record: "{:x int}".to_string(),
        })
    );
}

#[test]
fn given_every_type_and_effect_variant_when_roundtripped_and_operated_on_then_arena_matches_owned_behavior(
) {
    let mut inf = Infer::default();
    let v_a = inf.fresh_var();
    let v_r = inf.fresh_var();
    let e_tail = inf.fresh_effect_var();

    let origin = Some(EffectOrigin {
        call: Arc::from("op"),
        pos: Pos { line: 3, col: 7 },
    });
    let eff = EffectRow {
        io: true,
        io_origin: origin.clone(),
        fails: vec![FailEffect {
            ty: Type::Text,
            origin: origin.clone(),
        }],
        tail: Some(e_tail),
        tail_origin: origin,
    };

    let mut rec_fields = BTreeMap::new();
    rec_fields.insert(Arc::from("a"), Type::Var(v_a));
    rec_fields.insert(Arc::from("b"), Type::Bool);

    let mut variants = BTreeMap::new();
    variants.insert(Arc::from("None"), None);
    variants.insert(Arc::from("Some"), Some(Type::Char));

    let complex = Type::Fn(
        vec![
            Type::Int,
            Type::Float,
            Type::Unit,
            Type::List(Box::new(Type::Set(Box::new(Type::Text)))),
            Type::Map(
                Box::new(Type::Text),
                Box::new(Type::Option(Box::new(Type::Int))),
            ),
            Type::Tuple(vec![
                Type::Record(rec_fields, Some(v_r)),
                Type::Enum(Arc::from("Maybe"), variants),
            ]),
        ],
        Box::new(Type::Var(v_a)),
        eff.clone().into_fn_eff(),
    );

    let id = inf.arena.intern_type(&complex);
    let roundtrip = inf.arena.to_type(id);
    assert_eq!(roundtrip, complex);
    assert_eq!(inf.arena.render_type(id), complex.to_string());

    let mut owned_fvs = BTreeSet::new();
    free_vars(&complex, &mut owned_fvs);
    let mut arena_fvs = BTreeSet::new();
    inf.arena.free_vars_id(id, &mut arena_fvs);
    assert_eq!(arena_fvs, owned_fvs);

    let mut owned_efvs = BTreeSet::new();
    free_effect_vars(&complex, &mut owned_efvs);
    let mut arena_efvs = BTreeSet::new();
    inf.arena.free_effect_vars_id(id, &mut arena_efvs);
    assert_eq!(arena_efvs, owned_efvs);

    let v_a2 = inf.fresh_var();
    let v_r2 = inf.fresh_var();
    let e_tail2 = inf.fresh_effect_var();
    let var_map = BTreeMap::from([(v_a, v_a2), (v_r, v_r2)]);
    let eff_map = BTreeMap::from([(e_tail, e_tail2)]);

    let owned_sub = substitute_vars_and_effects(&complex, &var_map, &eff_map);
    let arena_sub_id = inf.arena.substitute_id(id, &var_map, &eff_map);
    assert_eq!(inf.arena.to_type(arena_sub_id), owned_sub);

    let tv_a = inf.arena.intern_var(v_a);
    assert_eq!(inf.unify_id(tv_a, TypeId::INT), Ok(()));
    let resolved_owned = inf.resolve(&complex);
    let resolved_id = inf.resolve_id(id);
    assert_eq!(inf.arena.to_type(resolved_id), resolved_owned);
    assert_eq!(
        inf.arena.render_type(resolved_id),
        resolved_owned.to_string()
    );
}

#[test]
fn given_pipe_type_when_interned_unified_and_rendered_then_matches_owned_behavior() {
    let mut inf = Infer::default();
    let v = inf.fresh_var();
    let e = inf.fresh_effect_var();
    let eff = EffectRow {
        io: true,
        io_origin: None,
        fails: vec![FailEffect {
            ty: Type::Var(v),
            origin: None,
        }],
        tail: Some(e),
        tail_origin: None,
    };
    let pipe = Type::Pipe(Box::new(Type::Var(v)), Box::new(eff));
    let id = inf.arena.intern_type(&pipe);
    assert_eq!(inf.arena.to_type(id), pipe);
    assert_eq!(inf.arena.render_type(id), pipe.to_string());

    let concrete = Type::Pipe(Box::new(Type::Int), Box::new(EffectRow::io(None)));
    let concrete_id = inf.arena.intern_type(&concrete);
    assert_eq!(
        inf.unify_id(id, concrete_id),
        Err(UnifyError::EffectMismatch {
            effect: "fail int".to_string(),
            origin: None,
        })
    );
}

#[test]
fn given_opaque_types_when_interned_then_same_name_dedups_and_roundtrips() {
    let mut arena = TypeArena::new();
    let ts_name = arena.intern_name("pg/timestamptz");
    let ts1 = arena.intern_opaque(ts_name);
    let ts2 = arena.intern_opaque(ts_name);
    let uuid_name = arena.intern_name("Uuid");
    let uuid = arena.intern_opaque(uuid_name);

    assert_eq!(ts1, ts2);
    assert_ne!(ts1, uuid);
    assert_eq!(arena.node(ts1), TypeNode::Opaque(ts_name));
    assert_eq!(
        arena.to_type(ts1),
        Type::Opaque("pg/timestamptz".to_string())
    );
    assert_eq!(
        arena.intern_type(&Type::Opaque("pg/timestamptz".to_string())),
        ts1
    );
    assert_eq!(arena.render_type(ts1), "pg/timestamptz");
    assert_eq!(
        Type::Opaque("pg/timestamptz".to_string()).to_string(),
        "pg/timestamptz"
    );
}

#[test]
fn given_opaque_types_when_unified_then_nominal_names_must_match() {
    let mut inf = Infer::default();
    let dec_name = inf.arena.intern_name("Decimal");
    let uuid_name = inf.arena.intern_name("Uuid");
    let dec1 = inf.arena.intern_opaque(dec_name);
    let dec2 = inf.arena.intern_opaque(dec_name);
    let uuid = inf.arena.intern_opaque(uuid_name);

    assert_eq!(inf.unify_id(dec1, dec2), Ok(()));
    assert_eq!(inf.unify_id(dec1, uuid), Err(UnifyError::Mismatch));
    assert_eq!(inf.unify_id(dec1, TypeId::TEXT), Err(UnifyError::Mismatch));

    let v = inf.fresh_id();
    assert_eq!(inf.unify_id(v, dec1), Ok(()));
    assert_eq!(inf.resolve_id(v), dec1);
}
