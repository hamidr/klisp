# klisp

[![crates.io](https://img.shields.io/crates/v/klisp.svg)](https://crates.io/crates/klisp)
[![docs.rs](https://docs.rs/klisp/badge.svg)](https://docs.rs/klisp)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://opensource.org/licenses/MIT)

An embeddable, statically typed, pure Clojure-flavored Lisp for Rust hosts.

Embed user-supplied rules, expressions, plugins, and durable workflows in Rust
without giving up static safety, determinism, or resource control.

## Why klisp?

- **Static types without ceremony.** Hindley-Milner type inference checks
  scripts at compile time and reports exact typed signatures to your Rust host,
  using concise Clojure-like EDN syntax.
- **Pure and sandboxed by default.** No ambient IO, no mutable state, and no
  runaway execution. Every call runs on a stack bytecode VM under explicit
  fuel, depth, and memory budgets.
- **Resumable, host-controlled IO.** With the `io` feature, scripts stay pure
  and return inert `(io T)` values using direct-style `!` / `io/await` or
  combinators. Your host executes commands, batches independent effects, and
  persists `Journal` and `IoCache` snapshots to resume across restarts.
- **Compile once, ship as text.** Compiled functions serialize to inspectable
  plain-text bytecode artifacts (`to_artifact_text` / `from_artifact_text`),
  with parser helpers (`scan_balanced_form`, `inspect_form`, offset-framed
  diagnostics) for embedding inside larger host grammars.
- **Pay only for what you use.** Zero feature flags compile a single pure
  function. Opt into `io`, lazy stream blueprints (`pipe`), hygienic pattern
  macros (`macros`), multi-function `modules`, and `include` / `fs-loader` as
  needed.

## Installation

```toml
[dependencies]
klisp = "0.3"
```

Or enable optional language features:

```toml
[dependencies]
klisp = { version = "0.3", features = ["io", "pipe", "macros", "modules", "fs-loader"] }
```

## Quick start

Compile a function from source, inspect its inferred signature, run it under a
budget, and round-trip it as a serialized artifact:

```rust
use klisp::{declare, CompiledFn, Limits, Value, DEFAULT_FUEL};

let tier = declare(
    "tier",
    r#"(fn [score]
         (cond (>= score 90) "gold"
               (>= score 50) "silver"
               :else         "bronze"))"#,
)
.expect("valid klisp function");

assert_eq!(tier.signature().to_string(), "(int) -> text");

let outcome = tier.call(&[Value::Int(95)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(outcome.result.unwrap(), Value::text("gold"));

let artifact = tier.to_artifact_text();
let restored = CompiledFn::from_artifact_text(&artifact).expect("valid artifact");
assert_eq!(restored.signature(), tier.signature());
```

## Host-controlled IO (`io` feature)

With `io` enabled, functions annotated with `^(io _)` can invoke host-registered
commands using direct-style `!` (or `io/await`) and combinators (`io/map`,
`io/all`, `io/both`, `io/catch`, and friends). The host drives execution step by
step and can serialize both the replay `Journal` and VM continuation `IoCache`
between steps:

```rust
# #[cfg(feature = "io")]
# fn main() {
use klisp::{
    declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, IoCache, Journal,
    StepResult, Value, DEFAULT_FUEL,
};

let dialect = Dialect::new().command(CommandSig::new(
    "post",
    vec![
        CommandType::Scalar(BoundaryType::Text),
        CommandType::Scalar(BoundaryType::Text),
    ],
    CommandType::Scalar(BoundaryType::Int),
));

let notify = declare_with(
    &dialect,
    "notify",
    r#"(fn ^(io _) [url]
         (= (! (post url "hi")) 200))"#,
)
.expect("valid IO function");

assert_eq!(notify.signature().to_string(), "(text) -> (io bool)");

let args = [Value::text("https://example.test")];
let mut journal = Journal::new();
let mut cache = IoCache::new();
let limits = ChainLimits::unbounded(DEFAULT_FUEL);

let step0 = notify.step_cached(&args, &journal, &mut cache, &limits);
let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
    panic!("expected command");
};
assert_eq!(command.name, "post");

journal.push(command.name, command.args, Value::Int(200));
let restored_journal = Journal::from_text(&journal.to_text()).expect("valid journal");
let mut restored_cache = IoCache::from_text(&cache.to_text()).expect("valid cache");

let step1 = notify.step_cached(
    &args,
    &restored_journal,
    &mut restored_cache,
    &limits.with_fuel_spent(step0.fuel_used),
);
assert_eq!(step1.result.unwrap(), StepResult::Done(Value::Bool(true)));
# }
# #[cfg(not(feature = "io"))]
# fn main() {}
```

Both `Journal::to_text` and `IoCache::to_text` emit plain, inspectable text;
hosts storing large snapshots can compress them (for example with gzip or zstd)
at the storage layer.

## Hygienic pattern macros (`macros` feature)

Define domain-specific syntax with `defsyntax` (`?x` pattern variables and `...`
repetition) or opt into `STANDARD_PRELUDE`:

- **Function and IO sugar**: `pred`, `action`, `io/do`.
- **Threading**: `->`, `->>`, `as->` (accepting both `(f args ...)` and
  bare-symbol `f` steps).
- **Option threading and binding**: `some->`, `some->>` (short-circuiting on
  `nil` without double-wrapping `option`), `if_let`
  (`(if_let [x opt] then else)`), and `when_let` (`(when_let [x opt] body)`
  returning `(option R)`).
- **Module sugar**: `defn` for top-level definitions in `declare_module`,
  supporting plain `(defn name [params] body)`, scalar return hints
  `(defn name ^ret [params] body)`, closed record return hints
  `(defn name ^{:age int :name text} [params] body)`, and
  `(defn name ^(io _) [params] body)`.

Expansion depth and node count are bounded by `ExpansionLimits`, and
`CompiledFn::expanded()` exports macro-free source that compiles with an empty
`Dialect`:

```rust
# #[cfg(feature = "macros")]
# fn main() {
use klisp::{declare, declare_with, Dialect, ExpansionLimits, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new()
    .with_standard_prelude()
    .prelude(
        r#"(defsyntax add
             ([?a ?b] (+ ?a ?b))
             ([?a ?b ...] (+ ?a (add ?b ...))))"#,
    )
    .with_expansion_limits(ExpansionLimits::default());

let adult = declare_with(&dialect, "adult", "(pred [age] (>= age 18))")
    .expect("valid predicate");
assert_eq!(adult.signature().to_string(), "(int) -> bool");
assert_eq!(
    declare("adult", adult.expanded()).unwrap().signature(),
    adult.signature(),
);

let bonus = declare_with(
    &dialect,
    "bonus",
    r#"(fn [k]
         (let [scores (-> {"a" 10} (assoc "b" 20) (update "b" (fn [v] (+ v 5))))
               double_opt (fn [n] (some (* n 2)))]
           (if_let [v (some-> (get scores k) double_opt)]
             v
             0)))"#,
)
.expect("valid prelude macro call");
let bonus_out = bonus.call(&[Value::text("b")], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(bonus_out.result.unwrap(), Value::Int(50));

let sum3 = declare_with(&dialect, "sum3", "(fn [a b c] (add a b c))")
    .expect("valid macro call");
let out = sum3.call(
    &[Value::Int(1), Value::Int(2), Value::Int(3)],
    &Limits::unbounded(DEFAULT_FUEL),
);
assert_eq!(out.result.unwrap(), Value::Int(6));
# }
# #[cfg(not(feature = "macros"))]
# fn main() {}
```

## Modules and includes (`modules`, `include`, `fs-loader`)

Compile multi-function sources with mutual recursion via `declare_module` and
share definitions across files through a custom loader (`Dialect::with_loader`)
or a root-confined file loader (`Dialect::with_fs_loader`). Functions with
boundary signatures are exported on `Module`; internal helpers stay private.
When `macros` is enabled, top-level macros such as `STANDARD_PRELUDE`'s `defn`
(plain, scalar return hint `^ret`, closed record hint `^{:k T}`, and `^(io _)`)
expand before module definitions are lowered:

```rust
# #[cfg(all(feature = "modules", feature = "include"))]
# fn main() {
use klisp::{declare_module, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new().with_loader(|name| match name {
    "math.klisp" => Ok("(def double (fn [x] (* x 2)))".to_string()),
    other => Err(format!("unknown include: {other}")),
});

let module = declare_module(
    &dialect,
    "app",
    r#"(include "math.klisp")
       (def helper_list (fn [x] (cons x '())))
       (def quadruple (fn [x] (double (double x))))"#,
)
.expect("valid module");

assert!(module.get("helper_list").is_none());
let quad = module.get("quadruple").expect("public function");
let out = quad.call(&[Value::Int(3)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(12));
# }
# #[cfg(not(all(feature = "modules", feature = "include")))]
# fn main() {}
```

With `macros` and `io` enabled alongside `modules`, `defn` writes all three
top-level function forms directly:

```rust
# #[cfg(all(feature = "modules", feature = "macros", feature = "io"))]
# fn main() {
use klisp::{declare_module, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new().with_standard_prelude();
let module = declare_module(
    &dialect,
    "defs",
    r#"(defn inc [x] (+ x 1))
       (defn add_one ^int [x] (inc x))
       (defn echo ^(io _) [x] (io/done (add_one x)))"#,
)
.expect("valid defn module");

let out = module
    .get("add_one")
    .unwrap()
    .call(&[Value::Int(4)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(5));
assert_eq!(
    module.get("echo").unwrap().signature().to_string(),
    "(int) -> (io int)",
);
# }
# #[cfg(not(all(feature = "modules", feature = "macros", feature = "io")))]
# fn main() {}
```

## Structural records

Statically typed structural records with row polymorphism are built into the
zero-feature core, backed by deterministic sorted keys (`BTreeMap`) and bounded
memory accounting:

- **Record literals vs maps**: A non-empty `{:name "ada" :age 30}` whose keys
  are all `:keyword` literals lowers to a closed structural record. Non-keyword
  keys lower to a homogeneous map `{k v}`, and empty `{}` remains an empty map.
  Duplicate keys or mixing `:keyword` and non-keyword keys in one `{...}`
  literal is a compile-time error.
- **Row-polymorphic field access**: `(:age u)` reads field `:age` with inferred
  type `{:age T | r} -> T`. A bare `:name` in expression position is a
  first-class accessor function (for example `(map :name users)` or
  `(pipe/map p :amount)`). `let`-bound functions and module `def`s generalize
  row variables so helpers work across different record shapes carrying the
  required fields.
- **Destructuring and pattern matching**: Both Clojure `{:keys [name age]}`
  shorthand and explicit `{:name n :age a}` (including nested patterns) work in
  `let`, `fn`/`defn` parameters, `loop` bindings, and `match` arms (with
  refutable nested sub-patterns in `match`).
- **Closed record type hints**: Annotate `fn` parameters or returns (and `defn`
  returns) with closed record hints such as `^{:age int :name text}`.
- **Same-type updates**: `(assoc u :age 31)` (with one or more `:k v` pairs)
  and `(update u :age f)` require every updated field to exist in the record's
  type and preserve its type, catching field-name typos at compile time. With
  `io`, `!` / `io/await` works inside `(update u :age f)` with full `IoCache`
  snapshot and resume support.
- **Host IO and stream boundary (`io`, `pipe`)**: Use `CommandType::Record`
  (`CommandType::record`) and `Value::Record` (`Value::record`) to pass and
  receive non-empty closed typed records across IO commands and `pipe`
  sources/sinks. Top-level `BoundaryType` (`CompiledFn::call` signatures)
  remains scalar-only.

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

let describe = declare(
    "describe",
    r#"(fn [name age]
         (let [adult? (fn [{:keys [age]}] (>= age 18))
               make_user (fn ^{:age int :name text} [n a] {:name n :age a})
               u1 (make_user name age)
               u2 (update (assoc u1 :age (+ (:age u1) 1)) :age (fn [a] (+ a 1)))
               tagged {:name "lin" :age 25 :role "admin"}
               names (map :name (cons u2 (cons {:name "bob" :age 12} '())))]
           (let [{:name first_name :age new_age} u2]
             (if (and (adult? u2) (adult? tagged) (= new_age 32))
               (fold (fn [s acc] (if (= acc "") s (str acc "," s))) "" names)
               first_name))))"#,
)
.expect("valid record function");

let out = describe.call(
    &[Value::text("ada"), Value::Int(30)],
    &Limits::unbounded(DEFAULT_FUEL),
);
assert_eq!(out.result.unwrap(), Value::text("ada,bob"));
```

With `io` enabled, host commands (and `pipe` sources/sinks) can accept and
return closed typed records via `CommandType::Record` and `Value::Record`:

```rust
# #[cfg(feature = "io")]
# fn main() {
use klisp::{
    declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, Journal,
    StepResult, Value, DEFAULT_FUEL,
};
use std::collections::BTreeMap;
use std::sync::Arc;

let user_ty = CommandType::record(BTreeMap::from([
    ("name".to_string(), CommandType::Scalar(BoundaryType::Text)),
    ("age".to_string(), CommandType::Scalar(BoundaryType::Int)),
]));
let dialect = Dialect::new().command(CommandSig::new(
    "fetch_user",
    vec![CommandType::Scalar(BoundaryType::Int)],
    user_ty,
));

let greet = declare_with(
    &dialect,
    "greet",
    r#"(fn ^(io _) [id]
         (let [{:keys [name age]} (! (fetch_user id))]
           (if (>= age 18)
             (str "adult:" name)
             (str "minor:" name))))"#,
)
.expect("valid record IO function");

let args = [Value::Int(7)];
let mut journal = Journal::new();
let limits = ChainLimits::unbounded(DEFAULT_FUEL);

let step0 = greet.step(&args, &journal, &limits);
let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
    panic!("expected fetch_user command");
};
assert_eq!(command.name, "fetch_user");

let user_val = Value::record(BTreeMap::from([
    (Arc::from("name"), Value::text("ada")),
    (Arc::from("age"), Value::Int(30)),
]));
journal.push(command.name, command.args, user_val);

let step1 = greet.step(&args, &journal, &limits);
assert_eq!(
    step1.result.unwrap(),
    StepResult::Done(Value::text("adult:ada"))
);
# }
# #[cfg(not(feature = "io"))]
# fn main() {}
```

## Maps and sets

Immutable maps (`{k v}`, backed by `BTreeMap`) and sets (`#{k ...}`, backed by
`BTreeSet`) are built into the zero-feature core with deterministic key order
and bounded memory accounting:

- **Maps**: `get`, `get_or`, `assoc`, `dissoc`, `update`, `update_or`, `merge`,
  `keys`, `vals`, `entries`, `from_entries`, `has_key`, `map_len`.
  - Direct calls to `assoc` (`1 + 2n` args, `n >= 1`, left-to-right), `dissoc`
    (`1 + n` args, `n >= 1`), and `merge` (`>= 2` maps, right-biased
    left-to-right) are variadic while retaining fixed arity as first-class
    function values.
  - `keys`, `vals`, and `entries` return lists in deterministic key order;
    `from_entries` keeps the last value on duplicate keys; `map_len` is O(1).
  - `update` (no-op if the key is absent) and `update_or` (always runs the
    callback on `(get_or m k default)`) support `!` / `io/await` callbacks
    inside `^(io _)` functions, including `IoCache` snapshot and resume.
- **Sets**: `contains`, `set/conj`, `set/disj`, `set/union`,
  `set/intersection`, `set/difference`, `set/to_list`, `set/from_list`,
  `set/len`.
  - `set/to_list` returns elements in deterministic key order; `set/len` is
    O(1).

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

let summary = declare(
    "summary",
    r#"(fn [k]
         (let [m (merge (assoc {"a" 1} "b" 2 "c" 3) {"b" 20})
               m2 (update_or (dissoc m "c") k 0 (fn [v] (+ v 1)))
               s (set/union (set/from_list (keys m2)) #{"z"})]
           (+ (* (map_len m2) 100)
              (+ (* (set/len s) 10)
                 (get_or m2 k 0)))))"#,
)
.expect("valid map/set function");

let out = summary.call(&[Value::text("b")], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(230 + 21));
```

## Tail-recursive iteration (`loop` and `recur`)

`loop` and `recur` are built into the zero-feature core and execute in O(1)
stack space by compiling to existing VM `StoreLocal` and `Jump` opcodes:

- **Bindings**: `(loop [pat init ...] body)` evaluates each `init` expression
  sequentially (like `let`) and binds any irrefutable pattern (`_`, variable
  names, tuple destructuring `[a b]`, or record destructuring `{:keys [...]}` /
  `{:k pat}`).
- **Targets**: `(recur expr ...)` evaluates its arguments against the current
  bindings, then simultaneously rebinds and jumps to the nearest enclosing
  `loop`, or if none, the nearest enclosing `fn` (enabling anonymous
  self-recursion).
- **Compile-time checks**: `recur` is rejected outside tail position (valid in
  the body of `loop`/`fn`, `if` branches, `cond` results, `match` arms, and
  `let` bodies). The typechecker verifies exact arity, unifies argument types
  with target bindings, and requires at least one statically reachable
  non-`recur` exit path.
- **Runtime guarantees**: Every iteration charges fuel and polls cancellation
  via `Jump`. Closures created inside a `loop` capture local slots by value, so
  subsequent `recur` rebindings never mutate captured values.
- **Feature integration**: With `io`, `!` / `io/await` works inside `loop` and
  `fn`-targeted `recur` with full `IoCache` snapshot and resume support. With
  `macros`, `defsyntax` templates emitting `loop` rename template-introduced
  bindings hygienically (`hygiene_loop`), and `CompiledFn::expanded()`
  preserves `loop` and `recur` directly as core forms.

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

let fib = declare(
    "fib",
    r#"(fn [n]
         (loop [i n [a b] [0 1]]
           (if (<= i 0)
             a
             (recur (- i 1) [b (+ a b)]))))"#,
)
.expect("valid loop function");

let out = fib.call(&[Value::Int(10)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(55));

let fact = declare(
    "fact",
    r#"(fn [n acc]
         (if (<= n 1)
           acc
           (recur (- n 1) (* acc n))))"#,
)
.expect("valid fn-recur function");

let out = fact.call(
    &[Value::Int(5), Value::Int(1)],
    &Limits::unbounded(DEFAULT_FUEL),
);
assert_eq!(out.result.unwrap(), Value::Int(120));
```

## Partial application (`partial`)

`(partial f arg1 ...)` is built into the zero-feature core and desugars at
compile time into a standard closure with tail-call dispatch, preserving full
`Budget`, `IoCache`, and artifact compatibility:

- **Leading-argument binding**: Fixes the first `k` arguments of an `n`-argument
  function `f` and returns a closure expecting the remaining `n - k` arguments
  (binding middle or trailing arguments still uses `(fn [...] ...)`). Both `f`
  and `arg1 ...` are evaluated eagerly left-to-right once when the partial
  closure is created.
- **Strict arity rules (`1 <= k < n`)**: Supplying zero arguments `(partial f)`,
  all `n` arguments `(partial f a1 ... an)`, more than `n` arguments, targeting
  a 0-arg or 1-arg function, or referencing bare `partial` outside call head
  position is a compile-time error. Variadic builtins use their canonical fixed
  signatures (`assoc` 3 args, `dissoc` 2 args, `merge` 2 args; 1-arg `str` is
  rejected).
- **Deferred arity inference**: When `f` is an unconstrained parameter (such as
  `(fn [f x xs] (map (partial f x) xs))`), type inference resolves its arity
  from the surrounding context, including nested partials, and reports a
  compile-time error if neither side fixes the arity.
- **Local shadowing**: `partial` can be shadowed by parameters, `let` bindings,
  or module `def`s (for example `(fn [partial] (partial 1))` calls the
  parameter).
- **Feature integration**: Works across `io` (including `!` / `io/await` in
  bound arguments and `IoCache` resume), `pipe` callbacks, `modules`, and
  `macros`; `CompiledFn::expanded()` preserves `(partial ...)` directly as a
  core form.

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

let scaled_sum = declare(
    "scaled_sum",
    r#"(fn [factor offset]
         (let [apply_each (fn [f a xs] (map (partial f a) xs))
               add_offset (partial + offset)]
           (fold + 0 (map add_offset (apply_each * factor '(1 2 3))))))"#,
)
.expect("valid partial function");

let out = scaled_sum.call(
    &[Value::Int(10), Value::Int(1)],
    &Limits::unbounded(DEFAULT_FUEL),
);
assert_eq!(out.result.unwrap(), Value::Int(63));

let shadowed = declare(
    "shadowed",
    r#"(fn [x]
         (let [partial (fn [n] (+ n 1))]
           (partial x)))"#,
)
.expect("valid shadowed partial");

let out = shadowed.call(&[Value::Int(41)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(42));
```

## Language at a glance

- **Boundary types**: `int` (`i64`), `float` (`f64`, finite only), `bool`, and
  `text`, plus optional returns (`T?` via `nil` / `some`) and `(io T)` actions.
- **Internal types**: `char`, homogeneous lists `'(...)`, fixed-arity
  heterogeneous tuples `[e1 e2 ...]` (arity >= 2), row-polymorphic structural
  records `{:k v}`, maps `{k v}`, sets `#{k ...}`, first-class functions, and
  lazy stream blueprints `(pipe T)`.
- **Core forms**: `fn` (with tuple and record destructuring and closed record
  type hints `^{:k T}`), `let` (with tuple and record destructuring), `loop`
  (with irrefutable pattern bindings), `recur` (tail-position `loop`/`fn`
  rebinding), `partial` (compile-time leading-argument partial application),
  keyword field access `(:k rec)` and bare `:k` accessors, `if`, `cond`,
  `match` (literals, `nil`, `(some p)`, `'()`, `(cons h t)`, tuples, records),
  `and`, `or`, plus feature-gated `defsyntax`, `def`, and `include`.
- **Intentional departures from Clojure**:
  - Static Hindley-Milner type inference with homogeneous collections and no
    dynamic `Any` type.
  - Strict `bool` conditions in `if` and `cond`; `nil` belongs only to optional
    types.
  - `[...]` denotes fixed-arity heterogeneous tuples in expressions and
    patterns; variable-length lists are written `'(1 2 3)`.
  - Strict, pure evaluation with no `defmacro`, mutable atoms, or ambient IO.

## Cargo features

| Feature | Implies | Provides |
| --- | --- | --- |
| `io` | | `(io T)` values, host commands (`Dialect::command`), `!` / `io/await`, IO combinators, `step` / `step_cached` / `step_batch`, serializable `Journal` and `IoCache`, `ChainLimits`. |
| `pipe` | `io` | Pure `(pipe T)` lazy stream blueprints, host stream sources (`Dialect::pipe_source`), `pipe/*` operators and `(io R)` terminals (`StepResult::Pipe`), and bounded closure invocation for external stream drivers (such as `klisp-lazyflow`). |
| `macros` | | Hygienic `defsyntax` pattern macros, host preludes (`Dialect::prelude`, `STANDARD_PRELUDE`), `Dialect::forbid_user_macros`, `ExpansionLimits`, and `CompiledFn::expanded()`. |
| `include` | | `(include "name")` via `Dialect::with_loader` with cycle detection and cumulative `SourceLimits`. |
| `fs-loader` | `include` | Root-confined file loading via `Dialect::with_fs_loader` and `read_confined_file`. |
| `modules` | | Multi-function modules with `(def name (fn ...))` and mutual recursion via `declare_module` and `Module`. |

## Examples

Explore declarations, IO journals, and artifacts interactively in the REPL:

```sh
cargo run --example repl --features io,macros,modules,fs-loader
```

Run the end-to-end host application example (combining `Dialect`, `include`,
`defsyntax`, `declare_module`, resource budgets, `step_batch`, and durable
workflow resumption):

```sh
cargo run --example host_app --all-features
```

## License

Licensed under the MIT License (see `LICENSE`). Contains code derived from
BLisp 0.4.7 (see `LICENSE-BLISP` and `NOTICE`).
