use crate::diag::Diagnostic;
use crate::ir::{IrArena, LambdaId};
use crate::traverse::{DropDrain, Event, Traversal};
use crate::typer::Inferred;
use crate::types::EffectRowId;
use crate::types::{TypeArena, TypeId, TypeNode};
use crate::value::{Key, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;

mod render;

pub(crate) use render::{debug_boundary_into, debug_key_type_into};

/// Boundary key types allowed as map keys or set elements.
pub enum KeyType {
    Int,
    Bool,
    Text,
    Bytes,
    Opaque(String),
    ScriptOpaque {
        name: String,
        inner: Box<KeyType>,
    },
    Enum {
        name: String,
        variants: BTreeMap<String, Option<KeyType>>,
    },
}

enum KeyTypeOrphans {
    Node(KeyType),
    Variants(BTreeMap<String, Option<KeyType>>),
}

impl KeyTypeOrphans {
    fn release(self) {
        let mut orphans = Some(self);
        let _ = KEY_TYPE_DRAIN.try_with(|drain| {
            if let Some(orphans) = orphans.take() {
                drain.free(orphans);
            }
        });
        if let Some(orphans) = orphans {
            orphans.free_without_drain();
        }
    }

    fn free_without_drain(self) {
        let mut pending: Traversal<KeyTypeOrphans, Infallible> = Traversal::new();
        let mut nodes = Vec::new();
        pending.enter(self);
        while let Some(event) = pending.next() {
            let orphans = match event {
                Event::Enter(orphans) => orphans,
                Event::Exit(never) => match never {},
            };
            match orphans {
                KeyTypeOrphans::Node(node) => nodes.push(node),
                KeyTypeOrphans::Variants(variants) => {
                    nodes.extend(variants.into_values().flatten());
                }
            }
            for mut node in nodes.drain(..) {
                if let Some(children) = node.take_orphans() {
                    pending.enter(children);
                }
            }
        }
    }
}

thread_local! {
    static KEY_TYPE_DRAIN: DropDrain<KeyTypeOrphans> = const { DropDrain::new() };
}

impl Drop for KeyType {
    #[inline]
    fn drop(&mut self) {
        if self.has_children() {
            self.release_orphans();
        }
    }
}

impl KeyType {
    /// Builds a host opaque key type.
    pub fn opaque(name: impl Into<String>) -> Self {
        KeyType::Opaque(name.into())
    }

    /// Builds a script-defined opaque key type wrapping `inner`.
    pub fn script_opaque(name: impl Into<String>, inner: KeyType) -> Self {
        KeyType::ScriptOpaque {
            name: name.into(),
            inner: Box::new(inner),
        }
    }

    /// Builds a nominal enum key type from its name and variant key definitions.
    pub fn enum_type(name: impl Into<String>, variants: BTreeMap<String, Option<KeyType>>) -> Self {
        KeyType::Enum {
            name: name.into(),
            variants,
        }
    }

    #[inline]
    fn has_children(&self) -> bool {
        match self {
            KeyType::ScriptOpaque { .. } => true,
            KeyType::Enum { variants, .. } => !variants.is_empty(),
            KeyType::Int | KeyType::Bool | KeyType::Text | KeyType::Bytes | KeyType::Opaque(_) => {
                false
            }
        }
    }

    #[inline]
    fn discriminant(&self) -> u8 {
        match self {
            KeyType::Int => 0,
            KeyType::Bool => 1,
            KeyType::Text => 2,
            KeyType::Bytes => 3,
            KeyType::Opaque(_) => 4,
            KeyType::ScriptOpaque { .. } => 5,
            KeyType::Enum { .. } => 6,
        }
    }

    #[cold]
    #[inline(never)]
    fn release_orphans(&mut self) {
        if let Some(orphans) = self.take_orphans() {
            orphans.release();
        }
    }

    fn take_orphans(&mut self) -> Option<KeyTypeOrphans> {
        match self {
            KeyType::ScriptOpaque { inner, .. } => {
                let child = std::mem::replace(inner.as_mut(), KeyType::Int);
                child.has_children().then_some(KeyTypeOrphans::Node(child))
            }
            KeyType::Enum { variants, .. } if !variants.is_empty() => {
                Some(KeyTypeOrphans::Variants(std::mem::take(variants)))
            }
            _ => None,
        }
    }

    /// Returns the klisp key type name.
    pub fn name(&self) -> &str {
        match self {
            KeyType::Int => "int",
            KeyType::Bool => "bool",
            KeyType::Text => "text",
            KeyType::Bytes => "bytes",
            KeyType::Opaque(name)
            | KeyType::ScriptOpaque { name, .. }
            | KeyType::Enum { name, .. } => name.as_str(),
        }
    }

    pub(crate) fn validate_opaque_types(
        &self,
        lookup: &impl Fn(&str) -> Option<bool>,
        role: &str,
    ) -> Result<(), String> {
        let mut walk: Traversal<&KeyType, Infallible> = Traversal::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(kt) => kt,
                Event::Exit(never) => match never {},
            };
            match cur {
                KeyType::Int | KeyType::Bool | KeyType::Text | KeyType::Bytes => {}
                KeyType::Opaque(name) => match lookup(name) {
                    None => return Err(format!("references unregistered opaque type `{name}`")),
                    Some(false) => {
                        return Err(format!("uses non-key opaque type `{name}` as {role}"));
                    }
                    Some(true) => {}
                },
                KeyType::ScriptOpaque { inner, .. } => walk.enter(inner),
                KeyType::Enum { variants, .. } => walk.enter_all(variants.values().flatten()),
            }
        }
        Ok(())
    }

    pub(crate) fn to_type_id(&self, arena: &mut TypeArena) -> TypeId {
        match self {
            KeyType::Int => TypeId::INT,
            KeyType::Bool => TypeId::BOOL,
            KeyType::Text => TypeId::TEXT,
            KeyType::Bytes => TypeId::BYTES,
            KeyType::Opaque(name) | KeyType::ScriptOpaque { name, .. } => {
                let name_id = arena.intern_name(name.as_str());
                arena.intern_opaque(name_id)
            }
            KeyType::Enum { .. } => self.to_type_id_compound(arena),
        }
    }

    #[inline(never)]
    fn to_type_id_compound(&self, arena: &mut TypeArena) -> TypeId {
        struct EnumExit {
            name: crate::types::NameId,
            tags: Vec<(crate::types::NameId, bool)>,
        }

        let mut walk: Traversal<&KeyType, EnumExit> = Traversal::new();
        let mut built: Vec<TypeId> = Vec::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(cur) => match cur {
                    KeyType::Int => built.push(TypeId::INT),
                    KeyType::Bool => built.push(TypeId::BOOL),
                    KeyType::Text => built.push(TypeId::TEXT),
                    KeyType::Bytes => built.push(TypeId::BYTES),
                    KeyType::Opaque(name) | KeyType::ScriptOpaque { name, .. } => {
                        let name_id = arena.intern_name(name.as_str());
                        built.push(arena.intern_opaque(name_id));
                    }
                    KeyType::Enum { name, variants } => {
                        let name_id = arena.intern_name(name.as_str());
                        let tags: Vec<(crate::types::NameId, bool)> = variants
                            .iter()
                            .map(|(tag, payload)| {
                                (arena.intern_name(tag.as_str()), payload.is_some())
                            })
                            .collect();
                        walk.exit(EnumExit {
                            name: name_id,
                            tags,
                        });
                        walk.enter_all(variants.values().flatten());
                    }
                },
                Event::Exit(EnumExit { name, tags }) => {
                    let payloads = tags.iter().filter(|(_, has)| *has).count();
                    let start = built.len() - payloads;
                    let mut variants = Vec::with_capacity(tags.len());
                    {
                        let mut vals = built.drain(start..);
                        for (tag, has_payload) in tags {
                            let payload = if has_payload {
                                vals.next().expect("enum key payload").0
                            } else {
                                u32::MAX
                            };
                            variants.push((tag, payload));
                        }
                    }
                    built.push(arena.intern_enum_sorted(name, &variants));
                }
            }
        }
        built.pop().expect("root key type")
    }

    pub(crate) fn from_type_id(
        arena: &TypeArena,
        aliases: Option<&crate::lower::TypeAliases>,
        id: TypeId,
    ) -> Result<KeyType, BoundaryReject> {
        match arena.node(id) {
            TypeNode::Int => return Ok(KeyType::Int),
            TypeNode::Bool => return Ok(KeyType::Bool),
            TypeNode::Text => return Ok(KeyType::Text),
            TypeNode::Bytes => return Ok(KeyType::Bytes),
            TypeNode::Opaque(name) => {
                let name_str = arena.name(name);
                if !aliases.is_some_and(|a| a.is_script_opaque(name_str)) {
                    return Ok(KeyType::Opaque(name_str.to_string()));
                }
            }
            TypeNode::Var(_) => return Err(BoundaryReject::Open),
            TypeNode::Enum { .. } => {}
            _ => return Err(BoundaryReject::Unsupported),
        }
        Self::from_type_id_compound(arena, aliases, id)
    }

    #[inline(never)]
    fn from_type_id_compound(
        arena: &TypeArena,
        aliases: Option<&crate::lower::TypeAliases>,
        root: TypeId,
    ) -> Result<KeyType, BoundaryReject> {
        enum KeyExit {
            ScriptOpaque(String),
            Enum {
                name: String,
                tags: Vec<(String, bool)>,
            },
        }

        let mut walk: Traversal<(bool, TypeId), KeyExit> = Traversal::new();
        let mut built: Vec<KeyType> = Vec::new();
        walk.enter((false, root));
        while let Some(event) = walk.next() {
            match event {
                Event::Enter((use_alias_arena, cur)) => {
                    let cur_arena = if use_alias_arena {
                        aliases.expect("alias arena").type_arena()
                    } else {
                        arena
                    };
                    match cur_arena.node(cur) {
                        TypeNode::Int => built.push(KeyType::Int),
                        TypeNode::Bool => built.push(KeyType::Bool),
                        TypeNode::Text => built.push(KeyType::Text),
                        TypeNode::Bytes => built.push(KeyType::Bytes),
                        TypeNode::Opaque(name) => {
                            let name_str = cur_arena.name(name);
                            if let Some(a) = aliases.filter(|a| a.is_script_opaque(name_str)) {
                                if !a.opaque_is_key(name_str) {
                                    return Err(BoundaryReject::Unsupported);
                                }
                                let Some(inner_ty) = a.script_opaque_inner_type(name_str) else {
                                    return Err(BoundaryReject::Unsupported);
                                };
                                walk.exit(KeyExit::ScriptOpaque(name_str.to_string()));
                                walk.enter((true, inner_ty));
                            } else {
                                built.push(KeyType::Opaque(name_str.to_string()));
                            }
                        }
                        TypeNode::Enum { name, start, len } => {
                            let name_str = cur_arena.name(name);
                            if let Some(a) = aliases {
                                if !a.enum_is_key(name_str) {
                                    return Err(BoundaryReject::Unsupported);
                                }
                            }
                            let entries = cur_arena.variant_slice(start, len);
                            if entries.is_empty() {
                                return Err(BoundaryReject::Unsupported);
                            }
                            let mut tags = Vec::with_capacity(entries.len());
                            let mut payloads = Vec::new();
                            for &(tag_id, payload_raw) in entries {
                                let has_payload = payload_raw != u32::MAX;
                                tags.push((cur_arena.name(tag_id).to_string(), has_payload));
                                if has_payload {
                                    payloads.push((use_alias_arena, TypeId(payload_raw)));
                                }
                            }
                            walk.exit(KeyExit::Enum {
                                name: name_str.to_string(),
                                tags,
                            });
                            walk.enter_all(payloads);
                        }
                        TypeNode::Var(_) => return Err(BoundaryReject::Open),
                        _ => return Err(BoundaryReject::Unsupported),
                    }
                }
                Event::Exit(KeyExit::ScriptOpaque(name)) => {
                    let inner = built.pop().expect("script opaque key inner");
                    built.push(KeyType::script_opaque(name, inner));
                }
                Event::Exit(KeyExit::Enum { name, tags }) => {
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
                    built.push(KeyType::Enum { name, variants });
                }
            }
        }
        Ok(built.pop().expect("root key type"))
    }

    /// Returns whether `key` conforms to this key type.
    pub fn matches_key(&self, key: &Key) -> bool {
        let mut ty = self;
        let mut k = key;
        loop {
            match (ty, k) {
                (KeyType::Int, Key::Int(_))
                | (KeyType::Bool, Key::Bool(_))
                | (KeyType::Text, Key::Text(_))
                | (KeyType::Bytes, Key::Bytes(_)) => return true,
                (KeyType::Opaque(name), Key::Opaque(o)) => return o.tag() == name.as_str(),
                (KeyType::ScriptOpaque { name, inner }, Key::Variant(v)) => {
                    if name != v.enum_name.as_ref() || name != v.tag.as_ref() {
                        return false;
                    }
                    let Some(payload) = &v.payload else {
                        return false;
                    };
                    ty = inner;
                    k = payload;
                }
                (KeyType::Enum { name, variants }, Key::Variant(v)) => {
                    if variants.is_empty() || name != v.enum_name.as_ref() {
                        return false;
                    }
                    match (variants.get(v.tag.as_ref()), &v.payload) {
                        (Some(None), None) => return true,
                        (Some(Some(expected)), Some(actual)) => {
                            ty = expected;
                            k = actual;
                        }
                        _ => return false,
                    }
                }
                _ => return false,
            }
        }
    }
}

enum KeyTypeCloneExit {
    ScriptOpaque(String),
    Enum {
        name: String,
        tags: Vec<(String, bool)>,
    },
}

impl Clone for KeyType {
    #[inline]
    fn clone(&self) -> Self {
        match self {
            KeyType::Int => KeyType::Int,
            KeyType::Bool => KeyType::Bool,
            KeyType::Text => KeyType::Text,
            KeyType::Bytes => KeyType::Bytes,
            KeyType::Opaque(name) => KeyType::Opaque(name.clone()),
            _ => self.clone_compound(),
        }
    }
}

impl KeyType {
    #[inline(never)]
    fn clone_compound(&self) -> Self {
        let mut walk: Traversal<&KeyType, KeyTypeCloneExit> = Traversal::new();
        let mut built: Vec<KeyType> = Vec::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(node) => match node {
                    KeyType::Int => built.push(KeyType::Int),
                    KeyType::Bool => built.push(KeyType::Bool),
                    KeyType::Text => built.push(KeyType::Text),
                    KeyType::Bytes => built.push(KeyType::Bytes),
                    KeyType::Opaque(name) => built.push(KeyType::Opaque(name.clone())),
                    KeyType::ScriptOpaque { name, inner } => {
                        walk.exit(KeyTypeCloneExit::ScriptOpaque(name.clone()));
                        walk.enter(inner);
                    }
                    KeyType::Enum { name, variants } => {
                        let tags: Vec<(String, bool)> = variants
                            .iter()
                            .map(|(tag, payload)| (tag.clone(), payload.is_some()))
                            .collect();
                        walk.exit(KeyTypeCloneExit::Enum {
                            name: name.clone(),
                            tags,
                        });
                        walk.enter_all(variants.values().flatten());
                    }
                },
                Event::Exit(exit) => {
                    let node = match exit {
                        KeyTypeCloneExit::ScriptOpaque(name) => {
                            KeyType::script_opaque(name, built.pop().expect("script opaque inner"))
                        }
                        KeyTypeCloneExit::Enum { name, tags } => {
                            let payloads = tags.iter().filter(|(_, has)| *has).count();
                            let start = built.len() - payloads;
                            let mut vals = built.drain(start..);
                            let mut variants = BTreeMap::new();
                            for (tag, has_payload) in tags {
                                let payload = if has_payload {
                                    Some(vals.next().expect("enum key payload"))
                                } else {
                                    None
                                };
                                variants.insert(tag, payload);
                            }
                            KeyType::Enum { name, variants }
                        }
                    };
                    built.push(node);
                }
            }
        }
        built.pop().expect("root key type")
    }
}

impl PartialEq for KeyType {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for KeyType {}

impl PartialOrd for KeyType {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for KeyType {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (KeyType::Int, KeyType::Int)
            | (KeyType::Bool, KeyType::Bool)
            | (KeyType::Text, KeyType::Text)
            | (KeyType::Bytes, KeyType::Bytes) => Ordering::Equal,
            (KeyType::Opaque(x), KeyType::Opaque(y)) => x.cmp(y),
            (
                KeyType::Int | KeyType::Bool | KeyType::Text | KeyType::Bytes | KeyType::Opaque(_),
                _,
            )
            | (
                _,
                KeyType::Int | KeyType::Bool | KeyType::Text | KeyType::Bytes | KeyType::Opaque(_),
            ) => self.discriminant().cmp(&other.discriminant()),
            _ => self.cmp_compound(other),
        }
    }
}

impl KeyType {
    #[inline(never)]
    fn cmp_compound(&self, other: &Self) -> Ordering {
        enum CmpFrame<'a> {
            Pair(&'a KeyType, &'a KeyType),
            Variants(
                std::collections::btree_map::Iter<'a, String, Option<KeyType>>,
                std::collections::btree_map::Iter<'a, String, Option<KeyType>>,
            ),
        }

        let mut stack = vec![CmpFrame::Pair(self, other)];
        while let Some(frame) = stack.pop() {
            match frame {
                CmpFrame::Pair(a, b) => match (a, b) {
                    (KeyType::Int, KeyType::Int)
                    | (KeyType::Bool, KeyType::Bool)
                    | (KeyType::Text, KeyType::Text)
                    | (KeyType::Bytes, KeyType::Bytes) => {}
                    (KeyType::Opaque(x), KeyType::Opaque(y)) => {
                        let ord = x.cmp(y);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    (
                        KeyType::ScriptOpaque {
                            name: nx,
                            inner: ix,
                        },
                        KeyType::ScriptOpaque {
                            name: ny,
                            inner: iy,
                        },
                    ) => {
                        let ord = nx.cmp(ny);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                        stack.push(CmpFrame::Pair(ix, iy));
                    }
                    (
                        KeyType::Enum {
                            name: nx,
                            variants: vx,
                        },
                        KeyType::Enum {
                            name: ny,
                            variants: vy,
                        },
                    ) => {
                        let ord = nx.cmp(ny);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                        stack.push(CmpFrame::Variants(vx.iter(), vy.iter()));
                    }
                    _ => return a.discriminant().cmp(&b.discriminant()),
                },
                CmpFrame::Variants(mut ix, mut iy) => match (ix.next(), iy.next()) {
                    (None, None) => {}
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some((tx, px)), Some((ty, py))) => {
                        let ord = tx.cmp(ty);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                        stack.push(CmpFrame::Variants(ix, iy));
                        match (px, py) {
                            (None, None) => {}
                            (None, Some(_)) => return Ordering::Less,
                            (Some(_), None) => return Ordering::Greater,
                            (Some(ax), Some(ay)) => stack.push(CmpFrame::Pair(ax, ay)),
                        }
                    }
                },
            }
        }
        Ordering::Equal
    }
}

impl fmt::Display for KeyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Types permitted at the host function boundary.
pub enum BoundaryType {
    Int,
    Float,
    Bool,
    Text,
    /// Immutable raw byte buffer (`bytes` type, `^bytes` hint).
    Bytes,
    /// Dynamic JSON-like structured value (`dyn` type, `^dyn` hint).
    Dyn,
    /// Zero-payload `unit` type (`unit` literal, `^unit` hint).
    Unit,
    /// Host-registered nominal bytes-backed opaque type.
    Opaque(String),
    /// Script-defined file-scoped opaque newtype (`(deftype ^:opaque Name Inner)`).
    ScriptOpaque {
        name: String,
        inner: Box<BoundaryType>,
    },
    Option(Box<BoundaryType>),
    /// First-class polymorphic result type `(result ok err)`.
    Result(Box<BoundaryType>, Box<BoundaryType>),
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
    TooLarge,
}

#[cfg_attr(not(feature = "modules"), allow(dead_code))]
pub(crate) enum SigReject {
    NonBoundary(Diagnostic),
    BudgetExceeded(Diagnostic),
}

impl SigReject {
    pub(crate) fn into_diagnostic(self) -> Diagnostic {
        match self {
            SigReject::NonBoundary(d) => d,
            SigReject::BudgetExceeded(d) => d.with_kind(crate::diag::DiagnosticKind::Limit),
        }
    }
}

enum BoundaryOrphans {
    Node(BoundaryType),
    Items(Vec<BoundaryType>),
    Fields(BTreeMap<String, BoundaryType>),
    Variants(BTreeMap<String, Option<BoundaryType>>),
}

impl BoundaryOrphans {
    fn release(self) {
        let mut orphans = Some(self);
        let _ = DRAIN.try_with(|drain| {
            if let Some(orphans) = orphans.take() {
                drain.free(orphans);
            }
        });
        if let Some(orphans) = orphans {
            orphans.free_without_drain();
        }
    }

    fn free_without_drain(self) {
        let mut pending: Traversal<BoundaryOrphans, Infallible> = Traversal::new();
        let mut nodes = Vec::new();
        pending.enter(self);
        while let Some(event) = pending.next() {
            let orphans = match event {
                Event::Enter(orphans) => orphans,
                Event::Exit(never) => match never {},
            };
            match orphans {
                BoundaryOrphans::Node(node) => nodes.push(node),
                BoundaryOrphans::Items(items) => nodes.extend(items),
                BoundaryOrphans::Fields(fields) => nodes.extend(fields.into_values()),
                BoundaryOrphans::Variants(variants) => {
                    nodes.extend(variants.into_values().flatten());
                }
            }
            for mut node in nodes.drain(..) {
                if let Some(children) = node.take_orphans() {
                    pending.enter(children);
                }
            }
        }
    }
}

thread_local! {
    static DRAIN: DropDrain<BoundaryOrphans> = const { DropDrain::new() };
}

impl Drop for BoundaryType {
    #[inline]
    fn drop(&mut self) {
        if self.has_children() {
            self.release_orphans();
        }
    }
}

impl BoundaryType {
    #[inline]
    fn has_children(&self) -> bool {
        match self {
            BoundaryType::ScriptOpaque { .. }
            | BoundaryType::Option(_)
            | BoundaryType::Result(_, _)
            | BoundaryType::List(_)
            | BoundaryType::Map(_, _) => true,
            BoundaryType::Pipe(_) => true,
            BoundaryType::Tuple(items) => !items.is_empty(),
            BoundaryType::Record(fields) | BoundaryType::OpenRecord(fields) => !fields.is_empty(),
            BoundaryType::Enum { variants, .. } => !variants.is_empty(),
            BoundaryType::Int
            | BoundaryType::Float
            | BoundaryType::Bool
            | BoundaryType::Text
            | BoundaryType::Bytes
            | BoundaryType::Dyn
            | BoundaryType::Unit
            | BoundaryType::Opaque(_)
            | BoundaryType::Set(_) => false,
        }
    }

    #[cold]
    #[inline(never)]
    fn release_orphans(&mut self) {
        if let Some(orphans) = self.take_orphans() {
            orphans.release();
        }
    }

    fn take_orphans(&mut self) -> Option<BoundaryOrphans> {
        match self {
            BoundaryType::ScriptOpaque { inner, .. }
            | BoundaryType::Option(inner)
            | BoundaryType::List(inner)
            | BoundaryType::Map(_, inner) => {
                let child = std::mem::replace(inner.as_mut(), BoundaryType::Unit);
                child.has_children().then_some(BoundaryOrphans::Node(child))
            }
            BoundaryType::Result(ok, err) => {
                let ok_child = std::mem::replace(ok.as_mut(), BoundaryType::Unit);
                let err_child = std::mem::replace(err.as_mut(), BoundaryType::Unit);
                match (ok_child.has_children(), err_child.has_children()) {
                    (true, true) => Some(BoundaryOrphans::Items(vec![ok_child, err_child])),
                    (true, false) => Some(BoundaryOrphans::Node(ok_child)),
                    (false, true) => Some(BoundaryOrphans::Node(err_child)),
                    (false, false) => None,
                }
            }
            BoundaryType::Pipe(inner) => {
                let child = std::mem::replace(inner.as_mut(), BoundaryType::Unit);
                child.has_children().then_some(BoundaryOrphans::Node(child))
            }
            BoundaryType::Tuple(items) if !items.is_empty() => {
                Some(BoundaryOrphans::Items(std::mem::take(items)))
            }
            BoundaryType::Record(fields) | BoundaryType::OpenRecord(fields)
                if !fields.is_empty() =>
            {
                Some(BoundaryOrphans::Fields(std::mem::take(fields)))
            }
            BoundaryType::Enum { variants, .. } if !variants.is_empty() => {
                Some(BoundaryOrphans::Variants(std::mem::take(variants)))
            }
            _ => None,
        }
    }
}

enum BoundaryCloneExit {
    ScriptOpaque(String),
    Option,
    Result,
    List,
    Tuple(usize),
    Map(KeyType),
    Record(Vec<String>),
    OpenRecord(Vec<String>),
    Enum {
        name: String,
        tags: Vec<(String, bool)>,
    },
    Pipe,
}

impl Clone for BoundaryType {
    #[inline]
    fn clone(&self) -> Self {
        match self {
            BoundaryType::Int => BoundaryType::Int,
            BoundaryType::Float => BoundaryType::Float,
            BoundaryType::Bool => BoundaryType::Bool,
            BoundaryType::Text => BoundaryType::Text,
            BoundaryType::Bytes => BoundaryType::Bytes,
            BoundaryType::Dyn => BoundaryType::Dyn,
            BoundaryType::Unit => BoundaryType::Unit,
            BoundaryType::Opaque(name) => BoundaryType::Opaque(name.clone()),
            BoundaryType::Set(k) => BoundaryType::Set(k.clone()),
            _ => self.clone_compound(),
        }
    }
}

impl BoundaryType {
    #[inline(never)]
    fn clone_compound(&self) -> Self {
        let mut walk: Traversal<&BoundaryType, BoundaryCloneExit> = Traversal::new();
        let mut built: Vec<BoundaryType> = Vec::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(node) => match node {
                    BoundaryType::Int => built.push(BoundaryType::Int),
                    BoundaryType::Float => built.push(BoundaryType::Float),
                    BoundaryType::Bool => built.push(BoundaryType::Bool),
                    BoundaryType::Text => built.push(BoundaryType::Text),
                    BoundaryType::Bytes => built.push(BoundaryType::Bytes),
                    BoundaryType::Dyn => built.push(BoundaryType::Dyn),
                    BoundaryType::Unit => built.push(BoundaryType::Unit),
                    BoundaryType::Opaque(name) => built.push(BoundaryType::Opaque(name.clone())),
                    BoundaryType::ScriptOpaque { name, inner } => {
                        walk.exit(BoundaryCloneExit::ScriptOpaque(name.clone()));
                        walk.enter(inner);
                    }
                    BoundaryType::Set(k) => built.push(BoundaryType::Set(k.clone())),
                    BoundaryType::Option(inner) => {
                        walk.exit(BoundaryCloneExit::Option);
                        walk.enter(inner);
                    }
                    BoundaryType::Result(ok, err) => {
                        walk.exit(BoundaryCloneExit::Result);
                        walk.enter_all([ok.as_ref(), err.as_ref()]);
                    }
                    BoundaryType::List(inner) => {
                        walk.exit(BoundaryCloneExit::List);
                        walk.enter(inner);
                    }
                    BoundaryType::Tuple(items) => {
                        walk.exit(BoundaryCloneExit::Tuple(items.len()));
                        walk.enter_all(items.iter());
                    }
                    BoundaryType::Map(k, v) => {
                        walk.exit(BoundaryCloneExit::Map(k.clone()));
                        walk.enter(v);
                    }
                    BoundaryType::Record(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        walk.exit(BoundaryCloneExit::Record(keys));
                        walk.enter_all(fields.values());
                    }
                    BoundaryType::OpenRecord(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        walk.exit(BoundaryCloneExit::OpenRecord(keys));
                        walk.enter_all(fields.values());
                    }
                    BoundaryType::Enum { name, variants } => {
                        let tags: Vec<(String, bool)> = variants
                            .iter()
                            .map(|(tag, payload)| (tag.clone(), payload.is_some()))
                            .collect();
                        walk.exit(BoundaryCloneExit::Enum {
                            name: name.clone(),
                            tags,
                        });
                        walk.enter_all(variants.values().flatten());
                    }
                    BoundaryType::Pipe(inner) => {
                        walk.exit(BoundaryCloneExit::Pipe);
                        walk.enter(inner);
                    }
                },
                Event::Exit(exit) => {
                    let node = match exit {
                        BoundaryCloneExit::ScriptOpaque(name) => BoundaryType::script_opaque(
                            name,
                            built.pop().expect("script opaque inner"),
                        ),
                        BoundaryCloneExit::Option => {
                            BoundaryType::option(built.pop().expect("option inner"))
                        }
                        BoundaryCloneExit::Result => {
                            let err = built.pop().expect("result err");
                            let ok = built.pop().expect("result ok");
                            BoundaryType::result(ok, err)
                        }
                        BoundaryCloneExit::List => {
                            BoundaryType::list(built.pop().expect("list elem"))
                        }
                        BoundaryCloneExit::Tuple(len) => {
                            let start = built.len() - len;
                            BoundaryType::tuple(built.drain(start..).collect())
                        }
                        BoundaryCloneExit::Map(k) => {
                            BoundaryType::map(k, built.pop().expect("map value"))
                        }
                        BoundaryCloneExit::Record(keys) => {
                            let start = built.len() - keys.len();
                            let fields = keys.into_iter().zip(built.drain(start..)).collect();
                            BoundaryType::record(fields)
                        }
                        BoundaryCloneExit::OpenRecord(keys) => {
                            let start = built.len() - keys.len();
                            let fields = keys.into_iter().zip(built.drain(start..)).collect();
                            BoundaryType::open_record(fields)
                        }
                        BoundaryCloneExit::Enum { name, tags } => {
                            let payloads = tags.iter().filter(|(_, has)| *has).count();
                            let start = built.len() - payloads;
                            let mut vals = built.drain(start..);
                            let mut variants = BTreeMap::new();
                            for (tag, has_payload) in tags {
                                let payload = if has_payload {
                                    Some(vals.next().expect("variant payload"))
                                } else {
                                    None
                                };
                                variants.insert(tag, payload);
                            }
                            BoundaryType::Enum { name, variants }
                        }
                        BoundaryCloneExit::Pipe => {
                            BoundaryType::pipe(built.pop().expect("pipe elem"))
                        }
                    };
                    built.push(node);
                }
            }
        }
        built.pop().expect("root boundary type")
    }
}

impl PartialEq for BoundaryType {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (BoundaryType::Int, BoundaryType::Int)
            | (BoundaryType::Float, BoundaryType::Float)
            | (BoundaryType::Bool, BoundaryType::Bool)
            | (BoundaryType::Text, BoundaryType::Text)
            | (BoundaryType::Bytes, BoundaryType::Bytes)
            | (BoundaryType::Dyn, BoundaryType::Dyn)
            | (BoundaryType::Unit, BoundaryType::Unit) => true,
            (BoundaryType::Opaque(x), BoundaryType::Opaque(y)) => x == y,
            (BoundaryType::Set(x), BoundaryType::Set(y)) => x == y,
            (
                BoundaryType::Int
                | BoundaryType::Float
                | BoundaryType::Bool
                | BoundaryType::Text
                | BoundaryType::Bytes
                | BoundaryType::Dyn
                | BoundaryType::Unit
                | BoundaryType::Opaque(_)
                | BoundaryType::Set(_),
                _,
            ) => false,
            _ => self.eq_compound(other),
        }
    }
}

impl BoundaryType {
    #[inline(never)]
    fn eq_compound(&self, other: &Self) -> bool {
        let mut walk: Traversal<(&BoundaryType, &BoundaryType), Infallible> = Traversal::new();
        walk.enter((self, other));
        while let Some(event) = walk.next() {
            let (a, b) = match event {
                Event::Enter(pair) => pair,
                Event::Exit(never) => match never {},
            };
            match (a, b) {
                (BoundaryType::Int, BoundaryType::Int)
                | (BoundaryType::Float, BoundaryType::Float)
                | (BoundaryType::Bool, BoundaryType::Bool)
                | (BoundaryType::Text, BoundaryType::Text)
                | (BoundaryType::Bytes, BoundaryType::Bytes)
                | (BoundaryType::Dyn, BoundaryType::Dyn)
                | (BoundaryType::Unit, BoundaryType::Unit) => {}
                (BoundaryType::Opaque(x), BoundaryType::Opaque(y)) => {
                    if x != y {
                        return false;
                    }
                }
                (
                    BoundaryType::ScriptOpaque {
                        name: nx,
                        inner: ix,
                    },
                    BoundaryType::ScriptOpaque {
                        name: ny,
                        inner: iy,
                    },
                ) => {
                    if nx != ny {
                        return false;
                    }
                    walk.enter((ix, iy));
                }
                (BoundaryType::Set(x), BoundaryType::Set(y)) => {
                    if x != y {
                        return false;
                    }
                }
                (BoundaryType::Option(x), BoundaryType::Option(y))
                | (BoundaryType::List(x), BoundaryType::List(y)) => {
                    walk.enter((x, y));
                }
                (BoundaryType::Result(okx, errx), BoundaryType::Result(oky, erry)) => {
                    walk.enter((errx, erry));
                    walk.enter((okx, oky));
                }
                (BoundaryType::Map(kx, vx), BoundaryType::Map(ky, vy)) => {
                    if kx != ky {
                        return false;
                    }
                    walk.enter((vx, vy));
                }
                (BoundaryType::Tuple(xs), BoundaryType::Tuple(ys)) => {
                    if xs.len() != ys.len() {
                        return false;
                    }
                    walk.enter_all(xs.iter().zip(ys.iter()));
                }
                (BoundaryType::Record(xs), BoundaryType::Record(ys))
                | (BoundaryType::OpenRecord(xs), BoundaryType::OpenRecord(ys)) => {
                    if xs.len() != ys.len() {
                        return false;
                    }
                    for ((kx, vx), (ky, vy)) in xs.iter().zip(ys.iter()) {
                        if kx != ky {
                            return false;
                        }
                        walk.enter((vx, vy));
                    }
                }
                (
                    BoundaryType::Enum {
                        name: nx,
                        variants: vx,
                    },
                    BoundaryType::Enum {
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
                            (Some(x), Some(y)) => walk.enter((x, y)),
                            _ => return false,
                        }
                    }
                }
                (BoundaryType::Pipe(x), BoundaryType::Pipe(y)) => {
                    walk.enter((x, y));
                }
                _ => return false,
            }
        }
        true
    }
}

impl Eq for BoundaryType {}

fn is_boundary_key(key: &Key) -> bool {
    let mut cur = key;
    loop {
        match cur {
            Key::Int(_) | Key::Bool(_) | Key::Text(_) | Key::Bytes(_) => return true,
            Key::Opaque(o) => return !o.tag().is_empty(),
            Key::Variant(v) => {
                if v.enum_name.is_empty() || v.tag.is_empty() {
                    return false;
                }
                match &v.payload {
                    Some(next) => cur = next,
                    None => return true,
                }
            }
            Key::Char(_) => return false,
        }
    }
}

#[inline]
pub(crate) fn is_boundary_value(v: &Value) -> bool {
    match v {
        Value::Int(_)
        | Value::Float(_)
        | Value::Bool(_)
        | Value::Text(_)
        | Value::Bytes(_)
        | Value::Unit
        | Value::Option(None)
        | Value::Dyn(_) => true,
        Value::Opaque(o) => !o.tag().is_empty(),
        Value::Char(_) | Value::Func(_) | Value::Lazy(_) => false,
        Value::Pipe(_) => false,
        _ => is_boundary_value_compound(v),
    }
}

#[inline(never)]
fn is_boundary_value_compound(v: &Value) -> bool {
    let mut walk: Traversal<&Value, Infallible> = Traversal::new();
    walk.enter(v);
    while let Some(event) = walk.next() {
        let cur = match event {
            Event::Enter(val) => val,
            Event::Exit(never) => match never {},
        };
        match cur {
            Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::Text(_)
            | Value::Bytes(_)
            | Value::Unit
            | Value::Option(None)
            | Value::Dyn(_) => {}
            Value::Option(Some(inner)) => walk.enter(inner),
            Value::Result(Ok(inner) | Err(inner)) => walk.enter(inner),
            Value::List(list) => walk.enter_all(list.as_slice().iter()),
            Value::Tuple(vals) => {
                if vals.len() < 2 {
                    return false;
                }
                walk.enter_all(vals.iter());
            }
            Value::Map(map) => {
                for (k, val) in map.iter() {
                    if !is_boundary_key(k) {
                        return false;
                    }
                    walk.enter(val);
                }
            }
            Value::Set(set) => {
                if !set.iter().all(is_boundary_key) {
                    return false;
                }
            }
            Value::Record(rec) => {
                walk.enter_all(rec.values());
            }
            Value::Variant(variant) => {
                if variant.enum_name.is_empty() || variant.tag.is_empty() {
                    return false;
                }
                if let Some(payload) = &variant.payload {
                    walk.enter(payload);
                }
            }
            Value::Opaque(o) => {
                if o.tag().is_empty() {
                    return false;
                }
            }
            Value::Char(_) | Value::Func(_) | Value::Lazy(_) => return false,
            Value::Pipe(_) => return false,
        }
    }
    true
}

impl BoundaryType {
    /// Builds a host-registered nominal opaque boundary type.
    pub fn opaque(name: impl Into<String>) -> Self {
        BoundaryType::Opaque(name.into())
    }

    /// Builds a script-defined nominal opaque boundary type wrapping `inner`.
    pub fn script_opaque(name: impl Into<String>, inner: BoundaryType) -> Self {
        BoundaryType::ScriptOpaque {
            name: name.into(),
            inner: Box::new(inner),
        }
    }

    /// Builds an optional boundary type `(option inner)`.
    pub fn option(inner: BoundaryType) -> Self {
        BoundaryType::Option(Box::new(inner))
    }

    /// Builds a result boundary type `(result ok err)`.
    pub fn result(ok: BoundaryType, err: BoundaryType) -> Self {
        BoundaryType::Result(Box::new(ok), Box::new(err))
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
    pub fn pipe(elem: BoundaryType) -> Self {
        BoundaryType::Pipe(Box::new(elem))
    }

    /// Returns the formatted klisp type name for this boundary type.
    pub fn name(&self) -> String {
        self.to_string()
    }

    /// Returns `true` if this boundary type is or contains a `(pipe T)` type.
    #[inline]
    pub(crate) fn validate_opaque_types(
        &self,
        lookup: &impl Fn(&str) -> Option<bool>,
    ) -> Result<(), String> {
        let mut walk: Traversal<&BoundaryType, Infallible> = Traversal::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(ty) => ty,
                Event::Exit(never) => match never {},
            };
            match cur {
                BoundaryType::Int
                | BoundaryType::Float
                | BoundaryType::Bool
                | BoundaryType::Text
                | BoundaryType::Bytes
                | BoundaryType::Dyn
                | BoundaryType::Unit => {}
                BoundaryType::Opaque(name) => {
                    if lookup(name).is_none() {
                        return Err(format!("references unregistered opaque type `{name}`"));
                    }
                }
                BoundaryType::ScriptOpaque { inner, .. } => walk.enter(inner),
                BoundaryType::Set(k) => k.validate_opaque_types(lookup, "set element")?,
                BoundaryType::Map(k, inner) => {
                    k.validate_opaque_types(lookup, "map key")?;
                    walk.enter(inner);
                }
                BoundaryType::Option(inner)
                | BoundaryType::List(inner)
                | BoundaryType::Pipe(inner) => walk.enter(inner),
                BoundaryType::Result(ok, err) => walk.enter_all([ok.as_ref(), err.as_ref()]),
                BoundaryType::Tuple(items) => walk.enter_all(items.iter()),
                BoundaryType::Record(fields) | BoundaryType::OpenRecord(fields) => {
                    walk.enter_all(fields.values());
                }
                BoundaryType::Enum { variants, .. } => {
                    walk.enter_all(variants.values().flatten());
                }
            }
        }
        Ok(())
    }

    pub fn contains_pipe(&self) -> bool {
        match self {
            BoundaryType::Int
            | BoundaryType::Float
            | BoundaryType::Bool
            | BoundaryType::Text
            | BoundaryType::Bytes
            | BoundaryType::Dyn
            | BoundaryType::Unit
            | BoundaryType::Opaque(_)
            | BoundaryType::Set(_) => false,
            BoundaryType::Pipe(_) => true,
            _ => self.contains_pipe_compound(),
        }
    }

    #[inline(never)]
    fn contains_pipe_compound(&self) -> bool {
        let mut walk: Traversal<&BoundaryType, Infallible> = Traversal::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(ty) => ty,
                Event::Exit(never) => match never {},
            };
            match cur {
                BoundaryType::Int
                | BoundaryType::Float
                | BoundaryType::Bool
                | BoundaryType::Text
                | BoundaryType::Bytes
                | BoundaryType::Dyn
                | BoundaryType::Unit
                | BoundaryType::Opaque(_)
                | BoundaryType::Set(_) => {}
                BoundaryType::ScriptOpaque { inner, .. }
                | BoundaryType::Option(inner)
                | BoundaryType::List(inner)
                | BoundaryType::Map(_, inner) => walk.enter(inner),
                BoundaryType::Result(ok, err) => walk.enter_all([ok.as_ref(), err.as_ref()]),
                BoundaryType::Tuple(items) => walk.enter_all(items.iter()),
                BoundaryType::Record(fields) | BoundaryType::OpenRecord(fields) => {
                    walk.enter_all(fields.values());
                }
                BoundaryType::Enum { variants, .. } => {
                    walk.enter_all(variants.values().flatten());
                }
                BoundaryType::Pipe(_) => return true,
            }
        }
        false
    }

    #[inline]
    pub(crate) fn contains_open_record(&self) -> bool {
        match self {
            BoundaryType::Int
            | BoundaryType::Float
            | BoundaryType::Bool
            | BoundaryType::Text
            | BoundaryType::Bytes
            | BoundaryType::Dyn
            | BoundaryType::Unit
            | BoundaryType::Opaque(_)
            | BoundaryType::Set(_) => false,
            BoundaryType::OpenRecord(_) => true,
            _ => self.contains_open_record_compound(),
        }
    }

    #[inline(never)]
    fn contains_open_record_compound(&self) -> bool {
        let mut walk: Traversal<&BoundaryType, Infallible> = Traversal::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(ty) => ty,
                Event::Exit(never) => match never {},
            };
            match cur {
                BoundaryType::Int
                | BoundaryType::Float
                | BoundaryType::Bool
                | BoundaryType::Text
                | BoundaryType::Bytes
                | BoundaryType::Dyn
                | BoundaryType::Unit
                | BoundaryType::Opaque(_)
                | BoundaryType::Set(_) => {}
                BoundaryType::ScriptOpaque { inner, .. }
                | BoundaryType::Option(inner)
                | BoundaryType::List(inner)
                | BoundaryType::Map(_, inner) => walk.enter(inner),
                BoundaryType::Result(ok, err) => walk.enter_all([ok.as_ref(), err.as_ref()]),
                BoundaryType::Tuple(items) => walk.enter_all(items.iter()),
                BoundaryType::Record(fields) => walk.enter_all(fields.values()),
                BoundaryType::OpenRecord(_) => return true,
                BoundaryType::Enum { variants, .. } => {
                    walk.enter_all(variants.values().flatten());
                }
                BoundaryType::Pipe(elem) => walk.enter(elem),
            }
        }
        false
    }

    /// Returns whether runtime value `v` conforms to this boundary type.
    #[inline]
    pub fn matches_value(&self, v: &Value) -> bool {
        match (self, v) {
            (BoundaryType::Int, Value::Int(_))
            | (BoundaryType::Float, Value::Float(_))
            | (BoundaryType::Bool, Value::Bool(_))
            | (BoundaryType::Text, Value::Text(_))
            | (BoundaryType::Bytes, Value::Bytes(_))
            | (BoundaryType::Dyn, Value::Dyn(_))
            | (BoundaryType::Unit, Value::Unit)
            | (BoundaryType::Option(_), Value::Option(None)) => true,
            (BoundaryType::Opaque(name), Value::Opaque(o)) => o.tag() == name.as_str(),
            (BoundaryType::Pipe(_), Value::Pipe(_)) => true,
            (
                BoundaryType::Int
                | BoundaryType::Float
                | BoundaryType::Bool
                | BoundaryType::Text
                | BoundaryType::Bytes
                | BoundaryType::Dyn
                | BoundaryType::Unit
                | BoundaryType::Opaque(_),
                _,
            ) => false,
            _ => self.matches_value_compound(v),
        }
    }

    #[inline(never)]
    fn matches_value_compound(&self, v: &Value) -> bool {
        let mut walk: Traversal<(&BoundaryType, &Value), Infallible> = Traversal::new();
        walk.enter((self, v));
        while let Some(event) = walk.next() {
            let (ty, val) = match event {
                Event::Enter(pair) => pair,
                Event::Exit(never) => match never {},
            };
            match (ty, val) {
                (BoundaryType::Int, Value::Int(_))
                | (BoundaryType::Float, Value::Float(_))
                | (BoundaryType::Bool, Value::Bool(_))
                | (BoundaryType::Text, Value::Text(_))
                | (BoundaryType::Bytes, Value::Bytes(_))
                | (BoundaryType::Dyn, Value::Dyn(_))
                | (BoundaryType::Unit, Value::Unit)
                | (BoundaryType::Option(_), Value::Option(None)) => {}
                (BoundaryType::Opaque(name), Value::Opaque(o)) => {
                    if o.tag() != name.as_str() {
                        return false;
                    }
                }
                (BoundaryType::ScriptOpaque { name, inner }, Value::Variant(variant)) => {
                    if name != variant.enum_name.as_ref() || name != variant.tag.as_ref() {
                        return false;
                    }
                    let Some(actual) = &variant.payload else {
                        return false;
                    };
                    walk.enter((inner, actual));
                }
                (BoundaryType::Option(inner), Value::Option(Some(v))) => {
                    walk.enter((inner, v));
                }
                (BoundaryType::Result(ok, _), Value::Result(Ok(v))) => {
                    walk.enter((ok, v));
                }
                (BoundaryType::Result(_, err), Value::Result(Err(v))) => {
                    walk.enter((err, v));
                }
                (BoundaryType::List(elem), Value::List(list)) => {
                    walk.enter_all(list.as_slice().iter().map(|item| (elem.as_ref(), item)));
                }
                (BoundaryType::Tuple(tys), Value::Tuple(vals)) => {
                    if tys.len() < 2 || tys.len() != vals.len() {
                        return false;
                    }
                    walk.enter_all(tys.iter().zip(vals.iter()));
                }
                (BoundaryType::Map(kty, vty), Value::Map(map)) => {
                    for (k, v) in map.iter() {
                        if !kty.matches_key(k) {
                            return false;
                        }
                        walk.enter((vty, v));
                    }
                }
                (BoundaryType::Set(kty), Value::Set(set)) => {
                    if !set.iter().all(|k| kty.matches_key(k)) {
                        return false;
                    }
                }
                (BoundaryType::Record(field_tys), Value::Record(rec)) => {
                    if field_tys.len() != rec.len() {
                        return false;
                    }
                    for (k, fty) in field_tys {
                        let Some(fval) = rec.get(k.as_str()) else {
                            return false;
                        };
                        walk.enter((fty, fval));
                    }
                }
                (BoundaryType::OpenRecord(field_tys), Value::Record(rec)) => {
                    for (k, fty) in field_tys {
                        let Some(fval) = rec.get(k.as_str()) else {
                            return false;
                        };
                        walk.enter((fty, fval));
                    }
                    for (k, fval) in rec.iter() {
                        if !field_tys.contains_key(k.as_ref()) && !is_boundary_value(fval) {
                            return false;
                        }
                    }
                }
                (BoundaryType::Enum { name, variants }, Value::Variant(variant)) => {
                    if variants.is_empty() || name != variant.enum_name.as_ref() {
                        return false;
                    }
                    match (variants.get(variant.tag.as_ref()), &variant.payload) {
                        (Some(None), None) => {}
                        (Some(Some(expected)), Some(actual)) => walk.enter((expected, actual)),
                        _ => return false,
                    }
                }
                (BoundaryType::Pipe(_), Value::Pipe(_)) => {}
                _ => return false,
            }
        }
        true
    }

    #[inline]
    pub(crate) fn to_type_id(&self, arena: &mut TypeArena) -> TypeId {
        match self {
            BoundaryType::Int => TypeId::INT,
            BoundaryType::Float => TypeId::FLOAT,
            BoundaryType::Bool => TypeId::BOOL,
            BoundaryType::Text => TypeId::TEXT,
            BoundaryType::Bytes => TypeId::BYTES,
            BoundaryType::Dyn => TypeId::DYN,
            BoundaryType::Unit => TypeId::UNIT,
            BoundaryType::Opaque(name) | BoundaryType::ScriptOpaque { name, .. } => {
                let name_id = arena.intern_name(name.as_str());
                arena.intern_opaque(name_id)
            }
            BoundaryType::Set(k) => {
                let k_id = k.to_type_id(arena);
                arena.intern_set(k_id)
            }
            _ => self.to_type_id_compound(arena),
        }
    }

    #[inline(never)]
    fn to_type_id_compound(&self, arena: &mut TypeArena) -> TypeId {
        enum Exit {
            Option,
            Result,
            List,
            Tuple(usize),
            Map(KeyType),
            Record(Vec<crate::types::NameId>),
            Enum {
                name: crate::types::NameId,
                tags: Vec<(crate::types::NameId, bool)>,
            },
            Pipe,
        }

        let mut walk: Traversal<&BoundaryType, Exit> = Traversal::new();
        let mut built: Vec<TypeId> = Vec::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(cur) => match cur {
                    BoundaryType::Int => built.push(TypeId::INT),
                    BoundaryType::Float => built.push(TypeId::FLOAT),
                    BoundaryType::Bool => built.push(TypeId::BOOL),
                    BoundaryType::Text => built.push(TypeId::TEXT),
                    BoundaryType::Bytes => built.push(TypeId::BYTES),
                    BoundaryType::Dyn => built.push(TypeId::DYN),
                    BoundaryType::Unit => built.push(TypeId::UNIT),
                    BoundaryType::Opaque(name) | BoundaryType::ScriptOpaque { name, .. } => {
                        let name_id = arena.intern_name(name.as_str());
                        built.push(arena.intern_opaque(name_id));
                    }
                    BoundaryType::Set(k) => {
                        let k_id = k.to_type_id(arena);
                        built.push(arena.intern_set(k_id));
                    }
                    BoundaryType::Option(inner) => {
                        walk.exit(Exit::Option);
                        walk.enter(inner);
                    }
                    BoundaryType::Result(ok, err) => {
                        walk.exit(Exit::Result);
                        walk.enter_all([ok.as_ref(), err.as_ref()]);
                    }
                    BoundaryType::List(elem) => {
                        walk.exit(Exit::List);
                        walk.enter(elem);
                    }
                    BoundaryType::Tuple(items) => {
                        walk.exit(Exit::Tuple(items.len()));
                        walk.enter_all(items.iter());
                    }
                    BoundaryType::Map(k, v) => {
                        walk.exit(Exit::Map(k.clone()));
                        walk.enter(v);
                    }
                    BoundaryType::Record(fields) | BoundaryType::OpenRecord(fields) => {
                        let keys: Vec<crate::types::NameId> = fields
                            .keys()
                            .map(|k| arena.intern_name(k.as_str()))
                            .collect();
                        walk.exit(Exit::Record(keys));
                        walk.enter_all(fields.values());
                    }
                    BoundaryType::Enum { name, variants } => {
                        let name_id = arena.intern_name(name.as_str());
                        let tags: Vec<(crate::types::NameId, bool)> = variants
                            .iter()
                            .map(|(tag, payload)| {
                                (arena.intern_name(tag.as_str()), payload.is_some())
                            })
                            .collect();
                        walk.exit(Exit::Enum {
                            name: name_id,
                            tags,
                        });
                        walk.enter_all(variants.values().flatten());
                    }
                    BoundaryType::Pipe(elem) => {
                        walk.exit(Exit::Pipe);
                        walk.enter(elem);
                    }
                },
                Event::Exit(exit) => {
                    let ty = match exit {
                        Exit::Option => arena.intern_option(built.pop().expect("option inner")),
                        Exit::Result => {
                            let err = built.pop().expect("result err");
                            let ok = built.pop().expect("result ok");
                            arena.intern_result(ok, err)
                        }
                        Exit::List => arena.intern_list(built.pop().expect("list elem")),
                        Exit::Tuple(len) => {
                            let start = built.len() - len;
                            let elems: Vec<TypeId> = built.drain(start..).collect();
                            arena.intern_tuple(&elems)
                        }
                        Exit::Map(k) => {
                            let v = built.pop().expect("map value");
                            let k_id = k.to_type_id(arena);
                            arena.intern_map(k_id, v)
                        }
                        Exit::Record(keys) => {
                            let start = built.len() - keys.len();
                            let fields: Vec<(crate::types::NameId, TypeId)> =
                                keys.into_iter().zip(built.drain(start..)).collect();
                            arena.intern_record_sorted(&fields, None)
                        }
                        Exit::Enum { name, tags } => {
                            let payloads = tags.iter().filter(|(_, has)| *has).count();
                            let start = built.len() - payloads;
                            let mut vals = built.drain(start..);
                            let mut variants = Vec::with_capacity(tags.len());
                            for (tag, has_payload) in tags {
                                let payload = if has_payload {
                                    vals.next().expect("variant payload").0
                                } else {
                                    u32::MAX
                                };
                                variants.push((tag, payload));
                            }
                            arena.intern_enum_sorted(name, &variants)
                        }
                        Exit::Pipe => {
                            let elem = built.pop().expect("pipe elem");
                            arena.intern_pipe(elem, EffectRowId::PURE)
                        }
                    };
                    built.push(ty);
                }
            }
        }
        built.pop().expect("root type")
    }

    #[inline]
    pub(crate) fn to_type_id_with_infer(&self, infer: &mut crate::types::Infer) -> TypeId {
        match self {
            BoundaryType::Int => TypeId::INT,
            BoundaryType::Float => TypeId::FLOAT,
            BoundaryType::Bool => TypeId::BOOL,
            BoundaryType::Text => TypeId::TEXT,
            BoundaryType::Bytes => TypeId::BYTES,
            BoundaryType::Dyn => TypeId::DYN,
            BoundaryType::Unit => TypeId::UNIT,
            BoundaryType::Opaque(name) | BoundaryType::ScriptOpaque { name, .. } => {
                let name_id = infer.arena.intern_name(name.as_str());
                infer.arena.intern_opaque(name_id)
            }
            BoundaryType::Set(k) => {
                let k_id = k.to_type_id(&mut infer.arena);
                infer.arena.intern_set(k_id)
            }
            _ => self.to_type_id_with_infer_compound(infer),
        }
    }

    #[inline(never)]
    fn to_type_id_with_infer_compound(&self, infer: &mut crate::types::Infer) -> TypeId {
        enum Exit {
            Option,
            Result,
            List,
            Tuple(usize),
            Map(KeyType),
            Record(Vec<crate::types::NameId>),
            OpenRecord(Vec<crate::types::NameId>),
            Enum {
                name: crate::types::NameId,
                tags: Vec<(crate::types::NameId, bool)>,
            },
            Pipe,
        }

        let mut walk: Traversal<&BoundaryType, Exit> = Traversal::new();
        let mut built: Vec<TypeId> = Vec::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(cur) => match cur {
                    BoundaryType::Int => built.push(TypeId::INT),
                    BoundaryType::Float => built.push(TypeId::FLOAT),
                    BoundaryType::Bool => built.push(TypeId::BOOL),
                    BoundaryType::Text => built.push(TypeId::TEXT),
                    BoundaryType::Bytes => built.push(TypeId::BYTES),
                    BoundaryType::Dyn => built.push(TypeId::DYN),
                    BoundaryType::Unit => built.push(TypeId::UNIT),
                    BoundaryType::Opaque(name) | BoundaryType::ScriptOpaque { name, .. } => {
                        let name_id = infer.arena.intern_name(name.as_str());
                        built.push(infer.arena.intern_opaque(name_id));
                    }
                    BoundaryType::Set(k) => {
                        let k_id = k.to_type_id(&mut infer.arena);
                        built.push(infer.arena.intern_set(k_id));
                    }
                    BoundaryType::Option(inner) => {
                        walk.exit(Exit::Option);
                        walk.enter(inner);
                    }
                    BoundaryType::Result(ok, err) => {
                        walk.exit(Exit::Result);
                        walk.enter_all([ok.as_ref(), err.as_ref()]);
                    }
                    BoundaryType::List(elem) => {
                        walk.exit(Exit::List);
                        walk.enter(elem);
                    }
                    BoundaryType::Tuple(items) => {
                        walk.exit(Exit::Tuple(items.len()));
                        walk.enter_all(items.iter());
                    }
                    BoundaryType::Map(k, v) => {
                        walk.exit(Exit::Map(k.clone()));
                        walk.enter(v);
                    }
                    BoundaryType::Record(fields) => {
                        let keys: Vec<crate::types::NameId> = fields
                            .keys()
                            .map(|k| infer.arena.intern_name(k.as_str()))
                            .collect();
                        walk.exit(Exit::Record(keys));
                        walk.enter_all(fields.values());
                    }
                    BoundaryType::OpenRecord(fields) => {
                        let keys: Vec<crate::types::NameId> = fields
                            .keys()
                            .map(|k| infer.arena.intern_name(k.as_str()))
                            .collect();
                        walk.exit(Exit::OpenRecord(keys));
                        walk.enter_all(fields.values());
                    }
                    BoundaryType::Enum { name, variants } => {
                        let name_id = infer.arena.intern_name(name.as_str());
                        let tags: Vec<(crate::types::NameId, bool)> = variants
                            .iter()
                            .map(|(tag, payload)| {
                                (infer.arena.intern_name(tag.as_str()), payload.is_some())
                            })
                            .collect();
                        walk.exit(Exit::Enum {
                            name: name_id,
                            tags,
                        });
                        walk.enter_all(variants.values().flatten());
                    }
                    BoundaryType::Pipe(elem) => {
                        walk.exit(Exit::Pipe);
                        walk.enter(elem);
                    }
                },
                Event::Exit(exit) => {
                    let ty = match exit {
                        Exit::Option => infer
                            .arena
                            .intern_option(built.pop().expect("option inner")),
                        Exit::Result => {
                            let err = built.pop().expect("result err");
                            let ok = built.pop().expect("result ok");
                            infer.arena.intern_result(ok, err)
                        }
                        Exit::List => infer.arena.intern_list(built.pop().expect("list elem")),
                        Exit::Tuple(len) => {
                            let start = built.len() - len;
                            let elems: Vec<TypeId> = built.drain(start..).collect();
                            infer.arena.intern_tuple(&elems)
                        }
                        Exit::Map(k) => {
                            let v = built.pop().expect("map value");
                            let k_id = k.to_type_id(&mut infer.arena);
                            infer.arena.intern_map(k_id, v)
                        }
                        Exit::Record(keys) => {
                            let start = built.len() - keys.len();
                            let fields: Vec<(crate::types::NameId, TypeId)> =
                                keys.into_iter().zip(built.drain(start..)).collect();
                            infer.arena.intern_record_sorted(&fields, None)
                        }
                        Exit::OpenRecord(keys) => {
                            let start = built.len() - keys.len();
                            let fields: Vec<(crate::types::NameId, TypeId)> =
                                keys.into_iter().zip(built.drain(start..)).collect();
                            let row = infer.fresh_var();
                            infer.arena.intern_record_sorted(&fields, Some(row))
                        }
                        Exit::Enum { name, tags } => {
                            let payloads = tags.iter().filter(|(_, has)| *has).count();
                            let start = built.len() - payloads;
                            let mut vals = built.drain(start..);
                            let mut variants = Vec::with_capacity(tags.len());
                            for (tag, has_payload) in tags {
                                let payload = if has_payload {
                                    vals.next().expect("variant payload").0
                                } else {
                                    u32::MAX
                                };
                                variants.push((tag, payload));
                            }
                            infer.arena.intern_enum_sorted(name, &variants)
                        }
                        Exit::Pipe => {
                            let elem = built.pop().expect("pipe elem");
                            let ev = infer.fresh_effect_var();
                            let eff = infer
                                .arena
                                .intern_effect_row(crate::types::ArenaEffectRow::open(ev));
                            infer.arena.intern_pipe(elem, eff)
                        }
                    };
                    built.push(ty);
                }
            }
        }
        built.pop().expect("root type")
    }

    #[inline]
    fn from_type_id(
        arena: &TypeArena,
        aliases: Option<&crate::lower::TypeAliases>,
        root: TypeId,
        pos: Position,
    ) -> Result<BoundaryType, BoundaryReject> {
        match arena.node(root) {
            TypeNode::Int => return Ok(BoundaryType::Int),
            TypeNode::Float => return Ok(BoundaryType::Float),
            TypeNode::Bool => return Ok(BoundaryType::Bool),
            TypeNode::Text => return Ok(BoundaryType::Text),
            TypeNode::Bytes => return Ok(BoundaryType::Bytes),
            TypeNode::Dyn => return Ok(BoundaryType::Dyn),
            TypeNode::Unit => return Ok(BoundaryType::Unit),
            TypeNode::Opaque(name) => {
                let name_str = arena.name(name);
                if !aliases.is_some_and(|a| a.is_script_opaque(name_str)) {
                    return Ok(BoundaryType::Opaque(name_str.to_string()));
                }
            }
            TypeNode::Var(_) => return Err(BoundaryReject::Open),
            _ => {}
        }
        Self::from_type_id_compound(arena, aliases, root, pos)
    }

    #[inline(never)]
    fn from_type_id_compound(
        arena: &TypeArena,
        aliases: Option<&crate::lower::TypeAliases>,
        root: TypeId,
        pos: Position,
    ) -> Result<BoundaryType, BoundaryReject> {
        enum Exit {
            ScriptOpaque(String),
            Option,
            Result,
            List,
            Tuple(usize),
            Map(KeyType),
            Record {
                keys: Vec<String>,
                open: bool,
            },
            Enum {
                name: String,
                tags: Vec<(String, bool)>,
            },
            Pipe,
        }

        let mut walk: Traversal<(bool, TypeId, Position), Exit> = Traversal::new();
        let mut built: Vec<BoundaryType> = Vec::new();
        walk.enter((false, root, pos));
        while let Some(event) = walk.next() {
            match event {
                Event::Enter((use_alias_arena, cur, cur_pos)) => {
                    let cur_arena = if use_alias_arena {
                        aliases.expect("alias arena").type_arena()
                    } else {
                        arena
                    };
                    match cur_arena.node(cur) {
                        TypeNode::Int => built.push(BoundaryType::Int),
                        TypeNode::Float => built.push(BoundaryType::Float),
                        TypeNode::Bool => built.push(BoundaryType::Bool),
                        TypeNode::Text => built.push(BoundaryType::Text),
                        TypeNode::Bytes => built.push(BoundaryType::Bytes),
                        TypeNode::Dyn => built.push(BoundaryType::Dyn),
                        TypeNode::Unit => built.push(BoundaryType::Unit),
                        TypeNode::Opaque(name) => {
                            let name_str = cur_arena.name(name);
                            if let Some(a) = aliases.filter(|a| a.is_script_opaque(name_str)) {
                                let Some(inner_ty) = a.script_opaque_inner_type(name_str) else {
                                    return Err(BoundaryReject::Unsupported);
                                };
                                walk.exit(Exit::ScriptOpaque(name_str.to_string()));
                                walk.enter((true, inner_ty, Position::Return));
                            } else {
                                built.push(BoundaryType::Opaque(name_str.to_string()));
                            }
                        }
                        TypeNode::Option(inner) => {
                            walk.exit(Exit::Option);
                            walk.enter((use_alias_arena, inner, cur_pos));
                        }
                        TypeNode::Result(ok, err) => {
                            walk.exit(Exit::Result);
                            walk.enter_all([
                                (use_alias_arena, ok, cur_pos),
                                (use_alias_arena, err, cur_pos),
                            ]);
                        }
                        TypeNode::List(elem) => {
                            walk.exit(Exit::List);
                            walk.enter((use_alias_arena, elem, cur_pos));
                        }
                        TypeNode::Tuple { start, len } => {
                            let items = cur_arena.type_slice(start, len);
                            if items.len() < 2 {
                                return Err(BoundaryReject::Unsupported);
                            }
                            walk.exit(Exit::Tuple(items.len()));
                            walk.enter_all(
                                items.iter().map(|&item| (use_alias_arena, item, cur_pos)),
                            );
                        }
                        TypeNode::Map(k, v) => {
                            let kty = KeyType::from_type_id(cur_arena, aliases, k)?;
                            walk.exit(Exit::Map(kty));
                            walk.enter((use_alias_arena, v, cur_pos));
                        }
                        TypeNode::Set(k) => built.push(BoundaryType::set(KeyType::from_type_id(
                            cur_arena, aliases, k,
                        )?)),
                        TypeNode::Record { start, len, tail } => {
                            let fields = cur_arena.field_slice(start, len);
                            let open = tail != u32::MAX;
                            if open && cur_pos == Position::Return {
                                return Err(BoundaryReject::Open);
                            }
                            let keys: Vec<String> = fields
                                .iter()
                                .map(|&(k, _)| cur_arena.name(k).to_string())
                                .collect();
                            walk.exit(Exit::Record { keys, open });
                            walk.enter_all(
                                fields.iter().map(|&(_, v)| (use_alias_arena, v, cur_pos)),
                            );
                        }
                        TypeNode::Enum { name, start, len } => {
                            let variants = cur_arena.variant_slice(start, len);
                            if variants.is_empty() {
                                return Err(BoundaryReject::Unsupported);
                            }
                            let tags: Vec<(String, bool)> = variants
                                .iter()
                                .map(|&(tag, payload)| {
                                    (cur_arena.name(tag).to_string(), payload != u32::MAX)
                                })
                                .collect();
                            walk.exit(Exit::Enum {
                                name: cur_arena.name(name).to_string(),
                                tags,
                            });
                            walk.enter_all(variants.iter().filter_map(|&(_, p)| {
                                (p != u32::MAX).then_some((
                                    use_alias_arena,
                                    TypeId(p),
                                    Position::Return,
                                ))
                            }));
                        }
                        TypeNode::Pipe(elem, _) => {
                            walk.exit(Exit::Pipe);
                            walk.enter((use_alias_arena, elem, cur_pos));
                        }
                        TypeNode::Var(_) => return Err(BoundaryReject::Open),
                        _ => return Err(BoundaryReject::Unsupported),
                    }
                }
                Event::Exit(exit) => {
                    let node = match exit {
                        Exit::ScriptOpaque(name) => {
                            let inner = built.pop().expect("script opaque inner");
                            if inner.contains_pipe() {
                                return Err(BoundaryReject::Unsupported);
                            }
                            BoundaryType::script_opaque(name, inner)
                        }
                        Exit::Option => BoundaryType::option(built.pop().expect("option inner")),
                        Exit::Result => {
                            let err = built.pop().expect("result err");
                            let ok = built.pop().expect("result ok");
                            BoundaryType::result(ok, err)
                        }
                        Exit::List => BoundaryType::list(built.pop().expect("list elem")),
                        Exit::Tuple(len) => {
                            let start = built.len() - len;
                            BoundaryType::tuple(built.drain(start..).collect())
                        }
                        Exit::Map(k) => BoundaryType::map(k, built.pop().expect("map value")),
                        Exit::Record { keys, open } => {
                            let start = built.len() - keys.len();
                            let mut fields = BTreeMap::new();
                            for (k, v) in keys.into_iter().zip(built.drain(start..)) {
                                fields.insert(k, v);
                            }
                            if open {
                                BoundaryType::open_record(fields)
                            } else {
                                BoundaryType::record(fields)
                            }
                        }
                        Exit::Enum { name, tags } => {
                            let payloads = tags.iter().filter(|(_, has)| *has).count();
                            let start = built.len() - payloads;
                            let mut vals = built.drain(start..);
                            let mut variants = BTreeMap::new();
                            for (tag, has_payload) in tags {
                                let payload = if has_payload {
                                    let b = vals.next().expect("variant payload");
                                    if b.contains_pipe() {
                                        return Err(BoundaryReject::Unsupported);
                                    }
                                    Some(b)
                                } else {
                                    None
                                };
                                variants.insert(tag, payload);
                            }
                            BoundaryType::Enum { name, variants }
                        }
                        Exit::Pipe => BoundaryType::pipe(built.pop().expect("pipe elem")),
                    };
                    built.push(node);
                }
            }
        }
        Ok(built.pop().expect("root boundary type"))
    }
}

/// Effect row carried by a [`Signature`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    /// Whether the function performs host IO commands (`io_untagged || !io_caps.is_empty()`).
    pub io: bool,
    /// Whether the function performs untagged or unrestricted host IO.
    pub io_untagged: bool,
    /// Sorted set of host-defined IO capability labels required by the function.
    pub io_caps: BTreeSet<String>,
    /// Distinct boundary failure types the function may raise via `fail`,
    /// ordered canonically by formatted type name.
    pub fails: Vec<BoundaryType>,
}

impl Effects {
    /// Returns `true` when any IO effect (untagged or capability-tagged) is present.
    pub fn has_io(&self) -> bool {
        self.io || self.io_untagged || !self.io_caps.is_empty()
    }

    /// Returns `true` when no effects are present (pure function).
    pub fn is_pure(&self) -> bool {
        !self.has_io() && self.fails.is_empty()
    }
}

impl fmt::Display for Effects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_pure() {
            return Ok(());
        }
        let show_untagged = self.io_untagged || (self.io && self.io_caps.is_empty());
        let mut items: Vec<String> =
            Vec::with_capacity(usize::from(show_untagged) + self.io_caps.len() + self.fails.len());
        if show_untagged {
            items.push("io".to_string());
        }
        for cap in &self.io_caps {
            items.push(cap.clone());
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
    pub effects: Effects,
}

impl Signature {
    /// Formats the parameter list as `(t1, t2, ...)`.
    pub fn params_text(&self) -> String {
        let names: Vec<String> = self.params.iter().map(ToString::to_string).collect();
        format!("({})", names.join(", "))
    }

    /// Formats the return type (`T` or `T?`).
    pub fn ret_text(&self) -> String {
        if self.ret_optional {
            format!("{}?", self.ret)
        } else {
            self.ret.to_string()
        }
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

pub(crate) fn boundary_type_for_recover_id(
    arena: &TypeArena,
    aliases: Option<&crate::lower::TypeAliases>,
    ty: TypeId,
) -> Result<BoundaryType, BoundaryReject> {
    if let Some(limit) = arena.max_nodes() {
        arena
            .count_tree_nodes(ty, limit)
            .map_err(|_| BoundaryReject::TooLarge)?;
    }
    let bt = BoundaryType::from_type_id(arena, aliases, ty, Position::Return)?;
    if bt.contains_pipe() {
        return Err(BoundaryReject::Unsupported);
    }
    Ok(bt)
}

fn count_signature_nodes(
    arena: &TypeArena,
    params: &[TypeId],
    inner_ret: TypeId,
    effects_id: crate::types::EffectRowId,
    limit: usize,
    memo: &mut Vec<usize>,
) -> Result<usize, usize> {
    let mut total: usize = 0;
    for &ty in params {
        let n = arena.count_tree_nodes_with_memo(ty, limit, memo)?;
        total = total.saturating_add(n);
        if total > limit {
            return Err(total);
        }
    }
    let ret_nodes = arena.count_tree_nodes_with_memo(inner_ret, limit, memo)?;
    total = total.saturating_add(ret_nodes);
    if total > limit {
        return Err(total);
    }
    for fe in &arena.effect_row(effects_id).fails {
        let n = arena.count_tree_nodes_with_memo(fe.ty, limit, memo)?;
        total = total.saturating_add(n);
        if total > limit {
            return Err(total);
        }
    }
    Ok(total)
}

#[inline]
fn scalar_boundary_type(node: TypeNode) -> Option<BoundaryType> {
    match node {
        TypeNode::Int => Some(BoundaryType::Int),
        TypeNode::Float => Some(BoundaryType::Float),
        TypeNode::Bool => Some(BoundaryType::Bool),
        TypeNode::Text => Some(BoundaryType::Text),
        TypeNode::Unit => Some(BoundaryType::Unit),
        _ => None,
    }
}

pub(crate) fn from_inferred(
    inferred: &Inferred,
    aliases: Option<&crate::lower::TypeAliases>,
    ir: &IrArena,
    root: LambdaId,
) -> Result<Signature, Diagnostic> {
    let max_nodes = inferred
        .arena
        .max_nodes()
        .unwrap_or(crate::types::DEFAULT_MAX_TYPE_NODES);
    let eff_row = inferred.arena.effect_row(inferred.effects);
    if eff_row.fails.is_empty() && inferred.params.len() < max_nodes {
        if let Some(ret) = scalar_boundary_type(inferred.arena.node(inferred.ret)) {
            if inferred
                .params
                .iter()
                .all(|&p| scalar_boundary_type(inferred.arena.node(p)).is_some())
            {
                let mut params = Vec::with_capacity(inferred.params.len());
                for &ty in &inferred.params {
                    if let Some(bt) = scalar_boundary_type(inferred.arena.node(ty)) {
                        params.push(bt);
                    }
                }
                return Ok(Signature {
                    params,
                    ret,
                    ret_optional: false,
                    effects: Effects {
                        io: eff_row.has_io(),
                        io_untagged: eff_row.io_untagged,
                        io_caps: eff_row.io_caps.clone(),
                        fails: Vec::new(),
                    },
                });
            }
        }
    }
    let mut memo = vec![0usize; inferred.arena.node_count()];
    from_arena_sig_with_memo(
        &inferred.arena,
        aliases,
        &inferred.params,
        inferred.ret,
        inferred.effects,
        ir,
        root,
        max_nodes,
        &mut memo,
    )
    .map_err(SigReject::into_diagnostic)
}

#[cfg(test)]
pub(crate) fn from_arena_sig(
    arena: &TypeArena,
    inferred_params: &[TypeId],
    ret_ty: TypeId,
    effects_id: crate::types::EffectRowId,
    ir: &IrArena,
    root: LambdaId,
) -> Result<Signature, Diagnostic> {
    let max_nodes = arena
        .max_nodes()
        .unwrap_or(crate::types::DEFAULT_MAX_TYPE_NODES);
    let mut memo = vec![0usize; arena.node_count()];
    from_arena_sig_with_memo(
        arena,
        None,
        inferred_params,
        ret_ty,
        effects_id,
        ir,
        root,
        max_nodes,
        &mut memo,
    )
    .map_err(SigReject::into_diagnostic)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn from_arena_sig_with_memo(
    arena: &TypeArena,
    aliases: Option<&crate::lower::TypeAliases>,
    inferred_params: &[TypeId],
    ret_ty: TypeId,
    effects_id: crate::types::EffectRowId,
    ir: &IrArena,
    root: LambdaId,
    max_nodes: usize,
    memo: &mut Vec<usize>,
) -> Result<Signature, SigReject> {
    let lam = ir.lambda(root);
    let (inner, ret_optional) = match arena.node(ret_ty) {
        TypeNode::Option(inner) => (inner, true),
        _ => (ret_ty, false),
    };
    if count_signature_nodes(arena, inferred_params, inner, effects_id, max_nodes, memo).is_err() {
        return Err(SigReject::BudgetExceeded(Diagnostic::new(
            format!("signature exceeds maximum type nodes ({max_nodes})"),
            lam.pos,
        )));
    }
    let ir_params = ir.param_slice(lam.params_start, lam.params_len);
    let mut params = Vec::with_capacity(inferred_params.len());
    for (&ty, param) in inferred_params.iter().zip(ir_params) {
        let param_name = ir.str(param.name);
        match BoundaryType::from_type_id(arena, aliases, ty, Position::Param) {
            Ok(k) => params.push(k),
            Err(BoundaryReject::Open) => {
                return Err(SigReject::NonBoundary(Diagnostic::new(
                    format!("parameter `{param_name}` has an open type; {OPEN_HINT}"),
                    param.pos,
                )))
            }
            Err(BoundaryReject::Unsupported) => {
                return Err(SigReject::NonBoundary(Diagnostic::new(
                    format!(
                        "parameter `{param_name}` has type {}, which is not a boundary type",
                        arena.render_type_for_diagnostic(ty)
                    ),
                    param.pos,
                )))
            }
            Err(BoundaryReject::TooLarge) => {
                return Err(SigReject::BudgetExceeded(Diagnostic::new(
                    format!("signature exceeds maximum type nodes ({max_nodes})"),
                    param.pos,
                )))
            }
        }
    }
    let pos = ir.expr_pos(lam.body);
    let eff_row = arena.effect_row(effects_id);
    let effects = if eff_row.fails.is_empty() {
        Effects {
            io: eff_row.has_io(),
            io_untagged: eff_row.io_untagged,
            io_caps: eff_row.io_caps.clone(),
            fails: Vec::new(),
        }
    } else {
        let mut fail_by_name: BTreeMap<String, BoundaryType> = BTreeMap::new();
        for ty in arena.canonical_fail_types_id(effects_id) {
            match BoundaryType::from_type_id(arena, aliases, ty, Position::Return) {
                Ok(bt) if !bt.contains_pipe() => {
                    fail_by_name.entry(bt.to_string()).or_insert(bt);
                }
                Ok(_) | Err(BoundaryReject::Unsupported) => {
                    return Err(SigReject::NonBoundary(Diagnostic::new(
                        format!(
                            "failure type `{}` is not a boundary type",
                            arena.render_type_for_diagnostic(ty)
                        ),
                        pos,
                    )));
                }
                Err(BoundaryReject::Open) => {
                    return Err(SigReject::NonBoundary(Diagnostic::new(
                        format!("failure type is open; {OPEN_HINT}"),
                        pos,
                    )));
                }
                Err(BoundaryReject::TooLarge) => {
                    return Err(SigReject::BudgetExceeded(Diagnostic::new(
                        format!("signature exceeds maximum type nodes ({max_nodes})"),
                        pos,
                    )));
                }
            }
        }
        Effects {
            io: eff_row.has_io(),
            io_untagged: eff_row.io_untagged,
            io_caps: eff_row.io_caps.clone(),
            fails: fail_by_name.into_values().collect(),
        }
    };
    match BoundaryType::from_type_id(arena, aliases, inner, Position::Return) {
        Ok(ret) => Ok(Signature {
            params,
            ret,
            ret_optional,
            effects,
        }),
        Err(BoundaryReject::Open) => Err(SigReject::NonBoundary(Diagnostic::new(
            format!("the result has an open type; {OPEN_HINT} or return a value"),
            pos,
        ))),
        Err(BoundaryReject::Unsupported) => Err(SigReject::NonBoundary(Diagnostic::new(
            format!(
                "the result has type {}, which is not a boundary type",
                arena.render_type_for_diagnostic(ret_ty)
            ),
            pos,
        ))),
        Err(BoundaryReject::TooLarge) => Err(SigReject::BudgetExceeded(Diagnostic::new(
            format!("signature exceeds maximum type nodes ({max_nodes})"),
            pos,
        ))),
    }
}

#[cfg(test)]
mod walk_tests;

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
        let f = declare(
            "swap_inc",
            r#"(fn [p] (tuple (str (snd p) "!") (+ (fst p) 1)))"#,
        )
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
            r#"(fn [m] (assoc m "total" (+ (get-or m "a" 0) 1)))"#,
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
        let open_list = declare("f", "(fn [] [])").unwrap_err();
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
        assert!(empty_open_ty.matches_value(&Value::record(non_empty_rec)));
        assert!(empty_open_ty.matches_value(&Value::record(BTreeMap::new())));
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

        let ret_list = declare("f", "(fn [ev] (if (> (:age ev) 0) (cons ev []) []))").unwrap_err();
        assert!(
            ret_list.message.contains("result has an open type"),
            "expected list return open error, got: {}",
            ret_list.message
        );

        let ret_tuple = declare("f", "(fn [ev] (tuple (+ (:age ev) 1) ev))").unwrap_err();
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

    #[test]
    fn given_pipe_param_and_return_when_declared_then_signature_and_artifact_work() {
        let f_stream = declare("inc_pipe", "(fn [s] (pipe/map s (fn [x] (+ x 1))))")
            .expect("pipe boundary should declare");
        assert_eq!(
            f_stream.signature().to_string(),
            "((pipe int)) -> (pipe int)"
        );
        assert!(!f_stream.signature().effects.io);
        assert!(f_stream.signature().has_pipe());
        let restored = CompiledFn::from_artifact_text(&f_stream.to_artifact_text())
            .expect("pipe signature artifact should round-trip");
        assert_eq!(restored.signature(), f_stream.signature());

        let f_agg = declare(
            "sum_pipe",
            "(fn [s] (pipe/fold s 0 (fn [acc x] (+ acc x))))",
        )
        .expect("pipe -> io boundary should declare");
        assert_eq!(f_agg.signature().to_string(), "((pipe int)) -> int ! {io}");
        assert!(f_agg.signature().effects.io);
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

        let mut arena = crate::types::TypeArena::new();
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
        let enum_id = arena.intern_type(&enum_type_ir);
        assert_eq!(
            BoundaryType::from_type_id(&arena, None, enum_id, Position::Param),
            Ok(event_ty.clone())
        );
        assert_eq!(
            KeyType::from_type_id(&arena, None, enum_id),
            Err(BoundaryReject::Unsupported)
        );
        assert_eq!(event_ty.to_type_id(&mut arena), enum_id);
    }

    #[test]
    fn given_opaque_key_type_when_matched_and_converted_then_rules_hold() {
        use super::{BoundaryReject, KeyType};
        use crate::value::Key;

        let kt = KeyType::opaque("pg/uuid");
        assert_eq!(kt, KeyType::Opaque("pg/uuid".to_string()));
        assert_eq!(kt.name(), "pg/uuid");
        assert_eq!(kt.to_string(), "pg/uuid");

        let ok_key = Key::Opaque(std::sync::Arc::new(crate::value::OpaqueVal::new(
            "pg/uuid",
            [1u8, 2, 3],
        )));
        let wrong_tag = Key::Opaque(std::sync::Arc::new(crate::value::OpaqueVal::new(
            "Decimal",
            [1u8, 2, 3],
        )));
        assert!(kt.matches_key(&ok_key));
        assert!(!kt.matches_key(&wrong_tag));
        assert!(!kt.matches_key(&Key::Int(1)));

        let mut arena = crate::types::TypeArena::new();
        let tid = kt.to_type_id(&mut arena);
        assert_eq!(KeyType::from_type_id(&arena, None, tid), Ok(kt.clone()));
        assert_eq!(
            KeyType::from_type_id(&arena, None, crate::types::TypeId::FLOAT),
            Err(BoundaryReject::Unsupported)
        );
    }

    #[test]
    fn given_opaque_boundary_type_when_matched_rendered_and_converted_then_rules_hold() {
        use super::{is_boundary_value, BoundaryType, KeyType, Position};

        let ts_ty = BoundaryType::opaque("pg/timestamptz");
        assert_eq!(ts_ty, BoundaryType::Opaque("pg/timestamptz".to_string()));
        assert_eq!(ts_ty.to_string(), "pg/timestamptz");
        assert_eq!(format!("{ts_ty:?}"), "Opaque(\"pg/timestamptz\")");
        assert!(!ts_ty.contains_pipe());
        assert!(!ts_ty.contains_open_record());

        let ts_val = Value::opaque_bytes("pg/timestamptz", [0u8, 1, 2]);
        let other_val = Value::opaque_bytes("Uuid", [0u8, 1, 2]);
        assert!(ts_ty.matches_value(&ts_val));
        assert!(!ts_ty.matches_value(&other_val));
        assert!(!ts_ty.matches_value(&Value::Int(0)));
        assert!(is_boundary_value(&ts_val));
        assert!(!is_boundary_value(&Value::opaque_bytes("", [1u8])));

        let map_ty = BoundaryType::map(KeyType::opaque("Uuid"), ts_ty.clone());
        assert_eq!(map_ty.to_string(), "(map Uuid pg/timestamptz)");
        let set_ty = BoundaryType::set(KeyType::opaque("Uuid"));
        assert_eq!(set_ty.to_string(), "(set Uuid)");

        let mut arena = crate::types::TypeArena::new();
        let tid = ts_ty.to_type_id(&mut arena);
        assert_eq!(
            BoundaryType::from_type_id(&arena, None, tid, Position::Param),
            Ok(ts_ty.clone())
        );
        assert_eq!(
            BoundaryType::from_type_id(&arena, None, tid, Position::Return),
            Ok(ts_ty)
        );
    }

    #[test]
    fn given_script_opaque_and_enum_key_types_when_matched_and_rendered_then_rules_hold() {
        use super::{BoundaryReject, KeyType};
        use crate::value::Key;

        let email_kt = KeyType::script_opaque("Email", KeyType::Text);
        assert_eq!(email_kt.name(), "Email");
        assert_eq!(email_kt.to_string(), "Email");
        assert_eq!(
            format!("{email_kt:?}"),
            "ScriptOpaque { name: \"Email\", inner: Text }"
        );

        let good_email = Key::variant("Email", "Email", Some(Key::Text("a@b.test".into())));
        let raw_text = Key::Text("a@b.test".into());
        let wrong_name = Key::variant("Other", "Other", Some(Key::Text("a@b.test".into())));
        let wrong_tag = Key::variant("Email", "Wrong", Some(Key::Text("a@b.test".into())));
        let no_payload = Key::variant("Email", "Email", None);
        let wrong_inner = Key::variant("Email", "Email", Some(Key::Int(1)));
        assert!(email_kt.matches_key(&good_email));
        assert!(!email_kt.matches_key(&raw_text));
        assert!(!email_kt.matches_key(&wrong_name));
        assert!(!email_kt.matches_key(&wrong_tag));
        assert!(!email_kt.matches_key(&no_payload));
        assert!(!email_kt.matches_key(&wrong_inner));

        let prio_kt = KeyType::enum_type(
            "Priority",
            BTreeMap::from([
                ("Low".to_string(), None),
                ("Custom".to_string(), Some(KeyType::Int)),
            ]),
        );
        assert_eq!(prio_kt.name(), "Priority");
        assert_eq!(prio_kt.to_string(), "Priority");
        assert!(prio_kt.matches_key(&Key::variant_with_ordinal("Priority", "Low", 0, None)));
        assert!(prio_kt.matches_key(&Key::variant_with_ordinal(
            "Priority",
            "Custom",
            1,
            Some(Key::Int(5)),
        )));
        assert!(!prio_kt.matches_key(&Key::variant("Priority", "Low", Some(Key::Int(1)))));
        assert!(!prio_kt.matches_key(&Key::variant("Priority", "Custom", None)));
        assert!(!prio_kt.matches_key(&Key::variant("Other", "Low", None)));
        assert!(!prio_kt.matches_key(&Key::Int(1)));

        let mut arena = crate::types::TypeArena::new();
        let prio_tid = prio_kt.to_type_id(&mut arena);
        assert_eq!(
            KeyType::from_type_id(&arena, None, prio_tid),
            Ok(prio_kt.clone())
        );
        assert_eq!(
            KeyType::from_type_id(&arena, None, crate::types::TypeId::FLOAT),
            Err(BoundaryReject::Unsupported)
        );
    }

    #[test]
    fn given_script_opaque_boundary_type_when_matched_and_rendered_then_rules_hold() {
        use super::BoundaryType;

        let email_bt = BoundaryType::script_opaque("Email", BoundaryType::Text);
        assert_eq!(email_bt.to_string(), "Email");
        assert_eq!(
            format!("{email_bt:?}"),
            "ScriptOpaque { name: \"Email\", inner: Text }"
        );
        assert!(!email_bt.contains_pipe());
        assert!(!email_bt.contains_open_record());

        let wrapped = Value::variant("Email", "Email", Some(Value::text("a@b.test")));
        assert!(email_bt.matches_value(&wrapped));
        assert!(!email_bt.matches_value(&Value::text("a@b.test")));
        assert!(!email_bt.matches_value(&Value::variant(
            "Other",
            "Other",
            Some(Value::text("a@b.test")),
        )));
        assert!(!email_bt.matches_value(&Value::variant(
            "Email",
            "Other",
            Some(Value::text("a@b.test")),
        )));
        assert!(!email_bt.matches_value(&Value::variant("Email", "Email", None)));
        assert!(!email_bt.matches_value(&Value::variant("Email", "Email", Some(Value::Int(1)))));
    }

    #[test]
    fn given_bytes_type_when_declared_compared_keyed_and_checked_for_collisions_then_rules_hold() {
        use super::{BoundaryType, KeyType};
        use crate::{
            declare, declare_with, CommandSig, CommandType, Dialect, Key, Limits, OpaqueTypeSpec,
            DEFAULT_FUEL,
        };

        assert_eq!(BoundaryType::Bytes.to_string(), "bytes");
        assert_eq!(KeyType::Bytes.name(), "bytes");
        assert_eq!(KeyType::Bytes.to_string(), "bytes");
        assert!(BoundaryType::Bytes.matches_value(&Value::bytes([1u8, 2])));
        assert!(!BoundaryType::Bytes.matches_value(&Value::text("ab")));
        assert!(KeyType::Bytes.matches_key(&Key::Bytes(std::sync::Arc::from([1u8, 2]))));
        assert!(!KeyType::Bytes.matches_key(&Key::Int(1)));

        let mut arena = crate::types::TypeArena::new();
        let tid = KeyType::Bytes.to_type_id(&mut arena);
        assert_eq!(tid, crate::types::TypeId::BYTES);
        assert_eq!(KeyType::from_type_id(&arena, None, tid), Ok(KeyType::Bytes));

        let f_ord = declare("cmp_bytes", "(fn [^bytes a ^bytes b] (< a b))").expect("cmp_bytes");
        assert_eq!(f_ord.signature().to_string(), "(bytes, bytes) -> bool");
        let limits = Limits::unbounded(DEFAULT_FUEL);
        let out = f_ord.call(&[Value::bytes([1u8, 2]), Value::bytes([1u8, 3])], &limits);
        assert_eq!(out.result, Ok(Value::Bool(true)));

        let f_map = declare("map_bytes", "(fn [^bytes k ^(map bytes int) m] (get m k))")
            .expect("map_bytes");
        assert_eq!(
            f_map.signature().to_string(),
            "(bytes, (map bytes int)) -> int?"
        );

        let dialect = Dialect::new().pure_fn(
            CommandSig::new(
                "echo-bytes",
                vec![CommandType::Scalar(BoundaryType::Bytes)],
                CommandType::Scalar(BoundaryType::Bytes),
            ),
            |args: &[Value], _ctx: &mut crate::HostCallContext<'_>| Ok(args[0].clone()),
        );
        let f_host = declare_with(&dialect, "id_b", "(fn [b] (echo-bytes b))").expect("id_b");
        assert_eq!(f_host.signature().to_string(), "(bytes) -> bytes");
        assert_eq!(
            f_host.call(&[Value::bytes([9u8, 8])], &limits).result,
            Ok(Value::bytes([9u8, 8]))
        );

        let bad_opaque = Dialect::new().opaque_type(OpaqueTypeSpec::new("bytes"));
        assert!(declare_with(&bad_opaque, "f", "(fn [x] (+ x 1))").is_err());

        #[cfg(feature = "modules")]
        {
            let mod_dialect = Dialect::new().with_module_prelude();
            assert!(crate::declare_module(
                &mod_dialect,
                "m",
                "(deftype bytes int)\n(defn f [x] x)"
            )
            .is_err());
            assert!(crate::declare_module(
                &mod_dialect,
                "m",
                "(defdata bytes (B))\n(defn f [x] x)"
            )
            .is_err());
            let m = crate::declare_module(
                &mod_dialect,
                "m",
                "(defsig eq-b [bytes bytes] -> bool)\n(defn eq-b [a b] (= a b))",
            )
            .expect("defsig bytes");
            let eq_b = m.get("eq-b").expect("eq-b exported");
            assert_eq!(eq_b.signature().to_string(), "(bytes, bytes) -> bool");
        }
    }
}
