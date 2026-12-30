use crate::ast::Pos;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use std::fmt;
use std::sync::Arc;

/// Default maximum number of nodes in a declaration's type arena and
/// maximum expanded tree nodes copied out into a single exported signature.
pub const DEFAULT_MAX_TYPE_NODES: usize = 100_000;

pub(crate) const DIAGNOSTIC_TYPE_MAX_CHARS: usize = 512;

/// Bounds on type-arena growth during a declaration and on expanded tree
/// nodes copied out into public signatures, module exports, and artifacts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeLimits {
    /// Maximum nodes in a declaration's type arena and maximum expanded tree
    /// nodes copied out for a single signature.
    pub max_nodes: usize,
}

impl Default for TypeLimits {
    fn default() -> Self {
        Self {
            max_nodes: DEFAULT_MAX_TYPE_NODES,
        }
    }
}

const EMPTY_BUCKET: u32 = u32::MAX;
const NO_ROW: u32 = u32::MAX;
const NO_TYPE: u32 = u32::MAX;
const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;

#[inline]
fn fx_mix(h: u64, v: u64) -> u64 {
    (h.rotate_left(5) ^ v).wrapping_mul(FX_SEED)
}

#[inline]
fn fx_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h = fx_mix(h, u64::from(b));
    }
    h
}

fn heapsort_by<T, F>(slice: &mut [T], mut cmp: F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    let len = slice.len();
    if len <= 1 {
        return;
    }
    let mut start = len / 2;
    while start > 0 {
        start -= 1;
        sift_down(slice, start, len, &mut cmp);
    }
    let mut end = len;
    while end > 1 {
        end -= 1;
        slice.swap(0, end);
        sift_down(slice, 0, end, &mut cmp);
    }
}

fn sift_down<T, F>(slice: &mut [T], mut root: usize, end: usize, cmp: &mut F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    loop {
        let left = 2 * root + 1;
        if left >= end {
            break;
        }
        let right = left + 1;
        let mut largest = root;
        if cmp(&slice[left], &slice[largest]) == Ordering::Greater {
            largest = left;
        }
        if right < end && cmp(&slice[right], &slice[largest]) == Ordering::Greater {
            largest = right;
        }
        if largest == root {
            break;
        }
        slice.swap(root, largest);
        root = largest;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EffectOrigin {
    pub(crate) call: Arc<str>,
    pub(crate) pos: Pos,
}

#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct FailEffect {
    pub(crate) ty: Type,
    pub(crate) origin: Option<EffectOrigin>,
}

#[cfg(test)]
impl PartialEq for FailEffect {
    fn eq(&self, other: &Self) -> bool {
        self.ty == other.ty
    }
}

#[cfg(test)]
impl Eq for FailEffect {}

#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub(crate) struct EffectRow {
    pub(crate) io_untagged: bool,
    pub(crate) io_caps: BTreeSet<String>,
    pub(crate) io_origin: Option<EffectOrigin>,
    pub(crate) io_cap_origins: BTreeMap<String, EffectOrigin>,
    pub(crate) fails: Vec<FailEffect>,
    pub(crate) tail: Option<u32>,
    pub(crate) tail_origin: Option<EffectOrigin>,
}

#[cfg(test)]
impl PartialEq for EffectRow {
    fn eq(&self, other: &Self) -> bool {
        self.io_untagged == other.io_untagged
            && self.io_caps == other.io_caps
            && self.fails == other.fails
            && self.tail == other.tail
    }
}

#[cfg(test)]
impl Eq for EffectRow {}

#[cfg(test)]
impl EffectRow {
    pub(crate) fn pure() -> Self {
        Self::default()
    }

    pub(crate) fn io(origin: Option<EffectOrigin>) -> Self {
        EffectRow {
            io_untagged: true,
            io_caps: BTreeSet::new(),
            io_origin: origin,
            io_cap_origins: BTreeMap::new(),
            fails: Vec::new(),
            tail: None,
            tail_origin: None,
        }
    }

    pub(crate) fn fail(ty: Type, origin: Option<EffectOrigin>) -> Self {
        EffectRow {
            io_untagged: false,
            io_caps: BTreeSet::new(),
            io_origin: None,
            io_cap_origins: BTreeMap::new(),
            fails: vec![FailEffect { ty, origin }],
            tail: None,
            tail_origin: None,
        }
    }

    pub(crate) fn open(tail: u32) -> Self {
        EffectRow {
            io_untagged: false,
            io_caps: BTreeSet::new(),
            io_origin: None,
            io_cap_origins: BTreeMap::new(),
            fails: Vec::new(),
            tail: Some(tail),
            tail_origin: None,
        }
    }

    pub(crate) fn has_io(&self) -> bool {
        self.io_untagged || !self.io_caps.is_empty()
    }

    pub(crate) fn is_pure(&self) -> bool {
        !self.has_io() && self.fails.is_empty() && self.tail.is_none()
    }

    pub(crate) fn into_fn_eff(self) -> Option<Box<EffectRow>> {
        if self.is_pure() {
            None
        } else {
            Some(Box::new(self))
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn union_concrete_in_place(&mut self, other: &EffectRow) {
        if other.io_untagged {
            if !self.io_untagged {
                self.io_untagged = true;
                self.io_origin = other.io_origin.clone();
            } else if self.io_origin.is_none() {
                self.io_origin = other.io_origin.clone();
            }
        }
        for cap in &other.io_caps {
            self.io_caps.insert(cap.clone());
            if let Some(orig) = other.io_cap_origins.get(cap).or(other.io_origin.as_ref()) {
                self.io_cap_origins
                    .entry(cap.clone())
                    .or_insert_with(|| orig.clone());
            }
        }
        if self.has_io() && self.io_origin.is_none() {
            self.io_origin = other.io_origin.clone();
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
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Type {
    Var(u32),
    Skolem(u32, Arc<str>),
    Int,
    Float,
    Bool,
    Text,
    Char,
    Unit,
    Bytes,
    Dyn,
    Opaque(String),
    List(Box<Type>),
    Map(Box<Type>, Box<Type>),
    Set(Box<Type>),
    Tuple(Vec<Type>),
    Record(BTreeMap<Arc<str>, Type>, Option<u32>),
    Option(Box<Type>),
    Result(Box<Type>, Box<Type>),
    Enum(Arc<str>, BTreeMap<Arc<str>, Option<Type>>),
    Pipe(Box<Type>, Box<EffectRow>),
    Fn(Vec<Type>, Box<Type>, Option<Box<EffectRow>>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UnifyError {
    Mismatch,
    MissingField {
        field: Arc<str>,
        record: String,
    },
    CyclicRow,
    EffectMismatch {
        effect: String,
        origin: Option<EffectOrigin>,
    },
    TypeBudgetExceeded,
    CompileBudgetExceeded,
}

#[cfg(test)]
enum OwnedFmtTask<'a> {
    Type(&'a Type),
    Effect(&'a EffectRow),
    Str(&'a str),
    StartEffectFails,
    StartFailItem,
    FinishFailItem,
    FinishEffectRow(&'a EffectRow),
}

#[cfg(test)]
fn format_owned_tasks(initial: OwnedFmtTask<'_>) -> String {
    let mut stack = vec![initial];
    let mut bufs: Vec<String> = vec![String::new()];
    let mut fail_sets: Vec<BTreeSet<String>> = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            OwnedFmtTask::Str(s) => {
                if let Some(buf) = bufs.last_mut() {
                    buf.push_str(s);
                }
            }
            OwnedFmtTask::StartEffectFails => {
                fail_sets.push(BTreeSet::new());
            }
            OwnedFmtTask::StartFailItem => {
                bufs.push(String::new());
            }
            OwnedFmtTask::FinishFailItem => {
                if let Some(item) = bufs.pop() {
                    if let Some(set) = fail_sets.last_mut() {
                        set.insert(item);
                    }
                }
            }
            OwnedFmtTask::FinishEffectRow(eff) => {
                let set = fail_sets.pop().unwrap_or_default();
                if let Some(buf) = bufs.last_mut() {
                    write_effect_row_parts(
                        buf,
                        eff.io_untagged,
                        &eff.io_caps,
                        eff.tail.is_some(),
                        &set,
                    );
                }
            }
            OwnedFmtTask::Effect(eff) => {
                if eff.is_pure() {
                    continue;
                }
                stack.push(OwnedFmtTask::FinishEffectRow(eff));
                for fe in eff.fails.iter().rev() {
                    stack.push(OwnedFmtTask::FinishFailItem);
                    stack.push(OwnedFmtTask::Type(&fe.ty));
                    stack.push(OwnedFmtTask::StartFailItem);
                }
                stack.push(OwnedFmtTask::StartEffectFails);
            }
            OwnedFmtTask::Type(ty) => match ty {
                Type::Var(_) => bufs.last_mut().expect("buf").push('_'),
                Type::Skolem(_, name) => bufs.last_mut().expect("buf").push_str(name),
                Type::Int => bufs.last_mut().expect("buf").push_str("int"),
                Type::Float => bufs.last_mut().expect("buf").push_str("float"),
                Type::Bool => bufs.last_mut().expect("buf").push_str("bool"),
                Type::Text => bufs.last_mut().expect("buf").push_str("text"),
                Type::Char => bufs.last_mut().expect("buf").push_str("char"),
                Type::Unit => bufs.last_mut().expect("buf").push_str("unit"),
                Type::Bytes => bufs.last_mut().expect("buf").push_str("bytes"),
                Type::Dyn => bufs.last_mut().expect("buf").push_str("dyn"),
                Type::Opaque(name) => bufs.last_mut().expect("buf").push_str(name),
                Type::List(t) => {
                    stack.push(OwnedFmtTask::Str(")"));
                    stack.push(OwnedFmtTask::Type(t));
                    stack.push(OwnedFmtTask::Str("(list "));
                }
                Type::Map(k, v) => {
                    stack.push(OwnedFmtTask::Str(")"));
                    stack.push(OwnedFmtTask::Type(v));
                    stack.push(OwnedFmtTask::Str(" "));
                    stack.push(OwnedFmtTask::Type(k));
                    stack.push(OwnedFmtTask::Str("(map "));
                }
                Type::Result(ok, err) => {
                    stack.push(OwnedFmtTask::Str(")"));
                    stack.push(OwnedFmtTask::Type(err));
                    stack.push(OwnedFmtTask::Str(" "));
                    stack.push(OwnedFmtTask::Type(ok));
                    stack.push(OwnedFmtTask::Str("(result "));
                }
                Type::Set(t) => {
                    stack.push(OwnedFmtTask::Str(")"));
                    stack.push(OwnedFmtTask::Type(t));
                    stack.push(OwnedFmtTask::Str("(set "));
                }
                Type::Tuple(ts) => {
                    stack.push(OwnedFmtTask::Str(")"));
                    for t in ts.iter().rev() {
                        stack.push(OwnedFmtTask::Type(t));
                        stack.push(OwnedFmtTask::Str(" "));
                    }
                    stack.push(OwnedFmtTask::Str("(tuple"));
                }
                Type::Record(fields, tail) => {
                    stack.push(OwnedFmtTask::Str("}"));
                    if tail.is_some() {
                        stack.push(OwnedFmtTask::Str("| _"));
                        if !fields.is_empty() {
                            stack.push(OwnedFmtTask::Str(" "));
                        }
                    }
                    let count = fields.len();
                    for (idx, (k, v)) in fields.iter().rev().enumerate() {
                        stack.push(OwnedFmtTask::Type(v));
                        stack.push(OwnedFmtTask::Str(" "));
                        stack.push(OwnedFmtTask::Str(k));
                        stack.push(OwnedFmtTask::Str(":"));
                        if idx + 1 < count {
                            stack.push(OwnedFmtTask::Str(" "));
                        }
                    }
                    stack.push(OwnedFmtTask::Str("{"));
                }
                Type::Option(t) => {
                    stack.push(OwnedFmtTask::Str(")"));
                    stack.push(OwnedFmtTask::Type(t));
                    stack.push(OwnedFmtTask::Str("(option "));
                }
                Type::Enum(name, _) => bufs.last_mut().expect("buf").push_str(name),
                Type::Pipe(t, _) => {
                    stack.push(OwnedFmtTask::Str(")"));
                    stack.push(OwnedFmtTask::Type(t));
                    stack.push(OwnedFmtTask::Str("(pipe "));
                }
                Type::Fn(args, ret, eff) => {
                    stack.push(OwnedFmtTask::Str(")"));
                    if let Some(e) = eff.as_deref() {
                        if !e.is_pure() {
                            stack.push(OwnedFmtTask::Effect(e));
                            stack.push(OwnedFmtTask::Str(" "));
                        }
                    }
                    stack.push(OwnedFmtTask::Type(ret));
                    stack.push(OwnedFmtTask::Str(") "));
                    for (idx, a) in args.iter().rev().enumerate() {
                        stack.push(OwnedFmtTask::Type(a));
                        if idx + 1 < args.len() {
                            stack.push(OwnedFmtTask::Str(" "));
                        }
                    }
                    stack.push(OwnedFmtTask::Str("(fn ("));
                }
            },
        }
    }

    bufs.pop().unwrap_or_default()
}

fn write_effect_row_parts(
    buf: &mut String,
    io_untagged: bool,
    io_caps: &BTreeSet<String>,
    open: bool,
    fail_names: &BTreeSet<String>,
) {
    if !io_untagged && io_caps.is_empty() && fail_names.is_empty() {
        buf.push_str("! e");
        return;
    }
    buf.push_str("! {");
    let mut first = true;
    if io_untagged {
        buf.push_str("io");
        first = false;
    }
    for cap in io_caps {
        if !first {
            buf.push_str(", ");
        }
        buf.push_str(cap);
        first = false;
    }
    for name in fail_names {
        if !first {
            buf.push_str(", ");
        }
        buf.push_str("fail ");
        buf.push_str(name);
        first = false;
    }
    if open {
        buf.push_str(" | e}");
    } else {
        buf.push('}');
    }
}

#[cfg(test)]
fn format_owned_type(t: &Type) -> String {
    format_owned_tasks(OwnedFmtTask::Type(t))
}

#[cfg(test)]
fn format_owned_effect_row(eff: &EffectRow) -> String {
    format_owned_tasks(OwnedFmtTask::Effect(eff))
}

#[cfg(test)]
impl fmt::Display for EffectRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_owned_effect_row(self))
    }
}

#[cfg(test)]
impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_owned_type(self))
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct TypeId(pub(crate) u32);

impl TypeId {
    pub(crate) const INT: TypeId = TypeId(0);
    pub(crate) const FLOAT: TypeId = TypeId(1);
    pub(crate) const BOOL: TypeId = TypeId(2);
    pub(crate) const TEXT: TypeId = TypeId(3);
    pub(crate) const CHAR: TypeId = TypeId(4);
    pub(crate) const UNIT: TypeId = TypeId(5);
    pub(crate) const BYTES: TypeId = TypeId(6);
    pub(crate) const DYN: TypeId = TypeId(7);
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct EffectRowId(pub(crate) u32);

impl EffectRowId {
    pub(crate) const PURE: EffectRowId = EffectRowId(0);
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct NameId(pub(crate) u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum TypeNode {
    Int,
    Float,
    Bool,
    Text,
    Char,
    Unit,
    Bytes,
    Dyn,
    Opaque(NameId),
    Var(u32),
    Skolem(u32, NameId),
    List(TypeId),
    Set(TypeId),
    Option(TypeId),
    Result(TypeId, TypeId),
    Map(TypeId, TypeId),
    Tuple {
        start: u32,
        len: u32,
    },
    Record {
        start: u32,
        len: u32,
        tail: u32,
    },
    Enum {
        name: NameId,
        start: u32,
        len: u32,
    },
    Pipe(TypeId, EffectRowId),
    Fn {
        start: u32,
        args_len: u32,
        eff: EffectRowId,
    },
}

const _: () = assert!(std::mem::size_of::<TypeNode>() <= 16);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArenaFailEffect {
    pub(crate) ty: TypeId,
    pub(crate) origin: Option<EffectOrigin>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ArenaEffectRow {
    pub(crate) io_untagged: bool,
    pub(crate) io_caps: BTreeSet<String>,
    pub(crate) io_origin: Option<EffectOrigin>,
    pub(crate) io_cap_origins: BTreeMap<String, EffectOrigin>,
    pub(crate) io_cap_ops: BTreeMap<String, BTreeSet<String>>,
    pub(crate) io_opaque_caps: BTreeSet<String>,
    pub(crate) fails: Vec<ArenaFailEffect>,
    pub(crate) tail: Option<u32>,
    pub(crate) tail_origin: Option<EffectOrigin>,
}

impl ArenaEffectRow {
    pub(crate) fn pure() -> Self {
        Self::default()
    }

    pub(crate) fn io(origin: Option<EffectOrigin>) -> Self {
        ArenaEffectRow {
            io_untagged: true,
            io_caps: BTreeSet::new(),
            io_origin: origin,
            io_cap_origins: BTreeMap::new(),
            io_cap_ops: BTreeMap::new(),
            io_opaque_caps: BTreeSet::new(),
            fails: Vec::new(),
            tail: None,
            tail_origin: None,
        }
    }

    pub(crate) fn from_command_io_caps_for_op(
        op_name: &str,
        caps: &BTreeSet<String>,
        origin: Option<EffectOrigin>,
    ) -> Self {
        if caps.is_empty() {
            return Self::io(origin);
        }
        let mut io_cap_origins = BTreeMap::new();
        let mut io_cap_ops: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for cap in caps {
            if let Some(ref orig) = origin {
                io_cap_origins.insert(cap.clone(), orig.clone());
            }
            io_cap_ops
                .entry(cap.clone())
                .or_default()
                .insert(op_name.to_string());
        }
        ArenaEffectRow {
            io_untagged: false,
            io_caps: caps.clone(),
            io_origin: origin,
            io_cap_origins,
            io_cap_ops,
            io_opaque_caps: BTreeSet::new(),
            fails: Vec::new(),
            tail: None,
            tail_origin: None,
        }
    }

    pub(crate) fn fail(ty: TypeId, origin: Option<EffectOrigin>) -> Self {
        ArenaEffectRow {
            io_untagged: false,
            io_caps: BTreeSet::new(),
            io_origin: None,
            io_cap_origins: BTreeMap::new(),
            io_cap_ops: BTreeMap::new(),
            io_opaque_caps: BTreeSet::new(),
            fails: vec![ArenaFailEffect { ty, origin }],
            tail: None,
            tail_origin: None,
        }
    }

    pub(crate) fn open(tail: u32) -> Self {
        ArenaEffectRow {
            io_untagged: false,
            io_caps: BTreeSet::new(),
            io_origin: None,
            io_cap_origins: BTreeMap::new(),
            io_cap_ops: BTreeMap::new(),
            io_opaque_caps: BTreeSet::new(),
            fails: Vec::new(),
            tail: Some(tail),
            tail_origin: None,
        }
    }

    pub(crate) fn has_io(&self) -> bool {
        self.io_untagged || !self.io_caps.is_empty()
    }

    pub(crate) fn is_pure(&self) -> bool {
        !self.has_io() && self.fails.is_empty() && self.tail.is_none()
    }

    pub(crate) fn with_origin(mut self, call: Arc<str>, pos: Pos) -> Self {
        let origin = EffectOrigin { call, pos };
        if self.io_untagged {
            self.io_origin = Some(origin.clone());
        }
        if !self.io_caps.is_empty() {
            if self.io_origin.is_none() {
                self.io_origin = Some(origin.clone());
            }
            for cap in &self.io_caps {
                self.io_cap_origins.insert(cap.clone(), origin.clone());
            }
        }
        for fe in &mut self.fails {
            fe.origin = Some(origin.clone());
        }
        if self.tail.is_some() {
            self.tail_origin = Some(origin);
        }
        self
    }

    fn union_concrete_in_place(&mut self, other: &ArenaEffectRow, arena: &TypeArena) {
        if other.io_untagged {
            if !self.io_untagged {
                self.io_untagged = true;
                self.io_origin = other.io_origin.clone();
            } else if self.io_origin.is_none() {
                self.io_origin = other.io_origin.clone();
            }
        }
        for cap in &other.io_caps {
            self.io_caps.insert(cap.clone());
            if let Some(orig) = other.io_cap_origins.get(cap).or(other.io_origin.as_ref()) {
                self.io_cap_origins
                    .entry(cap.clone())
                    .or_insert_with(|| orig.clone());
            }
        }
        for (cap, ops) in &other.io_cap_ops {
            self.io_cap_ops
                .entry(cap.clone())
                .or_default()
                .extend(ops.iter().cloned());
        }
        self.io_opaque_caps
            .extend(other.io_opaque_caps.iter().cloned());
        if self.has_io() && self.io_origin.is_none() {
            self.io_origin = other.io_origin.clone();
        }
        for f in &other.fails {
            if let Some(existing) = self
                .fails
                .iter_mut()
                .find(|e| arena.types_structurally_eq(e.ty, f.ty))
            {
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
}

pub(crate) struct TypeArena {
    nodes: Vec<TypeNode>,
    buckets: Vec<u32>,
    type_pool: Vec<TypeId>,
    field_pool: Vec<(NameId, TypeId)>,
    variant_pool: Vec<(NameId, u32)>,
    names: Vec<Arc<str>>,
    name_buckets: Vec<u32>,
    effect_rows: Vec<ArenaEffectRow>,
    effect_buckets: Vec<u32>,
    seen: Vec<u32>,
    seen_gen: u32,
    max_nodes: Option<usize>,
    name_bytes: usize,
    charged_bytes: usize,
}

impl Default for TypeArena {
    fn default() -> Self {
        Self::new()
    }
}

fn vec_bytes<T>(v: &Vec<T>) -> usize {
    v.capacity().saturating_mul(std::mem::size_of::<T>())
}

impl TypeArena {
    pub(crate) fn new() -> Self {
        let mut nodes = Vec::with_capacity(24);
        nodes.extend_from_slice(&[
            TypeNode::Int,
            TypeNode::Float,
            TypeNode::Bool,
            TypeNode::Text,
            TypeNode::Char,
            TypeNode::Unit,
            TypeNode::Bytes,
            TypeNode::Dyn,
        ]);
        TypeArena {
            nodes,
            buckets: vec![EMPTY_BUCKET; 32],
            type_pool: Vec::new(),
            field_pool: Vec::new(),
            variant_pool: Vec::new(),
            names: Vec::new(),
            name_buckets: Vec::new(),
            effect_rows: vec![ArenaEffectRow::pure()],
            effect_buckets: Vec::new(),
            seen: Vec::new(),
            seen_gen: 0,
            max_nodes: None,
            name_bytes: 0,
            charged_bytes: 0,
        }
    }

    pub(crate) fn arena_bytes(&self) -> usize {
        vec_bytes(&self.nodes)
            .saturating_add(vec_bytes(&self.buckets))
            .saturating_add(vec_bytes(&self.type_pool))
            .saturating_add(vec_bytes(&self.field_pool))
            .saturating_add(vec_bytes(&self.variant_pool))
            .saturating_add(vec_bytes(&self.names))
            .saturating_add(self.name_bytes)
            .saturating_add(vec_bytes(&self.name_buckets))
            .saturating_add(vec_bytes(&self.effect_rows))
            .saturating_add(vec_bytes(&self.effect_buckets))
            .saturating_add(vec_bytes(&self.seen))
    }

    #[inline]
    pub(crate) fn charge_budget(
        &mut self,
        budget: &mut crate::budget::CompileBudgetGuard<'_>,
    ) -> Result<(), crate::budget::BudgetExceeded> {
        if budget.is_active() {
            let bytes = self.arena_bytes();
            budget.charge_delta(&mut self.charged_bytes, bytes)?;
        }
        Ok(())
    }

    pub(crate) fn with_max_nodes(max_nodes: usize) -> Self {
        let mut arena = Self::new();
        arena.max_nodes = Some(max_nodes);
        arena
    }

    pub(crate) fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub(crate) fn max_nodes(&self) -> Option<usize> {
        self.max_nodes
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn set_max_nodes(&mut self, limit: Option<usize>) {
        self.max_nodes = limit;
    }

    pub(crate) fn exceeds_max_nodes(&self) -> bool {
        self.max_nodes.is_some_and(|m| self.nodes.len() > m)
    }

    #[inline]
    pub(crate) fn node(&self, id: TypeId) -> TypeNode {
        self.nodes[id.0 as usize]
    }

    #[inline]
    pub(crate) fn effect_row(&self, id: EffectRowId) -> &ArenaEffectRow {
        &self.effect_rows[id.0 as usize]
    }

    #[inline]
    pub(crate) fn name(&self, id: NameId) -> &str {
        &self.names[id.0 as usize]
    }

    #[inline]
    pub(crate) fn name_arc(&self, id: NameId) -> Arc<str> {
        Arc::clone(&self.names[id.0 as usize])
    }

    #[inline]
    pub(crate) fn type_slice(&self, start: u32, len: u32) -> &[TypeId] {
        let s = start as usize;
        &self.type_pool[s..s + len as usize]
    }

    #[inline]
    pub(crate) fn field_slice(&self, start: u32, len: u32) -> &[(NameId, TypeId)] {
        let s = start as usize;
        &self.field_pool[s..s + len as usize]
    }

    #[inline]
    pub(crate) fn variant_slice(&self, start: u32, len: u32) -> &[(NameId, u32)] {
        let s = start as usize;
        &self.variant_pool[s..s + len as usize]
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn intern_name(&mut self, s: &str) -> NameId {
        if self.name_buckets.is_empty() {
            self.name_buckets = vec![EMPTY_BUCKET; 16];
        }
        let h = fx_bytes(0, s.as_bytes());
        let mask = self.name_buckets.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.name_buckets[idx];
            if slot == EMPTY_BUCKET {
                let id = u32::try_from(self.names.len()).expect("name table overflow");
                self.name_bytes = self.name_bytes.saturating_add(s.len());
                self.names.push(Arc::from(s));
                self.name_buckets[idx] = id;
                if (self.names.len() + 1) * 10 >= self.name_buckets.len() * 7 {
                    self.rehash_names();
                }
                return NameId(id);
            }
            if &*self.names[slot as usize] == s {
                return NameId(slot);
            }
            idx = (idx + 1) & mask;
        }
    }

    pub(crate) fn intern_arc_name(&mut self, s: Arc<str>) -> NameId {
        if self.name_buckets.is_empty() {
            self.name_buckets = vec![EMPTY_BUCKET; 16];
        }
        let h = fx_bytes(0, s.as_bytes());
        let mask = self.name_buckets.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.name_buckets[idx];
            if slot == EMPTY_BUCKET {
                let id = u32::try_from(self.names.len()).expect("name table overflow");
                self.name_bytes = self.name_bytes.saturating_add(s.len());
                self.names.push(s);
                self.name_buckets[idx] = id;
                if (self.names.len() + 1) * 10 >= self.name_buckets.len() * 7 {
                    self.rehash_names();
                }
                return NameId(id);
            }
            if *self.names[slot as usize] == *s {
                return NameId(slot);
            }
            idx = (idx + 1) & mask;
        }
    }

    fn rehash_names(&mut self) {
        let new_cap = self.name_buckets.len() * 2;
        let mask = new_cap - 1;
        let mut new_buckets = vec![EMPTY_BUCKET; new_cap];
        for (i, name) in self.names.iter().enumerate() {
            let h = fx_bytes(0, name.as_bytes());
            let mut idx = (h as usize) & mask;
            while new_buckets[idx] != EMPTY_BUCKET {
                idx = (idx + 1) & mask;
            }
            new_buckets[idx] = i as u32;
        }
        self.name_buckets = new_buckets;
    }

    fn hash_origin(mut h: u64, origin: &Option<EffectOrigin>) -> u64 {
        match origin {
            None => fx_mix(h, 0),
            Some(o) => {
                h = fx_mix(h, 1);
                h = fx_bytes(h, o.call.as_bytes());
                h = fx_mix(h, o.pos.line as u64);
                fx_mix(h, o.pos.col as u64)
            }
        }
    }

    fn hash_effect_row(row: &ArenaEffectRow) -> u64 {
        let mut h = fx_mix(0x11, u64::from(row.io_untagged));
        h = fx_mix(h, row.io_caps.len() as u64);
        for cap in &row.io_caps {
            h = fx_bytes(h, cap.as_bytes());
        }
        h = Self::hash_origin(h, &row.io_origin);
        h = fx_mix(h, row.io_cap_origins.len() as u64);
        for (cap, orig) in &row.io_cap_origins {
            h = fx_bytes(h, cap.as_bytes());
            h = Self::hash_origin(h, &Some(orig.clone()));
        }
        h = fx_mix(h, row.io_cap_ops.len() as u64);
        for (cap, ops) in &row.io_cap_ops {
            h = fx_bytes(h, cap.as_bytes());
            h = fx_mix(h, ops.len() as u64);
            for op in ops {
                h = fx_bytes(h, op.as_bytes());
            }
        }
        h = fx_mix(h, row.io_opaque_caps.len() as u64);
        for cap in &row.io_opaque_caps {
            h = fx_bytes(h, cap.as_bytes());
        }
        h = fx_mix(h, row.fails.len() as u64);
        for fe in &row.fails {
            h = fx_mix(h, u64::from(fe.ty.0));
            h = Self::hash_origin(h, &fe.origin);
        }
        h = fx_mix(h, u64::from(row.tail.unwrap_or(NO_ROW)));
        Self::hash_origin(h, &row.tail_origin)
    }

    pub(crate) fn intern_effect_row(&mut self, row: ArenaEffectRow) -> EffectRowId {
        if row.is_pure() {
            return EffectRowId::PURE;
        }
        if self.effect_buckets.is_empty() {
            self.effect_buckets = vec![EMPTY_BUCKET; 8];
        }
        let h = Self::hash_effect_row(&row);
        let mask = self.effect_buckets.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.effect_buckets[idx];
            if slot == EMPTY_BUCKET {
                let id = u32::try_from(self.effect_rows.len()).expect("effect table overflow");
                self.effect_rows.push(row);
                self.effect_buckets[idx] = id;
                if (self.effect_rows.len() + 1) * 10 >= self.effect_buckets.len() * 7 {
                    self.rehash_effect_rows();
                }
                return EffectRowId(id);
            }
            if self.effect_rows[slot as usize] == row {
                return EffectRowId(slot);
            }
            idx = (idx + 1) & mask;
        }
    }

    fn rehash_effect_rows(&mut self) {
        let new_cap = self.effect_buckets.len() * 2;
        let mask = new_cap - 1;
        let mut new_buckets = vec![EMPTY_BUCKET; new_cap];
        for (i, row) in self.effect_rows.iter().enumerate().skip(1) {
            let h = Self::hash_effect_row(row);
            let mut idx = (h as usize) & mask;
            while new_buckets[idx] != EMPTY_BUCKET {
                idx = (idx + 1) & mask;
            }
            new_buckets[idx] = i as u32;
        }
        self.effect_buckets = new_buckets;
    }

    fn hash_node(&self, node: TypeNode) -> u64 {
        match node {
            TypeNode::Int => 0,
            TypeNode::Float => 1,
            TypeNode::Bool => 2,
            TypeNode::Text => 3,
            TypeNode::Char => 4,
            TypeNode::Unit => 5,
            TypeNode::Bytes => 6,
            TypeNode::Dyn => 7,
            TypeNode::Opaque(name) => fx_mix(9, u64::from(name.0)),
            TypeNode::Var(v) => fx_mix(10, u64::from(v)),
            TypeNode::Skolem(id, name) => fx_mix(fx_mix(11, u64::from(id)), u64::from(name.0)),
            TypeNode::List(e) => fx_mix(12, u64::from(e.0)),
            TypeNode::Set(e) => fx_mix(13, u64::from(e.0)),
            TypeNode::Option(e) => fx_mix(14, u64::from(e.0)),
            TypeNode::Result(ok, err) => fx_mix(fx_mix(21, u64::from(ok.0)), u64::from(err.0)),
            TypeNode::Map(k, v) => fx_mix(fx_mix(15, u64::from(k.0)), u64::from(v.0)),
            TypeNode::Tuple { start, len } => {
                let mut h = fx_mix(16, u64::from(len));
                for &e in self.type_slice(start, len) {
                    h = fx_mix(h, u64::from(e.0));
                }
                h
            }
            TypeNode::Record { start, len, tail } => {
                let mut h = fx_mix(fx_mix(17, u64::from(len)), u64::from(tail));
                for &(k, v) in self.field_slice(start, len) {
                    h = fx_mix(h, u64::from(k.0));
                    h = fx_mix(h, u64::from(v.0));
                }
                h
            }
            TypeNode::Enum { name, start, len } => {
                let mut h = fx_mix(fx_mix(18, u64::from(name.0)), u64::from(len));
                for &(tag, payload) in self.variant_slice(start, len) {
                    h = fx_mix(h, u64::from(tag.0));
                    h = fx_mix(h, u64::from(payload));
                }
                h
            }
            TypeNode::Pipe(e, eff) => fx_mix(fx_mix(19, u64::from(e.0)), u64::from(eff.0)),
            TypeNode::Fn {
                start,
                args_len,
                eff,
            } => {
                let mut h = fx_mix(fx_mix(20, u64::from(args_len)), u64::from(eff.0));
                for &t in self.type_slice(start, args_len + 1) {
                    h = fx_mix(h, u64::from(t.0));
                }
                h
            }
        }
    }

    fn rehash_nodes(&mut self) {
        let new_cap = self.buckets.len() * 2;
        let mask = new_cap - 1;
        let mut new_buckets = vec![EMPTY_BUCKET; new_cap];
        for i in 6..self.nodes.len() {
            let h = self.hash_node(self.nodes[i]);
            let mut idx = (h as usize) & mask;
            while new_buckets[idx] != EMPTY_BUCKET {
                idx = (idx + 1) & mask;
            }
            new_buckets[idx] = i as u32;
        }
        self.buckets = new_buckets;
    }

    fn insert_node_at(&mut self, bucket_idx: usize, node: TypeNode) -> TypeId {
        let id = u32::try_from(self.nodes.len()).expect("type arena overflow");
        self.nodes.push(node);
        self.buckets[bucket_idx] = id;
        if (self.nodes.len() + 1) * 10 >= self.buckets.len() * 7 {
            self.rehash_nodes();
        }
        TypeId(id)
    }

    fn intern_fixed(&mut self, node: TypeNode) -> TypeId {
        let h = self.hash_node(node);
        let mask = self.buckets.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.buckets[idx];
            if slot == EMPTY_BUCKET {
                return self.insert_node_at(idx, node);
            }
            if self.nodes[slot as usize] == node {
                return TypeId(slot);
            }
            idx = (idx + 1) & mask;
        }
    }

    pub(crate) fn intern_var(&mut self, id: u32) -> TypeId {
        self.intern_fixed(TypeNode::Var(id))
    }

    pub(crate) fn intern_skolem(&mut self, id: u32, name: NameId) -> TypeId {
        self.intern_fixed(TypeNode::Skolem(id, name))
    }

    pub(crate) fn intern_opaque(&mut self, name: NameId) -> TypeId {
        self.intern_fixed(TypeNode::Opaque(name))
    }

    pub(crate) fn intern_list(&mut self, elem: TypeId) -> TypeId {
        self.intern_fixed(TypeNode::List(elem))
    }

    pub(crate) fn intern_set(&mut self, elem: TypeId) -> TypeId {
        self.intern_fixed(TypeNode::Set(elem))
    }

    pub(crate) fn intern_option(&mut self, elem: TypeId) -> TypeId {
        self.intern_fixed(TypeNode::Option(elem))
    }

    pub(crate) fn intern_result(&mut self, ok: TypeId, err: TypeId) -> TypeId {
        self.intern_fixed(TypeNode::Result(ok, err))
    }

    pub(crate) fn intern_map(&mut self, k: TypeId, v: TypeId) -> TypeId {
        self.intern_fixed(TypeNode::Map(k, v))
    }

    pub(crate) fn intern_pipe(&mut self, elem: TypeId, eff: EffectRowId) -> TypeId {
        self.intern_fixed(TypeNode::Pipe(elem, eff))
    }

    pub(crate) fn intern_tuple(&mut self, elems: &[TypeId]) -> TypeId {
        let len = u32::try_from(elems.len()).expect("tuple too large");
        let mut h = fx_mix(16, u64::from(len));
        for &e in elems {
            h = fx_mix(h, u64::from(e.0));
        }
        let mask = self.buckets.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.buckets[idx];
            if slot == EMPTY_BUCKET {
                let start = u32::try_from(self.type_pool.len()).expect("type pool overflow");
                self.type_pool.extend_from_slice(elems);
                return self.insert_node_at(idx, TypeNode::Tuple { start, len });
            }
            if let TypeNode::Tuple {
                start,
                len: slot_len,
            } = self.nodes[slot as usize]
            {
                if slot_len == len && self.type_slice(start, slot_len) == elems {
                    return TypeId(slot);
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn intern_record(
        &mut self,
        fields: &[(NameId, TypeId)],
        tail: Option<u32>,
    ) -> TypeId {
        let sorted = fields
            .windows(2)
            .all(|w| self.name(w[0].0) < self.name(w[1].0));
        if sorted {
            return self.intern_record_sorted(fields, tail);
        }
        let mut owned = fields.to_vec();
        heapsort_by(&mut owned, |a, b| self.name(a.0).cmp(self.name(b.0)));
        self.intern_record_sorted(&owned, tail)
    }

    pub(crate) fn intern_record_sorted(
        &mut self,
        fields: &[(NameId, TypeId)],
        tail: Option<u32>,
    ) -> TypeId {
        let len = u32::try_from(fields.len()).expect("record too large");
        let tail_raw = tail.unwrap_or(NO_ROW);
        let mut h = fx_mix(fx_mix(17, u64::from(len)), u64::from(tail_raw));
        for &(k, v) in fields {
            h = fx_mix(h, u64::from(k.0));
            h = fx_mix(h, u64::from(v.0));
        }
        let mask = self.buckets.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.buckets[idx];
            if slot == EMPTY_BUCKET {
                let start = u32::try_from(self.field_pool.len()).expect("field pool overflow");
                self.field_pool.extend_from_slice(fields);
                return self.insert_node_at(
                    idx,
                    TypeNode::Record {
                        start,
                        len,
                        tail: tail_raw,
                    },
                );
            }
            if let TypeNode::Record {
                start,
                len: slot_len,
                tail: slot_tail,
            } = self.nodes[slot as usize]
            {
                if slot_len == len
                    && slot_tail == tail_raw
                    && self.field_slice(start, slot_len) == fields
                {
                    return TypeId(slot);
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    pub(crate) fn intern_enum_sorted(
        &mut self,
        name: NameId,
        variants: &[(NameId, u32)],
    ) -> TypeId {
        let len = u32::try_from(variants.len()).expect("enum too large");
        let mut h = fx_mix(fx_mix(18, u64::from(name.0)), u64::from(len));
        for &(tag, payload) in variants {
            h = fx_mix(h, u64::from(tag.0));
            h = fx_mix(h, u64::from(payload));
        }
        let mask = self.buckets.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.buckets[idx];
            if slot == EMPTY_BUCKET {
                let start = u32::try_from(self.variant_pool.len()).expect("variant pool overflow");
                self.variant_pool.extend_from_slice(variants);
                return self.insert_node_at(idx, TypeNode::Enum { name, start, len });
            }
            if let TypeNode::Enum {
                name: slot_name,
                start,
                len: slot_len,
            } = self.nodes[slot as usize]
            {
                if slot_name == name
                    && slot_len == len
                    && self.variant_slice(start, slot_len) == variants
                {
                    return TypeId(slot);
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    pub(crate) fn intern_fn(&mut self, args: &[TypeId], ret: TypeId, eff: EffectRowId) -> TypeId {
        let args_len = u32::try_from(args.len()).expect("fn arity overflow");
        let mut h = fx_mix(fx_mix(20, u64::from(args_len)), u64::from(eff.0));
        for &a in args {
            h = fx_mix(h, u64::from(a.0));
        }
        h = fx_mix(h, u64::from(ret.0));
        let mask = self.buckets.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.buckets[idx];
            if slot == EMPTY_BUCKET {
                let start = u32::try_from(self.type_pool.len()).expect("type pool overflow");
                self.type_pool.extend_from_slice(args);
                self.type_pool.push(ret);
                return self.insert_node_at(
                    idx,
                    TypeNode::Fn {
                        start,
                        args_len,
                        eff,
                    },
                );
            }
            if let TypeNode::Fn {
                start,
                args_len: slot_len,
                eff: slot_eff,
            } = self.nodes[slot as usize]
            {
                if slot_len == args_len && slot_eff == eff {
                    let s = self.type_slice(start, slot_len + 1);
                    if &s[..slot_len as usize] == args && s[slot_len as usize] == ret {
                        return TypeId(slot);
                    }
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    fn next_gen(&mut self) -> u32 {
        self.seen_gen = self.seen_gen.wrapping_add(1);
        if self.seen_gen == 0 {
            self.seen.fill(0);
            self.seen_gen = 1;
        }
        if self.seen.len() < self.nodes.len() {
            self.seen.resize(self.nodes.len(), 0);
        }
        self.seen_gen
    }

    pub(crate) fn types_structurally_eq(&self, a: TypeId, b: TypeId) -> bool {
        if a == b {
            return true;
        }
        let mut stack = vec![(a, b)];
        let mut visited: BTreeSet<(TypeId, TypeId)> = BTreeSet::new();
        while let Some((x, y)) = stack.pop() {
            if x == y {
                continue;
            }
            let key = if x.0 < y.0 { (x, y) } else { (y, x) };
            if !visited.insert(key) {
                continue;
            }
            match (self.node(x), self.node(y)) {
                (TypeNode::List(a), TypeNode::List(b))
                | (TypeNode::Set(a), TypeNode::Set(b))
                | (TypeNode::Option(a), TypeNode::Option(b)) => stack.push((a, b)),
                (TypeNode::Map(k1, v1), TypeNode::Map(k2, v2))
                | (TypeNode::Result(k1, v1), TypeNode::Result(k2, v2)) => {
                    stack.push((v1, v2));
                    stack.push((k1, k2));
                }
                (
                    TypeNode::Tuple { start: s1, len: l1 },
                    TypeNode::Tuple { start: s2, len: l2 },
                ) => {
                    if l1 != l2 {
                        return false;
                    }
                    for (&a, &b) in self.type_slice(s1, l1).iter().zip(self.type_slice(s2, l2)) {
                        stack.push((a, b));
                    }
                }
                (
                    TypeNode::Record {
                        start: s1,
                        len: l1,
                        tail: t1,
                    },
                    TypeNode::Record {
                        start: s2,
                        len: l2,
                        tail: t2,
                    },
                ) => {
                    if l1 != l2 || t1 != t2 {
                        return false;
                    }
                    for (&(k1, v1), &(k2, v2)) in self
                        .field_slice(s1, l1)
                        .iter()
                        .zip(self.field_slice(s2, l2))
                    {
                        if k1 != k2 {
                            return false;
                        }
                        stack.push((v1, v2));
                    }
                }
                (
                    TypeNode::Enum {
                        name: n1,
                        start: s1,
                        len: l1,
                    },
                    TypeNode::Enum {
                        name: n2,
                        start: s2,
                        len: l2,
                    },
                ) => {
                    if n1 != n2 || l1 != l2 {
                        return false;
                    }
                    for (&(t1, p1), &(t2, p2)) in self
                        .variant_slice(s1, l1)
                        .iter()
                        .zip(self.variant_slice(s2, l2))
                    {
                        if t1 != t2 || (p1 == NO_TYPE) != (p2 == NO_TYPE) {
                            return false;
                        }
                        if p1 != NO_TYPE {
                            stack.push((TypeId(p1), TypeId(p2)));
                        }
                    }
                }
                (TypeNode::Pipe(a, ea), TypeNode::Pipe(b, eb)) => {
                    let ra = self.effect_row(ea);
                    let rb = self.effect_row(eb);
                    if ra.io_untagged != rb.io_untagged
                        || ra.io_caps != rb.io_caps
                        || ra.tail != rb.tail
                        || ra.fails.len() != rb.fails.len()
                    {
                        return false;
                    }
                    for (fa, fb) in ra.fails.iter().zip(&rb.fails) {
                        stack.push((fa.ty, fb.ty));
                    }
                    stack.push((a, b));
                }
                (
                    TypeNode::Fn {
                        start: s1,
                        args_len: l1,
                        eff: e1,
                    },
                    TypeNode::Fn {
                        start: s2,
                        args_len: l2,
                        eff: e2,
                    },
                ) => {
                    if l1 != l2 {
                        return false;
                    }
                    let ra = self.effect_row(e1);
                    let rb = self.effect_row(e2);
                    if ra.io_untagged != rb.io_untagged
                        || ra.io_caps != rb.io_caps
                        || ra.tail != rb.tail
                        || ra.fails.len() != rb.fails.len()
                    {
                        return false;
                    }
                    for (fa, fb) in ra.fails.iter().zip(&rb.fails) {
                        stack.push((fa.ty, fb.ty));
                    }
                    for (&a, &b) in self
                        .type_slice(s1, l1 + 1)
                        .iter()
                        .zip(self.type_slice(s2, l2 + 1))
                    {
                        stack.push((a, b));
                    }
                }
                _ => return false,
            }
        }
        true
    }

    pub(crate) fn cmp_types_id(&self, a: TypeId, b: TypeId) -> Ordering {
        fn tag(node: TypeNode) -> u8 {
            match node {
                TypeNode::Int => 0,
                TypeNode::Float => 1,
                TypeNode::Bool => 2,
                TypeNode::Text => 3,
                TypeNode::Char => 4,
                TypeNode::Unit => 5,
                TypeNode::Bytes => 6,
                TypeNode::Dyn => 7,
                TypeNode::Opaque(_) => 8,
                TypeNode::Var(_) => 9,
                TypeNode::Skolem(_, _) => 10,
                TypeNode::List(_) => 11,
                TypeNode::Set(_) => 12,
                TypeNode::Option(_) => 13,
                TypeNode::Result(_, _) => 14,
                TypeNode::Map(_, _) => 15,
                TypeNode::Tuple { .. } => 16,
                TypeNode::Record { .. } => 17,
                TypeNode::Enum { .. } => 18,
                TypeNode::Pipe(_, _) => 19,
                TypeNode::Fn { .. } => 20,
            }
        }

        if a == b {
            return Ordering::Equal;
        }
        let mut stack = vec![(a, b)];
        let mut visited: BTreeSet<(TypeId, TypeId)> = BTreeSet::new();
        while let Some((x, y)) = stack.pop() {
            if x == y {
                continue;
            }
            if !visited.insert((x, y)) {
                continue;
            }
            let nx = self.node(x);
            let ny = self.node(y);
            let ord = tag(nx).cmp(&tag(ny));
            if ord != Ordering::Equal {
                return ord;
            }
            match (nx, ny) {
                (TypeNode::Int, TypeNode::Int)
                | (TypeNode::Float, TypeNode::Float)
                | (TypeNode::Bool, TypeNode::Bool)
                | (TypeNode::Text, TypeNode::Text)
                | (TypeNode::Char, TypeNode::Char)
                | (TypeNode::Unit, TypeNode::Unit)
                | (TypeNode::Bytes, TypeNode::Bytes)
                | (TypeNode::Dyn, TypeNode::Dyn) => {}
                (TypeNode::Opaque(n1), TypeNode::Opaque(n2)) => {
                    let o = self.name(n1).cmp(self.name(n2));
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                (TypeNode::Var(v1), TypeNode::Var(v2)) => {
                    let o = v1.cmp(&v2);
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                (TypeNode::Skolem(id1, n1), TypeNode::Skolem(id2, n2)) => {
                    let o = id1.cmp(&id2).then_with(|| self.name(n1).cmp(self.name(n2)));
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                (TypeNode::List(e1), TypeNode::List(e2))
                | (TypeNode::Set(e1), TypeNode::Set(e2))
                | (TypeNode::Option(e1), TypeNode::Option(e2)) => {
                    stack.push((e1, e2));
                }
                (TypeNode::Map(k1, v1), TypeNode::Map(k2, v2))
                | (TypeNode::Result(k1, v1), TypeNode::Result(k2, v2)) => {
                    stack.push((v1, v2));
                    stack.push((k1, k2));
                }
                (
                    TypeNode::Tuple { start: s1, len: l1 },
                    TypeNode::Tuple { start: s2, len: l2 },
                ) => {
                    let o = l1.cmp(&l2);
                    if o != Ordering::Equal {
                        return o;
                    }
                    for (&t1, &t2) in self
                        .type_slice(s1, l1)
                        .iter()
                        .zip(self.type_slice(s2, l2))
                        .rev()
                    {
                        stack.push((t1, t2));
                    }
                }
                (
                    TypeNode::Record {
                        start: s1,
                        len: l1,
                        tail: t1,
                    },
                    TypeNode::Record {
                        start: s2,
                        len: l2,
                        tail: t2,
                    },
                ) => {
                    let o = l1.cmp(&l2).then_with(|| t1.cmp(&t2));
                    if o != Ordering::Equal {
                        return o;
                    }
                    let f1 = self.field_slice(s1, l1);
                    let f2 = self.field_slice(s2, l2);
                    for (&(k1, _), &(k2, _)) in f1.iter().zip(f2) {
                        if k1 != k2 {
                            return self.name(k1).cmp(self.name(k2));
                        }
                    }
                    for (&(_, v1), &(_, v2)) in f1.iter().zip(f2).rev() {
                        stack.push((v1, v2));
                    }
                }
                (
                    TypeNode::Enum {
                        name: n1,
                        start: s1,
                        len: l1,
                    },
                    TypeNode::Enum {
                        name: n2,
                        start: s2,
                        len: l2,
                    },
                ) => {
                    let o = self.name(n1).cmp(self.name(n2)).then_with(|| l1.cmp(&l2));
                    if o != Ordering::Equal {
                        return o;
                    }
                    let vs1 = self.variant_slice(s1, l1);
                    let vs2 = self.variant_slice(s2, l2);
                    for (&(t1, p1), &(t2, p2)) in vs1.iter().zip(vs2) {
                        let vo = self
                            .name(t1)
                            .cmp(self.name(t2))
                            .then_with(|| (p1 != NO_TYPE).cmp(&(p2 != NO_TYPE)));
                        if vo != Ordering::Equal {
                            return vo;
                        }
                    }
                    for (&(_, p1), &(_, p2)) in vs1.iter().zip(vs2).rev() {
                        if p1 != NO_TYPE {
                            stack.push((TypeId(p1), TypeId(p2)));
                        }
                    }
                }
                (TypeNode::Pipe(e1, eff1), TypeNode::Pipe(e2, eff2)) => {
                    let ra = self.effect_row(eff1);
                    let rb = self.effect_row(eff2);
                    let o = ra
                        .io_untagged
                        .cmp(&rb.io_untagged)
                        .then_with(|| ra.io_caps.cmp(&rb.io_caps))
                        .then_with(|| ra.tail.cmp(&rb.tail))
                        .then_with(|| ra.fails.len().cmp(&rb.fails.len()));
                    if o != Ordering::Equal {
                        return o;
                    }
                    for (fa, fb) in ra.fails.iter().zip(&rb.fails).rev() {
                        stack.push((fa.ty, fb.ty));
                    }
                    stack.push((e1, e2));
                }
                (
                    TypeNode::Fn {
                        start: s1,
                        args_len: l1,
                        eff: e1,
                    },
                    TypeNode::Fn {
                        start: s2,
                        args_len: l2,
                        eff: e2,
                    },
                ) => {
                    let ra = self.effect_row(e1);
                    let rb = self.effect_row(e2);
                    let o = l1
                        .cmp(&l2)
                        .then_with(|| ra.io_untagged.cmp(&rb.io_untagged))
                        .then_with(|| ra.io_caps.cmp(&rb.io_caps))
                        .then_with(|| ra.tail.cmp(&rb.tail))
                        .then_with(|| ra.fails.len().cmp(&rb.fails.len()));
                    if o != Ordering::Equal {
                        return o;
                    }
                    for (fa, fb) in ra.fails.iter().zip(&rb.fails).rev() {
                        stack.push((fa.ty, fb.ty));
                    }
                    for (&t1, &t2) in self
                        .type_slice(s1, l1 + 1)
                        .iter()
                        .zip(self.type_slice(s2, l2 + 1))
                        .rev()
                    {
                        stack.push((t1, t2));
                    }
                }
                _ => unreachable!("matched tags"),
            }
        }
        Ordering::Equal
    }

    pub(crate) fn canonical_fail_types_id(&self, id: EffectRowId) -> Vec<TypeId> {
        let row = self.effect_row(id);
        let mut tys: Vec<TypeId> = row.fails.iter().map(|fe| fe.ty).collect();
        heapsort_by(&mut tys, |&a, &b| self.cmp_types_id(a, b));
        let mut out = Vec::with_capacity(tys.len());
        for ty in tys {
            if out
                .last()
                .is_none_or(|&prev| self.cmp_types_id(prev, ty) != Ordering::Equal)
            {
                out.push(ty);
            }
        }
        out
    }

    #[cfg(test)]
    pub(crate) fn intern_type(&mut self, root: &Type) -> TypeId {
        enum Frame<'a> {
            Enter(&'a Type),
            BuildList,
            BuildSet,
            BuildOption,
            BuildResult,
            BuildMap,
            BuildTuple(usize),
            BuildRecord {
                keys: Vec<NameId>,
                tail: Option<u32>,
            },
            BuildEnum {
                name: NameId,
                tags: Vec<(NameId, bool)>,
            },
            BuildPipe(OwnedEffectMeta),
            BuildFn {
                args_len: usize,
                eff_meta: Option<OwnedEffectMeta>,
            },
        }

        let mut stack = vec![Frame::Enter(root)];
        let mut results: Vec<TypeId> = Vec::new();

        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Enter(ty) => match ty {
                    Type::Int => results.push(TypeId::INT),
                    Type::Float => results.push(TypeId::FLOAT),
                    Type::Bool => results.push(TypeId::BOOL),
                    Type::Text => results.push(TypeId::TEXT),
                    Type::Char => results.push(TypeId::CHAR),
                    Type::Unit => results.push(TypeId::UNIT),
                    Type::Bytes => results.push(TypeId::BYTES),
                    Type::Dyn => results.push(TypeId::DYN),
                    Type::Opaque(name) => {
                        let nid = self.intern_name(name);
                        results.push(self.intern_opaque(nid));
                    }
                    Type::Var(v) => results.push(self.intern_var(*v)),
                    Type::Skolem(id, name) => {
                        let nid = self.intern_arc_name(Arc::clone(name));
                        results.push(self.intern_skolem(*id, nid));
                    }
                    Type::List(e) => {
                        stack.push(Frame::BuildList);
                        stack.push(Frame::Enter(e));
                    }
                    Type::Set(e) => {
                        stack.push(Frame::BuildSet);
                        stack.push(Frame::Enter(e));
                    }
                    Type::Option(e) => {
                        stack.push(Frame::BuildOption);
                        stack.push(Frame::Enter(e));
                    }
                    Type::Result(ok, err) => {
                        stack.push(Frame::BuildResult);
                        stack.push(Frame::Enter(err));
                        stack.push(Frame::Enter(ok));
                    }
                    Type::Map(k, v) => {
                        stack.push(Frame::BuildMap);
                        stack.push(Frame::Enter(v));
                        stack.push(Frame::Enter(k));
                    }
                    Type::Tuple(ts) => {
                        stack.push(Frame::BuildTuple(ts.len()));
                        for t in ts.iter().rev() {
                            stack.push(Frame::Enter(t));
                        }
                    }
                    Type::Record(fields, tail) => {
                        let mut keys = Vec::with_capacity(fields.len());
                        for k in fields.keys() {
                            keys.push(self.intern_arc_name(Arc::clone(k)));
                        }
                        stack.push(Frame::BuildRecord { keys, tail: *tail });
                        for v in fields.values().rev() {
                            stack.push(Frame::Enter(v));
                        }
                    }
                    Type::Enum(name, variants) => {
                        let name_id = self.intern_arc_name(Arc::clone(name));
                        let mut tags = Vec::with_capacity(variants.len());
                        for (tag, payload) in variants {
                            tags.push((self.intern_arc_name(Arc::clone(tag)), payload.is_some()));
                        }
                        stack.push(Frame::BuildEnum {
                            name: name_id,
                            tags,
                        });
                        for payload in variants.values().rev().flatten() {
                            stack.push(Frame::Enter(payload));
                        }
                    }
                    Type::Pipe(e, eff) => {
                        let meta = OwnedEffectMeta::from_row(eff);
                        stack.push(Frame::BuildPipe(meta));
                        for fe in eff.fails.iter().rev() {
                            stack.push(Frame::Enter(&fe.ty));
                        }
                        stack.push(Frame::Enter(e));
                    }
                    Type::Fn(args, ret, eff) => {
                        let eff_meta = eff
                            .as_deref()
                            .filter(|e| !e.is_pure())
                            .map(OwnedEffectMeta::from_row);
                        let has_eff = eff_meta.is_some();
                        stack.push(Frame::BuildFn {
                            args_len: args.len(),
                            eff_meta,
                        });
                        if has_eff {
                            if let Some(e) = eff.as_deref() {
                                for fe in e.fails.iter().rev() {
                                    stack.push(Frame::Enter(&fe.ty));
                                }
                            }
                        }
                        stack.push(Frame::Enter(ret));
                        for a in args.iter().rev() {
                            stack.push(Frame::Enter(a));
                        }
                    }
                },
                Frame::BuildList => {
                    let e = results.pop().expect("list elem");
                    results.push(self.intern_list(e));
                }
                Frame::BuildSet => {
                    let e = results.pop().expect("set elem");
                    results.push(self.intern_set(e));
                }
                Frame::BuildOption => {
                    let e = results.pop().expect("option elem");
                    results.push(self.intern_option(e));
                }
                Frame::BuildResult => {
                    let err = results.pop().expect("result err");
                    let ok = results.pop().expect("result ok");
                    results.push(self.intern_result(ok, err));
                }
                Frame::BuildMap => {
                    let v = results.pop().expect("map val");
                    let k = results.pop().expect("map key");
                    results.push(self.intern_map(k, v));
                }
                Frame::BuildTuple(len) => {
                    let start = results.len() - len;
                    let elems: Vec<TypeId> = results.drain(start..).collect();
                    results.push(self.intern_tuple(&elems));
                }
                Frame::BuildRecord { keys, tail } => {
                    let start = results.len() - keys.len();
                    let pairs: Vec<(NameId, TypeId)> =
                        keys.into_iter().zip(results.drain(start..)).collect();
                    results.push(self.intern_record_sorted(&pairs, tail));
                }
                Frame::BuildEnum { name, tags } => {
                    let payload_count = tags.iter().filter(|(_, has)| *has).count();
                    let start = results.len() - payload_count;
                    let mut payloads = results.drain(start..);
                    let mut variants = Vec::with_capacity(tags.len());
                    for (tag, has) in tags {
                        let p = if has {
                            payloads.next().expect("variant payload").0
                        } else {
                            NO_TYPE
                        };
                        variants.push((tag, p));
                    }
                    drop(payloads);
                    results.push(self.intern_enum_sorted(name, &variants));
                }
                Frame::BuildPipe(meta) => {
                    let fail_start = results.len() - meta.fail_origins.len();
                    let fail_tys: Vec<TypeId> = results.drain(fail_start..).collect();
                    let elem = results.pop().expect("pipe elem");
                    let eff_id = self.intern_effect_row(meta.into_arena_row(fail_tys));
                    results.push(self.intern_pipe(elem, eff_id));
                }
                Frame::BuildFn { args_len, eff_meta } => {
                    let eff_id = if let Some(meta) = eff_meta {
                        let fail_start = results.len() - meta.fail_origins.len();
                        let fail_tys: Vec<TypeId> = results.drain(fail_start..).collect();
                        self.intern_effect_row(meta.into_arena_row(fail_tys))
                    } else {
                        EffectRowId::PURE
                    };
                    let ret = results.pop().expect("fn ret");
                    let start = results.len() - args_len;
                    let args: Vec<TypeId> = results.drain(start..).collect();
                    results.push(self.intern_fn(&args, ret, eff_id));
                }
            }
        }

        results.pop().expect("intern_type result")
    }

    #[cfg(test)]
    pub(crate) fn intern_effect_row_from_owned(&mut self, row: &EffectRow) -> EffectRowId {
        if row.is_pure() {
            return EffectRowId::PURE;
        }
        let fails = row
            .fails
            .iter()
            .map(|fe| ArenaFailEffect {
                ty: self.intern_type(&fe.ty),
                origin: fe.origin.clone(),
            })
            .collect();
        self.intern_effect_row(ArenaEffectRow {
            io_untagged: row.io_untagged,
            io_caps: row.io_caps.clone(),
            io_origin: row.io_origin.clone(),
            io_cap_origins: row.io_cap_origins.clone(),
            io_cap_ops: BTreeMap::new(),
            io_opaque_caps: row.io_caps.clone(),
            fails,
            tail: row.tail,
            tail_origin: row.tail_origin.clone(),
        })
    }

    #[cfg(test)]
    pub(crate) fn to_type(&self, root: TypeId) -> Type {
        enum Frame {
            Enter(TypeId),
            BuildList,
            BuildSet,
            BuildOption,
            BuildResult,
            BuildMap,
            BuildTuple(usize),
            BuildRecord {
                keys: Vec<Arc<str>>,
                tail: Option<u32>,
            },
            BuildEnum {
                name: Arc<str>,
                tags: Vec<(Arc<str>, bool)>,
            },
            BuildPipe(OwnedEffectMeta),
            BuildFn {
                args_len: usize,
                eff_meta: Option<OwnedEffectMeta>,
            },
        }

        let mut stack = vec![Frame::Enter(root)];
        let mut results: Vec<Type> = Vec::new();

        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Enter(id) => match self.node(id) {
                    TypeNode::Int => results.push(Type::Int),
                    TypeNode::Float => results.push(Type::Float),
                    TypeNode::Bool => results.push(Type::Bool),
                    TypeNode::Text => results.push(Type::Text),
                    TypeNode::Char => results.push(Type::Char),
                    TypeNode::Unit => results.push(Type::Unit),
                    TypeNode::Bytes => results.push(Type::Bytes),
                    TypeNode::Dyn => results.push(Type::Dyn),
                    TypeNode::Opaque(name) => {
                        results.push(Type::Opaque(self.name(name).to_string()));
                    }
                    TypeNode::Var(v) => results.push(Type::Var(v)),
                    TypeNode::Skolem(id, name) => {
                        results.push(Type::Skolem(id, self.name_arc(name)));
                    }
                    TypeNode::List(e) => {
                        stack.push(Frame::BuildList);
                        stack.push(Frame::Enter(e));
                    }
                    TypeNode::Set(e) => {
                        stack.push(Frame::BuildSet);
                        stack.push(Frame::Enter(e));
                    }
                    TypeNode::Option(e) => {
                        stack.push(Frame::BuildOption);
                        stack.push(Frame::Enter(e));
                    }
                    TypeNode::Result(ok, err) => {
                        stack.push(Frame::BuildResult);
                        stack.push(Frame::Enter(err));
                        stack.push(Frame::Enter(ok));
                    }
                    TypeNode::Map(k, v) => {
                        stack.push(Frame::BuildMap);
                        stack.push(Frame::Enter(v));
                        stack.push(Frame::Enter(k));
                    }
                    TypeNode::Tuple { start, len } => {
                        stack.push(Frame::BuildTuple(len as usize));
                        for &t in self.type_slice(start, len).iter().rev() {
                            stack.push(Frame::Enter(t));
                        }
                    }
                    TypeNode::Record { start, len, tail } => {
                        let slice = self.field_slice(start, len);
                        let keys: Vec<Arc<str>> =
                            slice.iter().map(|&(k, _)| self.name_arc(k)).collect();
                        stack.push(Frame::BuildRecord {
                            keys,
                            tail: (tail != NO_ROW).then_some(tail),
                        });
                        for &(_, v) in slice.iter().rev() {
                            stack.push(Frame::Enter(v));
                        }
                    }
                    TypeNode::Enum { name, start, len } => {
                        let slice = self.variant_slice(start, len);
                        let tags: Vec<(Arc<str>, bool)> = slice
                            .iter()
                            .map(|&(t, p)| (self.name_arc(t), p != NO_TYPE))
                            .collect();
                        stack.push(Frame::BuildEnum {
                            name: self.name_arc(name),
                            tags,
                        });
                        for &(_, p) in slice.iter().rev() {
                            if p != NO_TYPE {
                                stack.push(Frame::Enter(TypeId(p)));
                            }
                        }
                    }
                    TypeNode::Pipe(e, eff_id) => {
                        let eff = self.effect_row(eff_id);
                        let meta = OwnedEffectMeta::from_arena_row(eff);
                        stack.push(Frame::BuildPipe(meta));
                        for fe in eff.fails.iter().rev() {
                            stack.push(Frame::Enter(fe.ty));
                        }
                        stack.push(Frame::Enter(e));
                    }
                    TypeNode::Fn {
                        start,
                        args_len,
                        eff: eff_id,
                    } => {
                        let eff = self.effect_row(eff_id);
                        let eff_meta =
                            (!eff.is_pure()).then(|| OwnedEffectMeta::from_arena_row(eff));
                        stack.push(Frame::BuildFn {
                            args_len: args_len as usize,
                            eff_meta,
                        });
                        if !eff.is_pure() {
                            for fe in eff.fails.iter().rev() {
                                stack.push(Frame::Enter(fe.ty));
                            }
                        }
                        let slice = self.type_slice(start, args_len + 1);
                        stack.push(Frame::Enter(slice[args_len as usize]));
                        for &a in slice[..args_len as usize].iter().rev() {
                            stack.push(Frame::Enter(a));
                        }
                    }
                },
                Frame::BuildList => {
                    let e = results.pop().expect("list elem");
                    results.push(Type::List(Box::new(e)));
                }
                Frame::BuildSet => {
                    let e = results.pop().expect("set elem");
                    results.push(Type::Set(Box::new(e)));
                }
                Frame::BuildOption => {
                    let e = results.pop().expect("option elem");
                    results.push(Type::Option(Box::new(e)));
                }
                Frame::BuildResult => {
                    let err = results.pop().expect("result err");
                    let ok = results.pop().expect("result ok");
                    results.push(Type::Result(Box::new(ok), Box::new(err)));
                }
                Frame::BuildMap => {
                    let v = results.pop().expect("map val");
                    let k = results.pop().expect("map key");
                    results.push(Type::Map(Box::new(k), Box::new(v)));
                }
                Frame::BuildTuple(len) => {
                    let start = results.len() - len;
                    let elems = results.drain(start..).collect();
                    results.push(Type::Tuple(elems));
                }
                Frame::BuildRecord { keys, tail } => {
                    let start = results.len() - keys.len();
                    let mut map = BTreeMap::new();
                    for (k, v) in keys.into_iter().zip(results.drain(start..)) {
                        map.insert(k, v);
                    }
                    results.push(Type::Record(map, tail));
                }
                Frame::BuildEnum { name, tags } => {
                    let payload_count = tags.iter().filter(|(_, has)| *has).count();
                    let start = results.len() - payload_count;
                    let mut payloads = results.drain(start..);
                    let mut map = BTreeMap::new();
                    for (tag, has) in tags {
                        let p = if has {
                            Some(payloads.next().expect("variant payload"))
                        } else {
                            None
                        };
                        map.insert(tag, p);
                    }
                    drop(payloads);
                    results.push(Type::Enum(name, map));
                }
                Frame::BuildPipe(meta) => {
                    let fail_start = results.len() - meta.fail_origins.len();
                    let fail_tys: Vec<Type> = results.drain(fail_start..).collect();
                    let elem = results.pop().expect("pipe elem");
                    results.push(Type::Pipe(
                        Box::new(elem),
                        Box::new(meta.into_owned_row(fail_tys)),
                    ));
                }
                Frame::BuildFn { args_len, eff_meta } => {
                    let eff = eff_meta.map(|meta| {
                        let fail_start = results.len() - meta.fail_origins.len();
                        let fail_tys: Vec<Type> = results.drain(fail_start..).collect();
                        Box::new(meta.into_owned_row(fail_tys))
                    });
                    let ret = results.pop().expect("fn ret");
                    let start = results.len() - args_len;
                    let args = results.drain(start..).collect();
                    results.push(Type::Fn(args, Box::new(ret), eff));
                }
            }
        }

        results.pop().expect("to_type result")
    }

    #[cfg(test)]
    pub(crate) fn render_type(&self, root: TypeId) -> String {
        self.render_tasks(ArenaFmtTask::Type(root), None)
    }

    pub(crate) fn render_type_with_limit(&self, root: TypeId, max_chars: usize) -> String {
        self.render_tasks(ArenaFmtTask::Type(root), Some(max_chars))
    }

    pub(crate) fn render_type_for_diagnostic(&self, root: TypeId) -> String {
        self.render_type_with_limit(root, DIAGNOSTIC_TYPE_MAX_CHARS)
    }

    pub(crate) fn render_effect_row_for_diagnostic(&self, id: EffectRowId) -> String {
        self.render_tasks(ArenaFmtTask::Effect(id), Some(DIAGNOSTIC_TYPE_MAX_CHARS))
    }

    #[cfg(test)]
    pub(crate) fn render_effect_row(&self, id: EffectRowId) -> String {
        self.render_tasks(ArenaFmtTask::Effect(id), None)
    }

    fn render_tasks(&self, initial: ArenaFmtTask, max_chars: Option<usize>) -> String {
        let mut stack = vec![initial];
        let mut bufs: Vec<String> = vec![String::new()];
        let mut fail_sets: Vec<BTreeSet<String>> = Vec::new();
        let mut total_len: usize = 0;
        let mut truncated = false;

        while let Some(task) = stack.pop() {
            if let Some(limit) = max_chars {
                if total_len >= limit {
                    truncated = true;
                    break;
                }
            }
            match task {
                ArenaFmtTask::Str(s) => {
                    if let Some(buf) = bufs.last_mut() {
                        buf.push_str(s);
                        total_len += s.len();
                    }
                }
                ArenaFmtTask::Name(nid) => {
                    let s = self.name(nid);
                    if let Some(buf) = bufs.last_mut() {
                        buf.push_str(s);
                        total_len += s.len();
                    }
                }
                ArenaFmtTask::StartEffectFails => {
                    fail_sets.push(BTreeSet::new());
                }
                ArenaFmtTask::StartFailItem => {
                    bufs.push(String::new());
                    total_len += 8;
                }
                ArenaFmtTask::FinishFailItem => {
                    if let Some(item) = bufs.pop() {
                        if let Some(set) = fail_sets.last_mut() {
                            set.insert(item);
                        }
                    }
                }
                ArenaFmtTask::FinishEffectRow(eff_id) => {
                    let set = fail_sets.pop().unwrap_or_default();
                    let eff = self.effect_row(eff_id);
                    if let Some(buf) = bufs.last_mut() {
                        let before = buf.len();
                        write_effect_row_parts(
                            buf,
                            eff.io_untagged,
                            &eff.io_caps,
                            eff.tail.is_some(),
                            &set,
                        );
                        total_len += buf.len().saturating_sub(before);
                    }
                }
                ArenaFmtTask::Effect(eff_id) => {
                    let eff = self.effect_row(eff_id);
                    if eff.is_pure() {
                        continue;
                    }
                    stack.push(ArenaFmtTask::FinishEffectRow(eff_id));
                    for fe in eff.fails.iter().rev() {
                        stack.push(ArenaFmtTask::FinishFailItem);
                        stack.push(ArenaFmtTask::Type(fe.ty));
                        stack.push(ArenaFmtTask::StartFailItem);
                    }
                    stack.push(ArenaFmtTask::StartEffectFails);
                }
                ArenaFmtTask::Type(id) => match self.node(id) {
                    TypeNode::Var(_) => {
                        bufs.last_mut().expect("buf").push('_');
                        total_len += 1;
                    }
                    TypeNode::Skolem(_, name) => {
                        let s = self.name(name);
                        bufs.last_mut().expect("buf").push_str(s);
                        total_len += s.len();
                    }
                    TypeNode::Int => {
                        bufs.last_mut().expect("buf").push_str("int");
                        total_len += 3;
                    }
                    TypeNode::Float => {
                        bufs.last_mut().expect("buf").push_str("float");
                        total_len += 5;
                    }
                    TypeNode::Bool => {
                        bufs.last_mut().expect("buf").push_str("bool");
                        total_len += 4;
                    }
                    TypeNode::Text => {
                        bufs.last_mut().expect("buf").push_str("text");
                        total_len += 4;
                    }
                    TypeNode::Char => {
                        bufs.last_mut().expect("buf").push_str("char");
                        total_len += 4;
                    }
                    TypeNode::Unit => {
                        bufs.last_mut().expect("buf").push_str("unit");
                        total_len += 4;
                    }
                    TypeNode::Bytes => {
                        bufs.last_mut().expect("buf").push_str("bytes");
                        total_len += 5;
                    }
                    TypeNode::Dyn => {
                        bufs.last_mut().expect("buf").push_str("dyn");
                        total_len += 3;
                    }
                    TypeNode::Opaque(name) => {
                        let s = self.name(name);
                        bufs.last_mut().expect("buf").push_str(s);
                        total_len += s.len();
                    }
                    TypeNode::List(t) => {
                        stack.push(ArenaFmtTask::Str(")"));
                        stack.push(ArenaFmtTask::Type(t));
                        stack.push(ArenaFmtTask::Str("(list "));
                    }
                    TypeNode::Map(k, v) => {
                        stack.push(ArenaFmtTask::Str(")"));
                        stack.push(ArenaFmtTask::Type(v));
                        stack.push(ArenaFmtTask::Str(" "));
                        stack.push(ArenaFmtTask::Type(k));
                        stack.push(ArenaFmtTask::Str("(map "));
                    }
                    TypeNode::Set(t) => {
                        stack.push(ArenaFmtTask::Str(")"));
                        stack.push(ArenaFmtTask::Type(t));
                        stack.push(ArenaFmtTask::Str("(set "));
                    }
                    TypeNode::Tuple { start, len } => {
                        stack.push(ArenaFmtTask::Str(")"));
                        for &t in self.type_slice(start, len).iter().rev() {
                            stack.push(ArenaFmtTask::Type(t));
                            stack.push(ArenaFmtTask::Str(" "));
                        }
                        stack.push(ArenaFmtTask::Str("(tuple"));
                    }
                    TypeNode::Record { start, len, tail } => {
                        let fields = self.field_slice(start, len);
                        stack.push(ArenaFmtTask::Str("}"));
                        if tail != NO_ROW {
                            stack.push(ArenaFmtTask::Str("| _"));
                            if !fields.is_empty() {
                                stack.push(ArenaFmtTask::Str(" "));
                            }
                        }
                        let count = fields.len();
                        for (idx, &(k, v)) in fields.iter().rev().enumerate() {
                            stack.push(ArenaFmtTask::Type(v));
                            stack.push(ArenaFmtTask::Str(" "));
                            stack.push(ArenaFmtTask::Name(k));
                            stack.push(ArenaFmtTask::Str(":"));
                            if idx + 1 < count {
                                stack.push(ArenaFmtTask::Str(" "));
                            }
                        }
                        stack.push(ArenaFmtTask::Str("{"));
                    }
                    TypeNode::Option(t) => {
                        stack.push(ArenaFmtTask::Str(")"));
                        stack.push(ArenaFmtTask::Type(t));
                        stack.push(ArenaFmtTask::Str("(option "));
                    }
                    TypeNode::Result(ok, err) => {
                        stack.push(ArenaFmtTask::Str(")"));
                        stack.push(ArenaFmtTask::Type(err));
                        stack.push(ArenaFmtTask::Str(" "));
                        stack.push(ArenaFmtTask::Type(ok));
                        stack.push(ArenaFmtTask::Str("(result "));
                    }
                    TypeNode::Enum { name, .. } => {
                        let s = self.name(name);
                        bufs.last_mut().expect("buf").push_str(s);
                        total_len += s.len();
                    }
                    TypeNode::Pipe(t, _) => {
                        stack.push(ArenaFmtTask::Str(")"));
                        stack.push(ArenaFmtTask::Type(t));
                        stack.push(ArenaFmtTask::Str("(pipe "));
                    }
                    TypeNode::Fn {
                        start,
                        args_len,
                        eff,
                    } => {
                        let slice = self.type_slice(start, args_len + 1);
                        let ret = slice[args_len as usize];
                        let args = &slice[..args_len as usize];
                        stack.push(ArenaFmtTask::Str(")"));
                        if !self.effect_row(eff).is_pure() {
                            stack.push(ArenaFmtTask::Effect(eff));
                            stack.push(ArenaFmtTask::Str(" "));
                        }
                        stack.push(ArenaFmtTask::Type(ret));
                        stack.push(ArenaFmtTask::Str(") "));
                        for (idx, &a) in args.iter().rev().enumerate() {
                            stack.push(ArenaFmtTask::Type(a));
                            if idx + 1 < args.len() {
                                stack.push(ArenaFmtTask::Str(" "));
                            }
                        }
                        stack.push(ArenaFmtTask::Str("(fn ("));
                    }
                },
            }
        }

        let mut out = String::new();
        for (i, part) in bufs.into_iter().enumerate() {
            if i > 0 {
                out.push_str("! {fail ");
            }
            out.push_str(&part);
            if let Some(limit) = max_chars {
                if out.len() >= limit {
                    break;
                }
            }
        }
        if truncated {
            if let Some(limit) = max_chars {
                if out.len() > limit {
                    let mut end = limit;
                    while end > 0 && !out.is_char_boundary(end) {
                        end -= 1;
                    }
                    out.truncate(end);
                }
            }
            out.push_str("...");
        }
        out
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn free_vars_id(&mut self, root: TypeId, out: &mut BTreeSet<u32>) {
        let gen = self.next_gen();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let idx = id.0 as usize;
            if self.seen[idx] == gen {
                continue;
            }
            self.seen[idx] = gen;
            match self.node(id) {
                TypeNode::Var(v) => {
                    out.insert(v);
                }
                TypeNode::List(e) | TypeNode::Set(e) | TypeNode::Option(e) => stack.push(e),
                TypeNode::Pipe(e, eff) => {
                    stack.push(e);
                    for fe in &self.effect_rows[eff.0 as usize].fails {
                        stack.push(fe.ty);
                    }
                }
                TypeNode::Map(k, v) | TypeNode::Result(k, v) => {
                    stack.push(k);
                    stack.push(v);
                }
                TypeNode::Tuple { start, len } => {
                    stack.extend_from_slice(self.type_slice(start, len));
                }
                TypeNode::Record { start, len, tail } => {
                    for &(_, v) in self.field_slice(start, len) {
                        stack.push(v);
                    }
                    if tail != NO_ROW {
                        out.insert(tail);
                    }
                }
                TypeNode::Enum { start, len, .. } => {
                    for &(_, p) in self.variant_slice(start, len) {
                        if p != NO_TYPE {
                            stack.push(TypeId(p));
                        }
                    }
                }
                TypeNode::Fn {
                    start,
                    args_len,
                    eff,
                } => {
                    stack.extend_from_slice(self.type_slice(start, args_len + 1));
                    for fe in &self.effect_rows[eff.0 as usize].fails {
                        stack.push(fe.ty);
                    }
                }
                TypeNode::Skolem(..) | TypeNode::Opaque(_) => {}
                TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text
                | TypeNode::Char
                | TypeNode::Unit
                | TypeNode::Bytes
                | TypeNode::Dyn => {}
            }
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn free_effect_vars_id(&mut self, root: TypeId, out: &mut BTreeSet<u32>) {
        let gen = self.next_gen();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let idx = id.0 as usize;
            if self.seen[idx] == gen {
                continue;
            }
            self.seen[idx] = gen;
            match self.node(id) {
                TypeNode::List(e) | TypeNode::Set(e) | TypeNode::Option(e) => stack.push(e),
                TypeNode::Pipe(e, eff) => {
                    stack.push(e);
                    let row = &self.effect_rows[eff.0 as usize];
                    for fe in &row.fails {
                        stack.push(fe.ty);
                    }
                    if let Some(t) = row.tail {
                        out.insert(t);
                    }
                }
                TypeNode::Map(k, v) | TypeNode::Result(k, v) => {
                    stack.push(k);
                    stack.push(v);
                }
                TypeNode::Tuple { start, len } => {
                    stack.extend_from_slice(self.type_slice(start, len));
                }
                TypeNode::Record { start, len, .. } => {
                    for &(_, v) in self.field_slice(start, len) {
                        stack.push(v);
                    }
                }
                TypeNode::Enum { start, len, .. } => {
                    for &(_, p) in self.variant_slice(start, len) {
                        if p != NO_TYPE {
                            stack.push(TypeId(p));
                        }
                    }
                }
                TypeNode::Fn {
                    start,
                    args_len,
                    eff,
                } => {
                    stack.extend_from_slice(self.type_slice(start, args_len + 1));
                    let row = &self.effect_rows[eff.0 as usize];
                    for fe in &row.fails {
                        stack.push(fe.ty);
                    }
                    if let Some(t) = row.tail {
                        out.insert(t);
                    }
                }
                TypeNode::Skolem(..) | TypeNode::Opaque(_) => {}
                TypeNode::Var(_)
                | TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text
                | TypeNode::Char
                | TypeNode::Unit
                | TypeNode::Bytes
                | TypeNode::Dyn => {}
            }
        }
    }

    #[cfg(feature = "modules")]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn contains_skolem_id(&mut self, root: TypeId) -> bool {
        let gen = self.next_gen();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let idx = id.0 as usize;
            if self.seen[idx] == gen {
                continue;
            }
            self.seen[idx] = gen;
            match self.node(id) {
                TypeNode::Skolem(..) => return true,
                TypeNode::List(e) | TypeNode::Set(e) | TypeNode::Option(e) => stack.push(e),
                TypeNode::Pipe(e, eff) => {
                    stack.push(e);
                    for fe in &self.effect_rows[eff.0 as usize].fails {
                        stack.push(fe.ty);
                    }
                }
                TypeNode::Map(k, v) | TypeNode::Result(k, v) => {
                    stack.push(k);
                    stack.push(v);
                }
                TypeNode::Tuple { start, len } => {
                    stack.extend_from_slice(self.type_slice(start, len));
                }
                TypeNode::Record { start, len, .. } => {
                    for &(_, v) in self.field_slice(start, len) {
                        stack.push(v);
                    }
                }
                TypeNode::Enum { start, len, .. } => {
                    for &(_, p) in self.variant_slice(start, len) {
                        if p != NO_TYPE {
                            stack.push(TypeId(p));
                        }
                    }
                }
                TypeNode::Fn {
                    start,
                    args_len,
                    eff,
                } => {
                    stack.extend_from_slice(self.type_slice(start, args_len + 1));
                    for fe in &self.effect_rows[eff.0 as usize].fails {
                        stack.push(fe.ty);
                    }
                }
                TypeNode::Var(_)
                | TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text
                | TypeNode::Char
                | TypeNode::Unit
                | TypeNode::Bytes
                | TypeNode::Dyn
                | TypeNode::Opaque(_) => {}
            }
        }
        false
    }

    pub(crate) fn contains_pipe_id(&mut self, root: TypeId) -> bool {
        let gen = self.next_gen();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let idx = id.0 as usize;
            if self.seen[idx] == gen {
                continue;
            }
            self.seen[idx] = gen;
            match self.node(id) {
                TypeNode::Pipe(..) => return true,
                TypeNode::List(e) | TypeNode::Set(e) | TypeNode::Option(e) => stack.push(e),
                TypeNode::Map(k, v) | TypeNode::Result(k, v) => {
                    stack.push(k);
                    stack.push(v);
                }
                TypeNode::Tuple { start, len } => {
                    stack.extend_from_slice(self.type_slice(start, len));
                }
                TypeNode::Record { start, len, .. } => {
                    for &(_, v) in self.field_slice(start, len) {
                        stack.push(v);
                    }
                }
                TypeNode::Enum { start, len, .. } => {
                    for &(_, p) in self.variant_slice(start, len) {
                        if p != NO_TYPE {
                            stack.push(TypeId(p));
                        }
                    }
                }
                TypeNode::Fn {
                    start,
                    args_len,
                    eff,
                } => {
                    stack.extend_from_slice(self.type_slice(start, args_len + 1));
                    for fe in &self.effect_rows[eff.0 as usize].fails {
                        stack.push(fe.ty);
                    }
                }
                TypeNode::Skolem(..) | TypeNode::Opaque(_) => {}
                TypeNode::Var(_)
                | TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text
                | TypeNode::Char
                | TypeNode::Unit
                | TypeNode::Bytes
                | TypeNode::Dyn => {}
            }
        }
        false
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn substitute_id(
        &mut self,
        root: TypeId,
        var_map: &BTreeMap<u32, u32>,
        eff_map: &BTreeMap<u32, u32>,
    ) -> TypeId {
        if var_map.is_empty() && eff_map.is_empty() {
            return root;
        }

        enum Frame {
            Enter(TypeId),
            BuildList(TypeId),
            BuildSet(TypeId),
            BuildOption(TypeId),
            BuildResult(TypeId),
            BuildMap(TypeId),
            BuildTuple {
                orig: TypeId,
                len: usize,
            },
            BuildRecord {
                orig: TypeId,
                keys: Vec<NameId>,
                tail: Option<u32>,
            },
            BuildEnum {
                orig: TypeId,
                name: NameId,
                tags: Vec<(NameId, bool)>,
            },
            BuildPipe {
                orig: TypeId,
                eff_meta: OwnedEffectMeta,
            },
            BuildFn {
                orig: TypeId,
                args_len: usize,
                eff_meta: Option<OwnedEffectMeta>,
            },
        }

        let mut memo = vec![NO_TYPE; self.nodes.len()];
        let mut stack = vec![Frame::Enter(root)];
        let mut results: Vec<TypeId> = Vec::new();

        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Enter(id) => {
                    let idx = id.0 as usize;
                    if idx < memo.len() && memo[idx] != NO_TYPE {
                        results.push(TypeId(memo[idx]));
                        continue;
                    }
                    match self.node(id) {
                        TypeNode::Int
                        | TypeNode::Float
                        | TypeNode::Bool
                        | TypeNode::Text
                        | TypeNode::Char
                        | TypeNode::Unit
                        | TypeNode::Bytes
                        | TypeNode::Dyn
                        | TypeNode::Opaque(_) => results.push(id),
                        TypeNode::Skolem(..) => results.push(id),
                        TypeNode::Var(v) => {
                            let mapped = var_map.get(&v).copied().unwrap_or(v);
                            let out = if mapped == v {
                                id
                            } else {
                                self.intern_var(mapped)
                            };
                            if idx < memo.len() {
                                memo[idx] = out.0;
                            }
                            results.push(out);
                        }
                        TypeNode::List(e) => {
                            stack.push(Frame::BuildList(id));
                            stack.push(Frame::Enter(e));
                        }
                        TypeNode::Set(e) => {
                            stack.push(Frame::BuildSet(id));
                            stack.push(Frame::Enter(e));
                        }
                        TypeNode::Option(e) => {
                            stack.push(Frame::BuildOption(id));
                            stack.push(Frame::Enter(e));
                        }
                        TypeNode::Result(ok, err) => {
                            stack.push(Frame::BuildResult(id));
                            stack.push(Frame::Enter(err));
                            stack.push(Frame::Enter(ok));
                        }
                        TypeNode::Map(k, v) => {
                            stack.push(Frame::BuildMap(id));
                            stack.push(Frame::Enter(v));
                            stack.push(Frame::Enter(k));
                        }
                        TypeNode::Tuple { start, len } => {
                            let elems: Vec<TypeId> = self.type_slice(start, len).to_vec();
                            stack.push(Frame::BuildTuple {
                                orig: id,
                                len: elems.len(),
                            });
                            for e in elems.into_iter().rev() {
                                stack.push(Frame::Enter(e));
                            }
                        }
                        TypeNode::Record { start, len, tail } => {
                            let slice = self.field_slice(start, len);
                            let keys: Vec<NameId> = slice.iter().map(|&(k, _)| k).collect();
                            let vals: Vec<TypeId> = slice.iter().map(|&(_, v)| v).collect();
                            let mapped_tail = if tail == NO_ROW {
                                None
                            } else {
                                Some(eff_or_var_lookup(tail, var_map))
                            };
                            stack.push(Frame::BuildRecord {
                                orig: id,
                                keys,
                                tail: mapped_tail,
                            });
                            for v in vals.into_iter().rev() {
                                stack.push(Frame::Enter(v));
                            }
                        }
                        TypeNode::Enum { name, start, len } => {
                            let slice = self.variant_slice(start, len);
                            let tags: Vec<(NameId, bool)> =
                                slice.iter().map(|&(t, p)| (t, p != NO_TYPE)).collect();
                            let payloads: Vec<TypeId> = slice
                                .iter()
                                .filter_map(|&(_, p)| (p != NO_TYPE).then_some(TypeId(p)))
                                .collect();
                            stack.push(Frame::BuildEnum {
                                orig: id,
                                name,
                                tags,
                            });
                            for p in payloads.into_iter().rev() {
                                stack.push(Frame::Enter(p));
                            }
                        }
                        TypeNode::Pipe(e, eff_id) => {
                            let eff = self.effect_row(eff_id).clone();
                            let mut meta = OwnedEffectMeta::from_arena_row(&eff);
                            meta.tail = meta.tail.map(|t| eff_or_var_lookup(t, eff_map));
                            stack.push(Frame::BuildPipe {
                                orig: id,
                                eff_meta: meta,
                            });
                            for fe in eff.fails.iter().rev() {
                                stack.push(Frame::Enter(fe.ty));
                            }
                            stack.push(Frame::Enter(e));
                        }
                        TypeNode::Fn {
                            start,
                            args_len,
                            eff: eff_id,
                        } => {
                            let slice = self.type_slice(start, args_len + 1).to_vec();
                            let eff = self.effect_row(eff_id).clone();
                            let eff_meta = if eff.is_pure() {
                                None
                            } else {
                                let mut meta = OwnedEffectMeta::from_arena_row(&eff);
                                meta.tail = meta.tail.map(|t| eff_or_var_lookup(t, eff_map));
                                Some(meta)
                            };
                            stack.push(Frame::BuildFn {
                                orig: id,
                                args_len: args_len as usize,
                                eff_meta,
                            });
                            if !eff.is_pure() {
                                for fe in eff.fails.iter().rev() {
                                    stack.push(Frame::Enter(fe.ty));
                                }
                            }
                            stack.push(Frame::Enter(slice[args_len as usize]));
                            for &a in slice[..args_len as usize].iter().rev() {
                                stack.push(Frame::Enter(a));
                            }
                        }
                    }
                }
                Frame::BuildList(orig) => {
                    let e = results.pop().expect("list elem");
                    let out = self.intern_list(e);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildSet(orig) => {
                    let e = results.pop().expect("set elem");
                    let out = self.intern_set(e);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildOption(orig) => {
                    let e = results.pop().expect("option elem");
                    let out = self.intern_option(e);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildMap(orig) => {
                    let v = results.pop().expect("map val");
                    let k = results.pop().expect("map key");
                    let out = self.intern_map(k, v);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildResult(orig) => {
                    let err = results.pop().expect("result err");
                    let ok = results.pop().expect("result ok");
                    let out = self.intern_result(ok, err);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildTuple { orig, len } => {
                    let start = results.len() - len;
                    let elems: Vec<TypeId> = results.drain(start..).collect();
                    let out = self.intern_tuple(&elems);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildRecord { orig, keys, tail } => {
                    let start = results.len() - keys.len();
                    let pairs: Vec<(NameId, TypeId)> =
                        keys.into_iter().zip(results.drain(start..)).collect();
                    let out = self.intern_record_sorted(&pairs, tail);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildEnum { orig, name, tags } => {
                    let payload_count = tags.iter().filter(|(_, has)| *has).count();
                    let start = results.len() - payload_count;
                    let mut payloads = results.drain(start..);
                    let mut variants = Vec::with_capacity(tags.len());
                    for (tag, has) in tags {
                        let p = if has {
                            payloads.next().expect("variant payload").0
                        } else {
                            NO_TYPE
                        };
                        variants.push((tag, p));
                    }
                    drop(payloads);
                    let out = self.intern_enum_sorted(name, &variants);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildPipe { orig, eff_meta } => {
                    let fail_start = results.len() - eff_meta.fail_origins.len();
                    let fail_tys: Vec<TypeId> = results.drain(fail_start..).collect();
                    let elem = results.pop().expect("pipe elem");
                    let eff_id = self.intern_effect_row(eff_meta.into_arena_row(fail_tys));
                    let out = self.intern_pipe(elem, eff_id);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildFn {
                    orig,
                    args_len,
                    eff_meta,
                } => {
                    let eff_id = if let Some(meta) = eff_meta {
                        let fail_start = results.len() - meta.fail_origins.len();
                        let fail_tys: Vec<TypeId> = results.drain(fail_start..).collect();
                        self.intern_effect_row(meta.into_arena_row(fail_tys))
                    } else {
                        EffectRowId::PURE
                    };
                    let ret = results.pop().expect("fn ret");
                    let start = results.len() - args_len;
                    let args: Vec<TypeId> = results.drain(start..).collect();
                    let out = self.intern_fn(&args, ret, eff_id);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
            }
        }

        results.pop().expect("substitute_id result")
    }

    pub(crate) fn count_tree_nodes(&self, root: TypeId, limit: usize) -> Result<usize, usize> {
        let mut memo = vec![0usize; self.nodes.len()];
        self.count_tree_nodes_with_memo(root, limit, &mut memo)
    }

    pub(crate) fn count_tree_nodes_with_memo(
        &self,
        root: TypeId,
        limit: usize,
        memo: &mut Vec<usize>,
    ) -> Result<usize, usize> {
        if memo.len() < self.nodes.len() {
            memo.resize(self.nodes.len(), 0);
        }
        enum Frame {
            Enter(TypeId),
            Finish { id: TypeId, children: usize },
        }
        let mut stack = vec![Frame::Enter(root)];
        let mut results: Vec<usize> = Vec::new();

        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Enter(id) => {
                    let cached = memo[id.0 as usize];
                    if cached > 0 {
                        if cached > limit {
                            return Err(cached);
                        }
                        results.push(cached);
                        continue;
                    }
                    match self.node(id) {
                        TypeNode::Int
                        | TypeNode::Float
                        | TypeNode::Bool
                        | TypeNode::Text
                        | TypeNode::Char
                        | TypeNode::Unit
                        | TypeNode::Bytes
                        | TypeNode::Dyn
                        | TypeNode::Opaque(_)
                        | TypeNode::Var(_) => {
                            memo[id.0 as usize] = 1;
                            if 1 > limit {
                                return Err(1);
                            }
                            results.push(1);
                        }
                        TypeNode::Skolem(..) => {
                            memo[id.0 as usize] = 1;
                            if 1 > limit {
                                return Err(1);
                            }
                            results.push(1);
                        }
                        TypeNode::List(e) | TypeNode::Set(e) | TypeNode::Option(e) => {
                            stack.push(Frame::Finish { id, children: 1 });
                            stack.push(Frame::Enter(e));
                        }
                        TypeNode::Map(k, v) | TypeNode::Result(k, v) => {
                            stack.push(Frame::Finish { id, children: 2 });
                            stack.push(Frame::Enter(v));
                            stack.push(Frame::Enter(k));
                        }
                        TypeNode::Tuple { start, len } => {
                            let slice = self.type_slice(start, len);
                            stack.push(Frame::Finish {
                                id,
                                children: slice.len(),
                            });
                            for &e in slice.iter().rev() {
                                stack.push(Frame::Enter(e));
                            }
                        }
                        TypeNode::Record { start, len, .. } => {
                            let slice = self.field_slice(start, len);
                            stack.push(Frame::Finish {
                                id,
                                children: slice.len(),
                            });
                            for &(_, v) in slice.iter().rev() {
                                stack.push(Frame::Enter(v));
                            }
                        }
                        TypeNode::Enum { start, len, .. } => {
                            let slice = self.variant_slice(start, len);
                            let mut children = 0usize;
                            for &(_, p) in slice {
                                if p != NO_TYPE {
                                    children += 1;
                                }
                            }
                            stack.push(Frame::Finish { id, children });
                            for &(_, p) in slice.iter().rev() {
                                if p != NO_TYPE {
                                    stack.push(Frame::Enter(TypeId(p)));
                                }
                            }
                        }
                        TypeNode::Pipe(e, eff) => {
                            let fails = &self.effect_row(eff).fails;
                            stack.push(Frame::Finish {
                                id,
                                children: 1 + fails.len(),
                            });
                            for fe in fails.iter().rev() {
                                stack.push(Frame::Enter(fe.ty));
                            }
                            stack.push(Frame::Enter(e));
                        }
                        TypeNode::Fn {
                            start,
                            args_len,
                            eff,
                        } => {
                            let slice = self.type_slice(start, args_len + 1);
                            let fails = &self.effect_row(eff).fails;
                            stack.push(Frame::Finish {
                                id,
                                children: slice.len() + fails.len(),
                            });
                            for fe in fails.iter().rev() {
                                stack.push(Frame::Enter(fe.ty));
                            }
                            for &t in slice.iter().rev() {
                                stack.push(Frame::Enter(t));
                            }
                        }
                    }
                }
                Frame::Finish { id, children } => {
                    let start = results.len() - children;
                    let mut total = 1usize;
                    for c in results.drain(start..) {
                        total = total.saturating_add(c);
                    }
                    memo[id.0 as usize] = total;
                    if total > limit {
                        return Err(total);
                    }
                    results.push(total);
                }
            }
        }

        let total = results.pop().unwrap_or(0);
        if total > limit {
            Err(total)
        } else {
            Ok(total)
        }
    }
}

#[inline]
fn eff_or_var_lookup(id: u32, map: &BTreeMap<u32, u32>) -> u32 {
    map.get(&id).copied().unwrap_or(id)
}

enum ArenaFmtTask {
    Type(TypeId),
    Effect(EffectRowId),
    Str(&'static str),
    Name(NameId),
    StartEffectFails,
    StartFailItem,
    FinishFailItem,
    FinishEffectRow(EffectRowId),
}

struct OwnedEffectMeta {
    io_untagged: bool,
    io_caps: BTreeSet<String>,
    io_origin: Option<EffectOrigin>,
    io_cap_origins: BTreeMap<String, EffectOrigin>,
    io_cap_ops: BTreeMap<String, BTreeSet<String>>,
    io_opaque_caps: BTreeSet<String>,
    fail_origins: Vec<Option<EffectOrigin>>,
    tail: Option<u32>,
    tail_origin: Option<EffectOrigin>,
}

impl OwnedEffectMeta {
    #[cfg(test)]
    fn from_row(row: &EffectRow) -> Self {
        OwnedEffectMeta {
            io_untagged: row.io_untagged,
            io_caps: row.io_caps.clone(),
            io_origin: row.io_origin.clone(),
            io_cap_origins: row.io_cap_origins.clone(),
            io_cap_ops: BTreeMap::new(),
            io_opaque_caps: row.io_caps.clone(),
            fail_origins: row.fails.iter().map(|fe| fe.origin.clone()).collect(),
            tail: row.tail,
            tail_origin: row.tail_origin.clone(),
        }
    }

    fn from_arena_row(row: &ArenaEffectRow) -> Self {
        OwnedEffectMeta {
            io_untagged: row.io_untagged,
            io_caps: row.io_caps.clone(),
            io_origin: row.io_origin.clone(),
            io_cap_origins: row.io_cap_origins.clone(),
            io_cap_ops: row.io_cap_ops.clone(),
            io_opaque_caps: row.io_opaque_caps.clone(),
            fail_origins: row.fails.iter().map(|fe| fe.origin.clone()).collect(),
            tail: row.tail,
            tail_origin: row.tail_origin.clone(),
        }
    }

    fn into_arena_row(self, fail_tys: Vec<TypeId>) -> ArenaEffectRow {
        ArenaEffectRow {
            io_untagged: self.io_untagged,
            io_caps: self.io_caps,
            io_origin: self.io_origin,
            io_cap_origins: self.io_cap_origins,
            io_cap_ops: self.io_cap_ops,
            io_opaque_caps: self.io_opaque_caps,
            fails: fail_tys
                .into_iter()
                .zip(self.fail_origins)
                .map(|(ty, origin)| ArenaFailEffect { ty, origin })
                .collect(),
            tail: self.tail,
            tail_origin: self.tail_origin,
        }
    }

    #[cfg(test)]
    fn into_owned_row(self, fail_tys: Vec<Type>) -> EffectRow {
        EffectRow {
            io_untagged: self.io_untagged,
            io_caps: self.io_caps,
            io_origin: self.io_origin,
            io_cap_origins: self.io_cap_origins,
            fails: fail_tys
                .into_iter()
                .zip(self.fail_origins)
                .map(|(ty, origin)| FailEffect { ty, origin })
                .collect(),
            tail: self.tail,
            tail_origin: self.tail_origin,
        }
    }
}

#[cfg(test)]
pub(crate) fn free_vars(t: &Type, out: &mut BTreeSet<u32>) {
    let mut stack = vec![t];
    while let Some(cur) = stack.pop() {
        match cur {
            Type::Var(id) => {
                out.insert(*id);
            }
            Type::List(e) | Type::Set(e) | Type::Option(e) => stack.push(e),
            Type::Pipe(e, eff) => {
                stack.push(e);
                for fe in &eff.fails {
                    stack.push(&fe.ty);
                }
            }
            Type::Map(k, v) | Type::Result(k, v) => {
                stack.push(k);
                stack.push(v);
            }
            Type::Tuple(ts) => {
                for e in ts {
                    stack.push(e);
                }
            }
            Type::Record(fields, tail) => {
                for v in fields.values() {
                    stack.push(v);
                }
                if let Some(id) = tail {
                    out.insert(*id);
                }
            }
            Type::Enum(_, variants) => {
                for payload in variants.values().flatten() {
                    stack.push(payload);
                }
            }
            Type::Fn(args, ret, eff) => {
                for a in args {
                    stack.push(a);
                }
                stack.push(ret);
                if let Some(eff) = eff {
                    for fe in &eff.fails {
                        stack.push(&fe.ty);
                    }
                }
            }
            Type::Skolem(..) | Type::Opaque(_) => {}
            Type::Int
            | Type::Float
            | Type::Bool
            | Type::Text
            | Type::Char
            | Type::Unit
            | Type::Bytes
            | Type::Dyn => {}
        }
    }
}

#[cfg(test)]
pub(crate) fn free_effect_vars(t: &Type, out: &mut BTreeSet<u32>) {
    let mut stack = vec![t];
    while let Some(cur) = stack.pop() {
        match cur {
            Type::List(e) | Type::Set(e) | Type::Option(e) => stack.push(e),
            Type::Pipe(e, eff) => {
                stack.push(e);
                for fe in &eff.fails {
                    stack.push(&fe.ty);
                }
                if let Some(id) = eff.tail {
                    out.insert(id);
                }
            }
            Type::Map(k, v) | Type::Result(k, v) => {
                stack.push(k);
                stack.push(v);
            }
            Type::Tuple(ts) => {
                for e in ts {
                    stack.push(e);
                }
            }
            Type::Record(fields, _) => {
                for v in fields.values() {
                    stack.push(v);
                }
            }
            Type::Enum(_, variants) => {
                for payload in variants.values().flatten() {
                    stack.push(payload);
                }
            }
            Type::Fn(args, ret, eff) => {
                for a in args {
                    stack.push(a);
                }
                stack.push(ret);
                if let Some(eff) = eff {
                    for fe in &eff.fails {
                        stack.push(&fe.ty);
                    }
                    if let Some(id) = eff.tail {
                        out.insert(id);
                    }
                }
            }
            Type::Skolem(..) | Type::Opaque(_) => {}
            Type::Var(_)
            | Type::Int
            | Type::Float
            | Type::Bool
            | Type::Text
            | Type::Char
            | Type::Unit
            | Type::Bytes
            | Type::Dyn => {}
        }
    }
}

#[cfg(test)]
pub(crate) fn substitute_vars_and_effects(
    t: &Type,
    map: &BTreeMap<u32, u32>,
    eff_map: &BTreeMap<u32, u32>,
) -> Type {
    enum Frame<'a> {
        Enter(&'a Type),
        BuildList,
        BuildSet,
        BuildOption,
        BuildResult,
        BuildMap,
        BuildTuple(usize),
        BuildRecord {
            keys: Vec<Arc<str>>,
            tail: Option<u32>,
        },
        BuildEnum {
            name: Arc<str>,
            tags: Vec<(Arc<str>, bool)>,
        },
        BuildPipe(OwnedEffectMeta),
        BuildFn {
            args_len: usize,
            eff_meta: Option<OwnedEffectMeta>,
        },
    }

    let mut stack = vec![Frame::Enter(t)];
    let mut results: Vec<Type> = Vec::new();

    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Enter(cur) => match cur {
                Type::Var(id) => results.push(Type::Var(*map.get(id).unwrap_or(id))),
                Type::Skolem(id, name) => results.push(Type::Skolem(*id, Arc::clone(name))),
                Type::Int => results.push(Type::Int),
                Type::Float => results.push(Type::Float),
                Type::Bool => results.push(Type::Bool),
                Type::Text => results.push(Type::Text),
                Type::Char => results.push(Type::Char),
                Type::Unit => results.push(Type::Unit),
                Type::Bytes => results.push(Type::Bytes),
                Type::Dyn => results.push(Type::Dyn),
                Type::Opaque(name) => results.push(Type::Opaque(name.clone())),
                Type::List(e) => {
                    stack.push(Frame::BuildList);
                    stack.push(Frame::Enter(e));
                }
                Type::Set(e) => {
                    stack.push(Frame::BuildSet);
                    stack.push(Frame::Enter(e));
                }
                Type::Option(e) => {
                    stack.push(Frame::BuildOption);
                    stack.push(Frame::Enter(e));
                }
                Type::Result(ok, err) => {
                    stack.push(Frame::BuildResult);
                    stack.push(Frame::Enter(err));
                    stack.push(Frame::Enter(ok));
                }
                Type::Map(k, v) => {
                    stack.push(Frame::BuildMap);
                    stack.push(Frame::Enter(v));
                    stack.push(Frame::Enter(k));
                }
                Type::Tuple(ts) => {
                    stack.push(Frame::BuildTuple(ts.len()));
                    for e in ts.iter().rev() {
                        stack.push(Frame::Enter(e));
                    }
                }
                Type::Record(fields, tail) => {
                    let keys: Vec<Arc<str>> = fields.keys().map(Arc::clone).collect();
                    let mapped_tail = tail.map(|id| *map.get(&id).unwrap_or(&id));
                    stack.push(Frame::BuildRecord {
                        keys,
                        tail: mapped_tail,
                    });
                    for v in fields.values().rev() {
                        stack.push(Frame::Enter(v));
                    }
                }
                Type::Enum(name, variants) => {
                    let tags: Vec<(Arc<str>, bool)> = variants
                        .iter()
                        .map(|(tag, p)| (Arc::clone(tag), p.is_some()))
                        .collect();
                    stack.push(Frame::BuildEnum {
                        name: Arc::clone(name),
                        tags,
                    });
                    for p in variants.values().rev().flatten() {
                        stack.push(Frame::Enter(p));
                    }
                }
                Type::Pipe(e, eff) => {
                    let mut meta = OwnedEffectMeta::from_row(eff);
                    meta.tail = meta.tail.map(|id| *eff_map.get(&id).unwrap_or(&id));
                    stack.push(Frame::BuildPipe(meta));
                    for fe in eff.fails.iter().rev() {
                        stack.push(Frame::Enter(&fe.ty));
                    }
                    stack.push(Frame::Enter(e));
                }
                Type::Fn(args, ret, eff) => {
                    let eff_meta = eff.as_deref().map(|e| {
                        let mut meta = OwnedEffectMeta::from_row(e);
                        meta.tail = meta.tail.map(|id| *eff_map.get(&id).unwrap_or(&id));
                        meta
                    });
                    stack.push(Frame::BuildFn {
                        args_len: args.len(),
                        eff_meta,
                    });
                    if let Some(e) = eff.as_deref() {
                        for fe in e.fails.iter().rev() {
                            stack.push(Frame::Enter(&fe.ty));
                        }
                    }
                    stack.push(Frame::Enter(ret));
                    for a in args.iter().rev() {
                        stack.push(Frame::Enter(a));
                    }
                }
            },
            Frame::BuildList => {
                let e = results.pop().expect("list elem");
                results.push(Type::List(Box::new(e)));
            }
            Frame::BuildSet => {
                let e = results.pop().expect("set elem");
                results.push(Type::Set(Box::new(e)));
            }
            Frame::BuildOption => {
                let e = results.pop().expect("option elem");
                results.push(Type::Option(Box::new(e)));
            }
            Frame::BuildResult => {
                let err = results.pop().expect("result err");
                let ok = results.pop().expect("result ok");
                results.push(Type::Result(Box::new(ok), Box::new(err)));
            }
            Frame::BuildMap => {
                let v = results.pop().expect("map val");
                let k = results.pop().expect("map key");
                results.push(Type::Map(Box::new(k), Box::new(v)));
            }
            Frame::BuildTuple(len) => {
                let start = results.len() - len;
                let elems = results.drain(start..).collect();
                results.push(Type::Tuple(elems));
            }
            Frame::BuildRecord { keys, tail } => {
                let start = results.len() - keys.len();
                let mut out = BTreeMap::new();
                for (k, v) in keys.into_iter().zip(results.drain(start..)) {
                    out.insert(k, v);
                }
                results.push(Type::Record(out, tail));
            }
            Frame::BuildEnum { name, tags } => {
                let payload_count = tags.iter().filter(|(_, has)| *has).count();
                let start = results.len() - payload_count;
                let mut payloads = results.drain(start..);
                let mut out = BTreeMap::new();
                for (tag, has) in tags {
                    let p = if has {
                        Some(payloads.next().expect("variant payload"))
                    } else {
                        None
                    };
                    out.insert(tag, p);
                }
                drop(payloads);
                results.push(Type::Enum(name, out));
            }
            Frame::BuildPipe(meta) => {
                let fail_start = results.len() - meta.fail_origins.len();
                let fail_tys: Vec<Type> = results.drain(fail_start..).collect();
                let elem = results.pop().expect("pipe elem");
                results.push(Type::Pipe(
                    Box::new(elem),
                    Box::new(meta.into_owned_row(fail_tys)),
                ));
            }
            Frame::BuildFn { args_len, eff_meta } => {
                let eff = eff_meta.map(|meta| {
                    let fail_start = results.len() - meta.fail_origins.len();
                    let fail_tys: Vec<Type> = results.drain(fail_start..).collect();
                    Box::new(meta.into_owned_row(fail_tys))
                });
                let ret = results.pop().expect("fn ret");
                let start = results.len() - args_len;
                let args = results.drain(start..).collect();
                results.push(Type::Fn(args, Box::new(ret), eff));
            }
        }
    }

    results.pop().expect("substitute_vars_and_effects result")
}

#[cfg(test)]
pub(crate) fn substitute_vars(t: &Type, map: &BTreeMap<u32, u32>) -> Type {
    substitute_vars_and_effects(t, map, &BTreeMap::new())
}

#[derive(Default)]
pub(crate) struct Infer {
    pub(crate) arena: TypeArena,
    subst: Vec<Option<TypeId>>,
    eff_subst: Vec<Option<EffectRowId>>,
    seen: Vec<u32>,
    seen_gen: u32,
    next_skolem: u32,
    #[cfg(feature = "modules")]
    rigid_rows: BTreeSet<u32>,
    rigid_effect_rows: BTreeMap<u32, Arc<str>>,
}

#[cfg(test)]
enum ResolveSrc<'a> {
    Owned(&'a Type),
    Arena(TypeId),
}

#[cfg(test)]
struct RawSrcEffect<'a> {
    io_untagged: bool,
    io_caps: BTreeSet<String>,
    io_origin: Option<EffectOrigin>,
    io_cap_origins: BTreeMap<String, EffectOrigin>,
    fails: Vec<(ResolveSrc<'a>, Option<EffectOrigin>)>,
    tail: Option<u32>,
    tail_origin: Option<EffectOrigin>,
}

struct RawArenaEffect {
    io_untagged: bool,
    io_caps: BTreeSet<String>,
    io_origin: Option<EffectOrigin>,
    io_cap_origins: BTreeMap<String, EffectOrigin>,
    io_cap_ops: BTreeMap<String, BTreeSet<String>>,
    io_opaque_caps: BTreeSet<String>,
    fails: Vec<ArenaFailEffect>,
    tail: Option<u32>,
    tail_origin: Option<EffectOrigin>,
}

enum UnifyWork {
    Pair(TypeId, TypeId),
    EffectRows(EffectRowId, EffectRowId),
    FinishRows {
        a_fields: Vec<(NameId, TypeId)>,
        a_tail: Option<u32>,
        only_a: Vec<(NameId, TypeId)>,
        b_fields: Vec<(NameId, TypeId)>,
        b_tail: Option<u32>,
        only_b: Vec<(NameId, TypeId)>,
    },
    FinishEffectRows {
        a_tail: Option<u32>,
        a_tail_origin: Option<EffectOrigin>,
        b_tail: Option<u32>,
        b_tail_origin: Option<EffectOrigin>,
        only_a: Box<ArenaEffectRow>,
        only_b: Box<ArenaEffectRow>,
    },
}

pub(crate) struct VarAlloc<'a> {
    subst: &'a mut Vec<Option<TypeId>>,
    #[cfg(feature = "modules")]
    rigid_rows: &'a mut BTreeSet<u32>,
}

impl VarAlloc<'_> {
    pub(crate) fn fresh_var(&mut self) -> u32 {
        self.subst.push(None);
        u32::try_from(self.subst.len() - 1).unwrap_or(u32::MAX)
    }

    #[cfg(feature = "modules")]
    pub(crate) fn fresh_rigid_row(&mut self) -> u32 {
        let id = self.fresh_var();
        self.rigid_rows.insert(id);
        id
    }
}

impl Infer {
    pub(crate) fn with_max_nodes(max_nodes: usize) -> Self {
        Self {
            arena: TypeArena::with_max_nodes(max_nodes),
            subst: Vec::with_capacity(16),
            eff_subst: Vec::new(),
            seen: Vec::new(),
            seen_gen: 0,
            next_skolem: 0,
            #[cfg(feature = "modules")]
            rigid_rows: BTreeSet::new(),
            rigid_effect_rows: BTreeMap::new(),
        }
    }

    pub(crate) fn split_arena_var_alloc(&mut self) -> (&mut TypeArena, VarAlloc<'_>) {
        (
            &mut self.arena,
            VarAlloc {
                subst: &mut self.subst,
                #[cfg(feature = "modules")]
                rigid_rows: &mut self.rigid_rows,
            },
        )
    }

    pub(crate) fn fresh_var(&mut self) -> u32 {
        self.subst.push(None);
        u32::try_from(self.subst.len() - 1).unwrap_or(u32::MAX)
    }

    pub(crate) fn fresh_effect_var(&mut self) -> u32 {
        self.eff_subst.push(None);
        u32::try_from(self.eff_subst.len() - 1).unwrap_or(u32::MAX)
    }

    #[cfg(test)]
    pub(crate) fn fresh(&mut self) -> Type {
        Type::Var(self.fresh_var())
    }

    pub(crate) fn fresh_id(&mut self) -> TypeId {
        let v = self.fresh_var();
        self.arena.intern_var(v)
    }

    pub(crate) fn fresh_skolem_id(&mut self, name: Arc<str>) -> (u32, TypeId) {
        let id = self.next_skolem;
        self.next_skolem = self.next_skolem.saturating_add(1);
        let name_id = self.arena.intern_arc_name(name);
        (id, self.arena.intern_skolem(id, name_id))
    }

    pub(crate) fn fresh_rigid_effect_var(&mut self, name: Arc<str>) -> u32 {
        let id = self.fresh_effect_var();
        self.rigid_effect_rows.insert(id, name);
        id
    }

    fn next_seen_gen(&mut self) -> u32 {
        self.seen_gen = self.seen_gen.wrapping_add(1);
        if self.seen_gen == 0 {
            self.seen.fill(0);
            self.seen_gen = 1;
        }
        let n = self.arena.nodes.len();
        if self.seen.len() < n {
            self.seen.resize(n, 0);
        }
        self.seen_gen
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

    pub(crate) fn is_rigid_effect_row(&self, id: u32) -> bool {
        self.rigid_effect_rows.contains_key(&id)
    }

    #[cfg(feature = "modules")]
    pub(crate) fn close_effect_var(&mut self, id: u32) {
        let open = self.arena.intern_effect_row(ArenaEffectRow::open(id));
        let raw = self.collect_raw_effect_row_id(open);
        if let Some(root) = raw.tail {
            if !self.is_rigid_effect_row(root) && self.eff_subst[root as usize].is_none() {
                self.eff_subst[root as usize] = Some(EffectRowId::PURE);
            }
        }
    }

    fn rigid_effect_row_name(&self, id: u32) -> String {
        self.rigid_effect_rows
            .get(&id)
            .map_or_else(|| "effect row".to_string(), |n| n.to_string())
    }

    pub(crate) fn shallow_id(&self, mut id: TypeId) -> TypeId {
        while let TypeNode::Var(v) = self.arena.node(id) {
            match self.subst.get(v as usize).and_then(|o| *o) {
                Some(next) => id = next,
                None => break,
            }
        }
        id
    }

    fn flatten_record_id(&self, id: TypeId) -> (Vec<(NameId, TypeId)>, Option<u32>) {
        let TypeNode::Record { start, len, tail } = self.arena.node(id) else {
            return (Vec::new(), None);
        };
        let mut fields = self.arena.field_slice(start, len).to_vec();
        let mut cur_tail = (tail != NO_ROW).then_some(tail);
        let mut changed = false;
        while let Some(var) = cur_tail {
            match self.subst.get(var as usize).and_then(|o| *o) {
                None => break,
                Some(bound) => {
                    let root = self.shallow_id(bound);
                    match self.arena.node(root) {
                        TypeNode::Var(next) => cur_tail = Some(next),
                        TypeNode::Record {
                            start: s2,
                            len: l2,
                            tail: t2,
                        } => {
                            for &(k, v) in self.arena.field_slice(s2, l2) {
                                if !fields.iter().any(|&(ek, _)| ek == k) {
                                    fields.push((k, v));
                                    changed = true;
                                }
                            }
                            cur_tail = (t2 != NO_ROW).then_some(t2);
                        }
                        _ => break,
                    }
                }
            }
        }
        if changed {
            heapsort_by(&mut fields, |a, b| {
                self.arena.name(a.0).cmp(self.arena.name(b.0))
            });
        }
        (fields, cur_tail)
    }

    #[cfg(test)]
    fn flatten_record_src<'a>(
        &'a self,
        fields: &'a BTreeMap<Arc<str>, Type>,
        tail: Option<u32>,
    ) -> (BTreeMap<Arc<str>, ResolveSrc<'a>>, Option<u32>) {
        let mut out: BTreeMap<Arc<str>, ResolveSrc<'a>> = BTreeMap::new();
        for (k, v) in fields {
            out.insert(Arc::clone(k), ResolveSrc::Owned(v));
        }
        let mut cur_tail = tail;
        while let Some(var) = cur_tail {
            match self.subst.get(var as usize).and_then(|o| *o) {
                None => break,
                Some(bound) => {
                    let root = self.shallow_id(bound);
                    match self.arena.node(root) {
                        TypeNode::Var(next) => cur_tail = Some(next),
                        TypeNode::Record { start, len, tail } => {
                            for &(k, v) in self.arena.field_slice(start, len) {
                                out.entry(self.arena.name_arc(k))
                                    .or_insert(ResolveSrc::Arena(v));
                            }
                            cur_tail = (tail != NO_ROW).then_some(tail);
                        }
                        _ => break,
                    }
                }
            }
        }
        (out, cur_tail)
    }

    fn collect_raw_effect_row_id(&self, row_id: EffectRowId) -> RawArenaEffect {
        let row = self.arena.effect_row(row_id);
        if row.is_pure() {
            return RawArenaEffect {
                io_untagged: false,
                io_caps: BTreeSet::new(),
                io_origin: None,
                io_cap_origins: BTreeMap::new(),
                io_cap_ops: BTreeMap::new(),
                io_opaque_caps: BTreeSet::new(),
                fails: Vec::new(),
                tail: None,
                tail_origin: None,
            };
        }
        let mut out = RawArenaEffect {
            io_untagged: row.io_untagged,
            io_caps: row.io_caps.clone(),
            io_origin: row.io_origin.clone(),
            io_cap_origins: row.io_cap_origins.clone(),
            io_cap_ops: row.io_cap_ops.clone(),
            io_opaque_caps: row.io_opaque_caps.clone(),
            fails: row.fails.clone(),
            tail: None,
            tail_origin: row.tail_origin.clone(),
        };
        let mut cur_tail = row.tail;
        let mut visited: BTreeSet<u32> = BTreeSet::new();
        while let Some(var) = cur_tail {
            if !visited.insert(var) {
                break;
            }
            match self.eff_subst.get(var as usize).and_then(|o| *o) {
                None => {
                    out.tail = Some(var);
                    break;
                }
                Some(bound_id) => {
                    let bound = self.arena.effect_row(bound_id);
                    if bound.io_untagged {
                        if !out.io_untagged {
                            out.io_untagged = true;
                            out.io_origin = bound.io_origin.clone();
                        } else if out.io_origin.is_none() {
                            out.io_origin = bound.io_origin.clone();
                        }
                    }
                    for cap in &bound.io_caps {
                        out.io_caps.insert(cap.clone());
                        if let Some(orig) =
                            bound.io_cap_origins.get(cap).or(bound.io_origin.as_ref())
                        {
                            out.io_cap_origins
                                .entry(cap.clone())
                                .or_insert_with(|| orig.clone());
                        }
                    }
                    for (cap, ops) in &bound.io_cap_ops {
                        out.io_cap_ops
                            .entry(cap.clone())
                            .or_default()
                            .extend(ops.iter().cloned());
                    }
                    out.io_opaque_caps
                        .extend(bound.io_opaque_caps.iter().cloned());
                    if (out.io_untagged || !out.io_caps.is_empty()) && out.io_origin.is_none() {
                        out.io_origin = bound.io_origin.clone();
                    }
                    out.fails.extend(bound.fails.iter().cloned());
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

    #[cfg(test)]
    fn collect_raw_effect_row_owned<'a>(&'a self, row: &'a EffectRow) -> RawSrcEffect<'a> {
        if row.is_pure() {
            return RawSrcEffect {
                io_untagged: false,
                io_caps: BTreeSet::new(),
                io_origin: None,
                io_cap_origins: BTreeMap::new(),
                fails: Vec::new(),
                tail: None,
                tail_origin: None,
            };
        }
        let mut out = RawSrcEffect {
            io_untagged: row.io_untagged,
            io_caps: row.io_caps.clone(),
            io_origin: row.io_origin.clone(),
            io_cap_origins: row.io_cap_origins.clone(),
            fails: row
                .fails
                .iter()
                .map(|fe| (ResolveSrc::Owned(&fe.ty), fe.origin.clone()))
                .collect(),
            tail: None,
            tail_origin: row.tail_origin.clone(),
        };
        self.append_effect_tail_src(row.tail, &mut out);
        out
    }

    #[cfg(test)]
    fn collect_raw_effect_row_arena_src<'a>(&'a self, row_id: EffectRowId) -> RawSrcEffect<'a> {
        let raw = self.collect_raw_effect_row_id(row_id);
        RawSrcEffect {
            io_untagged: raw.io_untagged,
            io_caps: raw.io_caps,
            io_origin: raw.io_origin,
            io_cap_origins: raw.io_cap_origins,
            fails: raw
                .fails
                .into_iter()
                .map(|fe| (ResolveSrc::Arena(fe.ty), fe.origin))
                .collect(),
            tail: raw.tail,
            tail_origin: raw.tail_origin,
        }
    }

    #[cfg(test)]
    fn append_effect_tail_src<'a>(&'a self, mut cur_tail: Option<u32>, out: &mut RawSrcEffect<'a>) {
        let mut visited: BTreeSet<u32> = BTreeSet::new();
        while let Some(var) = cur_tail {
            if !visited.insert(var) {
                break;
            }
            match self.eff_subst.get(var as usize).and_then(|o| *o) {
                None => {
                    out.tail = Some(var);
                    break;
                }
                Some(bound_id) => {
                    let bound = self.arena.effect_row(bound_id);
                    if bound.io_untagged {
                        if !out.io_untagged {
                            out.io_untagged = true;
                            out.io_origin = bound.io_origin.clone();
                        } else if out.io_origin.is_none() {
                            out.io_origin = bound.io_origin.clone();
                        }
                    }
                    for cap in &bound.io_caps {
                        out.io_caps.insert(cap.clone());
                        if let Some(orig) =
                            bound.io_cap_origins.get(cap).or(bound.io_origin.as_ref())
                        {
                            out.io_cap_origins
                                .entry(cap.clone())
                                .or_insert_with(|| orig.clone());
                        }
                    }
                    if (out.io_untagged || !out.io_caps.is_empty()) && out.io_origin.is_none() {
                        out.io_origin = bound.io_origin.clone();
                    }
                    for fe in &bound.fails {
                        out.fails
                            .push((ResolveSrc::Arena(fe.ty), fe.origin.clone()));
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
    }

    #[cfg(all(test, feature = "modules"))]
    pub(crate) fn contains_rigid_row(&self, t: &Type) -> bool {
        let mut stack = vec![ResolveSrc::Owned(t)];
        while let Some(src) = stack.pop() {
            match src {
                ResolveSrc::Owned(ty) => match ty {
                    Type::Var(id) => {
                        if let Some(bound) = self.subst.get(*id as usize).and_then(|o| *o) {
                            stack.push(ResolveSrc::Arena(self.shallow_id(bound)));
                        }
                    }
                    Type::List(e) | Type::Set(e) | Type::Option(e) => {
                        stack.push(ResolveSrc::Owned(e));
                    }
                    Type::Pipe(e, eff) => {
                        let raw = self.collect_raw_effect_row_owned(eff);
                        if raw.tail.is_some_and(|id| self.is_rigid_effect_row(id)) {
                            return true;
                        }
                        for (fe_src, _) in raw.fails {
                            stack.push(fe_src);
                        }
                        stack.push(ResolveSrc::Owned(e));
                    }
                    Type::Map(k, v) | Type::Result(k, v) => {
                        stack.push(ResolveSrc::Owned(k));
                        stack.push(ResolveSrc::Owned(v));
                    }
                    Type::Tuple(ts) => {
                        for e in ts {
                            stack.push(ResolveSrc::Owned(e));
                        }
                    }
                    Type::Record(fields, tail) => {
                        let (flat_fields, flat_tail) = self.flatten_record_src(fields, *tail);
                        if flat_tail.is_some_and(|id| self.is_rigid_row(id)) {
                            return true;
                        }
                        for v in flat_fields.into_values() {
                            stack.push(v);
                        }
                    }
                    Type::Enum(_, variants) => {
                        for payload in variants.values().flatten() {
                            stack.push(ResolveSrc::Owned(payload));
                        }
                    }
                    Type::Fn(args, ret, eff) => {
                        for a in args {
                            stack.push(ResolveSrc::Owned(a));
                        }
                        stack.push(ResolveSrc::Owned(ret));
                        if let Some(e) = eff.as_deref() {
                            let raw = self.collect_raw_effect_row_owned(e);
                            if raw.tail.is_some_and(|id| self.is_rigid_effect_row(id)) {
                                return true;
                            }
                            for (fe_src, _) in raw.fails {
                                stack.push(fe_src);
                            }
                        }
                    }
                    Type::Skolem(..)
                    | Type::Int
                    | Type::Float
                    | Type::Bool
                    | Type::Text
                    | Type::Char
                    | Type::Unit
                    | Type::Bytes
                    | Type::Dyn
                    | Type::Opaque(_) => {}
                },
                ResolveSrc::Arena(id) => {
                    let cur = self.shallow_id(id);
                    match self.arena.node(cur) {
                        TypeNode::List(e) | TypeNode::Set(e) | TypeNode::Option(e) => {
                            stack.push(ResolveSrc::Arena(e));
                        }
                        TypeNode::Pipe(e, eff) => {
                            let raw = self.collect_raw_effect_row_id(eff);
                            if raw.tail.is_some_and(|id| self.is_rigid_effect_row(id)) {
                                return true;
                            }
                            for fe in raw.fails {
                                stack.push(ResolveSrc::Arena(fe.ty));
                            }
                            stack.push(ResolveSrc::Arena(e));
                        }
                        TypeNode::Map(k, v) | TypeNode::Result(k, v) => {
                            stack.push(ResolveSrc::Arena(k));
                            stack.push(ResolveSrc::Arena(v));
                        }
                        TypeNode::Tuple { start, len } => {
                            for &e in self.arena.type_slice(start, len) {
                                stack.push(ResolveSrc::Arena(e));
                            }
                        }
                        TypeNode::Record { .. } => {
                            let (flat_fields, flat_tail) = self.flatten_record_id(cur);
                            if flat_tail.is_some_and(|id| self.is_rigid_row(id)) {
                                return true;
                            }
                            for (_, v) in flat_fields {
                                stack.push(ResolveSrc::Arena(v));
                            }
                        }
                        TypeNode::Enum { start, len, .. } => {
                            for &(_, p) in self.arena.variant_slice(start, len) {
                                if p != NO_TYPE {
                                    stack.push(ResolveSrc::Arena(TypeId(p)));
                                }
                            }
                        }
                        TypeNode::Fn {
                            start,
                            args_len,
                            eff,
                        } => {
                            for &t in self.arena.type_slice(start, args_len + 1) {
                                stack.push(ResolveSrc::Arena(t));
                            }
                            let raw = self.collect_raw_effect_row_id(eff);
                            if raw.tail.is_some_and(|id| self.is_rigid_effect_row(id)) {
                                return true;
                            }
                            for fe in raw.fails {
                                stack.push(ResolveSrc::Arena(fe.ty));
                            }
                        }
                        TypeNode::Var(_)
                        | TypeNode::Skolem(..)
                        | TypeNode::Int
                        | TypeNode::Float
                        | TypeNode::Bool
                        | TypeNode::Text
                        | TypeNode::Char
                        | TypeNode::Unit
                        | TypeNode::Bytes
                        | TypeNode::Dyn
                        | TypeNode::Opaque(_) => {}
                    }
                }
            }
        }
        false
    }

    #[cfg(feature = "modules")]
    pub(crate) fn contains_rigid_row_id(&mut self, root: TypeId) -> bool {
        let gen = self.next_seen_gen();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let cur = self.shallow_id(id);
            let idx = cur.0 as usize;
            if idx < self.seen.len() {
                if self.seen[idx] == gen {
                    continue;
                }
                self.seen[idx] = gen;
            }
            match self.arena.node(cur) {
                TypeNode::List(e) | TypeNode::Set(e) | TypeNode::Option(e) => {
                    stack.push(e);
                }
                TypeNode::Pipe(e, eff) => {
                    let raw = self.collect_raw_effect_row_id(eff);
                    if raw.tail.is_some_and(|id| self.is_rigid_effect_row(id)) {
                        return true;
                    }
                    for fe in raw.fails {
                        stack.push(fe.ty);
                    }
                    stack.push(e);
                }
                TypeNode::Map(k, v) | TypeNode::Result(k, v) => {
                    stack.push(k);
                    stack.push(v);
                }
                TypeNode::Tuple { start, len } => {
                    for &e in self.arena.type_slice(start, len) {
                        stack.push(e);
                    }
                }
                TypeNode::Record { .. } => {
                    let (flat_fields, flat_tail) = self.flatten_record_id(cur);
                    if flat_tail.is_some_and(|id| self.is_rigid_row(id)) {
                        return true;
                    }
                    for (_, v) in flat_fields {
                        stack.push(v);
                    }
                }
                TypeNode::Enum { start, len, .. } => {
                    for &(_, p) in self.arena.variant_slice(start, len) {
                        if p != NO_TYPE {
                            stack.push(TypeId(p));
                        }
                    }
                }
                TypeNode::Fn {
                    start,
                    args_len,
                    eff,
                } => {
                    for &t in self.arena.type_slice(start, args_len + 1) {
                        stack.push(t);
                    }
                    let raw = self.collect_raw_effect_row_id(eff);
                    if raw.tail.is_some_and(|id| self.is_rigid_effect_row(id)) {
                        return true;
                    }
                    for fe in raw.fails {
                        stack.push(fe.ty);
                    }
                }
                TypeNode::Var(_)
                | TypeNode::Skolem(..)
                | TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text
                | TypeNode::Char
                | TypeNode::Unit
                | TypeNode::Bytes
                | TypeNode::Dyn
                | TypeNode::Opaque(_) => {}
            }
        }
        false
    }

    pub(crate) fn contains_any_rigid_id(
        &mut self,
        root: TypeId,
        skolems: &BTreeSet<u32>,
        rigid_effs: &BTreeSet<u32>,
    ) -> Option<String> {
        let gen = self.next_seen_gen();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let cur = self.shallow_id(id);
            let idx = cur.0 as usize;
            if idx < self.seen.len() {
                if self.seen[idx] == gen {
                    continue;
                }
                self.seen[idx] = gen;
            }
            match self.arena.node(cur) {
                TypeNode::Skolem(sid, name) => {
                    if skolems.contains(&sid) {
                        return Some(self.arena.name(name).to_string());
                    }
                }
                TypeNode::List(e) | TypeNode::Set(e) | TypeNode::Option(e) => {
                    stack.push(e);
                }
                TypeNode::Pipe(e, eff) => {
                    let raw = self.collect_raw_effect_row_id(eff);
                    if let Some(tail) = raw.tail {
                        if rigid_effs.contains(&tail) {
                            return Some(self.rigid_effect_row_name(tail));
                        }
                    }
                    for fe in raw.fails {
                        stack.push(fe.ty);
                    }
                    stack.push(e);
                }
                TypeNode::Map(k, v) | TypeNode::Result(k, v) => {
                    stack.push(k);
                    stack.push(v);
                }
                TypeNode::Tuple { start, len } => {
                    for &e in self.arena.type_slice(start, len) {
                        stack.push(e);
                    }
                }
                TypeNode::Record { .. } => {
                    let (flat_fields, _) = self.flatten_record_id(cur);
                    for (_, v) in flat_fields {
                        stack.push(v);
                    }
                }
                TypeNode::Enum { start, len, .. } => {
                    for &(_, p) in self.arena.variant_slice(start, len) {
                        if p != NO_TYPE {
                            stack.push(TypeId(p));
                        }
                    }
                }
                TypeNode::Fn {
                    start,
                    args_len,
                    eff,
                } => {
                    for &t in self.arena.type_slice(start, args_len + 1) {
                        stack.push(t);
                    }
                    let raw = self.collect_raw_effect_row_id(eff);
                    if let Some(tail) = raw.tail {
                        if rigid_effs.contains(&tail) {
                            return Some(self.rigid_effect_row_name(tail));
                        }
                    }
                    for fe in raw.fails {
                        stack.push(fe.ty);
                    }
                }
                TypeNode::Var(_)
                | TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text
                | TypeNode::Char
                | TypeNode::Unit
                | TypeNode::Bytes
                | TypeNode::Dyn
                | TypeNode::Opaque(_) => {}
            }
        }
        None
    }

    pub(crate) fn thaw_skolems_id(
        &mut self,
        root: TypeId,
        skolem_map: &BTreeMap<u32, TypeId>,
        eff_map: &BTreeMap<u32, u32>,
    ) -> TypeId {
        if skolem_map.is_empty() && eff_map.is_empty() {
            return self.resolve_id(root);
        }
        enum Work {
            EnterType(TypeId),
            ExitOption,
            ExitResult,
            ExitList,
            ExitSet,
            ExitMap,
            ExitTuple(usize),
            ExitRecord {
                names: Vec<NameId>,
                tail: Option<u32>,
            },
            ExitEnum {
                name: NameId,
                tags: Vec<(NameId, bool)>,
            },
            ExitPipe,
            ExitFn(usize),
            EnterEff(EffectRowId),
            ExitEff {
                io_untagged: bool,
                io_caps: BTreeSet<String>,
                io_origin: Option<EffectOrigin>,
                io_cap_origins: BTreeMap<String, EffectOrigin>,
                io_cap_ops: BTreeMap<String, BTreeSet<String>>,
                io_opaque_caps: BTreeSet<String>,
                fail_origins: Vec<Option<EffectOrigin>>,
                tail: Option<u32>,
                tail_origin: Option<EffectOrigin>,
            },
        }
        let mut stack = vec![Work::EnterType(root)];
        let mut ty_vals: Vec<TypeId> = Vec::new();
        let mut eff_vals: Vec<EffectRowId> = Vec::new();
        while let Some(w) = stack.pop() {
            match w {
                Work::EnterType(id) => {
                    let cur = self.shallow_id(id);
                    match self.arena.node(cur) {
                        TypeNode::Skolem(sid, _) => {
                            ty_vals.push(skolem_map.get(&sid).copied().unwrap_or(cur));
                        }
                        TypeNode::Var(_)
                        | TypeNode::Int
                        | TypeNode::Float
                        | TypeNode::Bool
                        | TypeNode::Text
                        | TypeNode::Char
                        | TypeNode::Unit
                        | TypeNode::Bytes
                        | TypeNode::Dyn
                        | TypeNode::Opaque(_) => ty_vals.push(cur),
                        TypeNode::Option(e) => {
                            stack.push(Work::ExitOption);
                            stack.push(Work::EnterType(e));
                        }
                        TypeNode::Result(ok, err) => {
                            stack.push(Work::ExitResult);
                            stack.push(Work::EnterType(err));
                            stack.push(Work::EnterType(ok));
                        }
                        TypeNode::List(e) => {
                            stack.push(Work::ExitList);
                            stack.push(Work::EnterType(e));
                        }
                        TypeNode::Set(e) => {
                            stack.push(Work::ExitSet);
                            stack.push(Work::EnterType(e));
                        }
                        TypeNode::Map(k, v) => {
                            stack.push(Work::ExitMap);
                            stack.push(Work::EnterType(v));
                            stack.push(Work::EnterType(k));
                        }
                        TypeNode::Tuple { start, len } => {
                            let elems: Vec<TypeId> = self.arena.type_slice(start, len).to_vec();
                            stack.push(Work::ExitTuple(elems.len()));
                            for e in elems.into_iter().rev() {
                                stack.push(Work::EnterType(e));
                            }
                        }
                        TypeNode::Record { .. } => {
                            let (flat, tail) = self.flatten_record_id(cur);
                            let mut names = Vec::with_capacity(flat.len());
                            let mut vals = Vec::with_capacity(flat.len());
                            for (n, v) in flat {
                                names.push(n);
                                vals.push(v);
                            }
                            stack.push(Work::ExitRecord { names, tail });
                            for v in vals.into_iter().rev() {
                                stack.push(Work::EnterType(v));
                            }
                        }
                        TypeNode::Enum { name, start, len } => {
                            let variants: Vec<(NameId, u32)> =
                                self.arena.variant_slice(start, len).to_vec();
                            let mut tags = Vec::with_capacity(variants.len());
                            let mut payloads = Vec::new();
                            for (tag, p) in variants {
                                if p == NO_TYPE {
                                    tags.push((tag, false));
                                } else {
                                    tags.push((tag, true));
                                    payloads.push(TypeId(p));
                                }
                            }
                            stack.push(Work::ExitEnum { name, tags });
                            for p in payloads.into_iter().rev() {
                                stack.push(Work::EnterType(p));
                            }
                        }
                        TypeNode::Pipe(e, eff) => {
                            stack.push(Work::ExitPipe);
                            stack.push(Work::EnterEff(eff));
                            stack.push(Work::EnterType(e));
                        }
                        TypeNode::Fn {
                            start,
                            args_len,
                            eff,
                        } => {
                            let slice: Vec<TypeId> =
                                self.arena.type_slice(start, args_len + 1).to_vec();
                            let n = args_len as usize;
                            stack.push(Work::ExitFn(n));
                            stack.push(Work::EnterEff(eff));
                            for t in slice.into_iter().rev() {
                                stack.push(Work::EnterType(t));
                            }
                        }
                    }
                }
                Work::ExitOption => {
                    let e = ty_vals.pop().expect("thaw opt");
                    ty_vals.push(self.arena.intern_option(e));
                }
                Work::ExitList => {
                    let e = ty_vals.pop().expect("thaw list");
                    ty_vals.push(self.arena.intern_list(e));
                }
                Work::ExitSet => {
                    let e = ty_vals.pop().expect("thaw set");
                    ty_vals.push(self.arena.intern_set(e));
                }
                Work::ExitMap => {
                    let v = ty_vals.pop().expect("thaw map v");
                    let k = ty_vals.pop().expect("thaw map k");
                    ty_vals.push(self.arena.intern_map(k, v));
                }
                Work::ExitResult => {
                    let err = ty_vals.pop().expect("thaw result err");
                    let ok = ty_vals.pop().expect("thaw result ok");
                    ty_vals.push(self.arena.intern_result(ok, err));
                }
                Work::ExitTuple(n) => {
                    let start = ty_vals.len() - n;
                    let elems: Vec<TypeId> = ty_vals.drain(start..).collect();
                    ty_vals.push(self.arena.intern_tuple(&elems));
                }
                Work::ExitRecord { names, tail } => {
                    let start = ty_vals.len() - names.len();
                    let vals: Vec<TypeId> = ty_vals.drain(start..).collect();
                    let fields: Vec<(NameId, TypeId)> = names.into_iter().zip(vals).collect();
                    ty_vals.push(self.arena.intern_record(&fields, tail));
                }
                Work::ExitEnum { name, tags } => {
                    let payload_count = tags.iter().filter(|(_, has)| *has).count();
                    let start = ty_vals.len() - payload_count;
                    let mut payloads = ty_vals.drain(start..);
                    let mut variants = Vec::with_capacity(tags.len());
                    for (tag, has) in tags {
                        let p = if has {
                            payloads.next().expect("thaw enum payload").0
                        } else {
                            NO_TYPE
                        };
                        variants.push((tag, p));
                    }
                    drop(payloads);
                    ty_vals.push(self.arena.intern_enum_sorted(name, &variants));
                }
                Work::ExitPipe => {
                    let eff = eff_vals.pop().expect("thaw pipe eff");
                    let e = ty_vals.pop().expect("thaw pipe elem");
                    ty_vals.push(self.arena.intern_pipe(e, eff));
                }
                Work::ExitFn(n) => {
                    let eff = eff_vals.pop().expect("thaw fn eff");
                    let ret = ty_vals.pop().expect("thaw fn ret");
                    let start = ty_vals.len() - n;
                    let args: Vec<TypeId> = ty_vals.drain(start..).collect();
                    ty_vals.push(self.arena.intern_fn(&args, ret, eff));
                }
                Work::EnterEff(eid) => {
                    let raw = self.collect_raw_effect_row_id(eid);
                    let tail = raw.tail.map(|t| eff_map.get(&t).copied().unwrap_or(t));
                    let mut fail_origins = Vec::with_capacity(raw.fails.len());
                    let mut fail_tys = Vec::with_capacity(raw.fails.len());
                    for fe in raw.fails {
                        fail_origins.push(fe.origin);
                        fail_tys.push(fe.ty);
                    }
                    stack.push(Work::ExitEff {
                        io_untagged: raw.io_untagged,
                        io_caps: raw.io_caps,
                        io_origin: raw.io_origin,
                        io_cap_origins: raw.io_cap_origins,
                        io_cap_ops: raw.io_cap_ops,
                        io_opaque_caps: raw.io_opaque_caps,
                        fail_origins,
                        tail,
                        tail_origin: raw.tail_origin,
                    });
                    for ft in fail_tys.into_iter().rev() {
                        stack.push(Work::EnterType(ft));
                    }
                }
                Work::ExitEff {
                    io_untagged,
                    io_caps,
                    io_origin,
                    io_cap_origins,
                    io_cap_ops,
                    io_opaque_caps,
                    fail_origins,
                    tail,
                    tail_origin,
                } => {
                    let start = ty_vals.len() - fail_origins.len();
                    let ftys: Vec<TypeId> = ty_vals.drain(start..).collect();
                    let fails: Vec<ArenaFailEffect> = ftys
                        .into_iter()
                        .zip(fail_origins)
                        .map(|(ty, origin)| ArenaFailEffect { ty, origin })
                        .collect();
                    let row = ArenaEffectRow {
                        io_untagged,
                        io_caps,
                        io_origin,
                        io_cap_origins,
                        io_cap_ops,
                        io_opaque_caps,
                        fails,
                        tail,
                        tail_origin,
                    };
                    eff_vals.push(self.arena.intern_effect_row(row));
                }
            }
        }
        ty_vals.pop().expect("thaw result")
    }

    pub(crate) fn thaw_effect_row_id(
        &mut self,
        eid: EffectRowId,
        skolem_map: &BTreeMap<u32, TypeId>,
        eff_map: &BTreeMap<u32, u32>,
    ) -> EffectRowId {
        if eid == EffectRowId::PURE {
            return EffectRowId::PURE;
        }
        if skolem_map.is_empty() && eff_map.is_empty() {
            return self.resolve_effect_row_id(eid);
        }
        let raw = self.collect_raw_effect_row_id(eid);
        let tail = raw.tail.map(|t| eff_map.get(&t).copied().unwrap_or(t));
        let fails: Vec<ArenaFailEffect> = raw
            .fails
            .into_iter()
            .map(|fe| ArenaFailEffect {
                ty: self.thaw_skolems_id(fe.ty, skolem_map, eff_map),
                origin: fe.origin,
            })
            .collect();
        let row = ArenaEffectRow {
            io_untagged: raw.io_untagged,
            io_caps: raw.io_caps,
            io_origin: raw.io_origin,
            io_cap_origins: raw.io_cap_origins,
            io_cap_ops: raw.io_cap_ops,
            io_opaque_caps: raw.io_opaque_caps,
            fails,
            tail,
            tail_origin: raw.tail_origin,
        };
        self.arena.intern_effect_row(row)
    }

    #[cfg(test)]
    pub(crate) fn resolve(&self, t: &Type) -> Type {
        self.resolve_src(ResolveSrc::Owned(t))
    }

    #[cfg(test)]
    fn resolve_src(&self, root: ResolveSrc<'_>) -> Type {
        enum Frame<'a> {
            Enter(ResolveSrc<'a>),
            BuildList,
            BuildSet,
            BuildOption,
            BuildResult,
            BuildMap,
            BuildTuple(usize),
            BuildRecord {
                keys: Vec<Arc<str>>,
                tail: Option<u32>,
            },
            BuildEnum {
                name: Arc<str>,
                tags: Vec<(Arc<str>, bool)>,
            },
            BuildPipe(OwnedEffectMeta),
            BuildFn {
                args_len: usize,
                eff_meta: Option<OwnedEffectMeta>,
            },
        }

        let mut stack = vec![Frame::Enter(root)];
        let mut results: Vec<Type> = Vec::new();

        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Enter(ResolveSrc::Owned(ty)) => match ty {
                    Type::Var(id) => {
                        if let Some(bound) = self.subst.get(*id as usize).and_then(|o| *o) {
                            stack.push(Frame::Enter(ResolveSrc::Arena(self.shallow_id(bound))));
                        } else {
                            results.push(Type::Var(*id));
                        }
                    }
                    Type::Skolem(id, name) => results.push(Type::Skolem(*id, Arc::clone(name))),
                    Type::Int => results.push(Type::Int),
                    Type::Float => results.push(Type::Float),
                    Type::Bool => results.push(Type::Bool),
                    Type::Text => results.push(Type::Text),
                    Type::Char => results.push(Type::Char),
                    Type::Unit => results.push(Type::Unit),
                    Type::Bytes => results.push(Type::Bytes),
                    Type::Dyn => results.push(Type::Dyn),
                    Type::Opaque(name) => results.push(Type::Opaque(name.clone())),
                    Type::List(e) => {
                        stack.push(Frame::BuildList);
                        stack.push(Frame::Enter(ResolveSrc::Owned(e)));
                    }
                    Type::Set(e) => {
                        stack.push(Frame::BuildSet);
                        stack.push(Frame::Enter(ResolveSrc::Owned(e)));
                    }
                    Type::Option(e) => {
                        stack.push(Frame::BuildOption);
                        stack.push(Frame::Enter(ResolveSrc::Owned(e)));
                    }
                    Type::Result(ok, err) => {
                        stack.push(Frame::BuildResult);
                        stack.push(Frame::Enter(ResolveSrc::Owned(err)));
                        stack.push(Frame::Enter(ResolveSrc::Owned(ok)));
                    }
                    Type::Map(k, v) => {
                        stack.push(Frame::BuildMap);
                        stack.push(Frame::Enter(ResolveSrc::Owned(v)));
                        stack.push(Frame::Enter(ResolveSrc::Owned(k)));
                    }
                    Type::Tuple(ts) => {
                        stack.push(Frame::BuildTuple(ts.len()));
                        for e in ts.iter().rev() {
                            stack.push(Frame::Enter(ResolveSrc::Owned(e)));
                        }
                    }
                    Type::Record(fields, tail) => {
                        let (flat_fields, flat_tail) = self.flatten_record_src(fields, *tail);
                        let mut keys = Vec::with_capacity(flat_fields.len());
                        let mut vals = Vec::with_capacity(flat_fields.len());
                        for (k, v) in flat_fields {
                            keys.push(k);
                            vals.push(v);
                        }
                        stack.push(Frame::BuildRecord {
                            keys,
                            tail: flat_tail,
                        });
                        for v in vals.into_iter().rev() {
                            stack.push(Frame::Enter(v));
                        }
                    }
                    Type::Enum(name, variants) => {
                        let tags: Vec<(Arc<str>, bool)> = variants
                            .iter()
                            .map(|(tag, p)| (Arc::clone(tag), p.is_some()))
                            .collect();
                        stack.push(Frame::BuildEnum {
                            name: Arc::clone(name),
                            tags,
                        });
                        for p in variants.values().rev().flatten() {
                            stack.push(Frame::Enter(ResolveSrc::Owned(p)));
                        }
                    }
                    Type::Pipe(e, eff) => {
                        let raw = self.collect_raw_effect_row_owned(eff);
                        let meta = OwnedEffectMeta {
                            io_untagged: raw.io_untagged,
                            io_caps: raw.io_caps,
                            io_origin: raw.io_origin,
                            io_cap_origins: raw.io_cap_origins,
                            io_cap_ops: BTreeMap::new(),
                            io_opaque_caps: BTreeSet::new(),
                            fail_origins: raw.fails.iter().map(|(_, o)| o.clone()).collect(),
                            tail: raw.tail,
                            tail_origin: raw.tail_origin,
                        };
                        stack.push(Frame::BuildPipe(meta));
                        for (src, _) in raw.fails.into_iter().rev() {
                            stack.push(Frame::Enter(src));
                        }
                        stack.push(Frame::Enter(ResolveSrc::Owned(e)));
                    }
                    Type::Fn(args, ret, eff) => {
                        let raw = eff.as_deref().map(|e| self.collect_raw_effect_row_owned(e));
                        let (eff_meta, fail_srcs) = match raw {
                            Some(raw)
                                if raw.io_untagged
                                    || !raw.io_caps.is_empty()
                                    || !raw.fails.is_empty()
                                    || raw.tail.is_some() =>
                            {
                                let meta = OwnedEffectMeta {
                                    io_untagged: raw.io_untagged,
                                    io_caps: raw.io_caps,
                                    io_origin: raw.io_origin,
                                    io_cap_origins: raw.io_cap_origins,
                                    io_cap_ops: BTreeMap::new(),
                                    io_opaque_caps: BTreeSet::new(),
                                    fail_origins: raw
                                        .fails
                                        .iter()
                                        .map(|(_, o)| o.clone())
                                        .collect(),
                                    tail: raw.tail,
                                    tail_origin: raw.tail_origin,
                                };
                                (Some(meta), raw.fails)
                            }
                            _ => (None, Vec::new()),
                        };
                        stack.push(Frame::BuildFn {
                            args_len: args.len(),
                            eff_meta,
                        });
                        for (src, _) in fail_srcs.into_iter().rev() {
                            stack.push(Frame::Enter(src));
                        }
                        stack.push(Frame::Enter(ResolveSrc::Owned(ret)));
                        for a in args.iter().rev() {
                            stack.push(Frame::Enter(ResolveSrc::Owned(a)));
                        }
                    }
                },
                Frame::Enter(ResolveSrc::Arena(id)) => {
                    let cur = self.shallow_id(id);
                    match self.arena.node(cur) {
                        TypeNode::Int => results.push(Type::Int),
                        TypeNode::Float => results.push(Type::Float),
                        TypeNode::Bool => results.push(Type::Bool),
                        TypeNode::Text => results.push(Type::Text),
                        TypeNode::Char => results.push(Type::Char),
                        TypeNode::Unit => results.push(Type::Unit),
                        TypeNode::Bytes => results.push(Type::Bytes),
                        TypeNode::Dyn => results.push(Type::Dyn),
                        TypeNode::Opaque(name) => {
                            results.push(Type::Opaque(self.arena.name(name).to_string()));
                        }
                        TypeNode::Var(v) => results.push(Type::Var(v)),
                        TypeNode::Skolem(id, name) => {
                            results.push(Type::Skolem(id, self.arena.name_arc(name)));
                        }
                        TypeNode::List(e) => {
                            stack.push(Frame::BuildList);
                            stack.push(Frame::Enter(ResolveSrc::Arena(e)));
                        }
                        TypeNode::Set(e) => {
                            stack.push(Frame::BuildSet);
                            stack.push(Frame::Enter(ResolveSrc::Arena(e)));
                        }
                        TypeNode::Option(e) => {
                            stack.push(Frame::BuildOption);
                            stack.push(Frame::Enter(ResolveSrc::Arena(e)));
                        }
                        TypeNode::Result(ok, err) => {
                            stack.push(Frame::BuildResult);
                            stack.push(Frame::Enter(ResolveSrc::Arena(err)));
                            stack.push(Frame::Enter(ResolveSrc::Arena(ok)));
                        }
                        TypeNode::Map(k, v) => {
                            stack.push(Frame::BuildMap);
                            stack.push(Frame::Enter(ResolveSrc::Arena(v)));
                            stack.push(Frame::Enter(ResolveSrc::Arena(k)));
                        }
                        TypeNode::Tuple { start, len } => {
                            stack.push(Frame::BuildTuple(len as usize));
                            for &e in self.arena.type_slice(start, len).iter().rev() {
                                stack.push(Frame::Enter(ResolveSrc::Arena(e)));
                            }
                        }
                        TypeNode::Record { .. } => {
                            let (flat_fields, flat_tail) = self.flatten_record_id(cur);
                            let keys: Vec<Arc<str>> = flat_fields
                                .iter()
                                .map(|&(k, _)| self.arena.name_arc(k))
                                .collect();
                            stack.push(Frame::BuildRecord {
                                keys,
                                tail: flat_tail,
                            });
                            for (_, v) in flat_fields.into_iter().rev() {
                                stack.push(Frame::Enter(ResolveSrc::Arena(v)));
                            }
                        }
                        TypeNode::Enum { name, start, len } => {
                            let slice = self.arena.variant_slice(start, len);
                            let tags: Vec<(Arc<str>, bool)> = slice
                                .iter()
                                .map(|&(t, p)| (self.arena.name_arc(t), p != NO_TYPE))
                                .collect();
                            stack.push(Frame::BuildEnum {
                                name: self.arena.name_arc(name),
                                tags,
                            });
                            for &(_, p) in slice.iter().rev() {
                                if p != NO_TYPE {
                                    stack.push(Frame::Enter(ResolveSrc::Arena(TypeId(p))));
                                }
                            }
                        }
                        TypeNode::Pipe(e, eff_id) => {
                            let raw = self.collect_raw_effect_row_arena_src(eff_id);
                            let meta = OwnedEffectMeta {
                                io_untagged: raw.io_untagged,
                                io_caps: raw.io_caps,
                                io_origin: raw.io_origin,
                                io_cap_origins: raw.io_cap_origins,
                                io_cap_ops: BTreeMap::new(),
                                io_opaque_caps: BTreeSet::new(),
                                fail_origins: raw.fails.iter().map(|(_, o)| o.clone()).collect(),
                                tail: raw.tail,
                                tail_origin: raw.tail_origin,
                            };
                            stack.push(Frame::BuildPipe(meta));
                            for (src, _) in raw.fails.into_iter().rev() {
                                stack.push(Frame::Enter(src));
                            }
                            stack.push(Frame::Enter(ResolveSrc::Arena(e)));
                        }
                        TypeNode::Fn {
                            start,
                            args_len,
                            eff: eff_id,
                        } => {
                            let raw = self.collect_raw_effect_row_arena_src(eff_id);
                            let (eff_meta, fail_srcs) = if raw.io_untagged
                                || !raw.io_caps.is_empty()
                                || !raw.fails.is_empty()
                                || raw.tail.is_some()
                            {
                                let meta = OwnedEffectMeta {
                                    io_untagged: raw.io_untagged,
                                    io_caps: raw.io_caps,
                                    io_origin: raw.io_origin,
                                    io_cap_origins: raw.io_cap_origins,
                                    io_cap_ops: BTreeMap::new(),
                                    io_opaque_caps: BTreeSet::new(),
                                    fail_origins: raw
                                        .fails
                                        .iter()
                                        .map(|(_, o)| o.clone())
                                        .collect(),
                                    tail: raw.tail,
                                    tail_origin: raw.tail_origin,
                                };
                                (Some(meta), raw.fails)
                            } else {
                                (None, Vec::new())
                            };
                            stack.push(Frame::BuildFn {
                                args_len: args_len as usize,
                                eff_meta,
                            });
                            for (src, _) in fail_srcs.into_iter().rev() {
                                stack.push(Frame::Enter(src));
                            }
                            let slice = self.arena.type_slice(start, args_len + 1);
                            stack.push(Frame::Enter(ResolveSrc::Arena(slice[args_len as usize])));
                            for &a in slice[..args_len as usize].iter().rev() {
                                stack.push(Frame::Enter(ResolveSrc::Arena(a)));
                            }
                        }
                    }
                }
                Frame::BuildList => {
                    let e = results.pop().expect("list elem");
                    results.push(Type::List(Box::new(e)));
                }
                Frame::BuildSet => {
                    let e = results.pop().expect("set elem");
                    results.push(Type::Set(Box::new(e)));
                }
                Frame::BuildOption => {
                    let e = results.pop().expect("option elem");
                    results.push(Type::Option(Box::new(e)));
                }
                Frame::BuildResult => {
                    let err = results.pop().expect("result err");
                    let ok = results.pop().expect("result ok");
                    results.push(Type::Result(Box::new(ok), Box::new(err)));
                }
                Frame::BuildMap => {
                    let v = results.pop().expect("map val");
                    let k = results.pop().expect("map key");
                    results.push(Type::Map(Box::new(k), Box::new(v)));
                }
                Frame::BuildTuple(len) => {
                    let start = results.len() - len;
                    let elems = results.drain(start..).collect();
                    results.push(Type::Tuple(elems));
                }
                Frame::BuildRecord { keys, tail } => {
                    let start = results.len() - keys.len();
                    let mut out = BTreeMap::new();
                    for (k, v) in keys.into_iter().zip(results.drain(start..)) {
                        out.insert(k, v);
                    }
                    results.push(Type::Record(out, tail));
                }
                Frame::BuildEnum { name, tags } => {
                    let payload_count = tags.iter().filter(|(_, has)| *has).count();
                    let start = results.len() - payload_count;
                    let mut payloads = results.drain(start..);
                    let mut out = BTreeMap::new();
                    for (tag, has) in tags {
                        let p = if has {
                            Some(payloads.next().expect("variant payload"))
                        } else {
                            None
                        };
                        out.insert(tag, p);
                    }
                    drop(payloads);
                    results.push(Type::Enum(name, out));
                }
                Frame::BuildPipe(meta) => {
                    let fail_start = results.len() - meta.fail_origins.len();
                    let fail_tys: Vec<Type> = results.drain(fail_start..).collect();
                    let elem = results.pop().expect("pipe elem");
                    let row = dedup_and_sort_owned_effect(meta, fail_tys);
                    results.push(Type::Pipe(Box::new(elem), Box::new(row)));
                }
                Frame::BuildFn { args_len, eff_meta } => {
                    let eff = eff_meta.and_then(|meta| {
                        let fail_start = results.len() - meta.fail_origins.len();
                        let fail_tys: Vec<Type> = results.drain(fail_start..).collect();
                        dedup_and_sort_owned_effect(meta, fail_tys).into_fn_eff()
                    });
                    let ret = results.pop().expect("fn ret");
                    let start = results.len() - args_len;
                    let args = results.drain(start..).collect();
                    results.push(Type::Fn(args, Box::new(ret), eff));
                }
            }
        }

        results.pop().expect("resolve_src result")
    }

    pub(crate) fn resolve_id(&mut self, root: TypeId) -> TypeId {
        let root = self.shallow_id(root);
        match self.arena.node(root) {
            TypeNode::Int
            | TypeNode::Float
            | TypeNode::Bool
            | TypeNode::Text
            | TypeNode::Char
            | TypeNode::Unit
            | TypeNode::Opaque(_)
            | TypeNode::Var(_) => return root,
            TypeNode::Skolem(..) => return root,
            _ => {}
        }
        enum Frame {
            Enter(TypeId),
            BuildList(TypeId),
            BuildSet(TypeId),
            BuildOption(TypeId),
            BuildResult(TypeId),
            BuildMap(TypeId),
            BuildTuple {
                orig: TypeId,
                len: usize,
            },
            BuildRecord {
                orig: TypeId,
                keys: Vec<NameId>,
                tail: Option<u32>,
            },
            BuildEnum {
                orig: TypeId,
                name: NameId,
                tags: Vec<(NameId, bool)>,
            },
            BuildPipe {
                orig: TypeId,
                eff_meta: OwnedEffectMeta,
            },
            BuildFn {
                orig: TypeId,
                args_len: usize,
                eff_meta: Option<OwnedEffectMeta>,
            },
        }

        let mut memo = vec![NO_TYPE; self.arena.nodes.len()];
        let mut stack = vec![Frame::Enter(root)];
        let mut results: Vec<TypeId> = Vec::new();

        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Enter(id) => {
                    let cur = self.shallow_id(id);
                    let idx = cur.0 as usize;
                    if idx < memo.len() && memo[idx] != NO_TYPE {
                        results.push(TypeId(memo[idx]));
                        continue;
                    }
                    match self.arena.node(cur) {
                        TypeNode::Int
                        | TypeNode::Float
                        | TypeNode::Bool
                        | TypeNode::Text
                        | TypeNode::Char
                        | TypeNode::Unit
                        | TypeNode::Bytes
                        | TypeNode::Dyn
                        | TypeNode::Opaque(_)
                        | TypeNode::Var(_) => results.push(cur),
                        TypeNode::Skolem(..) => results.push(cur),
                        TypeNode::List(e) => {
                            stack.push(Frame::BuildList(cur));
                            stack.push(Frame::Enter(e));
                        }
                        TypeNode::Set(e) => {
                            stack.push(Frame::BuildSet(cur));
                            stack.push(Frame::Enter(e));
                        }
                        TypeNode::Option(e) => {
                            stack.push(Frame::BuildOption(cur));
                            stack.push(Frame::Enter(e));
                        }
                        TypeNode::Result(ok, err) => {
                            stack.push(Frame::BuildResult(cur));
                            stack.push(Frame::Enter(err));
                            stack.push(Frame::Enter(ok));
                        }
                        TypeNode::Map(k, v) => {
                            stack.push(Frame::BuildMap(cur));
                            stack.push(Frame::Enter(v));
                            stack.push(Frame::Enter(k));
                        }
                        TypeNode::Tuple { start, len } => {
                            let elems = self.arena.type_slice(start, len).to_vec();
                            stack.push(Frame::BuildTuple {
                                orig: cur,
                                len: elems.len(),
                            });
                            for e in elems.into_iter().rev() {
                                stack.push(Frame::Enter(e));
                            }
                        }
                        TypeNode::Record { .. } => {
                            let (flat_fields, flat_tail) = self.flatten_record_id(cur);
                            let keys: Vec<NameId> = flat_fields.iter().map(|&(k, _)| k).collect();
                            stack.push(Frame::BuildRecord {
                                orig: cur,
                                keys,
                                tail: flat_tail,
                            });
                            for (_, v) in flat_fields.into_iter().rev() {
                                stack.push(Frame::Enter(v));
                            }
                        }
                        TypeNode::Enum { name, start, len } => {
                            let slice = self.arena.variant_slice(start, len);
                            let tags: Vec<(NameId, bool)> =
                                slice.iter().map(|&(t, p)| (t, p != NO_TYPE)).collect();
                            let payloads: Vec<TypeId> = slice
                                .iter()
                                .filter_map(|&(_, p)| (p != NO_TYPE).then_some(TypeId(p)))
                                .collect();
                            stack.push(Frame::BuildEnum {
                                orig: cur,
                                name,
                                tags,
                            });
                            for p in payloads.into_iter().rev() {
                                stack.push(Frame::Enter(p));
                            }
                        }
                        TypeNode::Pipe(e, eff_id) => {
                            let raw = self.collect_raw_effect_row_id(eff_id);
                            let meta = OwnedEffectMeta {
                                io_untagged: raw.io_untagged,
                                io_caps: raw.io_caps,
                                io_origin: raw.io_origin,
                                io_cap_origins: raw.io_cap_origins,
                                io_cap_ops: raw.io_cap_ops,
                                io_opaque_caps: raw.io_opaque_caps,
                                fail_origins: raw.fails.iter().map(|f| f.origin.clone()).collect(),
                                tail: raw.tail,
                                tail_origin: raw.tail_origin,
                            };
                            stack.push(Frame::BuildPipe {
                                orig: cur,
                                eff_meta: meta,
                            });
                            for fe in raw.fails.into_iter().rev() {
                                stack.push(Frame::Enter(fe.ty));
                            }
                            stack.push(Frame::Enter(e));
                        }
                        TypeNode::Fn {
                            start,
                            args_len,
                            eff: eff_id,
                        } => {
                            let slice = self.arena.type_slice(start, args_len + 1).to_vec();
                            let raw = self.collect_raw_effect_row_id(eff_id);
                            let (eff_meta, fail_tys) = if raw.io_untagged
                                || !raw.io_caps.is_empty()
                                || !raw.fails.is_empty()
                                || raw.tail.is_some()
                            {
                                let meta = OwnedEffectMeta {
                                    io_untagged: raw.io_untagged,
                                    io_caps: raw.io_caps,
                                    io_origin: raw.io_origin,
                                    io_cap_origins: raw.io_cap_origins,
                                    io_cap_ops: raw.io_cap_ops,
                                    io_opaque_caps: raw.io_opaque_caps,
                                    fail_origins: raw
                                        .fails
                                        .iter()
                                        .map(|f| f.origin.clone())
                                        .collect(),
                                    tail: raw.tail,
                                    tail_origin: raw.tail_origin,
                                };
                                (Some(meta), raw.fails)
                            } else {
                                (None, Vec::new())
                            };
                            stack.push(Frame::BuildFn {
                                orig: cur,
                                args_len: args_len as usize,
                                eff_meta,
                            });
                            for fe in fail_tys.into_iter().rev() {
                                stack.push(Frame::Enter(fe.ty));
                            }
                            stack.push(Frame::Enter(slice[args_len as usize]));
                            for &a in slice[..args_len as usize].iter().rev() {
                                stack.push(Frame::Enter(a));
                            }
                        }
                    }
                }
                Frame::BuildList(orig) => {
                    let e = results.pop().expect("list elem");
                    let out = self.arena.intern_list(e);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildSet(orig) => {
                    let e = results.pop().expect("set elem");
                    let out = self.arena.intern_set(e);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildOption(orig) => {
                    let e = results.pop().expect("option elem");
                    let out = self.arena.intern_option(e);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildMap(orig) => {
                    let v = results.pop().expect("map val");
                    let k = results.pop().expect("map key");
                    let out = self.arena.intern_map(k, v);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildResult(orig) => {
                    let err = results.pop().expect("result err");
                    let ok = results.pop().expect("result ok");
                    let out = self.arena.intern_result(ok, err);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildTuple { orig, len } => {
                    let start = results.len() - len;
                    let elems: Vec<TypeId> = results.drain(start..).collect();
                    let out = self.arena.intern_tuple(&elems);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildRecord { orig, keys, tail } => {
                    let start = results.len() - keys.len();
                    let pairs: Vec<(NameId, TypeId)> =
                        keys.into_iter().zip(results.drain(start..)).collect();
                    let out = self.arena.intern_record_sorted(&pairs, tail);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildEnum { orig, name, tags } => {
                    let payload_count = tags.iter().filter(|(_, has)| *has).count();
                    let start = results.len() - payload_count;
                    let mut payloads = results.drain(start..);
                    let mut variants = Vec::with_capacity(tags.len());
                    for (tag, has) in tags {
                        let p = if has {
                            payloads.next().expect("variant payload").0
                        } else {
                            NO_TYPE
                        };
                        variants.push((tag, p));
                    }
                    drop(payloads);
                    let out = self.arena.intern_enum_sorted(name, &variants);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildPipe { orig, eff_meta } => {
                    let fail_start = results.len() - eff_meta.fail_origins.len();
                    let fail_tys: Vec<TypeId> = results.drain(fail_start..).collect();
                    let elem = results.pop().expect("pipe elem");
                    let row = dedup_and_sort_arena_effect(&self.arena, eff_meta, fail_tys);
                    let eff_id = self.arena.intern_effect_row(row);
                    let out = self.arena.intern_pipe(elem, eff_id);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
                Frame::BuildFn {
                    orig,
                    args_len,
                    eff_meta,
                } => {
                    let eff_id = if let Some(meta) = eff_meta {
                        let fail_start = results.len() - meta.fail_origins.len();
                        let fail_tys: Vec<TypeId> = results.drain(fail_start..).collect();
                        let row = dedup_and_sort_arena_effect(&self.arena, meta, fail_tys);
                        self.arena.intern_effect_row(row)
                    } else {
                        EffectRowId::PURE
                    };
                    let ret = results.pop().expect("fn ret");
                    let start = results.len() - args_len;
                    let args: Vec<TypeId> = results.drain(start..).collect();
                    let out = self.arena.intern_fn(&args, ret, eff_id);
                    if (orig.0 as usize) < memo.len() {
                        memo[orig.0 as usize] = out.0;
                    }
                    results.push(out);
                }
            }
        }

        results.pop().expect("resolve_id result")
    }

    #[cfg(test)]
    pub(crate) fn flatten_effect_row(&self, row: &EffectRow) -> EffectRow {
        if row.is_pure() {
            return EffectRow::pure();
        }
        let raw = self.collect_raw_effect_row_owned(row);
        let mut out = EffectRow {
            io_untagged: raw.io_untagged,
            io_caps: raw.io_caps,
            io_origin: raw.io_origin,
            io_cap_origins: raw.io_cap_origins,
            fails: Vec::new(),
            tail: raw.tail,
            tail_origin: raw.tail_origin,
        };
        for (src, origin) in raw.fails {
            let resolved = self.resolve_src(src);
            if let Some(existing) = out.fails.iter_mut().find(|e| e.ty == resolved) {
                if existing.origin.is_none() {
                    existing.origin = origin;
                }
            } else {
                out.fails.push(FailEffect {
                    ty: resolved,
                    origin,
                });
            }
        }
        out
    }

    pub(crate) fn flatten_effect_row_id(&mut self, row_id: EffectRowId) -> ArenaEffectRow {
        if row_id == EffectRowId::PURE {
            return ArenaEffectRow::pure();
        }
        let raw = self.collect_raw_effect_row_id(row_id);
        let mut out = ArenaEffectRow {
            io_untagged: raw.io_untagged,
            io_caps: raw.io_caps,
            io_origin: raw.io_origin,
            io_cap_origins: raw.io_cap_origins,
            io_cap_ops: raw.io_cap_ops,
            io_opaque_caps: raw.io_opaque_caps,
            fails: Vec::new(),
            tail: raw.tail,
            tail_origin: raw.tail_origin,
        };
        for fe in raw.fails {
            let resolved = self.resolve_id(fe.ty);
            if let Some(existing) = out
                .fails
                .iter_mut()
                .find(|e| self.arena.types_structurally_eq(e.ty, resolved))
            {
                if existing.origin.is_none() {
                    existing.origin = fe.origin;
                }
            } else {
                out.fails.push(ArenaFailEffect {
                    ty: resolved,
                    origin: fe.origin,
                });
            }
        }
        out
    }

    pub(crate) fn union_effect_rows_id(
        &mut self,
        a: EffectRowId,
        b: EffectRowId,
    ) -> Result<EffectRowId, UnifyError> {
        if a == EffectRowId::PURE && b == EffectRowId::PURE {
            return Ok(EffectRowId::PURE);
        }
        let a = self.flatten_effect_row_id(a);
        let b = self.flatten_effect_row_id(b);
        let mut out = ArenaEffectRow {
            io_untagged: a.io_untagged,
            io_caps: a.io_caps,
            io_origin: a.io_origin,
            io_cap_origins: a.io_cap_origins,
            io_cap_ops: a.io_cap_ops,
            io_opaque_caps: a.io_opaque_caps,
            fails: a.fails,
            tail: None,
            tail_origin: None,
        };
        out.union_concrete_in_place(
            &ArenaEffectRow {
                io_untagged: b.io_untagged,
                io_caps: b.io_caps,
                io_origin: b.io_origin,
                io_cap_origins: b.io_cap_origins,
                io_cap_ops: b.io_cap_ops,
                io_opaque_caps: b.io_opaque_caps,
                fails: b.fails,
                tail: None,
                tail_origin: None,
            },
            &self.arena,
        );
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
                        let open_ra = self.arena.intern_effect_row(ArenaEffectRow::open(ra));
                        self.eff_subst[rb as usize] = Some(open_ra);
                        (Some(ra), a.tail_origin.or(b.tail_origin))
                    }
                    (false, true) => {
                        let open_rb = self.arena.intern_effect_row(ArenaEffectRow::open(rb));
                        self.eff_subst[ra as usize] = Some(open_rb);
                        (Some(rb), b.tail_origin.or(a.tail_origin))
                    }
                    (false, false) => {
                        let shared = self.fresh_effect_var();
                        let open_shared =
                            self.arena.intern_effect_row(ArenaEffectRow::open(shared));
                        self.eff_subst[ra as usize] = Some(open_shared);
                        self.eff_subst[rb as usize] = Some(open_shared);
                        (Some(shared), a.tail_origin.or(b.tail_origin))
                    }
                }
            }
        };
        out.tail = tail;
        out.tail_origin = tail_origin;
        Ok(self.arena.intern_effect_row(out))
    }

    #[cfg(test)]
    pub(crate) fn resolve_effect_row(&self, row: &EffectRow) -> EffectRow {
        if row.is_pure() {
            return EffectRow::pure();
        }
        let mut flat = self.flatten_effect_row(row);
        if flat.fails.len() > 1 {
            let mut keyed: Vec<(String, FailEffect)> = flat
                .fails
                .into_iter()
                .map(|fe| (format_owned_type(&fe.ty), fe))
                .collect();
            heapsort_by(&mut keyed, |a, b| a.0.cmp(&b.0));
            flat.fails = keyed.into_iter().map(|(_, fe)| fe).collect();
        }
        flat
    }

    pub(crate) fn resolve_effect_row_id(&mut self, id: EffectRowId) -> EffectRowId {
        if id == EffectRowId::PURE {
            return EffectRowId::PURE;
        }
        let mut flat = self.flatten_effect_row_id(id);
        if flat.fails.len() > 1 {
            let arena = &self.arena;
            heapsort_by(&mut flat.fails, |a, b| arena.cmp_types_id(a.ty, b.ty));
        }
        self.arena.intern_effect_row(flat)
    }

    pub(crate) fn effect_row_with_origin(
        &mut self,
        id: EffectRowId,
        call: Arc<str>,
        pos: Pos,
    ) -> EffectRowId {
        if id == EffectRowId::PURE {
            return EffectRowId::PURE;
        }
        let row = self.arena.effect_row(id).clone().with_origin(call, pos);
        self.arena.intern_effect_row(row)
    }

    pub(crate) fn occurs_id(&mut self, var: u32, root: TypeId) -> bool {
        let root = self.shallow_id(root);
        match self.arena.node(root) {
            TypeNode::Int
            | TypeNode::Float
            | TypeNode::Bool
            | TypeNode::Text
            | TypeNode::Char
            | TypeNode::Unit
            | TypeNode::Opaque(_) => return false,
            TypeNode::Skolem(..) => return false,
            TypeNode::Var(other) => return other == var,
            _ => {}
        }
        let gen = self.next_seen_gen();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let cur = self.shallow_id(id);
            let idx = cur.0 as usize;
            if idx < self.seen.len() {
                if self.seen[idx] == gen {
                    continue;
                }
                self.seen[idx] = gen;
            }
            match self.arena.node(cur) {
                TypeNode::Var(other) => {
                    if other == var {
                        return true;
                    }
                }
                TypeNode::List(e) | TypeNode::Set(e) | TypeNode::Option(e) => stack.push(e),
                TypeNode::Pipe(e, eff) => {
                    stack.push(e);
                    let raw = self.collect_raw_effect_row_id(eff);
                    for fe in raw.fails {
                        stack.push(fe.ty);
                    }
                }
                TypeNode::Map(k, v) | TypeNode::Result(k, v) => {
                    stack.push(k);
                    stack.push(v);
                }
                TypeNode::Tuple { start, len } => {
                    stack.extend_from_slice(self.arena.type_slice(start, len));
                }
                TypeNode::Record { .. } => {
                    let (flat_fields, flat_tail) = self.flatten_record_id(cur);
                    if flat_tail == Some(var) {
                        return true;
                    }
                    for (_, v) in flat_fields {
                        stack.push(v);
                    }
                }
                TypeNode::Enum { start, len, .. } => {
                    for &(_, p) in self.arena.variant_slice(start, len) {
                        if p != NO_TYPE {
                            stack.push(TypeId(p));
                        }
                    }
                }
                TypeNode::Fn {
                    start,
                    args_len,
                    eff,
                } => {
                    stack.extend_from_slice(self.arena.type_slice(start, args_len + 1));
                    let raw = self.collect_raw_effect_row_id(eff);
                    for fe in raw.fails {
                        stack.push(fe.ty);
                    }
                }
                _ => {}
            }
        }
        false
    }

    #[cfg(test)]
    pub(crate) fn unify(&mut self, a: &Type, b: &Type) -> Result<(), UnifyError> {
        let ia = self.arena.intern_type(a);
        let ib = self.arena.intern_type(b);
        self.unify_id(ia, ib)
    }

    pub(crate) fn unify_id(&mut self, a: TypeId, b: TypeId) -> Result<(), UnifyError> {
        let mut none = crate::budget::CompileBudgetGuard::new(None);
        self.unify_id_with_budget(a, b, &mut none)
    }

    pub(crate) fn unify_id_with_budget(
        &mut self,
        a: TypeId,
        b: TypeId,
        budget: &mut crate::budget::CompileBudgetGuard<'_>,
    ) -> Result<(), UnifyError> {
        if self.arena.exceeds_max_nodes() {
            return Err(UnifyError::TypeBudgetExceeded);
        }
        self.arena
            .charge_budget(budget)
            .map_err(|_| UnifyError::CompileBudgetExceeded)?;
        let a = self.shallow_id(a);
        let b = self.shallow_id(b);
        if a == b {
            return Ok(());
        }
        match (self.arena.node(a), self.arena.node(b)) {
            (
                TypeNode::Var(x),
                TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text
                | TypeNode::Char
                | TypeNode::Unit
                | TypeNode::Opaque(_),
            ) => {
                self.subst[x as usize] = Some(b);
                return Ok(());
            }
            (
                TypeNode::Int
                | TypeNode::Float
                | TypeNode::Bool
                | TypeNode::Text
                | TypeNode::Char
                | TypeNode::Unit
                | TypeNode::Opaque(_),
                TypeNode::Var(x),
            ) => {
                self.subst[x as usize] = Some(a);
                return Ok(());
            }
            (TypeNode::Var(x), TypeNode::Var(y)) => {
                if x != y {
                    self.subst[x as usize] = Some(b);
                }
                return Ok(());
            }
            _ => {}
        }
        self.run_unify_work(vec![UnifyWork::Pair(a, b)], budget)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    #[cfg(test)]
    pub(crate) fn unify_effect_rows(
        &mut self,
        a: &EffectRow,
        b: &EffectRow,
    ) -> Result<(), UnifyError> {
        if a.is_pure() && b.is_pure() {
            return Ok(());
        }
        let ea = self.arena.intern_effect_row_from_owned(a);
        let eb = self.arena.intern_effect_row_from_owned(b);
        let mut none = crate::budget::CompileBudgetGuard::new(None);
        self.run_unify_work(vec![UnifyWork::EffectRows(ea, eb)], &mut none)
    }

    fn run_unify_work(
        &mut self,
        mut work: Vec<UnifyWork>,
        budget: &mut crate::budget::CompileBudgetGuard<'_>,
    ) -> Result<(), UnifyError> {
        while let Some(item) = work.pop() {
            if self.arena.exceeds_max_nodes() {
                return Err(UnifyError::TypeBudgetExceeded);
            }
            self.arena
                .charge_budget(budget)
                .map_err(|_| UnifyError::CompileBudgetExceeded)?;
            match item {
                UnifyWork::Pair(a, b) => {
                    let a = self.shallow_id(a);
                    let b = self.shallow_id(b);
                    if a == b {
                        continue;
                    }
                    match (self.arena.node(a), self.arena.node(b)) {
                        (TypeNode::Var(x), TypeNode::Var(y)) if x == y => {}
                        (TypeNode::Skolem(x, _), TypeNode::Skolem(y, _)) if x == y => {}
                        (TypeNode::Opaque(x), TypeNode::Opaque(y)) if x == y => {}
                        (TypeNode::Var(x), _) => {
                            if self.occurs_id(x, b) {
                                return Err(
                                    if matches!(self.arena.node(b), TypeNode::Record { .. }) {
                                        UnifyError::CyclicRow
                                    } else {
                                        UnifyError::Mismatch
                                    },
                                );
                            }
                            self.subst[x as usize] = Some(b);
                        }
                        (_, TypeNode::Var(x)) => {
                            if self.occurs_id(x, a) {
                                return Err(
                                    if matches!(self.arena.node(a), TypeNode::Record { .. }) {
                                        UnifyError::CyclicRow
                                    } else {
                                        UnifyError::Mismatch
                                    },
                                );
                            }
                            self.subst[x as usize] = Some(a);
                        }
                        (TypeNode::List(x), TypeNode::List(y))
                        | (TypeNode::Set(x), TypeNode::Set(y))
                        | (TypeNode::Option(x), TypeNode::Option(y)) => {
                            work.push(UnifyWork::Pair(x, y));
                        }
                        (TypeNode::Pipe(x, ex), TypeNode::Pipe(y, ey)) => {
                            if ex != EffectRowId::PURE || ey != EffectRowId::PURE {
                                work.push(UnifyWork::EffectRows(ex, ey));
                            }
                            work.push(UnifyWork::Pair(x, y));
                        }
                        (TypeNode::Map(k1, v1), TypeNode::Map(k2, v2))
                        | (TypeNode::Result(k1, v1), TypeNode::Result(k2, v2)) => {
                            work.push(UnifyWork::Pair(v1, v2));
                            work.push(UnifyWork::Pair(k1, k2));
                        }
                        (
                            TypeNode::Tuple { start: s1, len: l1 },
                            TypeNode::Tuple { start: s2, len: l2 },
                        ) => {
                            if l1 != l2 {
                                return Err(UnifyError::Mismatch);
                            }
                            let xs = self.arena.type_slice(s1, l1);
                            let ys = self.arena.type_slice(s2, l2);
                            for (&x, &y) in xs.iter().zip(ys).rev() {
                                work.push(UnifyWork::Pair(x, y));
                            }
                        }
                        (TypeNode::Record { .. }, TypeNode::Record { .. }) => {
                            let (a_fields, a_tail) = self.flatten_record_id(a);
                            let (b_fields, b_tail) = self.flatten_record_id(b);
                            let mut common = Vec::new();
                            let mut only_a = Vec::new();
                            let mut only_b = Vec::new();
                            let (mut i, mut j) = (0usize, 0usize);
                            while i < a_fields.len() && j < b_fields.len() {
                                let (ka, va) = a_fields[i];
                                let (kb, vb) = b_fields[j];
                                if ka == kb {
                                    common.push((va, vb));
                                    i += 1;
                                    j += 1;
                                } else if self.arena.name(ka) < self.arena.name(kb) {
                                    only_a.push((ka, va));
                                    i += 1;
                                } else {
                                    only_b.push((kb, vb));
                                    j += 1;
                                }
                            }
                            only_a.extend_from_slice(&a_fields[i..]);
                            only_b.extend_from_slice(&b_fields[j..]);
                            work.push(UnifyWork::FinishRows {
                                a_fields,
                                a_tail,
                                only_a,
                                b_fields,
                                b_tail,
                                only_b,
                            });
                            for (va, vb) in common.into_iter().rev() {
                                work.push(UnifyWork::Pair(va, vb));
                            }
                        }
                        (
                            TypeNode::Enum {
                                name: n1,
                                start: s1,
                                len: l1,
                            },
                            TypeNode::Enum {
                                name: n2,
                                start: s2,
                                len: l2,
                            },
                        ) => {
                            if n1 != n2 || l1 != l2 {
                                return Err(UnifyError::Mismatch);
                            }
                            let v1 = self.arena.variant_slice(s1, l1);
                            let v2 = self.arena.variant_slice(s2, l2);
                            let mut pairs = Vec::new();
                            for (&(t1, p1), &(t2, p2)) in v1.iter().zip(v2) {
                                if t1 != t2 {
                                    return Err(UnifyError::Mismatch);
                                }
                                match (p1 != NO_TYPE, p2 != NO_TYPE) {
                                    (false, false) => {}
                                    (true, true) => pairs.push((TypeId(p1), TypeId(p2))),
                                    _ => return Err(UnifyError::Mismatch),
                                }
                            }
                            for (x, y) in pairs.into_iter().rev() {
                                work.push(UnifyWork::Pair(x, y));
                            }
                        }
                        (
                            TypeNode::Fn {
                                start: s1,
                                args_len: l1,
                                eff: e1,
                            },
                            TypeNode::Fn {
                                start: s2,
                                args_len: l2,
                                eff: e2,
                            },
                        ) => {
                            if l1 != l2 {
                                return Err(UnifyError::Mismatch);
                            }
                            if e1 != EffectRowId::PURE || e2 != EffectRowId::PURE {
                                work.push(UnifyWork::EffectRows(e1, e2));
                            }
                            let xs = self.arena.type_slice(s1, l1 + 1);
                            let ys = self.arena.type_slice(s2, l2 + 1);
                            work.push(UnifyWork::Pair(xs[l1 as usize], ys[l2 as usize]));
                            for (&x, &y) in xs[..l1 as usize].iter().zip(&ys[..l2 as usize]).rev() {
                                work.push(UnifyWork::Pair(x, y));
                            }
                        }
                        _ => return Err(UnifyError::Mismatch),
                    }
                }
                UnifyWork::FinishRows {
                    a_fields,
                    a_tail,
                    only_a,
                    b_fields,
                    b_tail,
                    only_b,
                } => {
                    let a_bound = a_tail.is_some_and(|r| self.subst[r as usize].is_some());
                    let b_bound = b_tail.is_some_and(|r| self.subst[r as usize].is_some());
                    if a_bound || b_bound {
                        let ra = self.arena.intern_record_sorted(&only_a, a_tail);
                        let rb = self.arena.intern_record_sorted(&only_b, b_tail);
                        work.push(UnifyWork::Pair(ra, rb));
                    } else {
                        self.bind_row_tails_id(
                            &a_fields, a_tail, only_a, &b_fields, b_tail, only_b,
                        )?;
                    }
                }
                UnifyWork::EffectRows(ea, eb) => {
                    if ea == EffectRowId::PURE && eb == EffectRowId::PURE {
                        continue;
                    }
                    let a = self.flatten_effect_row_id(ea);
                    let b = self.flatten_effect_row_id(eb);

                    let only_a_io_untagged = a.io_untagged && !b.io_untagged;
                    let only_b_io_untagged = b.io_untagged && !a.io_untagged;
                    let only_a_caps: BTreeSet<String> =
                        a.io_caps.difference(&b.io_caps).cloned().collect();
                    let only_b_caps: BTreeSet<String> =
                        b.io_caps.difference(&a.io_caps).cloned().collect();
                    let only_a_cap_origins: BTreeMap<String, EffectOrigin> = only_a_caps
                        .iter()
                        .filter_map(|cap| {
                            a.io_cap_origins
                                .get(cap)
                                .or(a.io_origin.as_ref())
                                .map(|o| (cap.clone(), o.clone()))
                        })
                        .collect();
                    let only_b_cap_origins: BTreeMap<String, EffectOrigin> = only_b_caps
                        .iter()
                        .filter_map(|cap| {
                            b.io_cap_origins
                                .get(cap)
                                .or(b.io_origin.as_ref())
                                .map(|o| (cap.clone(), o.clone()))
                        })
                        .collect();

                    let mut matched_b = vec![false; b.fails.len()];
                    let mut only_a_fails = Vec::new();
                    for fa in &a.fails {
                        if let Some((idx, _)) = b.fails.iter().enumerate().find(|(i, fb)| {
                            !matched_b[*i] && self.arena.types_structurally_eq(fb.ty, fa.ty)
                        }) {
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

                    let unify_single_fail = if only_a_fails.len() == 1
                        && only_b_fails.len() == 1
                        && (matches!(self.arena.node(only_a_fails[0].ty), TypeNode::Var(_))
                            || matches!(self.arena.node(only_b_fails[0].ty), TypeNode::Var(_)))
                    {
                        let pair = (only_a_fails[0].ty, only_b_fails[0].ty);
                        only_a_fails.clear();
                        only_b_fails.clear();
                        Some(pair)
                    } else {
                        None
                    };

                    let only_a_cap_ops: BTreeMap<String, BTreeSet<String>> = only_a_caps
                        .iter()
                        .filter_map(|cap| {
                            a.io_cap_ops.get(cap).map(|ops| (cap.clone(), ops.clone()))
                        })
                        .collect();
                    let only_b_cap_ops: BTreeMap<String, BTreeSet<String>> = only_b_caps
                        .iter()
                        .filter_map(|cap| {
                            b.io_cap_ops.get(cap).map(|ops| (cap.clone(), ops.clone()))
                        })
                        .collect();
                    let only_a_opaque_caps: BTreeSet<String> = only_a_caps
                        .intersection(&a.io_opaque_caps)
                        .cloned()
                        .collect();
                    let only_b_opaque_caps: BTreeSet<String> = only_b_caps
                        .intersection(&b.io_opaque_caps)
                        .cloned()
                        .collect();

                    let only_a = ArenaEffectRow {
                        io_untagged: only_a_io_untagged,
                        io_origin: if only_a_io_untagged || !only_a_caps.is_empty() {
                            a.io_origin
                        } else {
                            None
                        },
                        io_caps: only_a_caps,
                        io_cap_origins: only_a_cap_origins,
                        io_cap_ops: only_a_cap_ops,
                        io_opaque_caps: only_a_opaque_caps,
                        fails: only_a_fails,
                        tail: None,
                        tail_origin: None,
                    };
                    let only_b = ArenaEffectRow {
                        io_untagged: only_b_io_untagged,
                        io_origin: if only_b_io_untagged || !only_b_caps.is_empty() {
                            b.io_origin
                        } else {
                            None
                        },
                        io_caps: only_b_caps,
                        io_cap_origins: only_b_cap_origins,
                        io_cap_ops: only_b_cap_ops,
                        io_opaque_caps: only_b_opaque_caps,
                        fails: only_b_fails,
                        tail: None,
                        tail_origin: None,
                    };

                    if let Some((fa, fb)) = unify_single_fail {
                        work.push(UnifyWork::FinishEffectRows {
                            a_tail: a.tail,
                            a_tail_origin: a.tail_origin,
                            b_tail: b.tail,
                            b_tail_origin: b.tail_origin,
                            only_a: Box::new(only_a),
                            only_b: Box::new(only_b),
                        });
                        work.push(UnifyWork::Pair(fa, fb));
                    } else {
                        self.finish_effect_rows(
                            a.tail,
                            a.tail_origin,
                            b.tail,
                            b.tail_origin,
                            only_a,
                            only_b,
                        )?;
                    }
                }
                UnifyWork::FinishEffectRows {
                    a_tail,
                    a_tail_origin,
                    b_tail,
                    b_tail_origin,
                    only_a,
                    only_b,
                } => {
                    self.finish_effect_rows(
                        a_tail,
                        a_tail_origin,
                        b_tail,
                        b_tail_origin,
                        *only_a,
                        *only_b,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn first_effect_of_arena(&mut self, row: &ArenaEffectRow) -> (String, Option<EffectOrigin>) {
        if row.io_untagged {
            ("io".to_string(), row.io_origin.clone())
        } else if let Some(cap) = row.io_caps.iter().next() {
            (
                cap.clone(),
                row.io_cap_origins
                    .get(cap)
                    .cloned()
                    .or_else(|| row.io_origin.clone()),
            )
        } else if let Some(fe) = row.fails.first() {
            let resolved = self.resolve_id(fe.ty);
            (
                format!("fail {}", self.arena.render_type_for_diagnostic(resolved)),
                fe.origin.clone(),
            )
        } else {
            ("effect".to_string(), None)
        }
    }

    fn finish_effect_rows(
        &mut self,
        a_tail: Option<u32>,
        a_tail_origin: Option<EffectOrigin>,
        b_tail: Option<u32>,
        b_tail_origin: Option<EffectOrigin>,
        only_a: ArenaEffectRow,
        only_b: ArenaEffectRow,
    ) -> Result<(), UnifyError> {
        match (a_tail, b_tail) {
            (None, None) => {
                if !only_a.is_pure() {
                    let (effect, origin) = self.first_effect_of_arena(&only_a);
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                if !only_b.is_pure() {
                    let (effect, origin) = self.first_effect_of_arena(&only_b);
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                Ok(())
            }
            (Some(ra), None) => {
                if !only_a.is_pure() {
                    let (effect, origin) = self.first_effect_of_arena(&only_a);
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                if self.is_rigid_effect_row(ra) {
                    let (effect, origin) = if !only_b.is_pure() {
                        self.first_effect_of_arena(&only_b)
                    } else {
                        (self.rigid_effect_row_name(ra), a_tail_origin)
                    };
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                let bound = self.arena.intern_effect_row(only_b);
                self.eff_subst[ra as usize] = Some(bound);
                Ok(())
            }
            (None, Some(rb)) => {
                if !only_b.is_pure() {
                    let (effect, origin) = self.first_effect_of_arena(&only_b);
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                if self.is_rigid_effect_row(rb) {
                    let (effect, origin) = if !only_a.is_pure() {
                        self.first_effect_of_arena(&only_a)
                    } else {
                        (self.rigid_effect_row_name(rb), b_tail_origin)
                    };
                    return Err(UnifyError::EffectMismatch { effect, origin });
                }
                let bound = self.arena.intern_effect_row(only_a);
                self.eff_subst[rb as usize] = Some(bound);
                Ok(())
            }
            (Some(ra), Some(rb)) if ra == rb => {
                if !only_a.is_pure() || !only_b.is_pure() {
                    if self.is_rigid_effect_row(ra) {
                        let (effect, origin) = if !only_a.is_pure() {
                            self.first_effect_of_arena(&only_a)
                        } else {
                            self.first_effect_of_arena(&only_b)
                        };
                        return Err(UnifyError::EffectMismatch { effect, origin });
                    }
                    let rest = self.fresh_effect_var();
                    let mut bound = only_a;
                    bound.union_concrete_in_place(&only_b, &self.arena);
                    bound.tail = Some(rest);
                    let bound_id = self.arena.intern_effect_row(bound);
                    self.eff_subst[ra as usize] = Some(bound_id);
                }
                Ok(())
            }
            (Some(ra), Some(rb)) => {
                match (self.is_rigid_effect_row(ra), self.is_rigid_effect_row(rb)) {
                    (true, true) => {
                        let (effect, origin) = if !only_a.is_pure() {
                            self.first_effect_of_arena(&only_a)
                        } else if !only_b.is_pure() {
                            self.first_effect_of_arena(&only_b)
                        } else {
                            (
                                self.rigid_effect_row_name(rb),
                                b_tail_origin.or(a_tail_origin),
                            )
                        };
                        return Err(UnifyError::EffectMismatch { effect, origin });
                    }
                    (true, false) => {
                        if !only_b.is_pure() {
                            let (effect, origin) = self.first_effect_of_arena(&only_b);
                            return Err(UnifyError::EffectMismatch { effect, origin });
                        }
                        let mut bound = only_a;
                        bound.tail = Some(ra);
                        let bound_id = self.arena.intern_effect_row(bound);
                        self.eff_subst[rb as usize] = Some(bound_id);
                        return Ok(());
                    }
                    (false, true) => {
                        if !only_a.is_pure() {
                            let (effect, origin) = self.first_effect_of_arena(&only_a);
                            return Err(UnifyError::EffectMismatch { effect, origin });
                        }
                        let mut bound = only_b;
                        bound.tail = Some(rb);
                        let bound_id = self.arena.intern_effect_row(bound);
                        self.eff_subst[ra as usize] = Some(bound_id);
                        return Ok(());
                    }
                    (false, false) => {}
                }
                if only_a.is_pure() && only_b.is_pure() {
                    let open_rb = self.arena.intern_effect_row(ArenaEffectRow::open(rb));
                    self.eff_subst[ra as usize] = Some(open_rb);
                } else if only_a.is_pure() {
                    let mut bound = only_b;
                    bound.tail = Some(rb);
                    let bound_id = self.arena.intern_effect_row(bound);
                    self.eff_subst[ra as usize] = Some(bound_id);
                } else if only_b.is_pure() {
                    let mut bound = only_a;
                    bound.tail = Some(ra);
                    let bound_id = self.arena.intern_effect_row(bound);
                    self.eff_subst[rb as usize] = Some(bound_id);
                } else {
                    let rest = self.fresh_effect_var();
                    let mut ba = only_b;
                    ba.tail = Some(rest);
                    let mut bb = only_a;
                    bb.tail = Some(rest);
                    let ba_id = self.arena.intern_effect_row(ba);
                    let bb_id = self.arena.intern_effect_row(bb);
                    self.eff_subst[ra as usize] = Some(ba_id);
                    self.eff_subst[rb as usize] = Some(bb_id);
                }
                Ok(())
            }
        }
    }

    pub(crate) fn check_effect_subset_id(
        &mut self,
        found_id: EffectRowId,
        allowed_id: EffectRowId,
    ) -> Result<(), UnifyError> {
        if found_id == EffectRowId::PURE {
            return Ok(());
        }
        let found = self.flatten_effect_row_id(found_id);
        let allowed = self.flatten_effect_row_id(allowed_id);
        if !allowed.io_untagged {
            if found.io_untagged {
                return Err(UnifyError::EffectMismatch {
                    effect: "io".to_string(),
                    origin: found.io_origin,
                });
            }
            for cap in &found.io_caps {
                if !allowed.io_caps.contains(cap) {
                    return Err(UnifyError::EffectMismatch {
                        effect: cap.clone(),
                        origin: found
                            .io_cap_origins
                            .get(cap)
                            .cloned()
                            .or_else(|| found.io_origin.clone()),
                    });
                }
            }
        }
        for ff in &found.fails {
            if allowed
                .fails
                .iter()
                .any(|af| self.arena.types_structurally_eq(af.ty, ff.ty))
            {
                continue;
            }
            if matches!(self.arena.node(ff.ty), TypeNode::Var(_)) && allowed.fails.len() == 1 {
                self.unify_id(ff.ty, allowed.fails[0].ty)?;
                continue;
            }
            let resolved = self.resolve_id(ff.ty);
            return Err(UnifyError::EffectMismatch {
                effect: format!("fail {}", self.arena.render_type_for_diagnostic(resolved)),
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
                let open_ra = self.arena.intern_effect_row(ArenaEffectRow::open(ra));
                self.eff_subst[rf as usize] = Some(open_ra);
                Ok(())
            }
            (Some(rf), None) => {
                if self.is_rigid_effect_row(rf) {
                    return Err(UnifyError::EffectMismatch {
                        effect: self.rigid_effect_row_name(rf),
                        origin: found.tail_origin,
                    });
                }
                self.eff_subst[rf as usize] = Some(EffectRowId::PURE);
                Ok(())
            }
        }
    }

    fn resolved_record_type(&mut self, fields: &[(NameId, TypeId)], tail: Option<u32>) -> String {
        let rec = self.arena.intern_record_sorted(fields, tail);
        let resolved = self.resolve_id(rec);
        self.arena.render_type_for_diagnostic(resolved)
    }

    fn bind_row_tails_id(
        &mut self,
        a_fields: &[(NameId, TypeId)],
        a_tail: Option<u32>,
        only_a: Vec<(NameId, TypeId)>,
        b_fields: &[(NameId, TypeId)],
        b_tail: Option<u32>,
        only_b: Vec<(NameId, TypeId)>,
    ) -> Result<(), UnifyError> {
        match (a_tail, b_tail) {
            (None, None) => {
                if let Some(&(field, _)) = only_a.first() {
                    return Err(UnifyError::MissingField {
                        field: self.arena.name_arc(field),
                        record: self.resolved_record_type(b_fields, None),
                    });
                }
                if let Some(&(field, _)) = only_b.first() {
                    return Err(UnifyError::MissingField {
                        field: self.arena.name_arc(field),
                        record: self.resolved_record_type(a_fields, None),
                    });
                }
                Ok(())
            }
            (Some(ra), None) => {
                if let Some(&(field, _)) = only_a.first() {
                    return Err(UnifyError::MissingField {
                        field: self.arena.name_arc(field),
                        record: self.resolved_record_type(b_fields, None),
                    });
                }
                if self.is_rigid_row(ra) {
                    return Err(UnifyError::Mismatch);
                }
                if only_b.iter().any(|&(_, v)| self.occurs_id(ra, v)) {
                    return Err(UnifyError::CyclicRow);
                }
                let bound = self.arena.intern_record_sorted(&only_b, None);
                self.subst[ra as usize] = Some(bound);
                Ok(())
            }
            (None, Some(rb)) => {
                if let Some(&(field, _)) = only_b.first() {
                    return Err(UnifyError::MissingField {
                        field: self.arena.name_arc(field),
                        record: self.resolved_record_type(a_fields, None),
                    });
                }
                if self.is_rigid_row(rb) {
                    return Err(UnifyError::Mismatch);
                }
                if only_a.iter().any(|&(_, v)| self.occurs_id(rb, v)) {
                    return Err(UnifyError::CyclicRow);
                }
                let bound = self.arena.intern_record_sorted(&only_a, None);
                self.subst[rb as usize] = Some(bound);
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
                        if let Some(&(field, _)) = only_b.first() {
                            return Err(UnifyError::MissingField {
                                field: self.arena.name_arc(field),
                                record: self.resolved_record_type(a_fields, Some(ra)),
                            });
                        }
                        if only_a.iter().any(|&(_, v)| self.occurs_id(rb, v)) {
                            return Err(UnifyError::CyclicRow);
                        }
                        let bound = if only_a.is_empty() {
                            self.arena.intern_var(ra)
                        } else {
                            self.arena.intern_record_sorted(&only_a, Some(ra))
                        };
                        self.subst[rb as usize] = Some(bound);
                        return Ok(());
                    }
                    (false, true) => {
                        if let Some(&(field, _)) = only_a.first() {
                            return Err(UnifyError::MissingField {
                                field: self.arena.name_arc(field),
                                record: self.resolved_record_type(b_fields, Some(rb)),
                            });
                        }
                        if only_b.iter().any(|&(_, v)| self.occurs_id(ra, v)) {
                            return Err(UnifyError::CyclicRow);
                        }
                        let bound = if only_b.is_empty() {
                            self.arena.intern_var(rb)
                        } else {
                            self.arena.intern_record_sorted(&only_b, Some(rb))
                        };
                        self.subst[ra as usize] = Some(bound);
                        return Ok(());
                    }
                    (false, false) => {}
                }
                if only_b.iter().any(|&(_, v)| self.occurs_id(ra, v))
                    || only_a.iter().any(|&(_, v)| self.occurs_id(rb, v))
                {
                    return Err(UnifyError::CyclicRow);
                }
                if only_a.is_empty() && only_b.is_empty() {
                    let bound = self.arena.intern_var(rb);
                    self.subst[ra as usize] = Some(bound);
                } else if only_a.is_empty() {
                    let bound = self.arena.intern_record_sorted(&only_b, Some(rb));
                    self.subst[ra as usize] = Some(bound);
                } else if only_b.is_empty() {
                    let bound = self.arena.intern_record_sorted(&only_a, Some(ra));
                    self.subst[rb as usize] = Some(bound);
                } else {
                    let rest = self.fresh_var();
                    let ba = self.arena.intern_record_sorted(&only_b, Some(rest));
                    let bb = self.arena.intern_record_sorted(&only_a, Some(rest));
                    self.subst[ra as usize] = Some(ba);
                    self.subst[rb as usize] = Some(bb);
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
fn dedup_and_sort_owned_effect(meta: OwnedEffectMeta, fail_tys: Vec<Type>) -> EffectRow {
    let mut fails: Vec<FailEffect> = Vec::new();
    for (ty, origin) in fail_tys.into_iter().zip(meta.fail_origins) {
        if let Some(existing) = fails.iter_mut().find(|e| e.ty == ty) {
            if existing.origin.is_none() {
                existing.origin = origin;
            }
        } else {
            fails.push(FailEffect { ty, origin });
        }
    }
    if fails.len() > 1 {
        let mut keyed: Vec<(String, FailEffect)> = fails
            .into_iter()
            .map(|fe| (format_owned_type(&fe.ty), fe))
            .collect();
        heapsort_by(&mut keyed, |a, b| a.0.cmp(&b.0));
        fails = keyed.into_iter().map(|(_, fe)| fe).collect();
    }
    EffectRow {
        io_untagged: meta.io_untagged,
        io_caps: meta.io_caps,
        io_origin: meta.io_origin,
        io_cap_origins: meta.io_cap_origins,
        fails,
        tail: meta.tail,
        tail_origin: meta.tail_origin,
    }
}

fn dedup_and_sort_arena_effect(
    arena: &TypeArena,
    meta: OwnedEffectMeta,
    fail_tys: Vec<TypeId>,
) -> ArenaEffectRow {
    let mut fails: Vec<ArenaFailEffect> = Vec::new();
    for (ty, origin) in fail_tys.into_iter().zip(meta.fail_origins) {
        if let Some(existing) = fails
            .iter_mut()
            .find(|e| arena.types_structurally_eq(e.ty, ty))
        {
            if existing.origin.is_none() {
                existing.origin = origin;
            }
        } else {
            fails.push(ArenaFailEffect { ty, origin });
        }
    }
    if fails.len() > 1 {
        heapsort_by(&mut fails, |a, b| arena.cmp_types_id(a.ty, b.ty));
    }
    ArenaEffectRow {
        io_untagged: meta.io_untagged,
        io_caps: meta.io_caps,
        io_origin: meta.io_origin,
        io_cap_origins: meta.io_cap_origins,
        io_cap_ops: meta.io_cap_ops,
        io_opaque_caps: meta.io_opaque_caps,
        fails,
        tail: meta.tail,
        tail_origin: meta.tail_origin,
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
                record: missing.to_string(),
            })
        );
        assert_eq!(
            inf.unify(&missing, &a),
            Err(UnifyError::MissingField {
                field: Arc::from("age"),
                record: missing.to_string(),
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
                record: lacking.to_string(),
            })
        );
        assert_eq!(
            inf2.unify(&lacking, &open2),
            Err(UnifyError::MissingField {
                field: Arc::from("age"),
                record: lacking.to_string(),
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
