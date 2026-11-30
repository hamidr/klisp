use std::sync::Arc;

/// 1-based line and column position in a klisp source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
}

pub type E = Arc<Expr>;

#[derive(Debug)]
pub struct Expr {
    pub kind: Kind,
    pub pos: Pos,
}

#[derive(Debug)]
pub enum Kind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(Arc<str>),
    Char(char),
    Nil,
    Var(Arc<str>),
    If(E, E, E),
    Let(Vec<(Pat, E)>, E),
    Match(E, Vec<(Pat, E)>),
    Call(Vec<E>),
    List(Vec<E>),
    Map(Vec<(E, E)>),
    Set(Vec<E>),
    Tuple(Vec<E>),
    Lambda(Arc<Lambda>),
}

#[derive(Clone, Debug)]
pub struct Lambda {
    pub params: Vec<Param>,
    pub body: E,
    pub ret_hint: Option<Hint>,
    pub pos: Pos,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: Arc<str>,
    pub hint: Option<Hint>,
    pub pos: Pos,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    Int,
    Float,
    Text,
    Bool,
    #[cfg(feature = "io")]
    Io,
}

#[derive(Debug)]
pub struct Pat {
    pub kind: PatKind,
    pub pos: Pos,
}

#[derive(Debug)]
pub enum PatKind {
    Wild,
    Var(Arc<str>),
    Int(i64),
    Bool(bool),
    Text(Arc<str>),
    Char(char),
    EmptyList,
    Cons(Box<Pat>, Box<Pat>),
    Nil,
    Some(Box<Pat>),
    Tuple(Vec<Pat>),
}

impl Pat {
    pub fn is_irrefutable(&self) -> bool {
        match &self.kind {
            PatKind::Wild | PatKind::Var(_) => true,
            PatKind::Tuple(pats) => pats.iter().all(Pat::is_irrefutable),
            _ => false,
        }
    }
}
