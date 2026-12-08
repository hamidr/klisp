//! Fixture for `scripts/callgraph-gate.sh --self-test`.
//!
//! The base build holds one cycle (the derived drop glue of a recursive
//! type, as in `klisp::types::Type`), indirect calls through `dyn Fn` and
//! `dyn Node`, one method of a crate trait callable through a vtable, and
//! four non-recursive callbacks run by std (a `Once` closure, a `Display`
//! formatted through a vtable, a scoped-thread closure, a `catch_unwind`
//! closure). Each feature adds or removes one finding; most add a recursion
//! that runs through an indirect call inside std, and the `*-recursive`
//! features change only the body of a callback the base already has.

/// Runs a callback once through `Once::call_once`.
pub fn once_value(n: u64) -> u64 {
    let once = std::sync::Once::new();
    let mut out = 0;
    #[cfg(not(feature = "once-recursive"))]
    once.call_once(|| out = n + 1);
    #[cfg(feature = "once-recursive")]
    once.call_once(|| out = if n == 0 { 0 } else { once_value(n - 1) });
    out
}

/// A borrowed chain formatted through `&dyn Display` inside std.
pub struct Chain(pub Option<&'static Chain>);

impl std::fmt::Display for Chain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            #[cfg(feature = "display-recursive")]
            Some(next) => write!(f, "chain {next}"),
            _ => write!(f, "chain {}", 0),
        }
    }
}

/// Formats a chain, which takes the address of its `Display::fmt`.
pub fn show_chain(chain: &Chain) -> String {
    format!("{chain}")
}

/// Runs a callback on a scoped thread, the shape of ADR-032's stack helper.
pub fn on_scoped_thread(n: u64) -> u64 {
    std::thread::scope(|scope| {
        #[cfg(not(feature = "scope-recursive"))]
        let worker = scope.spawn(move || n + 1);
        #[cfg(feature = "scope-recursive")]
        let worker = scope.spawn(move || if n == 0 { 0 } else { on_scoped_thread(n - 1) });
        worker.join().unwrap_or(0)
    })
}

/// Runs a callback under `catch_unwind`, as klisp-capi's guard does.
pub fn guarded(n: u64) -> u64 {
    #[cfg(not(feature = "catch-recursive"))]
    let result = std::panic::catch_unwind(move || n + 1);
    #[cfg(feature = "catch-recursive")]
    let result = std::panic::catch_unwind(move || if n == 0 { 0 } else { guarded(n - 1) });
    result.unwrap_or(0)
}

#[cfg(not(feature = "without-tree"))]
/// A recursive owned tree, dropped by recursive compiler-generated glue.
pub enum Tree {
    /// No children.
    Leaf,
    /// Two owned children.
    Node(Box<Tree>, Box<Tree>),
    #[cfg(feature = "tree-extra-member")]
    /// An extra member that joins the existing drop-glue cycle.
    Tail(Box<TreeTail>),
}

#[cfg(all(not(feature = "without-tree"), feature = "tree-extra-member"))]
/// Joins `Tree`'s drop-glue cycle when `tree-extra-member` is enabled.
pub struct TreeTail(pub Option<Box<Tree>>);

#[cfg(not(feature = "without-tree"))]
/// Counts the leaves on a heap stack, so only the drop glue recurses.
pub fn leaves(tree: Tree) -> usize {
    let mut pending = vec![tree];
    let mut count = 0;
    while let Some(next) = pending.pop() {
        match next {
            Tree::Leaf => count += 1,
            Tree::Node(left, right) => {
                pending.push(*left);
                pending.push(*right);
            }
            #[cfg(feature = "tree-extra-member")]
            Tree::Tail(tail) => {
                if let Some(child) = tail.0 {
                    pending.push(*child);
                }
            }
        }
    }
    count
}

/// Calls a host function through a trait object.
pub fn apply(host: &dyn Fn(usize) -> usize, value: usize) -> usize {
    #[cfg(feature = "second-indirect")]
    let value = host(value);
    host(value)
}

/// A crate trait called through `dyn`.
pub trait Node {
    /// Evaluates the node.
    fn eval(&self) -> u64;
}

/// A leaf node.
pub struct Lit(pub u64);

impl Node for Lit {
    fn eval(&self) -> u64 {
        self.0
    }
}

/// Evaluates any node through its vtable.
pub fn eval_dyn(node: &dyn Node) -> u64 {
    node.eval()
}

pub(crate) trait PrivateCodec {
    fn encode(&self) -> u64;
}

impl PrivateCodec for Lit {
    fn encode(&self) -> u64 {
        self.0
    }
}

/// Calls a crate-private trait generically; must not appear as `dyn-impl`.
pub fn encode_lit(lit: &Lit) -> u64 {
    encode_generic(lit)
}

fn encode_generic<C: PrivateCodec>(codec: &C) -> u64 {
    codec.encode()
}

#[cfg(feature = "private-dyn")]
/// Coerces a crate-private trait to `&dyn`; must still appear via `address` and `indirect`.
pub fn encode_private_dyn(lit: &Lit) -> u64 {
    let codec: &dyn PrivateCodec = lit;
    codec.encode()
}

#[cfg(feature = "dyn-second-impl")]
/// A second impl that recurses through the listed `eval_dyn` site.
pub struct Neg(pub Box<dyn Node>);

#[cfg(feature = "dyn-second-impl")]
impl Node for Neg {
    fn eval(&self) -> u64 {
        eval_dyn(&*self.0)
    }
}

#[cfg(feature = "extra-self")]
/// Direct recursion the gate must reject.
pub fn countdown(n: u64) -> u64 {
    if n == 0 {
        0
    } else {
        countdown(n - 1)
    }
}

#[cfg(feature = "extra-mutual")]
/// Mutual recursion the gate must reject.
pub fn is_even(n: u64) -> bool {
    n == 0 || is_odd(n - 1)
}

#[cfg(feature = "extra-mutual")]
/// Mutual recursion the gate must reject.
pub fn is_odd(n: u64) -> bool {
    n != 0 && is_even(n - 1)
}

#[cfg(feature = "extra-indirect")]
/// An indirect call site the gate must reject.
pub fn apply_boxed(host: Box<dyn FnOnce() -> usize>) -> usize {
    host()
}

#[cfg(feature = "debug-ref")]
#[derive(Debug)]
/// Derived Debug recursing through `&dyn Debug` inside std, with no drop glue.
pub enum RefTree {
    /// No child.
    Leaf,
    /// A borrowed child.
    Node(&'static RefTree),
}

#[cfg(feature = "debug-ref")]
/// Formats a borrowed tree.
pub fn show_ref_tree(tree: &RefTree) -> String {
    format!("{tree:?}")
}

#[cfg(feature = "display-ref")]
/// Display recursing through `debug_tuple().field()`.
pub enum TupleTree {
    /// No child.
    Leaf,
    /// A borrowed child.
    Node(&'static TupleTree),
}

#[cfg(feature = "display-ref")]
impl std::fmt::Display for TupleTree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TupleTree::Leaf => f.write_str("leaf"),
            TupleTree::Node(child) => f
                .debug_tuple("Node")
                .field(&format_args!("{child}"))
                .finish(),
        }
    }
}

#[cfg(feature = "once")]
/// Recursion through `Once::call_once`.
pub fn once_depth(n: u64) -> u64 {
    let once = std::sync::Once::new();
    let mut out = 0;
    once.call_once(|| out = if n == 0 { 0 } else { once_depth(n - 1) });
    out
}

#[cfg(feature = "once-lock")]
/// Recursion through `OnceLock::get_or_init`.
pub fn once_lock_depth(n: u64) -> u64 {
    let cell = std::sync::OnceLock::new();
    *cell.get_or_init(|| if n == 0 { 0 } else { once_lock_depth(n - 1) })
}

#[cfg(feature = "lazy")]
/// Recursion through `LazyLock`.
pub fn lazy_depth(n: u64) -> u64 {
    let cell = std::sync::LazyLock::new(|| if n == 0 { 0 } else { lazy_depth(n - 1) });
    *cell
}
