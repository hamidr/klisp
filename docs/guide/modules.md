# Modules and Includes

Requires the `modules`, `include`, and/or `fs-loader` Cargo features.

## Multi-function modules (`modules`)

`declare_module` compiles a source containing `(def name (fn ...))`
definitions (with mutual recursion), `(defsig name [P...] -> R)` top-level
function signatures, `(deftype Name TypeExpr)` structural type aliases,
`(defdata Name Variant...)` nominal tagged unions and newtypes, and optional
`defsyntax` / `include` forms. Functions whose inferred signatures are
valid boundary types (including `unit`, nominal `defdata` enums, and
parameter-position open records) are exported on the returned `Module`
(`module.get(name)`); helpers with non-boundary signatures (such as unresolved
polymorphic parameters, open-record returns, or closures) stay private to the
module.

The core prefixes `syntax/` and `pipe/` are reserved by `klisp`:
modules and local bindings cannot define or bind names starting with them.
Unqualified names remain shadowable unless reserved by the host via
`Dialect::reserve_names`.

## Compiling a target function with named helpers (`declare_with_helpers`)

For hosts that store functions individually in a catalog, `declare_with_helpers`
(`modules` feature) compiles a single target `(name, source)` alongside an
iterator of `(helper_name, helper_source)` entries without wrapping each body
in synthetic `(def ...)` text:

- Each source uses the single-function declaration shape (one function or role
  form plus optional `include`, `deftype`, `defdata`, and `defsyntax` forms)
  parsed in its own 1-based `(line, col)` frame.
- Helpers may be passed in any order, may call one another or the target
  recursively, and may stay polymorphic; the target must infer a valid host
  `Signature`.
- Compile-time `Diagnostic.source` and runtime `CallError::Body { source }`
  both report `name`, `helper_name`, or the `include` target where the error
  occurred.

```rust
use klisp::{declare_with_helpers, Dialect, Limits, Value, DEFAULT_FUEL};

let compiled = declare_with_helpers(
    &Dialect::new(),
    "entry",
    "(fn ^int [^int n] (step_a n))",
    [
        ("step_a", "(fn [x] (step_b (+ x 1)))"),
        ("step_b", "(fn [x] (* (id x) 2))"),
        ("id", "(fn [x] x)"),
    ],
)
.expect("valid helper compilation");

let out = compiled.call(&[Value::Int(4)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(10));
```

## On-demand transitive helper resolution (`declare_with_resolver`)

When a host catalog holds many functions, `declare_with_resolver` (`modules`
feature) resolves only the helpers transitively referenced by `name` in a
single iterative pass without double-parsing:

- The callback `resolver: FnMut(&str) -> Result<Option<String>, String>` is
  queried at most once per free symbol (skipping locals, builtins, registered
  commands/pipe sources, `name` itself, and already-resolved helpers).
  `Ok(Some(src))` pulls that helper into the compilation unit, `Ok(None)`
  caches the miss (reporting `unknown symbol`), and `Err(msg)` aborts with
  `Diagnostic.source` set to `None` when referenced by `name` or
  `Some(helper_name)` when referenced by a helper.
- Individual sources stay bounded by `SourceLimits::max_bytes`, while closure
  policies live on `ResolverOptions` (`with_allow_cycles`,
  `with_max_total_bytes`, `with_max_helpers`; defaults: `allow_cycles = true`,
  `max_total_bytes = 16 * DEFAULT_MAX_SOURCE_BYTES`, `max_helpers = 256`).
- Returns `ResolvedFn { compiled, direct_deps, transitive_deps }` with
  deterministically sorted helper names (`transitive_deps` includes
  `direct_deps`).

```rust
use klisp::{declare_with_resolver, Dialect, Limits, ResolverOptions, Value, DEFAULT_FUEL};
use std::collections::BTreeMap;

let catalog = BTreeMap::from([
    ("step_a", "(fn [x] (step_b (+ x 1)))"),
    ("step_b", "(fn [x] (* (id x) 2))"),
    ("id", "(fn [x] x)"),
    ("unused", "(fn [x] (+ x 99))"),
]);

let options = ResolverOptions::default().with_allow_cycles(false);
let resolved = declare_with_resolver(
    &Dialect::new(),
    &options,
    "entry",
    "(fn ^int [^int n] (step_a n))",
    |sym| Ok(catalog.get(sym).map(|src| (*src).to_string())),
)
.expect("valid transitive resolution");

assert_eq!(resolved.direct_deps, vec!["step_a"]);
assert_eq!(resolved.transitive_deps, vec!["id", "step_a", "step_b"]);

let out = resolved
    .compiled
    .call(&[Value::Int(4)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(10));
```

## Separate compilation and link-time chunk merging (`declare_with_externs`, `Linker`)

When a catalog host stores one artifact per function and wants O(1) helper
updates without duplicating transitive helper bytecode in every caller's
artifact, `declare_with_externs` (`modules` feature) compiles a function
against external `Signature`s without loading helper source code:

- The callback `resolver: FnMut(&str) -> Result<Option<Signature>, String>` is
  queried at most once per free symbol in deterministic sorted order.
  `Ok(Some(sig))` records `(sym, sig)` on `CompiledFn::externs()` and compiles
  references to `sym` as `Op::LoadExtern`; `Ok(None)` leaves the symbol unbound
  (`unknown symbol`); `Err(msg)` aborts with a `DiagnosticKind::Resolver`
  diagnostic.
- Both pure and effectful (`io`, `io_caps`, `fail`, `pipe`) extern signatures
  are supported, and externs work in first-class value position (such as
  `(map helper xs)`).
- Calling an unlinked `CompiledFn` (`!compiled.is_linked()`) fails immediately
  with `CallError::Body` naming the unlinked extern.
- Unlinked functions serialize to artifact v5 with `:externs` (omitting helper
  bytecode) via `to_artifact_text()` or `try_to_artifact_text()`. Linked
  outputs refuse `try_to_artifact_text()` with `ArtifactError::InvalidFormat`
  because their `:expanded` source does not include merged helpers' sources.
- At load or snapshot time, `Linker` (`Linker::new()`, `add(name, Arc<CompiledFn>)`,
  `link(resolver)`) resolves transitive `:externs` into a `LinkedBundle`
  sharing one deduplicated `Arc<ChunkSet>` and merged capability tables across
  all roots (`bundle.get(name)` returns lightweight `CompiledFn` handles).
  `CompiledFn::link(resolver)` is a single-entry convenience wrapper over
  `Linker`.
- `LinkError` (`#[non_exhaustive]`) reports `MissingExtern`, `Resolver`,
  `Cycle`, `SignatureMismatch`, `CapabilityConflict`, `DuplicateRoot`, and
  `LimitExceeded`.

```rust
use klisp::{
    declare_with, declare_with_externs, ArtifactError, CompiledFn, Dialect, Limits, LinkError,
    Linker, Value, DEFAULT_FUEL,
};
use std::collections::BTreeMap;
use std::sync::Arc;

let dialect = Dialect::new();
let helper = Arc::new(
    declare_with(&dialect, "double", "(fn ^int [^int x] (* x 2))").expect("helper compiles"),
);
assert!(helper.is_linked());

let sigs = BTreeMap::from([("double", helper.signature().clone())]);
let caller = declare_with_externs(
    &dialect,
    "double_plus_one",
    "(fn ^int [^int x] (+ (double x) 1))",
    |sym| Ok(sigs.get(sym).cloned()),
)
.expect("caller compiles against extern signature");

assert!(!caller.is_linked());
assert_eq!(caller.externs().len(), 1);
assert_eq!(caller.externs()[0].0, "double");

let artifact = caller.try_to_artifact_text().expect("unlinked artifact serializes");
assert!(artifact.contains(":externs"));

let restored = Arc::new(
    CompiledFn::from_artifact_text_with_dialect(&dialect, &artifact)
        .expect("v5 artifact restores"),
);
assert!(!restored.is_linked());

let units = BTreeMap::from([("double", Arc::clone(&helper))]);
let mut linker = Linker::new();
linker
    .add("double_plus_one", Arc::clone(&restored))
    .unwrap()
    .add("double", Arc::clone(&helper))
    .unwrap();
let bundle = linker
    .link(|sym| Ok(units.get(sym).cloned()))
    .expect("bundle links");
assert_eq!(bundle.len(), 2);

let linked = bundle.get("double_plus_one").expect("root in bundle");
assert!(linked.is_linked());
assert!(matches!(
    linked.try_to_artifact_text(),
    Err(ArtifactError::InvalidFormat(_))
));

let out = linked.call(&[Value::Int(20)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(41));

let single = restored
    .link(|sym| Ok(units.get(sym).cloned()))
    .expect("single-entry link");
assert_eq!(
    single
        .call(&[Value::Int(5)], &Limits::unbounded(DEFAULT_FUEL))
        .result
        .unwrap(),
    Value::Int(11)
);

assert!(matches!(
    restored.link(|_| Ok(None)),
    Err(LinkError::MissingExtern { ref extern_name, .. }) if extern_name == "double"
));
```

## Sharing code with `include` and `fs-loader`

- `include`: enables `(include "name")` via a host-supplied loader callback
  registered with `Dialect::with_loader`, with cycle detection and cumulative
  `SourceLimits`. Included files can share `(deftype ...)` and `(defdata ...)`
  type libraries both in `declare_module` and in single-function `declare_with`
  declarations (under `--features include` even without `modules`).
- `fs-loader` (implies `include`): provides `Dialect::with_fs_loader(root)` and
  `read_confined_file` for root-confined file loading that rejects path
  traversal outside `root`.

```rust
use klisp::{declare_module, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new().with_loader(|name| match name {
    "math.klisp" => Ok("(def double (fn [x] (* x 2)))".to_string()),
    other => Err(format!("unknown include: {other}")),
});

let module = declare_module(
    &dialect,
    "app",
    r#"(include "math.klisp")
       (def helper_list (fn [x] (cons x [])))
       (def quadruple (fn [x] (double (double x))))"#,
)
.expect("valid module");

assert!(module.get("helper_list").is_none());
let quad = module.get("quadruple").expect("public function");
let out = quad.call(&[Value::Int(3)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(12));
```

## Structural type aliases (`deftype`)

`(deftype Name TypeExpr)` defines a compile-time structural type alias at module
top level or in any `include`d file (both in `declare_module` and in
single-function `declare_with` declarations with the `include` feature):

- Aliases expand structurally during lowering before type checking, so a closed
  alias such as `User` can be passed directly to a row-polymorphic function
  taking `^(open {:email text})` and matches host `Value::Record` values with
  zero runtime overhead.
- Aliases may reference earlier or later `deftype` definitions as long as there
  are no cycles. Cyclic aliases, duplicate type names, unknown type names, and
  names shadowing builtin type constructors (`int`, `float`, `text`, `bool`,
  `char`, `unit`, `option`, `list`, `map`, `set`, `pipe`, `open`, `_`) are
  compile-time `Diagnostic` errors. Aliases are monomorphic in v1.

```rust
use klisp::{declare_module, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new()
    .with_standard_prelude()
    .with_loader(|name| match name {
        "types.klisp" => Ok(r#"
            (deftype User {:email text :tags (list text)})
            (deftype EmailEvent (open {:email text}))
            (deftype AuditResult unit)
        "#
        .to_string()),
        other => Err(format!("unknown include: {other}")),
    });

let module = declare_module(
    &dialect,
    "users",
    r#"(include "types.klisp")
       (defn format_email ^text [^EmailEvent ev] (str "mailto:" (:email ev)))
       (defn make_user ^User [email] {:email email :tags (cons "new" [])})
       (defn welcome ^text [email] (format_email (make_user email)))
       (defn noop ^AuditResult [^EmailEvent ev] unit)"#,
)
.expect("valid deftype module");

assert_eq!(
    module.get("format_email").unwrap().signature().to_string(),
    "({:email text, ...}) -> text",
);
assert_eq!(
    module.get("noop").unwrap().signature().to_string(),
    "({:email text, ...}) -> unit",
);

let out = module
    .get("welcome")
    .unwrap()
    .call(&[Value::text("ada@example.test")], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::text("mailto:ada@example.test"));
```

## Nominal tagged unions (`defdata`)

`(defdata Name Variant...)` declares a nominal tagged union (or single-variant
newtype) at module top level or inside an `include`d file (both in
`declare_module` and in single-function `declare_with` scripts under
`--features include` without `modules`):

- Each variant carries zero or one payload (`Pending`, `(Signup {:email text})`)
  and is constructed and matched with namespaced `Enum/Variant` syntax.
- `deftype` and `defdata` definitions may reference one another in any order
  within a module or across includes as long as there are no cycles; duplicate
  names, builtin/alias shadowing, empty variant lists, and `(open ...)` /
  `(pipe ...)` payloads are rejected at compile time.

```rust
use klisp::{declare_with, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new().with_loader(|name| match name {
    "domain.klisp" => Ok(r#"
        (defdata Outcome Ok (Err text))
    "#
    .to_string()),
    other => Err(format!("unknown include: {other}")),
});

let summarize = declare_with(
    &dialect,
    "summarize",
    r#"(include "domain.klisp")
       (fn ^text [^Outcome res]
         (match res
           Outcome/Ok "ok"
           (Outcome/Err msg) (str "err:" msg)))"#,
)
.expect("valid included defdata declaration");

assert_eq!(summarize.signature().to_string(), "(Outcome) -> text");
let out = summarize.call(
    &[Value::variant("Outcome", "Err", Some(Value::text("timeout")))],
    &Limits::unbounded(DEFAULT_FUEL),
);
assert_eq!(out.result.unwrap(), Value::text("err:timeout"));
```

See [Language Reference](language.md#tagged-unions-and-nominal-newtypes-defdata)
for full constructor, exhaustive `match`, and equality rules.

## Using `defn` in modules (`modules` + `macros`)

When `macros` is enabled alongside `modules`, top-level macros such as
`STANDARD_PRELUDE`'s `defn` expand before module definitions are lowered and
accept any `^` return annotation (scalars, compound types, records,
`deftype` aliases, and `defdata` enum names):

```rust
use klisp::{declare_module, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new().with_standard_prelude();
let module = declare_module(
    &dialect,
    "defs",
    r#"(defn inc [x] (+ x 1))
       (defn add_one ^int [x] (inc x))
       (defn echo ^int [x] (add_one x))"#,
)
.expect("valid defn module");

let out = module
    .get("add_one")
    .unwrap()
    .call(&[Value::Int(4)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(5));
assert_eq!(
    module.get("echo").unwrap().signature().to_string(),
    "(int) -> int",
);
```

## Top-level function signatures (`defsig`)

`(defsig name [P1 P2 ...] -> R)` (with an optional trailing effect row `! #{...}`
or `! e`) attaches a Haskell-style type signature to a top-level `def` (or
`defn`) inside a module (`modules` feature only; refused in single-function
`declare_with` and non-module `include`d files):

- **Supported types**: every `^` hint type (`int`, `float`, `text`, `bool`,
  `char`, `unit`, `(option T)`, `(list T)`, `(map K V)`, `(set K)`,
  `[T1 T2 ...]`, `{:k T ...}`, `(open {:k T ...})`, `(pipe T)`,
  `deftype` aliases, and `defdata` enums), plus nested higher-order
  function types `(fn [A B ...] R)` (optionally with `! E`) and implicit
  polymorphic type variables.
- **Concrete map and set keys**: in `(map K V)` and `(set K)`, `K` must resolve
  to a concrete key type (`int`, `bool`, or `text`); type variables in key
  position are rejected.
- **Rigid open rows and effect rows**:
  - `(open {:k T ...})` is allowed only in parameter positions (refused in
    return position) and uses a **rigid row**, so the function body may only
    read fields promised in the signature while callers may still pass wider
    records.
  - Top-level `(defsig name [P...] -> R)` and nested `(fn [A...] R)` accept an
    optional trailing effect clause `! E`, where `E` is a set literal
    `#{eff...}` / `#{eff... | e}` or a single lowercase row variable `! e`
    (shorthand for `! #{| e}`). Each `eff` is `io` (gated behind the `io`
    feature) or `(fail T)` where `T` is a concrete boundary type.
  - **Pure by default**: omitting `! ...` on `defsig` or `(fn [A...] R)`
    declares a pure (empty closed) effect row, so `(defsig id [a] -> a)`
    rejects a body performing `io` or `fail`.
  - **Rigid effect row variables**: a lowercase row variable `e` is
    instantiated as a rigid effect row variable that cannot unify with concrete
    unlisted effects, and a name cannot be used as both a value type variable
    and an effect row variable in the same `defsig`. Higher-order functions
    such as `(defsig opt-map [(fn [a] b ! e) (option a)] -> (option b) ! e)`
    stay row-polymorphic across pure and effectful callbacks, and `! #{io | e}`
    adds `io` on top of a callback's row `e`.
  - `Signature::Display` formats rows as `! {io, fail Err}` / `! {io | e}`.
- **Rigid type variables vs named types**:
  - Any lowercase-initial symbol that is not a builtin type (`int`, `float`,
    `text`, `bool`, `char`, `unit`, `_`) or an in-scope `deftype` / `defdata`
    name is implicitly quantified as a rigid (skolem) type variable (`a`, `b`,
    `elem`). Because rigid variables unify only with themselves,
    `(defsig id [a] -> a)` rejects `(defn id [x] (+ x 1))`, while concrete
    signatures specialize polymorphic bodies (`(defsig id-int [int] -> int)`)
    or disambiguate `nil` (`(defsig no-user [] -> (option int))`).
  - Any uppercase-initial symbol must resolve to an in-scope `deftype` or
    `defdata` (typos such as `Usre` are compile-time diagnostics).
- **Order-independence, `include`, and `^` hints**:
  - A `defsig` may appear before or after its `def`, and inside `include`d
    module files alongside its `def`.
  - Orphan `defsig` (no matching `def`), duplicate `defsig`, arity mismatch,
    and signatures naming reserved symbols (`Dialect::reserve_names`) are
    compile-time `Diagnostic` errors.
  - Mixing `defsig` with inline parameter or return `^` hints on the same `def`
    is refused so each function has a single source of truth.
- **Polymorphic recursion**: every `defsig` is entered into the type
  environment as a polymorphic scheme before checking module SCCs, allowing
  recursive and mutually recursive functions to call themselves at different
  type instantiations.

```klisp
(deftype User {:email text :age int})
(defdata SigErr Invalid)

(defsig no-user [] -> (option int))
(defn no-user [] nil)

(defsig same-char [char char] -> bool)
(defn same-char [a b] (= a b))

(defsig opt-map [(fn [a] b ! e) (option a)] -> (option b) ! e)
(defn opt-map [f opt]
  (match opt
    nil nil
    (some x) (some (f x))))

(defsig require-pos [int] -> int ! #{(fail SigErr)})
(defn require-pos [n]
  (if (<= n 0) (fail SigErr/Invalid) n))

(defsig get-email [(open {:email text})] -> text)
(defn get-email [u] (:email u))

(defsig ping [text] -> unit ! #{io})
(defn ping [_] unit)

(defn after-sig [x] x)
(defsig after-sig [text] -> text)

(defsig nest [int a] -> int)
(defn nest [n x]
  (if (<= n 0)
    0
    (+ 1 (nest (- n 1) [x x]))))

(defsig run-nest [int] -> int)
(defn run-nest [n] (nest n "seed"))

(defsig bump-opt [(option int)] -> (option int))
(defn bump-opt [opt] (opt-map (fn [n] (+ n 1)) opt))

(defsig check-opt [(option int)] -> (option int) ! #{(fail SigErr)})
(defn check-opt [opt] (opt-map require-pos opt))
```

```klisp
(defdata SigErr Invalid)

(defsig opt-map [(fn [a] b ! e) (option a)] -> (option b) ! e)
(defn opt-map [f opt]
  (match opt
    nil nil
    (some x) (some (f x))))

(defsig require-pos [int] -> int ! #{(fail SigErr)})
(defn require-pos [n]
  (if (<= n 0) (fail SigErr/Invalid) n))

(defsig nest [int a] -> int)
(defn nest [n x]
  (if (<= n 0)
    0
    (+ 1 (nest (- n 1) [x x]))))

(deftest defsig-behaviour
  (is (= (some 2) (opt-map (fn [n] (+ n 1)) (some 1))))
  (is (= (some 5) (opt-map require-pos (some 5))))
  (fails? SigErr/Invalid (opt-map require-pos (some 0)))
  (is (= 3 (nest 3 "seed")))
  (refused? "a" "(defsig id [a] -> a)\n(defn id [x] (+ x 1))")
  (refused? "age" "(defsig f [(open {:email text})] -> text)\n(defn f [u] (:age u))")
  (refused? "effect" "(defsig pure-f [int] -> int)\n(defn pure-f [x] (fail \"err\"))")
  (refused? "effect" "(defsig rigid-e [(fn [a] b ! e) a] -> b ! e)\n(defn rigid-e [f x] (do (fail \"extra\") (f x)))")
  (refused? "hint" "(defsig f [int] -> int)\n(defn f [^int x] x)"))
```

```rust
use klisp::{declare_module, Dialect, Limits, Value, DEFAULT_FUEL};
use std::collections::BTreeMap;
use std::sync::Arc;

let dialect = Dialect::new()
    .with_standard_prelude()
    .with_loader(|name| match name {
        "helpers.klisp" => Ok(r#"
            (defsig opt-map [(fn [a] b ! e) (option a)] -> (option b) ! e)
            (defn opt-map [f opt]
              (match opt
                nil nil
                (some x) (some (f x))))
        "#
        .to_string()),
        other => Err(format!("unknown include: {other}")),
    });

let module = declare_module(
    &dialect,
    "sigs",
    r#"(include "helpers.klisp")
       (defdata SigErr Invalid)

       (defsig no-user [] -> (option int))
       (defn no-user [] nil)

       (defsig inc-opt [(option int)] -> (option int))
       (defn inc-opt [opt] (opt-map (fn [n] (+ n 1)) opt))

       (defsig check-opt [(option int)] -> (option int) ! #{(fail SigErr)})
       (defn check-opt [opt]
         (opt-map (fn [n] (if (<= n 0) (fail SigErr/Invalid) n)) opt))

       (defsig get-email [(open {:email text})] -> text)
       (defn get-email [u] (:email u))

       (defsig nest [int a] -> int)
       (defn nest [n x]
         (if (<= n 0) 0 (+ 1 (nest (- n 1) [x x]))))

       (defsig run-nest [int] -> int)
       (defn run-nest [n] (nest n "seed"))"#,
)
.expect("valid defsig module");

assert_eq!(module.get("no-user").unwrap().signature().to_string(), "() -> int?");
assert_eq!(
    module.get("check-opt").unwrap().signature().to_string(),
    "((option int)) -> int? ! {fail SigErr}",
);
assert_eq!(
    module.get("get-email").unwrap().signature().to_string(),
    "({:email text, ...}) -> text",
);

let ev = Value::record(BTreeMap::from([
    (Arc::from("email"), Value::text("ada@example.test")),
    (Arc::from("age"), Value::Int(30)),
]));
let email = module
    .get("get-email")
    .unwrap()
    .call(&[ev], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(email.result.unwrap(), Value::text("ada@example.test"));

let depth = module
    .get("run-nest")
    .unwrap()
    .call(&[Value::Int(3)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(depth.result.unwrap(), Value::Int(3));

// Rigid type variables, rigid open rows, unlisted effects, and mixed ^ hints are rejected.
assert!(declare_module(
    &dialect,
    "bad_poly",
    "(defsig id [a] -> a)\n(defn id [x] (+ x 1))",
)
.is_err());
assert!(declare_module(
    &dialect,
    "bad_row",
    "(defsig get-email [(open {:email text})] -> text)\n(defn get-email [u] (:age u))",
)
.is_err());
assert!(declare_module(
    &dialect,
    "bad_effect",
    "(defsig pure-fn [int] -> int)\n(defn pure-fn [x] (fail \"unlisted\"))",
)
.is_err());
assert!(declare_module(
    &dialect,
    "bad_mix",
    "(defsig id-int [int] -> int)\n(defn id-int [^int x] x)",
)
.is_err());
```
