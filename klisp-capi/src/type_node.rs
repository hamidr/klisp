use std::collections::BTreeMap;
use std::fmt;

use klisp::CommandType;
use klisp::{BoundaryType, KeyType};

pub(crate) type Fields = BTreeMap<String, TypeNode>;

pub(crate) type Variants = BTreeMap<String, Option<TypeNode>>;

/// A type a C host builds or inspects: every `BoundaryType` shape except
/// `pipe`, plus the command-only `any` and any-record (an open record with
/// no required fields). Constructors refuse shapes that neither
/// `BoundaryType` nor `CommandType` can hold.
pub(crate) enum TypeNode {
    Int,
    Float,
    Bool,
    Text,
    Bytes,
    Dyn,
    Unit,
    Option(Box<TypeNode>),
    Result(Box<TypeNode>, Box<TypeNode>),
    List(Box<TypeNode>),
    Tuple(Vec<TypeNode>),
    Map(KeyType, Box<TypeNode>),
    Set(KeyType),
    Record(Fields),
    OpenRecord(Fields),
    Enum { name: String, variants: Variants },
    Any,
    Pipe(Box<TypeNode>),
    Opaque(String),
    ScriptOpaque { name: String, inner: Box<TypeNode> },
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
        Ok(TypeNode::Record(fields))
    }

    pub(crate) fn open_record(fields: Fields) -> Result<TypeNode, String> {
        Ok(TypeNode::OpenRecord(fields))
    }

    pub(crate) fn any_record() -> TypeNode {
        TypeNode::OpenRecord(Fields::new())
    }

    pub(crate) fn opaque(name: &str) -> Result<TypeNode, String> {
        if name.is_empty() {
            return Err("opaque type name is empty".to_string());
        }
        Ok(TypeNode::Opaque(name.to_string()))
    }

    pub(crate) fn script_opaque(name: &str, inner: TypeNode) -> Result<TypeNode, String> {
        if name.is_empty() {
            return Err("script opaque type name is empty".to_string());
        }
        let bt = inner
            .to_boundary()
            .map_err(|reason| format!("script opaque inner type: {reason}"))?;
        if inner.contains_open_record() {
            return Err(
                "script opaque inner type holds an open record; script opaque inner types are closed types"
                    .to_string(),
            );
        }
        if bt.contains_pipe() {
            return Err(
                "script opaque inner type holds a pipe; script opaque inner types cannot hold a pipe"
                    .to_string(),
            );
        }
        Ok(TypeNode::ScriptOpaque {
            name: name.to_string(),
            inner: Box::new(inner),
        })
    }

    pub(crate) fn to_key_type(&self) -> Result<KeyType, String> {
        enum Step<'a> {
            Enter(&'a TypeNode),
            ScriptOpaque(String),
            Enum {
                name: String,
                tags: Vec<(String, bool)>,
            },
        }

        let mut stack = vec![Step::Enter(self)];
        let mut built: Vec<KeyType> = Vec::new();
        while let Some(step) = stack.pop() {
            match step {
                Step::Enter(cur) => match cur {
                    TypeNode::Int => built.push(KeyType::Int),
                    TypeNode::Bool => built.push(KeyType::Bool),
                    TypeNode::Text => built.push(KeyType::Text),
                    TypeNode::Bytes => built.push(KeyType::Bytes),
                    TypeNode::Opaque(name) => built.push(KeyType::opaque(name.clone())),
                    TypeNode::ScriptOpaque { name, inner } => {
                        stack.push(Step::ScriptOpaque(name.clone()));
                        stack.push(Step::Enter(inner));
                    }
                    TypeNode::Enum { name, variants } => {
                        let tags: Vec<(String, bool)> = variants
                            .iter()
                            .map(|(tag, payload)| (tag.clone(), payload.is_some()))
                            .collect();
                        stack.push(Step::Enum {
                            name: name.clone(),
                            tags,
                        });
                        stack.extend(variants.values().rev().flatten().map(Step::Enter));
                    }
                    other => {
                        return Err(format!("`{other}` is not a valid map or set key type"));
                    }
                },
                Step::ScriptOpaque(name) => {
                    let inner = built.pop().expect("script opaque key inner");
                    built.push(KeyType::script_opaque(name, inner));
                }
                Step::Enum { name, tags } => {
                    let payloads = tags.iter().filter(|(_, has)| *has).count();
                    let start = built.len() - payloads;
                    let mut variants = BTreeMap::new();
                    {
                        let mut vals = built.drain(start..);
                        for (tag, has_payload) in tags {
                            let payload = if has_payload {
                                Some(vals.next().expect("enum key payload"))
                            } else {
                                None
                            };
                            variants.insert(tag, payload);
                        }
                    }
                    built.push(KeyType::enum_type(name, variants));
                }
            }
        }
        Ok(built.pop().expect("root key type"))
    }

    pub(crate) fn from_key_type(key: &KeyType) -> TypeNode {
        enum Step<'a> {
            Enter(&'a KeyType),
            ScriptOpaque(String),
            Enum {
                name: String,
                tags: Vec<(String, bool)>,
            },
        }

        let mut stack = vec![Step::Enter(key)];
        let mut built: Vec<TypeNode> = Vec::new();
        while let Some(step) = stack.pop() {
            match step {
                Step::Enter(cur) => match cur {
                    KeyType::Int => built.push(TypeNode::Int),
                    KeyType::Bool => built.push(TypeNode::Bool),
                    KeyType::Text => built.push(TypeNode::Text),
                    KeyType::Bytes => built.push(TypeNode::Bytes),
                    KeyType::Opaque(name) => built.push(TypeNode::Opaque(name.clone())),
                    KeyType::ScriptOpaque { name, inner } => {
                        stack.push(Step::ScriptOpaque(name.clone()));
                        stack.push(Step::Enter(inner));
                    }
                    KeyType::Enum { name, variants } => {
                        let tags: Vec<(String, bool)> = variants
                            .iter()
                            .map(|(tag, payload)| (tag.clone(), payload.is_some()))
                            .collect();
                        stack.push(Step::Enum {
                            name: name.clone(),
                            tags,
                        });
                        stack.extend(variants.values().rev().flatten().map(Step::Enter));
                    }
                },
                Step::ScriptOpaque(name) => {
                    let inner = built.pop().expect("script opaque inner");
                    built.push(TypeNode::ScriptOpaque {
                        name,
                        inner: Box::new(inner),
                    });
                }
                Step::Enum { name, tags } => {
                    let payloads = tags.iter().filter(|(_, has)| *has).count();
                    let start = built.len() - payloads;
                    let mut variants = Variants::new();
                    {
                        let mut vals = built.drain(start..);
                        for (tag, has_payload) in tags {
                            let payload = if has_payload {
                                Some(vals.next().expect("enum variant payload"))
                            } else {
                                None
                            };
                            variants.insert(tag, payload);
                        }
                    }
                    built.push(TypeNode::Enum { name, variants });
                }
            }
        }
        built.pop().expect("root key type node")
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

    #[inline]
    fn has_children(&self) -> bool {
        match self {
            TypeNode::Option(_)
            | TypeNode::Result(_, _)
            | TypeNode::List(_)
            | TypeNode::Map(_, _)
            | TypeNode::Pipe(_)
            | TypeNode::ScriptOpaque { .. } => true,
            TypeNode::Tuple(items) => !items.is_empty(),
            TypeNode::Record(fields) | TypeNode::OpenRecord(fields) => !fields.is_empty(),
            TypeNode::Enum { variants, .. } => !variants.is_empty(),
            TypeNode::Int
            | TypeNode::Float
            | TypeNode::Bool
            | TypeNode::Text
            | TypeNode::Bytes
            | TypeNode::Dyn
            | TypeNode::Unit
            | TypeNode::Set(_)
            | TypeNode::Any
            | TypeNode::Opaque(_) => false,
        }
    }

    fn take_children_into(&mut self, stack: &mut Vec<TypeNode>) {
        match self {
            TypeNode::Option(inner)
            | TypeNode::List(inner)
            | TypeNode::Map(_, inner)
            | TypeNode::Pipe(inner)
            | TypeNode::ScriptOpaque { inner, .. } => {
                let child = std::mem::replace(inner.as_mut(), TypeNode::Unit);
                if child.has_children() {
                    stack.push(child);
                }
            }
            TypeNode::Result(ok, err) => {
                let ok_child = std::mem::replace(ok.as_mut(), TypeNode::Unit);
                let err_child = std::mem::replace(err.as_mut(), TypeNode::Unit);
                if ok_child.has_children() {
                    stack.push(ok_child);
                }
                if err_child.has_children() {
                    stack.push(err_child);
                }
            }
            TypeNode::Tuple(items) if !items.is_empty() => {
                stack.extend(std::mem::take(items));
            }
            TypeNode::Record(fields) | TypeNode::OpenRecord(fields) if !fields.is_empty() => {
                stack.extend(std::mem::take(fields).into_values());
            }
            TypeNode::Enum { variants, .. } if !variants.is_empty() => {
                stack.extend(std::mem::take(variants).into_values().flatten());
            }
            _ => {}
        }
    }

    fn contains_open_record(&self) -> bool {
        let mut stack = vec![self];
        while let Some(cur) = stack.pop() {
            match cur {
                TypeNode::Option(inner)
                | TypeNode::List(inner)
                | TypeNode::Map(_, inner)
                | TypeNode::Pipe(inner)
                | TypeNode::ScriptOpaque { inner, .. } => {
                    stack.push(inner);
                }
                TypeNode::Result(ok, err) => {
                    stack.push(err);
                    stack.push(ok);
                }
                TypeNode::Tuple(items) => stack.extend(items.iter()),
                TypeNode::Record(fields) => stack.extend(fields.values()),
                TypeNode::OpenRecord(_) => return true,
                TypeNode::Enum { variants, .. } => stack.extend(variants.values().flatten()),
                _ => {}
            }
        }
        false
    }

    pub(crate) fn from_boundary(ty: &BoundaryType) -> TypeNode {
        enum Step<'a> {
            Enter(&'a BoundaryType),
            Option,
            Result,
            List,
            Pipe,
            ScriptOpaque(String),
            Tuple(usize),
            Map(KeyType),
            Record(Vec<String>),
            OpenRecord(Vec<String>),
            Enum {
                name: String,
                tags: Vec<(String, bool)>,
            },
        }

        let mut stack = vec![Step::Enter(ty)];
        let mut built: Vec<TypeNode> = Vec::new();
        while let Some(step) = stack.pop() {
            match step {
                Step::Enter(cur) => match cur {
                    BoundaryType::Int => built.push(TypeNode::Int),
                    BoundaryType::Float => built.push(TypeNode::Float),
                    BoundaryType::Bool => built.push(TypeNode::Bool),
                    BoundaryType::Text => built.push(TypeNode::Text),
                    BoundaryType::Bytes => built.push(TypeNode::Bytes),
                    BoundaryType::Dyn => built.push(TypeNode::Dyn),
                    BoundaryType::Unit => built.push(TypeNode::Unit),
                    BoundaryType::Opaque(name) => built.push(TypeNode::Opaque(name.clone())),
                    BoundaryType::ScriptOpaque { name, inner } => {
                        stack.push(Step::ScriptOpaque(name.clone()));
                        stack.push(Step::Enter(inner));
                    }
                    BoundaryType::Set(key) => built.push(TypeNode::Set(key.clone())),
                    BoundaryType::Option(inner) => {
                        stack.push(Step::Option);
                        stack.push(Step::Enter(inner));
                    }
                    BoundaryType::Result(ok, err) => {
                        stack.push(Step::Result);
                        stack.push(Step::Enter(err));
                        stack.push(Step::Enter(ok));
                    }
                    BoundaryType::List(item) => {
                        stack.push(Step::List);
                        stack.push(Step::Enter(item));
                    }
                    BoundaryType::Pipe(item) => {
                        stack.push(Step::Pipe);
                        stack.push(Step::Enter(item));
                    }
                    BoundaryType::Tuple(items) => {
                        stack.push(Step::Tuple(items.len()));
                        stack.extend(items.iter().rev().map(Step::Enter));
                    }
                    BoundaryType::Map(key, value) => {
                        stack.push(Step::Map(key.clone()));
                        stack.push(Step::Enter(value));
                    }
                    BoundaryType::Record(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        stack.push(Step::Record(keys));
                        stack.extend(fields.values().rev().map(Step::Enter));
                    }
                    BoundaryType::OpenRecord(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        stack.push(Step::OpenRecord(keys));
                        stack.extend(fields.values().rev().map(Step::Enter));
                    }
                    BoundaryType::Enum { name, variants } => {
                        let tags: Vec<(String, bool)> = variants
                            .iter()
                            .map(|(tag, payload)| (tag.clone(), payload.is_some()))
                            .collect();
                        stack.push(Step::Enum {
                            name: name.clone(),
                            tags,
                        });
                        stack.extend(variants.values().rev().flatten().map(Step::Enter));
                    }
                },
                Step::Option => {
                    let inner = built.pop().expect("option");
                    built.push(TypeNode::Option(Box::new(inner)));
                }
                Step::Result => {
                    let err = built.pop().expect("result err");
                    let ok = built.pop().expect("result ok");
                    built.push(TypeNode::Result(Box::new(ok), Box::new(err)));
                }
                Step::List => {
                    let item = built.pop().expect("list");
                    built.push(TypeNode::List(Box::new(item)));
                }
                Step::Pipe => {
                    let item = built.pop().expect("pipe");
                    built.push(TypeNode::Pipe(Box::new(item)));
                }
                Step::ScriptOpaque(name) => {
                    let inner = built.pop().expect("script opaque inner");
                    built.push(TypeNode::ScriptOpaque {
                        name,
                        inner: Box::new(inner),
                    });
                }
                Step::Tuple(len) => {
                    let start = built.len() - len;
                    let items = built.drain(start..).collect();
                    built.push(TypeNode::Tuple(items));
                }
                Step::Map(key) => {
                    let val = built.pop().expect("map val");
                    built.push(TypeNode::Map(key, Box::new(val)));
                }
                Step::Record(keys) => {
                    let start = built.len() - keys.len();
                    let fields = keys.into_iter().zip(built.drain(start..)).collect();
                    built.push(TypeNode::Record(fields));
                }
                Step::OpenRecord(keys) => {
                    let start = built.len() - keys.len();
                    let fields = keys.into_iter().zip(built.drain(start..)).collect();
                    built.push(TypeNode::OpenRecord(fields));
                }
                Step::Enum { name, tags } => {
                    let payloads = tags.iter().filter(|(_, has)| *has).count();
                    let start = built.len() - payloads;
                    let mut variants = Variants::new();
                    {
                        let mut vals = built.drain(start..);
                        for (tag, has_payload) in tags {
                            let payload = if has_payload {
                                Some(vals.next().expect("variant payload"))
                            } else {
                                None
                            };
                            variants.insert(tag, payload);
                        }
                    }
                    built.push(TypeNode::Enum { name, variants });
                }
            }
        }
        built.pop().expect("root type node")
    }

    /// The `BoundaryType` this type describes. Refuses `any` and
    /// any-record, which only command parameters accept.
    pub(crate) fn to_boundary(&self) -> Result<BoundaryType, String> {
        enum Step<'a> {
            Enter(&'a TypeNode),
            Option,
            Result,
            List,
            Pipe,
            ScriptOpaque(String),
            Tuple(usize),
            Map(KeyType),
            Record(Vec<String>),
            OpenRecord(Vec<String>),
            Enum {
                name: String,
                tags: Vec<(String, bool)>,
            },
        }

        let mut stack = vec![Step::Enter(self)];
        let mut built: Vec<BoundaryType> = Vec::new();
        while let Some(step) = stack.pop() {
            match step {
                Step::Enter(cur) => match cur {
                    TypeNode::Int => built.push(BoundaryType::Int),
                    TypeNode::Float => built.push(BoundaryType::Float),
                    TypeNode::Bool => built.push(BoundaryType::Bool),
                    TypeNode::Text => built.push(BoundaryType::Text),
                    TypeNode::Bytes => built.push(BoundaryType::Bytes),
                    TypeNode::Dyn => built.push(BoundaryType::Dyn),
                    TypeNode::Unit => built.push(BoundaryType::Unit),
                    TypeNode::Opaque(name) => built.push(BoundaryType::opaque(name.clone())),
                    TypeNode::ScriptOpaque { name, inner } => {
                        stack.push(Step::ScriptOpaque(name.clone()));
                        stack.push(Step::Enter(inner));
                    }
                    TypeNode::Set(key) => built.push(BoundaryType::set(key.clone())),
                    TypeNode::Option(inner) => {
                        stack.push(Step::Option);
                        stack.push(Step::Enter(inner));
                    }
                    TypeNode::Result(ok, err) => {
                        stack.push(Step::Result);
                        stack.push(Step::Enter(err));
                        stack.push(Step::Enter(ok));
                    }
                    TypeNode::List(item) => {
                        stack.push(Step::List);
                        stack.push(Step::Enter(item));
                    }
                    TypeNode::Pipe(item) => {
                        stack.push(Step::Pipe);
                        stack.push(Step::Enter(item));
                    }
                    TypeNode::Tuple(items) => {
                        stack.push(Step::Tuple(items.len()));
                        stack.extend(items.iter().rev().map(Step::Enter));
                    }
                    TypeNode::Map(key, value) => {
                        stack.push(Step::Map(key.clone()));
                        stack.push(Step::Enter(value));
                    }
                    TypeNode::Record(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        stack.push(Step::Record(keys));
                        stack.extend(fields.values().rev().map(Step::Enter));
                    }
                    TypeNode::OpenRecord(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        stack.push(Step::OpenRecord(keys));
                        stack.extend(fields.values().rev().map(Step::Enter));
                    }
                    TypeNode::Enum { name, variants } => {
                        let tags: Vec<(String, bool)> = variants
                            .iter()
                            .map(|(tag, payload)| (tag.clone(), payload.is_some()))
                            .collect();
                        stack.push(Step::Enum {
                            name: name.clone(),
                            tags,
                        });
                        stack.extend(variants.values().rev().flatten().map(Step::Enter));
                    }
                    TypeNode::Any => return Err(command_only("`any`")),
                },
                Step::Option => {
                    let inner = built.pop().expect("option");
                    built.push(BoundaryType::option(inner));
                }
                Step::Result => {
                    let err = built.pop().expect("result err");
                    let ok = built.pop().expect("result ok");
                    built.push(BoundaryType::result(ok, err));
                }
                Step::List => {
                    let item = built.pop().expect("list");
                    built.push(BoundaryType::list(item));
                }
                Step::Pipe => {
                    let item = built.pop().expect("pipe");
                    built.push(BoundaryType::pipe(item));
                }
                Step::ScriptOpaque(name) => {
                    let inner = built.pop().expect("script opaque inner");
                    built.push(BoundaryType::script_opaque(name, inner));
                }
                Step::Tuple(len) => {
                    let start = built.len() - len;
                    let items = built.drain(start..).collect();
                    built.push(BoundaryType::tuple(items));
                }
                Step::Map(key) => {
                    let val = built.pop().expect("map val");
                    built.push(BoundaryType::map(key, val));
                }
                Step::Record(keys) => {
                    let start = built.len() - keys.len();
                    let fields = keys.into_iter().zip(built.drain(start..)).collect();
                    built.push(BoundaryType::record(fields));
                }
                Step::OpenRecord(keys) => {
                    let start = built.len() - keys.len();
                    let fields = keys.into_iter().zip(built.drain(start..)).collect();
                    built.push(BoundaryType::open_record(fields));
                }
                Step::Enum { name, tags } => {
                    let payloads = tags.iter().filter(|(_, has)| *has).count();
                    let start = built.len() - payloads;
                    let mut variants = BTreeMap::new();
                    {
                        let mut vals = built.drain(start..);
                        for (tag, has_payload) in tags {
                            let payload = if has_payload {
                                Some(vals.next().expect("variant payload"))
                            } else {
                                None
                            };
                            variants.insert(tag, payload);
                        }
                    }
                    built.push(BoundaryType::enum_type(name, variants));
                }
            }
        }
        Ok(built.pop().expect("root boundary type"))
    }

    /// The `CommandType` this type describes. Refuses an open record inside
    /// an option, which `CommandType::Option` cannot hold.
    pub(crate) fn to_command(&self) -> Result<CommandType, String> {
        enum Step<'a> {
            Enter(&'a TypeNode),
            Result,
            List,
            Tuple(usize),
            Map(KeyType),
            Record(Vec<String>),
            OpenRecord(Vec<String>),
        }

        let mut stack = vec![Step::Enter(self)];
        let mut built: Vec<CommandType> = Vec::new();
        while let Some(step) = stack.pop() {
            match step {
                Step::Enter(cur) => match cur {
                    TypeNode::Option(inner) if inner.contains_open_record() => {
                        return Err("a command type cannot hold an open record inside an option"
                            .to_string());
                    }
                    TypeNode::Option(inner) => {
                        built.push(CommandType::Option(inner.to_boundary()?));
                    }
                    TypeNode::Result(ok, err) => {
                        stack.push(Step::Result);
                        stack.push(Step::Enter(err));
                        stack.push(Step::Enter(ok));
                    }
                    TypeNode::List(item) => {
                        stack.push(Step::List);
                        stack.push(Step::Enter(item));
                    }
                    TypeNode::Tuple(items) => {
                        stack.push(Step::Tuple(items.len()));
                        stack.extend(items.iter().rev().map(Step::Enter));
                    }
                    TypeNode::Map(key, value) => {
                        stack.push(Step::Map(key.clone()));
                        stack.push(Step::Enter(value));
                    }
                    TypeNode::Record(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        stack.push(Step::Record(keys));
                        stack.extend(fields.values().rev().map(Step::Enter));
                    }
                    TypeNode::OpenRecord(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        stack.push(Step::OpenRecord(keys));
                        stack.extend(fields.values().rev().map(Step::Enter));
                    }
                    TypeNode::Any => built.push(CommandType::Any),
                    TypeNode::Opaque(name) => built.push(CommandType::opaque(name.clone())),
                    TypeNode::Pipe(_) => {
                        return Err("a command or pipe source type cannot hold a pipe".to_string());
                    }
                    scalar => built.push(CommandType::Scalar(scalar.to_boundary()?)),
                },
                Step::Result => {
                    let err = built.pop().expect("result err");
                    let ok = built.pop().expect("result ok");
                    built.push(CommandType::result(ok, err));
                }
                Step::List => {
                    let item = built.pop().expect("list");
                    built.push(CommandType::list(item));
                }
                Step::Tuple(len) => {
                    let start = built.len() - len;
                    let items = built.drain(start..).collect();
                    built.push(CommandType::tuple(items));
                }
                Step::Map(key) => {
                    let val = built.pop().expect("map val");
                    built.push(CommandType::map(key, val));
                }
                Step::Record(keys) => {
                    let start = built.len() - keys.len();
                    let fields = keys.into_iter().zip(built.drain(start..)).collect();
                    built.push(CommandType::record(fields));
                }
                Step::OpenRecord(keys) => {
                    let start = built.len() - keys.len();
                    let fields = keys.into_iter().zip(built.drain(start..)).collect();
                    built.push(CommandType::open_record(fields));
                }
            }
        }
        Ok(built.pop().expect("root command type"))
    }
}

impl Drop for TypeNode {
    #[inline]
    fn drop(&mut self) {
        if !self.has_children() {
            return;
        }
        let mut stack = Vec::new();
        self.take_children_into(&mut stack);
        while let Some(mut node) = stack.pop() {
            node.take_children_into(&mut stack);
        }
    }
}

impl Clone for TypeNode {
    fn clone(&self) -> Self {
        enum Step<'a> {
            Enter(&'a TypeNode),
            Option,
            Result,
            List,
            Pipe,
            ScriptOpaque(String),
            Tuple(usize),
            Map(KeyType),
            Record(Vec<String>),
            OpenRecord(Vec<String>),
            Enum {
                name: String,
                tags: Vec<(String, bool)>,
            },
        }

        let mut stack = vec![Step::Enter(self)];
        let mut built: Vec<TypeNode> = Vec::new();
        while let Some(step) = stack.pop() {
            match step {
                Step::Enter(cur) => match cur {
                    TypeNode::Int => built.push(TypeNode::Int),
                    TypeNode::Float => built.push(TypeNode::Float),
                    TypeNode::Bool => built.push(TypeNode::Bool),
                    TypeNode::Text => built.push(TypeNode::Text),
                    TypeNode::Bytes => built.push(TypeNode::Bytes),
                    TypeNode::Dyn => built.push(TypeNode::Dyn),
                    TypeNode::Unit => built.push(TypeNode::Unit),
                    TypeNode::Set(key) => built.push(TypeNode::Set(key.clone())),
                    TypeNode::Any => built.push(TypeNode::Any),
                    TypeNode::Opaque(name) => built.push(TypeNode::Opaque(name.clone())),
                    TypeNode::ScriptOpaque { name, inner } => {
                        stack.push(Step::ScriptOpaque(name.clone()));
                        stack.push(Step::Enter(inner));
                    }
                    TypeNode::Option(inner) => {
                        stack.push(Step::Option);
                        stack.push(Step::Enter(inner));
                    }
                    TypeNode::Result(ok, err) => {
                        stack.push(Step::Result);
                        stack.push(Step::Enter(err));
                        stack.push(Step::Enter(ok));
                    }
                    TypeNode::List(item) => {
                        stack.push(Step::List);
                        stack.push(Step::Enter(item));
                    }
                    TypeNode::Pipe(item) => {
                        stack.push(Step::Pipe);
                        stack.push(Step::Enter(item));
                    }
                    TypeNode::Tuple(items) => {
                        stack.push(Step::Tuple(items.len()));
                        stack.extend(items.iter().rev().map(Step::Enter));
                    }
                    TypeNode::Map(key, value) => {
                        stack.push(Step::Map(key.clone()));
                        stack.push(Step::Enter(value));
                    }
                    TypeNode::Record(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        stack.push(Step::Record(keys));
                        stack.extend(fields.values().rev().map(Step::Enter));
                    }
                    TypeNode::OpenRecord(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        stack.push(Step::OpenRecord(keys));
                        stack.extend(fields.values().rev().map(Step::Enter));
                    }
                    TypeNode::Enum { name, variants } => {
                        let tags: Vec<(String, bool)> = variants
                            .iter()
                            .map(|(tag, payload)| (tag.clone(), payload.is_some()))
                            .collect();
                        stack.push(Step::Enum {
                            name: name.clone(),
                            tags,
                        });
                        stack.extend(variants.values().rev().flatten().map(Step::Enter));
                    }
                },
                Step::Option => {
                    let inner = built.pop().expect("option");
                    built.push(TypeNode::Option(Box::new(inner)));
                }
                Step::Result => {
                    let err = built.pop().expect("result err");
                    let ok = built.pop().expect("result ok");
                    built.push(TypeNode::Result(Box::new(ok), Box::new(err)));
                }
                Step::List => {
                    let item = built.pop().expect("list");
                    built.push(TypeNode::List(Box::new(item)));
                }
                Step::Pipe => {
                    let item = built.pop().expect("pipe");
                    built.push(TypeNode::Pipe(Box::new(item)));
                }
                Step::ScriptOpaque(name) => {
                    let inner = built.pop().expect("script opaque inner");
                    built.push(TypeNode::ScriptOpaque {
                        name,
                        inner: Box::new(inner),
                    });
                }
                Step::Tuple(len) => {
                    let start = built.len() - len;
                    let items = built.drain(start..).collect();
                    built.push(TypeNode::Tuple(items));
                }
                Step::Map(key) => {
                    let val = built.pop().expect("map val");
                    built.push(TypeNode::Map(key, Box::new(val)));
                }
                Step::Record(keys) => {
                    let start = built.len() - keys.len();
                    let fields = keys.into_iter().zip(built.drain(start..)).collect();
                    built.push(TypeNode::Record(fields));
                }
                Step::OpenRecord(keys) => {
                    let start = built.len() - keys.len();
                    let fields = keys.into_iter().zip(built.drain(start..)).collect();
                    built.push(TypeNode::OpenRecord(fields));
                }
                Step::Enum { name, tags } => {
                    let payloads = tags.iter().filter(|(_, has)| *has).count();
                    let start = built.len() - payloads;
                    let mut variants = Variants::new();
                    {
                        let mut vals = built.drain(start..);
                        for (tag, has_payload) in tags {
                            let payload = if has_payload {
                                Some(vals.next().expect("variant payload"))
                            } else {
                                None
                            };
                            variants.insert(tag, payload);
                        }
                    }
                    built.push(TypeNode::Enum { name, variants });
                }
            }
        }
        built.pop().expect("root type node")
    }
}

impl PartialEq for TypeNode {
    fn eq(&self, other: &Self) -> bool {
        let mut stack = vec![(self, other)];
        while let Some((a, b)) = stack.pop() {
            match (a, b) {
                (TypeNode::Int, TypeNode::Int)
                | (TypeNode::Float, TypeNode::Float)
                | (TypeNode::Bool, TypeNode::Bool)
                | (TypeNode::Text, TypeNode::Text)
                | (TypeNode::Bytes, TypeNode::Bytes)
                | (TypeNode::Dyn, TypeNode::Dyn)
                | (TypeNode::Unit, TypeNode::Unit)
                | (TypeNode::Any, TypeNode::Any) => {}
                (TypeNode::Set(x), TypeNode::Set(y)) => {
                    if x != y {
                        return false;
                    }
                }
                (TypeNode::Opaque(x), TypeNode::Opaque(y)) => {
                    if x != y {
                        return false;
                    }
                }
                (
                    TypeNode::ScriptOpaque {
                        name: nx,
                        inner: ix,
                    },
                    TypeNode::ScriptOpaque {
                        name: ny,
                        inner: iy,
                    },
                ) => {
                    if nx != ny {
                        return false;
                    }
                    stack.push((ix, iy));
                }
                (TypeNode::Option(x), TypeNode::Option(y))
                | (TypeNode::List(x), TypeNode::List(y)) => stack.push((x, y)),
                (TypeNode::Result(okx, errx), TypeNode::Result(oky, erry)) => {
                    stack.push((errx, erry));
                    stack.push((okx, oky));
                }
                (TypeNode::Pipe(x), TypeNode::Pipe(y)) => stack.push((x, y)),
                (TypeNode::Map(kx, vx), TypeNode::Map(ky, vy)) => {
                    if kx != ky {
                        return false;
                    }
                    stack.push((vx, vy));
                }
                (TypeNode::Tuple(xs), TypeNode::Tuple(ys)) => {
                    if xs.len() != ys.len() {
                        return false;
                    }
                    stack.extend(xs.iter().zip(ys.iter()));
                }
                (TypeNode::Record(xs), TypeNode::Record(ys))
                | (TypeNode::OpenRecord(xs), TypeNode::OpenRecord(ys)) => {
                    if xs.len() != ys.len() {
                        return false;
                    }
                    for ((kx, vx), (ky, vy)) in xs.iter().zip(ys.iter()) {
                        if kx != ky {
                            return false;
                        }
                        stack.push((vx, vy));
                    }
                }
                (
                    TypeNode::Enum {
                        name: nx,
                        variants: vx,
                    },
                    TypeNode::Enum {
                        name: ny,
                        variants: vy,
                    },
                ) => {
                    if nx != ny || vx.len() != vy.len() {
                        return false;
                    }
                    for ((tx, px), (ty, py)) in vx.iter().zip(vy.iter()) {
                        if tx != ty {
                            return false;
                        }
                        match (px, py) {
                            (None, None) => {}
                            (Some(x), Some(y)) => stack.push((x, y)),
                            _ => return false,
                        }
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

impl Eq for TypeNode {}

impl fmt::Debug for TypeNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        enum Step<'a> {
            Node(&'a TypeNode),
            Text(&'static str),
            Key(&'a str),
            Opt(&'a Option<TypeNode>),
        }

        let mut stack = vec![Step::Node(self)];
        while let Some(step) = stack.pop() {
            match step {
                Step::Text(s) => f.write_str(s)?,
                Step::Key(k) => write!(f, "{k:?}: ")?,
                Step::Opt(None) => f.write_str("None")?,
                Step::Opt(Some(ty)) => {
                    f.write_str("Some(")?;
                    stack.push(Step::Text(")"));
                    stack.push(Step::Node(ty));
                }
                Step::Node(cur) => match cur {
                    TypeNode::Int => f.write_str("Int")?,
                    TypeNode::Float => f.write_str("Float")?,
                    TypeNode::Bool => f.write_str("Bool")?,
                    TypeNode::Text => f.write_str("Text")?,
                    TypeNode::Bytes => f.write_str("Bytes")?,
                    TypeNode::Dyn => f.write_str("Dyn")?,
                    TypeNode::Unit => f.write_str("Unit")?,
                    TypeNode::Any => f.write_str("Any")?,
                    TypeNode::Opaque(name) => write!(f, "Opaque({name:?})")?,
                    TypeNode::ScriptOpaque { name, inner } => {
                        write!(f, "ScriptOpaque {{ name: {name:?}, inner: ")?;
                        stack.push(Step::Text(" }"));
                        stack.push(Step::Node(inner));
                    }
                    TypeNode::Set(k) => write!(f, "Set({k:?})")?,
                    TypeNode::Option(inner) => {
                        f.write_str("Option(")?;
                        stack.push(Step::Text(")"));
                        stack.push(Step::Node(inner));
                    }
                    TypeNode::Result(ok, err) => {
                        f.write_str("Result(")?;
                        stack.push(Step::Text(")"));
                        stack.push(Step::Node(err));
                        stack.push(Step::Text(", "));
                        stack.push(Step::Node(ok));
                    }
                    TypeNode::List(item) => {
                        f.write_str("List(")?;
                        stack.push(Step::Text(")"));
                        stack.push(Step::Node(item));
                    }
                    TypeNode::Pipe(item) => {
                        f.write_str("Pipe(")?;
                        stack.push(Step::Text(")"));
                        stack.push(Step::Node(item));
                    }
                    TypeNode::Map(k, v) => {
                        write!(f, "Map({k:?}, ")?;
                        stack.push(Step::Text(")"));
                        stack.push(Step::Node(v));
                    }
                    TypeNode::Tuple(items) => {
                        f.write_str("Tuple([")?;
                        stack.push(Step::Text("])"));
                        for (i, item) in items.iter().enumerate().rev() {
                            stack.push(Step::Node(item));
                            if i > 0 {
                                stack.push(Step::Text(", "));
                            }
                        }
                    }
                    TypeNode::Record(fields) | TypeNode::OpenRecord(fields) => {
                        let label = if matches!(cur, TypeNode::Record(_)) {
                            "Record({"
                        } else {
                            "OpenRecord({"
                        };
                        f.write_str(label)?;
                        stack.push(Step::Text("})"));
                        for (i, (k, v)) in fields.iter().enumerate().rev() {
                            stack.push(Step::Node(v));
                            stack.push(Step::Key(k.as_str()));
                            if i > 0 {
                                stack.push(Step::Text(", "));
                            }
                        }
                    }
                    TypeNode::Enum { name, variants } => {
                        write!(f, "Enum {{ name: {name:?}, variants: {{")?;
                        stack.push(Step::Text("} }"));
                        for (i, (tag, payload)) in variants.iter().enumerate().rev() {
                            stack.push(Step::Opt(payload));
                            stack.push(Step::Key(tag.as_str()));
                            if i > 0 {
                                stack.push(Step::Text(", "));
                            }
                        }
                    }
                },
            }
        }
        Ok(())
    }
}

fn command_only(what: &str) -> String {
    format!("{what} is a command parameter type, not a boundary type")
}

impl fmt::Display for TypeNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        enum Frame<'a> {
            Close(&'static str),
            SpaceThen(&'a TypeNode),
            Tuple {
                items: std::slice::Iter<'a, TypeNode>,
            },
            Record {
                fields: std::collections::btree_map::Iter<'a, String, TypeNode>,
                open: bool,
                started: bool,
            },
        }

        fn push_node<'a>(
            mut node: &'a TypeNode,
            f: &mut fmt::Formatter<'_>,
            stack: &mut Vec<Frame<'a>>,
        ) -> fmt::Result {
            loop {
                match node {
                    TypeNode::Int => return f.write_str("int"),
                    TypeNode::Float => return f.write_str("float"),
                    TypeNode::Bool => return f.write_str("bool"),
                    TypeNode::Text => return f.write_str("text"),
                    TypeNode::Bytes => return f.write_str("bytes"),
                    TypeNode::Dyn => return f.write_str("dyn"),
                    TypeNode::Unit => return f.write_str("unit"),
                    TypeNode::Any => return f.write_str("any"),
                    TypeNode::Opaque(name) | TypeNode::ScriptOpaque { name, .. } => {
                        return f.write_str(name);
                    }
                    TypeNode::Set(key) => return write!(f, "(set {key})"),
                    TypeNode::Enum { name, .. } => return f.write_str(name),
                    TypeNode::Option(inner) => {
                        f.write_str("(option ")?;
                        stack.push(Frame::Close(")"));
                        node = inner;
                    }
                    TypeNode::Result(ok, err) => {
                        f.write_str("(result ")?;
                        stack.push(Frame::Close(")"));
                        stack.push(Frame::SpaceThen(err));
                        node = ok;
                    }
                    TypeNode::List(item) => {
                        f.write_str("(list ")?;
                        stack.push(Frame::Close(")"));
                        node = item;
                    }
                    TypeNode::Pipe(item) => {
                        f.write_str("(pipe ")?;
                        stack.push(Frame::Close(")"));
                        node = item;
                    }
                    TypeNode::Map(key, value) => {
                        write!(f, "(map {key} ")?;
                        stack.push(Frame::Close(")"));
                        node = value;
                    }
                    TypeNode::Tuple(items) => {
                        f.write_str("(tuple")?;
                        stack.push(Frame::Tuple {
                            items: items.iter(),
                        });
                        return Ok(());
                    }
                    TypeNode::Record(fields) => {
                        f.write_str("{")?;
                        stack.push(Frame::Record {
                            fields: fields.iter(),
                            open: false,
                            started: false,
                        });
                        return Ok(());
                    }
                    TypeNode::OpenRecord(fields) if fields.is_empty() => {
                        return f.write_str("{...}");
                    }
                    TypeNode::OpenRecord(fields) => {
                        f.write_str("{")?;
                        stack.push(Frame::Record {
                            fields: fields.iter(),
                            open: true,
                            started: false,
                        });
                        return Ok(());
                    }
                }
            }
        }

        let mut stack: Vec<Frame<'_>> = Vec::new();
        push_node(self, f, &mut stack)?;
        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Close(s) => f.write_str(s)?,
                Frame::SpaceThen(next) => {
                    f.write_str(" ")?;
                    push_node(next, f, &mut stack)?;
                }
                Frame::Tuple { mut items } => {
                    let Some(item) = items.next() else {
                        f.write_str(")")?;
                        continue;
                    };
                    f.write_str(" ")?;
                    stack.push(Frame::Tuple { items });
                    push_node(item, f, &mut stack)?;
                }
                Frame::Record {
                    mut fields,
                    open,
                    started,
                } => {
                    let Some((name, ty)) = fields.next() else {
                        if open {
                            f.write_str(if started { ", ...}" } else { "...}" })?;
                        } else {
                            f.write_str("}")?;
                        }
                        continue;
                    };
                    if started {
                        f.write_str(" ")?;
                    }
                    write!(f, ":{name} ")?;
                    stack.push(Frame::Record {
                        fields,
                        open,
                        started: true,
                    });
                    push_node(ty, f, &mut stack)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEEP: usize = 100_000;
    const SMALL_STACK_BYTES: usize = 256 * 1024;

    fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new()
            .stack_size(SMALL_STACK_BYTES)
            .spawn(f)
            .expect("spawns 256 KiB thread")
            .join()
            .expect("runs without overflowing 256 KiB stack")
    }

    #[derive(Clone, Copy)]
    enum Kind {
        Option,
        List,
        Tuple,
        Map,
        Record,
        OpenRecord,
        Enum,
        ScriptOpaque,
    }

    const EVERY_KIND: &[Kind] = &[
        Kind::Option,
        Kind::List,
        Kind::Tuple,
        Kind::Map,
        Kind::Record,
        Kind::OpenRecord,
        Kind::Enum,
        Kind::ScriptOpaque,
    ];

    const DISPLAY_KINDS: &[Kind] = &[
        Kind::Option,
        Kind::List,
        Kind::Tuple,
        Kind::Map,
        Kind::Record,
        Kind::OpenRecord,
    ];

    const CLOSED_KINDS: &[Kind] = &[
        Kind::Option,
        Kind::List,
        Kind::Tuple,
        Kind::Map,
        Kind::Record,
        Kind::Enum,
        Kind::ScriptOpaque,
    ];

    fn wrap(kind: Kind, inner: TypeNode) -> TypeNode {
        match kind {
            Kind::Option => TypeNode::Option(Box::new(inner)),
            Kind::List => TypeNode::List(Box::new(inner)),
            Kind::Tuple => TypeNode::Tuple(vec![inner, TypeNode::Bool]),
            Kind::Map => TypeNode::Map(KeyType::Int, Box::new(inner)),
            Kind::Record => TypeNode::Record(BTreeMap::from([("a".to_string(), inner)])),
            Kind::OpenRecord => TypeNode::OpenRecord(BTreeMap::from([("a".to_string(), inner)])),
            Kind::Enum => TypeNode::Enum {
                name: "E".to_string(),
                variants: BTreeMap::from([("V".to_string(), Some(inner))]),
            },
            Kind::ScriptOpaque => TypeNode::ScriptOpaque {
                name: "Wrap".to_string(),
                inner: Box::new(inner),
            },
        }
    }

    fn nested(levels: usize, leaf: TypeNode, kinds: &[Kind]) -> TypeNode {
        (0..levels).fold(leaf, |inner, level| wrap(kinds[level % kinds.len()], inner))
    }

    #[test]
    fn given_type_node_of_every_kind_nested_deep_when_dropped_on_a_256_kib_thread_then_every_level_is_freed()
     {
        let tree = nested(DEEP, TypeNode::Int, EVERY_KIND);
        on_small_stack(move || drop(tree));
    }

    #[test]
    fn given_type_node_of_every_kind_nested_deep_when_displayed_and_cloned_on_a_256_kib_thread_then_they_succeed_without_overflow()
     {
        let tree = nested(DEEP, TypeNode::Int, DISPLAY_KINDS);
        on_small_stack(move || {
            let text = tree.to_string();
            assert!(text.ends_with("int") || text.contains("int"));
            let cloned = tree.clone();
            assert!(tree == cloned);
            drop(cloned);
            drop(tree);
        });
    }

    #[test]
    fn given_deep_type_node_when_converted_to_boundary_and_command_on_a_256_kib_thread_then_round_trip_succeeds()
     {
        let tree = nested(DEEP, TypeNode::Int, CLOSED_KINDS);
        on_small_stack(move || {
            let bt = tree.to_boundary().expect("to_boundary");
            let back = TypeNode::from_boundary(&bt);
            assert!(back == tree);
            {
                let cmd = tree.to_command().expect("to_command");
                drop(cmd);
            }
            drop(bt);
            drop(back);
            drop(tree);
        });
    }
}
