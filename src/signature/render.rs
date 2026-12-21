//! Iterative `Display` and `Debug` for [`BoundaryType`] on the traversal
//! engine. `Debug` writes what `#[derive(Debug)]` wrote, in plain (`{:?}`) and
//! alternate (`{:#?}`) forms.

use super::{BoundaryType, KeyType};
use crate::traverse::{DebugOut, Event, Traversal};
use std::collections::btree_map::Iter as BTreeIter;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt;

enum DisplayFrame<'a> {
    Close(&'static str),
    SpaceThen(&'a BoundaryType),
    Tuple {
        items: std::slice::Iter<'a, BoundaryType>,
    },
    Record {
        fields: BTreeIter<'a, String, BoundaryType>,
        open: bool,
        started: bool,
    },
}

impl fmt::Display for BoundaryType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut walk: Traversal<DisplayFrame<'_>, Infallible> = Traversal::new();
        display_node(self, f, &mut walk)?;
        while let Some(event) = walk.next() {
            let frame = match event {
                Event::Enter(frame) => frame,
                Event::Exit(never) => match never {},
            };
            match frame {
                DisplayFrame::Close(s) => f.write_str(s)?,
                DisplayFrame::SpaceThen(next) => {
                    f.write_str(" ")?;
                    display_node(next, f, &mut walk)?;
                }
                DisplayFrame::Tuple { mut items } => {
                    let Some(item) = items.next() else {
                        f.write_str(")")?;
                        continue;
                    };
                    f.write_str(" ")?;
                    walk.enter(DisplayFrame::Tuple { items });
                    display_node(item, f, &mut walk)?;
                }
                DisplayFrame::Record {
                    mut fields,
                    open,
                    started,
                } => {
                    let Some((k, v)) = fields.next() else {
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
                    write!(f, ":{k} ")?;
                    walk.enter(DisplayFrame::Record {
                        fields,
                        open,
                        started: true,
                    });
                    display_node(v, f, &mut walk)?;
                }
            }
        }
        Ok(())
    }
}

fn display_node<'a>(
    mut node: &'a BoundaryType,
    f: &mut fmt::Formatter<'_>,
    walk: &mut Traversal<DisplayFrame<'a>, Infallible>,
) -> fmt::Result {
    loop {
        match node {
            BoundaryType::Int => return f.write_str("int"),
            BoundaryType::Float => return f.write_str("float"),
            BoundaryType::Bool => return f.write_str("bool"),
            BoundaryType::Text => return f.write_str("text"),
            BoundaryType::Bytes => return f.write_str("bytes"),
            BoundaryType::Dyn => return f.write_str("dyn"),
            BoundaryType::Unit => return f.write_str("unit"),
            BoundaryType::Opaque(name) | BoundaryType::ScriptOpaque { name, .. } => {
                return f.write_str(name)
            }
            BoundaryType::Set(k) => return write!(f, "(set {k})"),
            BoundaryType::Enum { name, .. } => return f.write_str(name),
            BoundaryType::Option(inner) => {
                f.write_str("(option ")?;
                walk.enter(DisplayFrame::Close(")"));
                node = inner;
            }
            BoundaryType::Result(ok, err) => {
                f.write_str("(result ")?;
                walk.enter(DisplayFrame::Close(")"));
                walk.enter(DisplayFrame::SpaceThen(err));
                node = ok;
            }
            BoundaryType::List(inner) => {
                f.write_str("(list ")?;
                walk.enter(DisplayFrame::Close(")"));
                node = inner;
            }
            BoundaryType::Map(k, v) => {
                write!(f, "(map {k} ")?;
                walk.enter(DisplayFrame::Close(")"));
                node = v;
            }
            BoundaryType::Pipe(inner) => {
                f.write_str("(pipe ")?;
                walk.enter(DisplayFrame::Close(")"));
                node = inner;
            }
            BoundaryType::Tuple(items) => {
                f.write_str("(tuple")?;
                walk.enter(DisplayFrame::Tuple {
                    items: items.iter(),
                });
                return Ok(());
            }
            BoundaryType::Record(fields) => {
                f.write_str("{")?;
                walk.enter(DisplayFrame::Record {
                    fields: fields.iter(),
                    open: false,
                    started: false,
                });
                return Ok(());
            }
            BoundaryType::OpenRecord(fields) => {
                f.write_str("{")?;
                walk.enter(DisplayFrame::Record {
                    fields: fields.iter(),
                    open: true,
                    started: false,
                });
                return Ok(());
            }
        }
    }
}

impl fmt::Debug for BoundaryType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = DebugOut::new(f);
        debug_boundary_into(self, &mut out)
    }
}

impl fmt::Debug for KeyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = DebugOut::new(f);
        debug_key_type_into(self, &mut out)
    }
}

#[derive(Clone, Copy)]
enum DebugNode<'a> {
    Type(&'a BoundaryType),
    List(&'a [BoundaryType]),
    Fields(&'a BTreeMap<String, BoundaryType>),
    Variants(&'a BTreeMap<String, Option<BoundaryType>>),
    OptType(&'a Option<BoundaryType>),
    Key(&'a KeyType),
    KeyVariants(&'a BTreeMap<String, Option<KeyType>>),
    OptKey(&'a Option<KeyType>),
    Str(&'a str),
}

enum Shape<'a> {
    Str(&'a str),
    Fields {
        name: &'static str,
        labels: &'static [&'static str],
        nodes: [Option<DebugNode<'a>>; 2],
    },
    List(std::slice::Iter<'a, BoundaryType>),
    Map(MapItems<'a>),
}

enum MapItems<'a> {
    Fields(BTreeIter<'a, String, BoundaryType>),
    Variants(BTreeIter<'a, String, Option<BoundaryType>>),
    KeyVariants(BTreeIter<'a, String, Option<KeyType>>),
}

impl<'a> Iterator for MapItems<'a> {
    type Item = (&'a str, DebugNode<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            MapItems::Fields(iter) => iter.next().map(|(k, v)| (k.as_str(), DebugNode::Type(v))),
            MapItems::Variants(iter) => iter
                .next()
                .map(|(k, v)| (k.as_str(), DebugNode::OptType(v))),
            MapItems::KeyVariants(iter) => {
                iter.next().map(|(k, v)| (k.as_str(), DebugNode::OptKey(v)))
            }
        }
    }
}

fn unit<'a>(name: &'static str) -> Shape<'a> {
    Shape::Fields {
        name,
        labels: &[],
        nodes: [None, None],
    }
}

fn tuple1<'a>(name: &'static str, a: DebugNode<'a>) -> Shape<'a> {
    Shape::Fields {
        name,
        labels: &[],
        nodes: [Some(a), None],
    }
}

fn tuple2<'a>(name: &'static str, a: DebugNode<'a>, b: DebugNode<'a>) -> Shape<'a> {
    Shape::Fields {
        name,
        labels: &[],
        nodes: [Some(a), Some(b)],
    }
}

impl<'a> DebugNode<'a> {
    fn shape(self) -> Shape<'a> {
        match self {
            DebugNode::Key(k) => match k {
                KeyType::Int => unit("Int"),
                KeyType::Bool => unit("Bool"),
                KeyType::Text => unit("Text"),
                KeyType::Bytes => unit("Bytes"),
                KeyType::Opaque(name) => tuple1("Opaque", DebugNode::Str(name)),
                KeyType::ScriptOpaque { name, inner } => Shape::Fields {
                    name: "ScriptOpaque",
                    labels: &["name", "inner"],
                    nodes: [Some(DebugNode::Str(name)), Some(DebugNode::Key(inner))],
                },
                KeyType::Enum { name, variants } => Shape::Fields {
                    name: "Enum",
                    labels: &["name", "variants"],
                    nodes: [
                        Some(DebugNode::Str(name)),
                        Some(DebugNode::KeyVariants(variants)),
                    ],
                },
            },
            DebugNode::KeyVariants(variants) => Shape::Map(MapItems::KeyVariants(variants.iter())),
            DebugNode::OptKey(Some(kt)) => tuple1("Some", DebugNode::Key(kt)),
            DebugNode::OptKey(None) => unit("None"),
            DebugNode::Str(s) => Shape::Str(s),
            DebugNode::List(items) => Shape::List(items.iter()),
            DebugNode::Fields(fields) => Shape::Map(MapItems::Fields(fields.iter())),
            DebugNode::Variants(variants) => Shape::Map(MapItems::Variants(variants.iter())),
            DebugNode::OptType(Some(ty)) => tuple1("Some", DebugNode::Type(ty)),
            DebugNode::OptType(None) => unit("None"),
            DebugNode::Type(ty) => match ty {
                BoundaryType::Int => unit("Int"),
                BoundaryType::Float => unit("Float"),
                BoundaryType::Bool => unit("Bool"),
                BoundaryType::Text => unit("Text"),
                BoundaryType::Bytes => unit("Bytes"),
                BoundaryType::Dyn => unit("Dyn"),
                BoundaryType::Unit => unit("Unit"),
                BoundaryType::Opaque(name) => tuple1("Opaque", DebugNode::Str(name)),
                BoundaryType::ScriptOpaque { name, inner } => Shape::Fields {
                    name: "ScriptOpaque",
                    labels: &["name", "inner"],
                    nodes: [Some(DebugNode::Str(name)), Some(DebugNode::Type(inner))],
                },
                BoundaryType::Option(inner) => tuple1("Option", DebugNode::Type(inner)),
                BoundaryType::Result(ok, err) => {
                    tuple2("Result", DebugNode::Type(ok), DebugNode::Type(err))
                }
                BoundaryType::List(inner) => tuple1("List", DebugNode::Type(inner)),
                BoundaryType::Tuple(items) => tuple1("Tuple", DebugNode::List(items)),
                BoundaryType::Map(k, v) => tuple2("Map", DebugNode::Key(k), DebugNode::Type(v)),
                BoundaryType::Set(k) => tuple1("Set", DebugNode::Key(k)),
                BoundaryType::Record(fields) => tuple1("Record", DebugNode::Fields(fields)),
                BoundaryType::OpenRecord(fields) => tuple1("OpenRecord", DebugNode::Fields(fields)),
                BoundaryType::Enum { name, variants } => Shape::Fields {
                    name: "Enum",
                    labels: &["name", "variants"],
                    nodes: [
                        Some(DebugNode::Str(name)),
                        Some(DebugNode::Variants(variants)),
                    ],
                },
                BoundaryType::Pipe(inner) => tuple1("Pipe", DebugNode::Type(inner)),
            },
        }
    }
}

enum DebugFrame<'a> {
    Fields {
        owner: DebugNode<'a>,
        next: usize,
    },
    List {
        items: std::slice::Iter<'a, BoundaryType>,
        started: bool,
    },
    Map {
        items: MapItems<'a>,
        started: bool,
    },
    EntryValue(DebugNode<'a>),
}

pub(crate) fn debug_boundary_into(ty: &BoundaryType, out: &mut DebugOut<'_, '_>) -> fmt::Result {
    debug_node_into(DebugNode::Type(ty), out)
}

pub(crate) fn debug_key_type_into(kt: &KeyType, out: &mut DebugOut<'_, '_>) -> fmt::Result {
    debug_node_into(DebugNode::Key(kt), out)
}

fn debug_node_into(root: DebugNode<'_>, out: &mut DebugOut<'_, '_>) -> fmt::Result {
    let mut walk: Traversal<DebugFrame<'_>, Infallible> = Traversal::new();
    debug_open(root, out, &mut walk)?;
    while let Some(event) = walk.next() {
        let frame = match event {
            Event::Enter(frame) => frame,
            Event::Exit(never) => match never {},
        };
        match frame {
            DebugFrame::Fields { owner, next } => {
                let Shape::Fields { labels, nodes, .. } = owner.shape() else {
                    continue;
                };
                let Some(node) = nodes.get(next).copied().flatten() else {
                    out.fields_end(labels.is_empty())?;
                    continue;
                };
                out.field_start(next, labels.get(next).copied())?;
                walk.enter(DebugFrame::Fields {
                    owner,
                    next: next + 1,
                });
                debug_open(node, out, &mut walk)?;
            }
            DebugFrame::List { mut items, started } => {
                let Some(item) = items.next() else {
                    out.items_end("]", started)?;
                    continue;
                };
                out.item_start(started)?;
                walk.enter(DebugFrame::List {
                    items,
                    started: true,
                });
                debug_open(DebugNode::Type(item), out, &mut walk)?;
            }
            DebugFrame::Map { mut items, started } => {
                let Some((key, val)) = items.next() else {
                    out.items_end("}", started)?;
                    continue;
                };
                out.item_start(started)?;
                walk.enter(DebugFrame::Map {
                    items,
                    started: true,
                });
                walk.enter(DebugFrame::EntryValue(val));
                out.flagged(key)?;
            }
            DebugFrame::EntryValue(val) => {
                out.text(": ")?;
                debug_open(val, out, &mut walk)?;
            }
        }
    }
    Ok(())
}

fn debug_open<'a>(
    node: DebugNode<'a>,
    out: &mut DebugOut<'_, '_>,
    walk: &mut Traversal<DebugFrame<'a>, Infallible>,
) -> fmt::Result {
    match node.shape() {
        Shape::Str(s) => out.flagged(s),
        Shape::Fields { name, nodes, .. } => {
            out.text(name)?;
            if nodes[0].is_some() {
                walk.enter(DebugFrame::Fields {
                    owner: node,
                    next: 0,
                });
            }
            Ok(())
        }
        Shape::List(items) => {
            out.text("[")?;
            walk.enter(DebugFrame::List {
                items,
                started: false,
            });
            Ok(())
        }
        Shape::Map(items) => {
            out.text("{")?;
            walk.enter(DebugFrame::Map {
                items,
                started: false,
            });
            Ok(())
        }
    }
}
