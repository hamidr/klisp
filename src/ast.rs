use crate::syntax::SymbolOrigin;
use std::collections::BTreeMap;
use std::sync::Arc;

/// 1-based line and column position in a klisp source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
}

impl Pos {
    /// Translates a 1-based body-local position into a host coordinate frame
    /// where line 1, column 1 of the klisp source begins at `(base_line, base_col)`.
    pub fn offset_by(self, base_line: u32, base_col: u32) -> Pos {
        let bl = base_line.max(1);
        let bc = base_col.max(1);
        if self.line <= 1 {
            Pos {
                line: bl,
                col: bc.saturating_add(self.col.saturating_sub(1)),
            }
        } else {
            Pos {
                line: bl.saturating_add(self.line - 1),
                col: self.col,
            }
        }
    }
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
    Unit,
    Nil,
    Var(Arc<str>, SymbolOrigin),
    If(E, E, E),
    /// Clauses tried in order, then the default: kept flat so a long
    /// `cond`, `and` or `or` never nests deeper than its source.
    Cond(Vec<(E, E)>, E),
    Let(Vec<(Pat, E)>, E),
    Loop(Vec<(Pat, E)>, E),
    Recur(Vec<E>),
    Match(E, Vec<(Pat, E)>),
    Fail(E),
    Recover(E, Vec<(Pat, E)>),
    Finally(E, E),
    Try(E),
    Call(Vec<E>),
    List(Vec<E>),
    Map(Vec<(E, E)>),
    Record(Vec<(Arc<str>, E)>),
    GetField(E, Arc<str>),
    SetFields(E, Vec<(Arc<str>, E)>),
    UpdateField(E, Arc<str>, E),
    Set(Vec<E>),
    Tuple(Vec<E>),
    Variant {
        enum_name: Arc<str>,
        tag: Arc<str>,
        variants: Arc<BTreeMap<Arc<str>, Option<Hint>>>,
        payload: Option<E>,
    },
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
    pub origin: SymbolOrigin,
    pub hint: Option<Hint>,
    pub pos: Pos,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hint {
    Int,
    Float,
    Text,
    Bool,
    Char,
    Unit,
    Option(Box<Hint>),
    List(Box<Hint>),
    Map(Box<Hint>, Box<Hint>),
    Set(Box<Hint>),
    Tuple(Vec<Hint>),
    Record(BTreeMap<Arc<str>, Hint>),
    OpenRecord(BTreeMap<Arc<str>, Hint>),
    #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
    Enum(Arc<str>, Arc<BTreeMap<Arc<str>, Option<Hint>>>),
    #[cfg(feature = "pipe")]
    Pipe(Box<Hint>),
}

#[cfg(feature = "modules")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SigEffectRow {
    pub io: bool,
    pub fails: Vec<SigType>,
    pub tail: Option<Arc<str>>,
}

#[cfg(feature = "modules")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SigType {
    Int,
    Float,
    Text,
    Bool,
    Char,
    Unit,
    Var(Arc<str>),
    Option(Box<SigType>),
    List(Box<SigType>),
    Map(Box<SigType>, Box<SigType>),
    Set(Box<SigType>),
    Tuple(Vec<SigType>),
    Record(BTreeMap<Arc<str>, SigType>),
    OpenRecord(BTreeMap<Arc<str>, SigType>),
    Enum(Arc<str>, Arc<BTreeMap<Arc<str>, Option<Hint>>>),
    #[cfg(feature = "pipe")]
    Pipe(Box<SigType>),
    Fn(Vec<SigType>, Box<SigType>, SigEffectRow),
}

#[cfg(feature = "modules")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefSig {
    pub name: Arc<str>,
    pub params: Vec<SigType>,
    pub ret: SigType,
    pub effects: SigEffectRow,
    pub pos: Pos,
}

#[derive(Debug)]
pub struct Pat {
    pub kind: PatKind,
    pub pos: Pos,
}

#[derive(Debug)]
pub enum PatKind {
    Wild,
    Var(Arc<str>, SymbolOrigin),
    Int(i64),
    Bool(bool),
    Text(Arc<str>),
    Char(char),
    Unit,
    EmptyList,
    Cons(Box<Pat>, Box<Pat>),
    Nil,
    Some(Box<Pat>),
    Tuple(Vec<Pat>),
    Record(Vec<(Arc<str>, Pat)>),
    Variant {
        enum_name: Arc<str>,
        tag: Arc<str>,
        variants: Arc<BTreeMap<Arc<str>, Option<Hint>>>,
        payload: Option<Box<Pat>>,
    },
}
