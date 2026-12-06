# Modules and Includes

Requires the `modules`, `include`, and/or `fs-loader` Cargo features.

## Multi-function modules (`modules`)

`declare_module` compiles a source containing `(def name (fn ...))`
definitions (with mutual recursion), `(deftype Name TypeExpr)` structural type
aliases, `(defdata Name Variant...)` nominal tagged unions and newtypes, and
optional `defsyntax` / `include` forms. Functions whose inferred signatures are
valid boundary types (including `unit`, nominal `defdata` enums, and
parameter-position open records) are exported on the returned `Module`
(`module.get(name)`); helpers with non-boundary signatures (such as unresolved
polymorphic parameters, open-record returns, or closures) stay private to the
module.

The core prefixes `syntax/`, `io/`, and `pipe/` are reserved by `klisp`:
modules and local bindings cannot define or bind names starting with them
(host preludes may still define `io/` macros such as `io/do`). Unqualified
names remain shadowable unless reserved by the host via
`Dialect::reserve_names`.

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
       (def helper_list (fn [x] (cons x '())))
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
  `unit`, `option`, `list`, `map`, `set`, `io`, `pipe`, `open`, `_`) are
  compile-time `Diagnostic` errors. Aliases are monomorphic in v1.
- A `deftype` may alias a top-level `(io T)` or `(io _)` (valid only in
  top-level return position; still rejected in parameter or nested container
  positions after expansion).

```rust
use klisp::{declare_module, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new()
    .with_standard_prelude()
    .with_loader(|name| match name {
        "types.klisp" => Ok(r#"
            (deftype User {:email text :tags (list text)})
            (deftype EmailEvent (open {:email text}))
            (deftype AuditResult (io unit))
        "#
        .to_string()),
        other => Err(format!("unknown include: {other}")),
    });

let module = declare_module(
    &dialect,
    "users",
    r#"(include "types.klisp")
       (defn format_email ^text [^EmailEvent ev] (str "mailto:" (:email ev)))
       (defn make_user ^User [email] {:email email :tags (cons "new" '())})
       (defn welcome ^text [email] (format_email (make_user email)))
       (defn noop ^AuditResult [^EmailEvent ev] (io/done unit))"#,
)
.expect("valid deftype module");

assert_eq!(
    module.get("format_email").unwrap().signature().to_string(),
    "({:email text, ...}) -> text",
);
assert_eq!(
    module.get("noop").unwrap().signature().to_string(),
    "({:email text, ...}) -> (io unit)",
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
  names, builtin/alias shadowing, empty variant lists, and `(io ...)` /
  `(open ...)` / `(pipe ...)` payloads are rejected at compile time.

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
accept any `^` return annotation (scalars, compound types, records, `(io T)` /
`(io _)`, `deftype` aliases, and `defdata` enum names):

```rust
use klisp::{declare_module, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new().with_standard_prelude();
let module = declare_module(
    &dialect,
    "defs",
    r#"(defn inc [x] (+ x 1))
       (defn add_one ^int [x] (inc x))
       (defn echo ^(io int) [x] (io/done (add_one x)))"#,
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
```
