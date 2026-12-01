# klisp

[![crates.io](https://img.shields.io/crates/v/klisp.svg)](https://crates.io/crates/klisp)
[![docs.rs](https://docs.rs/klisp/badge.svg)](https://docs.rs/klisp)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

An embeddable, statically typed, pure Clojure-flavored Lisp for Rust hosts.

## Installation

Add `klisp` to your `Cargo.toml`:

```toml
[dependencies]
klisp = "0.1"
```

Or enable optional language features as needed:

```toml
[dependencies]
klisp = { version = "0.1", features = ["io", "pipe", "macros", "modules", "fs-loader"] }
```

## Quick start

Declare a function from source to infer and check its signature, then call it
with typed arguments under a fuel and memory budget:

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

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
let restored = klisp::CompiledFn::from_artifact_text(&artifact).expect("valid artifact");
assert_eq!(restored.signature(), tier.signature());
assert_eq!(klisp::artifact_expanded_text(&artifact).unwrap(), tier.expanded());
```

When embedding `klisp` inside a larger host statement grammar, use
`scan_balanced_form` to locate the end of a balanced s-expression prefix,
`inspect_form` to inspect the declaration's leading head symbol and detect
`defsyntax` before macro expansion, `Pos::offset_by` /
`Diagnostic::render_with_base` to frame diagnostics in the outer request's line
and column coordinates, and `artifact_expanded_text` /
`artifact_expanded_text_with` to extract macro-free `:expanded` source across
artifact format version upgrades.

## IO as values (`io` feature)

With the `io` Cargo feature enabled, functions remain pure: they return inert
`(io T)` values built from host-registered commands, direct-style `!` /
`io/await` (`((io 'a)) -> 'a`), or combinators (`io/done`, `io/then`, `io/map`,
`io/all`, `io/both`, `io/fail`, `io/catch`).
Only functions with a `^(io _)` return hint may return `(io T)` or use `!` /
`io/await`. Inside a `^(io _)` function, `!` / `io/await` can be used directly
in `let`, `if`, `cond`, `match`, and `map` / `filter` / `fold` callbacks, and a
non-`io` body return is automatically lifted to `(io T)` (so a trailing
`io/done` is optional). The host executes each command and resumes evaluation
through a replay-verified `Journal` (using `step`, `step_cached` with a
serializable `IoCache` snapshot, or `step_batch` for frontier command batches):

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
let saved_journal = journal.to_text();
let saved_cache = cache.to_text();
let restored_journal = Journal::from_text(&saved_journal).expect("valid journal");
let mut restored_cache = IoCache::from_text(&saved_cache).expect("valid cache");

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

`Journal::to_text` and `IoCache::to_text` produce plain, highly repetitive
text. Hosts that store them should compress them (for example with gzip or
zstd) at the storage layer; klisp keeps the text format uncompressed so it
stays inspectable and diffable.

## Pattern macros (`macros` feature)

With the `macros` Cargo feature enabled, klisp supports hygienic pattern macros
defined with `defsyntax` (vector patterns, `?x` pattern variables, and `...`
repetition). Function kinds such as `pred` and `action` are macros over `fn`
rather than built-in Rust roles.

Hosts register macro preludes on a `Dialect` with `Dialect::prelude`, or opt in
to the bundled `STANDARD_PRELUDE` (`pred`, `action`, `io/do`) via
`Dialect::with_standard_prelude`. Expansion nesting depth and output node count
are bounded by `ExpansionLimits` (`Dialect::with_expansion_limits`).
`CompiledFn::expanded()` returns macro-free klisp source that can be declared
again with an empty `Dialect`:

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

let expanded = adult.expanded();
let stored = declare("adult", expanded).expect("macro-free expansion");
assert_eq!(stored.signature(), adult.signature());

let sum3 = declare_with(&dialect, "sum3", "(fn [a b c] (add a b c))")
    .expect("valid macro call");
let outcome = sum3.call(
    &[Value::Int(1), Value::Int(2), Value::Int(3)],
    &Limits::unbounded(DEFAULT_FUEL),
);
assert_eq!(outcome.result.unwrap(), Value::Int(6));
# }
# #[cfg(not(feature = "macros"))]
# fn main() {}
```

## Modules and includes (`modules`, `include`, `fs-loader` features)

With `modules` enabled, `declare_module` compiles a multi-function source of
`(def name (fn ...))` declarations that may call one another (including mutual
recursion). Only functions whose parameter and return types are boundary types
are exposed on `Module`; non-boundary functions remain private module helpers.

With `include` enabled, `(include "name")` loads shared macro or function
definitions through a host callback registered with `Dialect::with_loader` (or a
root-confined file loader via `Dialect::with_fs_loader` and `read_confined_file`
when `fs-loader` is enabled):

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
       (def even_n (fn [^int n] (if (<= n 0) true (odd_n (- n 1)))))
       (def odd_n  (fn [^int n] (if (<= n 0) false (even_n (- n 1)))))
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

## Language reference and Clojure departures

klisp uses Clojure's EDN reader syntax (`()`, `[]`, `{}`, `#{}`, `:keywords`,
`^type` hints, `'()` quoted lists) over statically inferred Hindley-Milner types:

- **Boundary types**: `int` (`i64`), `float` (`f64`, finite only), `bool`, and
  `text`. Return types may also be optional (`T?`, where `nil` is `None` and
  `(some x)` / non-`nil` boundary returns wrap in `Some`) or IO actions
  (`(io T)` / `(io T?)` with the `io` feature).
- **Internal types**: `char`, homogeneous lists `'(...)`, fixed-arity
  heterogeneous tuples `[e1 e2 ...]` (`(tuple T1 T2 ...)`, arity $\ge 2$), maps
  `{k v}` (keys: `int`, `bool`, `char`, `text`), sets `#{k ...}`, first-class
  functions, and lazy stream blueprints `(pipe T)` (`pipe` feature).
- **Core forms**: `(fn [params] body)` (with optional `^int`, `^float`, `^text`,
  `^bool` parameter/return hints or `^(io _)` return hint),
  `(let [x e [a b] pair ...] body)`, `(if test then else)`,
  `(cond test expr ... :else expr)`, `(match val pat expr ...)` (patterns: `_`,
  `name`, literals, `nil`, `(some p)`, `'()`, `(cons h t)`, `[p1 p2 ...]`),
  `(and e ...)`, `(or e ...)`, plus feature-gated
  `(defsyntax name ([pat ...] tmpl) ...)`, `(def name (fn ...))`, and
  `(include "name")`.
- **Built-ins**:
  - Arithmetic and comparison: `+`, `-`, `*`, `/`, `%`, `=`, `!=`, `<`, `>`,
    `<=`, `>=`, `not`, `to_float` (no implicit int/float promotion; overflow and
    division by zero return a `CallError::Body`).
  - Lists, tuples, options, maps, sets, text: `car`, `cdr`, `cons`, `map`,
    `filter`, `fold`, `reverse`, `fst`, `snd`, `some`, `is_nil`, `get_or`,
    `contains`, `chars`, `str`.
  - IO operators and combinators (`io` feature): `!` / `io/await` (`((io 'a)) -> 'a`
    inside `^(io _)` functions, including `map`, `filter`, and `fold` callbacks;
    non-`io` body returns on `^(io _)` functions are automatically lifted to
    `(io T)`), `io/done`, `io/then`, `io/map`, `io/all`, `io/both`, `io/fail`,
    `io/catch`.
  - Lazy stream pipelines (`pipe` feature): pure stream sources (`pipe/from_list`,
    `pipe/empty`, `pipe/once`, `pipe/iterate`, `pipe/unfold`) and host stream
    sources registered via `Dialect::pipe_source`; pure operators (`pipe/map`,
    `pipe/filter`, `pipe/filter_map`, `pipe/flat_map`, `pipe/scan`, `pipe/take`,
    `pipe/drop`, `pipe/take_while`, `pipe/chunks`, `pipe/merge`, `pipe/zip`,
    `pipe/enumerate`), effectful `pipe/eval_map`, and time-based operators
    (`pipe/chunks_timeout`, `pipe/throttle`, `pipe/debounce`, `pipe/timeout`,
    `pipe/delay_by`); and `(io R)` terminals (`pipe/fold`, `pipe/collect`,
    `pipe/first`, `pipe/count`, `pipe/for_each`) yielding `StepResult::Pipe`
    (with `PipeTerminal::to_journal_command`, `CompiledFn::apply_func`, and
    `CompiledFn::step_func` for external stream drivers such as `klisp-lazyflow`
    with `compile_pipe`, `run_terminal`, `drive_fn`, `PipeRegistry`, and
    `PipeLimits`).
- **Intentional departures from Clojure**:
  - Static type inference with homogeneous lists, maps, and sets (`'(...)`,
    `{...}`, `#{...}`), fixed-arity heterogeneous tuples `[e1 e2 ...]`, and no
    dynamic `Any` type.
  - `nil` is only valid for optional types (`(option T)`), tested with `is_nil`
    and matched with `nil` / `(some x)` rather than truthiness (`if` and `cond`
    require `bool` tests).
  - Vectors `[...]` denote fixed-arity heterogeneous tuples (`(tuple T1 T2 ...)`,
    arity $\ge 2$) in expressions and destructuring patterns (`let` and `match`),
    alongside `fn` parameter lists, `let` binding lists, and `defsyntax`
    patterns; variable-length homogeneous list literals are written `'(1 2 3)`.
  - Strict, pure evaluation with no `defmacro`, lazy sequences, mutable atoms,
    or ambient host IO.

## REPL example

Try declarations and modules interactively with the bundled example:

```sh
cargo run --example repl --features io,macros,modules,fs-loader
```

In the REPL, `:help` lists all commands (`:def`, `:name`, `:cmd`, `:reply`,
`:batch`, `:journal`, `:artifact`, `:expanded`, `:source`, `:use`, `:list`,
`:fuel`, `:quit`).

To run an end-to-end host application example (combining `Dialect`, `include`,
`defsyntax`, `declare_module`, fuel/memory budgets, `step_batch`, and durable
workflow resumption from serialized `CompiledFn` bytecode, `Journal`, and
`IoCache` snapshots):

```sh
cargo run --example host_app --all-features
```

## Features

Optional language capabilities are selected through Cargo features:

- `io`: `(io T)` values, `^(io _)` return hints, host command registration via
  `Dialect::command`, direct-style `!` / `io/await`, combinators (`io/done`,
  `io/then`, `io/map`, `io/all`, `io/both`, `io/fail`, `io/catch`), resumable
  `step` / `step_cached` / `step_batch`, serializable `IoCache` continuation
  snapshots, `ChainLimits`, and versioned text `Journal` (including
  `Journal::push_error`).
- `pipe` (implies `io`): pure `(pipe T)` stream blueprints (`Pipe`, `PipeVal`,
  `PipeHead`, `PipeStage`, `PipeTerminal`; a `PipeVal` is a `PipeHead`, a
  source or a `merge`/`zip` over other pipes, read with `head()`, plus an
  ordered, shared, append-only stage list read with `stages()`; each stage
  builtin appends one `PipeStage` in `O(1)`, leaving the pipe it extends
  unchanged; journals, `IoCache` snapshots and artifacts encode a pipe as one
  node table `["pipes" [node ...] root]`, where each node is one linear run,
  `["chain" head [stage ...]]` or a bare head, a `merge` or `zip` head names
  its inputs by the index of an earlier node, structurally equal nodes
  are written once, and a stage prefix that two or more written chains
  continue past is its own node, which they name as
  `["extend" i [stage ...]]` (node i's pipe with more stages), so encoded
  nesting stays constant at any pipe depth, pipes that extend one long
  prefix write it once, sharing never multiplies the text, and encoded
  sharing follows structure,
  not which inputs happen to share an `Arc` (a pipe rebuilt from a restored
  snapshot encodes the same as the original); an `IoCache` snapshot paused
  on a pipe terminal writes the pipe once and rebuilds the pending command
  from it on restore;
  `PipeTerminal::to_journal_command` carries the same table as tuples;
  snapshot and artifact decoding rebuilds each node once, so inputs that
  name one node share an `Arc` and extensions of one node share its
  stages, refuses an input or extend index that is not an earlier node, also accepts the older tree forms (nested
  one-form-per-stage, or nested `chain` forms) within `SourceLimits`, and
  refuses any decoded pipe deeper than `MAX_PIPE_DEPTH`, the same cap the
  stage builtins enforce; a journal recorded before the node table that
  holds a pipe no longer replays; `PipeVal::depth` counts the operator chain
  a host lowers after fusion: the head, each unfused stage, one per maximal
  run of stages for which `PipeStage::fusable` returns `Some` (`map`,
  `filter`, `filter_map`), and one per `merge`/`zip` over its deepest input,
  so a long run of fusable stages costs one; `PipeVal::expanded_operators`
  counts the operators a host builds when the pipe starts, every input once
  per use, so a `merge` of one input with itself nested n deep counts about
  2^(n+1); the stage builtins, `pipe/merge`, `pipe/zip` and decoding refuse
  a pipe past `MAX_PIPE_OPERATORS` (16,384), which a debug build starts in
  at most 33 ms of CPU, and `klisp-lazyflow` lowers each shared input once
  per compile unless it reads a host source (`PipeVal::reads_host_source`),
  whose factory runs once per use; closure work inside a fused run is
  bounded only by `PipeLimits::max_total_fuel` (default 16,000,000, about
  4 s of debug-build CPU per stream with trivial closures), not by the
  per-call fuel limit, so a host that needs a tighter bound lowers it;
  `PipeVal::stage_prefixes` yields each stage, last first, with a
  `StagePrefixId` naming the shared prefix that ends at it, so a host can
  do per-prefix work once however many pipes extend that prefix, and
  `klisp-lazyflow` plans each shared prefix once per compile,
  source-headed or not; the depth cap also covers nesting built while the
  pipe runs (`pipe/flat_map`, and pipe terminals run inside `pipe/eval_map`
  closures and `pipe/for_each` actions), ending the stream with an error
  past it; at-cap `pipe/for_each` nesting needs nearly 2 MiB of stack in a
  debug build (about 310 KiB in release), so a host running untrusted
  scripts in a debug build should give pipe threads more than 2 MiB),
  host stream sources via `Dialect::pipe_source`, `pipe/*` sources,
  operators, and `(io R)` terminals, `StepResult::Pipe`,
  `BatchStepResult::Pipes`, `PipeTerminal::to_journal_command`, and bounded
  closure invocation via `CompiledFn::apply_func` and `CompiledFn::step_func`.
- `macros`: hygienic pattern macros (`defsyntax`, `?x`, `...`), host preludes
  via `Dialect::prelude`, opt-in `STANDARD_PRELUDE` (`pred`, `action`, `io/do`)
  via `Dialect::with_standard_prelude`, `Dialect::forbid_user_macros` to
  restrict `defsyntax` to host preludes, configurable `ExpansionLimits`, and
  macro-free source via `CompiledFn::expanded()`.
- `include`: `(include "name")` via `Dialect::with_loader` with cycle detection
  and cumulative `SourceLimits`.
- `fs-loader` (implies `include`): root-confined file loading via
  `Dialect::with_fs_loader` and `read_confined_file`.
- `modules`: multi-function modules with `(def name (fn ...))` and mutual
  recursion via `declare_module` and `Module`.

With no features enabled, a source declares a single pure `fn` compiled to
stack bytecode and serializable with `CompiledFn::to_artifact_text` /
`CompiledFn::from_artifact_text`.

## License

Licensed under the MIT License (see `LICENSE`). Contains code derived from
BLisp 0.4.7 (see `LICENSE-BLISP` and `NOTICE`).
