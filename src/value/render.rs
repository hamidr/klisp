//! `Display` for [`Value`] and `Debug` for every recursive value-holding
//! type, on walks of the traversal engine: a value nested at any depth is
//! written with one heap frame per open container and no stack per level.
//! `Debug` writes exactly what `#[derive(Debug)]` wrote, in plain and
//! alternate (`{:#?}`) form, and passes the caller's flags to every leaf.

use super::{write_char, Child, Children, Key, ListVal, OpaqueVal, Value, VariantKey, VariantVal};
use super::{Pipe, PipeHead, PipeStage, PipeVal, StageChain};
use crate::dyn_val::DynVal;
use crate::traverse::{DebugOut, Event, Traversal};
use imbl::{OrdMap, OrdSet};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt;
use std::sync::Arc;

/// A container a `Display` walk is inside, resumed after each child.
struct Shown<'a> {
    children: Children<'a>,
    form: Form,
    started: bool,
}

/// How a container joins and closes its children when displayed.
#[derive(Clone, Copy)]
enum Form {
    List,
    Tuple,
    Entries,
    Wrapped,
}

impl Form {
    fn separator(self) -> &'static str {
        match self {
            Form::List | Form::Tuple | Form::Wrapped => " ",
            Form::Entries => ", ",
        }
    }

    fn close(self) -> &'static str {
        match self {
            Form::List => "]",
            Form::Tuple | Form::Wrapped => ")",
            Form::Entries => "}",
        }
    }
}

/// Writes scalars as literals and containers by their children: lists as
/// `[a b]`, tuples as `(tuple a b)`, maps as `{k v, ...}`, records as
/// `{:field v, ...}`, sets as `#{k ...}`, options as `nil` or `(some v)`,
/// variants as `Enum/Tag` or `(Enum/Tag v)`, functions by their `Debug`
/// form and pipes as `#<pipe>`. Formatter flags are ignored.
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut walk: Traversal<Shown<'_>, Infallible> = Traversal::new();
        display_level(self, f, &mut walk)?;
        while let Some(event) = walk.next() {
            let mut shown = match event {
                Event::Enter(shown) => shown,
                Event::Exit(never) => match never {},
            };
            let Some(child) = shown.children.next() else {
                f.write_str(shown.form.close())?;
                continue;
            };
            if shown.started {
                f.write_str(shown.form.separator())?;
            }
            match child {
                Child::Item(_) => {}
                Child::Entry(key, _) => write!(f, "{key} ")?,
                Child::Field(name, _) => write!(f, ":{name} ")?,
            }
            walk.enter(Shown {
                started: true,
                ..shown
            });
            display_level(child.value(), f, &mut walk)?;
        }
        Ok(())
    }
}

/// Writes `value` when it has no children, or its opening and schedules its
/// children on `walk`.
fn display_level<'a>(
    value: &'a Value,
    f: &mut fmt::Formatter<'_>,
    walk: &mut Traversal<Shown<'a>, Infallible>,
) -> fmt::Result {
    let form = match value {
        Value::Int(n) => return write!(f, "{n}"),
        Value::Float(x) => {
            return if x.fract() == 0.0 && x.abs() < 1e15 {
                write!(f, "{x:.1}")
            } else {
                write!(f, "{x}")
            }
        }
        Value::Bool(b) => return write!(f, "{b}"),
        Value::Text(s) => return write!(f, "{s:?}"),
        Value::Bytes(b) => return write!(f, "#<bytes len={}>", b.len()),
        Value::Char(c) => return write_char(f, *c),
        Value::Unit => return f.write_str("unit"),
        Value::Set(s) => {
            f.write_str("#{")?;
            for (i, k) in s.iter().enumerate() {
                if i > 0 {
                    f.write_str(" ")?;
                }
                write!(f, "{k}")?;
            }
            return f.write_str("}");
        }
        Value::Option(None) => return f.write_str("nil"),
        Value::Func(func) => return write!(f, "{func:?}"),
        Value::Pipe(_) => return f.write_str("#<pipe>"),
        Value::Opaque(opaque) => return write!(f, "#<{}>", opaque.tag()),
        Value::Dyn(dyn_val) => return write!(f, "{dyn_val}"),
        Value::Lazy(_) => return f.write_str("#<lazy>"),
        Value::Variant(variant) if variant.payload.is_none() => {
            return write!(f, "{}/{}", variant.enum_name, variant.tag);
        }
        Value::Variant(variant) => {
            write!(f, "({}/{} ", variant.enum_name, variant.tag)?;
            Form::Wrapped
        }
        Value::Option(Some(_)) => {
            f.write_str("(some ")?;
            Form::Wrapped
        }
        Value::Result(Ok(_)) => {
            f.write_str("(ok ")?;
            Form::Wrapped
        }
        Value::Result(Err(_)) => {
            f.write_str("(err ")?;
            Form::Wrapped
        }
        Value::List(_) => {
            f.write_str("[")?;
            Form::List
        }
        Value::Tuple(items) if items.is_empty() => return f.write_str("(tuple)"),
        Value::Tuple(_) => {
            f.write_str("(tuple ")?;
            Form::Tuple
        }
        Value::Map(_) | Value::Record(_) => {
            f.write_str("{")?;
            Form::Entries
        }
    };
    if let Some(children) = value.children() {
        walk.enter(Shown {
            children,
            form,
            started: false,
        });
    }
    Ok(())
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(Node::Value(self), f)
    }
}

impl fmt::Debug for ListVal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(Node::List(self), f)
    }
}

impl fmt::Debug for VariantVal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(Node::Variant(self), f)
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(Node::Key(self), f)
    }
}

impl fmt::Debug for VariantKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(Node::VariantKey(self), f)
    }
}

/// Shows the head without its inputs, so a pipe over shared inputs prints in
/// size linear in its own stages, never in its expanded size.
impl fmt::Debug for PipeVal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(Node::Pipe(self), f)
    }
}

impl fmt::Debug for PipeHead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(Node::Head(self), f)
    }
}

impl fmt::Debug for PipeStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(Node::Stage(self), f)
    }
}

/// A part of a `Debug` rendering: a value-holding node, or a leaf that std
/// formats.
#[derive(Clone, Copy)]
enum Node<'a> {
    Value(&'a Value),
    List(&'a ListVal),
    Values(&'a [Value]),
    Entries(&'a OrdMap<Key, Value>),
    Fields(&'a BTreeMap<Arc<str>, Value>),
    Keys(&'a OrdSet<Key>),
    Key(&'a Key),
    VariantKey(&'a VariantKey),
    KeyPayload(&'a Option<Key>),
    Shared(&'a Option<Arc<Value>>),
    Result(&'a Result<Box<Value>, Box<Value>>),
    Payload(&'a Option<Value>),
    Variant(&'a VariantVal),
    Leaf(Leaf<'a>),
    Pipe(&'a PipeVal),
    Head(&'a PipeHead),
    Stage(&'a PipeStage),
    Stages(&'a StageChain),
    Inputs(&'a [Arc<PipeVal>]),
}

#[derive(Clone, Copy)]
enum Leaf<'a> {
    Int(i64),
    Float(f64),
    Bool(bool),
    Char(char),
    Usize(usize),
    U32(u32),
    Str(&'a Arc<str>),
    Bytes(&'a [u8]),
    Opaque(&'a OpaqueVal),
    Dyn(&'a DynVal),
    Func(&'a super::Func),
    Pipe(&'a Pipe),
    MergeOf(usize),
    ZipOf,
}

/// How a node renders: as a leaf, as a named tuple or struct of at most
/// three fields (a tuple when `labels` is empty, a bare name when it has no
/// fields), or as a list, set or map of items.
enum Shape<'a> {
    Leaf(Leaf<'a>),
    Fields {
        name: &'static str,
        labels: &'static [&'static str],
        nodes: [Option<Node<'a>>; 4],
    },
    Items(Brackets, Items<'a>),
}

#[derive(Clone, Copy)]
enum Brackets {
    List,
    Set,
}

impl Brackets {
    fn open(self) -> &'static str {
        match self {
            Brackets::List => "[",
            Brackets::Set => "{",
        }
    }

    fn close(self) -> &'static str {
        match self {
            Brackets::List => "]",
            Brackets::Set => "}",
        }
    }
}

enum Items<'a> {
    Children(Children<'a>),
    Keys(Box<imbl::ordset::Iter<'a, Key, imbl::shared_ptr::DefaultSharedPtr>>),
    Inputs(std::slice::Iter<'a, Arc<PipeVal>>),
    Stages(std::iter::Rev<std::vec::IntoIter<&'a PipeStage>>),
}

/// One item of a list or set, or one entry of a map.
enum Item<'a> {
    One(Node<'a>),
    Entry(Node<'a>, Node<'a>),
}

impl<'a> Iterator for Items<'a> {
    type Item = Item<'a>;

    fn next(&mut self) -> Option<Item<'a>> {
        Some(match self {
            Items::Children(children) => match children.next()? {
                Child::Item(value) => Item::One(Node::Value(value)),
                Child::Entry(key, value) => Item::Entry(Node::Key(key), Node::Value(value)),
                Child::Field(name, value) => {
                    Item::Entry(Node::Leaf(Leaf::Str(name)), Node::Value(value))
                }
            },
            Items::Keys(keys) => Item::One(Node::Key(keys.next()?)),
            Items::Inputs(inputs) => Item::One(Node::Pipe(inputs.next()?)),
            Items::Stages(stages) => Item::One(Node::Stage(stages.next()?)),
        })
    }
}

fn unit<'a>(name: &'static str) -> Shape<'a> {
    fields(name, &[], &[])
}

fn tuple<'a>(name: &'static str, node: Node<'a>) -> Shape<'a> {
    fields(name, &[], &[node])
}

fn leaf<'a>(name: &'static str, leaf: Leaf<'a>) -> Shape<'a> {
    tuple(name, Node::Leaf(leaf))
}

fn fields<'a>(
    name: &'static str,
    labels: &'static [&'static str],
    nodes: &[Node<'a>],
) -> Shape<'a> {
    let mut slots = [None; 4];
    for (slot, node) in slots.iter_mut().zip(nodes) {
        *slot = Some(*node);
    }
    Shape::Fields {
        name,
        labels,
        nodes: slots,
    }
}

impl<'a> Node<'a> {
    /// The shape `#[derive(Debug)]` gave this node.
    fn shape(self) -> Shape<'a> {
        match self {
            Node::Leaf(leaf) => Shape::Leaf(leaf),
            Node::Value(value) => value_shape(value),
            Node::List(list) => fields(
                "ListVal",
                &["buf", "off"],
                &[Node::Values(&list.buf), Node::Leaf(Leaf::Usize(list.off))],
            ),
            Node::Values(items) => Shape::Items(
                Brackets::List,
                Items::Children(Children::Items(items.iter())),
            ),
            Node::Entries(map) => Shape::Items(
                Brackets::Set,
                Items::Children(Children::Entries(Box::new(map.iter()))),
            ),
            Node::Fields(fields) => Shape::Items(
                Brackets::Set,
                Items::Children(Children::Fields(Box::new(fields.iter()))),
            ),
            Node::Keys(keys) => Shape::Items(Brackets::Set, Items::Keys(Box::new(keys.iter()))),
            Node::Key(key) => match key {
                Key::Int(n) => leaf("Int", Leaf::Int(*n)),
                Key::Bool(b) => leaf("Bool", Leaf::Bool(*b)),
                Key::Char(c) => leaf("Char", Leaf::Char(*c)),
                Key::Text(s) => leaf("Text", Leaf::Str(s)),
                Key::Bytes(b) => leaf("Bytes", Leaf::Bytes(b)),
                Key::Opaque(o) => leaf("Opaque", Leaf::Opaque(o)),
                Key::Variant(v) => tuple("Variant", Node::VariantKey(v)),
            },
            Node::VariantKey(variant) => fields(
                "VariantKey",
                &["enum_name", "tag", "ordinal", "payload"],
                &[
                    Node::Leaf(Leaf::Str(&variant.enum_name)),
                    Node::Leaf(Leaf::Str(&variant.tag)),
                    Node::Leaf(Leaf::U32(variant.ordinal)),
                    Node::KeyPayload(&variant.payload),
                ],
            ),
            Node::KeyPayload(option) => match option {
                Some(key) => tuple("Some", Node::Key(key)),
                None => unit("None"),
            },
            Node::Shared(option) => match option {
                Some(value) => tuple("Some", Node::Value(value)),
                None => unit("None"),
            },
            Node::Result(res) => match res {
                Ok(value) => tuple("Ok", Node::Value(value)),
                Err(value) => tuple("Err", Node::Value(value)),
            },
            Node::Payload(option) => match option {
                Some(value) => tuple("Some", Node::Value(value)),
                None => unit("None"),
            },
            Node::Variant(variant) => fields(
                "VariantVal",
                &["enum_name", "tag", "ordinal", "payload"],
                &[
                    Node::Leaf(Leaf::Str(&variant.enum_name)),
                    Node::Leaf(Leaf::Str(&variant.tag)),
                    Node::Leaf(Leaf::U32(variant.ordinal)),
                    Node::Payload(&variant.payload),
                ],
            ),
            Node::Pipe(pipe) => pipe_shape(pipe),
            Node::Head(head) => head_shape(head),
            Node::Stage(stage) => stage_shape(stage),
            Node::Stages(chain) => Shape::Items(Brackets::List, Items::Stages(chain.in_order())),
            Node::Inputs(inputs) => Shape::Items(Brackets::List, Items::Inputs(inputs.iter())),
        }
    }
}

fn value_shape(value: &Value) -> Shape<'_> {
    match value {
        Value::Int(n) => leaf("Int", Leaf::Int(*n)),
        Value::Float(x) => leaf("Float", Leaf::Float(*x)),
        Value::Bool(b) => leaf("Bool", Leaf::Bool(*b)),
        Value::Text(s) => leaf("Text", Leaf::Str(s)),
        Value::Bytes(b) => leaf("Bytes", Leaf::Bytes(b)),
        Value::Char(c) => leaf("Char", Leaf::Char(*c)),
        Value::Unit => unit("Unit"),
        Value::List(list) => tuple("List", Node::List(list)),
        Value::Tuple(items) => tuple("Tuple", Node::Values(items)),
        Value::Map(map) => tuple("Map", Node::Entries(map)),
        Value::Record(fields) => tuple("Record", Node::Fields(fields)),
        Value::Set(keys) => tuple("Set", Node::Keys(keys)),
        Value::Option(option) => tuple("Option", Node::Shared(option)),
        Value::Result(res) => tuple("Result", Node::Result(res)),
        Value::Variant(variant) => tuple("Variant", Node::Variant(variant)),
        Value::Func(func) => leaf("Func", Leaf::Func(func)),
        Value::Pipe(pipe) => leaf("Pipe", Leaf::Pipe(pipe)),
        Value::Opaque(opaque) => leaf("Opaque", Leaf::Opaque(opaque)),
        Value::Dyn(dyn_val) => leaf("Dyn", Leaf::Dyn(dyn_val)),
        Value::Lazy(_) => unit("Lazy"),
    }
}

fn pipe_shape(pipe: &PipeVal) -> Shape<'_> {
    let head = match &*pipe.head {
        PipeHead::Merge(inputs) => Node::Leaf(Leaf::MergeOf(inputs.len())),
        PipeHead::Zip(..) => Node::Leaf(Leaf::ZipOf),
        head => Node::Head(head),
    };
    fields(
        "PipeVal",
        &["head", "stages", "expanded_operators"],
        &[
            head,
            Node::Stages(&pipe.chain),
            Node::Leaf(Leaf::Usize(pipe.expanded_operators())),
        ],
    )
}

fn head_shape(head: &PipeHead) -> Shape<'_> {
    match head {
        PipeHead::FromList(list) => tuple("FromList", Node::List(list)),
        PipeHead::Empty => unit("Empty"),
        PipeHead::Once(value) => tuple("Once", Node::Value(value)),
        PipeHead::Iterate { init, step } => fields(
            "Iterate",
            &["init", "step"],
            &[Node::Value(init), Node::Leaf(Leaf::Func(step))],
        ),
        PipeHead::Unfold { seed, step } => fields(
            "Unfold",
            &["seed", "step"],
            &[Node::Value(seed), Node::Leaf(Leaf::Func(step))],
        ),
        PipeHead::Source { name, args } => fields(
            "Source",
            &["name", "args"],
            &[Node::Leaf(Leaf::Str(name)), Node::Values(args)],
        ),
        PipeHead::Merge(inputs) => tuple("Merge", Node::Inputs(inputs)),
        PipeHead::Zip(a, b) => fields("Zip", &[], &[Node::Pipe(a), Node::Pipe(b)]),
    }
}

fn stage_shape(stage: &PipeStage) -> Shape<'_> {
    let ms = |name, ms: &i64| fields(name, &["ms"], &[Node::Leaf(Leaf::Int(*ms))]);
    match stage {
        PipeStage::Map(func) => leaf("Map", Leaf::Func(func)),
        PipeStage::Filter(func) => leaf("Filter", Leaf::Func(func)),
        PipeStage::FilterMap(func) => leaf("FilterMap", Leaf::Func(func)),
        PipeStage::FlatMap(func) => leaf("FlatMap", Leaf::Func(func)),
        PipeStage::Scan { init, step } => fields(
            "Scan",
            &["init", "step"],
            &[Node::Value(init), Node::Leaf(Leaf::Func(step))],
        ),
        PipeStage::Take(n) => leaf("Take", Leaf::Int(*n)),
        PipeStage::Drop(n) => leaf("Drop", Leaf::Int(*n)),
        PipeStage::TakeWhile(func) => leaf("TakeWhile", Leaf::Func(func)),
        PipeStage::Chunks(n) => leaf("Chunks", Leaf::Int(*n)),
        PipeStage::Enumerate => unit("Enumerate"),
        PipeStage::ChunksTimeout { size, timeout_ms } => fields(
            "ChunksTimeout",
            &["size", "timeout_ms"],
            &[
                Node::Leaf(Leaf::Int(*size)),
                Node::Leaf(Leaf::Int(*timeout_ms)),
            ],
        ),
        PipeStage::Throttle { ms: n } => ms("Throttle", n),
        PipeStage::Debounce { ms: n } => ms("Debounce", n),
        PipeStage::Timeout { ms: n } => ms("Timeout", n),
        PipeStage::DelayBy { ms: n } => ms("DelayBy", n),
    }
}

/// What a `Debug` walk resumes: the fields of a tuple or struct from the
/// `next`-th on, the items of a list, set or map, or the value of a map
/// entry whose key was just written.
enum Frame<'a> {
    Fields {
        owner: Node<'a>,
        next: usize,
    },
    Items {
        items: Items<'a>,
        brackets: Brackets,
        started: bool,
    },
    EntryValue(Node<'a>),
}

fn write_leaf(out: &mut DebugOut<'_, '_>, leaf: Leaf<'_>) -> fmt::Result {
    let flagless = match leaf {
        Leaf::Int(n) => return out.flagged(&n),
        Leaf::Float(x) => return out.flagged(&x),
        Leaf::Bool(b) => return out.flagged(&b),
        Leaf::Char(c) => return out.flagged(&c),
        Leaf::Usize(n) => return out.flagged(&n),
        Leaf::U32(n) => return out.flagged(&n),
        Leaf::Str(s) => return out.flagged(&**s),
        Leaf::Bytes(b) => return out.flagged(&b),
        Leaf::Opaque(opaque) => return out.flagged(opaque),
        Leaf::Dyn(dyn_val) => return out.flagged(dyn_val),
        Leaf::Func(func) => format!("{func:?}"),
        Leaf::Pipe(pipe) => format!("{pipe:?}"),
        Leaf::MergeOf(n) => format!("Merge({n} inputs)"),
        Leaf::ZipOf => return out.text("Zip(2 inputs)"),
    };
    out.text(&flagless)
}

/// Renders `root` as `#[derive(Debug)]` would, on a walk of the traversal
/// engine.
fn debug(root: Node<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let mut out = DebugOut::new(f);
    let mut walk: Traversal<Frame<'_>, Infallible> = Traversal::new();
    debug_open(root, &mut out, &mut walk)?;
    while let Some(event) = walk.next() {
        let frame = match event {
            Event::Enter(frame) => frame,
            Event::Exit(never) => match never {},
        };
        match frame {
            Frame::Fields { owner, next } => {
                let Shape::Fields { labels, nodes, .. } = owner.shape() else {
                    continue;
                };
                let Some(node) = nodes.get(next).copied().flatten() else {
                    out.fields_end(labels.is_empty())?;
                    continue;
                };
                out.field_start(next, labels.get(next).copied())?;
                walk.enter(Frame::Fields {
                    owner,
                    next: next + 1,
                });
                debug_open(node, &mut out, &mut walk)?;
            }
            Frame::Items {
                mut items,
                brackets,
                started,
            } => {
                let Some(item) = items.next() else {
                    out.items_end(brackets.close(), started)?;
                    continue;
                };
                out.item_start(started)?;
                walk.enter(Frame::Items {
                    items,
                    brackets,
                    started: true,
                });
                match item {
                    Item::One(node) => debug_open(node, &mut out, &mut walk)?,
                    Item::Entry(key, value) => {
                        walk.enter(Frame::EntryValue(value));
                        debug_open(key, &mut out, &mut walk)?;
                    }
                }
            }
            Frame::EntryValue(value) => {
                out.text(": ")?;
                debug_open(value, &mut out, &mut walk)?;
            }
        }
    }
    Ok(())
}

/// Writes `node` when it is a leaf or a bare name, or its opening and
/// schedules its fields or items on `walk`.
fn debug_open<'a>(
    node: Node<'a>,
    out: &mut DebugOut<'_, '_>,
    walk: &mut Traversal<Frame<'a>, Infallible>,
) -> fmt::Result {
    match node.shape() {
        Shape::Leaf(leaf) => write_leaf(out, leaf),
        Shape::Fields { name, nodes, .. } => {
            out.text(name)?;
            if nodes[0].is_some() {
                walk.enter(Frame::Fields {
                    owner: node,
                    next: 0,
                });
            }
            Ok(())
        }
        Shape::Items(brackets, items) => {
            out.text(brackets.open())?;
            walk.enter(Frame::Items {
                items,
                brackets,
                started: false,
            });
            Ok(())
        }
    }
}
