use crate::ast::Pos;
use crate::eval::{body_error, Machine, Stop};
use crate::value::{Key, Value};
use imbl::{OrdMap, OrdSet};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Builtin {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    Not,
    Chars,
    Str,
    Map,
    Fold,
    Filter,
    Reverse,
    Car,
    Cdr,
    Cons,
    Some,
    Ok,
    Err,
    IsNil,
    ToFloat,
    GetOr,
    Get,
    Assoc,
    Dissoc,
    Update,
    UpdateOr,
    Merge,
    Keys,
    Vals,
    Entries,
    FromEntries,
    HasKey,
    MapLen,
    Contains,
    SetConj,
    SetDisj,
    SetUnion,
    SetIntersection,
    SetDifference,
    SetToList,
    SetFromList,
    SetLen,
    BytesLen,
    BytesGet,
    BytesSlice,
    BytesConcat,
    BytesFromList,
    BytesToList,
    BytesFromUtf8,
    BytesToUtf8,
    DynKind,
    DynGet,
    DynAt,
    Fst,
    Snd,
    PipeFromList,
    PipeEmpty,
    PipeOnce,
    PipeIterate,
    PipeUnfold,
    PipeMap,
    PipeFilter,
    PipeFilterMap,
    PipeFlatMap,
    PipeScan,
    PipeTake,
    PipeDrop,
    PipeTakeWhile,
    PipeChunks,
    PipeMerge,
    PipeZip,
    PipeEnumerate,
    PipeChunksTimeout,
    PipeThrottle,
    PipeDebounce,
    PipeTimeout,
    PipeDelayBy,
    PipeFold,
    PipeCollect,
    PipeFirst,
    PipeCount,
    PipeForEach,
}

const TABLE: &[(&str, Builtin)] = &[
    ("car", Builtin::Car),
    ("cdr", Builtin::Cdr),
    ("cons", Builtin::Cons),
    ("some", Builtin::Some),
    ("ok", Builtin::Ok),
    ("err", Builtin::Err),
    ("is-nil", Builtin::IsNil),
    ("to-float", Builtin::ToFloat),
    ("get-or", Builtin::GetOr),
    ("get", Builtin::Get),
    ("assoc", Builtin::Assoc),
    ("dissoc", Builtin::Dissoc),
    ("update", Builtin::Update),
    ("update-or", Builtin::UpdateOr),
    ("merge", Builtin::Merge),
    ("keys", Builtin::Keys),
    ("vals", Builtin::Vals),
    ("entries", Builtin::Entries),
    ("from-entries", Builtin::FromEntries),
    ("has-key", Builtin::HasKey),
    ("map-len", Builtin::MapLen),
    ("contains", Builtin::Contains),
    ("set/conj", Builtin::SetConj),
    ("set/disj", Builtin::SetDisj),
    ("set/union", Builtin::SetUnion),
    ("set/intersection", Builtin::SetIntersection),
    ("set/difference", Builtin::SetDifference),
    ("set/to-list", Builtin::SetToList),
    ("set/from-list", Builtin::SetFromList),
    ("set/len", Builtin::SetLen),
    ("bytes/len", Builtin::BytesLen),
    ("bytes/get", Builtin::BytesGet),
    ("bytes/slice", Builtin::BytesSlice),
    ("bytes/concat", Builtin::BytesConcat),
    ("bytes/from-list", Builtin::BytesFromList),
    ("bytes/to-list", Builtin::BytesToList),
    ("bytes/from-utf8", Builtin::BytesFromUtf8),
    ("bytes/to-utf8", Builtin::BytesToUtf8),
    ("dyn/kind", Builtin::DynKind),
    ("dyn/get", Builtin::DynGet),
    ("dyn/at", Builtin::DynAt),
    ("fst", Builtin::Fst),
    ("snd", Builtin::Snd),
    ("pipe/from-list", Builtin::PipeFromList),
    ("pipe/empty", Builtin::PipeEmpty),
    ("pipe/once", Builtin::PipeOnce),
    ("pipe/iterate", Builtin::PipeIterate),
    ("pipe/unfold", Builtin::PipeUnfold),
    ("pipe/map", Builtin::PipeMap),
    ("pipe/filter", Builtin::PipeFilter),
    ("pipe/filter-map", Builtin::PipeFilterMap),
    ("pipe/flat-map", Builtin::PipeFlatMap),
    ("pipe/scan", Builtin::PipeScan),
    ("pipe/take", Builtin::PipeTake),
    ("pipe/drop", Builtin::PipeDrop),
    ("pipe/take-while", Builtin::PipeTakeWhile),
    ("pipe/chunks", Builtin::PipeChunks),
    ("pipe/merge", Builtin::PipeMerge),
    ("pipe/zip", Builtin::PipeZip),
    ("pipe/enumerate", Builtin::PipeEnumerate),
    ("pipe/chunks-timeout", Builtin::PipeChunksTimeout),
    ("pipe/throttle", Builtin::PipeThrottle),
    ("pipe/debounce", Builtin::PipeDebounce),
    ("pipe/timeout", Builtin::PipeTimeout),
    ("pipe/delay-by", Builtin::PipeDelayBy),
    ("pipe/fold", Builtin::PipeFold),
    ("pipe/collect", Builtin::PipeCollect),
    ("pipe/first", Builtin::PipeFirst),
    ("pipe/count", Builtin::PipeCount),
    ("pipe/for-each", Builtin::PipeForEach),
    ("+", Builtin::Add),
    ("-", Builtin::Sub),
    ("*", Builtin::Mul),
    ("/", Builtin::Div),
    ("%", Builtin::Rem),
    ("<", Builtin::Lt),
    (">", Builtin::Gt),
    ("<=", Builtin::Le),
    (">=", Builtin::Ge),
    ("=", Builtin::Eq),
    ("!=", Builtin::Ne),
    ("not", Builtin::Not),
    ("chars", Builtin::Chars),
    ("str", Builtin::Str),
    ("map", Builtin::Map),
    ("fold", Builtin::Fold),
    ("filter", Builtin::Filter),
    ("reverse", Builtin::Reverse),
];

pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    TABLE.iter().map(|(name, _)| *name)
}

impl Builtin {
    pub(crate) fn from_name(name: &str) -> Option<Builtin> {
        TABLE.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
    }

    pub(crate) fn name(self) -> &'static str {
        TABLE
            .iter()
            .find(|(_, b)| *b == self)
            .map_or("?", |(n, _)| n)
    }

    pub(crate) fn is_pipe_terminal(self) -> bool {
        matches!(
            self,
            Builtin::PipeFold
                | Builtin::PipeCollect
                | Builtin::PipeFirst
                | Builtin::PipeCount
                | Builtin::PipeForEach
        )
    }

    /// True for builtins whose argument forcing looks inside an argument,
    /// not only at its top-level tag.
    #[inline]
    pub(crate) fn forces_nested_args(self) -> bool {
        self.is_pipe_terminal()
            || matches!(
                self,
                Builtin::Str
                    | Builtin::SetFromList
                    | Builtin::BytesFromList
                    | Builtin::PipeMerge
                    | Builtin::FromEntries
            )
    }
}

fn checked(r: Option<i64>, pos: Pos) -> Result<Value, Stop> {
    match r {
        Some(n) => Ok(Value::Int(n)),
        None => body_error("int overflow", pos),
    }
}

fn finite(x: f64, pos: Pos) -> Result<Value, Stop> {
    if x.is_finite() {
        Ok(Value::Float(x))
    } else {
        body_error("float result is not finite", pos)
    }
}

#[inline]
fn arithmetic(b: Builtin, args: &[Value], pos: Pos) -> Result<Value, Stop> {
    match args {
        [Value::Int(x), Value::Int(y)] => match b {
            Builtin::Add => checked(x.checked_add(*y), pos),
            Builtin::Sub => checked(x.checked_sub(*y), pos),
            Builtin::Mul => checked(x.checked_mul(*y), pos),
            Builtin::Div if *y == 0 => body_error("division by zero", pos),
            Builtin::Div => checked(x.checked_div(*y), pos),
            Builtin::Rem if *y == 0 => body_error("division by zero", pos),
            _ => checked(x.checked_rem(*y), pos),
        },
        [Value::Float(x), Value::Float(y)] => match b {
            Builtin::Add => finite(x + y, pos),
            Builtin::Sub => finite(x - y, pos),
            Builtin::Mul => finite(x * y, pos),
            Builtin::Div if *y == 0.0 => body_error("division by zero", pos),
            Builtin::Div => finite(x / y, pos),
            _ => body_error("% takes ints", pos),
        },
        _ => body_error("arguments are not two ints or two floats", pos),
    }
}

fn lifted(v: &Value) -> Option<Option<&Value>> {
    match v {
        Value::Option(None) => Some(None),
        Value::Option(Some(x)) => Some(Some(x)),
        _ => None,
    }
}

fn equal(a: &Value, b: &Value) -> bool {
    match (lifted(a), lifted(b)) {
        (None, None) => a == b,
        (la, lb) => {
            let (ua, ub) = (la.unwrap_or(Some(a)), lb.unwrap_or(Some(b)));
            ua == ub
        }
    }
}

#[inline]
fn is_simple_eq_scalar(v: &Value) -> bool {
    matches!(
        v,
        Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::Char(_)
            | Value::Text(_)
            | Value::Unit
            | Value::Option(None)
            | Value::Opaque(_)
    )
}

/// Cheap inline test for whether the out-of-line argument forcing path can
/// have work: a top-level lazy argument, or a builtin that forces nested values.
#[inline]
pub(crate) fn builtin_args_need_forcing(b: Builtin, args: &[Value]) -> bool {
    b.forces_nested_args() || args.iter().any(|v| matches!(v, Value::Lazy(_)))
}

pub(crate) fn first_lazy_strict_arg(b: Builtin, args: &[Value]) -> Option<usize> {
    match b {
        Builtin::Some
        | Builtin::Ok
        | Builtin::Err
        | Builtin::PipeEmpty
        | Builtin::PipeOnce
        | Builtin::Eq
        | Builtin::Ne => None,
        Builtin::Cons => args
            .get(1)
            .filter(|v| matches!(v, Value::Lazy(_)))
            .map(|_| 1),
        Builtin::GetOr => [0usize, 1]
            .into_iter()
            .find(|&i| args.get(i).is_some_and(|v| matches!(v, Value::Lazy(_)))),
        Builtin::Assoc => {
            if args.first().is_some_and(|v| matches!(v, Value::Lazy(_))) {
                return Some(0);
            }
            (1..args.len())
                .step_by(2)
                .find(|&i| matches!(args[i], Value::Lazy(_)))
        }
        Builtin::Update => [0usize, 1]
            .into_iter()
            .find(|&i| args.get(i).is_some_and(|v| matches!(v, Value::Lazy(_)))),
        Builtin::UpdateOr => [0usize, 1]
            .into_iter()
            .find(|&i| args.get(i).is_some_and(|v| matches!(v, Value::Lazy(_)))),
        Builtin::Map | Builtin::Filter => {
            if args.get(1).is_some_and(|v| matches!(v, Value::Lazy(_))) {
                return Some(1);
            }
            if let Some(Value::List(l)) = args.get(1) {
                if !l.is_empty() && args.first().is_some_and(|v| matches!(v, Value::Lazy(_))) {
                    return Some(0);
                }
            }
            None
        }
        Builtin::Fold => {
            if args.get(2).is_some_and(|v| matches!(v, Value::Lazy(_))) {
                return Some(2);
            }
            if let Some(Value::List(l)) = args.get(2) {
                if !l.is_empty() && args.first().is_some_and(|v| matches!(v, Value::Lazy(_))) {
                    return Some(0);
                }
            }
            None
        }
        Builtin::PipeIterate | Builtin::PipeUnfold => args
            .get(1)
            .filter(|v| matches!(v, Value::Lazy(_)))
            .map(|_| 1),
        Builtin::PipeScan | Builtin::PipeFold => [0usize, 2]
            .into_iter()
            .find(|&i| args.get(i).is_some_and(|v| matches!(v, Value::Lazy(_)))),
        _ => args.iter().position(|v| matches!(v, Value::Lazy(_))),
    }
}

impl Machine<'_, '_> {
    #[inline]
    pub(crate) fn try_builtin_slice(
        &mut self,
        b: Builtin,
        args: &[Value],
        pos: Pos,
    ) -> Option<Result<Value, Stop>> {
        let res = match b {
            Builtin::Add | Builtin::Sub | Builtin::Mul | Builtin::Div | Builtin::Rem => {
                if !matches!(
                    args,
                    [Value::Int(_), Value::Int(_)] | [Value::Float(_), Value::Float(_)]
                ) && args.iter().any(|v| matches!(v, Value::Lazy(_)))
                {
                    return None;
                }
                arithmetic(b, args, pos)
            }
            Builtin::Lt | Builtin::Gt | Builtin::Le | Builtin::Ge => {
                let ord = args[0].compare(&args[1]);
                let Some(ord) = ord else {
                    if matches!(args[0], Value::Lazy(_)) || matches!(args[1], Value::Lazy(_)) {
                        return None;
                    }
                    return Some(body_error("values are not comparable", pos));
                };
                Ok(Value::Bool(match b {
                    Builtin::Lt => ord.is_lt(),
                    Builtin::Gt => ord.is_gt(),
                    Builtin::Le => ord.is_le(),
                    _ => ord.is_ge(),
                }))
            }
            Builtin::Eq => {
                if is_simple_eq_scalar(&args[0]) && is_simple_eq_scalar(&args[1]) {
                    Ok(Value::Bool(equal(&args[0], &args[1])))
                } else {
                    return None;
                }
            }
            Builtin::Ne => {
                if is_simple_eq_scalar(&args[0]) && is_simple_eq_scalar(&args[1]) {
                    Ok(Value::Bool(!equal(&args[0], &args[1])))
                } else {
                    return None;
                }
            }
            Builtin::Not => match args {
                [Value::Bool(x)] => Ok(Value::Bool(!x)),
                [Value::Lazy(_)] => return None,
                _ => body_error("argument is not a bool", pos),
            },
            Builtin::Car => match args {
                [Value::List(l)] => match l.head() {
                    Some(v) => match self.alloc_values(1) {
                        Ok(()) => Ok(Value::some(v.clone())),
                        Err(e) => Err(e),
                    },
                    None => Ok(Value::nil()),
                },
                [Value::Lazy(_)] => return None,
                _ => body_error("argument is not a list", pos),
            },
            Builtin::IsNil => {
                if matches!(args[0], Value::Lazy(_)) {
                    return None;
                }
                Ok(Value::Bool(matches!(args[0], Value::Option(None))))
            }
            Builtin::ToFloat => match args {
                [Value::Int(n)] => Ok(Value::Float(*n as f64)),
                [Value::Lazy(_)] => return None,
                _ => body_error("argument is not an int", pos),
            },
            Builtin::GetOr => match args {
                [Value::Map(m), key, default] => match key.key() {
                    Some(key) => Ok(m.get(&key).cloned().unwrap_or_else(|| default.clone())),
                    None if matches!(key, Value::Lazy(_)) => return None,
                    None => body_error("map key is not a scalar", pos),
                },
                [Value::Lazy(_), _, _] => return None,
                _ => body_error("arguments are not a map, a key and a default", pos),
            },
            Builtin::Get => match args {
                [Value::Map(m), key] => match key.key() {
                    Some(key) => match m.get(&key) {
                        Some(v) => match self.alloc_values(1) {
                            Ok(()) => Ok(Value::some(v.clone())),
                            Err(e) => Err(e),
                        },
                        None => Ok(Value::nil()),
                    },
                    None if matches!(key, Value::Lazy(_)) => return None,
                    None => body_error("map key is not a scalar", pos),
                },
                [Value::Lazy(_), _] => return None,
                _ => body_error("arguments are not a map and a key", pos),
            },
            Builtin::HasKey => match args {
                [Value::Map(m), key] => match key.key() {
                    Some(key) => Ok(Value::Bool(m.contains_key(&key))),
                    None if matches!(key, Value::Lazy(_)) => return None,
                    None => body_error("map key is not a scalar", pos),
                },
                [Value::Lazy(_), _] => return None,
                _ => body_error("arguments are not a map and a key", pos),
            },
            Builtin::MapLen => match args {
                [Value::Map(m)] => Ok(Value::Int(m.len() as i64)),
                [Value::Lazy(_)] => return None,
                _ => body_error("argument is not a map", pos),
            },
            Builtin::Contains => match args {
                [Value::Set(s), member] => match member.key() {
                    Some(key) => Ok(Value::Bool(s.contains(&key))),
                    None if matches!(member, Value::Lazy(_)) => return None,
                    None => body_error("set member is not a scalar", pos),
                },
                [Value::Lazy(_), _] => return None,
                _ => body_error("arguments are not a set and a member", pos),
            },
            Builtin::SetLen => match args {
                [Value::Set(s)] => Ok(Value::Int(s.len() as i64)),
                [Value::Lazy(_)] => return None,
                _ => body_error("argument is not a set", pos),
            },
            Builtin::Fst => match args {
                [Value::Tuple(items)] if items.len() == 2 => Ok(items[0].clone()),
                [Value::Lazy(_)] => return None,
                _ => body_error("argument is not a 2-tuple", pos),
            },
            Builtin::Snd => match args {
                [Value::Tuple(items)] if items.len() == 2 => Ok(items[1].clone()),
                [Value::Lazy(_)] => return None,
                _ => body_error("argument is not a 2-tuple", pos),
            },
            Builtin::Str => {
                if args.iter().any(|v| matches!(v, Value::Lazy(_))) {
                    return None;
                }
                if let [Value::List(l)] = args {
                    if l.as_slice().iter().any(|v| matches!(v, Value::Lazy(_))) {
                        return None;
                    }
                }
                self.str_of(args, pos)
            }
            Builtin::Cdr => match args {
                [Value::List(l)] => Ok(Value::List(l.tail())),
                [Value::Lazy(_)] => return None,
                _ => body_error("argument is not a list", pos),
            },
            Builtin::Some => match self.alloc_values(1) {
                Ok(()) => Ok(Value::some(args[0].clone())),
                Err(e) => Err(e),
            },
            Builtin::Ok => match self.alloc_values(1) {
                Ok(()) => Ok(Value::ok(args[0].clone())),
                Err(e) => Err(e),
            },
            Builtin::Err => match self.alloc_values(1) {
                Ok(()) => Ok(Value::err(args[0].clone())),
                Err(e) => Err(e),
            },
            Builtin::BytesLen => match args {
                [Value::Bytes(b)] => Ok(Value::Int(b.len() as i64)),
                [Value::Lazy(_)] => return None,
                _ => body_error("argument is not bytes", pos),
            },
            Builtin::BytesGet => match args {
                [Value::Bytes(b), Value::Int(i)] => Ok(usize::try_from(*i)
                    .ok()
                    .and_then(|idx| b.get(idx))
                    .map_or_else(Value::nil, |&byte| Value::some(Value::Int(i64::from(byte))))),
                [Value::Lazy(_), _] | [_, Value::Lazy(_)] => return None,
                _ => body_error("arguments are not bytes and an int", pos),
            },
            Builtin::DynKind => match args {
                [Value::Dyn(d)] => Ok(Value::text(d.kind_name())),
                [Value::Lazy(_)] => return None,
                _ => body_error("argument is not dyn", pos),
            },
            Builtin::DynGet => match args {
                [Value::Dyn(d), Value::Text(k)] => match d.as_ref() {
                    crate::dyn_val::DynVal::Object(map) => match map.get(k.as_ref()) {
                        Some(v) => match self.alloc(std::mem::size_of::<Value>()) {
                            Ok(()) => Ok(Value::some(Value::Dyn(Arc::clone(v)))),
                            Err(e) => Err(e),
                        },
                        None => Ok(Value::nil()),
                    },
                    _ => Ok(Value::nil()),
                },
                [Value::Lazy(_), _] | [_, Value::Lazy(_)] => return None,
                _ => body_error("arguments are not dyn and text", pos),
            },
            Builtin::DynAt => match args {
                [Value::Dyn(d), Value::Int(i)] => match d.as_ref() {
                    crate::dyn_val::DynVal::Array(items) => {
                        match usize::try_from(*i).ok().and_then(|idx| items.get(idx)) {
                            Some(v) => match self.alloc(std::mem::size_of::<Value>()) {
                                Ok(()) => Ok(Value::some(Value::Dyn(Arc::clone(v)))),
                                Err(e) => Err(e),
                            },
                            None => Ok(Value::nil()),
                        }
                    }
                    _ => Ok(Value::nil()),
                },
                [Value::Lazy(_), _] | [_, Value::Lazy(_)] => return None,
                _ => body_error("arguments are not dyn and int", pos),
            },
            _ => return None,
        };
        Some(res)
    }

    #[inline]
    pub(crate) fn try_builtin_cons_on_stack(
        &mut self,
        stack: &mut [Value],
        pos: Pos,
    ) -> Option<Result<Value, Stop>> {
        if stack.len() != 2 {
            return Some(body_error("arguments are not an element and a list", pos));
        }
        if !matches!(stack[1], Value::List(_)) {
            if matches!(stack[1], Value::Lazy(_)) {
                return None;
            }
            return Some(body_error("arguments are not an element and a list", pos));
        }
        let list_val = std::mem::replace(&mut stack[1], Value::Unit);
        let head = std::mem::replace(&mut stack[0], Value::Unit);
        let Some(l) = list_val.into_list() else {
            unreachable!();
        };
        let (steps, alloc) = l.cons_cost();
        if let Err(e) = self.spend(steps) {
            return Some(Err(e));
        }
        if alloc > 0 {
            if let Err(e) = self.alloc_values(alloc) {
                return Some(Err(e));
            }
        }
        Some(Ok(Value::List(l.cons(head))))
    }

    pub(crate) fn builtin(
        &mut self,
        b: Builtin,
        args: Vec<Value>,
        pos: Pos,
    ) -> Result<Value, Stop> {
        if let Some(res) = self.try_builtin_slice(b, &args, pos) {
            return res;
        }
        match b {
            Builtin::Add
            | Builtin::Sub
            | Builtin::Mul
            | Builtin::Div
            | Builtin::Rem
            | Builtin::Lt
            | Builtin::Gt
            | Builtin::Le
            | Builtin::Ge
            | Builtin::Eq
            | Builtin::Ne
            | Builtin::Not
            | Builtin::Car
            | Builtin::IsNil
            | Builtin::ToFloat
            | Builtin::GetOr
            | Builtin::Get
            | Builtin::HasKey
            | Builtin::MapLen
            | Builtin::Contains
            | Builtin::SetLen
            | Builtin::Fst
            | Builtin::Snd
            | Builtin::Str
            | Builtin::Cdr
            | Builtin::Some
            | Builtin::Ok
            | Builtin::Err
            | Builtin::BytesLen
            | Builtin::BytesGet
            | Builtin::DynKind
            | Builtin::DynGet
            | Builtin::DynAt => unreachable!("handled by try_builtin_slice"),
            Builtin::Chars => match args.as_slice() {
                [Value::Text(s)] => {
                    let count = s.chars().count();
                    self.spend(count as u64)?;
                    self.alloc_values(count)?;
                    Ok(Value::list(s.chars().map(Value::Char).collect()))
                }
                _ => body_error("argument is not text", pos),
            },
            Builtin::Map
            | Builtin::Filter
            | Builtin::Fold
            | Builtin::Update
            | Builtin::UpdateOr => unreachable!("handled by push_call"),
            Builtin::Reverse => {
                if !matches!(args.as_slice(), [Value::List(_)]) {
                    return body_error("argument is not a list", pos);
                }
                let Some(l) = args.into_iter().next().and_then(Value::into_list) else {
                    unreachable!();
                };
                self.spend(l.len() as u64)?;
                if !l.is_unique() {
                    self.alloc_values(l.len())?;
                }
                Ok(Value::List(l.reverse()))
            }
            Builtin::Cons => {
                if !matches!(args.as_slice(), [_, Value::List(_)]) {
                    return body_error("arguments are not an element and a list", pos);
                }
                let mut iter = args.into_iter();
                let (Some(head), Some(l)) = (iter.next(), iter.next().and_then(Value::into_list))
                else {
                    unreachable!();
                };
                let (steps, alloc) = l.cons_cost();
                self.spend(steps)?;
                if alloc > 0 {
                    self.alloc_values(alloc)?;
                }
                Ok(Value::List(l.cons(head)))
            }
            Builtin::Assoc => self.assoc_map(args, pos),
            Builtin::Dissoc => self.dissoc_map(args, pos),
            Builtin::Merge => self.merge_maps(args, pos),
            Builtin::Keys => match args.as_slice() {
                [Value::Map(m)] => {
                    self.spend(m.len() as u64)?;
                    self.alloc_values(m.len())?;
                    Ok(Value::list(m.keys().map(Key::to_value).collect()))
                }
                _ => body_error("argument is not a map", pos),
            },
            Builtin::Vals => match args.as_slice() {
                [Value::Map(m)] => {
                    self.spend(m.len() as u64)?;
                    self.alloc_values(m.len())?;
                    Ok(Value::list(m.values().cloned().collect()))
                }
                _ => body_error("argument is not a map", pos),
            },
            Builtin::Entries => match args.as_slice() {
                [Value::Map(m)] => {
                    self.spend(m.len() as u64)?;
                    self.alloc_values(m.len().saturating_mul(3))?;
                    let out = m
                        .iter()
                        .map(|(k, v)| Value::tuple(vec![k.to_value(), v.clone()]))
                        .collect();
                    Ok(Value::list(out))
                }
                _ => body_error("argument is not a map", pos),
            },
            Builtin::FromEntries => self.map_from_entries(&args, pos),
            Builtin::SetConj => self.set_conj(args, pos),
            Builtin::SetDisj => self.set_disj(args, pos),
            Builtin::SetUnion => self.set_union(args, pos),
            Builtin::SetIntersection => self.set_intersection(args, pos),
            Builtin::SetDifference => self.set_difference(args, pos),
            Builtin::SetToList => match args.as_slice() {
                [Value::Set(s)] => {
                    self.spend(s.len() as u64)?;
                    self.alloc_values(s.len())?;
                    Ok(Value::list(s.iter().map(Key::to_value).collect()))
                }
                _ => body_error("argument is not a set", pos),
            },
            Builtin::SetFromList => self.set_from_list(&args, pos),
            Builtin::BytesSlice => self.bytes_slice(&args, pos),
            Builtin::BytesConcat => self.bytes_concat(&args, pos),
            Builtin::BytesFromList => self.bytes_from_list(&args, pos),
            Builtin::BytesToList => self.bytes_to_list(&args, pos),
            Builtin::BytesFromUtf8 => self.bytes_from_utf8(&args, pos),
            Builtin::BytesToUtf8 => self.bytes_to_utf8(&args, pos),
            Builtin::PipeFromList => match args.as_slice() {
                [Value::List(l)] => {
                    self.alloc_values(1)?;
                    self.pipe_stage(
                        crate::value::PipeVal::new(crate::value::PipeHead::FromList(l.clone())),
                        pos,
                    )
                }
                _ => body_error("argument is not a list", pos),
            },
            Builtin::PipeEmpty => {
                self.alloc_values(1)?;
                self.pipe_stage(
                    crate::value::PipeVal::new(crate::value::PipeHead::Empty),
                    pos,
                )
            }
            Builtin::PipeOnce => match args.as_slice() {
                [v] => {
                    self.alloc_values(1)?;
                    self.pipe_stage(
                        crate::value::PipeVal::new(crate::value::PipeHead::Once(v.clone())),
                        pos,
                    )
                }
                _ => body_error("expected 1 argument", pos),
            },
            Builtin::PipeIterate => match args.as_slice() {
                [init, Value::Func(step)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(
                        crate::value::PipeVal::new(crate::value::PipeHead::Iterate {
                            init: init.clone(),
                            step: step.clone(),
                        }),
                        pos,
                    )
                }
                _ => body_error("arguments are not a seed and a step function", pos),
            },
            Builtin::PipeUnfold => match args.as_slice() {
                [seed, Value::Func(step)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(
                        crate::value::PipeVal::new(crate::value::PipeHead::Unfold {
                            seed: seed.clone(),
                            step: step.clone(),
                        }),
                        pos,
                    )
                }
                _ => body_error("arguments are not a seed and a step function", pos),
            },
            Builtin::PipeMap => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Map(f.clone())), pos)
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            Builtin::PipeFilter => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Filter(f.clone())), pos)
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            Builtin::PipeFilterMap => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(
                        p.0.append(crate::value::PipeStage::FilterMap(f.clone())),
                        pos,
                    )
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            Builtin::PipeFlatMap => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::FlatMap(f.clone())), pos)
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            Builtin::PipeScan => match args.as_slice() {
                [Value::Pipe(p), init, Value::Func(step)] => {
                    self.alloc_values(3)?;
                    self.pipe_stage(
                        p.0.append(crate::value::PipeStage::Scan {
                            init: init.clone(),
                            step: step.clone(),
                        }),
                        pos,
                    )
                }
                _ => body_error(
                    "arguments are not a pipe, an initial state and a function",
                    pos,
                ),
            },
            Builtin::PipeTake => match args.as_slice() {
                [Value::Pipe(p), Value::Int(n)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Take(*n)), pos)
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            Builtin::PipeDrop => match args.as_slice() {
                [Value::Pipe(p), Value::Int(n)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Drop(*n)), pos)
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            Builtin::PipeTakeWhile => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(
                        p.0.append(crate::value::PipeStage::TakeWhile(f.clone())),
                        pos,
                    )
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            Builtin::PipeChunks => match args.as_slice() {
                [Value::Pipe(p), Value::Int(n)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Chunks(*n)), pos)
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            Builtin::PipeMerge => match args.as_slice() {
                [Value::List(l)] => {
                    self.alloc_values(l.len().saturating_add(1))?;
                    let mut pipes = Vec::with_capacity(l.len());
                    for v in l.as_slice() {
                        let Value::Pipe(p) = v else {
                            return body_error("list element is not a pipe", pos);
                        };
                        pipes.push(p.0.clone());
                    }
                    self.pipe_stage(
                        crate::value::PipeVal::new(crate::value::PipeHead::Merge(pipes)),
                        pos,
                    )
                }
                _ => body_error("argument is not a list of pipes", pos),
            },
            Builtin::PipeZip => match args.as_slice() {
                [Value::Pipe(a), Value::Pipe(b)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(
                        crate::value::PipeVal::new(crate::value::PipeHead::Zip(
                            a.0.clone(),
                            b.0.clone(),
                        )),
                        pos,
                    )
                }
                _ => body_error("arguments are not two pipes", pos),
            },
            Builtin::PipeEnumerate => match args.as_slice() {
                [Value::Pipe(p)] => {
                    self.alloc_values(1)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Enumerate), pos)
                }
                _ => body_error("argument is not a pipe", pos),
            },
            Builtin::PipeChunksTimeout => match args.as_slice() {
                [Value::Pipe(p), Value::Int(size), Value::Int(timeout_ms)] => {
                    self.alloc_values(3)?;
                    self.pipe_stage(
                        p.0.append(crate::value::PipeStage::ChunksTimeout {
                            size: *size,
                            timeout_ms: *timeout_ms,
                        }),
                        pos,
                    )
                }
                _ => body_error("arguments are not a pipe and two ints", pos),
            },
            Builtin::PipeThrottle => match args.as_slice() {
                [Value::Pipe(p), Value::Int(ms)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(
                        p.0.append(crate::value::PipeStage::Throttle { ms: *ms }),
                        pos,
                    )
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            Builtin::PipeDebounce => match args.as_slice() {
                [Value::Pipe(p), Value::Int(ms)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(
                        p.0.append(crate::value::PipeStage::Debounce { ms: *ms }),
                        pos,
                    )
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            Builtin::PipeTimeout => match args.as_slice() {
                [Value::Pipe(p), Value::Int(ms)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(
                        p.0.append(crate::value::PipeStage::Timeout { ms: *ms }),
                        pos,
                    )
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            Builtin::PipeDelayBy => match args.as_slice() {
                [Value::Pipe(p), Value::Int(ms)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(
                        p.0.append(crate::value::PipeStage::DelayBy { ms: *ms }),
                        pos,
                    )
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            Builtin::PipeFold
            | Builtin::PipeCollect
            | Builtin::PipeFirst
            | Builtin::PipeCount
            | Builtin::PipeForEach => body_error("pipe terminal requires step driver", pos),
        }
    }

    pub(crate) fn build_pipe_terminal(
        &mut self,
        b: Builtin,
        args: Vec<Value>,
        pos: Pos,
    ) -> Result<crate::value::PipeTerminal, Stop> {
        match b {
            Builtin::PipeFold => match args.as_slice() {
                [Value::Pipe(p), init, Value::Func(step)] => {
                    self.alloc_values(3)?;
                    Ok(crate::value::PipeTerminal::Fold {
                        pipe: p.0.clone(),
                        init: init.clone(),
                        step: step.clone(),
                    })
                }
                _ => body_error(
                    "arguments are not a pipe, an initial value and a function",
                    pos,
                ),
            },
            Builtin::PipeCollect => match args.as_slice() {
                [Value::Pipe(p)] => {
                    self.alloc_values(1)?;
                    Ok(crate::value::PipeTerminal::Collect(p.0.clone()))
                }
                _ => body_error("argument is not a pipe", pos),
            },
            Builtin::PipeFirst => match args.as_slice() {
                [Value::Pipe(p)] => {
                    self.alloc_values(1)?;
                    Ok(crate::value::PipeTerminal::First(p.0.clone()))
                }
                _ => body_error("argument is not a pipe", pos),
            },
            Builtin::PipeCount => match args.as_slice() {
                [Value::Pipe(p)] => {
                    self.alloc_values(1)?;
                    Ok(crate::value::PipeTerminal::Count(p.0.clone()))
                }
                _ => body_error("argument is not a pipe", pos),
            },
            Builtin::PipeForEach => match args.as_slice() {
                [Value::Pipe(p), Value::Func(action)] => {
                    self.alloc_values(2)?;
                    Ok(crate::value::PipeTerminal::ForEach {
                        pipe: p.0.clone(),
                        action: action.clone(),
                    })
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            _ => unreachable!("non-terminal builtin passed to build_pipe_terminal"),
        }
    }

    fn str_of(&mut self, args: &[Value], pos: Pos) -> Result<Value, Stop> {
        if let [Value::Text(s)] = args {
            return Ok(Value::Text(Arc::clone(s)));
        }
        let mut out = String::new();
        match args {
            [Value::List(l)] => {
                let mut bytes = 0usize;
                for v in l.as_slice() {
                    let Value::Char(c) = v else {
                        return body_error("list holds a non-char", pos);
                    };
                    bytes += c.len_utf8();
                }
                self.spend(l.len() as u64)?;
                self.alloc(bytes)?;
                out.reserve(bytes);
                for v in l.as_slice() {
                    if let Value::Char(c) = v {
                        out.push(*c);
                    }
                }
            }
            _ => {
                let mut bytes = 0usize;
                for v in args {
                    let Value::Text(s) = v else {
                        return body_error("argument is not text", pos);
                    };
                    bytes += s.len();
                }
                self.spend(bytes as u64)?;
                self.alloc(bytes)?;
                out.reserve(bytes);
                for v in args {
                    if let Value::Text(s) = v {
                        out.push_str(s);
                    }
                }
            }
        }
        Ok(Value::Text(Arc::from(out)))
    }

    fn assoc_map(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        let Some((Value::Map(_), rest)) = args.split_first() else {
            return body_error("arguments are not a map followed by key/value pairs", pos);
        };
        if rest.is_empty() || !rest.len().is_multiple_of(2) {
            return body_error("arguments are not a map followed by key/value pairs", pos);
        }
        let pairs = rest.len() / 2;
        let mut iter = args.into_iter();
        let Some(mut m) = iter.next().and_then(Value::into_map) else {
            unreachable!();
        };
        self.spend(pairs as u64)?;
        while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
            let Some(key) = k.key() else {
                return body_error("map key is not a scalar", pos);
            };
            if !m.contains_key(&key) {
                self.alloc_values(2)?;
            }
            m.insert(key, v);
        }
        Ok(Value::Map(m))
    }

    fn dissoc_map(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        let Some((Value::Map(_), keys)) = args.split_first() else {
            return body_error("arguments are not a map followed by one or more keys", pos);
        };
        if keys.is_empty() {
            return body_error("arguments are not a map followed by one or more keys", pos);
        }
        let keys_len = keys.len();
        let mut iter = args.into_iter();
        let Some(mut m) = iter.next().and_then(Value::into_map) else {
            unreachable!();
        };
        self.spend(keys_len as u64)?;
        for k in iter {
            let Some(key) = k.key() else {
                return body_error("map key is not a scalar", pos);
            };
            m.remove(&key);
        }
        Ok(Value::Map(m))
    }

    pub(crate) fn insert_updated_map(
        &mut self,
        mut map: OrdMap<Key, Value>,
        key: Key,
        val: Value,
    ) -> Result<Value, Stop> {
        self.spend(1)?;
        if !map.contains_key(&key) {
            self.alloc_values(2)?;
        }
        map.insert(key, val);
        Ok(Value::Map(map))
    }

    fn merge_maps(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if args.len() < 2 {
            return body_error("arguments are not two or more maps", pos);
        }
        let mut rest_total = 0usize;
        for (idx, arg) in args.iter().enumerate() {
            let Value::Map(m) = arg else {
                return body_error("arguments are not two or more maps", pos);
            };
            if idx > 0 {
                rest_total = rest_total.saturating_add(m.len());
            }
        }
        let mut iter = args.into_iter();
        let Some(mut first) = iter.next().and_then(Value::into_map) else {
            unreachable!();
        };
        self.spend(rest_total.max(1) as u64)?;
        self.alloc_values(rest_total.saturating_mul(2))?;
        for arg in iter {
            let Some(m) = arg.into_map() else {
                unreachable!();
            };
            for (k, v) in m {
                first.insert(k, v);
            }
        }
        Ok(Value::Map(first))
    }

    fn map_from_entries(&mut self, args: &[Value], pos: Pos) -> Result<Value, Stop> {
        let [Value::List(l)] = args else {
            return body_error("argument is not a list", pos);
        };
        self.spend(l.len() as u64)?;
        self.alloc_values(l.len().saturating_mul(2))?;
        let mut out = OrdMap::new();
        for item in l.as_slice() {
            let owned_entry;
            let entry_ref = match item {
                Value::Lazy(lazy) => {
                    let guard = lazy.0.lock().unwrap_or_else(|e| e.into_inner());
                    match &*guard {
                        crate::value::LazyState::Evaluated(v) => {
                            owned_entry = v.clone();
                            &owned_entry
                        }
                        _ => return body_error("list element is not a 2-tuple", pos),
                    }
                }
                other => other,
            };
            let Value::Tuple(pair) = entry_ref else {
                return body_error("list element is not a 2-tuple", pos);
            };
            if pair.len() != 2 {
                return body_error("list element is not a 2-tuple", pos);
            }
            let key_opt = match &pair[0] {
                Value::Lazy(lazy) => {
                    let guard = lazy.0.lock().unwrap_or_else(|e| e.into_inner());
                    match &*guard {
                        crate::value::LazyState::Evaluated(v) => v.key(),
                        _ => None,
                    }
                }
                other => other.key(),
            };
            let Some(key) = key_opt else {
                return body_error("map key is not a scalar", pos);
            };
            out.insert(key, pair[1].clone());
        }
        Ok(Value::Map(out))
    }

    fn set_conj(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Set(_), _]) {
            return body_error("arguments are not a set and a member", pos);
        }
        let mut iter = args.into_iter();
        let (Some(mut s), Some(member)) = (iter.next().and_then(Value::into_set), iter.next())
        else {
            unreachable!();
        };
        let Some(key) = member.key() else {
            return body_error("set member is not a scalar", pos);
        };
        self.spend(1)?;
        if !s.contains(&key) {
            self.alloc_values(1)?;
        }
        s.insert(key);
        Ok(Value::Set(s))
    }

    fn set_disj(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Set(_), _]) {
            return body_error("arguments are not a set and a member", pos);
        }
        let mut iter = args.into_iter();
        let (Some(mut s), Some(member)) = (iter.next().and_then(Value::into_set), iter.next())
        else {
            unreachable!();
        };
        let Some(key) = member.key() else {
            return body_error("set member is not a scalar", pos);
        };
        self.spend(1)?;
        s.remove(&key);
        Ok(Value::Set(s))
    }

    fn set_union(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Set(_), Value::Set(_)]) {
            return body_error("arguments are not two sets", pos);
        }
        let mut iter = args.into_iter();
        let (Some(a), Some(b)) = (
            iter.next().and_then(Value::into_set),
            iter.next().and_then(Value::into_set),
        ) else {
            unreachable!();
        };
        self.spend(b.len().max(1) as u64)?;
        self.alloc_values(b.len())?;
        Ok(Value::Set(a.union(b)))
    }

    fn set_intersection(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Set(_), Value::Set(_)]) {
            return body_error("arguments are not two sets", pos);
        }
        let mut iter = args.into_iter();
        let (Some(a), Some(b)) = (
            iter.next().and_then(Value::into_set),
            iter.next().and_then(Value::into_set),
        ) else {
            unreachable!();
        };
        self.spend(a.len().min(b.len()).max(1) as u64)?;
        Ok(Value::Set(a.intersection(b)))
    }

    fn set_difference(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Set(_), Value::Set(_)]) {
            return body_error("arguments are not two sets", pos);
        }
        let mut iter = args.into_iter();
        let (Some(a), Some(b)) = (
            iter.next().and_then(Value::into_set),
            iter.next().and_then(Value::into_set),
        ) else {
            unreachable!();
        };
        self.spend(b.len().max(1) as u64)?;
        Ok(Value::Set(a.relative_complement(b)))
    }

    fn set_from_list(&mut self, args: &[Value], pos: Pos) -> Result<Value, Stop> {
        let [Value::List(l)] = args else {
            return body_error("argument is not a list", pos);
        };
        self.spend(l.len() as u64)?;
        self.alloc_values(l.len())?;
        let mut out = OrdSet::new();
        for item in l.as_slice() {
            let Some(key) = item.key() else {
                return body_error("set member is not a scalar", pos);
            };
            out.insert(key);
        }
        Ok(Value::Set(out))
    }

    fn bytes_slice(&mut self, args: &[Value], pos: Pos) -> Result<Value, Stop> {
        let [Value::Bytes(b), Value::Int(start), Value::Int(end)] = args else {
            return body_error("arguments are not bytes and two ints", pos);
        };
        let (Ok(s), Ok(e)) = (usize::try_from(*start), usize::try_from(*end)) else {
            return body_error("bytes/slice bounds out of range", pos);
        };
        if s > e || e > b.len() {
            return body_error("bytes/slice bounds out of range", pos);
        }
        let n = e - s;
        self.spend(n as u64)?;
        self.alloc(n)?;
        Ok(Value::bytes(&b[s..e]))
    }

    fn bytes_concat(&mut self, args: &[Value], pos: Pos) -> Result<Value, Stop> {
        let [Value::Bytes(a), Value::Bytes(b)] = args else {
            return body_error("arguments are not two bytes values", pos);
        };
        let Some(n) = a.len().checked_add(b.len()) else {
            return body_error("bytes length overflow", pos);
        };
        self.spend(n as u64)?;
        self.alloc(n)?;
        let mut out = Vec::with_capacity(n);
        out.extend_from_slice(a);
        out.extend_from_slice(b);
        Ok(Value::bytes(out))
    }

    fn bytes_from_list(&mut self, args: &[Value], pos: Pos) -> Result<Value, Stop> {
        let [Value::List(l)] = args else {
            return body_error("argument is not a list", pos);
        };
        let slice = l.as_slice();
        self.spend(slice.len() as u64)?;
        self.alloc(slice.len())?;
        let mut out = Vec::with_capacity(slice.len());
        for item in slice {
            let Value::Int(n) = item else {
                return body_error("list holds a non-int", pos);
            };
            let Ok(byte) = u8::try_from(*n) else {
                return body_error("byte value out of range 0..=255", pos);
            };
            out.push(byte);
        }
        Ok(Value::bytes(out))
    }

    fn bytes_to_list(&mut self, args: &[Value], pos: Pos) -> Result<Value, Stop> {
        let [Value::Bytes(b)] = args else {
            return body_error("argument is not bytes", pos);
        };
        self.spend(b.len() as u64)?;
        self.alloc_values(b.len())?;
        Ok(Value::list(
            b.iter().map(|&byte| Value::Int(i64::from(byte))).collect(),
        ))
    }

    fn bytes_from_utf8(&mut self, args: &[Value], pos: Pos) -> Result<Value, Stop> {
        let [Value::Text(s)] = args else {
            return body_error("argument is not text", pos);
        };
        self.spend(s.len() as u64)?;
        self.alloc(s.len())?;
        Ok(Value::bytes(s.as_bytes()))
    }

    fn bytes_to_utf8(&mut self, args: &[Value], pos: Pos) -> Result<Value, Stop> {
        let [Value::Bytes(b)] = args else {
            return body_error("argument is not bytes", pos);
        };
        self.spend(b.len() as u64)?;
        match std::str::from_utf8(b) {
            Ok(s) => {
                self.alloc(s.len())?;
                Ok(Value::some(Value::text(s)))
            }
            Err(_) => Ok(Value::nil()),
        }
    }
}
