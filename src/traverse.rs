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

/// One step of a walk: a node to handle, or the exit work scheduled when a
/// node was handled.
#[derive(Debug, PartialEq)]
pub(crate) enum Event<N, X> {
    Enter(N),
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the value walks of ADR-032 T4 and T5 schedule exits"
        )
    )]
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

    /// Schedules `node` to be entered next.
    pub(crate) fn enter(&mut self, node: N) {
        self.pending.push(Event::Enter(node));
    }

    /// Schedules `nodes` to be entered next, in the order given.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the value walks of ADR-032 T4 and T5 enter children"
        )
    )]
    pub(crate) fn enter_all(&mut self, nodes: impl IntoIterator<Item = N>) {
        let start = self.pending.len();
        self.pending.extend(nodes.into_iter().map(Event::Enter));
        self.pending[start..].reverse();
    }

    /// Schedules `exit` to be delivered next.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the value walks of ADR-032 T4 and T5 schedule exits"
        )
    )]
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
