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
    /// Zero-payload `unit` type (`unit` literal, `^unit` hint).
    Unit,
    Option(Box<BoundaryType>),
    List(Box<BoundaryType>),
    Tuple(Vec<BoundaryType>),
    Map(KeyType, Box<BoundaryType>),
    Set(KeyType),
    /// Closed structural record with deterministic sorted field names.
    Record(BTreeMap<String, BoundaryType>),
    /// Open structural record with required fields (parameter position only).
    ///
    /// Formatted as `{:field type, ...}` (distinct from closed `{:field type}`).
    /// Allowed at top-level parameter positions and recursively inside `List`,
    /// `Option`, `Tuple`, and outer `OpenRecord` parameters; rejected in return
    /// position. Accepts any [`Value::Record`] containing all required fields
    /// plus extra boundary-valid fields (no closures, pipes, or IO handles).
    OpenRecord(BTreeMap<String, BoundaryType>),
    /// Nominal tagged union with sorted variant tags and optional payload types.
    ///
    /// Formatted by its nominal enum `name` (for example `Event`). Each variant
    /// carries either `None` (unit variant) or `Some(BoundaryType)` (single
    /// payload). [`BoundaryType::matches_value`] validates the enum name,
    /// variant tag, and payload presence/type. Variant values are also accepted
    /// as boundary-valid extra fields inside [`BoundaryType::OpenRecord`].
    Enum {
        name: String,
        variants: BTreeMap<String, Option<BoundaryType>>,
    },
    #[cfg(feature = "pipe")]
    Pipe(Box<BoundaryType>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Position {
    Param,
    Return,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundaryReject {
    Open,
    Unsupported,
}

fn is_boundary_key(key: &Key) -> bool {
    matches!(key, Key::Int(_) | Key::Bool(_) | Key::Text(_))
}

pub(crate) fn is_boundary_value(v: &Value) -> bool {
    match v {
        Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Text(_) | Value::Unit => true,
        Value::Option(None) => true,
        Value::Option(Some(inner)) => is_boundary_value(inner),
        Value::List(list) => list.as_slice().iter().all(is_boundary_value),
        Value::Tuple(vals) => vals.len() >= 2 && vals.iter().all(is_boundary_value),
        Value::Map(map) => map
            .iter()
            .all(|(k, val)| is_boundary_key(k) && is_boundary_value(val)),
        Value::Set(set) => set.iter().all(is_boundary_key),
        Value::Record(rec) => !rec.is_empty() && rec.values().all(is_boundary_value),
        Value::Variant(variant) => {
            !variant.enum_name.is_empty()
                && !variant.tag.is_empty()
                && variant.payload.as_ref().is_none_or(is_boundary_value)
        }
        Value::Char(_) | Value::Func(_) => false,
        #[cfg(feature = "io")]
        Value::Io(_) => false,
        #[cfg(feature = "pipe")]
        Value::Pipe(_) => false,
    }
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

    /// Builds an open structural record boundary type from required field names and types.
    ///
    /// # Example
    ///
    /// ```
    /// use klisp::{declare, BoundaryType, Limits, Value, DEFAULT_FUEL};
    /// use std::collections::BTreeMap;
    /// use std::sync::Arc;
    ///
    /// let mailto = declare("mailto", r#"(fn [ev] (str "mailto:" (:email ev)))"#).unwrap();
    /// assert_eq!(
    ///     mailto.signature().params,
    ///     vec![BoundaryType::open_record(BTreeMap::from([(
    ///         "email".to_string(),
    ///         BoundaryType::Text,
    ///     )]))],
    /// );
    /// assert_eq!(mailto.signature().to_string(), "({:email text, ...}) -> text");
    ///
    /// let ev = Value::record(BTreeMap::from([
    ///     (Arc::from("email"), Value::text("ada@example.test")),
    ///     (Arc::from("extra"), Value::Int(1)),
    /// ]));
    /// let out = mailto.call(&[ev], &Limits::unbounded(DEFAULT_FUEL));
    /// assert_eq!(out.result.unwrap(), Value::text("mailto:ada@example.test"));
    /// ```
    pub fn open_record(fields: BTreeMap<String, BoundaryType>) -> Self {
        BoundaryType::OpenRecord(fields)
    }

    /// Builds a nominal tagged union boundary type from its name and variant definitions.
    ///
    /// # Example
    ///
    /// ```
    /// use klisp::{BoundaryType, Value};
    /// use std::collections::BTreeMap;
    /// use std::sync::Arc;
    ///
    /// let event_ty = BoundaryType::enum_type(
    ///     "Event",
    ///     BTreeMap::from([
    ///         ("Pending".to_string(), None),
    ///         (
    ///             "Signup".to_string(),
    ///             Some(BoundaryType::record(BTreeMap::from([(
    ///                 "email".to_string(),
    ///                 BoundaryType::Text,
    ///             )]))),
    ///         ),
    ///     ]),
    /// );
    /// assert_eq!(event_ty.to_string(), "Event");
    ///
    /// let signup = Value::variant(
    ///     "Event",
    ///     "Signup",
    ///     Some(Value::record(BTreeMap::from([(
    ///         Arc::from("email"),
    ///         Value::text("ada@example.test"),
    ///     )]))),
    /// );
    /// assert!(event_ty.matches_value(&Value::variant("Event", "Pending", None)));
    /// assert!(event_ty.matches_value(&signup));
    /// assert!(!event_ty.matches_value(&Value::variant("Other", "Pending", None)));
    ///
    /// // Variants are also boundary-valid extra fields inside OpenRecord values.
    /// let open = BoundaryType::open_record(BTreeMap::from([(
    ///     "id".to_string(),
    ///     BoundaryType::Int,
    /// )]));
    /// let rec = Value::record(BTreeMap::from([
    ///     (Arc::from("id"), Value::Int(1)),
    ///     (Arc::from("event"), signup),
    /// ]));
    /// assert!(open.matches_value(&rec));
    /// ```
    pub fn enum_type(
        name: impl Into<String>,
        variants: BTreeMap<String, Option<BoundaryType>>,
    ) -> Self {
        BoundaryType::Enum {
            name: name.into(),
            variants,
        }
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
            BoundaryType::Record(fields) | BoundaryType::OpenRecord(fields) => {
                fields.values().any(BoundaryType::contains_pipe)
            }
            BoundaryType::Enum { variants, .. } => {
                variants.values().flatten().any(BoundaryType::contains_pipe)
            }
            #[cfg(feature = "pipe")]
            BoundaryType::Pipe(_) => true,
        }
    }

    pub(crate) fn contains_open_record(&self) -> bool {
        match self {
            BoundaryType::Int
            | BoundaryType::Float
            | BoundaryType::Bool
            | BoundaryType::Text
            | BoundaryType::Unit
            | BoundaryType::Set(_) => false,
            BoundaryType::Option(inner)
            | BoundaryType::List(inner)
            | BoundaryType::Map(_, inner) => inner.contains_open_record(),
            BoundaryType::Tuple(items) => items.iter().any(BoundaryType::contains_open_record),
            BoundaryType::Record(fields) => fields.values().any(BoundaryType::contains_open_record),
            BoundaryType::OpenRecord(_) => true,
            BoundaryType::Enum { variants, .. } => variants
                .values()
                .flatten()
                .any(BoundaryType::contains_open_record),
            #[cfg(feature = "pipe")]
            BoundaryType::Pipe(elem) => elem.contains_open_record(),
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
            (BoundaryType::OpenRecord(field_tys), Value::Record(rec)) => {
                !field_tys.is_empty()
                    && field_tys
                        .iter()
                        .all(|(k, ty)| rec.get(k.as_str()).is_some_and(|val| ty.matches_value(val)))
                    && rec
                        .iter()
                        .filter(|(k, _)| !field_tys.contains_key(k.as_ref()))
                        .all(|(_, val)| is_boundary_value(val))
            }
            (BoundaryType::Enum { name, variants }, Value::Variant(variant)) => {
                !variants.is_empty()
                    && name == variant.enum_name.as_ref()
                    && match (variants.get(variant.tag.as_ref()), &variant.payload) {
                        (Some(None), None) => true,
                        (Some(Some(expected)), Some(actual)) => expected.matches_value(actual),
                        _ => false,
                    }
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
            BoundaryType::Record(fields) | BoundaryType::OpenRecord(fields) => Type::Record(
                fields
                    .iter()
                    .map(|(k, v)| (Arc::from(k.as_str()), v.to_type()))
                    .collect(),
                None,
            ),
            BoundaryType::Enum { name, variants } => Type::Enum(
                Arc::from(name.as_str()),
                variants
                    .iter()
                    .map(|(tag, payload)| {
                        (
                            Arc::from(tag.as_str()),
                            payload.as_ref().map(BoundaryType::to_type),
                        )
                    })
                    .collect(),
            ),
            #[cfg(feature = "pipe")]
            BoundaryType::Pipe(elem) => Type::Pipe(Box::new(elem.to_type())),
        }
    }

    fn from_type(t: &Type, pos: Position) -> Result<BoundaryType, BoundaryReject> {
        match t {
            Type::Int => Ok(BoundaryType::Int),
            Type::Float => Ok(BoundaryType::Float),
            Type::Bool => Ok(BoundaryType::Bool),
            Type::Text => Ok(BoundaryType::Text),
            Type::Unit => Ok(BoundaryType::Unit),
            Type::Option(inner) => Ok(BoundaryType::option(Self::from_type(inner, pos)?)),
            Type::List(elem) => Ok(BoundaryType::list(Self::from_type(elem, pos)?)),
            Type::Tuple(items) => {
                if items.len() < 2 {
                    return Err(BoundaryReject::Unsupported);
                }
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(Self::from_type(item, pos)?);
                }
                Ok(BoundaryType::tuple(out))
            }
            Type::Map(k, v) => Ok(BoundaryType::map(
                KeyType::from_type(k)?,
                Self::from_type(v, pos)?,
            )),
            Type::Set(k) => Ok(BoundaryType::set(KeyType::from_type(k)?)),
            Type::Record(fields, tail) => {
                if tail.is_some() {
                    if pos == Position::Return || fields.is_empty() {
                        return Err(BoundaryReject::Open);
                    }
                    let mut out = BTreeMap::new();
                    for (k, v) in fields {
                        out.insert(k.to_string(), Self::from_type(v, pos)?);
                    }
                    return Ok(BoundaryType::open_record(out));
                }
                if fields.is_empty() {
                    return Err(BoundaryReject::Unsupported);
                }
                let mut out = BTreeMap::new();
                for (k, v) in fields {
                    out.insert(k.to_string(), Self::from_type(v, pos)?);
                }
                Ok(BoundaryType::record(out))
            }
            Type::Enum(name, variants) => {
                if variants.is_empty() {
                    return Err(BoundaryReject::Unsupported);
                }
                let mut out = BTreeMap::new();
                for (tag, payload) in variants {
                    let b_payload = match payload {
                        Some(ty) => {
                            let b = Self::from_type(ty, Position::Return)?;
                            if b.contains_pipe() {
                                return Err(BoundaryReject::Unsupported);
                            }
                            Some(b)
                        }
                        None => None,
                    };
                    out.insert(tag.to_string(), b_payload);
                }
                Ok(BoundaryType::Enum {
                    name: name.to_string(),
                    variants: out,
                })
            }
            #[cfg(feature = "pipe")]
            Type::Pipe(elem) => Ok(BoundaryType::pipe(Self::from_type(elem, pos)?)),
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
            BoundaryType::OpenRecord(fields) => {
                f.write_str("{")?;
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, ":{k} {v}")?;
                }
                if fields.is_empty() {
                    f.write_str("...")?;
                } else {
                    f.write_str(", ...")?;
                }
                f.write_str("}")
            }
            BoundaryType::Enum { name, .. } => f.write_str(name),
            #[cfg(feature = "pipe")]
            BoundaryType::Pipe(t) => write!(f, "(pipe {t})"),
        }
    }
}

/// Effect row carried by a [`Signature`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    /// Whether the function performs host IO commands.
    pub io: bool,
    /// Distinct boundary failure types the function may raise via `fail`,
    /// ordered canonically by formatted type name.
    pub fails: Vec<BoundaryType>,
}

impl Effects {
    /// Returns `true` when no effects are present (pure function).
    pub fn is_pure(&self) -> bool {
        !self.io && self.fails.is_empty()
    }
}

impl fmt::Display for Effects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_pure() {
            return Ok(());
        }
        let mut items: Vec<String> = Vec::with_capacity(usize::from(self.io) + self.fails.len());
        if self.io {
            items.push("io".to_string());
        }
        for ty in &self.fails {
            items.push(format!("fail {ty}"));
        }
        write!(f, "! {{{}}}", items.join(", "))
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
    pub effects: Effects,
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

    /// Formats the effect row (`""` when pure, or `"! {io, fail Err}"`).
    pub fn effects_text(&self) -> String {
        self.effects.to_string()
    }

    /// Returns `true` if any parameter or the return type is or contains `(pipe T)`.
    pub fn has_pipe(&self) -> bool {
        self.params.iter().any(BoundaryType::contains_pipe) || self.ret.contains_pipe()
    }
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -> {}", self.params_text(), self.ret_text())?;
        if !self.effects.is_pure() {
            write!(f, " {}", self.effects)?;
        }
        Ok(())
    }
}

const OPEN_HINT: &str = "use it in the body or add a hint such as ^int";

pub(crate) fn boundary_type_for_recover(ty: &Type) -> Result<BoundaryType, BoundaryReject> {
    let bt = BoundaryType::from_type(ty, Position::Return)?;
    if bt.contains_pipe() {
        return Err(BoundaryReject::Unsupported);
    }
    Ok(bt)
}

pub(crate) fn from_inferred(inferred: &Inferred, lambda: &Lambda) -> Result<Signature, Diagnostic> {
    let mut params = Vec::with_capacity(inferred.params.len());
    for (ty, param) in inferred.params.iter().zip(&lambda.params) {
        match BoundaryType::from_type(ty, Position::Param) {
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
            if !matches!(lambda.ret_hint, Some(crate::ast::Hint::Io(_))) {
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
    let mut fail_by_name: BTreeMap<String, BoundaryType> = BTreeMap::new();
    for ty in inferred.effects.canonical_fail_types() {
        match BoundaryType::from_type(&ty, Position::Return) {
            Ok(bt) if !bt.contains_pipe() => {
                fail_by_name.entry(bt.to_string()).or_insert(bt);
            }
            Ok(_) | Err(BoundaryReject::Unsupported) => {
                return Err(Diagnostic::new(
                    format!("failure type `{ty}` is not a boundary type"),
                    pos,
                ));
            }
            Err(BoundaryReject::Open) => {
                return Err(Diagnostic::new(
                    format!("failure type is open; {OPEN_HINT}"),
                    pos,
                ));
            }
        }
    }
    let effects = Effects {
        io: inferred.effects.io,
        fails: fail_by_name.into_values().collect(),
    };
    match BoundaryType::from_type(inner, Position::Return) {
        Ok(ret) => Ok(Signature {
            params,
            ret,
            ret_optional,
            #[cfg(feature = "io")]
            ret_io,
            effects,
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
    fn given_open_list_or_unsupported_type_when_declared_then_refused() {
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

    #[test]
    fn given_open_record_param_when_declared_without_annotation_then_exports_open_record_and_runs()
    {
        let f = declare("format_event", "(fn [ev] (str (:event ev) (:email ev)))")
            .expect("open record param should declare without annotation");
        let expected_fields = BTreeMap::from([
            ("email".to_string(), super::BoundaryType::Text),
            ("event".to_string(), super::BoundaryType::Text),
        ]);
        assert_eq!(
            f.signature().params,
            vec![super::BoundaryType::OpenRecord(expected_fields)]
        );
        assert_eq!(f.signature().ret, super::BoundaryType::Text);
        assert_eq!(
            f.signature().to_string(),
            "({:email text :event text, ...}) -> text"
        );

        let mut rec = BTreeMap::new();
        rec.insert(Arc::from("event"), Value::text("signup:"));
        rec.insert(Arc::from("email"), Value::text("ada@example.com"));
        rec.insert(Arc::from("extra_unit"), Value::Unit);
        rec.insert(Arc::from("extra_int"), Value::Int(42));
        rec.insert(Arc::from("extra_opt"), Value::some(Value::Bool(true)));
        rec.insert(
            Arc::from("extra_list"),
            Value::list(vec![Value::Float(1.5), Value::Float(2.5)]),
        );
        rec.insert(
            Arc::from("extra_tuple"),
            Value::tuple(vec![Value::Int(1), Value::text("x")]),
        );
        rec.insert(
            Arc::from("extra_map"),
            Value::map([(crate::Key::Text(Arc::from("k")), Value::Int(9))]),
        );
        rec.insert(Arc::from("extra_set"), Value::set([crate::Key::Int(7)]));
        let mut nested = BTreeMap::new();
        nested.insert(Arc::from("ok"), Value::Bool(true));
        rec.insert(Arc::from("extra_rec"), Value::record(nested));

        let out = f
            .call(&[Value::record(rec)], &Limits::unbounded(DEFAULT_FUEL))
            .result
            .expect("call with valid extra boundary fields should succeed");
        assert_eq!(out, Value::text("signup:ada@example.com"));

        let restored = CompiledFn::from_artifact_text(&f.to_artifact_text())
            .expect("open record signature artifact should round-trip");
        assert_eq!(restored.signature(), f.signature());
    }

    #[test]
    fn given_nested_open_record_params_when_declared_then_exports_nested_open_records() {
        let f_nested = declare("city_tag", r#"(fn [ev] (str (:city (:address ev)) "!"))"#)
            .expect("nested open record param should declare");
        assert_eq!(
            f_nested.signature().to_string(),
            "({:address {:city text, ...}, ...}) -> text"
        );

        let f_list = declare(
            "emails",
            r#"(fn [evs] (fold (fn [acc s] (str acc s)) "" (map :email evs)))"#,
        )
        .expect("list of open records param should declare");
        assert_eq!(
            f_list.signature().to_string(),
            "((list {:email text, ...})) -> text"
        );

        let f_opt = declare(
            "opt_email",
            r#"(fn [ev] (match ev (some r) (str (:email r) "") nil ""))"#,
        )
        .expect("option of open record param should declare");
        assert_eq!(
            f_opt.signature().to_string(),
            "((option {:email text, ...})) -> text"
        );

        let f_tuple = declare("pair_age", "(fn [p] (+ (:age (fst p)) (snd p)))")
            .expect("tuple with open record param should declare");
        assert_eq!(
            f_tuple.signature().to_string(),
            "((tuple {:age int, ...} int)) -> int"
        );

        for f in [&f_nested, &f_list, &f_opt, &f_tuple] {
            let restored = CompiledFn::from_artifact_text(&f.to_artifact_text())
                .expect("nested open record artifact should round-trip");
            assert_eq!(restored.signature(), f.signature());
        }
    }

    #[test]
    fn given_open_record_matches_value_when_checked_then_validates_required_and_extra_fields() {
        let open_ty = super::BoundaryType::open_record(BTreeMap::from([(
            "email".to_string(),
            super::BoundaryType::Text,
        )]));

        let mut ok_rec = BTreeMap::new();
        ok_rec.insert(Arc::from("email"), Value::text("ada@example.com"));
        ok_rec.insert(Arc::from("extra"), Value::Unit);
        assert!(open_ty.matches_value(&Value::record(ok_rec)));

        let mut missing_rec = BTreeMap::new();
        missing_rec.insert(Arc::from("other"), Value::Int(1));
        assert!(!open_ty.matches_value(&Value::record(missing_rec)));

        let mut wrong_type_rec = BTreeMap::new();
        wrong_type_rec.insert(Arc::from("email"), Value::Int(123));
        assert!(!open_ty.matches_value(&Value::record(wrong_type_rec)));

        let mut char_extra_rec = BTreeMap::new();
        char_extra_rec.insert(Arc::from("email"), Value::text("a@b.c"));
        char_extra_rec.insert(Arc::from("ch"), Value::Char('x'));
        assert!(!open_ty.matches_value(&Value::record(char_extra_rec)));

        let mut func_extra_rec = BTreeMap::new();
        func_extra_rec.insert(Arc::from("email"), Value::text("a@b.c"));
        func_extra_rec.insert(
            Arc::from("fn"),
            Value::Func(crate::value::Func(crate::value::Callable::Builtin(
                crate::builtins::Builtin::Add,
            ))),
        );
        assert!(!open_ty.matches_value(&Value::record(func_extra_rec)));

        #[cfg(feature = "pipe")]
        {
            let mut pipe_extra_rec = BTreeMap::new();
            pipe_extra_rec.insert(Arc::from("email"), Value::text("a@b.c"));
            pipe_extra_rec.insert(
                Arc::from("p"),
                Value::pipe(crate::value::PipeVal::new(crate::value::PipeHead::Empty)),
            );
            assert!(!open_ty.matches_value(&Value::record(pipe_extra_rec)));
        }

        let empty_open_ty = super::BoundaryType::open_record(BTreeMap::new());
        let mut non_empty_rec = BTreeMap::new();
        non_empty_rec.insert(Arc::from("email"), Value::text("a@b.c"));
        assert!(!empty_open_ty.matches_value(&Value::record(non_empty_rec)));
    }

    #[test]
    fn given_empty_or_unannotated_or_return_open_record_when_declared_then_rejected() {
        let unused_param = declare("f", "(fn [ev] 1)").unwrap_err();
        assert!(
            unused_param.message.contains("open"),
            "expected open error for unused param, got: {}",
            unused_param.message
        );

        let unannotated_field = declare("f", "(fn [ev] (:email ev))").unwrap_err();
        assert!(
            unannotated_field.message.contains("open"),
            "expected open error for unannotated field, got: {}",
            unannotated_field.message
        );

        let nested_unannotated = declare("f", "(fn [ev] (:city (:address ev)))").unwrap_err();
        assert!(
            nested_unannotated.message.contains("open"),
            "expected open error for nested unannotated field, got: {}",
            nested_unannotated.message
        );

        let list_unannotated = declare("f", "(fn [evs] (map :email evs))").unwrap_err();
        assert!(
            list_unannotated.message.contains("open"),
            "expected open error for list unannotated field, got: {}",
            list_unannotated.message
        );

        let ret_top = declare("f", "(fn [ev] (if (> (:age ev) 0) ev ev))").unwrap_err();
        assert!(
            ret_top.message.contains("result has an open type"),
            "expected return open error, got: {}",
            ret_top.message
        );

        let ret_opt = declare("f", "(fn [ev] (if (> (:age ev) 0) (some ev) nil))").unwrap_err();
        assert!(
            ret_opt.message.contains("result has an open type"),
            "expected option return open error, got: {}",
            ret_opt.message
        );

        let ret_list =
            declare("f", "(fn [ev] (if (> (:age ev) 0) (cons ev '()) '()))").unwrap_err();
        assert!(
            ret_list.message.contains("result has an open type"),
            "expected list return open error, got: {}",
            ret_list.message
        );

        let ret_tuple = declare("f", "(fn [ev] [(+ (:age ev) 1) ev])").unwrap_err();
        assert!(
            ret_tuple.message.contains("result has an open type"),
            "expected tuple return open error, got: {}",
            ret_tuple.message
        );

        let ret_rec = declare("f", "(fn [ev] {:age (+ (:age ev) 1) :raw ev})").unwrap_err();
        assert!(
            ret_rec.message.contains("result has an open type"),
            "expected record return open error, got: {}",
            ret_rec.message
        );
    }

    #[test]
    fn given_closed_vs_open_record_boundary_when_displayed_and_serialized_then_distinct() {
        let closed = super::BoundaryType::record(BTreeMap::from([(
            "email".to_string(),
            super::BoundaryType::Text,
        )]));
        let open = super::BoundaryType::open_record(BTreeMap::from([(
            "email".to_string(),
            super::BoundaryType::Text,
        )]));
        assert_eq!(closed.to_string(), "{:email text}");
        assert_eq!(open.to_string(), "{:email text, ...}");
        assert_ne!(closed, open);

        let f_closed = declare("f_closed", "(fn [^{:email text} ev] (:email ev))").unwrap();
        let f_open = declare("f_open", r#"(fn [ev] (str (:email ev) ""))"#).unwrap();
        let closed_art = f_closed.to_artifact_text();
        let open_art = f_open.to_artifact_text();
        assert!(closed_art.contains(r#"["record" [["email" "text"]]]"#));
        assert!(open_art.contains(r#"["open_record" [["email" "text"]]]"#));
        assert_eq!(
            CompiledFn::from_artifact_text(&closed_art)
                .unwrap()
                .signature(),
            f_closed.signature()
        );
        assert_eq!(
            CompiledFn::from_artifact_text(&open_art)
                .unwrap()
                .signature(),
            f_open.signature()
        );

        let tampered_ret = open_art.replace(
            r#":ret "text""#,
            r#":ret ["open_record" [["email" "text"]]]"#,
        );
        let err = CompiledFn::from_artifact_text(&tampered_ret).unwrap_err();
        assert!(
            matches!(err, crate::ArtifactError::InvalidFormat(ref msg) if msg.contains("open record")),
            "expected invalid format for open record in ret, got: {err:?}"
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

    #[test]
    fn given_enum_boundary_type_when_matching_values_and_open_record_extras_then_rules_hold() {
        use super::{is_boundary_value, BoundaryReject, BoundaryType, KeyType, Position};
        use crate::types::Type;

        let signup_payload =
            BoundaryType::record(BTreeMap::from([("email".to_string(), BoundaryType::Text)]));
        let event_ty = BoundaryType::enum_type(
            "Event",
            BTreeMap::from([
                ("Pending".to_string(), None),
                ("Signup".to_string(), Some(signup_payload)),
            ]),
        );
        assert_eq!(event_ty.to_string(), "Event");
        assert!(!event_ty.contains_pipe());
        assert!(!event_ty.contains_open_record());

        let pending = Value::variant("Event", "Pending", None);
        let signup = Value::variant(
            "Event",
            "Signup",
            Some(Value::record(BTreeMap::from([(
                std::sync::Arc::from("email"),
                Value::text("ada@example.test"),
            )]))),
        );
        let wrong_enum = Value::variant("Other", "Pending", None);
        let wrong_tag = Value::variant("Event", "Unknown", None);
        let extra_payload = Value::variant("Event", "Pending", Some(Value::Int(1)));
        let missing_payload = Value::variant("Event", "Signup", None);
        let bad_payload_ty = Value::variant("Event", "Signup", Some(Value::Int(1)));

        assert!(event_ty.matches_value(&pending));
        assert!(event_ty.matches_value(&signup));
        assert!(!event_ty.matches_value(&wrong_enum));
        assert!(!event_ty.matches_value(&wrong_tag));
        assert!(!event_ty.matches_value(&extra_payload));
        assert!(!event_ty.matches_value(&missing_payload));
        assert!(!event_ty.matches_value(&bad_payload_ty));

        assert!(is_boundary_value(&pending));
        assert!(is_boundary_value(&signup));
        assert!(!is_boundary_value(&Value::variant("", "Pending", None)));
        assert!(!is_boundary_value(&Value::variant(
            "Event",
            "Bad",
            Some(Value::Char('a'))
        )));

        let open =
            BoundaryType::open_record(BTreeMap::from([("id".to_string(), BoundaryType::Int)]));
        let rec_with_variant = Value::record(BTreeMap::from([
            (std::sync::Arc::from("id"), Value::Int(1)),
            (std::sync::Arc::from("event"), signup.clone()),
        ]));
        let rec_with_bad_variant = Value::record(BTreeMap::from([
            (std::sync::Arc::from("id"), Value::Int(1)),
            (
                std::sync::Arc::from("event"),
                Value::variant("Event", "Bad", Some(Value::Char('x'))),
            ),
        ]));
        assert!(open.matches_value(&rec_with_variant));
        assert!(!open.matches_value(&rec_with_bad_variant));

        let enum_type_ir = Type::Enum(
            std::sync::Arc::from("Event"),
            BTreeMap::from([
                (std::sync::Arc::from("Pending"), None),
                (
                    std::sync::Arc::from("Signup"),
                    Some(Type::Record(
                        BTreeMap::from([(std::sync::Arc::from("email"), Type::Text)]),
                        None,
                    )),
                ),
            ]),
        );
        assert_eq!(
            BoundaryType::from_type(&enum_type_ir, Position::Param),
            Ok(event_ty.clone())
        );
        assert_eq!(
            KeyType::from_type(&enum_type_ir),
            Err(BoundaryReject::Unsupported)
        );
        #[cfg(feature = "io")]
        assert_eq!(event_ty.to_type(), enum_type_ir);
    }
}
