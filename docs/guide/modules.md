# Modules and Includes

Requires the `modules`, `include`, and/or `fs-loader` Cargo features.

## Multi-function modules (`modules`)

`declare_module` compiles a source containing multiple `(def name (fn ...))`
definitions with mutual recursion. Functions whose inferred signatures are
valid boundary types (including `unit` and parameter-position open records) are
exported on the returned `Module` (`module.get(name)`); helpers with
non-boundary signatures (such as unresolved polymorphic parameters, open-record
returns, or closures) stay private to the module.

## Sharing code with `include` and `fs-loader`

- `include`: enables `(include "name")` via a host-supplied loader callback
  registered with `Dialect::with_loader`, with cycle detection and cumulative
  `SourceLimits`.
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

## Using `defn` in modules (`modules` + `macros`)

When `macros` is enabled alongside `modules`, top-level macros such as
`STANDARD_PRELUDE`'s `defn` expand before module definitions are lowered:

```rust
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
```
