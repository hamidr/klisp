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
    #[cfg(feature = "io")]
    Io(Option<Box<Hint>>),
}

impl Hint {
    pub(crate) fn is_key_type(&self) -> bool {
        matches!(self, Hint::Int | Hint::Bool | Hint::Text)
    }

    pub(crate) fn contains_open_record(&self) -> bool {
        match self {
            Hint::OpenRecord(_) => true,
            Hint::Option(h) | Hint::List(h) | Hint::Set(h) => h.contains_open_record(),
            Hint::Map(k, v) => k.contains_open_record() || v.contains_open_record(),
            Hint::Tuple(hs) => hs.iter().any(Hint::contains_open_record),
            Hint::Record(fields) => fields.values().any(Hint::contains_open_record),
            Hint::Enum(_, variants) => variants.values().flatten().any(Hint::contains_open_record),
            #[cfg(feature = "pipe")]
            Hint::Pipe(h) => h.contains_open_record(),
            #[cfg(feature = "io")]
            Hint::Io(Some(h)) => h.contains_open_record(),
            #[cfg(feature = "io")]
            Hint::Io(None) => false,
            Hint::Int | Hint::Float | Hint::Text | Hint::Bool | Hint::Char | Hint::Unit => false,
        }
    }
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
    #[cfg(feature = "io")]
    Io(Option<Box<SigType>>),
    Fn(Vec<SigType>, Box<SigType>),
}

#[cfg(feature = "modules")]
impl SigType {
    pub(crate) fn from_hint(h: &Hint) -> Self {
        match h {
            Hint::Int => SigType::Int,
            Hint::Float => SigType::Float,
            Hint::Text => SigType::Text,
            Hint::Bool => SigType::Bool,
            Hint::Char => SigType::Char,
            Hint::Unit => SigType::Unit,
            Hint::Option(inner) => SigType::Option(Box::new(Self::from_hint(inner))),
            Hint::List(inner) => SigType::List(Box::new(Self::from_hint(inner))),
            Hint::Map(k, v) => {
                SigType::Map(Box::new(Self::from_hint(k)), Box::new(Self::from_hint(v)))
            }
            Hint::Set(k) => SigType::Set(Box::new(Self::from_hint(k))),
            Hint::Tuple(items) => SigType::Tuple(items.iter().map(Self::from_hint).collect()),
            Hint::Record(fields) => SigType::Record(
                fields
                    .iter()
                    .map(|(k, v)| (Arc::clone(k), Self::from_hint(v)))
                    .collect(),
            ),
            Hint::OpenRecord(fields) => SigType::OpenRecord(
                fields
                    .iter()
                    .map(|(k, v)| (Arc::clone(k), Self::from_hint(v)))
                    .collect(),
            ),
            Hint::Enum(name, variants) => SigType::Enum(Arc::clone(name), Arc::clone(variants)),
            #[cfg(feature = "pipe")]
            Hint::Pipe(inner) => SigType::Pipe(Box::new(Self::from_hint(inner))),
            #[cfg(feature = "io")]
            Hint::Io(inner) => SigType::Io(inner.as_deref().map(|h| Box::new(Self::from_hint(h)))),
        }
    }

    pub(crate) fn is_key_type(&self) -> bool {
        matches!(self, SigType::Int | SigType::Bool | SigType::Text)
    }

    pub(crate) fn contains_open_record(&self) -> bool {
        match self {
            SigType::OpenRecord(_) => true,
            SigType::Option(h) | SigType::List(h) | SigType::Set(h) => h.contains_open_record(),
            SigType::Map(k, v) => k.contains_open_record() || v.contains_open_record(),
            SigType::Tuple(hs) => hs.iter().any(SigType::contains_open_record),
            SigType::Record(fields) => fields.values().any(SigType::contains_open_record),
            SigType::Enum(_, variants) => {
                variants.values().flatten().any(Hint::contains_open_record)
            }
            #[cfg(feature = "pipe")]
            SigType::Pipe(h) => h.contains_open_record(),
            #[cfg(feature = "io")]
            SigType::Io(Some(h)) => h.contains_open_record(),
            #[cfg(feature = "io")]
            SigType::Io(None) => false,
            SigType::Fn(args, ret) => {
                args.iter().any(SigType::contains_open_record) || ret.contains_open_record()
            }
            SigType::Int
            | SigType::Float
            | SigType::Text
            | SigType::Bool
            | SigType::Char
            | SigType::Unit
            | SigType::Var(_) => false,
        }
    }
}

#[cfg(feature = "modules")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefSig {
    pub name: Arc<str>,
    pub params: Vec<SigType>,
    pub ret: SigType,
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

impl Pat {
    pub fn is_irrefutable(&self) -> bool {
        match &self.kind {
            PatKind::Wild | PatKind::Var(_, _) | PatKind::Unit => true,
            PatKind::Tuple(pats) => pats.iter().all(Pat::is_irrefutable),
            PatKind::Record(fields) => fields.iter().all(|(_, p)| p.is_irrefutable()),
            PatKind::Variant {
                variants, payload, ..
            } => variants.len() == 1 && payload.as_deref().is_none_or(Pat::is_irrefutable),
            _ => false,
        }
    }
}
