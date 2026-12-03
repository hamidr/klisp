use crate::ast::Lambda;
use crate::diag::Diagnostic;
use crate::typer::Inferred;
use crate::types::Type;
use crate::value::{Key, Value};
use std::collections::BTreeMap;
use std::fmt;
#[cfg(feature = "io")]
use std::sync::Arc;

/// Boundary scalar types allowed as map keys or set elements (`int`, `bool`, `text`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyType {
    Int,
    Bool,
    Text,
}

impl KeyType {
    /// Returns the klisp key type name (`"int"`, `"bool"`, or `"text"`).
    pub fn name(self) -> &'static str {
        match self {
            KeyType::Int => "int",
            KeyType::Bool => "bool",
            KeyType::Text => "text",
        }
    }

    #[cfg(feature = "io")]
    pub(crate) fn to_type(self) -> Type {
        match self {
            KeyType::Int => Type::Int,
            KeyType::Bool => Type::Bool,
            KeyType::Text => Type::Text,
        }
    }

    pub(crate) fn from_type(t: &Type) -> Result<KeyType, BoundaryReject> {
        match t {
            Type::Int => Ok(KeyType::Int),
            Type::Bool => Ok(KeyType::Bool),
            Type::Text => Ok(KeyType::Text),
            Type::Var(_) => Err(BoundaryReject::Open),
            _ => Err(BoundaryReject::Unsupported),
        }
    }

    /// Returns whether `key` conforms to this key type.
    pub fn matches_key(self, key: &Key) -> bool {
        matches!(
            (self, key),
            (KeyType::Int, Key::Int(_))
                | (KeyType::Bool, Key::Bool(_))
                | (KeyType::Text, Key::Text(_))
        )
    }
}

impl fmt::Display for KeyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Types permitted at the host function boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoundaryType {
    Int,
    Float,
    Bool,
    Text,
    Unit,
    Option(Box<BoundaryType>),
    List(Box<BoundaryType>),
    Tuple(Vec<BoundaryType>),
    Map(KeyType, Box<BoundaryType>),
    Set(KeyType),
    /// Closed structural record with deterministic sorted field names.
    Record(BTreeMap<String, BoundaryType>),
    #[cfg(feature = "pipe")]
    Pipe(Box<BoundaryType>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundaryReject {
    Open,
    Unsupported,
}

impl BoundaryType {
    /// Builds an optional boundary type `(option inner)`.
    pub fn option(inner: BoundaryType) -> Self {
        BoundaryType::Option(Box::new(inner))
    }

    /// Builds a homogeneous list boundary type `(list elem)`.
    pub fn list(elem: BoundaryType) -> Self {
        BoundaryType::List(Box::new(elem))
    }

    /// Builds a fixed-arity tuple boundary type `(tuple items...)`.
    pub fn tuple(items: Vec<BoundaryType>) -> Self {
        BoundaryType::Tuple(items)
    }

    /// Builds a map boundary type `(map key val)`.
    pub fn map(key: KeyType, val: BoundaryType) -> Self {
        BoundaryType::Map(key, Box::new(val))
    }

    /// Builds a set boundary type `(set elem)`.
    pub fn set(elem: KeyType) -> Self {
        BoundaryType::Set(elem)
    }

    /// Builds a closed structural record boundary type from field names and types.
    pub fn record(fields: BTreeMap<String, BoundaryType>) -> Self {
        BoundaryType::Record(fields)
    }

    /// Builds a stream pipeline boundary type `(pipe elem)`.
    #[cfg(feature = "pipe")]
    pub fn pipe(elem: BoundaryType) -> Self {
        BoundaryType::Pipe(Box::new(elem))
    }

    /// Returns the formatted klisp type name for this boundary type.
    pub fn name(&self) -> String {
        self.to_string()
    }

    /// Returns `true` if this boundary type is or contains a `(pipe T)` type.
    pub fn contains_pipe(&self) -> bool {
        match self {
            BoundaryType::Int
            | BoundaryType::Float
            | BoundaryType::Bool
            | BoundaryType::Text
            | BoundaryType::Unit
            | BoundaryType::Set(_) => false,
            BoundaryType::Option(inner)
            | BoundaryType::List(inner)
            | BoundaryType::Map(_, inner) => inner.contains_pipe(),
            BoundaryType::Tuple(items) => items.iter().any(BoundaryType::contains_pipe),
            BoundaryType::Record(fields) => fields.values().any(BoundaryType::contains_pipe),
            #[cfg(feature = "pipe")]
            BoundaryType::Pipe(_) => true,
        }
    }

    /// Returns whether runtime value `v` conforms to this boundary type.
    pub fn matches_value(&self, v: &Value) -> bool {
        match (self, v) {
            (BoundaryType::Int, Value::Int(_))
            | (BoundaryType::Float, Value::Float(_))
            | (BoundaryType::Bool, Value::Bool(_))
            | (BoundaryType::Text, Value::Text(_))
            | (BoundaryType::Unit, Value::Unit) => true,
            (BoundaryType::Option(_), Value::Option(None)) => true,
            (BoundaryType::Option(inner), Value::Option(Some(val))) => inner.matches_value(val),
            (BoundaryType::List(elem), Value::List(list)) => {
                list.as_slice().iter().all(|item| elem.matches_value(item))
            }
            (BoundaryType::Tuple(tys), Value::Tuple(vals)) => {
                tys.len() >= 2
                    && tys.len() == vals.len()
                    && tys
                        .iter()
                        .zip(vals.iter())
                        .all(|(t, val)| t.matches_value(val))
            }
            (BoundaryType::Map(kty, vty), Value::Map(map)) => map
                .iter()
                .all(|(k, val)| kty.matches_key(k) && vty.matches_value(val)),
            (BoundaryType::Set(kty), Value::Set(set)) => set.iter().all(|k| kty.matches_key(k)),
            (BoundaryType::Record(field_tys), Value::Record(rec)) => {
                !field_tys.is_empty()
                    && field_tys.len() == rec.len()
                    && field_tys
                        .iter()
                        .all(|(k, ty)| rec.get(k.as_str()).is_some_and(|val| ty.matches_value(val)))
            }
            #[cfg(feature = "pipe")]
            (BoundaryType::Pipe(_), Value::Pipe(_)) => true,
            _ => false,
        }
    }

    #[cfg(feature = "io")]
    pub(crate) fn to_type(&self) -> Type {
        match self {
            BoundaryType::Int => Type::Int,
            BoundaryType::Float => Type::Float,
            BoundaryType::Bool => Type::Bool,
            BoundaryType::Text => Type::Text,
            BoundaryType::Unit => Type::Unit,
            BoundaryType::Option(inner) => Type::Option(Box::new(inner.to_type())),
            BoundaryType::List(elem) => Type::List(Box::new(elem.to_type())),
            BoundaryType::Tuple(items) => {
                Type::Tuple(items.iter().map(BoundaryType::to_type).collect())
            }
            BoundaryType::Map(k, v) => Type::Map(Box::new(k.to_type()), Box::new(v.to_type())),
            BoundaryType::Set(k) => Type::Set(Box::new(k.to_type())),
            BoundaryType::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|(k, v)| (Arc::from(k.as_str()), v.to_type()))
                    .collect(),
                None,
            ),
            #[cfg(feature = "pipe")]
            BoundaryType::Pipe(elem) => Type::Pipe(Box::new(elem.to_type())),
        }
    }

    fn from_type(t: &Type) -> Result<BoundaryType, BoundaryReject> {
        match t {
            Type::Int => Ok(BoundaryType::Int),
            Type::Float => Ok(BoundaryType::Float),
            Type::Bool => Ok(BoundaryType::Bool),
            Type::Text => Ok(BoundaryType::Text),
            Type::Unit => Ok(BoundaryType::Unit),
            Type::Option(inner) => Ok(BoundaryType::option(Self::from_type(inner)?)),
            Type::List(elem) => Ok(BoundaryType::list(Self::from_type(elem)?)),
            Type::Tuple(items) => {
                if items.len() < 2 {
                    return Err(BoundaryReject::Unsupported);
                }
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(Self::from_type(item)?);
                }
                Ok(BoundaryType::tuple(out))
            }
            Type::Map(k, v) => Ok(BoundaryType::map(
                KeyType::from_type(k)?,
                Self::from_type(v)?,
            )),
            Type::Set(k) => Ok(BoundaryType::set(KeyType::from_type(k)?)),
            Type::Record(fields, tail) => {
                if tail.is_some() {
                    return Err(BoundaryReject::Open);
                }
                if fields.is_empty() {
                    return Err(BoundaryReject::Unsupported);
                }
                let mut out = BTreeMap::new();
                for (k, v) in fields {
                    out.insert(k.to_string(), Self::from_type(v)?);
                }
                Ok(BoundaryType::record(out))
            }
            #[cfg(feature = "pipe")]
            Type::Pipe(elem) => Ok(BoundaryType::pipe(Self::from_type(elem)?)),
            Type::Var(_) => Err(BoundaryReject::Open),
            _ => Err(BoundaryReject::Unsupported),
        }
    }
}

impl fmt::Display for BoundaryType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BoundaryType::Int => f.write_str("int"),
            BoundaryType::Float => f.write_str("float"),
            BoundaryType::Bool => f.write_str("bool"),
            BoundaryType::Text => f.write_str("text"),
            BoundaryType::Unit => f.write_str("unit"),
            BoundaryType::Option(t) => write!(f, "(option {t})"),
            BoundaryType::List(t) => write!(f, "(list {t})"),
            BoundaryType::Tuple(ts) => {
                f.write_str("(tuple")?;
                for t in ts {
                    write!(f, " {t}")?;
                }
                f.write_str(")")
            }
            BoundaryType::Map(k, v) => write!(f, "(map {k} {v})"),
            BoundaryType::Set(k) => write!(f, "(set {k})"),
            BoundaryType::Record(fields) => {
                f.write_str("{")?;
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, ":{k} {v}")?;
                }
                f.write_str("}")
            }
            #[cfg(feature = "pipe")]
            BoundaryType::Pipe(t) => write!(f, "(pipe {t})"),
        }
    }
}

/// Inferred boundary parameter and return type signature of a [`crate::CompiledFn`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub params: Vec<BoundaryType>,
    pub ret: BoundaryType,
    pub ret_optional: bool,
    #[cfg(feature = "io")]
    pub ret_io: bool,
}

impl Signature {
    /// Formats the parameter list as `(t1, t2, ...)`.
    pub fn params_text(&self) -> String {
        let names: Vec<String> = self.params.iter().map(ToString::to_string).collect();
        format!("({})", names.join(", "))
    }

    /// Formats the return type (`T`, `T?`, `(io T)`, or `(io T?)`).
    pub fn ret_text(&self) -> String {
        let base = if self.ret_optional {
            format!("{}?", self.ret)
        } else {
            self.ret.to_string()
        };
        #[cfg(feature = "io")]
        if self.ret_io {
            return format!("(io {base})");
        }
        base
    }

    /// Returns `true` if any parameter or the return type is or contains `(pipe T)`.
    pub fn has_pipe(&self) -> bool {
        self.params.iter().any(BoundaryType::contains_pipe) || self.ret.contains_pipe()
    }
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -> {}", self.params_text(), self.ret_text())
    }
}

const OPEN_HINT: &str = "use it in the body or add a hint such as ^int";

pub(crate) fn from_inferred(inferred: &Inferred, lambda: &Lambda) -> Result<Signature, Diagnostic> {
    let mut params = Vec::with_capacity(inferred.params.len());
    for (ty, param) in inferred.params.iter().zip(&lambda.params) {
        match BoundaryType::from_type(ty) {
            Ok(k) => params.push(k),
            Err(BoundaryReject::Open) => {
                return Err(Diagnostic::new(
                    format!("parameter `{}` has an open type; {OPEN_HINT}", param.name),
                    param.pos,
                ))
            }
            Err(BoundaryReject::Unsupported) => {
                return Err(Diagnostic::new(
                    format!(
                        "parameter `{}` has type {ty}, which is not a boundary type",
                        param.name
                    ),
                    param.pos,
                ))
            }
        }
    }
    let pos = lambda.body.pos;
    #[cfg(feature = "io")]
    let (ret_ty, ret_io) = match &inferred.ret {
        Type::Io(inner) => {
            if lambda.ret_hint != Some(crate::ast::Hint::Io) {
                return Err(Diagnostic::new(
                    format!(
                        "the result has type {}, which is not a boundary type; add a ^(io _) return hint for IO functions",
                        inferred.ret
                    ),
                    pos,
                ));
            }
            (inner.as_ref(), true)
        }
        other => (other, false),
    };
    #[cfg(not(feature = "io"))]
    let ret_ty = &inferred.ret;
    let (inner, ret_optional) = match ret_ty {
        Type::Option(inner) => (inner.as_ref(), true),
        other => (other, false),
    };
    match BoundaryType::from_type(inner) {
        Ok(ret) => Ok(Signature {
            params,
            ret,
            ret_optional,
            #[cfg(feature = "io")]
            ret_io,
        }),
        Err(BoundaryReject::Open) => Err(Diagnostic::new(
            format!("the result has an open type; {OPEN_HINT} or return a value"),
            pos,
        )),
        Err(BoundaryReject::Unsupported) => Err(Diagnostic::new(
            format!(
                "the result has type {}, which is not a boundary type",
                inferred.ret
            ),
            pos,
        )),
    }
}

#[cfg(test)]
mod tests {
    use crate::{declare, CallError, CompiledFn, Limits, Value, DEFAULT_FUEL};
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    #[test]
    fn given_closed_record_param_and_return_when_declared_then_signature_call_and_artifact_work() {
        let f = declare(
            "check_user",
            "(fn [^{:age int :name text} u] {:adult (>= (:age u) 18) :label (:name u)})",
        )
        .expect("closed record boundary should declare");
        assert_eq!(
            f.signature().to_string(),
            "({:age int :name text}) -> {:adult bool :label text}"
        );

        let mut input = BTreeMap::new();
        input.insert(Arc::from("age"), Value::Int(21));
        input.insert(Arc::from("name"), Value::text("ada"));
        let out = f
            .call(&[Value::record(input)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .expect("call with closed record should succeed");
        let mut expected = BTreeMap::new();
        expected.insert(Arc::from("adult"), Value::Bool(true));
        expected.insert(Arc::from("label"), Value::text("ada"));
        assert_eq!(out, Value::record(expected));

        let restored = CompiledFn::from_artifact_text(&f.to_artifact_text())
            .expect("record signature artifact should round-trip");
        assert_eq!(restored.signature(), f.signature());
    }

    #[test]
    fn given_list_param_and_return_when_declared_then_signature_call_and_artifact_work() {
        let f = declare("inc_all", "(fn [xs] (map (fn [x] (+ x 1)) xs))")
            .expect("list boundary should declare");
        assert_eq!(f.signature().to_string(), "((list int)) -> (list int)");

        let out = f
            .call(
                &[Value::list(vec![Value::Int(1), Value::Int(2)])],
                &Limits::unbounded(DEFAULT_FUEL),
            )
            .result
            .expect("call with list should succeed");
        assert_eq!(out, Value::list(vec![Value::Int(2), Value::Int(3)]));

        let restored = CompiledFn::from_artifact_text(&f.to_artifact_text())
            .expect("list signature artifact should round-trip");
        assert_eq!(restored.signature(), f.signature());
    }

    #[test]
    fn given_concrete_tuple_param_and_return_when_declared_then_signature_call_and_artifact_work() {
        let f = declare("swap_inc", r#"(fn [p] [(str (snd p) "!") (+ (fst p) 1)])"#)
            .expect("concrete tuple boundary should declare");
        assert_eq!(
            f.signature().to_string(),
            "((tuple int text)) -> (tuple text int)"
        );

        let out = f
            .call(
                &[Value::tuple(vec![Value::Int(4), Value::text("ok")])],
                &Limits::unbounded(DEFAULT_FUEL),
            )
            .result
            .expect("call with tuple should succeed");
        assert_eq!(out, Value::tuple(vec![Value::text("ok!"), Value::Int(5)]));

        let restored = CompiledFn::from_artifact_text(&f.to_artifact_text())
            .expect("tuple signature artifact should round-trip");
        assert_eq!(restored.signature(), f.signature());
    }

    #[test]
    fn given_map_and_set_params_and_returns_when_declared_then_signature_call_and_artifact_work() {
        let fm = declare(
            "bump_map",
            r#"(fn [m] (assoc m "total" (+ (get_or m "a" 0) 1)))"#,
        )
        .expect("map boundary should declare");
        assert_eq!(
            fm.signature().to_string(),
            "((map text int)) -> (map text int)"
        );
        let mut input_map = BTreeMap::new();
        input_map.insert(crate::Key::Text(Arc::from("a")), Value::Int(5));
        let out = fm
            .call(&[Value::map(input_map)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .expect("call with map should succeed");
        let mut expected_map = BTreeMap::new();
        expected_map.insert(crate::Key::Text(Arc::from("a")), Value::Int(5));
        expected_map.insert(crate::Key::Text(Arc::from("total")), Value::Int(6));
        assert_eq!(out, Value::map(expected_map));
        let restored = CompiledFn::from_artifact_text(&fm.to_artifact_text())
            .expect("map signature artifact should round-trip");
        assert_eq!(restored.signature(), fm.signature());

        let fs =
            declare("add_42", "(fn [s] (set/conj s 42))").expect("set boundary should declare");
        assert_eq!(fs.signature().to_string(), "((set int)) -> (set int)");
        let mut input_set = BTreeSet::new();
        input_set.insert(crate::Key::Int(1));
        let out = fs
            .call(&[Value::set(input_set)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .expect("call with set should succeed");
        let mut expected_set = BTreeSet::new();
        expected_set.insert(crate::Key::Int(1));
        expected_set.insert(crate::Key::Int(42));
        assert_eq!(out, Value::set(expected_set));
        let restored = CompiledFn::from_artifact_text(&fs.to_artifact_text())
            .expect("set signature artifact should round-trip");
        assert_eq!(restored.signature(), fs.signature());
    }

    #[test]
    fn given_wrong_structured_argument_when_called_then_arg_type_error_is_returned() {
        let f = declare("sum_list", "(fn [xs] (fold (fn [acc x] (+ acc x)) 0 xs))")
            .expect("list boundary should declare");
        let bad_list = Value::list(vec![Value::Int(1), Value::text("oops")]);
        let err = f
            .call(&[bad_list], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .expect_err("wrong element type must fail");
        assert!(
            matches!(err, CallError::ArgType { index: 0, .. }),
            "{err:?}"
        );
    }

    #[test]
    fn given_open_record_or_open_list_or_unsupported_type_when_declared_then_refused() {
        let open_rec = declare("f", "(fn [r] (+ (:age r) 1))").unwrap_err();
        assert!(
            open_rec.message.contains("open"),
            "expected open type error for open record, got: {}",
            open_rec.message
        );

        let open_list = declare("f", "(fn [] '())").unwrap_err();
        assert!(
            open_list.message.contains("open"),
            "expected open type error for empty list, got: {}",
            open_list.message
        );

        let char_list = declare("f", "(fn [s] (chars s))").unwrap_err();
        assert!(
            char_list.message.contains("not a boundary type"),
            "expected non-boundary error for (list char), got: {}",
            char_list.message
        );

        let fn_ret = declare("f", "(fn [x] (fn [y] (+ x y)))").unwrap_err();
        assert!(
            fn_ret.message.contains("not a boundary type"),
            "expected non-boundary error for function return, got: {}",
            fn_ret.message
        );
    }

    #[cfg(feature = "pipe")]
    #[test]
    fn given_pipe_param_and_return_when_declared_then_signature_and_artifact_work() {
        let f_stream = declare("inc_pipe", "(fn [s] (pipe/map s (fn [x] (+ x 1))))")
            .expect("pipe boundary should declare");
        assert_eq!(
            f_stream.signature().to_string(),
            "((pipe int)) -> (pipe int)"
        );
        assert!(!f_stream.signature().ret_io);
        assert!(f_stream.signature().has_pipe());
        let restored = CompiledFn::from_artifact_text(&f_stream.to_artifact_text())
            .expect("pipe signature artifact should round-trip");
        assert_eq!(restored.signature(), f_stream.signature());

        let f_agg = declare(
            "sum_pipe",
            "(fn ^(io _) [s] (! (pipe/fold s 0 (fn [acc x] (+ acc x)))))",
        )
        .expect("pipe -> io boundary should declare");
        assert_eq!(f_agg.signature().to_string(), "((pipe int)) -> (io int)");
        assert!(f_agg.signature().ret_io);
        assert!(f_agg.signature().has_pipe());
        let restored_agg = CompiledFn::from_artifact_text(&f_agg.to_artifact_text())
            .expect("pipe -> io signature artifact should round-trip");
        assert_eq!(restored_agg.signature(), f_agg.signature());
    }
}
