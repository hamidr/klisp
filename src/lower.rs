use crate::ast::{Expr, Hint, Kind, Lambda, Param, Pat, PatKind, Pos, E};
use crate::diag::Diagnostic;
use crate::syntax::{Syntax, SyntaxKind};
use std::sync::Arc;

type Res<T> = Result<T, Diagnostic>;

struct Item<'a> {
    node: &'a Syntax,
    hint: Option<(Hint, Pos)>,
    quoted: bool,
}

#[cfg(test)]
thread_local! {
    static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reads_on_this_thread() -> usize {
    READS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn bump_reads() {
    READS.with(|r| r.set(r.get() + 1));
}

pub(crate) fn lower_form(node: &Syntax) -> Res<Arc<Lambda>> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(NO_FN, node.pos));
    };
    let items = items(children)?;
    let Some(first) = items.first() else {
        return Err(Diagnostic::new("the form is empty", node.pos));
    };
    let SyntaxKind::Symbol(head) = &first.node.kind else {
        return Err(Diagnostic::new(NO_FN, first.node.pos));
    };
    match head.as_ref() {
        "fn" => lambda(node.pos, &items[1..]),
        "defn" | "defn-" | "def" => Err(Diagnostic::new(
            format!(
                "`{head}` is not part of the language: declare a function with `(fn [params] body)`"
            ),
            first.node.pos,
        )),
        h => Err(Diagnostic::new(
            format!("unknown declaration head `{h}`; use `fn`"),
            first.node.pos,
        )),
    }
}

#[cfg(feature = "modules")]
pub(crate) fn parse_def_header(node: &Syntax) -> Res<(Arc<str>, Syntax)> {
    let SyntaxKind::List(children) = &node.kind else {
        return Err(Diagnostic::new(
            "expected a `(def name (fn [params] body))` form",
            node.pos,
        ));
    };
    let items = items(children)?;
    let Some(first) = items.first() else {
        return Err(Diagnostic::new("the form is empty", node.pos));
    };
    let SyntaxKind::Symbol(head) = &first.node.kind else {
        return Err(Diagnostic::new(
            "expected `(def name (fn [params] body))`",
            first.node.pos,
        ));
    };
    if head.as_ref() != "def" {
        return Err(Diagnostic::new(
            format!("unknown module form `{head}`; expected `def`, `defsyntax` or `include`"),
            first.node.pos,
        ));
    }
    let [_, name_item, body_item] = items.as_slice() else {
        return Err(Diagnostic::new(
            "def takes a name and a function form: (def name (fn [params] body))",
            node.pos,
        ));
    };
    forbid_hint(name_item)?;
    forbid_hint(body_item)?;
    if name_item.quoted || body_item.quoted {
        return Err(Diagnostic::new("def arguments cannot be quoted", node.pos));
    }
    let SyntaxKind::Symbol(def_name) = &name_item.node.kind else {
        return Err(Diagnostic::new(
            "def name must be a plain symbol",
            name_item.node.pos,
        ));
    };
    Ok((Arc::clone(def_name), body_item.node.clone()))
}

const NO_FN: &str = "expected a function declaration such as (fn [params] body)";

fn hint_of(name: &str, pos: Pos) -> Res<Hint> {
    match name {
        "int" => Ok(Hint::Int),
        "float" => Ok(Hint::Float),
        "text" => Ok(Hint::Text),
        "bool" => Ok(Hint::Bool),
        other => Err(Diagnostic::new(
            format!("unknown type hint `^{other}`; use ^int, ^float, ^text or ^bool"),
            pos,
        )),
    }
}

#[cfg(feature = "io")]
fn is_io_hint(node: &Syntax) -> bool {
    matches!(
        &node.kind,
        SyntaxKind::List(children)
            if matches!(
                children.as_slice(),
                [a, b]
                    if matches!(&a.kind, SyntaxKind::Symbol(s) if s.as_ref() == "io")
                        && matches!(&b.kind, SyntaxKind::Symbol(s) if s.as_ref() == "_")
            )
    )
}

fn items(nodes: &[Syntax]) -> Res<Vec<Item<'_>>> {
    let mut out = Vec::with_capacity(nodes.len());
    let mut hint = None;
    let mut quoted = false;
    let mut idx = 0usize;
    while idx < nodes.len() {
        let node = &nodes[idx];
        idx += 1;
        if let SyntaxKind::Symbol(s) = &node.kind {
            if s.as_ref() == "'" {
                if quoted || hint.is_some() {
                    return Err(Diagnostic::new("misplaced quote", node.pos));
                }
                quoted = true;
                continue;
            }
            if let Some(name) = s.strip_prefix('^') {
                if hint.is_some() || quoted {
                    return Err(Diagnostic::new("misplaced type hint", node.pos));
                }
                let pos = node.pos;
                if name.is_empty() {
                    #[cfg(feature = "io")]
                    if idx < nodes.len() && is_io_hint(&nodes[idx]) {
                        idx += 1;
                        hint = Some((Hint::Io, pos));
                        continue;
                    }
                    return Err(Diagnostic::new(
                        "metadata is not supported; use ^int, ^float, ^text or ^bool",
                        pos,
                    ));
                }
                hint = Some((hint_of(name, pos)?, pos));
                continue;
            }
        }
        if let SyntaxKind::Quote(inner) = &node.kind {
            if quoted || hint.is_some() {
                return Err(Diagnostic::new("misplaced quote", node.pos));
            }
            out.push(Item {
                node: inner,
                hint: None,
                quoted: true,
            });
            continue;
        }
        out.push(Item {
            node,
            hint: hint.take(),
            quoted,
        });
        quoted = false;
    }
    if quoted {
        return Err(Diagnostic::unplaced("a quote has nothing to quote"));
    }
    if let Some((_, pos)) = hint {
        return Err(Diagnostic::new("a type hint has nothing to attach to", pos));
    }
    Ok(out)
}

fn node_expr(kind: Kind, pos: Pos) -> E {
    Arc::new(Expr { kind, pos })
}

fn forbid_hint(item: &Item) -> Res<()> {
    match item.hint {
        Some((_, pos)) => Err(Diagnostic::new(
            "type hints belong on parameters and on the result of fn",
            pos,
        )),
        None => Ok(()),
    }
}

fn expr(item: &Item) -> Res<E> {
    forbid_hint(item)?;
    let pos = item.node.pos;
    if item.quoted {
        return match &item.node.kind {
            SyntaxKind::List(children) => {
                let mut elems = Vec::new();
                for child in items(children)? {
                    elems.push(expr(&child)?);
                }
                Ok(node_expr(Kind::List(elems), pos))
            }
            _ => Err(Diagnostic::new("only a list can be quoted", pos)),
        };
    }
    match &item.node.kind {
        SyntaxKind::Int(n) => Ok(node_expr(Kind::Int(*n), pos)),
        SyntaxKind::Float(x) => Ok(node_expr(Kind::Float(*x), pos)),
        SyntaxKind::Nil => Ok(node_expr(Kind::Nil, pos)),
        SyntaxKind::Map(entries) => {
            let mut pairs = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                pairs.push((plain(k)?, plain(v)?));
            }
            Ok(node_expr(Kind::Map(pairs), pos))
        }
        SyntaxKind::Set(nodes) => {
            let mut members = Vec::with_capacity(nodes.len());
            for member in items(nodes)? {
                members.push(expr(&member)?);
            }
            Ok(node_expr(Kind::Set(members), pos))
        }
        SyntaxKind::Bool(b) => Ok(node_expr(Kind::Bool(*b), pos)),
        SyntaxKind::Char(c) => Ok(node_expr(Kind::Char(*c), pos)),
        SyntaxKind::Str(s) => Ok(node_expr(Kind::Text(Arc::clone(s)), pos)),
        SyntaxKind::Symbol(name) => Ok(node_expr(Kind::Var(Arc::clone(name)), pos)),
        SyntaxKind::Key(_) => Err(Diagnostic::new(
            "a keyword is only valid as the `:else` of cond",
            pos,
        )),
        SyntaxKind::Vector(nodes) => {
            let children = items(nodes)?;
            if children.len() < 2 {
                return Err(Diagnostic::new("a tuple needs at least 2 elements", pos));
            }
            let mut elems = Vec::with_capacity(children.len());
            for child in children {
                elems.push(expr(&child)?);
            }
            Ok(node_expr(Kind::Tuple(elems), pos))
        }
        SyntaxKind::List(children) => list_form(children, pos),
        SyntaxKind::Quote(inner) => expr(&Item {
            node: inner,
            hint: None,
            quoted: true,
        }),
        SyntaxKind::Unsupported => Err(Diagnostic::new("this literal is not supported", pos)),
    }
}

fn plain(node: &Syntax) -> Res<E> {
    expr(&Item {
        node,
        hint: None,
        quoted: false,
    })
}

fn list_form(children: &[Syntax], pos: Pos) -> Res<E> {
    let items = items(children)?;
    let Some(first) = items.first() else {
        return Err(Diagnostic::new("an empty form is not a call", pos));
    };
    let rest = &items[1..];
    if let (SyntaxKind::Symbol(head), false, None) = (&first.node.kind, first.quoted, first.hint) {
        match head.as_ref() {
            "fn" => return Ok(node_expr(Kind::Lambda(lambda(pos, rest)?), pos)),
            "let" => return let_form(rest, pos),
            "loop" => return loop_form(rest, pos),
            "recur" => return recur_form(rest, pos),
            "if" => return if_form(rest, pos),
            "cond" => return cond_form(rest, pos),
            "match" => return match_form(rest, pos),
            "defn" | "defn-" | "def" => {
                return Err(Diagnostic::new(
                    format!(
                        "`{head}` is not part of the language: declare a function with `(fn [params] body)`"
                    ),
                    first.node.pos,
                ));
            }
            "and" => return logic_form(rest, pos, true),
            "or" => return logic_form(rest, pos, false),
            _ => {}
        }
    }
    let mut calls = Vec::with_capacity(items.len());
    for item in &items {
        calls.push(expr(item)?);
    }
    Ok(node_expr(Kind::Call(calls), pos))
}

fn lambda(pos: Pos, rest: &[Item]) -> Res<Arc<Lambda>> {
    let [params_item, body_item] = rest else {
        return Err(Diagnostic::new(
            "fn takes a parameter vector and exactly one body form",
            pos,
        ));
    };
    let SyntaxKind::Vector(param_nodes) = &params_item.node.kind else {
        return Err(Diagnostic::new(
            "fn needs a parameter vector like [a b]",
            params_item.node.pos,
        ));
    };
    if params_item.quoted {
        return Err(Diagnostic::new(
            "the parameter vector cannot be quoted",
            params_item.node.pos,
        ));
    }
    let mut params = Vec::new();
    for p in items(param_nodes)? {
        let ppos = p.node.pos;
        let SyntaxKind::Symbol(name) = &p.node.kind else {
            return Err(Diagnostic::new("a parameter must be a plain name", ppos));
        };
        if p.quoted {
            return Err(Diagnostic::new("a parameter cannot be quoted", ppos));
        }
        #[cfg(feature = "io")]
        if let Some((Hint::Io, hpos)) = p.hint {
            return Err(Diagnostic::new(
                "parameters cannot be hinted ^(io _); parameters are int, float, text or bool",
                hpos,
            ));
        }
        params.push(Param {
            name: Arc::clone(name),
            hint: p.hint.map(|(h, _)| h),
            pos: ppos,
        });
    }
    forbid_hint(body_item)?;
    Ok(Arc::new(Lambda {
        params,
        body: expr(body_item)?,
        ret_hint: params_item.hint.map(|(h, _)| h),
        pos,
    }))
}

fn pattern(item: &Item) -> Res<Pat> {
    forbid_hint(item)?;
    let pos = item.node.pos;
    let kind = if item.quoted {
        match &item.node.kind {
            SyntaxKind::List(children) if children.is_empty() => PatKind::EmptyList,
            _ => return Err(Diagnostic::new("only '() can be quoted in a pattern", pos)),
        }
    } else {
        match &item.node.kind {
            SyntaxKind::Symbol(name) if name.as_ref() == "_" => PatKind::Wild,
            SyntaxKind::Symbol(name) => PatKind::Var(Arc::clone(name)),
            SyntaxKind::Int(n) => PatKind::Int(*n),
            SyntaxKind::Bool(b) => PatKind::Bool(*b),
            SyntaxKind::Char(c) => PatKind::Char(*c),
            SyntaxKind::Str(s) => PatKind::Text(Arc::clone(s)),
            SyntaxKind::Nil => PatKind::Nil,
            SyntaxKind::Vector(nodes) => {
                let children = items(nodes)?;
                if children.len() < 2 {
                    return Err(Diagnostic::new(
                        "a tuple pattern needs at least 2 elements",
                        pos,
                    ));
                }
                let mut pats = Vec::with_capacity(children.len());
                for child in children {
                    pats.push(pattern(&child)?);
                }
                PatKind::Tuple(pats)
            }
            SyntaxKind::List(children) => list_pattern(children, pos)?,
            _ => return Err(Diagnostic::new("this is not a pattern", pos)),
        }
    };
    Ok(Pat { kind, pos })
}

fn list_pattern(children: &[Syntax], pos: Pos) -> Res<PatKind> {
    let items = items(children)?;
    match items.as_slice() {
        [head, a, b] if matches!(&head.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "cons") => {
            Ok(PatKind::Cons(Box::new(pattern(a)?), Box::new(pattern(b)?)))
        }
        [head, inner] if matches!(&head.node.kind, SyntaxKind::Symbol(s) if s.as_ref() == "some") => {
            Ok(PatKind::Some(Box::new(pattern(inner)?)))
        }
        _ => Err(Diagnostic::new(
            "unknown pattern; use _, a name, a literal, nil, (some p), '() or (cons head tail)",
            pos,
        )),
    }
}

fn let_form(rest: &[Item], pos: Pos) -> Res<E> {
    let [bindings, body] = rest else {
        return Err(Diagnostic::new(
            "let takes a binding vector and exactly one body form",
            pos,
        ));
    };
    let SyntaxKind::Vector(nodes) = &bindings.node.kind else {
        return Err(Diagnostic::new(
            "let needs a binding vector like [a 1]",
            bindings.node.pos,
        ));
    };
    let pairs = items(nodes)?;
    if !pairs.len().is_multiple_of(2) {
        return Err(Diagnostic::new(
            "let bindings come in name and value pairs",
            bindings.node.pos,
        ));
    }
    let mut binds = Vec::new();
    for pair in pairs.chunks(2) {
        let name = pattern(&pair[0])?;
        if !name.is_irrefutable() {
            return Err(Diagnostic::new("let binds a plain name", name.pos));
        }
        binds.push((name, expr(&pair[1])?));
    }
    Ok(node_expr(Kind::Let(binds, expr(body)?), pos))
}

fn loop_form(rest: &[Item], pos: Pos) -> Res<E> {
    let [bindings, body] = rest else {
        return Err(Diagnostic::new(
            "loop takes a binding vector and exactly one body form",
            pos,
        ));
    };
    forbid_hint(bindings)?;
    if bindings.quoted {
        return Err(Diagnostic::new(
            "the loop binding vector cannot be quoted",
            bindings.node.pos,
        ));
    }
    let SyntaxKind::Vector(nodes) = &bindings.node.kind else {
        return Err(Diagnostic::new(
            "loop needs a binding vector like [i 0]",
            bindings.node.pos,
        ));
    };
    let pairs = items(nodes)?;
    if !pairs.len().is_multiple_of(2) {
        return Err(Diagnostic::new(
            "loop bindings come in pattern and value pairs",
            bindings.node.pos,
        ));
    }
    let mut binds = Vec::with_capacity(pairs.len() / 2);
    for pair in pairs.chunks(2) {
        let pat = pattern(&pair[0])?;
        if !pat.is_irrefutable() {
            return Err(Diagnostic::new(
                "loop binding must be an irrefutable pattern (_, a name, or a tuple)",
                pat.pos,
            ));
        }
        binds.push((pat, expr(&pair[1])?));
    }
    Ok(node_expr(Kind::Loop(binds, expr(body)?), pos))
}

fn recur_form(rest: &[Item], pos: Pos) -> Res<E> {
    let mut args = Vec::with_capacity(rest.len());
    for item in rest {
        args.push(expr(item)?);
    }
    Ok(node_expr(Kind::Recur(args), pos))
}

fn if_form(rest: &[Item], pos: Pos) -> Res<E> {
    let [c, t, f] = rest else {
        return Err(Diagnostic::new(
            "if takes a test, a then branch and an else branch",
            pos,
        ));
    };
    Ok(node_expr(Kind::If(expr(c)?, expr(t)?, expr(f)?), pos))
}

fn is_else(item: &Item) -> bool {
    matches!(&item.node.kind, SyntaxKind::Key(k) if matches!(k.as_ref(), "else" | ":else"))
        && !item.quoted
}

fn cond_form(rest: &[Item], pos: Pos) -> Res<E> {
    if rest.is_empty() || !rest.len().is_multiple_of(2) {
        return Err(Diagnostic::new(
            "cond takes test and result pairs ending in `:else`",
            pos,
        ));
    }
    let mut pairs: Vec<&[Item]> = rest.chunks(2).collect();
    let Some(last) = pairs.pop() else {
        return Err(Diagnostic::new("cond needs a final `:else` clause", pos));
    };
    if !is_else(&last[0]) {
        return Err(Diagnostic::new(
            "cond needs a final `:else` clause",
            last[0].node.pos,
        ));
    }
    let default = expr(&last[1])?;
    if pairs.is_empty() {
        return Ok(default);
    }
    let mut clauses = Vec::with_capacity(pairs.len());
    for pair in &pairs {
        clauses.push((expr(&pair[0])?, expr(&pair[1])?));
    }
    let first_test = clauses[0].0.pos;
    Ok(node_expr(Kind::Cond(clauses, default), first_test))
}

fn match_form(rest: &[Item], pos: Pos) -> Res<E> {
    let Some((scrutinee, arms)) = rest.split_first() else {
        return Err(Diagnostic::new("match needs a value to match on", pos));
    };
    if arms.is_empty() || !arms.len().is_multiple_of(2) {
        return Err(Diagnostic::new(
            "match takes a value, then pattern and result pairs",
            pos,
        ));
    }
    let mut cases = Vec::new();
    for pair in arms.chunks(2) {
        cases.push((pattern(&pair[0])?, expr(&pair[1])?));
    }
    Ok(node_expr(Kind::Match(expr(scrutinee)?, cases), pos))
}

fn logic_form(rest: &[Item], pos: Pos, is_and: bool) -> Res<E> {
    let Some((last, init)) = rest.split_last() else {
        return Err(Diagnostic::new("and and or need at least one operand", pos));
    };
    let truth = |b: bool, at: Pos| node_expr(Kind::Bool(b), at);
    let lpos = last.node.pos;
    let default = node_expr(
        Kind::If(expr(last)?, truth(true, lpos), truth(false, lpos)),
        lpos,
    );
    if init.is_empty() {
        return Ok(default);
    }
    let mut clauses = Vec::with_capacity(init.len());
    for item in init {
        let test = expr(item)?;
        let tpos = test.pos;
        clauses.push(if is_and {
            let failed = node_expr(Kind::If(test, truth(false, tpos), truth(true, tpos)), tpos);
            (failed, truth(false, tpos))
        } else {
            (test, truth(true, tpos))
        });
    }
    let first_test = clauses[0].0.pos;
    Ok(node_expr(Kind::Cond(clauses, default), first_test))
}
