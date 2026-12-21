use crate::ast::Pos;
use crate::dyn_val::DynVal;
use crate::eval::Stop;
use crate::lower::TypeAliases;
use crate::traverse::{DropDrain, Event, Traversal};
use crate::types::{TypeArena, TypeId, TypeNode};
use crate::value::{Key, OpaqueVal, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::sync::Arc;

/// Host-provided dynamic value codec for a registered nominal opaque type.
pub trait HostDynCodec: Send + Sync {
    /// Decodes a [`DynVal`] into the canonical byte payload of the opaque type.
    fn decode(&self, value: &DynVal) -> Result<Vec<u8>, String>;

    /// Encodes the canonical byte payload of the opaque type into a [`DynVal`].
    fn encode(&self, bytes: &[u8]) -> Result<DynVal, String>;
}

/// Compiled runtime schema for `(decode TypeExpr expr)` and `(encode expr)`.
pub(crate) enum DynSchema {
    Int,
    Float,
    Bool,
    Text,
    Unit,
    Dyn,
    Option(Box<DynSchema>),
    List(Box<DynSchema>),
    Tuple(Vec<DynSchema>),
    Record(Vec<(Arc<str>, DynSchema)>),
    Map(Box<DynSchema>),
    Enum {
        name: Arc<str>,
        variants: Vec<(Arc<str>, Option<DynSchema>)>,
    },
    Opaque(Arc<str>),
}

enum DynSchemaOrphans {
    One(Box<DynSchema>),
    List(Vec<DynSchema>),
    Record(Vec<(Arc<str>, DynSchema)>),
    Variants(Vec<(Arc<str>, Option<DynSchema>)>),
}

thread_local! {
    static DYN_SCHEMA_DRAIN: DropDrain<DynSchemaOrphans> = const { DropDrain::new() };
}

impl DynSchema {
    pub(crate) fn expected_name(&self) -> String {
        match self {
            DynSchema::Int => "int".to_string(),
            DynSchema::Float => "float".to_string(),
            DynSchema::Bool => "bool".to_string(),
            DynSchema::Text => "text".to_string(),
            DynSchema::Unit => "unit".to_string(),
            DynSchema::Dyn => "dyn".to_string(),
            DynSchema::Option(_) => "option".to_string(),
            DynSchema::List(_) => "list".to_string(),
            DynSchema::Tuple(elems) => format!("tuple({})", elems.len()),
            DynSchema::Record(_) => "record".to_string(),
            DynSchema::Map(_) => "map".to_string(),
            DynSchema::Enum { name, .. } => name.to_string(),
            DynSchema::Opaque(name) => name.to_string(),
        }
    }

    pub(crate) fn collect_opaque_codecs(&self, out: &mut BTreeSet<String>) {
        let mut walk: Traversal<&DynSchema, Infallible> = Traversal::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(s) => s,
                Event::Exit(never) => match never {},
            };
            match cur {
                DynSchema::Int
                | DynSchema::Float
                | DynSchema::Bool
                | DynSchema::Text
                | DynSchema::Unit
                | DynSchema::Dyn => {}
                DynSchema::Option(inner) | DynSchema::List(inner) | DynSchema::Map(inner) => {
                    walk.enter(inner);
                }
                DynSchema::Tuple(elems) => walk.enter_all(elems.iter()),
                DynSchema::Record(fields) => {
                    walk.enter_all(fields.iter().map(|(_, s)| s));
                }
                DynSchema::Enum { variants, .. } => {
                    for (_, payload) in variants {
                        if let Some(p) = payload {
                            walk.enter(p);
                        }
                    }
                }
                DynSchema::Opaque(name) => {
                    out.insert(name.to_string());
                }
            }
        }
    }

    pub(crate) fn from_type_id(
        arena: &TypeArena,
        aliases: &TypeAliases,
        root: TypeId,
        opaque_codecs: &BTreeSet<String>,
        form: &str,
    ) -> Result<DynSchema, String> {
        enum Exit {
            Option,
            List,
            Map,
            Tuple(usize),
            Record(Vec<Arc<str>>),
            Enum {
                name: Arc<str>,
                tags: Vec<(Arc<str>, bool)>,
            },
        }

        let mut walk: Traversal<TypeId, Exit> = Traversal::new();
        let mut built: Vec<DynSchema> = Vec::new();
        walk.enter(root);

        while let Some(event) = walk.next() {
            match event {
                Event::Enter(id) => match arena.node(id) {
                    TypeNode::Int => built.push(DynSchema::Int),
                    TypeNode::Float => built.push(DynSchema::Float),
                    TypeNode::Bool => built.push(DynSchema::Bool),
                    TypeNode::Text => built.push(DynSchema::Text),
                    TypeNode::Unit => built.push(DynSchema::Unit),
                    TypeNode::Dyn => built.push(DynSchema::Dyn),
                    TypeNode::Option(inner) => {
                        walk.exit(Exit::Option);
                        walk.enter(inner);
                    }
                    TypeNode::List(inner) => {
                        walk.exit(Exit::List);
                        walk.enter(inner);
                    }
                    TypeNode::Tuple { start, len } => {
                        let elems = arena.type_slice(start, len);
                        walk.exit(Exit::Tuple(elems.len()));
                        walk.enter_all(elems.iter().copied());
                    }
                    TypeNode::Record { start, len, tail } => {
                        if tail != u32::MAX {
                            return Err(format!("{form} does not support open record types"));
                        }
                        let fields = arena.field_slice(start, len);
                        let mut names = Vec::with_capacity(fields.len());
                        let mut tys = Vec::with_capacity(fields.len());
                        for &(name_id, ty) in fields {
                            names.push(Arc::from(arena.name(name_id)));
                            tys.push(ty);
                        }
                        walk.exit(Exit::Record(names));
                        walk.enter_all(tys);
                    }
                    TypeNode::Map(k, v) => {
                        if k != TypeId::TEXT {
                            return Err(format!(
                                "{form} only supports maps with `text` keys, found `{}`",
                                arena.render_type_for_diagnostic(k)
                            ));
                        }
                        walk.exit(Exit::Map);
                        walk.enter(v);
                    }
                    TypeNode::Enum { name, start, len } => {
                        let enum_name_str = arena.name(name);
                        let variants = arena.variant_slice(start, len);
                        let mut ordered: Vec<(u32, Arc<str>, Option<TypeId>)> = variants
                            .iter()
                            .enumerate()
                            .map(|(fallback_idx, &(tag_id, payload))| {
                                let tag_str = arena.name(tag_id);
                                let ord = aliases
                                    .ir()
                                    .lookup_str(enum_name_str)
                                    .and_then(|sid| aliases.ir().type_defs.get(&sid))
                                    .and_then(|entry| match entry {
                                        crate::ir::TypeDefEntry::Enum { enum_id, .. } => {
                                            aliases.ir().enum_variant_ordinal(*enum_id, tag_str)
                                        }
                                        _ => None,
                                    })
                                    .unwrap_or(u32::try_from(fallback_idx).unwrap_or(u32::MAX));
                                let p = (payload != u32::MAX).then_some(TypeId(payload));
                                (ord, Arc::from(tag_str), p)
                            })
                            .collect();
                        ordered.sort_by_key(|(ord, _, _)| *ord);
                        let mut tags = Vec::with_capacity(ordered.len());
                        let mut payloads = Vec::new();
                        for (_, tag, payload) in ordered {
                            tags.push((tag, payload.is_some()));
                            if let Some(p) = payload {
                                payloads.push(p);
                            }
                        }
                        walk.exit(Exit::Enum {
                            name: Arc::from(enum_name_str),
                            tags,
                        });
                        walk.enter_all(payloads);
                    }
                    TypeNode::Opaque(name_id) => {
                        let name = arena.name(name_id);
                        if aliases.is_script_opaque(name) {
                            return Err(format!(
                                "{form} does not support script-opaque type `{name}`"
                            ));
                        }
                        if !opaque_codecs.contains(name) {
                            return Err(format!(
                                "{form} requires an `opaque_dyn_codec` for host opaque type `{name}`"
                            ));
                        }
                        built.push(DynSchema::Opaque(Arc::from(name)));
                    }
                    TypeNode::Var(_) | TypeNode::Skolem(..) => {
                        return Err(format!(
                            "{form} requires a concrete monomorphic type; found unresolved type variable"
                        ));
                    }
                    TypeNode::Fn { .. } => {
                        return Err(format!("{form} does not support function types"));
                    }
                    TypeNode::Pipe(..) => {
                        return Err(format!("{form} does not support `pipe` types"));
                    }
                    TypeNode::Set(_) => {
                        return Err(format!("{form} does not support `set` types"));
                    }
                    TypeNode::Bytes => {
                        return Err(format!("{form} does not support `bytes` types"));
                    }
                    TypeNode::Char => {
                        return Err(format!("{form} does not support `char` types"));
                    }
                    TypeNode::Result(..) => {
                        return Err(format!("{form} does not support `result` types"));
                    }
                },
                Event::Exit(Exit::Option) => {
                    let inner = built.pop().expect("option inner schema");
                    built.push(DynSchema::Option(Box::new(inner)));
                }
                Event::Exit(Exit::List) => {
                    let inner = built.pop().expect("list inner schema");
                    built.push(DynSchema::List(Box::new(inner)));
                }
                Event::Exit(Exit::Map) => {
                    let inner = built.pop().expect("map value schema");
                    built.push(DynSchema::Map(Box::new(inner)));
                }
                Event::Exit(Exit::Tuple(len)) => {
                    let items = built.split_off(built.len().saturating_sub(len));
                    built.push(DynSchema::Tuple(items));
                }
                Event::Exit(Exit::Record(names)) => {
                    let vals = built.split_off(built.len().saturating_sub(names.len()));
                    let fields = names.into_iter().zip(vals).collect();
                    built.push(DynSchema::Record(fields));
                }
                Event::Exit(Exit::Enum { name, tags }) => {
                    let payload_count = tags.iter().filter(|(_, has)| *has).count();
                    let mut payloads = built
                        .split_off(built.len().saturating_sub(payload_count))
                        .into_iter();
                    let mut variants = Vec::with_capacity(tags.len());
                    for (tag, has_payload) in tags {
                        let p = if has_payload { payloads.next() } else { None };
                        variants.push((tag, p));
                    }
                    built.push(DynSchema::Enum { name, variants });
                }
            }
        }

        Ok(built.pop().expect("root dyn schema"))
    }

    #[cold]
    #[inline(never)]
    fn release_orphans(&mut self) {
        if let Some(orphans) = self.take_orphans() {
            orphans.release();
        }
    }

    fn take_orphans(&mut self) -> Option<DynSchemaOrphans> {
        match self {
            DynSchema::Option(inner) | DynSchema::List(inner) | DynSchema::Map(inner) => {
                let placeholder = Box::new(DynSchema::Unit);
                Some(DynSchemaOrphans::One(std::mem::replace(inner, placeholder)))
            }
            DynSchema::Tuple(items) if !items.is_empty() => {
                Some(DynSchemaOrphans::List(std::mem::take(items)))
            }
            DynSchema::Record(fields) if !fields.is_empty() => {
                Some(DynSchemaOrphans::Record(std::mem::take(fields)))
            }
            DynSchema::Enum { variants, .. } if !variants.is_empty() => {
                Some(DynSchemaOrphans::Variants(std::mem::take(variants)))
            }
            _ => None,
        }
    }
}

impl DynSchemaOrphans {
    fn release(self) {
        let mut orphans = Some(self);
        let _ = DYN_SCHEMA_DRAIN.try_with(|drain| {
            if let Some(orphans) = orphans.take() {
                drain.free(orphans);
            }
        });
        if let Some(orphans) = orphans {
            orphans.free_without_drain();
        }
    }

    fn free_without_drain(self) {
        let mut pending: Traversal<DynSchemaOrphans, Infallible> = Traversal::new();
        let mut schemas = Vec::new();
        pending.enter(self);
        while let Some(event) = pending.next() {
            let orphans = match event {
                Event::Enter(o) => o,
                Event::Exit(never) => match never {},
            };
            match orphans {
                DynSchemaOrphans::One(b) => schemas.push(*b),
                DynSchemaOrphans::List(v) => schemas.extend(v),
                DynSchemaOrphans::Record(fields) => {
                    schemas.extend(fields.into_iter().map(|(_, s)| s));
                }
                DynSchemaOrphans::Variants(vars) => {
                    schemas.extend(vars.into_iter().filter_map(|(_, s)| s));
                }
            }
            for mut schema in schemas.drain(..) {
                if let Some(children) = schema.take_orphans() {
                    pending.enter(children);
                }
            }
        }
    }
}

impl Drop for DynSchema {
    #[inline]
    fn drop(&mut self) {
        if matches!(
            self,
            DynSchema::Option(_) | DynSchema::List(_) | DynSchema::Map(_)
        ) || matches!(self, DynSchema::Tuple(v) if !v.is_empty())
            || matches!(self, DynSchema::Record(v) if !v.is_empty())
            || matches!(self, DynSchema::Enum { variants, .. } if !variants.is_empty())
        {
            self.release_orphans();
        }
    }
}

impl Clone for DynSchema {
    fn clone(&self) -> Self {
        enum Exit {
            Option,
            List,
            Map,
            Tuple(usize),
            Record(Vec<Arc<str>>),
            Enum {
                name: Arc<str>,
                tags: Vec<(Arc<str>, bool)>,
            },
        }
        let mut walk: Traversal<&DynSchema, Exit> = Traversal::new();
        let mut built: Vec<DynSchema> = Vec::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(cur) => match cur {
                    DynSchema::Int => built.push(DynSchema::Int),
                    DynSchema::Float => built.push(DynSchema::Float),
                    DynSchema::Bool => built.push(DynSchema::Bool),
                    DynSchema::Text => built.push(DynSchema::Text),
                    DynSchema::Unit => built.push(DynSchema::Unit),
                    DynSchema::Dyn => built.push(DynSchema::Dyn),
                    DynSchema::Opaque(n) => built.push(DynSchema::Opaque(Arc::clone(n))),
                    DynSchema::Option(inner) => {
                        walk.exit(Exit::Option);
                        walk.enter(inner);
                    }
                    DynSchema::List(inner) => {
                        walk.exit(Exit::List);
                        walk.enter(inner);
                    }
                    DynSchema::Map(inner) => {
                        walk.exit(Exit::Map);
                        walk.enter(inner);
                    }
                    DynSchema::Tuple(elems) => {
                        walk.exit(Exit::Tuple(elems.len()));
                        walk.enter_all(elems.iter());
                    }
                    DynSchema::Record(fields) => {
                        let names = fields.iter().map(|(k, _)| Arc::clone(k)).collect();
                        walk.exit(Exit::Record(names));
                        walk.enter_all(fields.iter().map(|(_, s)| s));
                    }
                    DynSchema::Enum { name, variants } => {
                        let tags = variants
                            .iter()
                            .map(|(t, p)| (Arc::clone(t), p.is_some()))
                            .collect();
                        walk.exit(Exit::Enum {
                            name: Arc::clone(name),
                            tags,
                        });
                        walk.enter_all(variants.iter().filter_map(|(_, p)| p.as_ref()));
                    }
                },
                Event::Exit(Exit::Option) => {
                    let inner = built.pop().expect("clone option");
                    built.push(DynSchema::Option(Box::new(inner)));
                }
                Event::Exit(Exit::List) => {
                    let inner = built.pop().expect("clone list");
                    built.push(DynSchema::List(Box::new(inner)));
                }
                Event::Exit(Exit::Map) => {
                    let inner = built.pop().expect("clone map");
                    built.push(DynSchema::Map(Box::new(inner)));
                }
                Event::Exit(Exit::Tuple(len)) => {
                    let items = built.split_off(built.len().saturating_sub(len));
                    built.push(DynSchema::Tuple(items));
                }
                Event::Exit(Exit::Record(names)) => {
                    let vals = built.split_off(built.len().saturating_sub(names.len()));
                    built.push(DynSchema::Record(names.into_iter().zip(vals).collect()));
                }
                Event::Exit(Exit::Enum { name, tags }) => {
                    let payload_count = tags.iter().filter(|(_, has)| *has).count();
                    let mut payloads = built
                        .split_off(built.len().saturating_sub(payload_count))
                        .into_iter();
                    let mut variants = Vec::with_capacity(tags.len());
                    for (tag, has_payload) in tags {
                        let p = if has_payload { payloads.next() } else { None };
                        variants.push((tag, p));
                    }
                    built.push(DynSchema::Enum { name, variants });
                }
            }
        }
        built.pop().expect("clone root")
    }
}

impl PartialEq for DynSchema {
    fn eq(&self, other: &DynSchema) -> bool {
        let mut walk: Traversal<(&DynSchema, &DynSchema), Infallible> = Traversal::new();
        walk.enter((self, other));
        while let Some(event) = walk.next() {
            let (a, b) = match event {
                Event::Enter(pair) => pair,
                Event::Exit(never) => match never {},
            };
            match (a, b) {
                (DynSchema::Int, DynSchema::Int)
                | (DynSchema::Float, DynSchema::Float)
                | (DynSchema::Bool, DynSchema::Bool)
                | (DynSchema::Text, DynSchema::Text)
                | (DynSchema::Unit, DynSchema::Unit)
                | (DynSchema::Dyn, DynSchema::Dyn) => {}
                (DynSchema::Opaque(x), DynSchema::Opaque(y)) if x == y => {}
                (DynSchema::Option(x), DynSchema::Option(y))
                | (DynSchema::List(x), DynSchema::List(y))
                | (DynSchema::Map(x), DynSchema::Map(y)) => walk.enter((x, y)),
                (DynSchema::Tuple(x), DynSchema::Tuple(y)) if x.len() == y.len() => {
                    walk.enter_all(x.iter().zip(y.iter()));
                }
                (DynSchema::Record(x), DynSchema::Record(y)) if x.len() == y.len() => {
                    for ((kx, vx), (ky, vy)) in x.iter().zip(y.iter()) {
                        if kx != ky {
                            return false;
                        }
                        walk.enter((vx, vy));
                    }
                }
                (
                    DynSchema::Enum {
                        name: nx,
                        variants: vx,
                    },
                    DynSchema::Enum {
                        name: ny,
                        variants: vy,
                    },
                ) if nx == ny && vx.len() == vy.len() => {
                    for ((tx, px), (ty, py)) in vx.iter().zip(vy.iter()) {
                        if tx != ty {
                            return false;
                        }
                        match (px, py) {
                            (None, None) => {}
                            (Some(sx), Some(sy)) => walk.enter((sx, sy)),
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

impl Eq for DynSchema {}

impl fmt::Debug for DynSchema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DynSchema({})", self.expected_name())
    }
}

fn find_codec<'a>(
    opaque_codecs: &[String],
    handlers: &'a [Arc<dyn HostDynCodec>],
    name: &str,
) -> Option<&'a Arc<dyn HostDynCodec>> {
    opaque_codecs
        .binary_search_by(|s| s.as_str().cmp(name))
        .ok()
        .and_then(|idx| handlers.get(idx))
}

fn build_decode_error(
    path: &[Arc<str>],
    expected: String,
    found: String,
    charge: &mut impl FnMut(usize) -> Result<(), Stop>,
) -> Result<Value, Stop> {
    let mut bytes = std::mem::size_of::<Value>().saturating_mul(path.len().saturating_add(4));
    for seg in path {
        bytes = bytes.saturating_add(seg.len());
    }
    bytes = bytes
        .saturating_add(expected.len())
        .saturating_add(found.len());
    charge(bytes)?;
    let path_list = Value::list(path.iter().map(|s| Value::Text(Arc::clone(s))).collect());
    let rec = Value::record(BTreeMap::from([
        (Arc::from("expected"), Value::Text(Arc::from(expected))),
        (Arc::from("found"), Value::Text(Arc::from(found))),
        (Arc::from("path"), path_list),
    ]));
    Ok(Value::err(rec))
}

pub(crate) fn decode_dyn(
    schema: &DynSchema,
    root: &DynVal,
    opaque_codecs: &[String],
    handlers: &[Arc<dyn HostDynCodec>],
    mut charge: impl FnMut(usize) -> Result<(), Stop>,
) -> Result<Value, Stop> {
    enum Step<'a> {
        Enter(&'a DynSchema, &'a DynVal),
        PushPath(Arc<str>),
        PopPath,
        PushValue(Value),
        WrapSome,
        BuildList(usize),
        BuildTuple(usize),
        BuildRecord(Vec<Arc<str>>),
        BuildMap(Vec<Arc<str>>),
        BuildVariant {
            enum_name: Arc<str>,
            tag: Arc<str>,
            ordinal: u32,
        },
    }

    let mut stack: Vec<Step<'_>> = vec![Step::Enter(schema, root)];
    let mut path: Vec<Arc<str>> = Vec::new();
    let mut built: Vec<Value> = Vec::new();

    while let Some(step) = stack.pop() {
        match step {
            Step::PushPath(seg) => path.push(seg),
            Step::PopPath => {
                path.pop();
            }
            Step::PushValue(v) => built.push(v),
            Step::WrapSome => {
                let inner = built.pop().expect("option inner value");
                charge(std::mem::size_of::<Value>())?;
                built.push(Value::some(inner));
            }
            Step::BuildList(len) => {
                let items = built.split_off(built.len().saturating_sub(len));
                charge(len.saturating_mul(std::mem::size_of::<Value>()))?;
                built.push(Value::list(items));
            }
            Step::BuildTuple(len) => {
                let items = built.split_off(built.len().saturating_sub(len));
                charge(len.saturating_mul(std::mem::size_of::<Value>()))?;
                built.push(Value::tuple(items));
            }
            Step::BuildRecord(names) => {
                let vals = built.split_off(built.len().saturating_sub(names.len()));
                let mut bytes = names
                    .len()
                    .saturating_mul(std::mem::size_of::<Value>().saturating_add(16));
                let mut map = BTreeMap::new();
                for (k, v) in names.into_iter().zip(vals) {
                    bytes = bytes.saturating_add(k.len());
                    map.insert(k, v);
                }
                charge(bytes)?;
                built.push(Value::record(map));
            }
            Step::BuildMap(keys) => {
                let vals = built.split_off(built.len().saturating_sub(keys.len()));
                let mut bytes = keys
                    .len()
                    .saturating_mul(std::mem::size_of::<Value>().saturating_add(32));
                let mut entries = Vec::with_capacity(keys.len());
                for (k, v) in keys.into_iter().zip(vals) {
                    bytes = bytes.saturating_add(k.len());
                    entries.push((Key::Text(k), v));
                }
                charge(bytes)?;
                built.push(Value::map(entries));
            }
            Step::BuildVariant {
                enum_name,
                tag,
                ordinal,
            } => {
                let payload = built.pop().expect("variant payload");
                charge(
                    std::mem::size_of::<Value>()
                        .saturating_add(enum_name.len())
                        .saturating_add(tag.len()),
                )?;
                built.push(Value::variant_with_ordinal(
                    enum_name,
                    tag,
                    ordinal,
                    Some(payload),
                ));
            }
            Step::Enter(s, v) => match s {
                DynSchema::Int => match v {
                    DynVal::Int(n) => built.push(Value::Int(*n)),
                    _ => {
                        return build_decode_error(
                            &path,
                            "int".to_string(),
                            v.kind_name().to_string(),
                            &mut charge,
                        );
                    }
                },
                DynSchema::Float => match v {
                    DynVal::Float(x) => built.push(Value::Float(*x)),
                    DynVal::Int(n) => built.push(Value::Float(*n as f64)),
                    _ => {
                        return build_decode_error(
                            &path,
                            "float".to_string(),
                            v.kind_name().to_string(),
                            &mut charge,
                        );
                    }
                },
                DynSchema::Bool => match v {
                    DynVal::Bool(b) => built.push(Value::Bool(*b)),
                    _ => {
                        return build_decode_error(
                            &path,
                            "bool".to_string(),
                            v.kind_name().to_string(),
                            &mut charge,
                        );
                    }
                },
                DynSchema::Text => match v {
                    DynVal::Text(t) => {
                        charge(t.len())?;
                        built.push(Value::Text(Arc::clone(t)));
                    }
                    _ => {
                        return build_decode_error(
                            &path,
                            "text".to_string(),
                            v.kind_name().to_string(),
                            &mut charge,
                        );
                    }
                },
                DynSchema::Unit => match v {
                    DynVal::Null => built.push(Value::Unit),
                    _ => {
                        return build_decode_error(
                            &path,
                            "unit".to_string(),
                            v.kind_name().to_string(),
                            &mut charge,
                        );
                    }
                },
                DynSchema::Dyn => {
                    charge(v.heap_bytes())?;
                    built.push(Value::dyn_val(v.clone()));
                }
                DynSchema::Option(inner) => match v {
                    DynVal::Null => built.push(Value::nil()),
                    _ => {
                        stack.push(Step::WrapSome);
                        stack.push(Step::Enter(inner, v));
                    }
                },
                DynSchema::List(inner) => match v {
                    DynVal::Array(items) => {
                        stack.push(Step::BuildList(items.len()));
                        for (i, item) in items.iter().enumerate().rev() {
                            stack.push(Step::PopPath);
                            stack.push(Step::Enter(inner, item));
                            stack.push(Step::PushPath(Arc::from(format!("[{i}]"))));
                        }
                    }
                    _ => {
                        return build_decode_error(
                            &path,
                            "list".to_string(),
                            v.kind_name().to_string(),
                            &mut charge,
                        );
                    }
                },
                DynSchema::Tuple(elems) => match v {
                    DynVal::Array(items) if items.len() == elems.len() => {
                        stack.push(Step::BuildTuple(elems.len()));
                        for (i, (item, elem_schema)) in
                            items.iter().zip(elems.iter()).enumerate().rev()
                        {
                            stack.push(Step::PopPath);
                            stack.push(Step::Enter(elem_schema, item));
                            stack.push(Step::PushPath(Arc::from(format!("[{i}]"))));
                        }
                    }
                    DynVal::Array(items) => {
                        return build_decode_error(
                            &path,
                            format!("tuple({})", elems.len()),
                            format!("array({})", items.len()),
                            &mut charge,
                        );
                    }
                    _ => {
                        return build_decode_error(
                            &path,
                            format!("tuple({})", elems.len()),
                            v.kind_name().to_string(),
                            &mut charge,
                        );
                    }
                },
                DynSchema::Record(fields) => match v {
                    DynVal::Object(entries) => {
                        let names: Vec<Arc<str>> =
                            fields.iter().map(|(k, _)| Arc::clone(k)).collect();
                        stack.push(Step::BuildRecord(names));
                        for (field_name, field_schema) in fields.iter().rev() {
                            match entries.get(field_name.as_ref()) {
                                Some(field_val) => {
                                    stack.push(Step::PopPath);
                                    stack.push(Step::Enter(field_schema, field_val));
                                    stack.push(Step::PushPath(Arc::clone(field_name)));
                                }
                                None if matches!(field_schema, DynSchema::Option(_)) => {
                                    stack.push(Step::PushValue(Value::nil()));
                                }
                                None => {
                                    path.push(Arc::clone(field_name));
                                    return build_decode_error(
                                        &path,
                                        field_schema.expected_name(),
                                        "missing".to_string(),
                                        &mut charge,
                                    );
                                }
                            }
                        }
                    }
                    _ => {
                        return build_decode_error(
                            &path,
                            "record".to_string(),
                            v.kind_name().to_string(),
                            &mut charge,
                        );
                    }
                },
                DynSchema::Map(val_schema) => match v {
                    DynVal::Object(entries) => {
                        let keys: Vec<Arc<str>> = entries.keys().map(Arc::clone).collect();
                        stack.push(Step::BuildMap(keys));
                        for (k, val) in entries.iter().rev() {
                            stack.push(Step::PopPath);
                            stack.push(Step::Enter(val_schema, val));
                            stack.push(Step::PushPath(Arc::clone(k)));
                        }
                    }
                    _ => {
                        return build_decode_error(
                            &path,
                            "map".to_string(),
                            v.kind_name().to_string(),
                            &mut charge,
                        );
                    }
                },
                DynSchema::Enum { name, variants } => match v {
                    DynVal::Text(tag) => {
                        match variants
                            .iter()
                            .enumerate()
                            .find(|(_, (t, _))| t.as_ref() == tag.as_ref())
                        {
                            Some((ordinal, (t, None))) => {
                                charge(
                                    std::mem::size_of::<Value>()
                                        .saturating_add(name.len())
                                        .saturating_add(t.len()),
                                )?;
                                built.push(Value::variant_with_ordinal(
                                    Arc::clone(name),
                                    Arc::clone(t),
                                    u32::try_from(ordinal).unwrap_or(u32::MAX),
                                    None,
                                ));
                            }
                            Some((_, (_, Some(_)))) => {
                                return build_decode_error(
                                    &path,
                                    name.to_string(),
                                    format!("unit tag `{tag}`"),
                                    &mut charge,
                                );
                            }
                            None => {
                                return build_decode_error(
                                    &path,
                                    name.to_string(),
                                    format!("unknown tag `{tag}`"),
                                    &mut charge,
                                );
                            }
                        }
                    }
                    DynVal::Object(entries) => match entries.get("tag").map(Arc::as_ref) {
                        Some(DynVal::Text(tag)) => {
                            match variants
                                .iter()
                                .enumerate()
                                .find(|(_, (t, _))| t.as_ref() == tag.as_ref())
                            {
                                Some((ordinal, (t, Some(payload_schema)))) => {
                                    match entries.get("value") {
                                        Some(payload_val) => {
                                            stack.push(Step::BuildVariant {
                                                enum_name: Arc::clone(name),
                                                tag: Arc::clone(t),
                                                ordinal: u32::try_from(ordinal).unwrap_or(u32::MAX),
                                            });
                                            stack.push(Step::PopPath);
                                            stack.push(Step::Enter(payload_schema, payload_val));
                                            stack.push(Step::PushPath(Arc::from("value")));
                                        }
                                        None => {
                                            path.push(Arc::from("value"));
                                            return build_decode_error(
                                                &path,
                                                payload_schema.expected_name(),
                                                "missing".to_string(),
                                                &mut charge,
                                            );
                                        }
                                    }
                                }
                                Some((_, (_, None))) => {
                                    return build_decode_error(
                                        &path,
                                        name.to_string(),
                                        format!("object for unit variant `{tag}`"),
                                        &mut charge,
                                    );
                                }
                                None => {
                                    path.push(Arc::from("tag"));
                                    return build_decode_error(
                                        &path,
                                        name.to_string(),
                                        format!("unknown tag `{tag}`"),
                                        &mut charge,
                                    );
                                }
                            }
                        }
                        Some(other) => {
                            path.push(Arc::from("tag"));
                            return build_decode_error(
                                &path,
                                "text".to_string(),
                                other.kind_name().to_string(),
                                &mut charge,
                            );
                        }
                        None => {
                            path.push(Arc::from("tag"));
                            return build_decode_error(
                                &path,
                                "text".to_string(),
                                "missing".to_string(),
                                &mut charge,
                            );
                        }
                    },
                    _ => {
                        return build_decode_error(
                            &path,
                            name.to_string(),
                            v.kind_name().to_string(),
                            &mut charge,
                        );
                    }
                },
                DynSchema::Opaque(name) => {
                    let Some(codec) = find_codec(opaque_codecs, handlers, name) else {
                        return build_decode_error(
                            &path,
                            name.to_string(),
                            format!("missing opaque dyn codec `{name}`"),
                            &mut charge,
                        );
                    };
                    match codec.decode(v) {
                        Ok(bytes) => {
                            charge(
                                std::mem::size_of::<OpaqueVal>()
                                    .saturating_add(name.len())
                                    .saturating_add(bytes.len()),
                            )?;
                            built.push(Value::opaque_bytes(Arc::clone(name), bytes));
                        }
                        Err(msg) => {
                            return build_decode_error(&path, name.to_string(), msg, &mut charge);
                        }
                    }
                }
            },
        }
    }

    let result = built.pop().expect("decoded root value");
    charge(std::mem::size_of::<Value>())?;
    Ok(Value::ok(result))
}

pub(crate) fn encode_dyn(
    schema: &DynSchema,
    root: &Value,
    opaque_codecs: &[String],
    handlers: &[Arc<dyn HostDynCodec>],
    pos: Pos,
    mut charge: impl FnMut(usize) -> Result<(), Stop>,
) -> Result<Value, Stop> {
    enum Step<'a> {
        Enter(&'a DynSchema, &'a Value),
        BuildArray(usize),
        BuildObject(Vec<String>),
        BuildTaggedVariant(Arc<str>),
    }

    let mut stack: Vec<Step<'_>> = vec![Step::Enter(schema, root)];
    let mut built: Vec<DynVal> = Vec::new();

    while let Some(step) = stack.pop() {
        match step {
            Step::BuildArray(len) => {
                let items: Vec<Arc<DynVal>> = built
                    .split_off(built.len().saturating_sub(len))
                    .into_iter()
                    .map(Arc::new)
                    .collect();
                charge(len.saturating_mul(std::mem::size_of::<DynVal>()))?;
                built.push(DynVal::Array(Arc::new(items)));
            }
            Step::BuildObject(keys) => {
                let vals = built.split_off(built.len().saturating_sub(keys.len()));
                let entry_overhead =
                    std::mem::size_of::<Arc<str>>().saturating_add(std::mem::size_of::<DynVal>());
                let mut bytes = 0usize;
                let mut map = BTreeMap::new();
                for (k, v) in keys.into_iter().zip(vals) {
                    bytes = bytes.saturating_add(entry_overhead).saturating_add(k.len());
                    map.insert(Arc::from(k), Arc::new(v));
                }
                charge(bytes)?;
                built.push(DynVal::Object(Arc::new(map)));
            }
            Step::BuildTaggedVariant(tag) => {
                let payload = built.pop().expect("encoded variant payload");
                let entry_overhead =
                    std::mem::size_of::<Arc<str>>().saturating_add(std::mem::size_of::<DynVal>());
                charge(
                    entry_overhead
                        .saturating_mul(2)
                        .saturating_add(tag.len())
                        .saturating_add(8),
                )?;
                let mut map = BTreeMap::new();
                map.insert(Arc::from("tag"), Arc::new(DynVal::Text(tag)));
                map.insert(Arc::from("value"), Arc::new(payload));
                built.push(DynVal::Object(Arc::new(map)));
            }
            Step::Enter(s, v) => match (s, v) {
                (DynSchema::Int, Value::Int(n)) => built.push(DynVal::Int(*n)),
                (DynSchema::Float, Value::Float(x)) => {
                    let Some(dv) = DynVal::float(*x) else {
                        return Err(Stop::Body(
                            "cannot encode non-finite float to dyn".to_string(),
                            pos,
                            None,
                        ));
                    };
                    built.push(dv);
                }
                (DynSchema::Bool, Value::Bool(b)) => built.push(DynVal::Bool(*b)),
                (DynSchema::Text, Value::Text(t)) => {
                    charge(t.len())?;
                    built.push(DynVal::Text(Arc::clone(t)));
                }
                (DynSchema::Unit, Value::Unit) => built.push(DynVal::Null),
                (DynSchema::Dyn, Value::Dyn(d)) => {
                    charge(d.heap_bytes())?;
                    built.push((**d).clone());
                }
                (DynSchema::Option(_), Value::Option(None)) => built.push(DynVal::Null),
                (DynSchema::Option(inner), Value::Option(Some(val))) => {
                    stack.push(Step::Enter(inner, val));
                }
                (DynSchema::List(inner), Value::List(list)) => {
                    stack.push(Step::BuildArray(list.len()));
                    for item in list.as_slice().iter().rev() {
                        stack.push(Step::Enter(inner, item));
                    }
                }
                (DynSchema::Tuple(elems), Value::Tuple(items)) if elems.len() == items.len() => {
                    stack.push(Step::BuildArray(items.len()));
                    for (elem_schema, item) in elems.iter().zip(items.iter()).rev() {
                        stack.push(Step::Enter(elem_schema, item));
                    }
                }
                (DynSchema::Record(fields), Value::Record(map)) => {
                    let mut keys = Vec::with_capacity(fields.len());
                    let mut vals = Vec::with_capacity(fields.len());
                    for (field_name, field_schema) in fields {
                        let Some(field_val) = map.get(field_name.as_ref()) else {
                            return Err(Stop::Body(
                                format!("missing record field `:{field_name}` during encode"),
                                pos,
                                None,
                            ));
                        };
                        keys.push(field_name.to_string());
                        vals.push((field_schema, field_val));
                    }
                    stack.push(Step::BuildObject(keys));
                    for (field_schema, field_val) in vals.into_iter().rev() {
                        stack.push(Step::Enter(field_schema, field_val));
                    }
                }
                (DynSchema::Map(val_schema), Value::Map(map)) => {
                    let mut keys = Vec::with_capacity(map.len());
                    let mut vals = Vec::with_capacity(map.len());
                    for (k, val) in map.iter() {
                        let Key::Text(tk) = k else {
                            return Err(Stop::Body(
                                "encode expects text keys for map".to_string(),
                                pos,
                                None,
                            ));
                        };
                        keys.push(tk.to_string());
                        vals.push(val);
                    }
                    stack.push(Step::BuildObject(keys));
                    for val in vals.into_iter().rev() {
                        stack.push(Step::Enter(val_schema, val));
                    }
                }
                (DynSchema::Enum { variants, .. }, Value::Variant(var)) => {
                    let Some((_, payload_schema)) = variants
                        .iter()
                        .find(|(t, _)| t.as_ref() == var.tag.as_ref())
                    else {
                        return Err(Stop::Body(
                            format!(
                                "unknown variant `{}/{}` during encode",
                                var.enum_name, var.tag
                            ),
                            pos,
                            None,
                        ));
                    };
                    match (&var.payload, payload_schema) {
                        (None, None) => {
                            charge(var.tag.len())?;
                            built.push(DynVal::Text(Arc::clone(&var.tag)));
                        }
                        (Some(payload_val), Some(p_schema)) => {
                            stack.push(Step::BuildTaggedVariant(Arc::clone(&var.tag)));
                            stack.push(Step::Enter(p_schema, payload_val));
                        }
                        _ => {
                            return Err(Stop::Body(
                                format!(
                                    "variant `{}/{}` payload mismatch during encode",
                                    var.enum_name, var.tag
                                ),
                                pos,
                                None,
                            ));
                        }
                    }
                }
                (DynSchema::Opaque(name), Value::Opaque(o)) if o.tag() == name.as_ref() => {
                    let Some(codec) = find_codec(opaque_codecs, handlers, name) else {
                        return Err(Stop::Body(
                            format!("missing opaque dyn codec `{name}`"),
                            pos,
                            None,
                        ));
                    };
                    match codec.encode(o.bytes()) {
                        Ok(dv) => {
                            charge(dv.heap_bytes())?;
                            built.push(dv);
                        }
                        Err(msg) => {
                            return Err(Stop::Body(
                                format!("opaque dyn codec `{name}` encode failed: {msg}"),
                                pos,
                                None,
                            ));
                        }
                    }
                }
                _ => {
                    return Err(Stop::Body(
                        format!(
                            "encode value type mismatch: expected {}, found {}",
                            s.expected_name(),
                            v.type_name()
                        ),
                        pos,
                        None,
                    ));
                }
            },
        }
    }

    let dyn_val = built.pop().expect("encoded root dyn value");
    charge(std::mem::size_of::<DynVal>())?;
    Ok(Value::dyn_val(dyn_val))
}
