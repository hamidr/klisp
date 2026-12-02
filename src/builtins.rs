use crate::ast::Pos;
use crate::eval::{body_error, Machine, Stop};
use crate::value::{Key, Value};
use std::collections::{BTreeMap, BTreeSet};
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
    Fst,
    Snd,
    #[cfg(feature = "io")]
    IoDone,
    #[cfg(feature = "io")]
    IoThen,
    #[cfg(feature = "io")]
    IoMap,
    #[cfg(feature = "io")]
    IoAll,
    #[cfg(feature = "io")]
    IoFail,
    #[cfg(feature = "io")]
    IoCatch,
    #[cfg(feature = "io")]
    IoBoth,
    #[cfg(feature = "io")]
    IoAwait,
    #[cfg(feature = "pipe")]
    PipeFromList,
    #[cfg(feature = "pipe")]
    PipeEmpty,
    #[cfg(feature = "pipe")]
    PipeOnce,
    #[cfg(feature = "pipe")]
    PipeIterate,
    #[cfg(feature = "pipe")]
    PipeUnfold,
    #[cfg(feature = "pipe")]
    PipeMap,
    #[cfg(feature = "pipe")]
    PipeFilter,
    #[cfg(feature = "pipe")]
    PipeFilterMap,
    #[cfg(feature = "pipe")]
    PipeFlatMap,
    #[cfg(feature = "pipe")]
    PipeScan,
    #[cfg(feature = "pipe")]
    PipeTake,
    #[cfg(feature = "pipe")]
    PipeDrop,
    #[cfg(feature = "pipe")]
    PipeTakeWhile,
    #[cfg(feature = "pipe")]
    PipeChunks,
    #[cfg(feature = "pipe")]
    PipeMerge,
    #[cfg(feature = "pipe")]
    PipeZip,
    #[cfg(feature = "pipe")]
    PipeEnumerate,
    #[cfg(feature = "pipe")]
    PipeEvalMap,
    #[cfg(feature = "pipe")]
    PipeChunksTimeout,
    #[cfg(feature = "pipe")]
    PipeThrottle,
    #[cfg(feature = "pipe")]
    PipeDebounce,
    #[cfg(feature = "pipe")]
    PipeTimeout,
    #[cfg(feature = "pipe")]
    PipeDelayBy,
    #[cfg(feature = "pipe")]
    PipeFold,
    #[cfg(feature = "pipe")]
    PipeCollect,
    #[cfg(feature = "pipe")]
    PipeFirst,
    #[cfg(feature = "pipe")]
    PipeCount,
    #[cfg(feature = "pipe")]
    PipeForEach,
}

const TABLE: &[(&str, Builtin)] = &[
    ("car", Builtin::Car),
    ("cdr", Builtin::Cdr),
    ("cons", Builtin::Cons),
    ("some", Builtin::Some),
    ("is_nil", Builtin::IsNil),
    ("to_float", Builtin::ToFloat),
    ("get_or", Builtin::GetOr),
    ("get", Builtin::Get),
    ("assoc", Builtin::Assoc),
    ("dissoc", Builtin::Dissoc),
    ("update", Builtin::Update),
    ("update_or", Builtin::UpdateOr),
    ("merge", Builtin::Merge),
    ("keys", Builtin::Keys),
    ("vals", Builtin::Vals),
    ("entries", Builtin::Entries),
    ("from_entries", Builtin::FromEntries),
    ("has_key", Builtin::HasKey),
    ("map_len", Builtin::MapLen),
    ("contains", Builtin::Contains),
    ("set/conj", Builtin::SetConj),
    ("set/disj", Builtin::SetDisj),
    ("set/union", Builtin::SetUnion),
    ("set/intersection", Builtin::SetIntersection),
    ("set/difference", Builtin::SetDifference),
    ("set/to_list", Builtin::SetToList),
    ("set/from_list", Builtin::SetFromList),
    ("set/len", Builtin::SetLen),
    ("fst", Builtin::Fst),
    ("snd", Builtin::Snd),
    #[cfg(feature = "io")]
    ("io/done", Builtin::IoDone),
    #[cfg(feature = "io")]
    ("io/then", Builtin::IoThen),
    #[cfg(feature = "io")]
    ("io/map", Builtin::IoMap),
    #[cfg(feature = "io")]
    ("io/all", Builtin::IoAll),
    #[cfg(feature = "io")]
    ("io/fail", Builtin::IoFail),
    #[cfg(feature = "io")]
    ("io/catch", Builtin::IoCatch),
    #[cfg(feature = "io")]
    ("io/both", Builtin::IoBoth),
    #[cfg(feature = "io")]
    ("io/await", Builtin::IoAwait),
    #[cfg(feature = "io")]
    ("!", Builtin::IoAwait),
    #[cfg(feature = "pipe")]
    ("pipe/from_list", Builtin::PipeFromList),
    #[cfg(feature = "pipe")]
    ("pipe/empty", Builtin::PipeEmpty),
    #[cfg(feature = "pipe")]
    ("pipe/once", Builtin::PipeOnce),
    #[cfg(feature = "pipe")]
    ("pipe/iterate", Builtin::PipeIterate),
    #[cfg(feature = "pipe")]
    ("pipe/unfold", Builtin::PipeUnfold),
    #[cfg(feature = "pipe")]
    ("pipe/map", Builtin::PipeMap),
    #[cfg(feature = "pipe")]
    ("pipe/filter", Builtin::PipeFilter),
    #[cfg(feature = "pipe")]
    ("pipe/filter_map", Builtin::PipeFilterMap),
    #[cfg(feature = "pipe")]
    ("pipe/flat_map", Builtin::PipeFlatMap),
    #[cfg(feature = "pipe")]
    ("pipe/scan", Builtin::PipeScan),
    #[cfg(feature = "pipe")]
    ("pipe/take", Builtin::PipeTake),
    #[cfg(feature = "pipe")]
    ("pipe/drop", Builtin::PipeDrop),
    #[cfg(feature = "pipe")]
    ("pipe/take_while", Builtin::PipeTakeWhile),
    #[cfg(feature = "pipe")]
    ("pipe/chunks", Builtin::PipeChunks),
    #[cfg(feature = "pipe")]
    ("pipe/merge", Builtin::PipeMerge),
    #[cfg(feature = "pipe")]
    ("pipe/zip", Builtin::PipeZip),
    #[cfg(feature = "pipe")]
    ("pipe/enumerate", Builtin::PipeEnumerate),
    #[cfg(feature = "pipe")]
    ("pipe/eval_map", Builtin::PipeEvalMap),
    #[cfg(feature = "pipe")]
    ("pipe/chunks_timeout", Builtin::PipeChunksTimeout),
    #[cfg(feature = "pipe")]
    ("pipe/throttle", Builtin::PipeThrottle),
    #[cfg(feature = "pipe")]
    ("pipe/debounce", Builtin::PipeDebounce),
    #[cfg(feature = "pipe")]
    ("pipe/timeout", Builtin::PipeTimeout),
    #[cfg(feature = "pipe")]
    ("pipe/delay_by", Builtin::PipeDelayBy),
    #[cfg(feature = "pipe")]
    ("pipe/fold", Builtin::PipeFold),
    #[cfg(feature = "pipe")]
    ("pipe/collect", Builtin::PipeCollect),
    #[cfg(feature = "pipe")]
    ("pipe/first", Builtin::PipeFirst),
    #[cfg(feature = "pipe")]
    ("pipe/count", Builtin::PipeCount),
    #[cfg(feature = "pipe")]
    ("pipe/for_each", Builtin::PipeForEach),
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

impl Machine<'_, '_> {
    pub(crate) fn try_builtin_slice(
        &mut self,
        b: Builtin,
        args: &[Value],
        pos: Pos,
    ) -> Option<Result<Value, Stop>> {
        let res = match b {
            Builtin::Add | Builtin::Sub | Builtin::Mul | Builtin::Div | Builtin::Rem => {
                arithmetic(b, args, pos)
            }
            Builtin::Lt | Builtin::Gt | Builtin::Le | Builtin::Ge => {
                let ord = args[0].compare(&args[1]);
                let Some(ord) = ord else {
                    return Some(body_error("values are not comparable", pos));
                };
                Ok(Value::Bool(match b {
                    Builtin::Lt => ord.is_lt(),
                    Builtin::Gt => ord.is_gt(),
                    Builtin::Le => ord.is_le(),
                    _ => ord.is_ge(),
                }))
            }
            Builtin::Eq => Ok(Value::Bool(equal(&args[0], &args[1]))),
            Builtin::Ne => Ok(Value::Bool(!equal(&args[0], &args[1]))),
            Builtin::Not => match args {
                [Value::Bool(x)] => Ok(Value::Bool(!x)),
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
                _ => body_error("argument is not a list", pos),
            },
            Builtin::IsNil => Ok(Value::Bool(matches!(args[0], Value::Option(None)))),
            Builtin::ToFloat => match args {
                [Value::Int(n)] => Ok(Value::Float(*n as f64)),
                _ => body_error("argument is not an int", pos),
            },
            Builtin::GetOr => match args {
                [Value::Map(m), key, default] => match key.key() {
                    Some(key) => Ok(m.get(&key).cloned().unwrap_or_else(|| default.clone())),
                    None => body_error("map key is not a scalar", pos),
                },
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
                    None => body_error("map key is not a scalar", pos),
                },
                _ => body_error("arguments are not a map and a key", pos),
            },
            Builtin::HasKey => match args {
                [Value::Map(m), key] => match key.key() {
                    Some(key) => Ok(Value::Bool(m.contains_key(&key))),
                    None => body_error("map key is not a scalar", pos),
                },
                _ => body_error("arguments are not a map and a key", pos),
            },
            Builtin::MapLen => match args {
                [Value::Map(m)] => Ok(Value::Int(m.len() as i64)),
                _ => body_error("argument is not a map", pos),
            },
            Builtin::Contains => match args {
                [Value::Set(s), member] => match member.key() {
                    Some(key) => Ok(Value::Bool(s.contains(&key))),
                    None => body_error("set member is not a scalar", pos),
                },
                _ => body_error("arguments are not a set and a member", pos),
            },
            Builtin::SetLen => match args {
                [Value::Set(s)] => Ok(Value::Int(s.len() as i64)),
                _ => body_error("argument is not a set", pos),
            },
            Builtin::Fst => match args {
                [Value::Tuple(items)] if items.len() == 2 => Ok(items[0].clone()),
                _ => body_error("argument is not a 2-tuple", pos),
            },
            Builtin::Snd => match args {
                [Value::Tuple(items)] if items.len() == 2 => Ok(items[1].clone()),
                _ => body_error("argument is not a 2-tuple", pos),
            },
            Builtin::Str => self.str_of(args, pos),
            _ => return None,
        };
        Some(res)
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
            | Builtin::Str => unreachable!("handled by try_builtin_slice"),
            Builtin::Chars => match args.as_slice() {
                [Value::Text(s)] => {
                    let count = s.chars().count();
                    self.spend(count as u64)?;
                    self.alloc_values(count)?;
                    Ok(Value::list(s.chars().map(Value::Char).collect()))
                }
                _ => body_error("argument is not text", pos),
            },
            Builtin::Map => {
                let [f, Value::List(l)] = args.as_slice() else {
                    return body_error("arguments are not a function and a list", pos);
                };
                self.alloc_values(l.len())?;
                let mut out = Vec::with_capacity(l.len());
                for v in l.as_slice() {
                    self.spend(1)?;
                    out.push(self.apply(f, vec![v.clone()], pos)?);
                }
                Ok(Value::list(out))
            }
            Builtin::Filter => {
                let [f, Value::List(l)] = args.as_slice() else {
                    return body_error("arguments are not a function and a list", pos);
                };
                let mut out = Vec::new();
                for v in l.as_slice() {
                    self.spend(1)?;
                    match self.apply(f, vec![v.clone()], pos)? {
                        Value::Bool(true) => {
                            self.alloc_values(1)?;
                            out.push(v.clone());
                        }
                        Value::Bool(false) => {}
                        _ => return body_error("filter function did not return a bool", pos),
                    }
                }
                Ok(Value::list(out))
            }
            Builtin::Fold => {
                let [f, init, Value::List(l)] = args.as_slice() else {
                    return body_error("arguments are not a function, a seed and a list", pos);
                };
                let mut acc = init.clone();
                for v in l.as_slice() {
                    self.spend(1)?;
                    acc = self.apply(f, vec![v.clone(), acc], pos)?;
                }
                Ok(acc)
            }
            Builtin::Reverse => {
                if !matches!(args.as_slice(), [Value::List(_)]) {
                    return body_error("argument is not a list", pos);
                }
                let Some(Value::List(l)) = args.into_iter().next() else {
                    unreachable!();
                };
                self.spend(l.len() as u64)?;
                if !l.is_unique() {
                    self.alloc_values(l.len())?;
                }
                Ok(Value::List(l.reverse()))
            }
            Builtin::Cdr => match args.as_slice() {
                [Value::List(l)] => Ok(Value::List(l.tail())),
                _ => body_error("argument is not a list", pos),
            },
            Builtin::Cons => {
                if !matches!(args.as_slice(), [_, Value::List(_)]) {
                    return body_error("arguments are not an element and a list", pos);
                }
                let mut iter = args.into_iter();
                let (Some(head), Some(Value::List(l))) = (iter.next(), iter.next()) else {
                    unreachable!();
                };
                let (steps, alloc) = l.cons_cost();
                self.spend(steps)?;
                if alloc > 0 {
                    self.alloc_values(alloc)?;
                }
                Ok(Value::List(l.cons(head)))
            }
            Builtin::Some => {
                self.alloc_values(1)?;
                Ok(Value::some(args[0].clone()))
            }
            Builtin::Assoc => self.assoc_map(args, pos),
            Builtin::Dissoc => self.dissoc_map(args, pos),
            Builtin::Update => self.update_map(args, pos),
            Builtin::UpdateOr => self.update_or_map(args, pos),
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
            #[cfg(feature = "io")]
            Builtin::IoDone => {
                self.alloc_values(1)?;
                Ok(Value::Io(crate::value::Io(Arc::new(
                    crate::value::IoVal::Done(args[0].clone()),
                ))))
            }
            #[cfg(feature = "io")]
            Builtin::IoThen => match args.as_slice() {
                [Value::Io(m), Value::Func(k)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Io(crate::value::Io(Arc::new(
                        crate::value::IoVal::Then(m.0.clone(), k.clone()),
                    ))))
                }
                _ => body_error("arguments are not an io value and a function", pos),
            },
            #[cfg(feature = "io")]
            Builtin::IoMap => match args.as_slice() {
                [Value::Func(f), Value::Io(m)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Io(crate::value::Io(Arc::new(
                        crate::value::IoVal::Map(m.0.clone(), f.clone()),
                    ))))
                }
                _ => body_error("arguments are not a function and an io value", pos),
            },
            #[cfg(feature = "io")]
            Builtin::IoAll => match args.as_slice() {
                [Value::List(l)] => {
                    self.alloc_values(l.len())?;
                    let mut items = Vec::with_capacity(l.len());
                    for v in l.as_slice() {
                        let Value::Io(io) = v else {
                            return body_error("list element is not an io value", pos);
                        };
                        items.push(io.0.clone());
                    }
                    Ok(Value::Io(crate::value::Io(Arc::new(
                        crate::value::IoVal::All(items),
                    ))))
                }
                _ => body_error("argument is not a list of io values", pos),
            },
            #[cfg(feature = "io")]
            Builtin::IoFail => match args.as_slice() {
                [Value::Text(msg)] => {
                    self.alloc_values(1)?;
                    Ok(Value::Io(crate::value::Io(Arc::new(
                        crate::value::IoVal::Fail(msg.clone()),
                    ))))
                }
                _ => body_error("argument is not text", pos),
            },
            #[cfg(feature = "io")]
            Builtin::IoCatch => match args.as_slice() {
                [Value::Io(m), Value::Func(h)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Io(crate::value::Io(Arc::new(
                        crate::value::IoVal::Catch(m.0.clone(), h.clone()),
                    ))))
                }
                _ => body_error("arguments are not an io value and a handler function", pos),
            },
            #[cfg(feature = "io")]
            Builtin::IoBoth => match args.as_slice() {
                [Value::Io(a), Value::Io(b)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Io(crate::value::Io(Arc::new(
                        crate::value::IoVal::All(vec![a.0.clone(), b.0.clone()]),
                    ))))
                }
                _ => body_error("arguments are not two io values", pos),
            },
            #[cfg(feature = "io")]
            Builtin::IoAwait => match args.as_slice() {
                [Value::Io(io)] => match io.0.as_ref() {
                    crate::value::IoVal::Done(v) => Ok(v.clone()),
                    _ => body_error("io/await requires step driver", pos),
                },
                _ => body_error("argument is not an io value", pos),
            },
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
            Builtin::PipeEmpty => {
                self.alloc_values(1)?;
                self.pipe_stage(
                    crate::value::PipeVal::new(crate::value::PipeHead::Empty),
                    pos,
                )
            }
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
            Builtin::PipeMap => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Map(f.clone())), pos)
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeFilter => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Filter(f.clone())), pos)
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
            Builtin::PipeFlatMap => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::FlatMap(f.clone())), pos)
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
            Builtin::PipeTake => match args.as_slice() {
                [Value::Pipe(p), Value::Int(n)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Take(*n)), pos)
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeDrop => match args.as_slice() {
                [Value::Pipe(p), Value::Int(n)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Drop(*n)), pos)
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
            Builtin::PipeChunks => match args.as_slice() {
                [Value::Pipe(p), Value::Int(n)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Chunks(*n)), pos)
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
            Builtin::PipeEnumerate => match args.as_slice() {
                [Value::Pipe(p)] => {
                    self.alloc_values(1)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::Enumerate), pos)
                }
                _ => body_error("argument is not a pipe", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeEvalMap => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    self.pipe_stage(p.0.append(crate::value::PipeStage::EvalMap(f.clone())), pos)
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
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
            #[cfg(feature = "pipe")]
            Builtin::PipeFold => match args.as_slice() {
                [Value::Pipe(p), init, Value::Func(step)] => {
                    self.alloc_values(3)?;
                    Ok(Value::Io(crate::value::Io(Arc::new(
                        crate::value::IoVal::Pipe(crate::value::PipeTerminal::Fold {
                            pipe: p.0.clone(),
                            init: init.clone(),
                            step: step.clone(),
                        }),
                    ))))
                }
                _ => body_error(
                    "arguments are not a pipe, an initial value and a function",
                    pos,
                ),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeCollect => match args.as_slice() {
                [Value::Pipe(p)] => {
                    self.alloc_values(1)?;
                    Ok(Value::Io(crate::value::Io(Arc::new(
                        crate::value::IoVal::Pipe(crate::value::PipeTerminal::Collect(p.0.clone())),
                    ))))
                }
                _ => body_error("argument is not a pipe", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeFirst => match args.as_slice() {
                [Value::Pipe(p)] => {
                    self.alloc_values(1)?;
                    Ok(Value::Io(crate::value::Io(Arc::new(
                        crate::value::IoVal::Pipe(crate::value::PipeTerminal::First(p.0.clone())),
                    ))))
                }
                _ => body_error("argument is not a pipe", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeCount => match args.as_slice() {
                [Value::Pipe(p)] => {
                    self.alloc_values(1)?;
                    Ok(Value::Io(crate::value::Io(Arc::new(
                        crate::value::IoVal::Pipe(crate::value::PipeTerminal::Count(p.0.clone())),
                    ))))
                }
                _ => body_error("argument is not a pipe", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeForEach => match args.as_slice() {
                [Value::Pipe(p), Value::Func(action)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Io(crate::value::Io(Arc::new(
                        crate::value::IoVal::Pipe(crate::value::PipeTerminal::ForEach {
                            pipe: p.0.clone(),
                            action: action.clone(),
                        }),
                    ))))
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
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
        let Some(Value::Map(mut m)) = iter.next() else {
            unreachable!();
        };
        let unique = Arc::strong_count(&m) == 1;
        if unique {
            self.spend(pairs as u64)?;
        } else {
            let max_len = m.len().saturating_add(pairs);
            self.spend(max_len as u64)?;
            self.alloc_values(max_len.saturating_mul(2))?;
        }
        let out = Arc::make_mut(&mut m);
        while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
            let Some(key) = k.key() else {
                return body_error("map key is not a scalar", pos);
            };
            if unique && !out.contains_key(&key) {
                self.alloc_values(2)?;
            }
            out.insert(key, v);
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
        let Some(Value::Map(mut m)) = iter.next() else {
            unreachable!();
        };
        if Arc::strong_count(&m) == 1 {
            self.spend(keys_len as u64)?;
        } else {
            self.spend(m.len().saturating_add(keys_len) as u64)?;
            self.alloc_values(m.len().saturating_mul(2))?;
        }
        let out = Arc::make_mut(&mut m);
        for k in iter {
            let Some(key) = k.key() else {
                return body_error("map key is not a scalar", pos);
            };
            out.remove(&key);
        }
        Ok(Value::Map(m))
    }

    pub(crate) fn insert_updated_map(
        &mut self,
        mut map: Arc<BTreeMap<Key, Value>>,
        key: Key,
        val: Value,
    ) -> Result<Value, Stop> {
        let present = map.contains_key(&key);
        if Arc::strong_count(&map) == 1 {
            self.spend(1)?;
            if !present {
                self.alloc_values(2)?;
            }
        } else {
            let new_len = if present {
                map.len()
            } else {
                map.len().saturating_add(1)
            };
            self.spend(new_len as u64)?;
            self.alloc_values(new_len.saturating_mul(2))?;
        }
        Arc::make_mut(&mut map).insert(key, val);
        Ok(Value::Map(map))
    }

    fn update_map(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Map(_), _, _]) {
            return body_error("arguments are not a map, a key and a function", pos);
        }
        let mut iter = args.into_iter();
        let (Some(Value::Map(m)), Some(key_val), Some(f)) = (iter.next(), iter.next(), iter.next())
        else {
            unreachable!();
        };
        let Some(key) = key_val.key() else {
            return body_error("map key is not a scalar", pos);
        };
        let Some(current) = m.get(&key).cloned() else {
            return Ok(Value::Map(m));
        };
        self.spend(1)?;
        let next = self.apply(&f, vec![current], pos)?;
        self.insert_updated_map(m, key, next)
    }

    fn update_or_map(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Map(_), _, _, _]) {
            return body_error(
                "arguments are not a map, a key, a default and a function",
                pos,
            );
        }
        let mut iter = args.into_iter();
        let (Some(Value::Map(m)), Some(key_val), Some(default), Some(f)) =
            (iter.next(), iter.next(), iter.next(), iter.next())
        else {
            unreachable!();
        };
        let Some(key) = key_val.key() else {
            return body_error("map key is not a scalar", pos);
        };
        let current = m.get(&key).cloned().unwrap_or(default);
        self.spend(1)?;
        let next = self.apply(&f, vec![current], pos)?;
        self.insert_updated_map(m, key, next)
    }

    fn merge_maps(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if args.len() < 2 {
            return body_error("arguments are not two or more maps", pos);
        }
        let mut first_len = 0usize;
        let mut rest_total = 0usize;
        for (idx, arg) in args.iter().enumerate() {
            let Value::Map(m) = arg else {
                return body_error("arguments are not two or more maps", pos);
            };
            if idx == 0 {
                first_len = m.len();
            } else {
                rest_total = rest_total.saturating_add(m.len());
            }
        }
        let mut iter = args.into_iter();
        let Some(Value::Map(mut first)) = iter.next() else {
            unreachable!();
        };
        if Arc::strong_count(&first) == 1 {
            self.spend(rest_total.max(1) as u64)?;
            self.alloc_values(rest_total.saturating_mul(2))?;
        } else {
            let total = first_len.saturating_add(rest_total);
            self.spend(total as u64)?;
            self.alloc_values(total.saturating_mul(2))?;
        }
        let out = Arc::make_mut(&mut first);
        for arg in iter {
            let Value::Map(m) = arg else {
                unreachable!();
            };
            match Arc::try_unwrap(m) {
                Ok(owned) => out.extend(owned),
                Err(shared) => {
                    for (k, v) in shared.iter() {
                        out.insert(k.clone(), v.clone());
                    }
                }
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
        let mut out = BTreeMap::new();
        for item in l.as_slice() {
            let Value::Tuple(pair) = item else {
                return body_error("list element is not a 2-tuple", pos);
            };
            if pair.len() != 2 {
                return body_error("list element is not a 2-tuple", pos);
            }
            let Some(key) = pair[0].key() else {
                return body_error("map key is not a scalar", pos);
            };
            out.insert(key, pair[1].clone());
        }
        Ok(Value::Map(Arc::new(out)))
    }

    fn set_conj(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Set(_), _]) {
            return body_error("arguments are not a set and a member", pos);
        }
        let mut iter = args.into_iter();
        let (Some(Value::Set(mut s)), Some(member)) = (iter.next(), iter.next()) else {
            unreachable!();
        };
        let Some(key) = member.key() else {
            return body_error("set member is not a scalar", pos);
        };
        let present = s.contains(&key);
        if Arc::strong_count(&s) == 1 {
            self.spend(1)?;
            if !present {
                self.alloc_values(1)?;
            }
        } else {
            let new_len = if present {
                s.len()
            } else {
                s.len().saturating_add(1)
            };
            self.spend(new_len as u64)?;
            self.alloc_values(new_len)?;
        }
        Arc::make_mut(&mut s).insert(key);
        Ok(Value::Set(s))
    }

    fn set_disj(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Set(_), _]) {
            return body_error("arguments are not a set and a member", pos);
        }
        let mut iter = args.into_iter();
        let (Some(Value::Set(mut s)), Some(member)) = (iter.next(), iter.next()) else {
            unreachable!();
        };
        let Some(key) = member.key() else {
            return body_error("set member is not a scalar", pos);
        };
        if Arc::strong_count(&s) == 1 {
            self.spend(1)?;
        } else {
            self.spend(s.len().saturating_add(1) as u64)?;
            self.alloc_values(s.len())?;
        }
        Arc::make_mut(&mut s).remove(&key);
        Ok(Value::Set(s))
    }

    fn set_union(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Set(_), Value::Set(_)]) {
            return body_error("arguments are not two sets", pos);
        }
        let mut iter = args.into_iter();
        let (Some(Value::Set(mut a)), Some(Value::Set(b))) = (iter.next(), iter.next()) else {
            unreachable!();
        };
        if Arc::strong_count(&a) == 1 {
            self.spend(b.len().max(1) as u64)?;
            self.alloc_values(b.len())?;
            let out = Arc::make_mut(&mut a);
            match Arc::try_unwrap(b) {
                Ok(owned) => out.extend(owned),
                Err(shared) => out.extend(shared.iter().cloned()),
            }
            Ok(Value::Set(a))
        } else {
            let total = a.len().saturating_add(b.len());
            self.spend(total as u64)?;
            self.alloc_values(total)?;
            let out: BTreeSet<Key> = a.union(&b).cloned().collect();
            Ok(Value::Set(Arc::new(out)))
        }
    }

    fn set_intersection(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Set(_), Value::Set(_)]) {
            return body_error("arguments are not two sets", pos);
        }
        let mut iter = args.into_iter();
        let (Some(Value::Set(mut a)), Some(Value::Set(mut b))) = (iter.next(), iter.next()) else {
            unreachable!();
        };
        if Arc::strong_count(&a) == 1 {
            self.spend(a.len().max(1) as u64)?;
            Arc::make_mut(&mut a).retain(|k| b.contains(k));
            Ok(Value::Set(a))
        } else if Arc::strong_count(&b) == 1 {
            self.spend(b.len().max(1) as u64)?;
            Arc::make_mut(&mut b).retain(|k| a.contains(k));
            Ok(Value::Set(b))
        } else {
            self.spend(a.len().saturating_add(b.len()) as u64)?;
            self.alloc_values(a.len().min(b.len()))?;
            let out: BTreeSet<Key> = a.intersection(&b).cloned().collect();
            Ok(Value::Set(Arc::new(out)))
        }
    }

    fn set_difference(&mut self, args: Vec<Value>, pos: Pos) -> Result<Value, Stop> {
        if !matches!(args.as_slice(), [Value::Set(_), Value::Set(_)]) {
            return body_error("arguments are not two sets", pos);
        }
        let mut iter = args.into_iter();
        let (Some(Value::Set(mut a)), Some(Value::Set(b))) = (iter.next(), iter.next()) else {
            unreachable!();
        };
        if Arc::strong_count(&a) == 1 {
            self.spend(b.len().max(1) as u64)?;
            let out = Arc::make_mut(&mut a);
            for k in b.iter() {
                out.remove(k);
            }
            Ok(Value::Set(a))
        } else {
            self.spend(a.len().saturating_add(b.len()) as u64)?;
            self.alloc_values(a.len())?;
            let out: BTreeSet<Key> = a.difference(&b).cloned().collect();
            Ok(Value::Set(Arc::new(out)))
        }
    }

    fn set_from_list(&mut self, args: &[Value], pos: Pos) -> Result<Value, Stop> {
        let [Value::List(l)] = args else {
            return body_error("argument is not a list", pos);
        };
        self.spend(l.len() as u64)?;
        self.alloc_values(l.len())?;
        let mut out = BTreeSet::new();
        for item in l.as_slice() {
            let Some(key) = item.key() else {
                return body_error("set member is not a scalar", pos);
            };
            out.insert(key);
        }
        Ok(Value::Set(Arc::new(out)))
    }
}
