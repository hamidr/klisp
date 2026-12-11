use crate::ast::Pos;
#[cfg(any(feature = "modules", feature = "include"))]
use crate::ir::HintNode;
use crate::ir::{ExprNode, IrArena, PatNode};
use crate::lower::{
    lower_form_to_ir, lower_hint_to_ir, lower_pattern_to_ir, Reservation, TypeAliases,
};
use crate::syntax::{parse_form, SourceLimits, SymbolOrigin, Syntax, SyntaxKind};
use crate::types::{TypeArena, TypeNode};
#[cfg(any(feature = "modules", feature = "include"))]
use std::collections::BTreeSet;
use std::sync::Arc;

const SMALL_STACK_BYTES: usize = 256 * 1024;

fn run_on_small_stack<F>(name: &str, f: F)
where
    F: FnOnce() + Send + 'static,
{
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(SMALL_STACK_BYTES)
        .spawn(f)
        .expect("spawn small-stack thread")
        .join()
        .expect("small-stack thread panicked");
}

fn sym(s: &str) -> Syntax {
    Syntax::new(SyntaxKind::Symbol(Arc::from(s)), Pos { line: 1, col: 1 })
}

fn pos(line: u32, col: u32) -> Pos {
    Pos { line, col }
}

fn parsed(src: &str) -> Syntax {
    parse_form(src, SourceLimits::default()).expect("parse form")
}

#[test]
fn given_100k_deep_expr_syntax_when_lowered_to_ir_on_256kib_stack_then_succeeds_and_drops() {
    run_on_small_stack("ir-expr-100k", || {
        let depth = 100_000usize;
        let mut node = Syntax::new(SyntaxKind::Int(42), pos(1, 1));
        for _ in 0..depth {
            node = Syntax::new(
                SyntaxKind::List(vec![
                    sym("let"),
                    Syntax::new(
                        SyntaxKind::Vector(vec![
                            sym("x"),
                            Syntax::new(SyntaxKind::Int(1), pos(1, 1)),
                        ]),
                        pos(1, 1),
                    ),
                    node,
                ]),
                pos(1, 1),
            );
        }
        let form = Syntax::new(
            SyntaxKind::List(vec![
                sym("fn"),
                Syntax::new(SyntaxKind::Vector(vec![]), pos(1, 1)),
                node,
            ]),
            pos(1, 1),
        );
        let aliases = TypeAliases::new();
        let lowered =
            lower_form_to_ir(&form, &aliases, Reservation::none()).expect("lower 100k expr");
        assert!(lowered.ir.expr_count() >= depth * 2);
        drop(lowered);
        drop(form);
    });
}

#[test]
fn given_100k_deep_pat_syntax_when_lowered_to_ir_on_256kib_stack_then_succeeds_and_drops() {
    run_on_small_stack("ir-pat-100k", || {
        let depth = 100_000usize;
        let mut node = sym("leaf");
        for _ in 0..depth {
            node = Syntax::new(SyntaxKind::List(vec![sym("some"), node]), pos(1, 1));
        }
        let aliases = TypeAliases::new();
        let mut ir = IrArena::new();
        let pat_id = lower_pattern_to_ir(&node, &mut ir, &aliases, false).expect("lower 100k pat");
        assert_eq!(ir.pat_count(), depth + 1);
        assert!(!ir.pat_is_irrefutable(pat_id));
        drop(ir);
        drop(node);
    });
}

#[test]
fn given_100k_deep_hint_syntax_when_lowered_to_ir_on_256kib_stack_then_succeeds_and_drops() {
    run_on_small_stack("ir-hint-100k", || {
        let depth = 100_000usize;
        let mut node = sym("int");
        for _ in 0..depth {
            node = Syntax::new(SyntaxKind::List(vec![sym("list"), node]), pos(1, 1));
        }
        let aliases = TypeAliases::new();
        let mut ir = IrArena::new();
        let hint_id = lower_hint_to_ir(&node, &mut ir, &aliases, false).expect("lower 100k hint");
        assert_eq!(ir.hint_count(), depth + 1);
        let mut type_arena = TypeArena::new();
        let mut next_var = 0u32;
        let ty_id = aliases
            .resolved()
            .resolve_hint_to_type(&ir, aliases.ir(), hint_id, &mut type_arena, &mut || {
                let v = next_var;
                next_var += 1;
                v
            })
            .expect("resolve 100k hint");
        assert!(matches!(type_arena.node(ty_id), TypeNode::List(_)));
        drop(ir);
        drop(type_arena);
        drop(node);
    });
}

#[cfg(feature = "modules")]
#[test]
fn given_100k_deep_sig_type_when_lowered_to_ir_on_256kib_stack_then_succeeds_and_drops() {
    run_on_small_stack("ir-sigtype-100k", || {
        let depth = 100_000usize;
        let mut node = sym("int");
        for _ in 0..depth {
            node = Syntax::new(SyntaxKind::List(vec![sym("list"), node]), pos(1, 1));
        }
        let form = Syntax::new(
            SyntaxKind::List(vec![
                sym("defsig"),
                sym("deep"),
                Syntax::new(SyntaxKind::Vector(vec![node]), pos(1, 1)),
                sym("->"),
                sym("int"),
            ]),
            pos(1, 1),
        );
        let aliases = TypeAliases::new();
        let mut ir = IrArena::new();
        let sig = crate::lower::parse_defsig_to_ir(&form, &mut ir, &aliases, Reservation::none())
            .expect("parse 100k defsig");
        assert!(ir.hint_count() >= depth + 2);
        assert_eq!(ir.str(sig.name), "deep");
        drop(ir);
        drop(form);
    });
}

#[cfg(any(feature = "modules", feature = "include"))]
#[test]
fn given_25_level_alias_doubling_when_resolved_then_arena_stays_linear_and_fast() {
    let mut defs = Vec::new();
    defs.push(("test".to_string(), parsed("(deftype A0 int)")));
    for i in 1..=24 {
        let src = format!("(deftype A{i} (tuple A{} A{}))", i - 1, i - 1);
        defs.push(("test".to_string(), parsed(&src)));
    }
    let start = std::time::Instant::now();
    let aliases =
        crate::lower::resolve_type_aliases(&defs, &BTreeSet::new()).expect("resolve doubling");
    let elapsed = start.elapsed();
    assert!(
        aliases.type_arena().node_count() < 100,
        "expected < 100 nodes in TypeArena, got {}",
        aliases.type_arena().node_count()
    );
    assert!(
        elapsed.as_millis() < 500,
        "expected doubling resolution under 500ms, took {:?}",
        elapsed
    );
    let a24_str = aliases.ir().lookup_str("A24").expect("A24 interned");
    let a24_ty = aliases
        .resolved()
        .alias_closed_type(a24_str)
        .expect("A24 closed type");
    assert!(matches!(
        aliases.type_arena().node(a24_ty),
        TypeNode::Tuple { len: 2, .. }
    ));
}

#[cfg(any(feature = "modules", feature = "include"))]
#[test]
fn given_250_level_alias_chain_when_resolved_on_256kib_stack_then_succeeds() {
    run_on_small_stack("alias-chain-250", || {
        let mut defs = Vec::new();
        for i in 0..250 {
            let src = format!("(deftype A{i} (list A{}))", i + 1);
            defs.push(("test".to_string(), parsed(&src)));
        }
        defs.push(("test".to_string(), parsed("(deftype A250 int)")));
        let aliases =
            crate::lower::resolve_type_aliases(&defs, &BTreeSet::new()).expect("resolve 250 chain");
        assert!(aliases.type_arena().node_count() < 300);
    });
}

#[cfg(any(feature = "modules", feature = "include"))]
#[test]
fn given_recursive_deftype_aliases_when_resolved_then_cycle_detected() {
    for defs_src in [
        vec!["(deftype A A)"],
        vec!["(deftype A (list B))", "(deftype B (tuple A int))"],
        vec!["(defdata Box (Wrap Box))"],
    ] {
        let defs: Vec<(String, Syntax)> = defs_src
            .into_iter()
            .map(|s| ("test".to_string(), parsed(s)))
            .collect();
        let err = match crate::lower::resolve_type_aliases(&defs, &BTreeSet::new()) {
            Ok(_) => panic!("expected cyclic type error"),
            Err(d) => d,
        };
        assert!(
            err.message.contains("cyclic type definition"),
            "unexpected error: {}",
            err.message
        );
    }
}

#[cfg(any(feature = "modules", feature = "include"))]
#[test]
fn given_open_record_alias_when_resolved_twice_then_distinct_row_vars_allocated() {
    let defs = vec![("test".to_string(), parsed("(deftype HasA (open {:a int}))"))];
    let aliases =
        crate::lower::resolve_type_aliases(&defs, &BTreeSet::new()).expect("resolve open alias");
    let has_a = aliases.ir().lookup_str("HasA").expect("HasA");
    assert!(aliases.resolved().alias_has_open(has_a));

    let mut ir = IrArena::new();
    let hint_id = lower_hint_to_ir(&sym("HasA"), &mut ir, &aliases, false).expect("lower hint");
    assert!(matches!(ir.hint(hint_id), HintNode::Alias(_)));

    let mut type_arena = TypeArena::new();
    let mut next_var = 0u32;
    let t1 = aliases
        .resolved()
        .resolve_hint_to_type(&ir, aliases.ir(), hint_id, &mut type_arena, &mut || {
            let v = next_var;
            next_var += 1;
            v
        })
        .expect("resolve t1");
    let t2 = aliases
        .resolved()
        .resolve_hint_to_type(&ir, aliases.ir(), hint_id, &mut type_arena, &mut || {
            let v = next_var;
            next_var += 1;
            v
        })
        .expect("resolve t2");
    assert_ne!(t1, t2, "open record alias must allocate distinct row vars");
}

#[test]
fn given_bare_division_symbol_when_lowered_to_ir_then_not_split_as_variant() {
    let form = parsed("(fn [a b] (/ a b))");
    let aliases = TypeAliases::new();
    let lowered = lower_form_to_ir(&form, &aliases, Reservation::none()).expect("lower division");
    let lam = lowered.ir.lambda(lowered.root);
    let ExprNode::Call {
        args_start,
        args_len,
    } = lowered.ir.expr(lam.body)
    else {
        panic!("expected Call");
    };
    assert_eq!(args_len, 3);
    let args = lowered.ir.expr_slice(args_start, args_len);
    let ExprNode::Var(head_id, SymbolOrigin::User) = lowered.ir.expr(args[0]) else {
        panic!("expected Var for `/`");
    };
    assert_eq!(lowered.ir.str(head_id), "/");
}

#[test]
fn given_comprehensive_forms_when_lowered_to_ir_then_post_order_invariant_holds() {
    let form = parsed(
        r#"(fn ^int [^int x ^(tuple text bool) pair]
          (let [(tuple s b) pair
                r {:a x :b s}
                r2 (assoc r :a 1)
                r3 (update r2 :a (fn [v] (+ v 1)))]
            (cond
              (and b (> (:a r3) 0))
              (match (some x)
                (some n) (loop [i n] (if (> i 0) (recur (- i 1)) i))
                nil (fail "nope"))
              :else
              (recover (finally (? (some 1)) 0)
                _ 0))))"#,
    );
    let aliases = TypeAliases::new();
    let lowered =
        lower_form_to_ir(&form, &aliases, Reservation::none()).expect("lower comprehensive");
    for idx in 0..lowered.ir.expr_count() {
        let id = crate::ir::ExprId(idx as u32);
        match lowered.ir.expr(id) {
            ExprNode::If {
                cond,
                then_br,
                else_br,
            } => {
                assert!(cond.0 < id.0 && then_br.0 < id.0 && else_br.0 < id.0);
            }
            ExprNode::Let {
                binds_start,
                binds_len,
                body,
            }
            | ExprNode::Loop {
                binds_start,
                binds_len,
                body,
            } => {
                assert!(body.0 < id.0);
                for &(_, e) in lowered.ir.pat_expr_slice(binds_start, binds_len) {
                    assert!(e.0 < id.0);
                }
            }
            ExprNode::Call {
                args_start,
                args_len,
            } => {
                for &a in lowered.ir.expr_slice(args_start, args_len) {
                    assert!(a.0 < id.0);
                }
            }
            _ => {}
        }
    }
    for idx in 0..lowered.ir.pat_count() {
        let id = crate::ir::PatId(idx as u32);
        match lowered.ir.pat(id) {
            PatNode::Some(inner) | PatNode::As(_, _, inner) => assert!(inner.0 < id.0),
            PatNode::Cons(a, b) => assert!(a.0 < id.0 && b.0 < id.0),
            PatNode::Tuple { start, len } | PatNode::Or { start, len } => {
                for &p in lowered.ir.pat_slice(start, len) {
                    assert!(p.0 < id.0);
                }
            }
            _ => {}
        }
    }
}

#[cfg(any(feature = "modules", feature = "include"))]
#[test]
fn given_invalid_alias_and_hint_shapes_when_resolved_then_exact_diagnostics_reported() {
    let dup_record = vec![("test".to_string(), parsed("(deftype Dup {:a int :a text})"))];
    let err = match crate::lower::resolve_type_aliases(&dup_record, &BTreeSet::new()) {
        Ok(_) => panic!("expected duplicate field error"),
        Err(d) => d,
    };
    assert!(
        err.message.contains("duplicate field `:a`"),
        "unexpected: {}",
        err.message
    );

    let unknown = vec![("test".to_string(), parsed("(deftype Bad (list NoSuch))"))];
    let err = match crate::lower::resolve_type_aliases(&unknown, &BTreeSet::new()) {
        Ok(_) => panic!("expected unknown type error"),
        Err(d) => d,
    };
    assert!(
        err.message.contains("unknown type `NoSuch`"),
        "unexpected: {}",
        err.message
    );

    let bad_key = vec![
        ("test".to_string(), parsed("(deftype BadKey float)")),
        (
            "test".to_string(),
            parsed("(deftype BadMap (map BadKey int))"),
        ),
    ];
    let err = match crate::lower::resolve_type_aliases(&bad_key, &BTreeSet::new()) {
        Ok(_) => panic!("expected map key error"),
        Err(d) => d,
    };
    assert!(
        err.message
            .contains("map key type hint must be int, bool, or text"),
        "unexpected: {}",
        err.message
    );

    let open_payload = vec![
        ("test".to_string(), parsed("(deftype HasA (open {:a int}))")),
        ("test".to_string(), parsed("(defdata Bad (Wrap HasA))")),
    ];
    let err = match crate::lower::resolve_type_aliases(&open_payload, &BTreeSet::new()) {
        Ok(_) => panic!("expected forbidden variant payload error"),
        Err(d) => d,
    };
    assert!(
        err.message.contains("payload cannot contain `(open ...)`"),
        "unexpected: {}",
        err.message
    );
}
