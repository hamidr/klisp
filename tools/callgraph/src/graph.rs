//! A call graph over normalized function names and its cycles.

use std::collections::{BTreeSet, HashMap};

/// Functions merged by name: a function defined in several IR modules gets
/// the union of its callees, which can add cycles but never remove one.
#[derive(Debug, Default)]
pub struct CallGraph {
    names: Vec<String>,
    ids: HashMap<String, usize>,
    callees: Vec<BTreeSet<usize>>,
    indirect_calls: Vec<usize>,
}

impl CallGraph {
    /// Adds one function body: its direct callees and its indirect call sites.
    /// A body seen in several modules keeps its largest indirect-call count.
    pub fn add_function<'a>(
        &mut self,
        caller: &str,
        callees: impl IntoIterator<Item = &'a str>,
        indirect_calls: usize,
    ) {
        let from = self.id(caller);
        self.indirect_calls[from] = self.indirect_calls[from].max(indirect_calls);
        for callee in callees {
            let to = self.id(callee);
            self.callees[from].insert(to);
        }
    }

    /// Strongly connected components that contain a cycle (a self-call or
    /// two or more members), each member list sorted, the list sorted.
    pub fn cycles(&self) -> Vec<Vec<&str>> {
        let mut cycles: Vec<Vec<&str>> = self
            .components()
            .into_iter()
            .filter(|members| members.len() > 1 || self.callees[members[0]].contains(&members[0]))
            .map(|members| {
                let mut names: Vec<&str> =
                    members.iter().map(|&id| self.names[id].as_str()).collect();
                names.sort_unstable();
                names
            })
            .collect();
        cycles.sort_unstable();
        cycles
    }

    /// Triples `(caller, site, calls)`, sorted: `site` holds `calls` indirect
    /// calls and is either the gated `caller` itself or reached from it
    /// through direct calls of ungated functions only, such as a std shim
    /// that calls a `Box<dyn FnOnce>` for it.
    pub fn indirect_sites(&self, gated: impl Fn(&str) -> bool) -> Vec<(&str, &str, usize)> {
        let mut sites = Vec::new();
        for caller in (0..self.names.len()).filter(|&id| gated(&self.names[id])) {
            let mut seen = BTreeSet::from([caller]);
            let mut pending = vec![caller];
            while let Some(node) = pending.pop() {
                if self.indirect_calls[node] > 0 {
                    sites.push((
                        self.names[caller].as_str(),
                        self.names[node].as_str(),
                        self.indirect_calls[node],
                    ));
                }
                for &next in &self.callees[node] {
                    if !gated(&self.names[next]) && seen.insert(next) {
                        pending.push(next);
                    }
                }
            }
        }
        sites.sort_unstable();
        sites
    }

    fn id(&mut self, name: &str) -> usize {
        if let Some(&id) = self.ids.get(name) {
            return id;
        }
        let id = self.names.len();
        self.names.push(name.to_string());
        self.ids.insert(name.to_string(), id);
        self.callees.push(BTreeSet::new());
        self.indirect_calls.push(0);
        id
    }

    fn components(&self) -> Vec<Vec<usize>> {
        let mut tarjan = Tarjan::new(self.names.len());
        for root in 0..self.names.len() {
            if tarjan.index[root] == UNVISITED {
                tarjan.visit_from(root, &self.callees);
            }
        }
        tarjan.components
    }
}

const UNVISITED: usize = usize::MAX;

struct Tarjan {
    index: Vec<usize>,
    low: Vec<usize>,
    on_stack: Vec<bool>,
    stack: Vec<usize>,
    next: usize,
    components: Vec<Vec<usize>>,
}

impl Tarjan {
    fn new(size: usize) -> Self {
        Tarjan {
            index: vec![UNVISITED; size],
            low: vec![0; size],
            on_stack: vec![false; size],
            stack: Vec::new(),
            next: 0,
            components: Vec::new(),
        }
    }

    fn visit_from(&mut self, root: usize, callees: &[BTreeSet<usize>]) {
        let mut work: Vec<(usize, std::collections::btree_set::Iter<'_, usize>)> = Vec::new();
        self.enter(root);
        work.push((root, callees[root].iter()));
        while let Some((node, edges)) = work.last_mut() {
            let node = *node;
            match edges.next() {
                Some(&next) if self.index[next] == UNVISITED => {
                    self.enter(next);
                    work.push((next, callees[next].iter()));
                }
                Some(&next) => {
                    if self.on_stack[next] {
                        self.low[node] = self.low[node].min(self.index[next]);
                    }
                }
                None => {
                    work.pop();
                    if let Some((parent, _)) = work.last() {
                        self.low[*parent] = self.low[*parent].min(self.low[node]);
                    }
                    if self.low[node] == self.index[node] {
                        self.close_component(node);
                    }
                }
            }
        }
    }

    fn enter(&mut self, node: usize) {
        self.index[node] = self.next;
        self.low[node] = self.next;
        self.next += 1;
        self.stack.push(node);
        self.on_stack[node] = true;
    }

    fn close_component(&mut self, root: usize) {
        let mut members = Vec::new();
        while let Some(member) = self.stack.pop() {
            self.on_stack[member] = false;
            members.push(member);
            if member == root {
                break;
            }
        }
        self.components.push(members);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(edges: &[(&str, &[&str])]) -> CallGraph {
        let mut graph = CallGraph::default();
        for (caller, callees) in edges {
            graph.add_function(caller, callees.iter().copied(), 0);
        }
        graph
    }

    #[test]
    fn given_an_acyclic_graph_when_searched_then_there_are_no_cycles() {
        let graph = graph(&[("a", &["b", "c"]), ("b", &["c"]), ("c", &[])]);
        assert!(graph.cycles().is_empty());
    }

    #[test]
    fn given_a_self_call_when_searched_then_it_is_a_one_member_cycle() {
        let graph = graph(&[("main", &["walk"]), ("walk", &["walk", "leaf"])]);
        assert_eq!(graph.cycles(), vec![vec!["walk"]]);
    }

    #[test]
    fn given_mutual_recursion_when_searched_then_members_come_sorted_in_one_cycle() {
        let graph = graph(&[("z", &["y"]), ("y", &["x"]), ("x", &["z"]), ("q", &["q"])]);
        assert_eq!(graph.cycles(), vec![vec!["q"], vec!["x", "y", "z"]]);
    }

    #[test]
    fn given_a_function_defined_in_two_modules_when_merged_then_callees_are_united() {
        let graph = graph(&[("a", &["b"]), ("b", &[]), ("b", &["a"])]);
        assert_eq!(graph.cycles(), vec![vec!["a", "b"]]);
    }

    #[test]
    fn given_a_chain_far_deeper_than_the_stack_when_searched_then_it_does_not_overflow() {
        let names: Vec<String> = (0..200_000).map(|i| format!("f{i}")).collect();
        let mut graph = CallGraph::default();
        for pair in names.windows(2) {
            graph.add_function(&pair[0], [pair[1].as_str()], 0);
        }
        graph.add_function(&names[names.len() - 1], [names[0].as_str()], 0);
        let cycles = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || graph.cycles().iter().map(Vec::len).collect::<Vec<_>>())
            .expect("spawns")
            .join()
            .expect("no overflow");
        assert_eq!(cycles, vec![200_000]);
    }

    fn gated(name: &str) -> bool {
        name.starts_with("ours::")
    }

    #[test]
    fn given_gated_functions_with_indirect_calls_when_listed_then_each_is_its_own_site() {
        let mut graph = CallGraph::default();
        graph.add_function("ours::b", ["ours::c"], 2);
        graph.add_function("ours::a", [], 1);
        graph.add_function("ours::c", [], 0);
        assert_eq!(
            graph.indirect_sites(gated),
            vec![("ours::a", "ours::a", 1), ("ours::b", "ours::b", 2)]
        );
    }

    #[test]
    fn given_a_function_defined_in_two_modules_when_merged_then_its_indirect_count_is_the_larger() {
        let mut graph = CallGraph::default();
        graph.add_function("ours::a", [], 2);
        graph.add_function("ours::a", [], 1);
        assert_eq!(graph.indirect_sites(gated), vec![("ours::a", "ours::a", 2)]);
    }

    #[test]
    fn given_an_indirect_call_in_std_reached_from_gated_code_when_listed_then_the_gated_caller_owns_it(
    ) {
        let mut graph = CallGraph::default();
        graph.add_function("ours::run", ["std::call_once_shim", "ours::helper"], 0);
        graph.add_function("std::call_once_shim", ["std::inner"], 0);
        graph.add_function("std::inner", [], 1);
        graph.add_function("ours::helper", ["std::other"], 0);
        graph.add_function("std::other", [], 1);
        graph.add_function("std::unreached", [], 1);
        assert_eq!(
            graph.indirect_sites(gated),
            vec![
                ("ours::helper", "std::other", 1),
                ("ours::run", "std::inner", 1)
            ]
        );
    }
}
