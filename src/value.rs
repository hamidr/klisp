use crate::builtins::Builtin;
use crate::dyn_val::DynVal;
use crate::traverse::{DropDrain, Event, Traversal};
use imbl::{OrdMap, OrdSet};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::fmt;
use std::sync::Arc;

mod render;

/// Payload of a host-registered bytes-backed [`Value::Opaque`] or [`Key::Opaque`].
///
/// Boxed behind `Arc<OpaqueVal>` so cloning is O(1) and immutable bytes can be
/// shared across values, map keys, and set elements without copying.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OpaqueVal {
    tag: Arc<str>,
    bytes: Arc<[u8]>,
}

impl OpaqueVal {
    /// Builds an opaque payload with the given nominal type tag and canonical bytes.
    pub fn new(tag: impl Into<Arc<str>>, bytes: impl Into<Arc<[u8]>>) -> Self {
        OpaqueVal {
            tag: tag.into(),
            bytes: bytes.into(),
        }
    }

    /// The nominal host type name for this opaque value.
    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// The canonical byte representation of this opaque value.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        std::mem::size_of::<OpaqueVal>()
            .saturating_add(self.tag.len())
            .saturating_add(self.bytes.len())
    }
}

/// Payload of a nominal [`Key::Variant`] (`Enum/Variant` or `(Enum/Variant payload)`).
///
/// Boxed behind `Arc<VariantKey>` inside [`Key`] so every `Key` stays compact
/// and cloning a variant key is a single atomic reference-count bump.
#[derive(Clone)]
pub struct VariantKey {
    pub enum_name: Arc<str>,
    pub tag: Arc<str>,
    pub ordinal: u32,
    pub payload: Option<Key>,
}

impl VariantKey {
    /// Builds a variant key with the given declaration `ordinal`.
    pub fn with_ordinal(
        enum_name: impl Into<Arc<str>>,
        tag: impl Into<Arc<str>>,
        ordinal: u32,
        payload: Option<Key>,
    ) -> Self {
        VariantKey {
            enum_name: enum_name.into(),
            tag: tag.into(),
            ordinal,
            payload,
        }
    }
}

impl PartialEq for VariantKey {
    fn eq(&self, other: &VariantKey) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for VariantKey {}

impl PartialOrd for VariantKey {
    fn partial_cmp(&self, other: &VariantKey) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for VariantKey {
    fn cmp(&self, other: &VariantKey) -> Ordering {
        let ord = self
            .enum_name
            .cmp(&other.enum_name)
            .then_with(|| self.ordinal.cmp(&other.ordinal))
            .then_with(|| self.tag.cmp(&other.tag));
        if ord != Ordering::Equal {
            return ord;
        }
        match (&self.payload, &other.payload) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(a), Some(b)) => a.cmp(b),
        }
    }
}

/// Scalar or nominal key value suitable for use as a map key or set member.
#[derive(Clone)]
pub enum Key {
    Int(i64),
    Bool(bool),
    Char(char),
    Text(Arc<str>),
    Bytes(Arc<[u8]>),
    Opaque(Arc<OpaqueVal>),
    Variant(Arc<VariantKey>),
}

thread_local! {
    static KEY_DRAIN: DropDrain<Key> = const { DropDrain::new() };
}

impl Drop for Key {
    #[inline]
    fn drop(&mut self) {
        if let Key::Variant(variant) = self {
            if Arc::strong_count(variant) == 1 {
                self.release_variant_child();
            }
        }
    }
}

impl Key {
    /// Builds a nominal variant key with ordinal `0`.
    pub fn variant(
        enum_name: impl Into<Arc<str>>,
        tag: impl Into<Arc<str>>,
        payload: Option<Key>,
    ) -> Key {
        Key::variant_with_ordinal(enum_name, tag, 0, payload)
    }

    /// Builds a nominal variant key with an explicit declaration `ordinal`.
    pub fn variant_with_ordinal(
        enum_name: impl Into<Arc<str>>,
        tag: impl Into<Arc<str>>,
        ordinal: u32,
        payload: Option<Key>,
    ) -> Key {
        Key::Variant(Arc::new(VariantKey::with_ordinal(
            enum_name, tag, ordinal, payload,
        )))
    }

    #[inline]
    fn discriminant(&self) -> u8 {
        match self {
            Key::Int(_) => 0,
            Key::Bool(_) => 1,
            Key::Char(_) => 2,
            Key::Text(_) => 3,
            Key::Bytes(_) => 4,
            Key::Opaque(_) => 5,
            Key::Variant(_) => 6,
        }
    }

    #[cold]
    #[inline(never)]
    fn release_variant_child(&mut self) {
        let Some(child) = self.take_variant_child() else {
            return;
        };
        let mut child = Some(child);
        let _ = KEY_DRAIN.try_with(|drain| {
            if let Some(child) = child.take() {
                drain.free(child);
            }
        });
        if let Some(mut cur) = child {
            while let Some(next) = cur.take_variant_child() {
                cur = next;
            }
        }
    }

    fn take_variant_child(&mut self) -> Option<Key> {
        let Key::Variant(variant) = self else {
            return None;
        };
        Arc::get_mut(variant)
            .and_then(|vk| vk.payload.take())
            .filter(|child| matches!(child, Key::Variant(_)))
    }

    /// Converts this key into the corresponding runtime [`Value`].
    pub fn to_value(&self) -> Value {
        match self {
            Key::Int(n) => Value::Int(*n),
            Key::Bool(b) => Value::Bool(*b),
            Key::Char(c) => Value::Char(*c),
            Key::Text(s) => Value::Text(s.clone()),
            Key::Bytes(b) => Value::Bytes(Arc::clone(b)),
            Key::Opaque(o) => Value::Opaque(Arc::clone(o)),
            Key::Variant(_) => self.to_value_variant(),
        }
    }

    #[inline(never)]
    fn to_value_variant(&self) -> Value {
        let mut frames: Vec<(&Arc<str>, &Arc<str>, u32)> = Vec::new();
        let mut cur = self;
        let mut acc: Option<Value> = loop {
            match cur {
                Key::Variant(v) => {
                    frames.push((&v.enum_name, &v.tag, v.ordinal));
                    match &v.payload {
                        Some(next) => cur = next,
                        None => break None,
                    }
                }
                Key::Int(n) => break Some(Value::Int(*n)),
                Key::Bool(b) => break Some(Value::Bool(*b)),
                Key::Char(c) => break Some(Value::Char(*c)),
                Key::Text(s) => break Some(Value::Text(s.clone())),
                Key::Bytes(b) => break Some(Value::Bytes(Arc::clone(b))),
                Key::Opaque(o) => break Some(Value::Opaque(Arc::clone(o))),
            }
        };
        while let Some((enum_name, tag, ordinal)) = frames.pop() {
            acc = Some(Value::variant_with_ordinal(
                Arc::clone(enum_name),
                Arc::clone(tag),
                ordinal,
                acc,
            ));
        }
        acc.expect("at least one variant frame")
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        let mut total = 0usize;
        let mut cur = self;
        loop {
            match cur {
                Key::Text(s) => return total.saturating_add(s.len()),
                Key::Bytes(b) => return total.saturating_add(b.len()),
                Key::Opaque(o) => return total.saturating_add(o.heap_bytes()),
                Key::Variant(v) => {
                    total = total
                        .saturating_add(std::mem::size_of::<VariantKey>())
                        .saturating_add(v.enum_name.len())
                        .saturating_add(v.tag.len());
                    match &v.payload {
                        Some(next) => cur = next,
                        None => return total,
                    }
                }
                _ => return total,
            }
        }
    }
}

impl PartialEq for Key {
    #[inline]
    fn eq(&self, other: &Key) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Key {}

impl PartialOrd for Key {
    #[inline]
    fn partial_cmp(&self, other: &Key) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Key {
    #[inline]
    fn cmp(&self, other: &Key) -> Ordering {
        let mut a = self;
        let mut b = other;
        loop {
            match (a, b) {
                (Key::Int(x), Key::Int(y)) => return x.cmp(y),
                (Key::Bool(x), Key::Bool(y)) => return x.cmp(y),
                (Key::Char(x), Key::Char(y)) => return x.cmp(y),
                (Key::Text(x), Key::Text(y)) => return x.cmp(y),
                (Key::Bytes(x), Key::Bytes(y)) => return x.cmp(y),
                (Key::Opaque(x), Key::Opaque(y)) => return x.cmp(y),
                (Key::Variant(x), Key::Variant(y)) => {
                    if Arc::ptr_eq(x, y) {
                        return Ordering::Equal;
                    }
                    let ord = x
                        .enum_name
                        .cmp(&y.enum_name)
                        .then_with(|| x.ordinal.cmp(&y.ordinal))
                        .then_with(|| x.tag.cmp(&y.tag));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    match (&x.payload, &y.payload) {
                        (None, None) => return Ordering::Equal,
                        (None, Some(_)) => return Ordering::Less,
                        (Some(_), None) => return Ordering::Greater,
                        (Some(pa), Some(pb)) => {
                            a = pa;
                            b = pb;
                        }
                    }
                }
                _ => return a.discriminant().cmp(&b.discriminant()),
            }
        }
    }
}

#[derive(Clone)]
struct RecordInner {
    keys: Arc<[Arc<str>]>,
    vals: Box<[Value]>,
}

/// An immutable, shape-backed structural record with deterministic sorted field names.
///
/// Cloning is `O(1)` via a single `Arc`; records built from the same literal shape
/// share their sorted key array.
#[derive(Clone)]
pub struct RecordVal(Arc<RecordInner>);

/// Iterator over sorted `(&Arc<str>, &Value)` field pairs in a [`RecordVal`].
#[derive(Clone)]
pub struct RecordIter<'a>(
    std::iter::Zip<std::slice::Iter<'a, Arc<str>>, std::slice::Iter<'a, Value>>,
);

impl<'a> Iterator for RecordIter<'a> {
    type Item = (&'a Arc<str>, &'a Value);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next()
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl ExactSizeIterator for RecordIter<'_> {
    #[inline]
    fn len(&self) -> usize {
        self.0.len()
    }
}

impl DoubleEndedIterator for RecordIter<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back()
    }
}

impl RecordVal {
    pub fn empty() -> Self {
        static EMPTY: std::sync::OnceLock<Arc<RecordInner>> = std::sync::OnceLock::new();
        RecordVal(Arc::clone(EMPTY.get_or_init(|| {
            Arc::new(RecordInner {
                keys: Arc::from([]),
                vals: Box::new([]),
            })
        })))
    }

    pub fn from_btree_map(map: BTreeMap<Arc<str>, Value>) -> Self {
        if map.is_empty() {
            return Self::empty();
        }
        let mut keys = Vec::with_capacity(map.len());
        let mut vals = Vec::with_capacity(map.len());
        for (k, v) in map {
            keys.push(k);
            vals.push(v);
        }
        Self::from_sorted_parts(Arc::from(keys), vals.into_boxed_slice())
    }

    pub fn to_btree_map(&self) -> BTreeMap<Arc<str>, Value> {
        self.iter()
            .map(|(k, v)| (Arc::clone(k), v.clone()))
            .collect()
    }

    #[inline]
    pub(crate) fn from_sorted_parts(keys: Arc<[Arc<str>]>, vals: Box<[Value]>) -> Self {
        debug_assert_eq!(keys.len(), vals.len());
        if keys.is_empty() {
            return Self::empty();
        }
        RecordVal(Arc::new(RecordInner { keys, vals }))
    }

    pub(crate) fn from_pairs(pairs: impl IntoIterator<Item = (Arc<str>, Value)>) -> Self {
        let mut map = BTreeMap::new();
        for (k, v) in pairs {
            map.insert(k, v);
        }
        Self::from_btree_map(map)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.0.keys.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.keys.is_empty()
    }

    #[inline]
    pub fn index_of(&self, key: &str) -> Option<usize> {
        let keys = &self.0.keys;
        if keys.len() <= 8 {
            keys.iter().position(|k| k.as_ref() == key)
        } else {
            keys.binary_search_by(|k| k.as_ref().cmp(key)).ok()
        }
    }

    #[inline]
    pub(crate) fn index_of_arc(&self, key: &Arc<str>) -> Option<usize> {
        let keys = &self.0.keys;
        if keys.len() <= 8 {
            keys.iter()
                .position(|k| Arc::ptr_eq(k, key) || k.as_ref() == key.as_ref())
        } else {
            keys.binary_search_by(|k| {
                if Arc::ptr_eq(k, key) {
                    Ordering::Equal
                } else {
                    k.as_ref().cmp(key.as_ref())
                }
            })
            .ok()
        }
    }

    #[inline]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.index_of(key).map(|idx| &self.0.vals[idx])
    }

    #[inline]
    pub(crate) fn get_arc(&self, key: &Arc<str>) -> Option<&Value> {
        self.index_of_arc(key).map(|idx| &self.0.vals[idx])
    }

    #[inline]
    pub fn contains_key(&self, key: &str) -> bool {
        self.index_of(key).is_some()
    }

    #[inline]
    pub fn keys(&self) -> std::slice::Iter<'_, Arc<str>> {
        self.0.keys.iter()
    }

    #[inline]
    pub fn values(&self) -> std::slice::Iter<'_, Value> {
        self.0.vals.iter()
    }

    #[inline]
    pub fn iter(&self) -> RecordIter<'_> {
        RecordIter(self.0.keys.iter().zip(self.0.vals.iter()))
    }

    #[inline]
    pub fn strong_count(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    #[inline]
    pub fn is_unique(&self) -> bool {
        Arc::strong_count(&self.0) == 1
    }

    #[inline]
    pub fn shares_shape(&self, other: &RecordVal) -> bool {
        Arc::ptr_eq(&self.0.keys, &other.0.keys)
    }

    #[inline]
    pub(crate) fn set_field(&mut self, key: &Arc<str>, val: Value) -> bool {
        let Some(idx) = self.index_of_arc(key) else {
            return false;
        };
        Arc::make_mut(&mut self.0).vals[idx] = val;
        true
    }

    fn take_unique_values(&mut self) -> Option<Orphans> {
        let inner = Arc::get_mut(&mut self.0)?;
        let mut owned = Vec::new();
        for item in inner.vals.iter_mut() {
            if !item.holds_no_values() {
                owned.push(std::mem::replace(item, Value::Unit));
            }
        }
        (!owned.is_empty()).then_some(Orphans::Values(owned))
    }
}

impl std::ops::Index<&str> for RecordVal {
    type Output = Value;

    #[inline]
    fn index(&self, key: &str) -> &Value {
        self.get(key).expect("record field present")
    }
}

impl std::ops::Index<&Arc<str>> for RecordVal {
    type Output = Value;

    #[inline]
    fn index(&self, key: &Arc<str>) -> &Value {
        self.get_arc(key).expect("record field present")
    }
}

impl PartialEq for RecordVal {
    fn eq(&self, other: &Self) -> bool {
        (Arc::ptr_eq(&self.0.keys, &other.0.keys) || self.0.keys == other.0.keys)
            && self.0.vals == other.0.vals
    }
}

impl fmt::Debug for RecordVal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// An immutable, slice-backed list value supporting `O(1)` [`ListVal::tail`].
#[derive(Clone)]
pub struct ListVal {
    buf: Arc<Vec<Value>>,
    off: usize,
}

impl ListVal {
    pub fn new(items: Vec<Value>) -> Self {
        ListVal {
            buf: Arc::new(items),
            off: 0,
        }
    }

    pub fn as_slice(&self) -> &[Value] {
        &self.buf[self.off..]
    }

    pub fn len(&self) -> usize {
        self.buf.len() - self.off
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn head(&self) -> Option<&Value> {
        self.as_slice().first()
    }

    pub fn tail(&self) -> ListVal {
        ListVal {
            buf: self.buf.clone(),
            off: (self.off + 1).min(self.buf.len()),
        }
    }

    pub(crate) fn cons_cost(&self) -> (u64, usize) {
        if Arc::strong_count(&self.buf) == 1 {
            if self.off > 0 {
                (1, 0)
            } else {
                let len = self.buf.len();
                let slack = len.max(8);
                (len as u64 + 1, slack.saturating_add(len))
            }
        } else {
            let len = self.len();
            (len as u64 + 1, len.saturating_add(1))
        }
    }

    pub(crate) fn cons(mut self, head: Value) -> ListVal {
        if Arc::strong_count(&self.buf) == 1 {
            if self.off > 0 {
                self.off -= 1;
                Arc::make_mut(&mut self.buf)[self.off] = head;
                return self;
            }
            let len = self.buf.len();
            let slack = len.max(8);
            let new_off = slack - 1;
            let mut out = Vec::with_capacity(slack.saturating_add(len));
            out.resize(new_off, Value::nil());
            out.push(head);
            if let Ok(owned) = Arc::try_unwrap(self.buf) {
                out.extend(owned);
            }
            return ListVal {
                buf: Arc::new(out),
                off: new_off,
            };
        }
        let mut out = Vec::with_capacity(self.len().saturating_add(1));
        out.push(head);
        out.extend_from_slice(self.as_slice());
        ListVal::new(out)
    }

    pub(crate) fn is_unique(&self) -> bool {
        Arc::strong_count(&self.buf) == 1
    }

    pub(crate) fn reverse(mut self) -> ListVal {
        if self.is_unique() {
            Arc::make_mut(&mut self.buf)[self.off..].reverse();
            return self;
        }
        ListVal::new(self.as_slice().iter().rev().cloned().collect())
    }
}

/// Element-wise [`Value`] equality, on the same walk.
impl PartialEq for ListVal {
    fn eq(&self, other: &ListVal) -> bool {
        equal_from(|walk| schedule_all(self.as_slice(), other.as_slice(), walk))
    }
}

/// First-class callable function or closure value.
#[derive(Clone, PartialEq)]
pub struct Func(pub(crate) Callable);

/// What a dropped value gives up instead of dropping it in place: the
/// children of a container it owned alone, or a pipe's head and stages.
/// Dropping orphans drops values, each of which gives up its own children
/// in turn, so the thread's [`Drain`] frees a tree of any depth one level at
/// a time.
enum Orphans {
    Values(Vec<Value>),
    Entries(OrdMap<Key, Value>),
    Value(Value),
    Pipe(Option<PipeHead>, StageChain),
}

impl Orphans {
    /// Frees these orphans on the thread's [`Drain`], or, once the thread's
    /// locals are being torn down and the drain is gone, on a local walk.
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

    /// Frees these orphans on a traversal of this frame. Every value gives
    /// up its children before it drops, so the drops this causes find
    /// nothing to free and nothing recurses, even with no drain to defer to.
    fn free_without_drain(self) {
        let mut pending: Traversal<Orphans, Infallible> = Traversal::new();
        let mut values = Vec::new();
        pending.enter(self);
        while let Some(event) = pending.next() {
            let orphans = match event {
                Event::Enter(orphans) => orphans,
                Event::Exit(never) => match never {},
            };
            orphans.into_values(&mut values);
            for mut value in values.drain(..) {
                if let Some(children) = value.take_orphans() {
                    pending.enter(children);
                }
            }
        }
    }

    fn into_values(self, out: &mut Vec<Value>) {
        match self {
            Orphans::Values(values) => out.extend(values),
            Orphans::Entries(entries) => out.extend(entries.into_iter().map(|(_, value)| value)),
            Orphans::Value(value) => out.push(value),
            Orphans::Pipe(head, chain) => {
                if let Some(head) = head {
                    head.into_values(out);
                }
                chain.into_values(out);
            }
        }
    }
}

thread_local! {
    static DRAIN: DropDrain<Orphans> = const { DropDrain::new() };
}

fn unique_items(items: &mut Arc<Vec<Value>>) -> Option<Orphans> {
    Arc::get_mut(items)
        .filter(|items| !items.is_empty())
        .map(|items| Orphans::Values(std::mem::take(items)))
}

fn unique_slice_items(items: &mut Arc<[Value]>) -> Option<Orphans> {
    let slice = Arc::get_mut(items)?;
    let mut owned = Vec::new();
    for item in slice.iter_mut() {
        if !item.holds_no_values() {
            owned.push(std::mem::replace(item, Value::Unit));
        }
    }
    (!owned.is_empty()).then_some(Orphans::Values(owned))
}

#[derive(Clone, PartialEq)]
pub(crate) struct Captures(Option<Arc<[Value]>>);

impl Captures {
    #[inline]
    pub(crate) const fn empty() -> Self {
        Captures(None)
    }

    #[inline]
    pub(crate) fn new(items: Vec<Value>) -> Self {
        if items.is_empty() {
            Captures(None)
        } else {
            Captures(Some(Arc::from(items)))
        }
    }

    #[inline]
    pub(crate) fn from_iter_nonempty(iter: impl ExactSizeIterator<Item = Value>) -> Self {
        if iter.len() == 0 {
            Captures(None)
        } else {
            Captures(Some(Arc::from_iter(iter)))
        }
    }

    #[inline]
    pub(crate) fn as_slice(&self) -> &[Value] {
        self.0.as_deref().unwrap_or(&[])
    }

    #[inline]
    fn is_unique(&self) -> bool {
        self.0.as_ref().is_some_and(|a| Arc::strong_count(a) == 1)
    }

    fn take_unique_items(&mut self) -> Option<Orphans> {
        self.0.as_mut().and_then(unique_slice_items)
    }
}

impl std::ops::Deref for Captures {
    type Target = [Value];

    #[inline]
    fn deref(&self) -> &[Value] {
        self.as_slice()
    }
}

#[derive(Clone, PartialEq)]
pub(crate) enum Callable {
    Closure { chunk_id: u32, captures: Captures },
    Builtin(Builtin),
    Command(Arc<str>),
    PipeSource(Arc<str>),
}

impl fmt::Debug for Func {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Callable::Closure { .. } => f.write_str("#<fn>"),
            Callable::Builtin(b) => write!(f, "#<builtin {}>", b.name()),
            Callable::Command(name) => write!(f, "#<command {name}>"),
            Callable::PipeSource(name) => write!(f, "#<pipe-source {name}>"),
        }
    }
}

/// A pure, inert stream pipeline blueprint value (`(pipe T)`).
#[derive(Clone, PartialEq)]
pub struct Pipe(pub Arc<PipeVal>);

impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("#<pipe>")
    }
}

/// Where a [`PipeVal`] reads its elements from: a source, or a `merge` or
/// `zip` combinator over other pipes.
#[derive(Clone)]
pub enum PipeHead {
    FromList(ListVal),
    Empty,
    Once(Value),
    Iterate { init: Value, step: Func },
    Unfold { seed: Value, step: Func },
    Source { name: Arc<str>, args: Vec<Value> },
    Merge(Vec<Arc<PipeVal>>),
    Zip(Arc<PipeVal>, Arc<PipeVal>),
}

/// One operator stage of a [`PipeVal`], applied to the elements the stages
/// before it produce.
#[derive(Clone, PartialEq)]
pub enum PipeStage {
    Map(Func),
    Filter(Func),
    FilterMap(Func),
    FlatMap(Func),
    Scan { init: Value, step: Func },
    Take(i64),
    Drop(i64),
    TakeWhile(Func),
    Chunks(i64),
    Enumerate,
    ChunksTimeout { size: i64, timeout_ms: i64 },
    Throttle { ms: i64 },
    Debounce { ms: i64 },
    Timeout { ms: i64 },
    DelayBy { ms: i64 },
}

/// A [`PipeStage`] that joins a fused run, borrowed from it by
/// [`PipeStage::fusable`]. This is the one definition of the fusable set:
/// klisp's depth count and a host's lowering both read it, and a host that
/// matches it exhaustively stops compiling when a fusable kind is added.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FusableStage<'a> {
    /// A `map` stage and its element function.
    Map(&'a Func),
    /// A `filter` stage and its predicate.
    Filter(&'a Func),
    /// A `filter_map` stage and its option-returning function.
    FilterMap(&'a Func),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum StageArg<'a> {
    Func(&'a Func),
    Value(&'a Value),
    Int(i64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum StageArgs<'a> {
    Zero,
    One(StageArg<'a>),
    Two([StageArg<'a>; 2]),
}

impl<'a> StageArgs<'a> {
    pub(crate) fn as_slice(&self) -> &[StageArg<'a>] {
        match self {
            StageArgs::Zero => &[],
            StageArgs::One(arg) => std::slice::from_ref(arg),
            StageArgs::Two(pair) => pair,
        }
    }
}

pub(crate) trait StageArgReader {
    type Error;

    fn next_func(&mut self) -> Result<Func, Self::Error>;
    fn next_value(&mut self) -> Result<Value, Self::Error>;
    fn next_int(&mut self) -> Result<i64, Self::Error>;
    fn finish(&mut self) -> Result<(), Self::Error>;
}

impl PipeStage {
    /// This stage as a [`FusableStage`] when it joins a fused run, else
    /// `None`. A maximal run of consecutive fusable stages lowers to one
    /// operator that applies them in a loop per element, and counts once
    /// toward [`PipeVal::expanded_operators`]. Only `map`, `filter` and
    /// `filter_map` fuse.
    pub fn fusable(&self) -> Option<FusableStage<'_>> {
        match self {
            PipeStage::Map(func) => Some(FusableStage::Map(func)),
            PipeStage::Filter(func) => Some(FusableStage::Filter(func)),
            PipeStage::FilterMap(func) => Some(FusableStage::FilterMap(func)),
            PipeStage::FlatMap(_)
            | PipeStage::Scan { .. }
            | PipeStage::Take(_)
            | PipeStage::Drop(_)
            | PipeStage::TakeWhile(_)
            | PipeStage::Chunks(_)
            | PipeStage::Enumerate
            | PipeStage::ChunksTimeout { .. }
            | PipeStage::Throttle { .. }
            | PipeStage::Debounce { .. }
            | PipeStage::Timeout { .. }
            | PipeStage::DelayBy { .. } => None,
        }
    }

    /// Whether this stage joins a fused run; see [`PipeStage::fusable`].
    pub fn is_fusable(&self) -> bool {
        self.fusable().is_some()
    }

    pub(crate) fn tag(&self) -> &'static str {
        match self {
            PipeStage::Map(_) => "map",
            PipeStage::Filter(_) => "filter",
            PipeStage::FilterMap(_) => "filter-map",
            PipeStage::FlatMap(_) => "flat-map",
            PipeStage::Scan { .. } => "scan",
            PipeStage::Take(_) => "take",
            PipeStage::Drop(_) => "drop",
            PipeStage::TakeWhile(_) => "take-while",
            PipeStage::Chunks(_) => "chunks",
            PipeStage::Enumerate => "enumerate",
            PipeStage::ChunksTimeout { .. } => "chunks-timeout",
            PipeStage::Throttle { .. } => "throttle",
            PipeStage::Debounce { .. } => "debounce",
            PipeStage::Timeout { .. } => "timeout",
            PipeStage::DelayBy { .. } => "delay-by",
        }
    }

    pub(crate) fn args(&self) -> StageArgs<'_> {
        match self {
            PipeStage::Map(f)
            | PipeStage::Filter(f)
            | PipeStage::FilterMap(f)
            | PipeStage::FlatMap(f)
            | PipeStage::TakeWhile(f) => StageArgs::One(StageArg::Func(f)),
            PipeStage::Scan { init, step } => {
                StageArgs::Two([StageArg::Value(init), StageArg::Func(step)])
            }
            PipeStage::Take(n)
            | PipeStage::Drop(n)
            | PipeStage::Chunks(n)
            | PipeStage::Throttle { ms: n }
            | PipeStage::Debounce { ms: n }
            | PipeStage::Timeout { ms: n }
            | PipeStage::DelayBy { ms: n } => StageArgs::One(StageArg::Int(*n)),
            PipeStage::Enumerate => StageArgs::Zero,
            PipeStage::ChunksTimeout { size, timeout_ms } => {
                StageArgs::Two([StageArg::Int(*size), StageArg::Int(*timeout_ms)])
            }
        }
    }

    pub(crate) fn decode<R: StageArgReader>(
        tag: &str,
        reader: &mut R,
    ) -> Result<Option<PipeStage>, R::Error> {
        let stage = match tag {
            "map" => PipeStage::Map(reader.next_func()?),
            "filter" => PipeStage::Filter(reader.next_func()?),
            "filter-map" => PipeStage::FilterMap(reader.next_func()?),
            "flat-map" => PipeStage::FlatMap(reader.next_func()?),
            "scan" => PipeStage::Scan {
                init: reader.next_value()?,
                step: reader.next_func()?,
            },
            "take" => PipeStage::Take(reader.next_int()?),
            "drop" => PipeStage::Drop(reader.next_int()?),
            "take-while" => PipeStage::TakeWhile(reader.next_func()?),
            "chunks" => PipeStage::Chunks(reader.next_int()?),
            "enumerate" => PipeStage::Enumerate,
            "chunks-timeout" => PipeStage::ChunksTimeout {
                size: reader.next_int()?,
                timeout_ms: reader.next_int()?,
            },
            "throttle" => PipeStage::Throttle {
                ms: reader.next_int()?,
            },
            "debounce" => PipeStage::Debounce {
                ms: reader.next_int()?,
            },
            "timeout" => PipeStage::Timeout {
                ms: reader.next_int()?,
            },
            "delay-by" => PipeStage::DelayBy {
                ms: reader.next_int()?,
            },
            _ => return Ok(None),
        };
        reader.finish()?;
        Ok(Some(stage))
    }
}

/// A linear run of lazy stream stages over a [`PipeHead`]: the AST inside a
/// [`Pipe`]. Stages live on a shared, append-only chain, so appending is
/// `O(1)` and pipes built from a common prefix share it.
#[derive(Clone)]
pub struct PipeVal {
    head: Arc<PipeHead>,
    head_operators: usize,
    head_bytes: usize,
    reads_host_source: bool,
    chain: StageChain,
}

/// Identity of one stage prefix, yielded by [`PipeVal::stage_prefixes`]: the
/// stages from the first up to and including one appended stage, held as one
/// allocation. Ids compare by allocation, not by content: a pipe, its clones
/// and the pipes appended to it yield equal ids for the stages they share,
/// while a pipe built apart with equal stages yields different ids. An id
/// names its prefix only while a pipe holding the prefix is alive; once the
/// prefix is freed, a new one may reuse the id. Its `Debug` output is opaque.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct StagePrefixId(usize);

impl StagePrefixId {
    /// Returns the opaque numeric identity of this stage prefix for FFI callers.
    pub fn as_raw(self) -> usize {
        self.0
    }
}

impl fmt::Debug for StagePrefixId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StagePrefixId(..)")
    }
}

#[derive(Clone, Default)]
struct StageChain(Option<Arc<StageLink>>);

struct StageLink {
    prev: StageChain,
    stage: PipeStage,
    len: usize,
    operators: usize,
    bytes: usize,
}

impl StageChain {
    fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |link| link.len)
    }

    fn bytes(&self) -> usize {
        self.0.as_ref().map_or(0, |link| link.bytes)
    }

    fn operators(&self) -> usize {
        self.0.as_ref().map_or(0, |link| link.operators)
    }

    fn ends_fusable(&self) -> bool {
        self.0.as_ref().is_some_and(|link| link.stage.is_fusable())
    }

    fn operators_after(&self, stage: &PipeStage) -> usize {
        let joins_run = stage.is_fusable() && self.ends_fusable();
        self.operators() + usize::from(!joins_run)
    }

    fn links(&self) -> impl Iterator<Item = &StageLink> {
        std::iter::successors(self.0.as_deref(), |link| link.prev.0.as_deref())
    }

    fn in_order(&self) -> std::iter::Rev<std::vec::IntoIter<&PipeStage>> {
        let mut stages = Vec::with_capacity(self.len());
        stages.extend(self.links().map(|link| &link.stage));
        stages.into_iter().rev()
    }
}

impl Drop for StageChain {
    fn drop(&mut self) {
        let mut next = self.0.take();
        while let Some(link) = next {
            next = Arc::into_inner(link).and_then(|mut owned| owned.prev.0.take());
        }
    }
}

impl Drop for PipeVal {
    /// Gives the head, when this pipe owns it alone, and the stages to the
    /// thread's drain, so pipes nested through heads, merge and zip inputs
    /// and stage closures drop without recursing per level.
    fn drop(&mut self) {
        if let Some(parts) = self.take_parts() {
            parts.release();
        }
    }
}

impl PipeVal {
    fn take_parts(&mut self) -> Option<Orphans> {
        let head = Arc::get_mut(&mut self.head)
            .filter(|head| !matches!(head, PipeHead::Empty))
            .map(|head| std::mem::replace(head, PipeHead::Empty));
        let chain = std::mem::take(&mut self.chain);
        (head.is_some() || chain.0.is_some()).then_some(Orphans::Pipe(head, chain))
    }
}

impl PipeHead {
    fn into_values(self, out: &mut Vec<Value>) {
        match self {
            PipeHead::FromList(list) => out.push(Value::List(list)),
            PipeHead::Empty => {}
            PipeHead::Once(value) => out.push(value),
            PipeHead::Iterate { init, step } | PipeHead::Unfold { seed: init, step } => {
                out.extend([init, Value::Func(step)]);
            }
            PipeHead::Source { args, .. } => out.extend(args),
            PipeHead::Merge(inputs) => out.extend(inputs.into_iter().map(|p| Value::Pipe(Pipe(p)))),
            PipeHead::Zip(a, b) => out.extend([Value::Pipe(Pipe(a)), Value::Pipe(Pipe(b))]),
        }
    }
}

impl StageChain {
    fn into_values(mut self, out: &mut Vec<Value>) {
        let mut next = self.0.take();
        while let Some(link) = next {
            let Some(mut owned) = Arc::into_inner(link) else {
                break;
            };
            next = owned.prev.0.take();
            match owned.stage {
                PipeStage::Map(step)
                | PipeStage::Filter(step)
                | PipeStage::FilterMap(step)
                | PipeStage::FlatMap(step)
                | PipeStage::TakeWhile(step) => out.push(Value::Func(step)),
                PipeStage::Scan { init, step } => out.extend([init, Value::Func(step)]),
                PipeStage::Take(_)
                | PipeStage::Drop(_)
                | PipeStage::Chunks(_)
                | PipeStage::Enumerate
                | PipeStage::ChunksTimeout { .. }
                | PipeStage::Throttle { .. }
                | PipeStage::Debounce { .. }
                | PipeStage::Timeout { .. }
                | PipeStage::DelayBy { .. } => {}
            }
        }
    }
}

impl PartialEq for StageChain {
    fn eq(&self, other: &StageChain) -> bool {
        let (mut a, mut b) = (self.0.as_ref(), other.0.as_ref());
        loop {
            match (a, b) {
                (None, None) => return true,
                (Some(x), Some(y)) if Arc::ptr_eq(x, y) => return true,
                (Some(x), Some(y)) if x.len == y.len && x.stage == y.stage => {
                    a = x.prev.0.as_ref();
                    b = y.prev.0.as_ref();
                }
                _ => return false,
            }
        }
    }
}

const WORD: usize = std::mem::size_of::<Value>();

fn saturating_sum(parts: impl IntoIterator<Item = usize>) -> usize {
    parts.into_iter().fold(0, usize::saturating_add)
}

impl PipeVal {
    /// A pipe with no stages reading from `head`.
    pub fn new(head: PipeHead) -> PipeVal {
        let input_operators = saturating_sum(head.inputs().map(|p| p.expanded_operators()));
        let reads_host_source =
            matches!(head, PipeHead::Source { .. }) || head.inputs().any(|p| p.reads_host_source());
        PipeVal {
            head_operators: input_operators.saturating_add(1),
            head_bytes: head_heap_bytes(&head),
            reads_host_source,
            head: Arc::new(head),
            chain: StageChain::default(),
        }
    }

    /// The source or combinator this pipe's stages read from.
    pub fn head(&self) -> &PipeHead {
        &self.head
    }

    /// This pipe with `stage` appended, sharing this pipe's head and stages.
    pub fn append(&self, stage: PipeStage) -> PipeVal {
        PipeVal {
            head: Arc::clone(&self.head),
            head_operators: self.head_operators,
            head_bytes: self.head_bytes,
            reads_host_source: self.reads_host_source,
            chain: StageChain(Some(Arc::new(StageLink {
                len: self.chain.len() + 1,
                operators: self.chain.operators_after(&stage),
                bytes: self.chain.bytes().saturating_add(stage_heap_bytes(&stage)),
                prev: self.chain.clone(),
                stage,
            }))),
        }
    }

    /// The stages in the order they apply, first appended first.
    pub fn stages(&self) -> impl DoubleEndedIterator<Item = &PipeStage> + ExactSizeIterator {
        self.chain.in_order()
    }

    /// The stages last-appended first, one item per stage
    /// ([`PipeVal::stage_count`] in all), each paired with the
    /// [`StagePrefixId`] of the prefix that ends at it. Pipes built by
    /// appending to one pipe yield the same ids for the stages they share and
    /// different ids from the first stage where they differ, so a host can
    /// cache work per prefix and do it once however many pipes extend that
    /// prefix. A pipe built apart with equal stages shares no ids.
    pub fn stage_prefixes(&self) -> impl Iterator<Item = (StagePrefixId, &PipeStage)> {
        self.chain.links().map(|link| {
            (
                StagePrefixId(std::ptr::from_ref(link) as usize),
                &link.stage,
            )
        })
    }

    /// Number of stages on this pipe's own chain, excluding its head's inputs.
    pub fn stage_count(&self) -> usize {
        self.chain.len()
    }

    /// Number of operators a host builds when this pipe starts: the head, each
    /// unfused stage, one per maximal run of fusable stages (see
    /// [`PipeStage::is_fusable`]), plus every input's count, once per use, so
    /// an input shared by two uses counts twice. The sum saturates at
    /// `usize::MAX` and is fixed when the pipe is built, so this is `O(1)`
    /// however the inputs are shared.
    pub fn expanded_operators(&self) -> usize {
        self.head_operators.saturating_add(self.chain.operators())
    }

    /// Whether this pipe or any input reads a host [`PipeHead::Source`]. Each
    /// use of such a pipe must call the source's factory again, since a host
    /// source may yield its elements only once, so a host lowers it per use
    /// rather than sharing one lowered copy. Fixed when the pipe is built, so
    /// this is `O(1)`.
    pub fn reads_host_source(&self) -> bool {
        self.reads_host_source
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.head_bytes.saturating_add(self.chain.bytes())
    }

    /// Refuses the pipe when [`PipeVal::expanded_operators`] exceeds `max_operators`.
    pub fn check_operator_limit(&self, max_operators: usize) -> Result<(), String> {
        if self.expanded_operators() > max_operators {
            return Err(format!(
                "a pipe may start at most {max_operators} operators, counting each use of a shared input"
            ));
        }
        Ok(())
    }

    pub(crate) fn unique_parts(&self) -> (Vec<&PipeHead>, Vec<&PipeStage>) {
        let mut visited_pipes: std::collections::HashSet<*const PipeVal> =
            std::collections::HashSet::new();
        let mut visited_links: std::collections::HashSet<*const StageLink> =
            std::collections::HashSet::new();
        let mut heads = Vec::new();
        let mut stages = Vec::new();
        let mut dag = vec![self];
        while let Some(cur) = dag.pop() {
            if !visited_pipes.insert(std::ptr::from_ref(cur)) {
                continue;
            }
            for input in cur.head.inputs() {
                dag.push(input);
            }
            heads.push(cur.head.as_ref());
            for link in cur.chain.links() {
                if !visited_links.insert(std::ptr::from_ref(link)) {
                    break;
                }
                stages.push(&link.stage);
            }
        }
        (heads, stages)
    }

    pub(crate) fn node_table(
        &self,
        mut head_form: impl FnMut(&PipeHead, &[usize]) -> String,
        mut stage_form: impl FnMut(&PipeStage) -> String,
    ) -> Vec<PipeNode<'_>> {
        let mut keys = NodeKeys::default();
        let distinct = self.distinct_nodes(&mut keys, &mut head_form, &mut stage_form);
        let mut table = PrefixTable {
            points: keys.prefix_points(distinct.iter().map(|node| node.key)),
            keys: &keys,
            index: HashMap::new(),
            nodes: Vec::new(),
        };
        let mut written = Vec::with_capacity(distinct.len());
        for node in distinct {
            let inputs = node.inputs.iter().map(|&i| written[i]).collect();
            written.push(table.emit(node.pipe.head(), inputs, node.key));
        }
        table.nodes
    }

    fn distinct_nodes<'a>(
        &'a self,
        keys: &mut NodeKeys<'a>,
        head_form: &mut impl FnMut(&PipeHead, &[usize]) -> String,
        stage_form: &mut impl FnMut(&PipeStage) -> String,
    ) -> Vec<DistinctNode<'a>> {
        let address = |pipe: &PipeVal| std::ptr::from_ref(pipe);
        let mut visited = HashMap::new();
        let mut by_key = HashMap::new();
        let mut nodes = Vec::new();
        let mut pending = vec![self];
        while let Some(&pipe) = pending.last() {
            if visited.contains_key(&address(pipe)) {
                pending.pop();
                continue;
            }
            let waiting = pending.len();
            pending.extend(
                pipe.head
                    .inputs()
                    .rev()
                    .map(|input| &**input)
                    .filter(|input| !visited.contains_key(&address(input))),
            );
            if pending.len() > waiting {
                continue;
            }
            pending.pop();
            let inputs: Vec<usize> = pipe
                .head
                .inputs()
                .map(|input| visited[&address(input)])
                .collect();
            let key = (
                keys.head(&pipe.head, &inputs, head_form),
                keys.chain(&pipe.chain, stage_form),
            );
            let index = *by_key.entry(key).or_insert_with(|| {
                nodes.push(DistinctNode { pipe, inputs, key });
                nodes.len() - 1
            });
            visited.insert(address(pipe), index);
        }
        nodes
    }
}

/// A node's structural key: its head's id and its chain's id, both from
/// [`NodeKeys`].
type NodeKey = (usize, usize);

/// One structurally distinct pipe of a node table, its inputs named by their
/// indices among the distinct pipes before it.
struct DistinctNode<'a> {
    pipe: &'a PipeVal,
    inputs: Vec<usize>,
    key: NodeKey,
}

/// Structural ids for the parts of a node, assigned while one node table is
/// written. A head's form depends only on the head and its inputs' node
/// indices, so it is rendered once per head allocation. A chain's id is its
/// last link's, interned from the previous link's id and the stage's form, so
/// each link is rendered once and equal stage sequences share an id however
/// they were allocated. The chain ids form a trie: each non-empty id names
/// its parent id and one link that ends it.
#[derive(Default)]
struct NodeKeys<'a> {
    head_by_address: HashMap<*const PipeHead, usize>,
    head_by_form: HashMap<String, usize>,
    link_by_address: HashMap<*const StageLink, usize>,
    link_by_form: HashMap<(usize, String), usize>,
    links: Vec<InternedLink<'a>>,
}

struct InternedLink<'a> {
    parent: usize,
    link: &'a StageLink,
}

impl<'a> NodeKeys<'a> {
    const EMPTY_CHAIN: usize = 0;

    fn head(
        &mut self,
        head: &Arc<PipeHead>,
        inputs: &[usize],
        render: &mut impl FnMut(&PipeHead, &[usize]) -> String,
    ) -> usize {
        let address = Arc::as_ptr(head);
        if let Some(&id) = self.head_by_address.get(&address) {
            return id;
        }
        let next = self.head_by_form.len();
        let id = *self
            .head_by_form
            .entry(render(head, inputs))
            .or_insert(next);
        self.head_by_address.insert(address, id);
        id
    }

    fn chain(
        &mut self,
        chain: &'a StageChain,
        render: &mut impl FnMut(&PipeStage) -> String,
    ) -> usize {
        let mut unseen = Vec::new();
        let mut id = Self::EMPTY_CHAIN;
        for link in chain.links() {
            if let Some(&known) = self.link_by_address.get(&std::ptr::from_ref(link)) {
                id = known;
                break;
            }
            unseen.push(link);
        }
        for link in unseen.into_iter().rev() {
            let parent = id;
            let next = self.links.len() + 1;
            id = *self
                .link_by_form
                .entry((parent, render(&link.stage)))
                .or_insert(next);
            if id == next {
                self.links.push(InternedLink { parent, link });
            }
            self.link_by_address.insert(std::ptr::from_ref(link), id);
        }
        id
    }

    fn link(&self, id: usize) -> &InternedLink<'a> {
        &self.links[id - 1]
    }

    /// The keys a table writes as nodes: every written key, and every
    /// non-empty stage prefix past which two or more written chains on one
    /// head continue. Each trie edge is counted once, so this is linear in
    /// the distinct stages.
    fn prefix_points(&self, written: impl Iterator<Item = NodeKey>) -> HashSet<NodeKey> {
        let mut points = HashSet::new();
        let mut reached = HashSet::new();
        let mut continuations: HashMap<NodeKey, usize> = HashMap::new();
        for (head, chain) in written {
            points.insert((head, chain));
            let mut child = chain;
            while child != Self::EMPTY_CHAIN && reached.insert((head, child)) {
                let parent = self.link(child).parent;
                if parent != Self::EMPTY_CHAIN {
                    let count = continuations.entry((head, parent)).or_insert(0);
                    *count += 1;
                    if *count == 2 {
                        points.insert((head, parent));
                    }
                }
                child = parent;
            }
        }
        points
    }
}

/// Writes a node table: each point from [`NodeKeys::prefix_points`] once,
/// as a chain over its head or as an extension of the nearest non-empty point
/// it continues, emitted just before the first node that needs it.
struct PrefixTable<'k, 'a> {
    keys: &'k NodeKeys<'a>,
    points: HashSet<NodeKey>,
    index: HashMap<NodeKey, usize>,
    nodes: Vec<PipeNode<'a>>,
}

impl<'a> PrefixTable<'_, 'a> {
    fn emit(&mut self, head: &'a PipeHead, inputs: Vec<usize>, key: NodeKey) -> usize {
        let mut unwritten = Vec::new();
        let mut at = key;
        let mut base = loop {
            if let Some(&index) = self.index.get(&at) {
                break Some(index);
            }
            let (below, stages) = self.segment(at);
            unwritten.push((at, stages));
            match below {
                Some(point) => at = point,
                None => break None,
            }
        };
        let mut inputs = Some(inputs);
        for (at, stages) in unwritten.into_iter().rev() {
            self.nodes.push(match base {
                Some(base) => PipeNode::Extend { base, stages },
                None => PipeNode::Chain {
                    head,
                    inputs: inputs.take().unwrap_or_default(),
                    stages,
                },
            });
            base = Some(self.nodes.len() - 1);
            self.index.insert(at, self.nodes.len() - 1);
        }
        self.index[&key]
    }

    fn segment(&self, (head, chain): NodeKey) -> (Option<NodeKey>, Vec<&'a PipeStage>) {
        let mut stages = Vec::new();
        let mut id = chain;
        let mut below = None;
        while id != NodeKeys::EMPTY_CHAIN {
            let link = self.keys.link(id);
            stages.push(&link.link.stage);
            id = link.parent;
            if id != NodeKeys::EMPTY_CHAIN && self.points.contains(&(head, id)) {
                below = Some((head, id));
                break;
            }
        }
        stages.reverse();
        (below, stages)
    }
}

/// Structural equality that compares each pair of inputs once: a `merge` of
/// one input with itself, nested n deep, compares in `O(n)` rather than
/// `O(2^n)`, and nothing recurses per level.
impl PartialEq for PipeVal {
    fn eq(&self, other: &PipeVal) -> bool {
        PipeEqWalk::run(|walk| {
            walk.pending.enter((self, other));
            true
        })
    }
}

/// Structural equality of heads, on the same walk as [`PipeVal`]'s, so
/// inputs nested through `merge` and `zip` compare without recursing.
impl PartialEq for PipeHead {
    fn eq(&self, other: &PipeHead) -> bool {
        PipeEqWalk::run(|walk| walk.heads(self, other))
    }
}

/// The pipe pairs a pipe equality walk has still to compare, and the input
/// pairs it has scheduled, so each pair of shared inputs is compared once.
struct PipeEqWalk<'a> {
    pending: Traversal<(&'a PipeVal, &'a PipeVal), Infallible>,
    scheduled: HashSet<(*const PipeVal, *const PipeVal)>,
}

impl<'a> PipeEqWalk<'a> {
    /// Compares the pairs `start` schedules, and the input pairs each
    /// schedules in turn, until a difference or none is left.
    fn run(start: impl FnOnce(&mut Self) -> bool) -> bool {
        let mut walk = PipeEqWalk {
            pending: Traversal::new(),
            scheduled: HashSet::new(),
        };
        if !start(&mut walk) {
            return false;
        }
        while let Some(event) = walk.pending.next() {
            let (a, b) = match event {
                Event::Enter(pair) => pair,
                Event::Exit(never) => match never {},
            };
            if std::ptr::eq(a, b) {
                continue;
            }
            if (a.head_operators, a.head_bytes) != (b.head_operators, b.head_bytes)
                || a.chain != b.chain
            {
                return false;
            }
            if !Arc::ptr_eq(&a.head, &b.head) && !walk.heads(&a.head, &b.head) {
                return false;
            }
        }
        true
    }

    /// Compares two heads on their own level and schedules each pair of
    /// their inputs not scheduled before; `false` on a difference.
    fn heads(&mut self, a: &'a PipeHead, b: &'a PipeHead) -> bool {
        let level_equal = match (a, b) {
            (PipeHead::Merge(x), PipeHead::Merge(y)) => x.len() == y.len(),
            (PipeHead::Zip(..), PipeHead::Zip(..)) | (PipeHead::Empty, PipeHead::Empty) => true,
            (PipeHead::FromList(x), PipeHead::FromList(y)) => x == y,
            (PipeHead::Once(x), PipeHead::Once(y)) => x == y,
            (
                PipeHead::Iterate {
                    init: x,
                    step: step_x,
                },
                PipeHead::Iterate {
                    init: y,
                    step: step_y,
                },
            )
            | (
                PipeHead::Unfold {
                    seed: x,
                    step: step_x,
                },
                PipeHead::Unfold {
                    seed: y,
                    step: step_y,
                },
            ) => x == y && step_x == step_y,
            (
                PipeHead::Source {
                    name: name_x,
                    args: x,
                },
                PipeHead::Source {
                    name: name_y,
                    args: y,
                },
            ) => name_x == name_y && x == y,
            _ => false,
        };
        if level_equal {
            for (x, y) in a.inputs().zip(b.inputs()) {
                if self.scheduled.insert((Arc::as_ptr(x), Arc::as_ptr(y))) {
                    self.pending.enter((x, y));
                }
            }
        }
        level_equal
    }
}

pub(crate) enum PipeNode<'a> {
    Chain {
        head: &'a PipeHead,
        inputs: Vec<usize>,
        stages: Vec<&'a PipeStage>,
    },
    Extend {
        base: usize,
        stages: Vec<&'a PipeStage>,
    },
}

impl PipeHead {
    fn inputs(&self) -> impl DoubleEndedIterator<Item = &Arc<PipeVal>> {
        let (many, a, b): (&[Arc<PipeVal>], _, _) = match self {
            PipeHead::Merge(inputs) => (inputs, None, None),
            PipeHead::Zip(a, b) => (&[], Some(a), Some(b)),
            PipeHead::FromList(_)
            | PipeHead::Empty
            | PipeHead::Once(_)
            | PipeHead::Iterate { .. }
            | PipeHead::Unfold { .. }
            | PipeHead::Source { .. } => (&[], None, None),
        };
        many.iter().chain(a).chain(b)
    }
}

/// Stream terminal operation performing the `io` effect and yielded via [`crate::StepResult::Pipe`].
#[derive(Clone, Debug, PartialEq)]
pub enum PipeTerminal {
    Fold {
        pipe: Arc<PipeVal>,
        init: Value,
        step: Func,
    },
    Collect(Arc<PipeVal>),
    First(Arc<PipeVal>),
    Count(Arc<PipeVal>),
    ForEach {
        pipe: Arc<PipeVal>,
        action: Func,
    },
}

/// Payload of a nominal [`Value::Variant`] (`Enum/Variant` or `(Enum/Variant payload)`).
///
/// Boxed behind `Arc<VariantVal>` inside [`Value`] so every `Value` stays compact
/// and cloning a variant is a single atomic reference-count bump.
#[derive(Clone)]
pub struct VariantVal {
    pub enum_name: Arc<str>,
    pub tag: Arc<str>,
    pub ordinal: u32,
    pub payload: Option<Value>,
}

impl PartialEq for VariantVal {
    fn eq(&self, other: &VariantVal) -> bool {
        self.enum_name == other.enum_name
            && self.tag == other.tag
            && match (&self.payload, &other.payload) {
                (None, None) => true,
                (Some(a), Some(b)) => equal_from(|walk| schedule(a, b, walk)),
                _ => false,
            }
    }
}

#[derive(Debug)]
pub(crate) enum LazyState {
    Unevaluated(Func),
    Evaluating(Func),
    Evaluated(Value),
}

/// Shared memoized thunk cell backing [`Value::Lazy`].
#[derive(Clone)]
pub struct LazyVal(pub(crate) Arc<std::sync::Mutex<LazyState>>);

impl LazyVal {
    pub(crate) fn new(thunk: Func) -> Self {
        LazyVal(Arc::new(std::sync::Mutex::new(LazyState::Unevaluated(
            thunk,
        ))))
    }

    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for LazyVal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LazyVal")
    }
}

impl PartialEq for LazyVal {
    fn eq(&self, other: &Self) -> bool {
        self.ptr_eq(other)
    }
}

/// A runtime value passed into, computed by, or returned from a klisp function.
///
/// `Value` implements `Drop` so that dropping a value nested arbitrarily deep
/// does not recurse. A pattern therefore cannot move a payload out of an
/// owned value. Take a collection by value with [`Value::into_list`],
/// [`Value::into_record`], [`Value::into_map`] or [`Value::into_set`]; for
/// any other payload, match on a reference and clone what you keep, which
/// for every payload is a reference-count bump:
///
/// ```
/// use klisp::Value;
///
/// let items = Value::list(vec![Value::Int(1)]).into_list().expect("a list");
/// assert_eq!(items.len(), 1);
///
/// let value = Value::text("ada");
/// let Value::Text(name) = &value else {
///     unreachable!();
/// };
/// let kept = name.clone();
/// drop(value);
/// assert_eq!(&*kept, "ada");
/// ```
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(Arc<str>),
    /// Immutable raw byte buffer (`bytes`).
    Bytes(Arc<[u8]>),
    Char(char),
    /// Zero-payload `unit` value (`unit` literal).
    Unit,
    List(ListVal),
    Tuple(Arc<[Value]>),
    Map(OrdMap<Key, Value>),
    /// Structural typed record with deterministic sorted field names.
    Record(RecordVal),
    Set(OrdSet<Key>),
    Option(Option<Arc<Value>>),
    /// First-class polymorphic result value (`(ok v)` / `(err e)`).
    Result(Result<Arc<Value>, Arc<Value>>),
    /// Nominal tagged union value (`Enum/Variant` or `(Enum/Variant payload)`).
    ///
    /// Constructed from scripts via `defdata` constructors (`Event/Pending`,
    /// `(Event/Signup {:email "a@example.test"})`) or from Rust hosts via
    /// [`Value::variant`]. Equality compares `enum_name`, `tag`, and `payload`
    /// structurally; cloning is O(1) via a single `Arc`.
    Variant(Arc<VariantVal>),
    Func(Func),
    Pipe(Pipe),
    /// Host-registered nominal bytes-backed opaque value.
    Opaque(Arc<OpaqueVal>),
    /// Dynamic JSON-model tree value (`dyn`).
    Dyn(Arc<DynVal>),
    /// Deferred pure memoized expression (`'expr`), transparently forced on strict use.
    Lazy(LazyVal),
}

impl Clone for Value {
    fn clone(&self) -> Value {
        match self {
            Value::Int(n) => Value::Int(*n),
            Value::Float(x) => Value::Float(*x),
            Value::Bool(b) => Value::Bool(*b),
            Value::Text(s) => Value::Text(Arc::clone(s)),
            Value::Bytes(b) => Value::Bytes(Arc::clone(b)),
            Value::Char(c) => Value::Char(*c),
            Value::Unit => Value::Unit,
            Value::List(l) => Value::List(l.clone()),
            Value::Tuple(t) => Value::Tuple(Arc::clone(t)),
            Value::Map(m) => Value::Map(m.clone()),
            Value::Record(r) => Value::Record(r.clone()),
            Value::Set(s) => Value::Set(s.clone()),
            Value::Option(o) => Value::Option(o.clone()),
            Value::Variant(v) => Value::Variant(Arc::clone(v)),
            Value::Func(f) => Value::Func(f.clone()),
            Value::Pipe(p) => Value::Pipe(p.clone()),
            Value::Opaque(o) => Value::Opaque(Arc::clone(o)),
            Value::Dyn(d) => Value::Dyn(Arc::clone(d)),
            Value::Lazy(l) => Value::Lazy(l.clone()),
            Value::Result(Ok(v)) => Value::Result(Ok(Arc::clone(v))),
            Value::Result(Err(v)) => Value::Result(Err(Arc::clone(v))),
        }
    }
}

impl Value {
    pub fn text(s: &str) -> Value {
        Value::Text(Arc::from(s))
    }

    /// Builds an immutable [`Value::Bytes`] from any byte slice or buffer.
    pub fn bytes(bytes: impl Into<Arc<[u8]>>) -> Value {
        Value::Bytes(bytes.into())
    }

    /// Returns the raw byte slice if this value is [`Value::Bytes`].
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Bytes(bytes) => Some(bytes),
            _ => None,
        }
    }

    pub fn list(items: Vec<Value>) -> Value {
        Value::List(ListVal::new(items))
    }

    pub fn tuple(items: impl Into<Arc<[Value]>>) -> Value {
        Value::Tuple(items.into())
    }

    pub(crate) fn tuple_from_iter(iter: impl ExactSizeIterator<Item = Value>) -> Value {
        Value::Tuple(Arc::from_iter(iter))
    }

    /// Builds a structural record value from sorted field names and values.
    pub fn record(fields: BTreeMap<Arc<str>, Value>) -> Value {
        Value::Record(RecordVal::from_btree_map(fields))
    }

    /// Builds a map value from typed scalar keys and values.
    pub fn map(entries: impl IntoIterator<Item = (Key, Value)>) -> Value {
        Value::Map(entries.into_iter().collect())
    }

    /// Builds a set value from typed scalar keys.
    pub fn set(items: impl IntoIterator<Item = Key>) -> Value {
        Value::Set(items.into_iter().collect())
    }

    /// Builds an inert stream pipeline value from a [`PipeVal`].
    pub fn pipe(pipe: PipeVal) -> Value {
        Value::Pipe(Pipe(Arc::new(pipe)))
    }

    pub fn some(v: Value) -> Value {
        Value::Option(Some(Arc::new(v)))
    }

    pub fn nil() -> Value {
        Value::Option(None)
    }

    /// Builds a dynamic JSON-model value (`Value::Dyn`).
    pub fn dyn_val(value: DynVal) -> Value {
        Value::Dyn(Arc::new(value))
    }

    /// Builds an `Ok` result value (`(ok value)`).
    pub fn ok(value: Value) -> Value {
        Value::Result(Ok(Arc::new(value)))
    }

    /// Builds an `Err` result value (`(err value)`).
    pub fn err(value: Value) -> Value {
        Value::Result(Err(Arc::new(value)))
    }

    /// Builds a nominal tagged union value (`Enum/Variant` or `(Enum/Variant payload)`).
    ///
    /// Pass `None` for a unit variant and `Some(value)` for a single-payload variant.
    ///
    /// # Example
    ///
    /// ```
    /// use klisp::{BoundaryType, Value};
    /// use std::collections::BTreeMap;
    ///
    /// let pending = Value::variant("Event", "Pending", None);
    /// let deleted = Value::variant("Event", "Deleted", Some(Value::Int(42)));
    /// assert_ne!(pending, deleted);
    /// assert_eq!(pending.type_name(), "variant");
    ///
    /// let event_ty = BoundaryType::enum_type(
    ///     "Event",
    ///     BTreeMap::from([
    ///         ("Pending".to_string(), None),
    ///         ("Deleted".to_string(), Some(BoundaryType::Int)),
    ///     ]),
    /// );
    /// assert!(event_ty.matches_value(&pending));
    /// assert!(event_ty.matches_value(&deleted));
    /// ```
    pub fn variant(
        enum_name: impl Into<Arc<str>>,
        tag: impl Into<Arc<str>>,
        payload: Option<Value>,
    ) -> Value {
        Value::variant_with_ordinal(enum_name, tag, 0, payload)
    }

    /// Builds a nominal tagged union value with an explicit declaration `ordinal`.
    pub fn variant_with_ordinal(
        enum_name: impl Into<Arc<str>>,
        tag: impl Into<Arc<str>>,
        ordinal: u32,
        payload: Option<Value>,
    ) -> Value {
        Value::Variant(Arc::new(VariantVal {
            enum_name: enum_name.into(),
            tag: tag.into(),
            ordinal,
            payload,
        }))
    }

    /// Builds a host-registered nominal bytes-backed opaque value.
    pub fn opaque_bytes(tag: impl Into<Arc<str>>, bytes: impl Into<Arc<[u8]>>) -> Value {
        Value::Opaque(Arc::new(OpaqueVal::new(tag, bytes)))
    }

    /// Returns the raw bytes if this value is a [`Value::Opaque`] with the given `tag`.
    pub fn as_opaque_bytes(&self, tag: &str) -> Option<&[u8]> {
        match self {
            Value::Opaque(opaque) if opaque.tag() == tag => Some(opaque.bytes()),
            _ => None,
        }
    }

    /// Returns the nominal type tag if this value is a [`Value::Opaque`].
    pub fn opaque_tag(&self) -> Option<&str> {
        match self {
            Value::Opaque(opaque) => Some(opaque.tag()),
            _ => None,
        }
    }

    /// Writes this value in its EDN text form, the same text a `Journal`
    /// (`io` feature) stores for command arguments and results.
    ///
    /// Scalars are written as EDN literals (`42`, `1.5`, `true`, `"text"`,
    /// `\a`), `Unit` as `unit`, options as `nil` and `(some v)`, lists as
    /// `[...]`, tuples as `(tuple a b ...)`, sets as `#{...}`, maps as
    /// `(hmap k v ...)` (or `(hmap)` when empty), records as
    /// `{:field v ...}` (or `{}` when empty; a field name that is not a bare
    /// keyword is written `#klisp/key "name"`), and variants as
    /// `(variant "Enum" "Tag")` or `(variant "Enum" "Tag" payload)`.
    ///
    /// Functions and pipes are not data and are written as `nil`. A
    /// non-finite float is written as text that [`Value::from_edn_text`]
    /// refuses.
    ///
    /// ```
    /// use klisp::Value;
    ///
    /// let v = Value::list(vec![Value::Int(1), Value::some(Value::text("a"))]);
    /// assert_eq!(v.to_edn_text(), r#"[1 (some "a")]"#);
    /// assert_eq!(Value::from_edn_text(&v.to_edn_text()), Ok(v));
    /// ```
    pub fn to_edn_text(&self) -> String {
        crate::edn_codec::value_to_text(self)
    }

    /// Reads a value from the EDN text form written by
    /// [`Value::to_edn_text`], under the default [`SourceLimits`].
    ///
    /// The text must hold exactly one value form; blanks, commas and `;`
    /// comments around it are ignored.
    ///
    /// [`SourceLimits`]: crate::SourceLimits
    pub fn from_edn_text(text: &str) -> Result<Value, crate::ValueTextError> {
        Self::from_edn_text_with(text, crate::SourceLimits::default())
    }

    /// Reads a value from its EDN text form under custom [`SourceLimits`].
    ///
    /// Text longer than `limits.max_bytes` is refused as
    /// [`ValueTextError::TooLarge`] before it is parsed; only the byte limit
    /// applies, so a value nested at any depth is read, on a bounded stack.
    /// Hosts that walk the value they get back should walk it iteratively.
    ///
    /// Text outside the EDN subset klisp writes is
    /// [`ValueTextError::Parse`]: a discard (`#_`), a tag other than
    /// `#klisp/key`, `\return`, or a number that is not a decimal integer or
    /// float. Text in the subset that is not one value form (a symbol, a
    /// keyword, a non-finite float, trailing data, mixed record and map
    /// keys) is [`ValueTextError::InvalidFormat`].
    ///
    /// [`SourceLimits`]: crate::SourceLimits
    /// [`ValueTextError::TooLarge`]: crate::ValueTextError::TooLarge
    /// [`ValueTextError::Parse`]: crate::ValueTextError::Parse
    /// [`ValueTextError::InvalidFormat`]: crate::ValueTextError::InvalidFormat
    pub fn from_edn_text_with(
        text: &str,
        limits: crate::SourceLimits,
    ) -> Result<Value, crate::ValueTextError> {
        crate::edn_codec::value_from_text(text, limits)
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Bool(_) => "bool",
            Value::Text(_) => "text",
            Value::Bytes(_) => "bytes",
            Value::Char(_) => "char",
            Value::Unit => "unit",
            Value::List(_) => "list",
            Value::Tuple(_) => "tuple",
            Value::Map(_) => "map",
            Value::Record(_) => "record",
            Value::Set(_) => "set",
            Value::Option(_) => "option",
            Value::Result(_) => "result",
            Value::Variant(_) => "variant",
            Value::Func(_) => "function",
            Value::Pipe(_) => "pipe",
            Value::Opaque(_) => "opaque",
            Value::Dyn(_) => "dyn",
            Value::Lazy(_) => "lazy",
        }
    }

    pub fn key(&self) -> Option<Key> {
        match self {
            Value::Int(n) => Some(Key::Int(*n)),
            Value::Bool(b) => Some(Key::Bool(*b)),
            Value::Char(c) => Some(Key::Char(*c)),
            Value::Text(s) => Some(Key::Text(s.clone())),
            Value::Bytes(b) => Some(Key::Bytes(Arc::clone(b))),
            Value::Opaque(o) => Some(Key::Opaque(Arc::clone(o))),
            Value::Variant(_) => self.key_variant(),
            _ => None,
        }
    }

    #[inline(never)]
    fn key_variant(&self) -> Option<Key> {
        let mut frames: Vec<(&Arc<str>, &Arc<str>, u32)> = Vec::new();
        let mut cur = self;
        let mut acc: Option<Key> = loop {
            match cur {
                Value::Variant(v) => {
                    frames.push((&v.enum_name, &v.tag, v.ordinal));
                    match &v.payload {
                        Some(next) => cur = next,
                        None => break None,
                    }
                }
                Value::Int(n) => break Some(Key::Int(*n)),
                Value::Bool(b) => break Some(Key::Bool(*b)),
                Value::Char(c) => break Some(Key::Char(*c)),
                Value::Text(s) => break Some(Key::Text(s.clone())),
                Value::Bytes(b) => break Some(Key::Bytes(Arc::clone(b))),
                Value::Opaque(o) => break Some(Key::Opaque(Arc::clone(o))),
                _ => return None,
            }
        };
        while let Some((enum_name, tag, ordinal)) = frames.pop() {
            acc = Some(Key::variant_with_ordinal(
                Arc::clone(enum_name),
                Arc::clone(tag),
                ordinal,
                acc,
            ));
        }
        acc
    }

    #[inline]
    pub fn compare(&self, other: &Value) -> Option<Ordering> {
        let mut a = self;
        let mut b = other;
        loop {
            match (a, b) {
                (Value::Int(x), Value::Int(y)) => return Some(x.cmp(y)),
                (Value::Float(x), Value::Float(y)) => return x.partial_cmp(y),
                (Value::Bool(x), Value::Bool(y)) => return Some(x.cmp(y)),
                (Value::Char(x), Value::Char(y)) => return Some(x.cmp(y)),
                (Value::Text(x), Value::Text(y)) => return Some(x.cmp(y)),
                (Value::Bytes(x), Value::Bytes(y)) => return Some(x.cmp(y)),
                (Value::Opaque(x), Value::Opaque(y)) if x.tag() == y.tag() => {
                    return Some(x.bytes().cmp(y.bytes()));
                }
                (Value::Variant(x), Value::Variant(y)) if x.enum_name == y.enum_name => {
                    let ord = x.ordinal.cmp(&y.ordinal).then_with(|| x.tag.cmp(&y.tag));
                    if ord != Ordering::Equal {
                        return Some(ord);
                    }
                    match (&x.payload, &y.payload) {
                        (None, None) => return Some(Ordering::Equal),
                        (None, Some(_)) => return Some(Ordering::Less),
                        (Some(_), None) => return Some(Ordering::Greater),
                        (Some(pa), Some(pb)) => {
                            a = pa;
                            b = pb;
                        }
                    }
                }
                _ => return None,
            }
        }
    }

    /// The heap bytes this value holds, counting every nested child. A value
    /// nested at any depth is sized on a walk of the traversal engine, so
    /// sizing needs no stack per level. The count saturates at `usize::MAX`.
    pub fn heap_bytes(&self) -> usize {
        let mut walk = Traversal::new();
        let mut total = self.own_heap_bytes(&mut walk);
        while let Some(event) = walk.next() {
            let value = match event {
                Event::Enter(value) => value,
                Event::Exit(never) => match never {},
            };
            total = total.saturating_add(value.own_heap_bytes(&mut walk));
        }
        total
    }

    /// The heap bytes this value holds besides its children's own, with the
    /// children that hold heap bytes scheduled on `walk`.
    fn own_heap_bytes<'a>(&'a self, walk: &mut Traversal<&'a Value, Infallible>) -> usize {
        let word = std::mem::size_of::<Value>();
        let mut size = |child: &'a Value| {
            if child.holds_heap_bytes() {
                walk.enter(child);
            }
        };
        match self {
            Value::Text(s) => s.len(),
            Value::Bytes(b) => b.len(),
            Value::Opaque(o) => o.heap_bytes(),
            Value::Dyn(d) => std::mem::size_of::<DynVal>().saturating_add(d.heap_bytes()),
            Value::List(l) => {
                l.as_slice().iter().for_each(&mut size);
                l.len().saturating_mul(word)
            }
            Value::Tuple(items) => {
                items.iter().for_each(&mut size);
                items.len().saturating_mul(word)
            }
            Value::Map(m) => {
                let mut total = m.len().saturating_mul(word * 2);
                for (k, v) in m.iter() {
                    match k {
                        Key::Bytes(b) => total = total.saturating_add(b.len()),
                        Key::Opaque(o) => total = total.saturating_add(o.heap_bytes()),
                        Key::Variant(_) => total = total.saturating_add(k.heap_bytes()),
                        _ => {}
                    }
                    size(v);
                }
                total
            }
            Value::Record(r) => saturating_sum(r.iter().map(|(name, value)| {
                size(value);
                (word * 2).saturating_add(name.len())
            })),
            Value::Set(s) => {
                let mut total = s.len().saturating_mul(word);
                for k in s.iter() {
                    match k {
                        Key::Bytes(b) => total = total.saturating_add(b.len()),
                        Key::Opaque(o) => total = total.saturating_add(o.heap_bytes()),
                        Key::Variant(_) => total = total.saturating_add(k.heap_bytes()),
                        _ => {}
                    }
                }
                total
            }
            Value::Option(Some(v)) => {
                size(v);
                word
            }
            Value::Result(Ok(v) | Err(v)) => {
                size(v);
                word
            }
            Value::Variant(variant) => {
                let names = variant.enum_name.len().saturating_add(variant.tag.len());
                variant.payload.as_ref().map_or(names, |payload| {
                    size(payload);
                    names.saturating_add(word)
                })
            }
            Value::Pipe(pipe) => pipe.0.heap_bytes(),
            _ => 0,
        }
    }

    #[inline]
    fn holds_heap_bytes(&self) -> bool {
        !matches!(
            self,
            Value::Int(_)
                | Value::Float(_)
                | Value::Bool(_)
                | Value::Char(_)
                | Value::Unit
                | Value::Option(None)
                | Value::Func(_)
                | Value::Lazy(_)
        )
    }

    /// This value's children in order when it is a container of values,
    /// for the walks that visit them; `None` for scalars, sets, functions
    /// and pipes.
    pub(crate) fn children(&self) -> Option<Children<'_>> {
        match self {
            Value::List(l) => Some(Children::Items(l.as_slice().iter())),
            Value::Tuple(items) => Some(Children::Items(items.iter())),
            Value::Map(m) => Some(Children::Entries(Box::new(m.iter()))),
            Value::Record(r) => Some(Children::Fields(r.iter())),
            Value::Option(Some(v)) => Some(Children::Items(std::slice::from_ref(&**v).iter())),
            Value::Result(Ok(v) | Err(v)) => {
                Some(Children::Items(std::slice::from_ref(v.as_ref()).iter()))
            }
            Value::Variant(variant) => variant
                .payload
                .as_ref()
                .map(|payload| Children::Items(std::slice::from_ref(payload).iter())),
            _ => None,
        }
    }
}

/// One child of a container value, with the map key or record field name
/// that labels it.
#[derive(Clone, Copy)]
pub(crate) enum Child<'a> {
    Item(&'a Value),
    Entry(&'a Key, &'a Value),
    Field(&'a Arc<str>, &'a Value),
}

impl<'a> Child<'a> {
    pub(crate) fn value(self) -> &'a Value {
        match self {
            Child::Item(value) | Child::Entry(_, value) | Child::Field(_, value) => value,
        }
    }
}

/// The children a walk has still to visit in one container, from
/// [`Value::children`]: a text walk keeps one per open container on its
/// heap stack and resumes it after each child's subtree.
pub(crate) enum Children<'a> {
    Items(std::slice::Iter<'a, Value>),
    Entries(Box<imbl::ordmap::Iter<'a, Key, Value, imbl::shared_ptr::DefaultSharedPtr>>),
    Fields(RecordIter<'a>),
}

impl<'a> Iterator for Children<'a> {
    type Item = Child<'a>;

    fn next(&mut self) -> Option<Child<'a>> {
        match self {
            Children::Items(items) => items.next().map(Child::Item),
            Children::Entries(entries) => entries.next().map(|(k, v)| Child::Entry(k, v)),
            Children::Fields(fields) => fields.next().map(|(k, v)| Child::Field(k, v)),
        }
    }
}

fn head_heap_bytes(head: &PipeHead) -> usize {
    let values =
        |items: &[Value]| saturating_sum(items.iter().map(|v| WORD.saturating_add(v.heap_bytes())));
    match head {
        PipeHead::FromList(l) => WORD.saturating_add(values(l.as_slice())),
        PipeHead::Empty => WORD,
        PipeHead::Once(v) => WORD.saturating_add(v.heap_bytes()),
        PipeHead::Iterate { init, .. } => (WORD * 2).saturating_add(init.heap_bytes()),
        PipeHead::Unfold { seed, .. } => (WORD * 2).saturating_add(seed.heap_bytes()),
        PipeHead::Source { name, args } => (WORD + name.len()).saturating_add(values(args)),
        PipeHead::Merge(items) => WORD.saturating_add(saturating_sum(
            items.iter().map(|p| WORD.saturating_add(p.heap_bytes())),
        )),
        PipeHead::Zip(a, b) => saturating_sum([WORD * 2, a.heap_bytes(), b.heap_bytes()]),
    }
}

fn stage_heap_bytes(stage: &PipeStage) -> usize {
    match stage {
        PipeStage::Scan { init, .. } => (WORD * 3).saturating_add(init.heap_bytes()),
        PipeStage::ChunksTimeout { .. } => WORD * 3,
        PipeStage::Map(_)
        | PipeStage::Filter(_)
        | PipeStage::FilterMap(_)
        | PipeStage::FlatMap(_)
        | PipeStage::TakeWhile(_)
        | PipeStage::Take(_)
        | PipeStage::Drop(_)
        | PipeStage::Chunks(_)
        | PipeStage::Enumerate
        | PipeStage::Throttle { .. }
        | PipeStage::Debounce { .. }
        | PipeStage::Timeout { .. }
        | PipeStage::DelayBy { .. } => WORD * 2,
    }
}

impl Drop for Value {
    /// Gives the children of a container this value owns alone to the
    /// thread's drain instead of dropping them by recursion, so a value
    /// nested arbitrarily deep, through any mix of containers, closures and
    /// pipes, drops on a bounded stack. A container shared with another
    /// owner is only released; whichever owner drops it last frees it, on its
    /// own thread's drain.
    #[inline]
    fn drop(&mut self) {
        if self.may_own_children_alone() {
            self.release_orphans();
        }
    }
}

impl Value {
    /// Whether this value may be the last owner of a container with
    /// children: a cheap test kept inline, so dropping a scalar or a shared
    /// container costs no call. A count of one cannot rise under an owner,
    /// so the slow path's own check agrees.
    #[inline]
    fn may_own_children_alone(&self) -> bool {
        match self {
            Value::List(list) => Arc::strong_count(&list.buf) == 1,
            Value::Tuple(items) => Arc::strong_count(items) == 1,
            Value::Func(Func(Callable::Closure { captures, .. })) => captures.is_unique(),
            Value::Record(fields) => fields.is_unique(),
            Value::Variant(variant) => Arc::strong_count(variant) == 1,
            Value::Map(map) => !map.is_empty(),
            Value::Option(Some(inner)) | Value::Result(Ok(inner) | Err(inner)) => {
                Arc::strong_count(inner) == 1
            }
            Value::Pipe(pipe) => Arc::strong_count(&pipe.0) == 1,
            Value::Lazy(lazy) => Arc::strong_count(&lazy.0) == 1,
            _ => false,
        }
    }

    #[cold]
    #[inline(never)]
    fn release_orphans(&mut self) {
        if let Some(orphans) = self.take_orphans() {
            orphans.release();
        }
    }

    fn take_orphans(&mut self) -> Option<Orphans> {
        match self {
            Value::List(list) => unique_items(&mut list.buf),
            Value::Tuple(items) => unique_slice_items(items),
            Value::Func(Func(Callable::Closure { captures, .. })) => captures.take_unique_items(),
            Value::Map(map) if !map.is_empty() => Some(Orphans::Entries(std::mem::take(map))),
            Value::Record(fields) => fields.take_unique_values(),
            Value::Option(slot) => slot
                .take()
                .and_then(Arc::into_inner)
                .filter(|inner| !inner.holds_no_values())
                .map(Orphans::Value),
            Value::Result(Ok(inner) | Err(inner)) => Arc::get_mut(inner)
                .map(|inner| std::mem::replace(inner, Value::Unit))
                .filter(|inner| !inner.holds_no_values())
                .map(Orphans::Value),
            Value::Variant(variant) => Arc::get_mut(variant)
                .and_then(|variant| variant.payload.take())
                .filter(|payload| !payload.holds_no_values())
                .map(Orphans::Value),
            Value::Pipe(pipe) => Arc::get_mut(&mut pipe.0).and_then(PipeVal::take_parts),
            Value::Lazy(lazy) => Arc::get_mut(&mut lazy.0).and_then(|mutex| {
                let state = mutex.get_mut().unwrap_or_else(|e| e.into_inner());
                match std::mem::replace(state, LazyState::Evaluated(Value::Unit)) {
                    LazyState::Unevaluated(Func(Callable::Closure { mut captures, .. }))
                    | LazyState::Evaluating(Func(Callable::Closure { mut captures, .. })) => {
                        captures.take_unique_items()
                    }
                    LazyState::Evaluated(val) if !val.holds_no_values() => {
                        Some(Orphans::Value(val))
                    }
                    _ => None,
                }
            }),
            _ => None,
        }
    }

    /// Takes the list out of a [`Value::List`], or returns `None` for any
    /// other variant, like [`Value::key`]; the value is consumed either way.
    ///
    /// `Value` implements `Drop`, so a pattern cannot move the list out of an
    /// owned value. This is the by-value path: the list comes back exactly as
    /// shared as it was, so a list this value owned alone is still owned
    /// alone, and in-place updates on it stay cheap.
    ///
    /// ```
    /// use klisp::Value;
    ///
    /// let list = Value::list(vec![Value::Int(1), Value::Int(2)]).into_list();
    /// assert_eq!(list.map(|l| l.len()), Some(2));
    /// assert!(Value::Int(1).into_list().is_none());
    /// ```
    pub fn into_list(self) -> Option<ListVal> {
        match &self {
            Value::List(list) => Some(list.clone()),
            _ => None,
        }
    }

    /// Takes the fields out of a [`Value::Record`], or returns `None` for
    /// any other variant; see [`Value::into_list`]. The fields come back
    /// exactly as shared as they were.
    ///
    /// ```
    /// use klisp::Value;
    /// use std::collections::BTreeMap;
    /// use std::sync::Arc;
    ///
    /// let value = Value::record(BTreeMap::from([(Arc::from("age"), Value::Int(30))]));
    /// let fields = value.into_record().expect("a record");
    /// assert!(fields.is_unique());
    /// assert_eq!(fields.get("age"), Some(&Value::Int(30)));
    /// assert!(Value::Unit.into_record().is_none());
    /// ```
    pub fn into_record(self) -> Option<RecordVal> {
        match &self {
            Value::Record(fields) => Some(fields.clone()),
            _ => None,
        }
    }

    /// Moves the map out of a [`Value::Map`], or returns `None` for any
    /// other variant; see [`Value::into_list`]. The map's nodes are shared
    /// exactly as before.
    ///
    /// ```
    /// use klisp::{Key, Value};
    ///
    /// let mut map = Value::map([(Key::Int(1), Value::Int(10))])
    ///     .into_map()
    ///     .expect("a map");
    /// map.insert(Key::Int(2), Value::Int(20));
    /// assert_eq!(map.len(), 2);
    /// assert!(Value::Unit.into_map().is_none());
    /// ```
    pub fn into_map(mut self) -> Option<OrdMap<Key, Value>> {
        match &mut self {
            Value::Map(map) => Some(std::mem::take(map)),
            _ => None,
        }
    }

    /// Moves the set out of a [`Value::Set`], or returns `None` for any
    /// other variant; see [`Value::into_list`].
    ///
    /// ```
    /// use klisp::{Key, Value};
    ///
    /// let set = Value::set([Key::Int(1), Key::Int(2)]).into_set().expect("a set");
    /// assert!(set.contains(&Key::Int(2)));
    /// assert!(Value::Unit.into_set().is_none());
    /// ```
    pub fn into_set(mut self) -> Option<OrdSet<Key>> {
        match &mut self {
            Value::Set(set) => Some(std::mem::take(set)),
            _ => None,
        }
    }

    #[inline]
    fn holds_no_values(&self) -> bool {
        matches!(
            self,
            Value::Int(_)
                | Value::Float(_)
                | Value::Bool(_)
                | Value::Text(_)
                | Value::Char(_)
                | Value::Unit
                | Value::Set(_)
                | Value::Option(None)
                | Value::Bytes(_)
                | Value::Opaque(_)
                | Value::Dyn(_)
        )
    }
}

/// Bottom-up folder for stack-safe iterative conversion of a [`Value`] tree via
/// [`Value::try_fold_ref`].
///
/// Every container variant receives its already-folded child outputs in
/// deterministic order. Non-boundary runtime variants (`Value::Char`,
/// `Value::Func`) are delivered to [`ValueFolder::other`]. Returning `Err` from
/// any method aborts traversal immediately.
pub trait ValueFolder {
    type Out;
    type Err;

    fn unit(&mut self) -> Result<Self::Out, Self::Err>;
    fn int(&mut self, v: i64) -> Result<Self::Out, Self::Err>;
    fn float(&mut self, v: f64) -> Result<Self::Out, Self::Err>;
    fn bool(&mut self, v: bool) -> Result<Self::Out, Self::Err>;
    fn text(&mut self, v: &Arc<str>) -> Result<Self::Out, Self::Err>;
    fn bytes(&mut self, v: &Arc<[u8]>) -> Result<Self::Out, Self::Err>;
    fn opaque(&mut self, v: &Arc<OpaqueVal>) -> Result<Self::Out, Self::Err>;
    fn dyn_val(&mut self, value: &DynVal) -> Result<Self::Out, Self::Err>;
    fn option(&mut self, inner: Option<Self::Out>) -> Result<Self::Out, Self::Err>;
    fn result_ok(&mut self, inner: Self::Out) -> Result<Self::Out, Self::Err>;
    fn result_err(&mut self, inner: Self::Out) -> Result<Self::Out, Self::Err>;
    fn list(&mut self, items: Vec<Self::Out>) -> Result<Self::Out, Self::Err>;
    fn tuple(&mut self, items: Vec<Self::Out>) -> Result<Self::Out, Self::Err>;
    fn map(&mut self, entries: Vec<(&Key, Self::Out)>) -> Result<Self::Out, Self::Err>;
    fn set(&mut self, items: &OrdSet<Key>) -> Result<Self::Out, Self::Err>;
    fn record(&mut self, fields: Vec<(&Arc<str>, Self::Out)>) -> Result<Self::Out, Self::Err>;
    fn variant(
        &mut self,
        enum_name: &str,
        tag: &str,
        payload: Option<Self::Out>,
    ) -> Result<Self::Out, Self::Err>;
    fn pipe(&mut self, pipe: &Pipe) -> Result<Self::Out, Self::Err>;
    fn other(&mut self, val: &Value) -> Result<Self::Out, Self::Err>;
}

enum FoldExit<'a> {
    OptionSome,
    ResultOk,
    ResultErr,
    List(usize),
    Tuple(usize),
    Map(Vec<&'a Key>),
    Record(Vec<&'a Arc<str>>),
    VariantSome { enum_name: &'a str, tag: &'a str },
}

impl Value {
    /// Iteratively folds `self` bottom-up using a heap stack backed by the
    /// crate's traversal engine, safe for arbitrarily deep nested values
    /// without growing the call stack.
    pub fn try_fold_ref<F: ValueFolder>(&self, folder: &mut F) -> Result<F::Out, F::Err> {
        let mut walk: Traversal<&Value, FoldExit<'_>> = Traversal::new();
        let mut outputs: Vec<F::Out> = Vec::new();
        walk.enter(self);

        while let Some(ev) = walk.next() {
            match ev {
                Event::Enter(val) => match val {
                    Value::Unit => outputs.push(folder.unit()?),
                    Value::Int(v) => outputs.push(folder.int(*v)?),
                    Value::Float(v) => outputs.push(folder.float(*v)?),
                    Value::Bool(v) => outputs.push(folder.bool(*v)?),
                    Value::Text(v) => outputs.push(folder.text(v)?),
                    Value::Bytes(v) => outputs.push(folder.bytes(v)?),
                    Value::Opaque(v) => outputs.push(folder.opaque(v)?),
                    Value::Dyn(v) => outputs.push(folder.dyn_val(v)?),
                    Value::Option(None) => outputs.push(folder.option(None)?),
                    Value::Option(Some(inner)) => {
                        walk.exit(FoldExit::OptionSome);
                        walk.enter(inner.as_ref());
                    }
                    Value::Result(Ok(inner)) => {
                        walk.exit(FoldExit::ResultOk);
                        walk.enter(inner.as_ref());
                    }
                    Value::Result(Err(inner)) => {
                        walk.exit(FoldExit::ResultErr);
                        walk.enter(inner.as_ref());
                    }
                    Value::List(items) => {
                        let slice = items.as_slice();
                        walk.exit(FoldExit::List(slice.len()));
                        walk.enter_all(slice.iter());
                    }
                    Value::Tuple(items) => {
                        walk.exit(FoldExit::Tuple(items.len()));
                        walk.enter_all(items.iter());
                    }
                    Value::Map(entries) => {
                        let mut keys = Vec::with_capacity(entries.len());
                        let mut vals = Vec::with_capacity(entries.len());
                        for (k, v) in entries.iter() {
                            keys.push(k);
                            vals.push(v);
                        }
                        walk.exit(FoldExit::Map(keys));
                        walk.enter_all(vals);
                    }
                    Value::Set(items) => outputs.push(folder.set(items)?),
                    Value::Record(fields) => {
                        let mut names = Vec::with_capacity(fields.len());
                        let mut vals = Vec::with_capacity(fields.len());
                        for (k, v) in fields.iter() {
                            names.push(k);
                            vals.push(v);
                        }
                        walk.exit(FoldExit::Record(names));
                        walk.enter_all(vals);
                    }
                    Value::Variant(variant) => match &variant.payload {
                        None => {
                            outputs.push(folder.variant(&variant.enum_name, &variant.tag, None)?)
                        }
                        Some(payload) => {
                            walk.exit(FoldExit::VariantSome {
                                enum_name: &variant.enum_name,
                                tag: &variant.tag,
                            });
                            walk.enter(payload);
                        }
                    },
                    Value::Pipe(pipe) => outputs.push(folder.pipe(pipe)?),
                    Value::Char(_) | Value::Func(_) | Value::Lazy(_) => {
                        outputs.push(folder.other(val)?)
                    }
                },
                Event::Exit(exit) => {
                    let out = match exit {
                        FoldExit::OptionSome => {
                            let inner = outputs.pop().expect("option child output");
                            folder.option(Some(inner))?
                        }
                        FoldExit::ResultOk => {
                            let inner = outputs.pop().expect("result ok child output");
                            folder.result_ok(inner)?
                        }
                        FoldExit::ResultErr => {
                            let inner = outputs.pop().expect("result err child output");
                            folder.result_err(inner)?
                        }
                        FoldExit::List(n) => {
                            let items = outputs.split_off(outputs.len() - n);
                            folder.list(items)?
                        }
                        FoldExit::Tuple(n) => {
                            let items = outputs.split_off(outputs.len() - n);
                            folder.tuple(items)?
                        }
                        FoldExit::Map(keys) => {
                            let vals = outputs.split_off(outputs.len() - keys.len());
                            let entries = keys.into_iter().zip(vals).collect();
                            folder.map(entries)?
                        }
                        FoldExit::Record(names) => {
                            let vals = outputs.split_off(outputs.len() - names.len());
                            let fields = names.into_iter().zip(vals).collect();
                            folder.record(fields)?
                        }
                        FoldExit::VariantSome { enum_name, tag } => {
                            let payload = outputs.pop().expect("variant payload output");
                            folder.variant(enum_name, tag, Some(payload))?
                        }
                    };
                    outputs.push(out);
                }
            }
        }

        Ok(outputs.pop().expect("fold root output"))
    }
}

/// Structural equality. Scalars compare by value, floats as `f64` (so a NaN
/// equals nothing), and containers of one kind by their children in order:
/// record fields and map entries by key and value, variants by enum name,
/// tag and payload. Two maps sharing their root are equal without looking at
/// their entries. Functions and pipes are never equal.
///
/// Values nested at any depth compare on a bounded stack: two scalars or a
/// map with itself compare in place, and containers on an equality walk of
/// the traversal engine that stops at the first difference.
impl PartialEq for Value {
    #[inline]
    fn eq(&self, other: &Value) -> bool {
        match shallow_eq(self, other) {
            Some(equal) => equal,
            None => equal_from(|walk| descend(self, other, walk)),
        }
    }
}

/// The value pairs an equality walk has still to compare.
type EqWalk<'a> = Traversal<(&'a Value, &'a Value), Infallible>;

/// Whether `a` and `b` are equal, when that shows without their children:
/// scalars, kinds that differ, empty options, sets and maps sharing their
/// root. `None` for two containers of one kind, whose children decide.
#[inline]
fn shallow_eq(a: &Value, b: &Value) -> Option<bool> {
    let equal = match (a, b) {
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Char(a), Value::Char(b)) => a == b,
        (Value::Text(a), Value::Text(b)) => a == b,
        (Value::Bytes(a), Value::Bytes(b)) => a == b,
        (Value::Opaque(a), Value::Opaque(b)) => a == b,
        (Value::Dyn(a), Value::Dyn(b)) => Arc::ptr_eq(a, b) || a == b,
        (Value::Unit, Value::Unit) | (Value::Option(None), Value::Option(None)) => true,
        (Value::Set(a), Value::Set(b)) => a == b,
        (Value::Map(a), Value::Map(b)) if a.ptr_eq(b) => true,
        (Value::List(_), Value::List(_))
        | (Value::Tuple(_), Value::Tuple(_))
        | (Value::Map(_), Value::Map(_))
        | (Value::Record(_), Value::Record(_))
        | (Value::Option(Some(_)), Value::Option(Some(_)))
        | (Value::Result(Ok(_)), Value::Result(Ok(_)))
        | (Value::Result(Err(_)), Value::Result(Err(_)))
        | (Value::Variant(_), Value::Variant(_)) => return None,
        _ => false,
    };
    Some(equal)
}

/// Runs an equality walk: `start` compares the first level and schedules
/// the child pairs it leaves open, and each scheduled pair is compared in
/// turn, scheduling its own open children, until a difference or none is
/// left. A level whose children are all scalars schedules nothing, so the
/// walk's stack allocates only for values nested two containers deep.
fn equal_from<'a>(start: impl FnOnce(&mut EqWalk<'a>) -> bool) -> bool {
    let mut walk = Traversal::new();
    if !start(&mut walk) {
        return false;
    }
    while let Some(event) = walk.next() {
        let (a, b) = match event {
            Event::Enter(pair) => pair,
            Event::Exit(never) => match never {},
        };
        if !descend(a, b, &mut walk) {
            return false;
        }
    }
    true
}

/// Compares two containers of one kind on their own level (lengths, keys,
/// variant names, children [`shallow_eq`] settles) and schedules the child
/// pairs left open; `false` on a difference on this level.
fn descend<'a>(a: &'a Value, b: &'a Value, walk: &mut EqWalk<'a>) -> bool {
    match (a, b) {
        (Value::List(a), Value::List(b)) => schedule_all(a.as_slice(), b.as_slice(), walk),
        (Value::Tuple(a), Value::Tuple(b)) => schedule_all(a, b, walk),
        (Value::Map(a), Value::Map(b)) => {
            a.len() == b.len() && schedule_entries(a.iter(), b.iter(), walk)
        }
        (Value::Record(a), Value::Record(b)) => {
            a.len() == b.len() && schedule_entries(a.iter(), b.iter(), walk)
        }
        (Value::Option(Some(a)), Value::Option(Some(b))) => schedule(a, b, walk),
        (Value::Result(Ok(a)), Value::Result(Ok(b)))
        | (Value::Result(Err(a)), Value::Result(Err(b))) => schedule(a, b, walk),
        (Value::Variant(a), Value::Variant(b)) => {
            a.enum_name == b.enum_name
                && a.tag == b.tag
                && match (&a.payload, &b.payload) {
                    (None, None) => true,
                    (Some(a), Some(b)) => schedule(a, b, walk),
                    _ => false,
                }
        }
        _ => shallow_eq(a, b).unwrap_or(false),
    }
}

fn schedule<'a>(a: &'a Value, b: &'a Value, walk: &mut EqWalk<'a>) -> bool {
    shallow_eq(a, b).unwrap_or_else(|| {
        walk.enter((a, b));
        true
    })
}

fn schedule_all<'a>(a: &'a [Value], b: &'a [Value], walk: &mut EqWalk<'a>) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| schedule(a, b, walk))
}

fn schedule_entries<'a, K: PartialEq + 'a>(
    a: impl Iterator<Item = (&'a K, &'a Value)>,
    b: impl Iterator<Item = (&'a K, &'a Value)>,
    walk: &mut EqWalk<'a>,
) -> bool {
    a.zip(b)
        .all(|((ka, a), (kb, b))| ka == kb && schedule(a, b, walk))
}

impl From<i64> for Value {
    fn from(n: i64) -> Value {
        Value::Int(n)
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Value {
        Value::Float(n)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::text(s)
    }
}

impl From<()> for Value {
    fn from(_: ()) -> Value {
        Value::Unit
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut cur = self;
        let mut closes = 0usize;
        loop {
            match cur {
                Key::Int(n) => {
                    write!(f, "{n}")?;
                    break;
                }
                Key::Bool(b) => {
                    write!(f, "{b}")?;
                    break;
                }
                Key::Char(c) => {
                    write_char(f, *c)?;
                    break;
                }
                Key::Text(s) => {
                    write!(f, "{s:?}")?;
                    break;
                }
                Key::Bytes(b) => {
                    write!(f, "#<bytes len={}>", b.len())?;
                    break;
                }
                Key::Opaque(o) => {
                    write!(f, "#<{}>", o.tag())?;
                    break;
                }
                Key::Variant(v) => match &v.payload {
                    None => {
                        write!(f, "{}/{}", v.enum_name, v.tag)?;
                        break;
                    }
                    Some(next) => {
                        write!(f, "({}/{} ", v.enum_name, v.tag)?;
                        closes += 1;
                        cur = next;
                    }
                },
            }
        }
        for _ in 0..closes {
            f.write_str(")")?;
        }
        Ok(())
    }
}

fn write_char(f: &mut fmt::Formatter<'_>, c: char) -> fmt::Result {
    match c {
        ' ' => f.write_str("\\space"),
        '\n' => f.write_str("\\newline"),
        '\t' => f.write_str("\\tab"),
        c => write!(f, "\\{c}"),
    }
}

#[cfg(test)]
mod pipe_drop_tests {
    use super::*;

    const SMALL_STACK_BYTES: usize = 256 * 1024;
    const DEEP_CHAIN: usize = 2000;

    fn run_on_small_stack(name: &str, f: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .name(name.into())
            .stack_size(SMALL_STACK_BYTES)
            .spawn(f)
            .expect("spawn 256 KiB thread")
            .join()
            .expect("thread completed without panic");
    }

    #[test]
    fn given_2000_deep_merge_pipe_val_when_dropped_on_256k_stack_then_it_does_not_overflow() {
        run_on_small_stack("drop-deep-merge", || {
            let mut pipe = PipeVal::new(PipeHead::Once(Value::Int(0)));
            for i in 1..=DEEP_CHAIN {
                let leaf = Arc::new(PipeVal::new(PipeHead::Once(Value::Int(i as i64))));
                pipe = PipeVal::new(PipeHead::Merge(vec![Arc::new(pipe), leaf]));
            }
            drop(pipe);
        });
    }

    #[test]
    fn given_2000_deep_zip_pipe_val_when_dropped_on_256k_stack_then_it_does_not_overflow() {
        run_on_small_stack("drop-deep-zip", || {
            let mut pipe = PipeVal::new(PipeHead::Once(Value::Int(0)));
            for i in 1..=DEEP_CHAIN {
                let leaf = Arc::new(PipeVal::new(PipeHead::Once(Value::Int(i as i64))));
                pipe = PipeVal::new(PipeHead::Zip(Arc::new(pipe), leaf));
            }
            drop(pipe);
        });
    }

    #[test]
    fn given_2000_deep_once_pipe_val_when_dropped_on_256k_stack_then_it_does_not_overflow() {
        run_on_small_stack("drop-deep-once-pipe", || {
            let mut pipe = PipeVal::new(PipeHead::Once(Value::Int(0)));
            for _ in 0..DEEP_CHAIN {
                pipe = PipeVal::new(PipeHead::Once(Value::Pipe(Pipe(Arc::new(pipe)))));
            }
            drop(pipe);
        });
    }

    #[test]
    fn given_2000_deep_closure_pipe_chain_when_dropped_on_256k_stack_then_it_does_not_overflow() {
        run_on_small_stack("drop-deep-closure-pipe", || {
            let mut value = Value::Int(0);
            for _ in 0..DEEP_CHAIN {
                let pipe = Pipe(Arc::new(PipeVal::new(PipeHead::Once(value))));
                let closure = Func(Callable::Closure {
                    chunk_id: 0,
                    captures: Captures::new(vec![Value::Pipe(pipe)]),
                });
                value = Value::Func(closure);
            }
            drop(value);
        });
    }
}

#[cfg(test)]
mod record_tests {
    use super::*;

    fn make_rec(pairs: &[(&str, Value)]) -> Value {
        let mut fields = BTreeMap::new();
        for (k, v) in pairs {
            fields.insert(Arc::from(*k), v.clone());
        }
        Value::record(fields)
    }

    #[test]
    fn given_record_with_unsorted_inserts_when_displayed_and_compared_then_keys_are_sorted_and_structural_eq_holds(
    ) {
        let r1 = make_rec(&[("name", Value::text("ada")), ("age", Value::Int(30))]);
        let r2 = make_rec(&[("age", Value::Int(30)), ("name", Value::text("ada"))]);
        let r3 = make_rec(&[("age", Value::Int(31)), ("name", Value::text("ada"))]);

        assert_eq!(r1, r2);
        assert_ne!(r1, r3);
        assert_eq!(r1.type_name(), "record");
        assert_eq!(format!("{r1}"), "{:age 30, :name \"ada\"}");
    }

    #[test]
    fn given_record_value_when_heap_bytes_checked_then_it_accounts_for_keys_and_nested_values() {
        let inner = make_rec(&[("city", Value::text("paris"))]);
        let outer = make_rec(&[("addr", inner.clone()), ("id", Value::Int(7))]);
        let word = std::mem::size_of::<Value>();
        let expected_inner = word * 2 + "city".len() + "paris".len();
        let expected_outer = (word * 2 + "addr".len() + expected_inner) + (word * 2 + "id".len());

        assert_eq!(inner.heap_bytes(), expected_inner);
        assert_eq!(outer.heap_bytes(), expected_outer);
    }

    #[test]
    fn given_2000_deep_closure_record_chain_when_dropped_on_256k_stack_then_it_does_not_overflow() {
        std::thread::Builder::new()
            .name("drop-deep-closure-record".into())
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut value = Value::Int(0);
                for _ in 0..2000 {
                    let rec = make_rec(&[("next", value)]);
                    let closure = Func(Callable::Closure {
                        chunk_id: 0,
                        captures: Captures::new(vec![rec]),
                    });
                    value = Value::Func(closure);
                }
                drop(value);
            })
            .expect("spawn 256 KiB thread")
            .join()
            .expect("thread completed without panic");
    }
}

#[cfg(test)]
mod variant_tests {
    use super::*;
    use crate::budget::{Budget, BudgetExceeded};
    use std::cell::Cell;

    struct CapBudget {
        limit: usize,
        used: Cell<usize>,
    }

    impl CapBudget {
        fn new(limit: usize) -> Self {
            Self {
                limit,
                used: Cell::new(0),
            }
        }
    }

    impl Budget for CapBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            let next = self.used.get().saturating_add(bytes);
            if next > self.limit {
                return Err(BudgetExceeded);
            }
            self.used.set(next);
            Ok(())
        }

        fn release(&self, bytes: usize) {
            self.used.set(self.used.get().saturating_sub(bytes));
        }
    }

    #[test]
    fn given_variants_when_compared_and_displayed_then_structural_eq_and_formatting_hold() {
        let pending = Value::variant("Event", "Pending", None);
        let pending_same = Value::Variant(Arc::new(VariantVal {
            enum_name: Arc::from("Event"),
            tag: Arc::from("Pending"),
            ordinal: 0,
            payload: None,
        }));
        assert_eq!(std::mem::size_of::<Value>(), 32);
        let other_enum = Value::variant("OtherEvent", "Pending", None);
        let other_tag = Value::variant("Event", "Done", None);
        let signup_a = Value::variant("Event", "Signup", Some(Value::text("ada@example.test")));
        let signup_b = Value::variant("Event", "Signup", Some(Value::text("ada@example.test")));
        let signup_c = Value::variant("Event", "Signup", Some(Value::text("grace@example.test")));

        assert_eq!(pending, pending_same);
        assert_ne!(pending, other_enum);
        assert_ne!(pending, other_tag);
        assert_ne!(pending, signup_a);
        assert_eq!(signup_a, signup_b);
        assert_ne!(signup_a, signup_c);

        assert_eq!(pending.type_name(), "variant");
        assert_eq!(signup_a.type_name(), "variant");
        assert_eq!(format!("{pending}"), "Event/Pending");
        assert_eq!(format!("{signup_a}"), "(Event/Signup \"ada@example.test\")");
    }

    #[test]
    fn given_variant_when_charged_to_budget_then_heap_bytes_triggers_budget_exceeded() {
        let unit = Value::variant("Event", "Pending", None);
        let payload = Value::variant("Event", "Signup", Some(Value::text("ada@example.test")));
        let word = std::mem::size_of::<Value>();

        let expected_unit = "Event".len() + "Pending".len();
        let expected_payload = "Event".len() + "Signup".len() + word + "ada@example.test".len();

        assert_eq!(unit.heap_bytes(), expected_unit);
        assert_eq!(payload.heap_bytes(), expected_payload);

        let tight = CapBudget::new(expected_payload - 1);
        assert_eq!(tight.charge(payload.heap_bytes()), Err(BudgetExceeded));

        let exact = CapBudget::new(expected_payload);
        assert_eq!(exact.charge(payload.heap_bytes()), Ok(()));
    }

    #[test]
    fn given_2000_deep_closure_variant_chain_when_dropped_on_256k_stack_then_it_does_not_overflow()
    {
        std::thread::Builder::new()
            .name("drop-deep-closure-variant".into())
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut value = Value::Int(0);
                for _ in 0..2000 {
                    let wrapped = Value::variant("Wrap", "Next", Some(value));
                    let closure = Func(Callable::Closure {
                        chunk_id: 0,
                        captures: Captures::new(vec![wrapped]),
                    });
                    value = Value::Func(closure);
                }
                drop(value);
            })
            .expect("spawn 256 KiB thread")
            .join()
            .expect("thread completed without panic");
    }
}

#[cfg(test)]
mod into_list_tests {
    use super::*;

    #[test]
    fn given_a_list_owned_alone_when_into_list_then_the_list_stays_owned_alone() {
        let list = Value::list(vec![Value::Int(1)])
            .into_list()
            .expect("a list");

        assert!(list.is_unique());
    }

    #[test]
    fn given_a_list_shared_with_a_clone_when_into_list_then_it_stays_shared_until_the_clone_drops()
    {
        let value = Value::list(vec![Value::Int(1)]);
        let other = value.clone();

        let list = value.into_list().expect("a list");

        assert!(!list.is_unique());
        drop(other);
        assert!(list.is_unique());
    }
}

#[cfg(test)]
mod opaque_tests {
    use super::*;
    use crate::budget::{Budget, BudgetExceeded};
    use std::cell::Cell;

    struct CapBudget {
        limit: usize,
        used: Cell<usize>,
    }

    impl CapBudget {
        fn new(limit: usize) -> Self {
            Self {
                limit,
                used: Cell::new(0),
            }
        }
    }

    impl Budget for CapBudget {
        fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
            let next = self.used.get().saturating_add(bytes);
            if next > self.limit {
                return Err(BudgetExceeded);
            }
            self.used.set(next);
            Ok(())
        }

        fn release(&self, bytes: usize) {
            self.used.set(self.used.get().saturating_sub(bytes));
        }
    }

    #[test]
    fn given_opaque_val_when_constructed_then_tag_bytes_eq_and_ord_work() {
        let a = OpaqueVal::new("Decimal", vec![0x01, 0x02]);
        let a_same = OpaqueVal::new("Decimal", [0x01u8, 0x02]);
        let b = OpaqueVal::new("Decimal", vec![0x01, 0x03]);
        let other_tag = OpaqueVal::new("Uuid", vec![0x01, 0x02]);

        assert_eq!(a.tag(), "Decimal");
        assert_eq!(a.bytes(), &[0x01, 0x02]);
        assert_eq!(a, a_same);
        assert_eq!(a.clone(), a);
        assert_ne!(a, b);
        assert_ne!(a, other_tag);
        assert!(a < b);
        assert!(a < other_tag);
        assert!(format!("{a:?}").contains("Decimal"));
    }

    #[test]
    fn given_value_opaque_bytes_when_inspected_then_accessors_and_eq_enforce_nominal_tag() {
        let d1 = Value::opaque_bytes("Decimal", vec![1u8, 2, 3]);
        let d2 = Value::opaque_bytes("Decimal", &[1u8, 2, 3][..]);
        let d3 = Value::opaque_bytes("Decimal", vec![1u8, 2, 4]);
        let u1 = Value::opaque_bytes("Uuid", vec![1u8, 2, 3]);

        assert_eq!(d1.type_name(), "opaque");
        assert_eq!(d1.opaque_tag(), Some("Decimal"));
        assert_eq!(d1.as_opaque_bytes("Decimal"), Some(&[1u8, 2, 3][..]));
        assert_eq!(d1.as_opaque_bytes("Uuid"), None);
        assert_eq!(Value::Int(1).opaque_tag(), None);
        assert_eq!(Value::Int(1).as_opaque_bytes("Decimal"), None);

        assert_eq!(d1, d2);
        assert_ne!(d1, d3);
        assert_ne!(d1, u1);
        assert_ne!(d1, Value::text("Decimal"));
    }

    #[test]
    fn given_opaque_value_and_key_when_displayed_then_output_is_redacted_without_raw_bytes() {
        let secret = b"super-secret-token-42";
        let val = Value::opaque_bytes("SecretToken", secret.as_slice());
        let ns_val = Value::opaque_bytes("pg/timestamptz", secret.as_slice());

        let shown = format!("{val}");
        assert_eq!(shown, "#<SecretToken>");
        assert!(!shown.contains("super-secret"));

        let ns_shown = format!("{ns_val}");
        assert_eq!(ns_shown, "#<pg/timestamptz>");
        assert!(!ns_shown.contains("super-secret"));

        let key = val.key().expect("opaque converts to key");
        let key_shown = format!("{key}");
        assert_eq!(key_shown, "#<SecretToken>");
        assert!(!key_shown.contains("super-secret"));

        let map_val = Value::map([(key.clone(), val.clone())]);
        let map_shown = format!("{map_val}");
        assert_eq!(map_shown, "{#<SecretToken> #<SecretToken>}");
        assert!(!map_shown.contains("super-secret"));

        let set_val = Value::set([key]);
        let set_shown = format!("{set_val}");
        assert_eq!(set_shown, "#{#<SecretToken>}");
        assert!(!set_shown.contains("super-secret"));
    }

    #[test]
    fn given_opaque_values_when_compared_then_matching_tag_orders_bytes_and_mismatch_is_none() {
        let low = Value::opaque_bytes("Decimal", vec![0x00, 0x01]);
        let high = Value::opaque_bytes("Decimal", vec![0x00, 0x02]);
        let same = Value::opaque_bytes("Decimal", vec![0x00, 0x01]);
        let other = Value::opaque_bytes("Uuid", vec![0x00, 0x01]);

        assert_eq!(low.compare(&high), Some(Ordering::Less));
        assert_eq!(high.compare(&low), Some(Ordering::Greater));
        assert_eq!(low.compare(&same), Some(Ordering::Equal));
        assert_eq!(low.compare(&other), None);
        assert_eq!(low.compare(&Value::Int(0)), None);
    }

    #[test]
    fn given_opaque_value_when_heap_bytes_measured_then_struct_tag_and_payload_are_counted() {
        let payload = vec![0xABu8; 64];
        let val = Value::opaque_bytes("Timestamp", payload);
        let expected = std::mem::size_of::<OpaqueVal>() + "Timestamp".len() + 64;

        assert_eq!(val.heap_bytes(), expected);

        let exact = CapBudget::new(expected);
        assert_eq!(exact.charge(val.heap_bytes()), Ok(()));

        let tight = CapBudget::new(expected - 1);
        assert!(tight.charge(val.heap_bytes()).is_err());

        let wrapped = Value::list(vec![val.clone()]);
        assert_eq!(
            wrapped.heap_bytes(),
            std::mem::size_of::<Value>() + expected
        );

        let key = val.key().expect("opaque key");
        let in_set = Value::set([key.clone()]);
        assert_eq!(in_set.heap_bytes(), std::mem::size_of::<Value>() + expected);

        let in_map = Value::map([(key, Value::Int(1))]);
        assert_eq!(
            in_map.heap_bytes(),
            std::mem::size_of::<Value>() * 2 + expected
        );
    }

    #[test]
    fn given_opaque_keys_when_used_in_ordmap_and_ordset_then_lookup_and_roundtrip_work() {
        let k1 = Key::Opaque(Arc::new(OpaqueVal::new("Uuid", vec![0u8, 1])));
        let k2 = Key::Opaque(Arc::new(OpaqueVal::new("Uuid", vec![0u8, 2])));
        let k_other = Key::Opaque(Arc::new(OpaqueVal::new("Other", vec![0u8, 1])));

        assert_eq!(k1.to_value(), Value::opaque_bytes("Uuid", vec![0u8, 1]));
        assert_eq!(k1.to_value().key(), Some(k1.clone()));

        let mut map = OrdMap::new();
        map.insert(k1.clone(), Value::Int(10));
        map.insert(k2.clone(), Value::Int(20));
        map.insert(k_other.clone(), Value::Int(30));
        assert_eq!(map.get(&k1), Some(&Value::Int(10)));
        assert_eq!(map.get(&k2), Some(&Value::Int(20)));
        assert_eq!(map.get(&k_other), Some(&Value::Int(30)));

        let mut set = OrdSet::new();
        set.insert(k1.clone());
        set.insert(k2.clone());
        assert!(set.contains(&k1));
        assert!(set.contains(&k2));
        assert!(!set.contains(&k_other));
    }

    #[test]
    fn given_deeply_nested_opaque_value_when_dropped_on_256k_stack_then_it_frees_without_overflow()
    {
        let inner = Arc::new(OpaqueVal::new("Blob", vec![0xFFu8; 16]));
        let keep = Arc::clone(&inner);

        std::thread::Builder::new()
            .name("drop-deep-opaque".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let key = Key::Opaque(Arc::clone(&inner));
                let mut value = Value::Opaque(inner);
                for _ in 0..2000 {
                    value = Value::map([(key.clone(), Value::list(vec![value]))]);
                }
                drop(value);
            })
            .expect("spawn 256 KiB thread")
            .join()
            .expect("thread completed without panic");

        assert_eq!(Arc::strong_count(&keep), 1);
    }

    #[test]
    fn given_opaque_value_when_folded_with_value_folder_then_opaque_method_is_invoked() {
        struct OpaqueTagFolder;

        impl ValueFolder for OpaqueTagFolder {
            type Out = String;
            type Err = Infallible;

            fn unit(&mut self) -> Result<Self::Out, Self::Err> {
                Ok("unit".to_string())
            }
            fn int(&mut self, v: i64) -> Result<Self::Out, Self::Err> {
                Ok(v.to_string())
            }
            fn float(&mut self, v: f64) -> Result<Self::Out, Self::Err> {
                Ok(v.to_string())
            }
            fn bool(&mut self, v: bool) -> Result<Self::Out, Self::Err> {
                Ok(v.to_string())
            }
            fn text(&mut self, v: &Arc<str>) -> Result<Self::Out, Self::Err> {
                Ok(v.to_string())
            }
            fn bytes(&mut self, v: &Arc<[u8]>) -> Result<Self::Out, Self::Err> {
                Ok(format!("bytes:{}", v.len()))
            }
            fn opaque(&mut self, v: &Arc<OpaqueVal>) -> Result<Self::Out, Self::Err> {
                Ok(format!("opaque:{}:{}", v.tag(), v.bytes().len()))
            }
            fn dyn_val(&mut self, v: &DynVal) -> Result<Self::Out, Self::Err> {
                Ok(format!("dyn:{}", v.kind_name()))
            }
            fn option(&mut self, inner: Option<Self::Out>) -> Result<Self::Out, Self::Err> {
                Ok(inner.unwrap_or_else(|| "none".to_string()))
            }
            fn result_ok(&mut self, inner: Self::Out) -> Result<Self::Out, Self::Err> {
                Ok(format!("ok:{inner}"))
            }
            fn result_err(&mut self, inner: Self::Out) -> Result<Self::Out, Self::Err> {
                Ok(format!("err:{inner}"))
            }
            fn list(&mut self, items: Vec<Self::Out>) -> Result<Self::Out, Self::Err> {
                Ok(format!("[{}]", items.join(",")))
            }
            fn tuple(&mut self, items: Vec<Self::Out>) -> Result<Self::Out, Self::Err> {
                Ok(format!("({})", items.join(",")))
            }
            fn map(&mut self, entries: Vec<(&Key, Self::Out)>) -> Result<Self::Out, Self::Err> {
                Ok(format!("map:{}", entries.len()))
            }
            fn set(&mut self, items: &OrdSet<Key>) -> Result<Self::Out, Self::Err> {
                Ok(format!("set:{}", items.len()))
            }
            fn record(
                &mut self,
                fields: Vec<(&Arc<str>, Self::Out)>,
            ) -> Result<Self::Out, Self::Err> {
                Ok(format!("rec:{}", fields.len()))
            }
            fn variant(
                &mut self,
                enum_name: &str,
                tag: &str,
                payload: Option<Self::Out>,
            ) -> Result<Self::Out, Self::Err> {
                Ok(format!("{enum_name}/{tag}:{payload:?}"))
            }
            fn pipe(&mut self, _: &Pipe) -> Result<Self::Out, Self::Err> {
                Ok("pipe".to_string())
            }
            fn other(&mut self, _: &Value) -> Result<Self::Out, Self::Err> {
                Ok("other".to_string())
            }
        }

        let val = Value::list(vec![
            Value::opaque_bytes("Uuid", vec![1u8, 2, 3, 4]),
            Value::Int(7),
        ]);
        let mut folder = OpaqueTagFolder;
        let out = val.try_fold_ref(&mut folder).expect("fold succeeds");
        assert_eq!(out, "[opaque:Uuid:4,7]");
    }

    #[test]
    fn given_variant_key_when_ordered_and_used_in_map_and_set_then_declaration_order_holds() {
        let low = Key::variant_with_ordinal("Priority", "Low", 0, None);
        let med = Key::variant_with_ordinal("Priority", "Medium", 1, None);
        let high = Key::variant_with_ordinal("Priority", "High", 2, None);
        assert!(low < med);
        assert!(med < high);
        assert!(low < high);
        assert_eq!(low, Key::variant("Priority", "Low", None));
        assert_eq!(low.to_string(), "Priority/Low");

        let p1 = Key::variant_with_ordinal("Tag", "Num", 1, Some(Key::Int(1)));
        let p2 = Key::variant_with_ordinal("Tag", "Num", 1, Some(Key::Int(2)));
        assert!(p1 < p2);
        assert_eq!(p1.to_string(), "(Tag/Num 1)");

        let mut map = OrdMap::new();
        map.insert(high.clone(), Value::Int(3));
        map.insert(low.clone(), Value::Int(1));
        map.insert(med.clone(), Value::Int(2));
        let keys: Vec<Key> = map.keys().cloned().collect();
        assert_eq!(keys, vec![low.clone(), med.clone(), high.clone()]);

        let mut set = OrdSet::new();
        set.insert(high.clone());
        set.insert(low.clone());
        set.insert(med.clone());
        let items: Vec<Key> = set.iter().cloned().collect();
        assert_eq!(items, vec![low, med, high]);

        let host_a = Key::variant("E", "A", None);
        let host_b = Key::variant("E", "B", None);
        assert_ne!(host_a, host_b);
        assert!(host_a < host_b);
    }

    #[test]
    fn given_variant_value_when_converted_to_key_and_compared_then_rules_hold() {
        let vm_med = Value::variant_with_ordinal("Priority", "Medium", 1, None);
        let host_med = Value::variant("Priority", "Medium", None);
        assert_eq!(vm_med, host_med);

        let low = Value::variant_with_ordinal("Priority", "Low", 0, None);
        let high = Value::variant_with_ordinal("Priority", "High", 2, None);
        assert_eq!(low.compare(&vm_med), Some(Ordering::Less));
        assert_eq!(vm_med.compare(&high), Some(Ordering::Less));
        assert_eq!(high.compare(&low), Some(Ordering::Greater));

        let other_enum = Value::variant_with_ordinal("Other", "Low", 0, None);
        assert_eq!(low.compare(&other_enum), None);

        let nested_a = Value::variant_with_ordinal(
            "Wrap",
            "Wrap",
            0,
            Some(Value::variant_with_ordinal(
                "Num",
                "Val",
                1,
                Some(Value::Int(10)),
            )),
        );
        let nested_b = Value::variant_with_ordinal(
            "Wrap",
            "Wrap",
            0,
            Some(Value::variant_with_ordinal(
                "Num",
                "Val",
                1,
                Some(Value::Int(20)),
            )),
        );
        assert_eq!(nested_a.compare(&nested_b), Some(Ordering::Less));

        let k = nested_a.key().expect("keyable nested variant");
        assert_eq!(k.to_value(), nested_a);

        let non_keyable = Value::variant("Bad", "List", Some(Value::list(vec![Value::Int(1)])));
        assert_eq!(non_keyable.key(), None);
        assert_eq!(non_keyable.compare(&non_keyable), None);
    }

    #[test]
    fn given_deep_variant_key_when_operated_on_256_kib_thread_then_no_stack_overflow() {
        const SMALL_STACK: usize = 256 * 1024;
        const DEPTH: usize = 20_000;
        std::thread::Builder::new()
            .name("deep-variant-key".into())
            .stack_size(SMALL_STACK)
            .spawn(|| {
                let mut a = Key::Int(1);
                let mut b = Key::Int(2);
                for _ in 0..DEPTH {
                    a = Key::variant_with_ordinal("Wrap", "Wrap", 0, Some(a));
                    b = Key::variant_with_ordinal("Wrap", "Wrap", 0, Some(b));
                }
                let a_clone = a.clone();
                assert_eq!(a, a_clone);
                assert_ne!(a, b);
                assert_eq!(a.cmp(&b), Ordering::Less);
                let disp = a.to_string();
                assert!(disp.starts_with("(Wrap/Wrap "));
                let dbg = format!("{a:?}");
                assert!(dbg.starts_with("Variant("));
                let val_a = a.to_value();
                let val_b = b.to_value();
                assert_eq!(val_a.compare(&val_b), Some(Ordering::Less));
                let round = val_a.key().expect("round-trip key");
                assert_eq!(round, a);
                drop(round);
                drop(val_a);
                drop(val_b);
                drop(a_clone);
                drop(a);
                drop(b);
            })
            .expect("spawn 256 KiB thread")
            .join()
            .expect("thread completed without panic");
    }

    #[test]
    fn given_bytes_value_when_compared_displayed_keyed_sized_and_folded_then_rules_hold() {
        let empty = Value::bytes([]);
        let a = Value::bytes([1u8, 2, 3]);
        let a2 = Value::bytes([1u8, 2, 3]);
        let b = Value::bytes([1u8, 2, 4]);

        assert_eq!(a.type_name(), "bytes");
        assert_eq!(a.as_bytes(), Some([1u8, 2, 3].as_slice()));
        assert_eq!(Value::Int(1).as_bytes(), None);
        assert_eq!(a, a2);
        assert_ne!(a, b);
        assert_eq!(a.compare(&a2), Some(Ordering::Equal));
        assert_eq!(a.compare(&b), Some(Ordering::Less));
        assert_eq!(b.compare(&a), Some(Ordering::Greater));
        assert_eq!(a.compare(&Value::text("abc")), None);

        assert_eq!(empty.to_string(), "#<bytes len=0>");
        assert_eq!(a.to_string(), "#<bytes len=3>");
        assert_eq!(a.heap_bytes(), 3);
        assert_eq!(empty.heap_bytes(), 0);

        let ka = a.key().expect("bytes value is keyable");
        let kb = b.key().expect("bytes value is keyable");
        assert_eq!(ka.to_value(), a);
        assert_eq!(ka.cmp(&kb), Ordering::Less);
        assert_eq!(ka.to_string(), "#<bytes len=3>");

        let map_val = Value::map([(ka.clone(), Value::Int(10)), (kb.clone(), Value::Int(20))]);
        assert!(map_val.heap_bytes() >= 6);
        let set_val = Value::set([ka, kb]);
        assert!(set_val.heap_bytes() >= 6);

        struct BytesFolder;
        impl ValueFolder for BytesFolder {
            type Out = String;
            type Err = ();

            fn unit(&mut self) -> Result<String, ()> {
                Ok("unit".into())
            }
            fn int(&mut self, v: i64) -> Result<String, ()> {
                Ok(v.to_string())
            }
            fn float(&mut self, v: f64) -> Result<String, ()> {
                Ok(v.to_string())
            }
            fn bool(&mut self, v: bool) -> Result<String, ()> {
                Ok(v.to_string())
            }
            fn text(&mut self, v: &Arc<str>) -> Result<String, ()> {
                Ok(v.to_string())
            }
            fn bytes(&mut self, v: &Arc<[u8]>) -> Result<String, ()> {
                Ok(format!("bytes:{}", v.len()))
            }
            fn opaque(&mut self, v: &Arc<OpaqueVal>) -> Result<String, ()> {
                Ok(v.tag().to_string())
            }
            fn dyn_val(&mut self, v: &DynVal) -> Result<String, ()> {
                Ok(v.kind_name().to_string())
            }
            fn option(&mut self, _: Option<String>) -> Result<String, ()> {
                Ok("opt".into())
            }
            fn result_ok(&mut self, _: String) -> Result<String, ()> {
                Ok("ok".into())
            }
            fn result_err(&mut self, _: String) -> Result<String, ()> {
                Ok("err".into())
            }
            fn list(&mut self, _: Vec<String>) -> Result<String, ()> {
                Ok("list".into())
            }
            fn tuple(&mut self, _: Vec<String>) -> Result<String, ()> {
                Ok("tuple".into())
            }
            fn map(&mut self, _: Vec<(&Key, String)>) -> Result<String, ()> {
                Ok("map".into())
            }
            fn set(&mut self, _: &OrdSet<Key>) -> Result<String, ()> {
                Ok("set".into())
            }
            fn record(&mut self, _: Vec<(&Arc<str>, String)>) -> Result<String, ()> {
                Ok("record".into())
            }
            fn variant(&mut self, _: &str, _: &str, _: Option<String>) -> Result<String, ()> {
                Ok("variant".into())
            }
            fn pipe(&mut self, _: &Pipe) -> Result<String, ()> {
                Ok("pipe".into())
            }
            fn other(&mut self, _: &Value) -> Result<String, ()> {
                Ok("other".into())
            }
        }

        assert_eq!(a.try_fold_ref(&mut BytesFolder), Ok("bytes:3".to_string()));
    }

    #[test]
    fn given_result_value_when_cloned_then_shares_inner_allocation() {
        let ok = Value::ok(Value::Int(42));
        let ok_clone = ok.clone();
        let (Value::Result(Ok(a)), Value::Result(Ok(b))) = (&ok, &ok_clone) else {
            unreachable!();
        };
        assert!(
            std::ptr::eq(&**a as *const Value, &**b as *const Value),
            "cloning Value::Result(Ok) should share the inner allocation"
        );

        let err = Value::err(Value::text("boom"));
        let err_clone = err.clone();
        let (Value::Result(Err(c)), Value::Result(Err(d))) = (&err, &err_clone) else {
            unreachable!();
        };
        assert!(
            std::ptr::eq(&**c as *const Value, &**d as *const Value),
            "cloning Value::Result(Err) should share the inner allocation"
        );
    }

    #[test]
    fn given_record_val_when_built_from_same_literal_shape_then_shares_shape_and_fits_32_bytes() {
        assert_eq!(std::mem::size_of::<Value>(), 32);
        let f = crate::declare("mk", "(fn [n] {:id n :sq (* n n) :tag \"row\"})").unwrap();
        let limits = crate::Limits::unbounded(10_000);
        let r1 = f
            .call(&[Value::Int(1)], &limits)
            .result
            .unwrap()
            .into_record()
            .unwrap();
        let r2 = f
            .call(&[Value::Int(2)], &limits)
            .result
            .unwrap()
            .into_record()
            .unwrap();
        assert!(r1.shares_shape(&r2));
        assert_eq!(r1.get("id"), Some(&Value::Int(1)));
        assert_eq!(r2.get("sq"), Some(&Value::Int(4)));
    }
}

#[cfg(test)]
mod walk_tests;
