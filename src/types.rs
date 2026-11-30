use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Type {
    Var(u32),
    Int,
    Float,
    Bool,
    Text,
    Char,
    List(Box<Type>),
    Map(Box<Type>, Box<Type>),
    Set(Box<Type>),
    Tuple(Vec<Type>),
    Option(Box<Type>),
    #[cfg(feature = "io")]
    Io(Box<Type>),
    #[cfg(feature = "pipe")]
    Pipe(Box<Type>),
    Fn(Vec<Type>, Box<Type>),
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Var(_) => f.write_str("_"),
            Type::Int => f.write_str("int"),
            Type::Float => f.write_str("float"),
            Type::Bool => f.write_str("bool"),
            Type::Text => f.write_str("text"),
            Type::Char => f.write_str("char"),
            Type::List(t) => write!(f, "(list {t})"),
            Type::Map(k, v) => write!(f, "(map {k} {v})"),
            Type::Set(t) => write!(f, "(set {t})"),
            Type::Tuple(ts) => {
                f.write_str("(tuple")?;
                for t in ts {
                    write!(f, " {t}")?;
                }
                f.write_str(")")
            }
            Type::Option(t) => write!(f, "(option {t})"),
            #[cfg(feature = "io")]
            Type::Io(t) => write!(f, "(io {t})"),
            #[cfg(feature = "pipe")]
            Type::Pipe(t) => write!(f, "(pipe {t})"),
            Type::Fn(args, ret) => {
                f.write_str("(fn (")?;
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{a}")?;
                }
                write!(f, ") {ret})")
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Infer {
    subst: Vec<Option<Type>>,
}

impl Infer {
    pub(crate) fn fresh(&mut self) -> Type {
        self.subst.push(None);
        Type::Var(u32::try_from(self.subst.len() - 1).unwrap_or(u32::MAX))
    }

    pub(crate) fn shallow(&self, t: &Type) -> Type {
        let mut cur = t.clone();
        while let Type::Var(id) = cur {
            match self.subst.get(id as usize).and_then(Option::as_ref) {
                Some(next) => cur = next.clone(),
                None => break,
            }
        }
        cur
    }

    pub(crate) fn resolve(&self, t: &Type) -> Type {
        match self.shallow(t) {
            Type::List(e) => Type::List(Box::new(self.resolve(&e))),
            Type::Map(k, v) => Type::Map(Box::new(self.resolve(&k)), Box::new(self.resolve(&v))),
            Type::Set(e) => Type::Set(Box::new(self.resolve(&e))),
            Type::Tuple(ts) => Type::Tuple(ts.iter().map(|e| self.resolve(e)).collect()),
            Type::Option(e) => Type::Option(Box::new(self.resolve(&e))),
            #[cfg(feature = "io")]
            Type::Io(e) => Type::Io(Box::new(self.resolve(&e))),
            #[cfg(feature = "pipe")]
            Type::Pipe(e) => Type::Pipe(Box::new(self.resolve(&e))),
            Type::Fn(args, ret) => Type::Fn(
                args.iter().map(|a| self.resolve(a)).collect(),
                Box::new(self.resolve(&ret)),
            ),
            other => other,
        }
    }

    fn occurs(&self, id: u32, t: &Type) -> bool {
        match self.shallow(t) {
            Type::Var(other) => other == id,
            Type::List(e) | Type::Set(e) | Type::Option(e) => self.occurs(id, &e),
            #[cfg(feature = "io")]
            Type::Io(e) => self.occurs(id, &e),
            #[cfg(feature = "pipe")]
            Type::Pipe(e) => self.occurs(id, &e),
            Type::Map(k, v) => self.occurs(id, &k) || self.occurs(id, &v),
            Type::Tuple(ts) => ts.iter().any(|e| self.occurs(id, e)),
            Type::Fn(args, ret) => args.iter().any(|a| self.occurs(id, a)) || self.occurs(id, &ret),
            _ => false,
        }
    }

    pub(crate) fn unify(&mut self, a: &Type, b: &Type) -> bool {
        let a = self.shallow(a);
        let b = self.shallow(b);
        match (&a, &b) {
            (Type::Var(x), Type::Var(y)) if x == y => true,
            (Type::Var(x), other) | (other, Type::Var(x)) => {
                if self.occurs(*x, other) {
                    return false;
                }
                self.subst[*x as usize] = Some(other.clone());
                true
            }
            (Type::Int, Type::Int)
            | (Type::Float, Type::Float)
            | (Type::Bool, Type::Bool)
            | (Type::Text, Type::Text)
            | (Type::Char, Type::Char) => true,
            (Type::List(x), Type::List(y))
            | (Type::Set(x), Type::Set(y))
            | (Type::Option(x), Type::Option(y)) => self.unify(x, y),
            #[cfg(feature = "io")]
            (Type::Io(x), Type::Io(y)) => self.unify(x, y),
            #[cfg(feature = "pipe")]
            (Type::Pipe(x), Type::Pipe(y)) => self.unify(x, y),
            (Type::Map(k1, v1), Type::Map(k2, v2)) => self.unify(k1, k2) && self.unify(v1, v2),
            (Type::Tuple(xs), Type::Tuple(ys)) => {
                xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| self.unify(x, y))
            }
            (Type::Fn(a1, r1), Type::Fn(a2, r2)) => {
                a1.len() == a2.len()
                    && a1.iter().zip(a2).all(|(x, y)| self.unify(x, y))
                    && self.unify(r1, r2)
            }
            _ => false,
        }
    }
}
