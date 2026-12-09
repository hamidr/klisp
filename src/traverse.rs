//! The one traversal engine of ADR-032 Decision 3: a walk over a tree that
//! keeps its pending work on a heap stack instead of the call stack, so the
//! depth of the tree never decides the depth of the recursion.
//!
//! A walk owns a [`Traversal`] and pulls [`Event`]s from it with
//! [`Traversal::next`]. On [`Event::Enter`] the walk handles one node and
//! schedules what follows it: its children with [`Traversal::enter`] or
//! [`Traversal::enter_all`], and work for after the children with
//! [`Traversal::exit`]. Scheduled events form a stack: what is scheduled last
//! is delivered first, and [`Traversal::enter_all`] delivers its nodes in the
//! order given. So a walk that on entering a node calls `exit` and then
//! `enter_all` with the node's children sees every child's whole subtree, in
//! order, and then that exit; a walk that needs no exit skips it.
//!
//! The node type is whatever the walk needs: a borrowed node (`&Value`), a
//! pair of borrowed nodes for comparison, or an owned node that gives up its
//! children, as Value's drop does. The exit payload is separate, so an exit
//! can carry what the walk must finish (a closing bracket, a pending build)
//! rather than the node.

use std::cell::{Cell, RefCell};
use std::convert::Infallible;
use std::fmt;

/// One step of a walk: a node to handle, or the exit work scheduled when a
/// node was handled.
#[derive(Debug, PartialEq)]
pub(crate) enum Event<N, X> {
    Enter(N),
    Exit(X),
}

/// The pending events of one walk, on the heap; see the module doc.
#[derive(Debug)]
pub(crate) struct Traversal<N, X> {
    pending: Vec<Event<N, X>>,
}

impl<N, X> Traversal<N, X> {
    /// A traversal with nothing scheduled.
    pub(crate) const fn new() -> Self {
        Traversal {
            pending: Vec::new(),
        }
    }

    /// A traversal with pre-allocated pending capacity.
    pub(crate) fn with_capacity(cap: usize) -> Self {
        Traversal {
            pending: Vec::with_capacity(cap),
        }
    }

    /// Schedules `node` to be entered next.
    pub(crate) fn enter(&mut self, node: N) {
        self.pending.push(Event::Enter(node));
    }

    /// Schedules `nodes` to be entered next, in the order given.
    pub(crate) fn enter_all(&mut self, nodes: impl IntoIterator<Item = N>) {
        let start = self.pending.len();
        self.pending.extend(nodes.into_iter().map(Event::Enter));
        self.pending[start..].reverse();
    }

    /// Schedules `exit` to be delivered next.
    pub(crate) fn exit(&mut self, exit: X) {
        self.pending.push(Event::Exit(exit));
    }

    /// The event scheduled last, or `None` once the walk is done.
    pub(crate) fn next(&mut self) -> Option<Event<N, X>> {
        self.pending.pop()
    }

    /// Frees the stack's spare room above `capacity` slots, so one huge walk
    /// does not pin its peak memory to a traversal that is kept and reused.
    pub(crate) fn shrink_to(&mut self, capacity: usize) {
        self.pending.shrink_to(capacity);
    }
}

/// Slots a per-thread drop drain keeps between drops, so one huge drop does
/// not pin its peak memory.
pub(crate) const DRAIN_KEPT_SLOTS: usize = 256;

/// Per-thread iterative drop drain backed by [`Traversal`].
///
/// The first drop that hands orphans to `free` runs the loop and frees each
/// orphan that freeing schedules until none remain; nested drops on the same
/// thread only enqueue their orphans and return immediately.
pub(crate) struct DropDrain<T> {
    running: Cell<bool>,
    pending: RefCell<Traversal<T, Infallible>>,
}

impl<T> DropDrain<T> {
    pub(crate) const fn new() -> Self {
        DropDrain {
            running: Cell::new(false),
            pending: RefCell::new(Traversal::new()),
        }
    }

    pub(crate) fn free(&self, orphans: T) {
        if self.running.get() {
            self.pending.borrow_mut().enter(orphans);
            return;
        }
        self.running.set(true);
        let _running = Running(&self.running);
        drop(orphans);
        while let Some(event) = self.next() {
            match event {
                Event::Enter(orphans) => drop(orphans),
                Event::Exit(never) => match never {},
            }
        }
        self.pending.borrow_mut().shrink_to(DRAIN_KEPT_SLOTS);
    }

    fn next(&self) -> Option<Event<T, Infallible>> {
        self.pending.borrow_mut().next()
    }
}

struct Running<'a>(&'a Cell<bool>);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Indentation-aware writer for iterative `Debug` implementations that match
/// `#[derive(Debug)]` in both plain (`{:?}`) and alternate (`{:#?}`) forms.
pub(crate) struct DebugOut<'f, 'b> {
    f: &'f mut fmt::Formatter<'b>,
    pretty: bool,
    depth: usize,
    on_newline: bool,
}

impl<'f, 'b> DebugOut<'f, 'b> {
    pub(crate) fn new(f: &'f mut fmt::Formatter<'b>) -> Self {
        DebugOut {
            pretty: f.alternate(),
            f,
            depth: 0,
            on_newline: false,
        }
    }

    pub(crate) fn text(&mut self, s: &str) -> fmt::Result {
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

    pub(crate) fn flagged(&mut self, leaf: &(impl fmt::Debug + ?Sized)) -> fmt::Result {
        self.indent()?;
        self.on_newline = false;
        leaf.fmt(self.f)
    }

    pub(crate) fn field_start(&mut self, index: usize, label: Option<&str>) -> fmt::Result {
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

    pub(crate) fn fields_end(&mut self, tuple: bool) -> fmt::Result {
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

    pub(crate) fn item_start(&mut self, started: bool) -> fmt::Result {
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

    pub(crate) fn items_end(&mut self, close: &str, started: bool) -> fmt::Result {
        if self.pretty && started {
            self.text(",\n")?;
            self.depth -= 1;
        }
        self.text(close)
    }
}

#[cfg(test)]
mod tests {
    use super::{Event, Traversal};

    #[derive(Debug)]
    struct Tree {
        label: u32,
        children: Vec<Tree>,
    }

    fn tree(label: u32, children: Vec<Tree>) -> Tree {
        Tree { label, children }
    }

    fn events_of(root: &Tree) -> Vec<Event<u32, u32>> {
        let mut walk = Traversal::new();
        walk.enter(root);
        let mut seen = Vec::new();
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(node) => {
                    seen.push(Event::Enter(node.label));
                    walk.exit(node.label);
                    walk.enter_all(&node.children);
                }
                Event::Exit(label) => seen.push(Event::Exit(label)),
            }
        }
        seen
    }

    #[test]
    fn given_a_nested_tree_when_walked_with_exits_then_each_subtree_is_entered_in_order_before_its_exit(
    ) {
        let root = tree(1, vec![tree(2, vec![tree(3, vec![])]), tree(4, vec![])]);

        let seen = events_of(&root);

        use Event::{Enter, Exit};
        assert_eq!(
            seen,
            [
                Enter(1),
                Enter(2),
                Enter(3),
                Exit(3),
                Exit(2),
                Enter(4),
                Exit(4),
                Exit(1)
            ]
        );
    }

    #[test]
    fn given_a_single_node_when_walked_then_it_is_entered_and_exited_once() {
        assert_eq!(
            events_of(&tree(7, vec![])),
            [Event::Enter(7), Event::Exit(7)]
        );
    }

    #[test]
    fn given_an_empty_traversal_when_polled_then_it_yields_nothing() {
        let mut walk: Traversal<u32, ()> = Traversal::new();
        assert_eq!(walk.next(), None);
        walk.enter_all(Vec::new());
        assert_eq!(walk.next(), None);
    }

    #[test]
    fn given_events_scheduled_in_two_steps_when_polled_then_the_later_step_comes_first() {
        let mut walk: Traversal<u32, &str> = Traversal::new();
        walk.enter_all([1, 2]);
        walk.exit("after-3");
        walk.enter(3);

        let order: Vec<_> = std::iter::from_fn(|| walk.next()).collect();

        assert_eq!(
            order,
            [
                Event::Enter(3),
                Event::Exit("after-3"),
                Event::Enter(1),
                Event::Enter(2)
            ]
        );
    }

    #[test]
    fn given_a_walk_without_exits_when_it_visits_a_pair_of_trees_then_it_stops_at_the_first_difference(
    ) {
        let left = tree(1, vec![tree(2, vec![]), tree(3, vec![tree(5, vec![])])]);
        let right = tree(1, vec![tree(2, vec![]), tree(3, vec![tree(6, vec![])])]);
        let mut walk: Traversal<(&Tree, &Tree), ()> = Traversal::new();
        walk.enter((&left, &right));
        let mut compared = Vec::new();
        let mut differ = None;
        while let Some(Event::Enter((a, b))) = walk.next() {
            compared.push(a.label);
            if a.label != b.label || a.children.len() != b.children.len() {
                differ = Some((a.label, b.label));
                break;
            }
            walk.enter_all(a.children.iter().zip(&b.children));
        }

        assert_eq!(differ, Some((5, 6)));
        assert_eq!(compared, [1, 2, 3, 5]);
    }

    #[test]
    fn given_a_chain_a_million_deep_when_walked_on_a_64_kib_thread_then_it_finishes_without_recursion(
    ) {
        let depth = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(|| {
                let mut walk: Traversal<u32, u32> = Traversal::new();
                walk.enter(0);
                let mut deepest = 0;
                while let Some(event) = walk.next() {
                    if let Event::Enter(level) = event {
                        deepest = level;
                        walk.exit(level);
                        if level < 1_000_000 {
                            walk.enter(level + 1);
                        }
                    }
                }
                deepest
            })
            .expect("spawns a 64 KiB thread")
            .join()
            .expect("walks without overflowing");

        assert_eq!(depth, 1_000_000);
    }

    #[test]
    fn given_a_traversal_that_grew_when_shrunk_then_its_room_falls_and_it_still_walks() {
        let mut walk: Traversal<u32, ()> = Traversal::new();
        walk.enter_all(0..10_000);
        while walk.next().is_some() {}
        walk.shrink_to(16);
        assert!(walk.pending.capacity() <= 16);
        walk.enter(1);
        assert_eq!(walk.next(), Some(Event::Enter(1)));
    }
}
