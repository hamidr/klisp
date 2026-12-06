use crate::ast::Pos;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EffectOrigin {
    pub(crate) call: Arc<str>,
    pub(crate) pos: Pos,
}

#[derive(Clone, Debug)]
pub(crate) struct FailEffect {
    pub(crate) ty: Type,
    pub(crate) origin: Option<EffectOrigin>,
}

impl PartialEq for FailEffect {
    fn eq(&self, other: &Self) -> bool {
        self.ty == other.ty
    }
}

impl Eq for FailEffect {}

#[derive(Clone, Debug, Default)]
pub(crate) struct EffectRow {
    pub(crate) io: bool,
    pub(crate) io_origin: Option<EffectOrigin>,
    pub(crate) fails: Vec<FailEffect>,
    pub(crate) tail: Option<u32>,
    pub(crate) tail_origin: Option<EffectOrigin>,
}

impl PartialEq for EffectRow {
    fn eq(&self, other: &Self) -> bool {
        self.io == other.io && self.fails == other.fails && self.tail == other.tail
    }
}

impl Eq for EffectRow {}

impl EffectRow {
    pub(crate) fn pure() -> Self {
        Self::default()
    }

    #[allow(dead_code)]
    pub(crate) fn io(origin: Option<EffectOrigin>) -> Self {
        EffectRow {
            io: true,
            io_origin: origin,
            fails: Vec::new(),
            tail: None,
            tail_origin: None,
        }
    }

    pub(crate) fn fail(ty: Type, origin: Option<EffectOrigin>) -> Self {
        EffectRow {
            io: false,
            io_origin: None,
            fails: vec![FailEffect { ty, origin }],
            tail: None,
            tail_origin: None,
        }
    }

    pub(crate) fn open(tail: u32) -> Self {
        EffectRow {
            io: false,
            io_origin: None,
            fails: Vec::new(),
            tail: Some(tail),
            tail_origin: None,
        }
    }

    pub(crate) fn is_pure(&self) -> bool {
        !self.io && self.fails.is_empty() && self.tail.is_none()
    }

    pub(crate) fn union_concrete(&self, other: &EffectRow) -> EffectRow {
        let mut out = self.clone();
        out.union_concrete_in_place(other);
        out
    }

    pub(crate) fn union_concrete_in_place(&mut self, other: &EffectRow) {
        if other.io {
            if !self.io {
                self.io = true;
                self.io_origin = other.io_origin.clone();
            } else if self.io_origin.is_none() {
                self.io_origin = other.io_origin.clone();
            }
        }
        for f in &other.fails {
            if let Some(existing) = self.fails.iter_mut().find(|e| e.ty == f.ty) {
                if existing.origin.is_none() {
                    existing.origin = f.origin.clone();
                }
            } else {
                self.fails.push(f.clone());
            }
        }
        if self.tail.is_none() {
            self.tail = other.tail;
            self.tail_origin = other.tail_origin.clone();
        }
    }

    pub(crate) fn with_origin(mut self, call: Arc<str>, pos: Pos) -> Self {
        let origin = EffectOrigin { call, pos };
        if self.io {
            self.io_origin = Some(origin.clone());
        }
        for f in &mut self.fails {
            f.origin = Some(origin.clone());
        }
        if self.tail.is_some() {
            self.tail_origin = Some(origin);
        }
        self
    }

    pub(crate) fn canonical_fail_types(&self) -> Vec<Type> {
        let mut by_name: BTreeMap<String, Type> = BTreeMap::new();
        for f in &self.fails {
            by_name
                .entry(f.ty.to_string())
                .or_insert_with(|| f.ty.clone());
        }
        by_name.into_values().collect()
    }
}

impl fmt::Display for EffectRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_pure() {
            return Ok(());
        }
        let mut items: Vec<String> = Vec::new();
        if self.io {
            items.push("io".to_string());
        }
        let mut fail_names: BTreeSet<String> = BTreeSet::new();
        for fe in &self.fails {
            fail_names.insert(fe.ty.to_string());
        }
        for name in fail_names {
            items.push(format!("fail {name}"));
        }
        if items.is_empty() {
            write!(f, "! e")
        } else if self.tail.is_none() {
            write!(f, "! {{{}}}", items.join(", "))
        } else {
            write!(f, "! {{{} | e}}", items.join(", "))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Type {
    Var(u32),
    #[cfg(feature = "modules")]
    Skolem(u32, Arc<str>),
    Int,
    Float,
    Bool,
    Text,
    Char,
    Unit,
    List(Box<Type>),
    Map(Box<Type>, Box<Type>),
    Set(Box<Type>),
    Tuple(Vec<Type>),
    Record(BTreeMap<Arc<str>, Type>, Option<u32>),
    Option(Box<Type>),
    Enum(Arc<str>, BTreeMap<Arc<str>, Option<Type>>),
    #[cfg(feature = "io")]
    Io(Box<Type>),
    #[cfg(feature = "pipe")]
    Pipe(Box<Type>),
    Fn(Vec<Type>, Box<Type>, Box<EffectRow>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UnifyError {
    Mismatch,
    MissingField {
        field: Arc<str>,
        record: Type,
    },
    CyclicRow,
    EffectMismatch {
        effect: String,
        origin: Option<EffectOrigin>,
    },
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Var(_) => f.write_str("_"),
            #[cfg(feature = "modules")]
            Type::Skolem(_, name) => f.write_str(name),
            Type::Int => f.write_str("int"),
            Type::Float => f.write_str("float"),
            Type::Bool => f.write_str("bool"),
            Type::Text => f.write_str("text"),
            Type::Char => f.write_str("char"),
            Type::Unit => f.write_str("unit"),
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
            Type::Record(fields, tail) => {
                f.write_str("{")?;
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, ":{k} {v}")?;
                }
                if tail.is_some() {
                    if !fields.is_empty() {
                        f.write_str(" ")?;
                    }
                    f.write_str("| _")?;
                }
                f.write_str("}")
            }
            Type::Option(t) => write!(f, "(option {t})"),
            Type::Enum(name, _) => f.write_str(name),
            #[cfg(feature = "io")]
            Type::Io(t) => write!(f, "(io {t})"),
            #[cfg(feature = "pipe")]
            Type::Pipe(t) => write!(f, "(pipe {t})"),
            Type::Fn(args, ret, eff) => {
                f.write_str("(fn (")?;
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{a}")?;
                }
                if eff.is_pure() {
                    write!(f, ") {ret})")
                } else {
                    write!(f, ") {ret} {eff})")
                }
            }
        }
    }
}

pub(crate) fn free_vars(t: &Type, out: &mut BTreeSet<u32>) {
    match t {
        Type::Var(id) => {
            out.insert(*id);
        }
        Type::List(e) | Type::Set(e) | Type::Option(e) => free_vars(e, out),
        #[cfg(feature = "io")]
        Type::Io(e) => free_vars(e, out),
        #[cfg(feature = "pipe")]
        Type::Pipe(e) => free_vars(e, out),
        Type::Map(k, v) => {
            free_vars(k, out);
            free_vars(v, out);
        }
        Type::Tuple(ts) => {
            for e in ts {
                free_vars(e, out);
            }
        }
        Type::Record(fields, tail) => {
            for v in fields.values() {
                free_vars(v, out);
            }
            if let Some(id) = tail {
                out.insert(*id);
            }
        }
        Type::Enum(_, variants) => {
            for payload in variants.values().flatten() {
                free_vars(payload, out);
            }
        }
        Type::Fn(args, ret, eff) => {
            for a in args {
                free_vars(a, out);
            }
            free_vars(ret, out);
            for fe in &eff.fails {
                free_vars(&fe.ty, out);
            }
        }
        #[cfg(feature = "modules")]
        Type::Skolem(..) => {}
        Type::Int | Type::Float | Type::Bool | Type::Text | Type::Char | Type::Unit => {}
    }
}

pub(crate) fn free_effect_vars(t: &Type, out: &mut BTreeSet<u32>) {
    match t {
        Type::List(e) | Type::Set(e) | Type::Option(e) => free_effect_vars(e, out),
        #[cfg(feature = "io")]
        Type::Io(e) => free_effect_vars(e, out),
        #[cfg(feature = "pipe")]
        Type::Pipe(e) => free_effect_vars(e, out),
        Type::Map(k, v) => {
            free_effect_vars(k, out);
            free_effect_vars(v, out);
        }
        Type::Tuple(ts) => {
            for e in ts {
                free_effect_vars(e, out);
            }
        }
        Type::Record(fields, _) => {
            for v in fields.values() {
                free_effect_vars(v, out);
            }
        }
        Type::Enum(_, variants) => {
            for payload in variants.values().flatten() {
                free_effect_vars(payload, out);
            }
        }
        Type::Fn(args, ret, eff) => {
            for a in args {
                free_effect_vars(a, out);
            }
            free_effect_vars(ret, out);
            for fe in &eff.fails {
                free_effect_vars(&fe.ty, out);
            }
            if let Some(id) = eff.tail {
                out.insert(id);
            }
        }
        #[cfg(feature = "modules")]
        Type::Skolem(..) => {}
        Type::Var(_)
        | Type::Int
        | Type::Float
        | Type::Bool
        | Type::Text
        | Type::Char
        | Type::Unit => {}
    }
}

#[cfg(feature = "modules")]
pub(crate) fn contains_skolem(t: &Type) -> bool {
    match t {
        Type::Skolem(..) => true,
        Type::List(e) | Type::Set(e) | Type::Option(e) => contains_skolem(e),
        #[cfg(feature = "io")]
        Type::Io(e) => contains_skolem(e),
        #[cfg(feature = "pipe")]
        Type::Pipe(e) => contains_skolem(e),
        Type::Map(k, v) => contains_skolem(k) || contains_skolem(v),
        Type::Tuple(ts) => ts.iter().any(contains_skolem),
        Type::Record(fields, _) => fields.values().any(contains_skolem),
        Type::Enum(_, variants) => variants.values().flatten().any(contains_skolem),
        Type::Fn(args, ret, eff) => {
            args.iter().any(contains_skolem)
                || contains_skolem(ret)
                || eff.fails.iter().any(|fe| contains_skolem(&fe.ty))
        }
        Type::Var(_)
        | Type::Int
        | Type::Float
        | Type::Bool
        | Type::Text
        | Type::Char
        | Type::Unit => false,
    }
}

#[cfg(all(feature = "modules", feature = "io"))]
pub(crate) fn contains_open_record_type(t: &Type) -> bool {
    match t {
        Type::Record(fields, tail) => {
            tail.is_some() || fields.values().any(contains_open_record_type)
        }
        Type::List(e) | Type::Set(e) | Type::Option(e) | Type::Io(e) => {
            contains_open_record_type(e)
        }
        #[cfg(feature = "pipe")]
        Type::Pipe(e) => contains_open_record_type(e),
        Type::Map(k, v) => contains_open_record_type(k) || contains_open_record_type(v),
        Type::Tuple(ts) => ts.iter().any(contains_open_record_type),
        Type::Enum(_, variants) => variants.values().flatten().any(contains_open_record_type),
        Type::Fn(args, ret, eff) => {
            args.iter().any(contains_open_record_type)
                || contains_open_record_type(ret)
                || eff.fails.iter().any(|fe| contains_open_record_type(&fe.ty))
        }
        Type::Var(_)
        | Type::Skolem(..)
        | Type::Int
        | Type::Float
        | Type::Bool
        | Type::Text
        | Type::Char
        | Type::Unit => false,
    }
}

#[cfg(all(feature = "modules", feature = "io"))]
pub(crate) fn replace_skolems(t: &Type, map: &BTreeMap<u32, u32>) -> Type {
    match t {
        Type::Skolem(id, _) => match map.get(id) {
            Some(&var_id) => Type::Var(var_id),
            None => t.clone(),
        },
        Type::List(e) => Type::List(Box::new(replace_skolems(e, map))),
        Type::Map(k, v) => Type::Map(
            Box::new(replace_skolems(k, map)),
            Box::new(replace_skolems(v, map)),
        ),
        Type::Set(e) => Type::Set(Box::new(replace_skolems(e, map))),
        Type::Tuple(ts) => Type::Tuple(ts.iter().map(|e| replace_skolems(e, map)).collect()),
        Type::Record(fields, tail) => Type::Record(
            fields
                .iter()
                .map(|(k, v)| (Arc::clone(k), replace_skolems(v, map)))
                .collect(),
            *tail,
        ),
        Type::Option(e) => Type::Option(Box::new(replace_skolems(e, map))),
        Type::Enum(name, variants) => Type::Enum(
            Arc::clone(name),
            variants
                .iter()
                .map(|(tag, payload)| {
                    (
                        Arc::clone(tag),
                        payload.as_ref().map(|ty| replace_skolems(ty, map)),
                    )
                })
                .collect(),
        ),
        #[cfg(feature = "io")]
        Type::Io(e) => Type::Io(Box::new(replace_skolems(e, map))),
        #[cfg(feature = "pipe")]
        Type::Pipe(e) => Type::Pipe(Box::new(replace_skolems(e, map))),
        Type::Fn(args, ret, eff) => Type::Fn(
            args.iter().map(|a| replace_skolems(a, map)).collect(),
            Box::new(replace_skolems(ret, map)),
            Box::new(EffectRow {
                io: eff.io,
                io_origin: eff.io_origin.clone(),
                fails: eff
                    .fails
                    .iter()
                    .map(|fe| FailEffect {
                        ty: replace_skolems(&fe.ty, map),
                        origin: fe.origin.clone(),
                    })
                    .collect(),
                tail: eff.tail,
                tail_origin: eff.tail_origin.clone(),
            }),
        ),
        Type::Var(_)
        | Type::Int
        | Type::Float
        | Type::Bool
        | Type::Text
        | Type::Char
        | Type::Unit => t.clone(),
    }
}

pub(crate) fn substitute_vars_and_effects(
    t: &Type,
    map: &BTreeMap<u32, u32>,
    eff_map: &BTreeMap<u32, u32>,
) -> Type {
    match t {
        Type::Var(id) => Type::Var(*map.get(id).unwrap_or(id)),
        Type::List(e) => Type::List(Box::new(substitute_vars_and_effects(e, map, eff_map))),
        Type::Map(k, v) => Type::Map(
            Box::new(substitute_vars_and_effects(k, map, eff_map)),
            Box::new(substitute_vars_and_effects(v, map, eff_map)),
        ),
        Type::Set(e) => Type::Set(Box::new(substitute_vars_and_effects(e, map, eff_map))),
        Type::Tuple(ts) => Type::Tuple(
            ts.iter()
                .map(|e| substitute_vars_and_effects(e, map, eff_map))
                .collect(),
        ),
        Type::Record(fields, tail) => Type::Record(
            fields
                .iter()
                .map(|(k, v)| (Arc::clone(k), substitute_vars_and_effects(v, map, eff_map)))
                .collect(),
            tail.map(|id| *map.get(&id).unwrap_or(&id)),
        ),
        Type::Option(e) => Type::Option(Box::new(substitute_vars_and_effects(e, map, eff_map))),
        Type::Enum(name, variants) => Type::Enum(
            Arc::clone(name),
            variants
                .iter()
                .map(|(tag, payload)| {
                    (
                        Arc::clone(tag),
                        payload
                            .as_ref()
                            .map(|ty| substitute_vars_and_effects(ty, map, eff_map)),
                    )
                })
                .collect(),
        ),
        #[cfg(feature = "io")]
        Type::Io(e) => Type::Io(Box::new(substitute_vars_and_effects(e, map, eff_map))),
        #[cfg(feature = "pipe")]
        Type::Pipe(e) => Type::Pipe(Box::new(substitute_vars_and_effects(e, map, eff_map))),
        Type::Fn(args, ret, eff) => Type::Fn(
            args.iter()
                .map(|a| substitute_vars_and_effects(a, map, eff_map))
                .collect(),
            Box::new(substitute_vars_and_effects(ret, map, eff_map)),
            Box::new(EffectRow {
                io: eff.io,
                io_origin: eff.io_origin.clone(),
                fails: eff
                    .fails
                    .iter()
                    .map(|fe| FailEffect {
                        ty: substitute_vars_and_effects(&fe.ty, map, eff_map),
                        origin: fe.origin.clone(),
                    })
                    .collect(),
                tail: eff.tail.map(|id| *eff_map.get(&id).unwrap_or(&id)),
                tail_origin: eff.tail_origin.clone(),
            }),
        ),
        #[cfg(feature = "modules")]
        Type::Skolem(..) => t.clone(),
        Type::Int | Type::Float | Type::Bool | Type::Text | Type::Char | Type::Unit => t.clone(),
    }
}

#[cfg(test)]
pub(crate) fn substitute_vars(t: &Type, map: &BTreeMap<u32, u32>) -> Type {
    substitute_vars_and_effects(t, map, &BTreeMap::new())
}

#[derive(Default)]
pub(crate) struct Infer {
    subst: Vec<Option<Type>>,
    eff_subst: Vec<Option<EffectRow>>,
    #[cfg(feature = "modules")]
    next_skolem: u32,
    #[cfg(feature = "modules")]
    rigid_rows: BTreeSet<u32>,
    #[cfg(feature = "modules")]
    rigid_effect_rows: BTreeMap<u32, Arc<str>>,
}

impl Infer {
    pub(crate) fn fresh_var(&mut self) -> u32 {
        self.subst.push(None);
        u32::try_from(self.subst.len() - 1).unwrap_or(u32::MAX)
    }

    pub(crate) fn fresh_effect_var(&mut self) -> u32 {
        self.eff_subst.push(None);
        u32::try_from(self.eff_subst.len() - 1).unwrap_or(u32::MAX)
    }

    pub(crate) fn fresh(&mut self) -> Type {
        Type::Var(self.fresh_var())
    }

    #[cfg(feature = "modules")]
    pub(crate) fn fresh_skolem(&mut self, name: Arc<str>) -> (u32, Type) {
        let id = self.next_skolem;
        self.next_skolem = self.next_skolem.saturating_add(1);
        (id, Type::Skolem(id, name))
    }

    #[cfg(feature = "modules")]
    pub(crate) fn fresh_rigid_row(&mut self) -> u32 {
        let id = self.fresh_var();
        self.rigid_rows.insert(id);
        id
    }

    #[cfg(feature = "modules")]
    pub(crate) fn fresh_rigid_effect_var(&mut self, name: Arc<str>) -> u32 {
        let id = self.fresh_effect_var();
        self.rigid_effect_rows.insert(id, name);
        id
    }

    #[cfg(feature = "modules")]
    pub(crate) fn contains_rigid_row(&self, t: &Type) -> bool {
        match self.shallow(t) {
            Type::List(e) | Type::Set(e) | Type::Option(e) => self.contains_rigid_row(&e),
            #[cfg(feature = "io")]
            Type::Io(e) => self.contains_rigid_row(&e),
            #[cfg(feature = "pipe")]
            Type::Pipe(e) => self.contains_rigid_row(&e),
            Type::Map(k, v) => self.contains_rigid_row(&k) || self.contains_rigid_row(&v),
            Type::Tuple(ts) => ts.iter().any(|e| self.contains_rigid_row(e)),
            Type::Record(fields, tail) => {
                let (flat_fields, flat_tail) = self.flatten_record(&fields, tail);
                flat_tail.is_some_and(|id| self.is_rigid_row(id))
                    || flat_fields.values().any(|v| self.contains_rigid_row(v))
            }
            Type::Enum(_, variants) => variants
                .values()
                .flatten()
                .any(|ty| self.contains_rigid_row(ty)),
            Type::Fn(args, ret, eff) => {
                let flat_eff = self.flatten_effect_row(&eff);
                args.iter().any(|a| self.contains_rigid_row(a))
                    || self.contains_rigid_row(&ret)
                    || flat_eff.tail.is_some_and(|id| self.is_rigid_effect_row(id))
                    || flat_eff
                        .fails
                        .iter()
                        .any(|fe| self.contains_rigid_row(&fe.ty))
            }
            Type::Var(_)
            | Type::Skolem(..)
            | Type::Int
            | Type::Float
            | Type::Bool
            | Type::Text
            | Type::Char
            | Type::Unit => false,
        }
    }

    fn is_rigid_row(&self, id: u32) -> bool {
        #[cfg(feature = "modules")]
        {
            self.rigid_rows.contains(&id)
        }
        #[cfg(not(feature = "modules"))]
        {
            let _ = id;
            false
        }
    }

    fn is_rigid_effect_row(&self, id: u32) -> bool {
        #[cfg(feature = "modules")]
        {
            self.rigid_effect_rows.contains_key(&id)
        }
        #[cfg(not(feature = "modules"))]
        {
            let _ = id;
            false
        }
    }

    fn rigid_effect_row_name(&self, id: u32) -> String {
        #[cfg(feature = "modules")]
        {
            self.rigid_effect_rows
                .get(&id)
                .map_or_else(|| "effect row".to_string(), |n| n.to_string())
        }
        #[cfg(not(feature = "modules"))]
        {
            let _ = id;
            "effect row".to_string()
        }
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

    pub(crate) fn flatten_record(
        &self,
        fields: &BTreeMap<Arc<str>, Type>,
        tail: Option<u32>,
    ) -> (BTreeMap<Arc<str>, Type>, Option<u32>) {
        let mut out = fields.clone();
        let mut cur_tail = tail;
        while let Some(var) = cur_tail {
            match self.subst.get(var as usize).and_then(Option::as_ref) {
                None => break,
                Some(Type::Var(next)) => cur_tail = Some(*next),
                Some(Type::Record(more, next_tail)) => {
                    for (k, v) in more {
                        out.entry(Arc::clone(k)).or_insert_with(|| v.clone());
                    }
                    cur_tail = *next_tail;
                }
                Some(_) => break,
            }
        }
        (out, cur_tail)
    }

    pub(crate) fn resolve(&self, t: &Type) -> Type {
        match self.shallow(t) {
            Type::List(e) => Type::List(Box::new(self.resolve(&e))),
            Type::Map(k, v) => Type::Map(Box::new(self.resolve(&k)), Box::new(self.resolve(&v))),
            Type::Set(e) => Type::Set(Box::new(self.resolve(&e))),
            Type::Tuple(ts) => Type::Tuple(ts.iter().map(|e| self.resolve(e)).collect()),
            Type::Record(fields, tail) => {
                let (flat_fields, flat_tail) = self.flatten_record(&fields, tail);
                let resolved = flat_fields
                    .into_iter()
                    .map(|(k, v)| (k, self.resolve(&v)))
                    .collect();
                Type::Record(resolved, flat_tail)
            }
            Type::Option(e) => Type::Option(Box::new(self.resolve(&e))),
            Type::Enum(name, variants) => Type::Enum(
                name,
                variants
                    .into_iter()
                    .map(|(tag, payload)| (tag, payload.map(|ty| self.resolve(&ty))))
                    .collect(),
            ),
            #[cfg(feature = "io")]
            Type::Io(e) => Type::Io(Box::new(self.resolve(&e))),
            #[cfg(feature = "pipe")]
            Type::Pipe(e) => Type::Pipe(Box::new(self.resolve(&e))),
            Type::Fn(args, ret, eff) => Type::Fn(
                args.iter().map(|a| self.resolve(a)).collect(),
                Box::new(self.resolve(&ret)),
                Box::new(self.resolve_effect_row(&eff)),
            ),
            other => other,
        }
    }

    pub(crate) fn flatten_effect_row(&self, row: &EffectRow) -> EffectRow {
        let mut out = EffectRow {
            io: row.io,
            io_origin: row.io_origin.clone(),
            fails: Vec::new(),
            tail: None,
            tail_origin: row.tail_origin.clone(),
        };
        for fe in &row.fails {
            let resolved = self.resolve(&fe.ty);
            if let Some(existing) = out.fails.iter_mut().find(|e| e.ty == resolved) {
                if existing.origin.is_none() {
                    existing.origin = fe.origin.clone();
                }
            } else {
                out.fails.push(FailEffect {
                    ty: resolved,
                    origin: fe.origin.clone(),
                });
            }
        }
        let mut cur_tail = row.tail;
        let mut visited: BTreeSet<u32> = BTreeSet::new();
        while let Some(var) = cur_tail {
            if !visited.insert(var) {
                break;
            }
            match self.eff_subst.get(var as usize).and_then(Option::as_ref) {
                None => {
                    out.tail = Some(var);
                    break;
                }
                Some(bound) => {
                    if bound.io {
                        if !out.io {
                            out.io = true;
                            out.io_origin = bound.io_origin.clone();
                        } else if out.io_origin.is_none() {
                            out.io_origin = bound.io_origin.clone();
                        }
                    }
                    for fe in &bound.fails {
                        let resolved = self.resolve(&fe.ty);
                        if let Some(existing) = out.fails.iter_mut().find(|e| e.ty == resolved) {
                            if existing.origin.is_none() {
                                existing.origin = fe.origin.clone();
                            }
                        } else {
                            out.fails.push(FailEffect {
                                ty: resolved,
                                origin: fe.origin.clone(),
                            });
                        }
                    }
                    if out.tail_origin.is_none() {
                        out.tail_origin = bound.tail_origin.clone();
                    }
                    cur_tail = bound.tail;
                }
            }
        }
        if out.tail.is_none() {
            out.tail_origin = None;
        }
        out
    }

    pub(crate) fn union_effect_rows(
        &mut self,
        a: &EffectRow,
        b: &EffectRow,
    ) -> Result<EffectRow, UnifyError> {
        let a = self.flatten_effect_row(a);
        let b = self.flatten_effect_row(b);
        let mut out = EffectRow {
            io: a.io,
            io_origin: a.io_origin,
            fails: a.fails,
            tail: None,
            tail_origin: None,
        };
        out.union_concrete_in_place(&EffectRow {
            io: b.io,
            io_origin: b.io_origin,
            fails: b.fails,
            tail: None,
            tail_origin: None,
        });
        let (tail, tail_origin) = match (a.tail, b.tail) {
            (None, None) => (None, None),
            (Some(ra), None) => (Some(ra), a.tail_origin),
            (None, Some(rb)) => (Some(rb), b.tail_origin),
            (Some(ra), Some(rb)) if ra == rb => (Some(ra), a.tail_origin.or(b.tail_origin)),
            (Some(ra), Some(rb)) => {
                match (self.is_rigid_effect_row(ra), self.is_rigid_effect_row(rb)) {
                    (true, true) => {
                        return Err(UnifyError::EffectMismatch {
                            effect: self.rigid_effect_row_name(rb),
                            origin: b.tail_origin.or(a.tail_origin),
                        });
                    }
                    (true, false) => {
                        self.eff_subst[rb as usize] = Some(EffectRow::open(ra));
                        (Some(ra), a.tail_origin.or(b.tail_origin))
                    }
                    (false, true) => {
                        self.eff_subst[ra as usize] = Some(EffectRow::open(rb));
                        (Some(rb), b.tail_origin.or(a.tail_origin))
                    }
                    (false, false) => {
                        let shared = self.fresh_effect_var();
                        self.eff_subst[ra as usize] = Some(EffectRow::open(shared));
                        self.eff_subst[rb as usize] = Some(EffectRow::open(shared));
                        (Some(shared), a.tail_origin.or(b.tail_origin))
                    }
                }
            }
        };
        out.tail = tail;
        out.tail_origin = tail_origin;
        Ok(out)
    }

    pub(crate) fn resolve_effect_row(&self, row: &EffectRow) -> EffectRow {
        let mut flat = self.flatten_effect_row(row);
        flat.fails.sort_by_key(|a| a.ty.to_string());
        flat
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
            Type::Record(fields, tail) => {
                let (flat_fields, flat_tail) = self.flatten_record(&fields, tail);
                flat_tail == Some(id) || flat_fields.values().any(|v| self.occurs(id, v))
            }
            Type::Enum(_, variants) => variants.values().flatten().any(|ty| self.occurs(id, ty)),
            Type::Fn(args, ret, eff) => {
                let flat_eff = self.flatten_effect_row(&eff);
                args.iter().any(|a| self.occurs(id, a))
                    || self.occurs(id, &ret)
                    || flat_eff.fails.iter().any(|fe| self.occurs(id, &fe.ty))
            }
            _ => false,
        }
    }

    pub(crate) fn unify(&mut self, a: &Type, b: &Type) -> Result<(), UnifyError> {
        let a = self.shallow(a);
        let b = self.shallow(b);
        match (&a, &b) {
            (Type::Var(x), Type::Var(y)) if x == y => Ok(()),
            #[cfg(feature = "modules")]
            (Type::Skolem(x, _), Type::Skolem(y, _)) if x == y => Ok(()),
            (Type::Var(x), other) | (other, Type::Var(x)) => {
                if self.occurs(*x, other) {
                    return Err(if matches!(other, Type::Record(..)) {
                        UnifyError::CyclicRow
                    } else {
                        UnifyError::Mismatch
                    });
                }
                self.subst[*x as usize] = Some(other.clone());
                Ok(())
            }
            (Type::Int, Type::Int)
            | (Type::Float, Type::Float)
            | (Type::Bool, Type::Bool)
            | (Type::Text, Type::Text)
            | (Type::Char, Type::Char)
            | (Type::Unit, Type::Unit) => Ok(()),
            (Type::List(x), Type::List(y))
            | (Type::Set(x), Type::Set(y))
            | (Type::Option(x), Type::Option(y)) => self.unify(x, y),
            #[cfg(feature = "io")]
            (Type::Io(x), Type::Io(y)) => self.unify(x, y),
            #[cfg(feature = "pipe")]
            (Type::Pipe(x), Type::Pipe(y)) => self.unify(x, y),
            (Type::Map(k1, v1), Type::Map(k2, v2)) => {
                self.unify(k1, k2)?;
                self.unify(v1, v2)
            }
            (Type::Tuple(xs), Type::Tuple(ys)) => {
                if xs.len() != ys.len() {
                    return Err(UnifyError::Mismatch);
                }
                for (x, y) in xs.iter().zip(ys) {
                    self.unify(x, y)?;
                }
                Ok(())
            }
            (Type::Record(f1, t1), Type::Record(f2, t2)) => self.unify_rows(f1, *t1, f2, *t2),
            (Type::Enum(n1, v1), Type::Enum(n2, v2)) => {
                if n1 != n2 || v1.len() != v2.len() {
                    return Err(UnifyError::Mismatch);
                }
                for ((t1, p1), (t2, p2)) in v1.iter().zip(v2.iter()) {
                    if t1 != t2 {
                        return Err(UnifyError::Mismatch);
                    }
                    match (p1, p2) {
                        (None, None) => {}
                        (Some(x), Some(y)) => self.unify(x, y)?,
                        _ => return Err(UnifyError::Mismatch),
                    }
                }
                Ok(())
            }
            (Type::Fn(a1, r1, e1), Type::Fn(a2, r2, e2)) => {
                if a1.len() != a2.len() {
                    return Err(UnifyError::Mismatch);
                }
                for (x, y) in a1.iter().zip(a2) {
                    self.unify(x, y)?;
                }
                self.unify(r1, r2)?;
                self.unify_effect_rows(e1, e2)
            }
            _ => Err(UnifyError::Mismatch),
        }
    }

    fn first_effect_of(&self, row: &EffectRow) -> (String, Option<EffectOrigin>) {
        if row.io {
            ("io".to_string(), row.io_origin.clone())
        } else if let Some(fe) = row.fails.first() {
            (format!("fail {}", self.resolve(&fe.ty)), fe.origin.clone())
        } else {
            ("effect".to_string(), None)
        }
    }

    pub(crate) fn unify_effect_rows(
        &mut self,
        a: &EffectRow,
        b: &EffectRow,
    ) -> Result<(), UnifyError> {
        let a = self.flatten_effect_row(a);
        let b = self.flatten_effect_row(b);

        let only_a_io = a.io && !b.io;
        let only_b_io = b.io && !a.io;

        let mut matched_b = vec![false; b.fails.len()];
        let mut only_a_fails = Vec::new();
        for fa in &a.fails {
            if let Some((idx, _)) = b
                .fails
                .iter()
                .enumerate()
                .find(|(i, fb)| !matched_b[*i] && fb.ty == fa.ty)
            {
                matched_b[idx] = true;
            } else {
                only_a_fails.push(fa.clone());
            }
        }
        let mut only_b_fails = Vec::new();
        for (i, fb) in b.fails.iter().enumerate() {
            if !matched_b[i] {
                only_b_fails.push(fb.clone());
            }
        }

        // If either side has a single unresolved type variable and the other has
        // a single unmatched fail type, unify them before diffing tails.
        if only_a_fails.len() == 1
            && only_b_fails.len() == 1
            && (matches!(only_a_fails[0].ty, Type::Var(_))
                || matches!(only_b_fails[0].ty, Type::Var(_)))
        {
            self.unify(&only_a_fails[0].ty, &only_b_fails[0].ty)?;
            only_a_fails.clear();
            only_b_fails.clear();
        }

        let only_a = EffectRow {
            io: only_a_io,
            io_origin: if only_a_io { a.io_origin.clone() } else { None },
            fails: only_a_fails,
            tail: None,
            tail_origin: None,
        };
        let only_b = EffectRow {
            io: only_b_io,
            io_origin: if only_b_io { b.io_origin.clone() } else { None },
            fails: only_b_fails,
            tail: None,
            tail_origin: None,
        };

        match (a.tail, b.tail) {
            (None, None) => {
                if !only_a.is_pure() {
                    let (effect, origin) = self.first_effect_of(&only_a);
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                if !only_b.is_pure() {
                    let (effect, origin) = self.first_effect_of(&only_b);
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                Ok(())
            }
            (Some(ra), None) => {
                if !only_a.is_pure() {
                    let (effect, origin) = self.first_effect_of(&only_a);
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                if self.is_rigid_effect_row(ra) {
                    let (effect, origin) = if !only_b.is_pure() {
                        self.first_effect_of(&only_b)
                    } else {
                        (self.rigid_effect_row_name(ra), a.tail_origin)
                    };
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                self.eff_subst[ra as usize] = Some(only_b);
                Ok(())
            }
            (None, Some(rb)) => {
                if !only_b.is_pure() {
                    let (effect, origin) = self.first_effect_of(&only_b);
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                if self.is_rigid_effect_row(rb) {
                    let (effect, origin) = if !only_a.is_pure() {
                        self.first_effect_of(&only_a)
                    } else {
                        (self.rigid_effect_row_name(rb), b.tail_origin)
                    };
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                self.eff_subst[rb as usize] = Some(only_a);
                Ok(())
            }
            (Some(ra), Some(rb)) if ra == rb => {
                if !only_a.is_pure() || !only_b.is_pure() {
                    if self.is_rigid_effect_row(ra) {
                        let (effect, origin) = if !only_a.is_pure() {
                            self.first_effect_of(&only_a)
                        } else {
                            self.first_effect_of(&only_b)
                        };
                        return Err(UnifyError::EffectMismatch { effect, origin });
                    }
                    let rest = self.fresh_effect_var();
                    let mut bound = only_a.union_concrete(&only_b);
                    bound.tail = Some(rest);
                    self.eff_subst[ra as usize] = Some(bound);
                }
                Ok(())
            }
            (Some(ra), Some(rb)) => {
                match (self.is_rigid_effect_row(ra), self.is_rigid_effect_row(rb)) {
                    (true, true) => {
                        let (effect, origin) = if !only_a.is_pure() {
                            self.first_effect_of(&only_a)
                        } else if !only_b.is_pure() {
                            self.first_effect_of(&only_b)
                        } else {
                            (
                                self.rigid_effect_row_name(rb),
                                b.tail_origin.or(a.tail_origin),
                            )
                        };
                        return Err(UnifyError::EffectMismatch { effect, origin });
                    }
                    (true, false) => {
                        if !only_b.is_pure() {
                            let (effect, origin) = self.first_effect_of(&only_b);
                            return Err(UnifyError::EffectMismatch { effect, origin });
                        }
                        let mut bound = only_a;
                        bound.tail = Some(ra);
                        self.eff_subst[rb as usize] = Some(bound);
                        return Ok(());
                    }
                    (false, true) => {
                        if !only_a.is_pure() {
                            let (effect, origin) = self.first_effect_of(&only_a);
                            return Err(UnifyError::EffectMismatch { effect, origin });
                        }
                        let mut bound = only_b;
                        bound.tail = Some(rb);
                        self.eff_subst[ra as usize] = Some(bound);
                        return Ok(());
                    }
                    (false, false) => {}
                }
                if only_a.is_pure() && only_b.is_pure() {
                    self.eff_subst[ra as usize] = Some(EffectRow::open(rb));
                } else if only_a.is_pure() {
                    let mut bound = only_b;
                    bound.tail = Some(rb);
                    self.eff_subst[ra as usize] = Some(bound);
                } else if only_b.is_pure() {
                    let mut bound = only_a;
                    bound.tail = Some(ra);
                    self.eff_subst[rb as usize] = Some(bound);
                } else {
                    let rest = self.fresh_effect_var();
                    let mut ba = only_b;
                    ba.tail = Some(rest);
                    let mut bb = only_a;
                    bb.tail = Some(rest);
                    self.eff_subst[ra as usize] = Some(ba);
                    self.eff_subst[rb as usize] = Some(bb);
                }
                Ok(())
            }
        }
    }

    #[cfg(feature = "modules")]
    pub(crate) fn check_effect_subset(
        &mut self,
        found: &EffectRow,
        allowed: &EffectRow,
    ) -> Result<(), UnifyError> {
        let found = self.flatten_effect_row(found);
        let allowed = self.flatten_effect_row(allowed);
        if found.io && !allowed.io {
            return Err(UnifyError::EffectMismatch {
                effect: "io".to_string(),
                origin: found.io_origin,
            });
        }
        for ff in &found.fails {
            if allowed.fails.iter().any(|af| af.ty == ff.ty) {
                continue;
            }
            if matches!(ff.ty, Type::Var(_)) && allowed.fails.len() == 1 {
                self.unify(&ff.ty, &allowed.fails[0].ty)?;
                continue;
            }
            return Err(UnifyError::EffectMismatch {
                effect: format!("fail {}", self.resolve(&ff.ty)),
                origin: ff.origin.clone(),
            });
        }
        match (found.tail, allowed.tail) {
            (None, _) => Ok(()),
            (Some(rf), Some(ra)) if rf == ra => Ok(()),
            (Some(rf), Some(ra)) => {
                if self.is_rigid_effect_row(rf) {
                    return Err(UnifyError::EffectMismatch {
                        effect: self.rigid_effect_row_name(rf),
                        origin: found.tail_origin,
                    });
                }
                self.eff_subst[rf as usize] = Some(EffectRow::open(ra));
                Ok(())
            }
            (Some(rf), None) => {
                if self.is_rigid_effect_row(rf) {
                    return Err(UnifyError::EffectMismatch {
                        effect: self.rigid_effect_row_name(rf),
                        origin: found.tail_origin,
                    });
                }
                self.eff_subst[rf as usize] = Some(EffectRow::pure());
                Ok(())
            }
        }
    }

    pub(crate) fn unify_rows(
        &mut self,
        f1: &BTreeMap<Arc<str>, Type>,
        t1: Option<u32>,
        f2: &BTreeMap<Arc<str>, Type>,
        t2: Option<u32>,
    ) -> Result<(), UnifyError> {
        let (a_fields, a_tail) = self.flatten_record(f1, t1);
        let (b_fields, b_tail) = self.flatten_record(f2, t2);
        let mut common = Vec::new();
        let mut only_a = BTreeMap::new();
        let mut only_b = BTreeMap::new();
        for (k, va) in &a_fields {
            if let Some(vb) = b_fields.get(k) {
                common.push((va.clone(), vb.clone()));
            } else {
                only_a.insert(Arc::clone(k), va.clone());
            }
        }
        for (k, vb) in &b_fields {
            if !a_fields.contains_key(k) {
                only_b.insert(Arc::clone(k), vb.clone());
            }
        }
        for (va, vb) in common {
            self.unify(&va, &vb)?;
        }
        let a_bound = a_tail.is_some_and(|r| self.subst[r as usize].is_some());
        let b_bound = b_tail.is_some_and(|r| self.subst[r as usize].is_some());
        if a_bound || b_bound {
            return self.unify_rows(&only_a, a_tail, &only_b, b_tail);
        }
        self.bind_row_tails(&a_fields, a_tail, only_a, &b_fields, b_tail, only_b)
    }

    fn bind_row_tails(
        &mut self,
        a_fields: &BTreeMap<Arc<str>, Type>,
        a_tail: Option<u32>,
        only_a: BTreeMap<Arc<str>, Type>,
        b_fields: &BTreeMap<Arc<str>, Type>,
        b_tail: Option<u32>,
        only_b: BTreeMap<Arc<str>, Type>,
    ) -> Result<(), UnifyError> {
        match (a_tail, b_tail) {
            (None, None) => {
                if let Some(field) = only_a.keys().next() {
                    return Err(UnifyError::MissingField {
                        field: Arc::clone(field),
                        record: self.resolve(&Type::Record(b_fields.clone(), None)),
                    });
                }
                if let Some(field) = only_b.keys().next() {
                    return Err(UnifyError::MissingField {
                        field: Arc::clone(field),
                        record: self.resolve(&Type::Record(a_fields.clone(), None)),
                    });
                }
                Ok(())
            }
            (Some(ra), None) => {
                if let Some(field) = only_a.keys().next() {
                    return Err(UnifyError::MissingField {
                        field: Arc::clone(field),
                        record: self.resolve(&Type::Record(b_fields.clone(), None)),
                    });
                }
                if self.is_rigid_row(ra) {
                    return Err(UnifyError::Mismatch);
                }
                if only_b.values().any(|v| self.occurs(ra, v)) {
                    return Err(UnifyError::CyclicRow);
                }
                self.subst[ra as usize] = Some(Type::Record(only_b, None));
                Ok(())
            }
            (None, Some(rb)) => {
                if let Some(field) = only_b.keys().next() {
                    return Err(UnifyError::MissingField {
                        field: Arc::clone(field),
                        record: self.resolve(&Type::Record(a_fields.clone(), None)),
                    });
                }
                if self.is_rigid_row(rb) {
                    return Err(UnifyError::Mismatch);
                }
                if only_a.values().any(|v| self.occurs(rb, v)) {
                    return Err(UnifyError::CyclicRow);
                }
                self.subst[rb as usize] = Some(Type::Record(only_a, None));
                Ok(())
            }
            (Some(ra), Some(rb)) if ra == rb => {
                if only_a.is_empty() && only_b.is_empty() {
                    Ok(())
                } else {
                    Err(UnifyError::CyclicRow)
                }
            }
            (Some(ra), Some(rb)) => {
                match (self.is_rigid_row(ra), self.is_rigid_row(rb)) {
                    (true, true) => return Err(UnifyError::Mismatch),
                    (true, false) => {
                        if let Some(field) = only_b.keys().next() {
                            return Err(UnifyError::MissingField {
                                field: Arc::clone(field),
                                record: self.resolve(&Type::Record(a_fields.clone(), Some(ra))),
                            });
                        }
                        if only_a.values().any(|v| self.occurs(rb, v)) {
                            return Err(UnifyError::CyclicRow);
                        }
                        self.subst[rb as usize] = Some(if only_a.is_empty() {
                            Type::Var(ra)
                        } else {
                            Type::Record(only_a, Some(ra))
                        });
                        return Ok(());
                    }
                    (false, true) => {
                        if let Some(field) = only_a.keys().next() {
                            return Err(UnifyError::MissingField {
                                field: Arc::clone(field),
                                record: self.resolve(&Type::Record(b_fields.clone(), Some(rb))),
                            });
                        }
                        if only_b.values().any(|v| self.occurs(ra, v)) {
                            return Err(UnifyError::CyclicRow);
                        }
                        self.subst[ra as usize] = Some(if only_b.is_empty() {
                            Type::Var(rb)
                        } else {
                            Type::Record(only_b, Some(rb))
                        });
                        return Ok(());
                    }
                    (false, false) => {}
                }
                if only_b.values().any(|v| self.occurs(ra, v))
                    || only_a.values().any(|v| self.occurs(rb, v))
                {
                    return Err(UnifyError::CyclicRow);
                }
                if only_a.is_empty() && only_b.is_empty() {
                    self.subst[ra as usize] = Some(Type::Var(rb));
                } else if only_a.is_empty() {
                    self.subst[ra as usize] = Some(Type::Record(only_b, Some(rb)));
                } else if only_b.is_empty() {
                    self.subst[rb as usize] = Some(Type::Record(only_a, Some(ra)));
                } else {
                    let rest = self.fresh_var();
                    self.subst[ra as usize] = Some(Type::Record(only_b, Some(rest)));
                    self.subst[rb as usize] = Some(Type::Record(only_a, Some(rest)));
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(pairs: &[(&str, Type)], tail: Option<u32>) -> Type {
        let mut fields = BTreeMap::new();
        for (k, v) in pairs {
            fields.insert(Arc::from(*k), v.clone());
        }
        Type::Record(fields, tail)
    }

    #[test]
    fn record_display_formats_closed_and_open_records_in_sorted_key_order() {
        let closed = rec(&[("name", Type::Text), ("age", Type::Int)], None);
        assert_eq!(closed.to_string(), "{:age int :name text}");

        let open = rec(&[("age", Type::Int)], Some(0));
        assert_eq!(open.to_string(), "{:age int | _}");

        let empty_closed = rec(&[], None);
        assert_eq!(empty_closed.to_string(), "{}");

        let empty_open = rec(&[], Some(0));
        assert_eq!(empty_open.to_string(), "{| _}");
    }

    #[test]
    fn unify_rows_closed_records_match_or_report_missing_field_and_type_mismatch() {
        let mut inf = Infer::default();
        let a = rec(&[("age", Type::Int), ("name", Type::Text)], None);
        let b = rec(&[("name", Type::Text), ("age", Type::Int)], None);
        assert_eq!(inf.unify(&a, &b), Ok(()));

        let wrong_ty = rec(&[("age", Type::Text), ("name", Type::Text)], None);
        assert_eq!(inf.unify(&a, &wrong_ty), Err(UnifyError::Mismatch));

        let missing = rec(&[("name", Type::Text)], None);
        assert_eq!(
            inf.unify(&a, &missing),
            Err(UnifyError::MissingField {
                field: Arc::from("age"),
                record: missing.clone(),
            })
        );
        assert_eq!(
            inf.unify(&missing, &a),
            Err(UnifyError::MissingField {
                field: Arc::from("age"),
                record: missing,
            })
        );
    }

    #[test]
    fn unify_rows_open_and_closed_records_bind_tail_and_reject_missing_field() {
        let mut inf = Infer::default();
        let r = inf.fresh_var();
        let open = rec(&[("age", Type::Int)], Some(r));
        let closed = rec(&[("age", Type::Int), ("name", Type::Text)], None);
        assert_eq!(inf.unify(&open, &closed), Ok(()));
        assert_eq!(inf.resolve(&open), closed);

        let mut inf2 = Infer::default();
        let r2 = inf2.fresh_var();
        let open2 = rec(&[("age", Type::Int)], Some(r2));
        let lacking = rec(&[("name", Type::Text)], None);
        assert_eq!(
            inf2.unify(&open2, &lacking),
            Err(UnifyError::MissingField {
                field: Arc::from("age"),
                record: lacking.clone(),
            })
        );
        assert_eq!(
            inf2.unify(&lacking, &open2),
            Err(UnifyError::MissingField {
                field: Arc::from("age"),
                record: lacking,
            })
        );
    }

    #[test]
    fn unify_rows_two_open_records_merge_fields_and_share_fresh_tail() {
        let mut inf = Infer::default();
        let r1 = inf.fresh_var();
        let r2 = inf.fresh_var();
        let a = rec(&[("age", Type::Int)], Some(r1));
        let b = rec(&[("name", Type::Text)], Some(r2));
        assert_eq!(inf.unify(&a, &b), Ok(()));

        let ra = inf.resolve(&a);
        let rb = inf.resolve(&b);
        assert_eq!(ra, rb);
        assert_eq!(ra.to_string(), "{:age int :name text | _}");

        let full = rec(
            &[
                ("age", Type::Int),
                ("name", Type::Text),
                ("active", Type::Bool),
            ],
            None,
        );
        assert_eq!(inf.unify(&a, &full), Ok(()));
        assert_eq!(inf.resolve(&a), full);
        assert_eq!(inf.resolve(&b), full);
    }

    #[test]
    fn unify_rows_rejects_cyclic_rows_on_same_tail_and_occurs_check() {
        let mut inf = Infer::default();
        let r = inf.fresh_var();
        let a = rec(&[("age", Type::Int)], Some(r));
        let same_fields_same_tail = rec(&[("age", Type::Int)], Some(r));
        assert_eq!(inf.unify(&a, &same_fields_same_tail), Ok(()));

        let extra_same_tail = rec(&[("age", Type::Int), ("name", Type::Text)], Some(r));
        assert_eq!(inf.unify(&a, &extra_same_tail), Err(UnifyError::CyclicRow));

        let mut inf2 = Infer::default();
        let r1 = inf2.fresh_var();
        let r2 = inf2.fresh_var();
        let lhs = rec(&[("a", Type::Int)], Some(r1));
        let rhs = rec(&[("b", rec(&[("c", Type::Int)], Some(r1)))], Some(r2));
        assert_eq!(inf2.unify(&lhs, &rhs), Err(UnifyError::CyclicRow));

        let mut inf3 = Infer::default();
        let r3 = inf3.fresh_var();
        let open = rec(&[("a", Type::Int)], Some(r3));
        let nested_closed = rec(
            &[
                ("a", Type::Int),
                ("self", rec(&[("x", Type::Int)], Some(r3))),
            ],
            None,
        );
        assert_eq!(
            inf3.unify(&open, &nested_closed),
            Err(UnifyError::CyclicRow)
        );

        let mut inf4 = Infer::default();
        let v = inf4.fresh_var();
        assert_eq!(
            inf4.unify(&Type::Var(v), &rec(&[("a", Type::Int)], Some(v))),
            Err(UnifyError::CyclicRow)
        );
    }

    #[test]
    fn free_vars_and_substitute_vars_handle_record_fields_and_row_tails() {
        let r = rec(&[("age", Type::Var(1)), ("name", Type::Text)], Some(2));
        let mut fvs = BTreeSet::new();
        free_vars(&r, &mut fvs);
        assert_eq!(fvs, BTreeSet::from([1, 2]));

        let map = BTreeMap::from([(1, 10), (2, 20)]);
        let sub = substitute_vars(&r, &map);
        assert_eq!(
            sub,
            rec(&[("age", Type::Var(10)), ("name", Type::Text)], Some(20))
        );
    }

    fn enum_ty(name: &str, variants: &[(&str, Option<Type>)]) -> Type {
        let mut map = BTreeMap::new();
        for (tag, payload) in variants {
            map.insert(Arc::from(*tag), payload.clone());
        }
        Type::Enum(Arc::from(name), map)
    }

    #[test]
    fn enum_unification_is_nominal_and_checks_variant_shapes() {
        let mut inf = Infer::default();
        let user_id = enum_ty("UserId", &[("UserId", Some(Type::Int))]);
        let user_id_same = enum_ty("UserId", &[("UserId", Some(Type::Int))]);
        let order_id = enum_ty("OrderId", &[("UserId", Some(Type::Int))]);
        let wrong_payload = enum_ty("UserId", &[("UserId", Some(Type::Text))]);
        let wrong_tag = enum_ty("UserId", &[("Id", Some(Type::Int))]);

        assert_eq!(user_id.to_string(), "UserId");
        assert_eq!(inf.unify(&user_id, &user_id_same), Ok(()));
        assert_eq!(inf.unify(&user_id, &order_id), Err(UnifyError::Mismatch));
        assert_eq!(
            inf.unify(&user_id, &wrong_payload),
            Err(UnifyError::Mismatch)
        );
        assert_eq!(inf.unify(&user_id, &wrong_tag), Err(UnifyError::Mismatch));

        let v = inf.fresh();
        assert_eq!(inf.unify(&v, &user_id), Ok(()));
        assert_eq!(inf.resolve(&v), user_id);
    }
}
