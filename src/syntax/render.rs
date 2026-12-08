//! `Display` for [`Syntax`] and `Debug` for [`Syntax`] and [`SyntaxKind`], on
//! walks of the traversal engine: a form nested at any depth is written with
//! one heap frame per open container and no stack per level. `Debug` writes
//! what `#[derive(Debug)]` wrote, in plain and alternate (`{:#?}`) form, and
//! passes the caller's flags to every leaf.

use super::{SymbolOrigin, Syntax, SyntaxKind};
use crate::ast::Pos;
use crate::edn_codec::{fmt_float, fmt_str};
use crate::traverse::{Event, Traversal};
use std::convert::Infallible;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

enum DisplayFrame<'a> {
    Delimited {
        items: std::slice::Iter<'a, Syntax>,
        close: &'static str,
        started: bool,
        attach_next: bool,
    },
    Map {
        entries: std::slice::Iter<'a, (Syntax, Syntax)>,
        started: bool,
    },
    MapValue(&'a Syntax),
}

/// Formats a parsed [`Syntax`] form into its canonical klisp text (the same
/// representation produced by [`super::format_syntax`] and `(syntax/text ...)`).
impl fmt::Display for Syntax {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut walk: Traversal<DisplayFrame<'_>, Infallible> = Traversal::new();
        display_node(self, f, &mut walk)?;
        while let Some(event) = walk.next() {
            let frame = match event {
                Event::Enter(frame) => frame,
                Event::Exit(never) => match never {},
            };
            match frame {
                DisplayFrame::Delimited {
                    mut items,
                    close,
                    started,
                    attach_next,
                } => {
                    let Some(item) = items.next() else {
                        f.write_str(close)?;
                        continue;
                    };
                    if started && !attach_next {
                        f.write_str(" ")?;
                    }
                    let next_attach =
                        matches!(&item.kind, SyntaxKind::Symbol(s) if s.as_ref() == "^");
                    walk.enter(DisplayFrame::Delimited {
                        items,
                        close,
                        started: true,
                        attach_next: next_attach,
                    });
                    display_node(item, f, &mut walk)?;
                }
                DisplayFrame::Map {
                    mut entries,
                    started,
                } => {
                    let Some((k, v)) = entries.next() else {
                        f.write_str("}")?;
                        continue;
                    };
                    if started {
                        f.write_str(" ")?;
                    }
                    walk.enter(DisplayFrame::Map {
                        entries,
                        started: true,
                    });
                    walk.enter(DisplayFrame::MapValue(v));
                    display_node(k, f, &mut walk)?;
                }
                DisplayFrame::MapValue(v) => {
                    f.write_str(" ")?;
                    display_node(v, f, &mut walk)?;
                }
            }
        }
        Ok(())
    }
}

fn display_node<'a>(
    mut node: &'a Syntax,
    f: &mut fmt::Formatter<'_>,
    walk: &mut Traversal<DisplayFrame<'a>, Infallible>,
) -> fmt::Result {
    while let SyntaxKind::Quote(inner) = &node.kind {
        f.write_str("'")?;
        node = inner;
    }
    match &node.kind {
        SyntaxKind::Int(n) => write!(f, "{n}"),
        SyntaxKind::Float(x) => fmt_float(f, *x),
        SyntaxKind::Bool(b) => f.write_str(if *b { "true" } else { "false" }),
        SyntaxKind::Char(c) => fmt_char(f, *c),
        SyntaxKind::Str(s) => fmt_str(f, s),
        SyntaxKind::Symbol(s) => f.write_str(s),
        SyntaxKind::Key(k) => fmt_key(f, k),
        SyntaxKind::Unit => f.write_str("unit"),
        SyntaxKind::Nil | SyntaxKind::Unsupported => f.write_str("nil"),
        SyntaxKind::Quote(_) => unreachable!("quotes peeled above"),
        SyntaxKind::List(items) => {
            f.write_str("(")?;
            walk.enter(DisplayFrame::Delimited {
                items: items.iter(),
                close: ")",
                started: false,
                attach_next: false,
            });
            Ok(())
        }
        SyntaxKind::Vector(items) => {
            f.write_str("[")?;
            walk.enter(DisplayFrame::Delimited {
                items: items.iter(),
                close: "]",
                started: false,
                attach_next: false,
            });
            Ok(())
        }
        SyntaxKind::Set(items) => {
            f.write_str("#{")?;
            walk.enter(DisplayFrame::Delimited {
                items: items.iter(),
                close: "}",
                started: false,
                attach_next: false,
            });
            Ok(())
        }
        SyntaxKind::Map(entries) => {
            f.write_str("{")?;
            walk.enter(DisplayFrame::Map {
                entries: entries.iter(),
                started: false,
            });
            Ok(())
        }
    }
}

fn fmt_key(f: &mut impl fmt::Write, k: &str) -> fmt::Result {
    if !k.starts_with(':') {
        f.write_char(':')?;
    }
    f.write_str(k)
}

fn fmt_char(f: &mut impl fmt::Write, c: char) -> fmt::Result {
    match c {
        ' ' => f.write_str("\\space"),
        '\n' => f.write_str("\\newline"),
        '\t' => f.write_str("\\tab"),
        '\r' => f.write_str("\\return"),
        '\x08' => f.write_str("\\backspace"),
        '\x0c' => f.write_str("\\formfeed"),
        c if c.is_control() => write!(f, "\\u{:04x}", c as u32),
        c => {
            f.write_char('\\')?;
            f.write_char(c)
        }
    }
}

impl fmt::Debug for Syntax {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(DebugNode::Syntax(self), f)
    }
}

impl fmt::Debug for SyntaxKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(DebugNode::Kind(self), f)
    }
}

#[derive(Clone, Copy)]
enum DebugNode<'a> {
    Syntax(&'a Syntax),
    Kind(&'a SyntaxKind),
    Pos(Pos),
    Span(&'a Option<Range<usize>>),
    Items(&'a [Syntax]),
    Pairs(&'a [(Syntax, Syntax)]),
    Pair(&'a Syntax, &'a Syntax),
    Leaf(Leaf<'a>),
}

#[derive(Clone, Copy)]
enum Leaf<'a> {
    Int(i64),
    Float(f64),
    Bool(bool),
    Char(char),
    U32(u32),
    Str(&'a Arc<str>),
    Origin(SymbolOrigin),
    Range(&'a Range<usize>),
}

enum Shape<'a> {
    Leaf(Leaf<'a>),
    Fields {
        name: &'static str,
        labels: &'static [&'static str],
        nodes: [Option<DebugNode<'a>>; 4],
    },
    List(ListItems<'a>),
}

enum ListItems<'a> {
    Syntax(std::slice::Iter<'a, Syntax>),
    Pairs(std::slice::Iter<'a, (Syntax, Syntax)>),
}

impl<'a> Iterator for ListItems<'a> {
    type Item = DebugNode<'a>;

    fn next(&mut self) -> Option<DebugNode<'a>> {
        match self {
            ListItems::Syntax(iter) => iter.next().map(DebugNode::Syntax),
            ListItems::Pairs(iter) => iter.next().map(|(k, v)| DebugNode::Pair(k, v)),
        }
    }
}

fn unit<'a>(name: &'static str) -> Shape<'a> {
    fields(name, &[], &[])
}

fn tuple<'a>(name: &'static str, node: DebugNode<'a>) -> Shape<'a> {
    fields(name, &[], &[node])
}

fn leaf<'a>(name: &'static str, leaf: Leaf<'a>) -> Shape<'a> {
    tuple(name, DebugNode::Leaf(leaf))
}

fn fields<'a>(
    name: &'static str,
    labels: &'static [&'static str],
    nodes: &[DebugNode<'a>],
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

impl<'a> DebugNode<'a> {
    fn shape(self) -> Shape<'a> {
        match self {
            DebugNode::Leaf(leaf) => Shape::Leaf(leaf),
            DebugNode::Syntax(node) => fields(
                "Syntax",
                &["kind", "pos", "origin", "span"],
                &[
                    DebugNode::Kind(&node.kind),
                    DebugNode::Pos(node.pos),
                    DebugNode::Leaf(Leaf::Origin(node.origin)),
                    DebugNode::Span(&node.span),
                ],
            ),
            DebugNode::Kind(kind) => kind_shape(kind),
            DebugNode::Pos(pos) => fields(
                "Pos",
                &["line", "col"],
                &[
                    DebugNode::Leaf(Leaf::U32(pos.line)),
                    DebugNode::Leaf(Leaf::U32(pos.col)),
                ],
            ),
            DebugNode::Span(span) => match span {
                Some(range) => tuple("Some", DebugNode::Leaf(Leaf::Range(range))),
                None => unit("None"),
            },
            DebugNode::Items(items) => Shape::List(ListItems::Syntax(items.iter())),
            DebugNode::Pairs(pairs) => Shape::List(ListItems::Pairs(pairs.iter())),
            DebugNode::Pair(k, v) => fields("", &[], &[DebugNode::Syntax(k), DebugNode::Syntax(v)]),
        }
    }
}

fn kind_shape(kind: &SyntaxKind) -> Shape<'_> {
    match kind {
        SyntaxKind::Int(n) => leaf("Int", Leaf::Int(*n)),
        SyntaxKind::Float(x) => leaf("Float", Leaf::Float(*x)),
        SyntaxKind::Bool(b) => leaf("Bool", Leaf::Bool(*b)),
        SyntaxKind::Char(c) => leaf("Char", Leaf::Char(*c)),
        SyntaxKind::Str(s) => leaf("Str", Leaf::Str(s)),
        SyntaxKind::Symbol(s) => leaf("Symbol", Leaf::Str(s)),
        SyntaxKind::Key(k) => leaf("Key", Leaf::Str(k)),
        SyntaxKind::Unit => unit("Unit"),
        SyntaxKind::Nil => unit("Nil"),
        SyntaxKind::Quote(inner) => tuple("Quote", DebugNode::Syntax(inner)),
        SyntaxKind::List(items) => tuple("List", DebugNode::Items(items)),
        SyntaxKind::Vector(items) => tuple("Vector", DebugNode::Items(items)),
        SyntaxKind::Set(items) => tuple("Set", DebugNode::Items(items)),
        SyntaxKind::Map(entries) => tuple("Map", DebugNode::Pairs(entries)),
        SyntaxKind::Unsupported => unit("Unsupported"),
    }
}

enum DebugFrame<'a> {
    Fields { owner: DebugNode<'a>, next: usize },
    List { items: ListItems<'a>, started: bool },
}

struct Out<'f, 'b> {
    f: &'f mut fmt::Formatter<'b>,
    pretty: bool,
    depth: usize,
    on_newline: bool,
}

impl Out<'_, '_> {
    fn text(&mut self, s: &str) -> fmt::Result {
        for line in s.split_inclusive('\n') {
            self.indent()?;
            self.on_newline = line.ends_with('\n');
            self.f.write_str(line)?;
        }
        Ok(())
    }

    fn indent(&mut self) -> fmt::Result {
        const SPACES: &str = "                                                                ";
        if self.on_newline {
            let mut width = self.depth.saturating_mul(4);
            while width > 0 {
                let run = width.min(SPACES.len());
                self.f.write_str(&SPACES[..run])?;
                width -= run;
            }
        }
        Ok(())
    }

    fn leaf(&mut self, leaf: Leaf<'_>) -> fmt::Result {
        match leaf {
            Leaf::Int(n) => self.flagged(&n),
            Leaf::Float(x) => self.flagged(&x),
            Leaf::Bool(b) => self.flagged(&b),
            Leaf::Char(c) => self.flagged(&c),
            Leaf::U32(n) => self.flagged(&n),
            Leaf::Str(s) => self.flagged(&**s),
            Leaf::Origin(origin) => self.flagged(&origin),
            Leaf::Range(range) => self.flagged(range),
        }
    }

    fn flagged(&mut self, leaf: &(impl fmt::Debug + ?Sized)) -> fmt::Result {
        self.indent()?;
        self.on_newline = false;
        leaf.fmt(self.f)
    }

    fn field_start(&mut self, index: usize, label: Option<&str>) -> fmt::Result {
        let tuple = label.is_none();
        match (self.pretty, index) {
            (false, 0) => self.text(if tuple { "(" } else { " { " })?,
            (false, _) => self.text(", ")?,
            (true, 0) => {
                self.text(if tuple { "(\n" } else { " {\n" })?;
                self.depth += 1;
            }
            (true, _) => self.text(",\n")?,
        }
        match label {
            Some(label) => {
                self.text(label)?;
                self.text(": ")
            }
            None => Ok(()),
        }
    }

    fn fields_end(&mut self, tuple: bool) -> fmt::Result {
        if self.pretty {
            self.text(",\n")?;
            self.depth -= 1;
        }
        self.text(match (tuple, self.pretty) {
            (true, _) => ")",
            (false, true) => "}",
            (false, false) => " }",
        })
    }

    fn item_start(&mut self, started: bool) -> fmt::Result {
        match (self.pretty, started) {
            (false, false) => Ok(()),
            (false, true) => self.text(", "),
            (true, false) => {
                self.text("\n")?;
                self.depth += 1;
                Ok(())
            }
            (true, true) => self.text(",\n"),
        }
    }

    fn items_end(&mut self, started: bool) -> fmt::Result {
        if self.pretty && started {
            self.text(",\n")?;
            self.depth -= 1;
        }
        self.text("]")
    }
}

fn debug(root: DebugNode<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let mut out = Out {
        pretty: f.alternate(),
        f,
        depth: 0,
        on_newline: false,
    };
    let mut walk: Traversal<DebugFrame<'_>, Infallible> = Traversal::new();
    debug_open(root, &mut out, &mut walk)?;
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
                debug_open(node, &mut out, &mut walk)?;
            }
            DebugFrame::List { mut items, started } => {
                let Some(item) = items.next() else {
                    out.items_end(started)?;
                    continue;
                };
                out.item_start(started)?;
                walk.enter(DebugFrame::List {
                    items,
                    started: true,
                });
                debug_open(item, &mut out, &mut walk)?;
            }
        }
    }
    Ok(())
}

fn debug_open<'a>(
    node: DebugNode<'a>,
    out: &mut Out<'_, '_>,
    walk: &mut Traversal<DebugFrame<'a>, Infallible>,
) -> fmt::Result {
    match node.shape() {
        Shape::Leaf(leaf) => out.leaf(leaf),
        Shape::Fields { name, nodes, .. } => {
            if !name.is_empty() {
                out.text(name)?;
            }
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
    }
}
