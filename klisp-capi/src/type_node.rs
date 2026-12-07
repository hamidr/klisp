use std::collections::BTreeMap;
use std::fmt;

#[cfg(feature = "io")]
use klisp::CommandType;
use klisp::{BoundaryType, KeyType};

pub(crate) type Fields = BTreeMap<String, TypeNode>;

pub(crate) type Variants = BTreeMap<String, Option<TypeNode>>;

/// A type a C host builds or inspects: every `BoundaryType` shape except
/// `pipe`, plus the command-only `any` and any-record (an open record with
/// no required fields). Constructors refuse shapes that neither
/// `BoundaryType` nor `CommandType` can hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TypeNode {
    Int,
    Float,
    Bool,
    Text,
    Unit,
    Option(Box<TypeNode>),
    List(Box<TypeNode>),
    Tuple(Vec<TypeNode>),
    Map(KeyType, Box<TypeNode>),
    Set(KeyType),
    Record(Fields),
    OpenRecord(Fields),
    Enum { name: String, variants: Variants },
    Any,
}

impl TypeNode {
    pub(crate) fn option(inner: TypeNode) -> Result<TypeNode, String> {
        inner
            .to_boundary()
            .map_err(|reason| format!("option inner type: {reason}"))?;
        Ok(TypeNode::Option(Box::new(inner)))
    }

    pub(crate) fn tuple(items: Vec<TypeNode>) -> Result<TypeNode, String> {
        if items.len() < 2 {
            return Err(format!(
                "a tuple needs at least 2 items, found {}",
                items.len()
            ));
        }
        Ok(TypeNode::Tuple(items))
    }

    pub(crate) fn record(fields: Fields) -> Result<TypeNode, String> {
        if fields.is_empty() {
            return Err("a record needs at least 1 field".to_string());
        }
        Ok(TypeNode::Record(fields))
    }

    pub(crate) fn open_record(fields: Fields) -> Result<TypeNode, String> {
        if fields.is_empty() {
            return Err(
                "an open record needs at least 1 field; klisp_type_new_any_record builds one with none"
                    .to_string(),
            );
        }
        Ok(TypeNode::OpenRecord(fields))
    }

    pub(crate) fn any_record() -> TypeNode {
        TypeNode::OpenRecord(Fields::new())
    }

    pub(crate) fn enum_type(name: &str, variants: Variants) -> Result<TypeNode, String> {
        if name.is_empty() {
            return Err("enum name is empty".to_string());
        }
        if variants.is_empty() {
            return Err("an enum needs at least 1 variant".to_string());
        }
        for (tag, payload) in &variants {
            if let Some(payload) = payload {
                payload
                    .to_boundary()
                    .map_err(|reason| format!("variant `{tag}` payload: {reason}"))?;
                if payload.contains_open_record() {
                    return Err(format!(
                        "variant `{tag}` payload holds an open record; enum payloads are closed types"
                    ));
                }
            }
        }
        Ok(TypeNode::Enum {
            name: name.to_string(),
            variants,
        })
    }

    fn contains_open_record(&self) -> bool {
        match self {
            TypeNode::Option(inner) | TypeNode::List(inner) | TypeNode::Map(_, inner) => {
                inner.contains_open_record()
            }
            TypeNode::Tuple(items) => items.iter().any(TypeNode::contains_open_record),
            TypeNode::Record(fields) => fields.values().any(TypeNode::contains_open_record),
            TypeNode::OpenRecord(_) => true,
            TypeNode::Enum { variants, .. } => variants
                .values()
                .flatten()
                .any(TypeNode::contains_open_record),
            _ => false,
        }
    }

    pub(crate) fn from_boundary(ty: &BoundaryType) -> TypeNode {
        match ty {
            BoundaryType::Int => TypeNode::Int,
            BoundaryType::Float => TypeNode::Float,
            BoundaryType::Bool => TypeNode::Bool,
            BoundaryType::Text => TypeNode::Text,
            BoundaryType::Unit => TypeNode::Unit,
            BoundaryType::Option(inner) => TypeNode::Option(Box::new(Self::from_boundary(inner))),
            BoundaryType::List(item) => TypeNode::List(Box::new(Self::from_boundary(item))),
            BoundaryType::Tuple(items) => {
                TypeNode::Tuple(items.iter().map(Self::from_boundary).collect())
            }
            BoundaryType::Map(key, value) => {
                TypeNode::Map(*key, Box::new(Self::from_boundary(value)))
            }
            BoundaryType::Set(key) => TypeNode::Set(*key),
            BoundaryType::Record(fields) => TypeNode::Record(fields_from_boundary(fields)),
            BoundaryType::OpenRecord(fields) => TypeNode::OpenRecord(fields_from_boundary(fields)),
            BoundaryType::Enum { name, variants } => TypeNode::Enum {
                name: name.clone(),
                variants: variants
                    .iter()
                    .map(|(tag, payload)| (tag.clone(), payload.as_ref().map(Self::from_boundary)))
                    .collect(),
            },
        }
    }

    /// The `BoundaryType` this type describes. Refuses `any` and
    /// any-record, which only command parameters accept.
    pub(crate) fn to_boundary(&self) -> Result<BoundaryType, String> {
        Ok(match self {
            TypeNode::Int => BoundaryType::Int,
            TypeNode::Float => BoundaryType::Float,
            TypeNode::Bool => BoundaryType::Bool,
            TypeNode::Text => BoundaryType::Text,
            TypeNode::Unit => BoundaryType::Unit,
            TypeNode::Option(inner) => BoundaryType::option(inner.to_boundary()?),
            TypeNode::List(item) => BoundaryType::list(item.to_boundary()?),
            TypeNode::Tuple(items) => BoundaryType::tuple(
                items
                    .iter()
                    .map(TypeNode::to_boundary)
                    .collect::<Result<_, _>>()?,
            ),
            TypeNode::Map(key, value) => BoundaryType::map(*key, value.to_boundary()?),
            TypeNode::Set(key) => BoundaryType::set(*key),
            TypeNode::Record(fields) => BoundaryType::record(fields_to_boundary(fields)?),
            TypeNode::OpenRecord(fields) if fields.is_empty() => {
                return Err(command_only("`{...}` (any record)"));
            }
            TypeNode::OpenRecord(fields) => BoundaryType::open_record(fields_to_boundary(fields)?),
            TypeNode::Enum { name, variants } => BoundaryType::enum_type(
                name.clone(),
                variants
                    .iter()
                    .map(|(tag, payload)| {
                        let payload = payload.as_ref().map(TypeNode::to_boundary).transpose()?;
                        Ok((tag.clone(), payload))
                    })
                    .collect::<Result<_, String>>()?,
            ),
            TypeNode::Any => return Err(command_only("`any`")),
        })
    }

    /// The `CommandType` this type describes. Refuses an open record inside
    /// an option, which `CommandType::Option` cannot hold.
    #[cfg(feature = "io")]
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "T10 registers commands through it")
    )]
    pub(crate) fn to_command(&self) -> Result<CommandType, String> {
        Ok(match self {
            TypeNode::Option(inner) if inner.contains_open_record() => {
                return Err(
                    "a command type cannot hold an open record inside an option".to_string()
                );
            }
            TypeNode::Option(inner) => CommandType::Option(inner.to_boundary()?),
            TypeNode::List(item) => CommandType::list(item.to_command()?),
            TypeNode::Tuple(items) => CommandType::tuple(
                items
                    .iter()
                    .map(TypeNode::to_command)
                    .collect::<Result<_, _>>()?,
            ),
            TypeNode::Map(key, value) => CommandType::map(*key, value.to_command()?),
            TypeNode::Record(fields) => CommandType::record(fields_to_command(fields)?),
            TypeNode::OpenRecord(fields) => CommandType::open_record(fields_to_command(fields)?),
            TypeNode::Any => CommandType::Any,
            scalar => CommandType::Scalar(scalar.to_boundary()?),
        })
    }
}

fn command_only(what: &str) -> String {
    format!("{what} is a command parameter type, not a boundary type")
}

fn fields_from_boundary(fields: &BTreeMap<String, BoundaryType>) -> Fields {
    fields
        .iter()
        .map(|(name, ty)| (name.clone(), TypeNode::from_boundary(ty)))
        .collect()
}

fn fields_to_boundary(fields: &Fields) -> Result<BTreeMap<String, BoundaryType>, String> {
    fields
        .iter()
        .map(|(name, ty)| Ok((name.clone(), ty.to_boundary()?)))
        .collect()
}

#[cfg(feature = "io")]
fn fields_to_command(fields: &Fields) -> Result<BTreeMap<String, CommandType>, String> {
    fields
        .iter()
        .map(|(name, ty)| Ok((name.clone(), ty.to_command()?)))
        .collect()
}

fn write_fields(f: &mut fmt::Formatter<'_>, fields: &Fields) -> fmt::Result {
    for (index, (name, ty)) in fields.iter().enumerate() {
        if index > 0 {
            f.write_str(" ")?;
        }
        write!(f, ":{name} {ty}")?;
    }
    Ok(())
}

impl fmt::Display for TypeNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TypeNode::Int => f.write_str("int"),
            TypeNode::Float => f.write_str("float"),
            TypeNode::Bool => f.write_str("bool"),
            TypeNode::Text => f.write_str("text"),
            TypeNode::Unit => f.write_str("unit"),
            TypeNode::Any => f.write_str("any"),
            TypeNode::Option(inner) => write!(f, "(option {inner})"),
            TypeNode::List(item) => write!(f, "(list {item})"),
            TypeNode::Tuple(items) => {
                f.write_str("(tuple")?;
                for item in items {
                    write!(f, " {item}")?;
                }
                f.write_str(")")
            }
            TypeNode::Map(key, value) => write!(f, "(map {key} {value})"),
            TypeNode::Set(key) => write!(f, "(set {key})"),
            TypeNode::Record(fields) => {
                f.write_str("{")?;
                write_fields(f, fields)?;
                f.write_str("}")
            }
            TypeNode::OpenRecord(fields) if fields.is_empty() => f.write_str("{...}"),
            TypeNode::OpenRecord(fields) => {
                f.write_str("{")?;
                write_fields(f, fields)?;
                f.write_str(", ...}")
            }
            TypeNode::Enum { name, .. } => f.write_str(name),
        }
    }
}
