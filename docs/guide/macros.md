# Macros and Preludes

Included in core `klisp`.

klisp provides hygienic pattern macros via `defsyntax` (`?x` pattern variables
and `...` repetition) rather than arbitrary compile-time `defmacro` code
execution. Macro expansion is strictly bounded in depth and output node count.

## Standard and composable preludes

Preludes are never loaded by default. Opt in on a `Dialect` with
`Dialect::with_standard_prelude()` (which loads only the slices matching
enabled Cargo features) or compose individual slices:

- **`CORE_PRELUDE` / `with_core_prelude()`** (`macros`): body macros
  `->`, `->>`, `as->` (accepting both `(f args ...)` and bare-symbol `f`
  steps), `some->`, `some->>` (short-circuiting on `nil` without
  double-wrapping `option`), `if-let` (`(if-let [x opt] then else)`),
  `when-let` (`(when-let [x opt] body)` returning `(option R)`), `do`,
  `when` (`(when cond body...)` returning `unit`), `for` (`(for [x xs] body...)`
  returning `unit`), `or-fail`, and `try-opt`.
- **`PRED_PRELUDE`** (`macros`): `pred` role sugar (`(fn ^bool [params] body)`).
- **`MODULE_PRELUDE` / `with_module_prelude()`** (`macros` + `modules`): `defn`
  for top-level definitions in `declare_module`, supporting plain
  `(defn name [params] body)` and any `^` return annotation, including scalars
  (`^int`), compound containers (`^(option text)`, `^(list {:id int})`), closed
  records (`^{:age int :name text}`), `^unit`,
  `deftype` aliases (`^User`), and `defdata` enum names (`^Event`).

When templates emit `match` arms on `defdata` enums, `defsyntax` preserves
qualified `Enum/Variant` symbols in pattern positions as constructor heads
rather than alpha-renaming them as pattern variables.

## Hygiene and definition-site resolution

`defsyntax` hygiene protects both template-introduced binders and free symbols
in a macro template:

- **Binder hygiene:** local binders introduced by a template (`let`, `fn`,
  `loop`, `match`) are alpha-renamed so they cannot capture caller variables
  passed through `?pat` arguments or collide across nested expansions.
- **Definition-site resolution:** free symbols in a template resolve at their
  definition origin rather than the caller's local scope:
  - Host prelude templates resolve in host scope (special forms, builtins, host
    commands, and prelude macros), never user `defsyntax`, user locals, or
    module `def`s.
  - Module `defsyntax` templates resolve in module scope (module `def`s,
    builtins, host commands, and special forms), skipping caller locals.
  - Substituted `?pat` arguments keep caller scope, so caller expressions
    passed into a macro still see caller locals and module `def`s.

Intentional anaphoric macros (referencing an unpassed caller local from a
template) are not supported; pass values explicitly as `?arg`.

```rust
use klisp::{declare_module, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new().with_standard_prelude();
let module = declare_module(
    &dialect,
    "hygiene",
    r#"
(defsyntax with_helper
  ([?arg] (+ (helper ?arg) 1)))

(defn helper [n]
  (+ n 10))

(defn main [x]
  (let [helper (fn [n] (* n 100))
        y (+ x 1)]
    (tuple (with_helper y) (helper y))))
"#,
)
.expect("valid module");

let out = module
    .get("main")
    .unwrap()
    .call(&[Value::Int(4)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(
    out.result.unwrap(),
    Value::tuple(vec![Value::Int(16), Value::Int(500)])
);
```

## Custom syntax and limits

Register custom macros with `Dialect::prelude`, bound expansion with
`Dialect::with_expansion_limits(ExpansionLimits)`, and optionally forbid
user-defined `defsyntax` forms in untrusted scripts with
`Dialect::forbid_user_macros(true)`.

`CompiledFn::expanded()` exports macro-free core source that compiles cleanly
with an empty `Dialect`:

```rust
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
         (let [scores (-> (hmap "a" 10) (assoc "b" 20) (update "b" (fn [v] (+ v 5))))
               double_opt (fn [n] (some (* n 2)))]
           (if-let [v (some-> (get scores k) double_opt)]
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
```

## Capturing call-site syntax in macros (`syntax/text`, `syntax/line`)

The macro expander does not descend into the argument of `syntax/text` or
`syntax/line`. Inside a `defsyntax` template, `(syntax/text ?x)` captures the
unexpanded form the caller wrote, `(syntax/line ?x)` reports the caller's line,
and `(syntax/line (+ ?x 1))` reports the macro call's line.

```rust
use klisp::{declare_with, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new();
let f = declare_with(
    &dialect,
    "capture",
    "(defsyntax inc1 ([?x] (+ ?x 1)))\n\
     (defsyntax show ([?x] (tuple (syntax/text ?x) (syntax/line ?x))))\n\
     (fn []\n\
       (show\n\
         (inc1 5)))",
)
.expect("macro syntax capture");

let out = f.call(&[], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(
    out.result.unwrap(),
    Value::tuple(vec![Value::text("(inc1 5)"), Value::Int(5)])
);
```

## Unordered keyword map patterns

When every key in a `defsyntax` map pattern is a literal keyword (plus an
optional `& ?rest` pair), matching is order-independent:

- **Arbitrary key order:** `{:a ?a :b ?b :c ?c}` matches `{:c 3 :a 1 :b 2}`
  and binds each pattern variable by keyword rather than position. Map
  patterns with non-keyword keys (such as `{?k ?v}` or integer keys) remain
  positional.
- **Closed by default:** missing keys, unknown extra keys, and duplicate
  keyword keys in the input map fail to match. Duplicate keys in the pattern
  itself are rejected at `defsyntax` definition time.
- **Optional keys with `(syntax/opt ?var default-form)`:** `{:key (syntax/opt
  ?var default-form)}` binds `?var` to the supplied value when `:key` is
  present, or to `default-form` when `:key` is absent. Free symbols in
  `default-form` resolve hygienically at the macro's definition origin rather
  than the call site.
- **Rest entries with `& ?rest`:** at most one `& ?rest` pair may appear in a
  literal-keyword map pattern. Unmatched entries are captured in their original
  source order as a map (or `{}` when none remain); duplicate keyword keys in
  the input map are still rejected.

```klisp
(defn default-step [n] (+ n 10))

(defsyntax job-score
  ([{:base ?base
     :step (syntax/opt ?step (default-step 5))
     & ?extra}]
   (tuple (+ ?base ?step) (syntax/text ?extra))))

(deftest unordered-map-pattern-guide
  (is (= (tuple 17 "{}") (job-score {:base 2})))
  (is (= (tuple 8 "{}") (job-score {:step 6 :base 2})))
  (is (= (tuple 8 "{:tag \"fast\" :priority 1}")
         (job-score {:tag "fast" :base 2 :priority 1 :step 6})))
  (let [default-step (fn [n] 0)]
    (is (= (tuple 17 "{}") (job-score {:base 2})))))
```

## Compile-time host metadata (`syntax/meta`)

A top-level `(syntax/meta {:key literal ...} fn-form)` wrapper attaches static,
validated metadata to a compiled function without adding runtime overhead or
changing its `Signature` or `Effects`:

- **Top-level function position only:** recognized directly around `(fn ...)`
  in `declare_with`, `declare_with_helpers`, `declare_with_resolver`, and
  top-level `def` values in `declare_module`. Nested `syntax/meta` or
  `syntax/meta` inside an expression body is refused at compile time.
- **Keyword keys, literal values:** every key must be a unique literal keyword
  (stored in `CompiledFn::meta()` without the leading `:`). Values must be
  compile-time literals: integers, finite floats, booleans, characters, strings,
  keywords (stored as `Value::Text` without `:`), `nil`, `unit`, literal lists
  or vectors, sets, or nested literal records and maps. Variables and function
  calls in metadata values are refused at compile time.
- **Composed with unordered map macros:** a host prelude macro can match
  keyword options with `(syntax/opt ?var default)` and forward them into
  `(syntax/meta ...)` in one pass, so the host reads validated metadata from
  `CompiledFn::meta()` without a second parser.

```klisp
(defsyntax agg
  ([{:class ?c :monotone (syntax/opt ?m false) :init ?i :step ?s}]
   (syntax/meta {:class ?c :monotone ?m}
     (fn [xs] (fold ?s ?i xs)))))

(def sum-all
  (agg {:step (fn [x acc] (+ acc x)) :class :distributive :init 0}))

(deftest syntax-meta-guide
  (signature? "((list int)) -> int" sum-all)
  (is (= 10 (sum-all [1 2 3 4]))))
```

```rust
use klisp::{declare_with, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new().prelude(
    r#"(defsyntax agg
         ([{:class ?c :monotone (syntax/opt ?m false) :init ?i :step ?s}]
          (syntax/meta {:class ?c :monotone ?m}
            (fn [xs] (fold ?s ?i xs)))))"#,
);

let sum_fn = declare_with(
    &dialect,
    "sum",
    "(agg {:step (fn [x acc] (+ acc x)) :class :distributive :init 0})",
)
.expect("valid agg with metadata");

assert_eq!(sum_fn.meta().get("class"), Some(&Value::text("distributive")));
assert_eq!(sum_fn.meta().get("monotone"), Some(&Value::Bool(false)));
assert_eq!(sum_fn.signature().to_string(), "((list int)) -> int");

let out = sum_fn.call(
    &[Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)])],
    &Limits::unbounded(DEFAULT_FUEL),
);
assert_eq!(out.result.unwrap(), Value::Int(6));
```
