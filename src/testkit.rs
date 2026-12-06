use crate::ast::{Expr, Kind, Lambda, Param, Pat, PatKind, Pos, E};
use std::sync::Arc;

fn node(kind: Kind) -> E {
    Arc::new(Expr {
        kind,
        pos: Pos::default(),
    })
}

pub fn int(n: i64) -> E {
    node(Kind::Int(n))
}

pub fn text(s: &str) -> E {
    node(Kind::Text(Arc::from(s)))
}

pub fn var(name: &str) -> E {
    node(Kind::Var(
        Arc::from(name),
        crate::syntax::SymbolOrigin::User,
    ))
}

pub fn call(items: Vec<E>) -> E {
    node(Kind::Call(items))
}

pub fn op(name: &str, args: Vec<E>) -> E {
    let mut items = vec![var(name)];
    items.extend(args);
    call(items)
}

pub fn iff(c: E, t: E, f: E) -> E {
    node(Kind::If(c, t, f))
}

pub fn list(items: Vec<E>) -> E {
    node(Kind::List(items))
}

pub fn let1(name: &str, value: E, body: E) -> E {
    node(Kind::Let(vec![(pvar(name), value)], body))
}

pub fn matches(scrutinee: E, arms: Vec<(Pat, E)>) -> E {
    node(Kind::Match(scrutinee, arms))
}

pub fn lambda_expr(params: &[&str], body: E) -> E {
    node(Kind::Lambda(lam(params, body)))
}

pub fn lam(params: &[&str], body: E) -> Arc<Lambda> {
    Arc::new(Lambda {
        params: params
            .iter()
            .map(|p| Param {
                name: Arc::from(*p),
                origin: crate::syntax::SymbolOrigin::User,
                hint: None,
                pos: Pos::default(),
            })
            .collect(),
        body,
        ret_hint: None,
        pos: Pos::default(),
    })
}

fn pat(kind: PatKind) -> Pat {
    Pat {
        kind,
        pos: Pos::default(),
    }
}

pub fn pvar(name: &str) -> Pat {
    pat(PatKind::Var(
        Arc::from(name),
        crate::syntax::SymbolOrigin::User,
    ))
}

pub fn pwild() -> Pat {
    pat(PatKind::Wild)
}

pub fn pnil_list() -> Pat {
    pat(PatKind::EmptyList)
}

pub fn pcons(head: Pat, tail: Pat) -> Pat {
    pat(PatKind::Cons(Box::new(head), Box::new(tail)))
}
