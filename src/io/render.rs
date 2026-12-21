//! Iterative `Display` and `Debug` for [`CommandType`] on the traversal
//! engine. `Debug` writes what `#[derive(Debug)]` wrote, in plain (`{:?}`) and
//! alternate (`{:#?}`) forms.

use super::CommandType;
use crate::signature::{debug_boundary_into, debug_key_type_into, BoundaryType, KeyType};
use crate::traverse::{DebugOut, Event, Traversal};
use std::collections::btree_map::Iter as BTreeIter;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt;

enum DisplayFrame<'a> {
    Close(&'static str),
    SpaceThen(&'a CommandType),
    Tuple {
        items: std::slice::Iter<'a, CommandType>,
    },
    Record {
        fields: BTreeIter<'a, String, CommandType>,
        open: bool,
        started: bool,
    },
}

impl fmt::Display for CommandType {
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
    mut node: &'a CommandType,
    f: &mut fmt::Formatter<'_>,
    walk: &mut Traversal<DisplayFrame<'a>, Infallible>,
) -> fmt::Result {
    loop {
        match node {
            CommandType::Scalar(b) => return write!(f, "{b}"),
            CommandType::Option(b) => return write!(f, "(option {b})"),
            CommandType::Result(ok, err) => {
                f.write_str("(result ")?;
                walk.enter(DisplayFrame::Close(")"));
                walk.enter(DisplayFrame::SpaceThen(err));
                node = ok;
            }
            CommandType::Opaque(name) => return f.write_str(name),
            CommandType::Any => return f.write_str("any"),
            CommandType::List(inner) => {
                f.write_str("(list ")?;
                walk.enter(DisplayFrame::Close(")"));
                node = inner;
            }
            CommandType::Map(k, v) => {
                write!(f, "(map {k} ")?;
                walk.enter(DisplayFrame::Close(")"));
                node = v;
            }
            CommandType::Tuple(items) => {
                f.write_str("(tuple")?;
                walk.enter(DisplayFrame::Tuple {
                    items: items.iter(),
                });
                return Ok(());
            }
            CommandType::Record(fields) => {
                f.write_str("{")?;
                walk.enter(DisplayFrame::Record {
                    fields: fields.iter(),
                    open: false,
                    started: false,
                });
                return Ok(());
            }
            CommandType::OpenRecord(fields) => {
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

impl fmt::Debug for CommandType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = DebugOut::new(f);
        let mut walk: Traversal<DebugFrame<'_>, Infallible> = Traversal::new();
        debug_open(DebugNode::Cmd(self), &mut out, &mut walk)?;
        while let Some(event) = walk.next() {
            let frame = match event {
                Event::Enter(frame) => frame,
                Event::Exit(never) => match never {},
            };
            match frame {
                DebugFrame::Fields { owner, next } => {
                    let Shape::Fields { nodes, .. } = owner.shape() else {
                        continue;
                    };
                    let Some(node) = nodes.get(next).copied().flatten() else {
                        out.fields_end(true)?;
                        continue;
                    };
                    out.field_start(next, None)?;
                    walk.enter(DebugFrame::Fields {
                        owner,
                        next: next + 1,
                    });
                    debug_open(node, &mut out, &mut walk)?;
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
                    debug_open(DebugNode::Cmd(item), &mut out, &mut walk)?;
                }
                DebugFrame::Map {
                    mut fields,
                    started,
                } => {
                    let Some((key, val)) = fields.next() else {
                        out.items_end("}", started)?;
                        continue;
                    };
                    out.item_start(started)?;
                    walk.enter(DebugFrame::Map {
                        fields,
                        started: true,
                    });
                    walk.enter(DebugFrame::EntryValue(val));
                    out.flagged(key.as_str())?;
                }
                DebugFrame::EntryValue(val) => {
                    out.text(": ")?;
                    debug_open(DebugNode::Cmd(val), &mut out, &mut walk)?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum DebugNode<'a> {
    Cmd(&'a CommandType),
    Boundary(&'a BoundaryType),
    List(&'a [CommandType]),
    Fields(&'a BTreeMap<String, CommandType>),
    Key(&'a KeyType),
    Str(&'a str),
}

enum Shape<'a> {
    Boundary(&'a BoundaryType),
    Key(&'a KeyType),
    Str(&'a str),
    Fields {
        name: &'static str,
        nodes: [Option<DebugNode<'a>>; 2],
    },
    List(std::slice::Iter<'a, CommandType>),
    Map(BTreeIter<'a, String, CommandType>),
}

fn unit<'a>(name: &'static str) -> Shape<'a> {
    Shape::Fields {
        name,
        nodes: [None, None],
    }
}

fn tuple1<'a>(name: &'static str, a: DebugNode<'a>) -> Shape<'a> {
    Shape::Fields {
        name,
        nodes: [Some(a), None],
    }
}

fn tuple2<'a>(name: &'static str, a: DebugNode<'a>, b: DebugNode<'a>) -> Shape<'a> {
    Shape::Fields {
        name,
        nodes: [Some(a), Some(b)],
    }
}

impl<'a> DebugNode<'a> {
    fn shape(self) -> Shape<'a> {
        match self {
            DebugNode::Boundary(b) => Shape::Boundary(b),
            DebugNode::Key(k) => Shape::Key(k),
            DebugNode::Str(s) => Shape::Str(s),
            DebugNode::List(items) => Shape::List(items.iter()),
            DebugNode::Fields(fields) => Shape::Map(fields.iter()),
            DebugNode::Cmd(cmd) => match cmd {
                CommandType::Scalar(b) => tuple1("Scalar", DebugNode::Boundary(b)),
                CommandType::Option(b) => tuple1("Option", DebugNode::Boundary(b)),
                CommandType::Result(ok, err) => {
                    tuple2("Result", DebugNode::Cmd(ok), DebugNode::Cmd(err))
                }
                CommandType::List(inner) => tuple1("List", DebugNode::Cmd(inner)),
                CommandType::Map(k, v) => tuple2("Map", DebugNode::Key(k), DebugNode::Cmd(v)),
                CommandType::Tuple(items) => tuple1("Tuple", DebugNode::List(items)),
                CommandType::Record(fields) => tuple1("Record", DebugNode::Fields(fields)),
                CommandType::OpenRecord(fields) => tuple1("OpenRecord", DebugNode::Fields(fields)),
                CommandType::Opaque(name) => tuple1("Opaque", DebugNode::Str(name)),
                CommandType::Any => unit("Any"),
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
        items: std::slice::Iter<'a, CommandType>,
        started: bool,
    },
    Map {
        fields: BTreeIter<'a, String, CommandType>,
        started: bool,
    },
    EntryValue(&'a CommandType),
}

fn debug_open<'a>(
    node: DebugNode<'a>,
    out: &mut DebugOut<'_, '_>,
    walk: &mut Traversal<DebugFrame<'a>, Infallible>,
) -> fmt::Result {
    match node.shape() {
        Shape::Boundary(b) => debug_boundary_into(b, out),
        Shape::Key(k) => debug_key_type_into(k, out),
        Shape::Str(s) => out.flagged(s),
        Shape::Fields { name, nodes } => {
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
        Shape::Map(fields) => {
            out.text("{")?;
            walk.enter(DebugFrame::Map {
                fields,
                started: false,
            });
            Ok(())
        }
    }
}
