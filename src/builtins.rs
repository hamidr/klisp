use crate::ast::Pos;
use crate::eval::{body_error, Machine, Stop};
use crate::value::Value;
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
    Contains,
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
    ("contains", Builtin::Contains),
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
    pub(crate) fn builtin(
        &mut self,
        b: Builtin,
        args: Vec<Value>,
        pos: Pos,
    ) -> Result<Value, Stop> {
        match b {
            Builtin::Add | Builtin::Sub | Builtin::Mul | Builtin::Div | Builtin::Rem => {
                arithmetic(b, &args, pos)
            }
            Builtin::Lt | Builtin::Gt | Builtin::Le | Builtin::Ge => {
                let ord = args[0].compare(&args[1]);
                let Some(ord) = ord else {
                    return body_error("values are not comparable", pos);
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
            Builtin::Not => match args.as_slice() {
                [Value::Bool(x)] => Ok(Value::Bool(!x)),
                _ => body_error("argument is not a bool", pos),
            },
            Builtin::Chars => match args.as_slice() {
                [Value::Text(s)] => {
                    let count = s.chars().count();
                    self.spend(count as u64)?;
                    self.alloc_values(count)?;
                    Ok(Value::list(s.chars().map(Value::Char).collect()))
                }
                _ => body_error("argument is not text", pos),
            },
            Builtin::Str => self.str_of(&args, pos),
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
            Builtin::Reverse => match args.as_slice() {
                [Value::List(l)] => {
                    self.spend(l.len() as u64)?;
                    self.alloc_values(l.len())?;
                    Ok(Value::list(l.as_slice().iter().rev().cloned().collect()))
                }
                _ => body_error("argument is not a list", pos),
            },
            Builtin::Car => match args.as_slice() {
                [Value::List(l)] => match l.head() {
                    Some(v) => {
                        self.alloc_values(1)?;
                        Ok(Value::some(v.clone()))
                    }
                    None => Ok(Value::nil()),
                },
                _ => body_error("argument is not a list", pos),
            },
            Builtin::Cdr => match args.as_slice() {
                [Value::List(l)] => Ok(Value::List(l.tail())),
                _ => body_error("argument is not a list", pos),
            },
            Builtin::Cons => match args.as_slice() {
                [head, Value::List(l)] => {
                    self.spend(l.len() as u64 + 1)?;
                    self.alloc_values(l.len() + 1)?;
                    let mut out = Vec::with_capacity(l.len() + 1);
                    out.push(head.clone());
                    out.extend_from_slice(l.as_slice());
                    Ok(Value::list(out))
                }
                _ => body_error("arguments are not an element and a list", pos),
            },
            Builtin::Some => {
                self.alloc_values(1)?;
                Ok(Value::some(args[0].clone()))
            }
            Builtin::IsNil => Ok(Value::Bool(matches!(args[0], Value::Option(None)))),
            Builtin::ToFloat => match args.as_slice() {
                [Value::Int(n)] => Ok(Value::Float(*n as f64)),
                _ => body_error("argument is not an int", pos),
            },
            Builtin::GetOr => match args.as_slice() {
                [Value::Map(m), key, default] => {
                    let Some(key) = key.key() else {
                        return body_error("map key is not a scalar", pos);
                    };
                    Ok(m.get(&key).cloned().unwrap_or_else(|| default.clone()))
                }
                _ => body_error("arguments are not a map, a key and a default", pos),
            },
            Builtin::Contains => match args.as_slice() {
                [Value::Set(s), member] => {
                    let Some(key) = member.key() else {
                        return body_error("set member is not a scalar", pos);
                    };
                    Ok(Value::Bool(s.contains(&key)))
                }
                _ => body_error("arguments are not a set and a member", pos),
            },
            Builtin::Fst => match args.as_slice() {
                [Value::Tuple(items)] if items.len() == 2 => Ok(items[0].clone()),
                _ => body_error("argument is not a 2-tuple", pos),
            },
            Builtin::Snd => match args.as_slice() {
                [Value::Tuple(items)] if items.len() == 2 => Ok(items[1].clone()),
                _ => body_error("argument is not a 2-tuple", pos),
            },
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
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::FromList(l.clone()),
                    ))))
                }
                _ => body_error("argument is not a list", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeEmpty => {
                self.alloc_values(1)?;
                Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                    crate::value::PipeVal::Empty,
                ))))
            }
            #[cfg(feature = "pipe")]
            Builtin::PipeOnce => match args.as_slice() {
                [v] => {
                    self.alloc_values(1)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Once(v.clone()),
                    ))))
                }
                _ => body_error("expected 1 argument", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeIterate => match args.as_slice() {
                [init, Value::Func(step)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Iterate {
                            init: init.clone(),
                            step: step.clone(),
                        },
                    ))))
                }
                _ => body_error("arguments are not a seed and a step function", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeUnfold => match args.as_slice() {
                [seed, Value::Func(step)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Unfold {
                            seed: seed.clone(),
                            step: step.clone(),
                        },
                    ))))
                }
                _ => body_error("arguments are not a seed and a step function", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeMap => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Map(p.0.clone(), f.clone()),
                    ))))
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeFilter => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Filter(p.0.clone(), f.clone()),
                    ))))
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeFilterMap => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::FilterMap(p.0.clone(), f.clone()),
                    ))))
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeFlatMap => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::FlatMap(p.0.clone(), f.clone()),
                    ))))
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeScan => match args.as_slice() {
                [Value::Pipe(p), init, Value::Func(step)] => {
                    self.alloc_values(3)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Scan {
                            upstream: p.0.clone(),
                            init: init.clone(),
                            step: step.clone(),
                        },
                    ))))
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
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Take(p.0.clone(), *n),
                    ))))
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeDrop => match args.as_slice() {
                [Value::Pipe(p), Value::Int(n)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Drop(p.0.clone(), *n),
                    ))))
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeTakeWhile => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::TakeWhile(p.0.clone(), f.clone()),
                    ))))
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeChunks => match args.as_slice() {
                [Value::Pipe(p), Value::Int(n)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Chunks(p.0.clone(), *n),
                    ))))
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
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Merge(pipes),
                    ))))
                }
                _ => body_error("argument is not a list of pipes", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeZip => match args.as_slice() {
                [Value::Pipe(a), Value::Pipe(b)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Zip(a.0.clone(), b.0.clone()),
                    ))))
                }
                _ => body_error("arguments are not two pipes", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeEnumerate => match args.as_slice() {
                [Value::Pipe(p)] => {
                    self.alloc_values(1)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Enumerate(p.0.clone()),
                    ))))
                }
                _ => body_error("argument is not a pipe", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeEvalMap => match args.as_slice() {
                [Value::Pipe(p), Value::Func(f)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::EvalMap(p.0.clone(), f.clone()),
                    ))))
                }
                _ => body_error("arguments are not a pipe and a function", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeChunksTimeout => match args.as_slice() {
                [Value::Pipe(p), Value::Int(size), Value::Int(timeout_ms)] => {
                    self.alloc_values(3)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::ChunksTimeout {
                            upstream: p.0.clone(),
                            size: *size,
                            timeout_ms: *timeout_ms,
                        },
                    ))))
                }
                _ => body_error("arguments are not a pipe and two ints", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeThrottle => match args.as_slice() {
                [Value::Pipe(p), Value::Int(ms)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Throttle {
                            upstream: p.0.clone(),
                            ms: *ms,
                        },
                    ))))
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeDebounce => match args.as_slice() {
                [Value::Pipe(p), Value::Int(ms)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Debounce {
                            upstream: p.0.clone(),
                            ms: *ms,
                        },
                    ))))
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeTimeout => match args.as_slice() {
                [Value::Pipe(p), Value::Int(ms)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::Timeout {
                            upstream: p.0.clone(),
                            ms: *ms,
                        },
                    ))))
                }
                _ => body_error("arguments are not a pipe and an int", pos),
            },
            #[cfg(feature = "pipe")]
            Builtin::PipeDelayBy => match args.as_slice() {
                [Value::Pipe(p), Value::Int(ms)] => {
                    self.alloc_values(2)?;
                    Ok(Value::Pipe(crate::value::Pipe(Arc::new(
                        crate::value::PipeVal::DelayBy {
                            upstream: p.0.clone(),
                            ms: *ms,
                        },
                    ))))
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
}
