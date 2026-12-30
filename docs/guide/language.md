# Language Reference

klisp is a pure, statically typed, Clojure-flavored Lisp. All expressions are
type-checked with Hindley-Milner inference before execution on the bytecode VM.

## Types

### Boundary types

Top-level functions compiled with `declare` or `declare_with` accept and return
boundary types:

- `int`: 64-bit signed integer (`i64`)
- `float`: finite 64-bit floating point (`f64`, NaN and infinity rejected)
- `bool`: boolean (`true` / `false`)
- `text`: UTF-8 string
- `bytes`: immutable raw byte buffer (`^bytes`, `Key`/`Ord`, `#<bytes len=N>` display)
- `dyn`: immutable JSON-like dynamic value (`^dyn`, `Null | Bool | Int | Float | Text | Array | Object`)
- `unit`: zero-payload unit value (`unit` literal, `^unit` hint)
- Homogeneous lists (`(list T)`), fixed-arity tuples (`(tuple T1 T2 ...)`),
  typed maps (`(map K V)`), typed sets (`(set K)`), closed structural records
  (`{}` and `{:k1 T1 :k2 T2}`), and parameter-position open structural records
  (`{:k1 T1, ...}`)
- Nominal tagged unions and single-variant newtypes declared with `defdata`
  (`BoundaryType::Enum`, formatted by enum name such as `Event`)
- Optional values (`(option T)` and top-level optional returns `T?` via `nil`
  and `(some x)`)
- Result values (`(result T E)` via `(ok x)` and `(err e)`, exhaustively matched
  in `match`)
- Effect rows (`! {io}`, `! {db/read}`, `! {fail E}`) on function signatures
- `(pipe T)` stream blueprints

### Internal types

Inside functions and across internal helpers, klisp supports:

- `char`: Unicode scalar value
- Homogeneous lists: `[1 2 3]`, `[]`, `(cons h t)`
- Fixed-arity heterogeneous tuples: `(tuple e1 e2 ...)` (arity >= 2)
- Row-polymorphic structural records: `{:name "ada" :age 30}`, `{}`
- Immutable maps: `(hmap k v ...)`, `(hmap)` (persistent `imbl::OrdMap`, deterministic sorted order)
- Immutable sets: `#{k ...}` (persistent `imbl::OrdSet`, deterministic sorted order)
- First-class functions and closures
- Lazy stream blueprints: `(pipe T)`

## Core forms

- `fn`: anonymous functions with optional parameter and return `^`
  type annotations (`^int`, `^unit`, `^(option text)`, `^(list {:id int})`,
  `^(tuple int text)`, `^(open {:email text})`, `^(fn [int] int)`, `^a`,
  `^User`), tuple/record parameter destructuring, and multi-expression bodies
  (implicit `do`).
- `'expr`: transparent pure memoized lazy expression with the same static type
  `T` as `expr` (no explicit force syntax; `io` and `fail` effects are rejected
  at compile time).
- `let`: sequential local bindings with irrefutable pattern destructuring and
  multi-expression bodies (implicit `do`).
- `loop` and `recur`: O(1)-stack tail-recursive iteration with
  multi-expression bodies (implicit `do`).
- `:keyword` accessors: `(:k rec)` reads field `:k`, and bare `:k` is a
  first-class accessor function.
- `if`, `cond`, `and`, `or`: strict boolean branching and short-circuit logic.
- `match`: pattern matching over literals, `nil`, `(some p)`, `[]`,
  `[a b]`, `[h & t]`, `(tuple p1 p2 ...)`, structural records, and `defdata` `Enum/Variant`
  constructors, with optional `:when` boolean guards, top-level `(or ...)`
  patterns, type-directed exhaustiveness checking, and refutable nested
  sub-patterns.
- `fail`, `recover`, `finally`, `?`: typed failure raising, pattern-based
  recovery, cleanup on normal/failure/option exit, and early `option` return.
- Core top-level forms: `defsyntax`; feature-gated top-level forms: `def` and
  `defsig` (`modules`), `deftype` and `defdata` (`modules` and `include`d
  files), and `include` (`include`).

## Type annotations and `deftype` aliases

Type annotations are optional everywhere because Hindley-Milner inference
deduces types automatically. When written, `^TypeExpr` annotations on `fn` /
`defn` parameters and return positions check types at compile time and pinpoint
mismatches directly on the offending expression.

Surface syntax after `^` matches `Signature::Display`:

- **Scalars**: `^int`, `^float`, `^text`, `^bool`, `^char`, `^unit`.
- **Containers**:
  - `^(option T)`
  - `^(list T)`
  - `^(map K V)` where `K` resolves (after alias expansion) to a boundary key
    type (`int`, `bool`, or `text`)
  - `^(set K)` with the same key-type rule
  - `^(tuple T1 T2 ...)` for fixed-arity tuples of length >= 2
  - `^(pipe T)`
- **Records**:
  - `^{}` and `^{:k1 T1 :k2 T2}` for closed records whose field types may be
    any compound type annotation (for example `^{:name text :tags (list text)}`)
  - `^(open {:k1 T1 ...})` (or `^(open {})`) for open records ("at least these
    fields"). Permitted in parameter positions (including nested inside
    `option`, `list`, tuples, or outer records) and rejected anywhere in return
    position after alias expansion.
- **Named types and aliases**: any `deftype` alias or `defdata` enum name in
  scope works at top level (`^User`, `^Event`) and nested inside compound
  annotations (`^(option User)`, `^(list Event)`).
- **Function types and effect rows**: `^` shares the same type grammar as
  `defsig`, allowing inline function types (`^(fn [int] int)`, `^(fn [a] a)`)
  and effect rows (`^(fn [int] int ! #{io})`, `^(fn [int] int ! #{(fail text)})`,
  `^(fn [int] int ! e)`).
- **Rigid `fn`-scoped type variables**: lowercase symbols (such as `^a` in
  `(fn ^a [^a x ^a y] x)`) are scoped to the enclosing `fn` and rigid inside
  its body, matching top-level `defsig` 1-to-1 (see
  [Modules and Includes](modules.md#top-level-function-signatures-defsig)).

### Structural `(deftype Name TypeExpr)` aliases

`(deftype Name TypeExpr)` defines a compile-time structural type alias at the
top level of a module (`modules` feature) or inside an `include`d file (both
with `modules` and under `--features include` without `modules` for
single-function `declare_with` scripts):

- **Purely structural**: aliases expand during lowering before type checking,
  so a `User` alias stays compatible with row-polymorphic open-record functions
  and host `Value::Record`s with zero runtime overhead.
- **Monomorphic and non-recursive**: cyclic aliases, duplicate type names,
  unknown type names, and names shadowing builtin type constructors (`int`,
  `float`, `text`, `bool`, `char`, `unit`, `option`, `list`, `map`, `set`,
  `pipe`, `open`, `_`) are rejected at compile time with a `Diagnostic`.

See [Modules and Includes](modules.md#structural-type-aliases-deftype) for
complete examples.

## Tagged unions and nominal newtypes (`defdata`)

`(defdata Name Variant...)` declares a nominal tagged union (algebraic data
type) at the top level of a module (`modules` feature) or inside an `include`d
file (both with `modules` and under `--features include` without `modules` for
single-function `declare_with` scripts):

- **Unit and payload variants**: each variant carries zero or one payload using
  the compound type annotation grammar:
  - Unit variant: `Pending`
  - Payload variant: `(Signup {:email text})` or `(Err text)`
  - Single-variant nominal newtype: `(defdata UserId (UserId int))` is nominal
    by name, so `UserId` is distinct from `int` and from another wrapper such as
    `(defdata OrderId (OrderId int))`.
- **v1 rules (monomorphic and non-recursive)**: duplicate enum names, duplicate
  variant tags within an enum, empty variant lists, names shadowing builtin
  types or `deftype` aliases, and cyclic definitions (including mutual cycles
  between `deftype` and `defdata`) are rejected at compile time with a
  `Diagnostic`.
- **Forbidden payload types**: `(open ...)` and `(pipe ...)` are
  forbidden in variant payloads (both directly and through a `deftype` alias),
  ensuring open records and pipes cannot be smuggled into enum
  values, return positions, or journals.
- **Namespaced `Enum/Variant` constructors**:
  - Unit variants evaluate to values of type `Enum` (for example
    `Event/Pending`).
  - Payload variants construct values via application
    (`(Event/Signup {:email "ada@example.test"})`) and are also first-class
    functions of type `(PayloadType) -> Enum`, usable with `map`, closures, and
    other higher-order functions (for example `(map UserId/UserId [1 2 3])`).
- **Type-directed exhaustive `match`**:
  - Matching on a `defdata` enum checks that every variant is covered (and
    recursively checks each variant's payload sub-patterns, such as
    `(Event/Signup {:email e})` or nested options/tuples/records/enums) unless a
    wildcard `_` or binding arm is present.
  - Missing variants, non-exhaustive payload sub-patterns, duplicate or
    unreachable variant arms, and patterns belonging to a different enum are
    rejected at compile time.
- **Equality and typeclass rules**:
  - `=` and `!=` are allowed on a `defdata` enum when every variant's payload
    type is equatable (matching closed records).
  - `defdata` enums are not numeric, not ordered (`<`, `<=`, `>`, `>=` are
    rejected), and cannot be used as map keys or set elements (`KeyType`).
- **Rust host boundary**: values cross the boundary as `Value::Variant`
  (constructed with `Value::variant(enum_name, tag, payload)`) and export
  `BoundaryType::Enum` (`BoundaryType::enum_type(name, variants)`, formatted by
  enum name). Variants are also boundary-valid extra fields inside
  `BoundaryType::OpenRecord` / `CommandType::OpenRecord` records and round-trip
  through compiled artifacts, `Journal`, and `IoCache`.

```rust
use klisp::{declare_module, Dialect, Limits, Value, DEFAULT_FUEL};
use std::collections::BTreeMap;
use std::sync::Arc;

let module = declare_module(
    &Dialect::new(),
    "events",
    r#"(defdata UserId (UserId int))
       (defdata Event
         Pending
         (Signup {:email text :id UserId})
         (Deleted UserId))

       (def make_ids (fn [xs] (map UserId/UserId xs)))
       (def describe (fn ^text [^Event ev]
         (match ev
           Event/Pending "waiting"
           (Event/Signup {:email e :id (UserId/UserId n)})
             (if (> n 0) (str "signup:" e) "invalid")
           (Event/Deleted (UserId/UserId _)) "deleted")))"#,
)
.expect("valid defdata module");

assert_eq!(
    module.get("describe").unwrap().signature().to_string(),
    "(Event) -> text"
);

let ev = Value::variant(
    "Event",
    "Signup",
    Some(Value::record(BTreeMap::from([
        (Arc::from("email"), Value::text("ada@example.test")),
        (Arc::from("id"), Value::variant("UserId", "UserId", Some(Value::Int(7)))),
    ]))),
);
let out = module
    .get("describe")
    .unwrap()
    .call(&[ev], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::text("signup:ada@example.test"));
```

## Structural records

Statically typed structural records with row polymorphism are built into the
zero-feature core, backed by deterministic sorted keys (`BTreeMap`) and bounded
memory accounting:

- **Record literals vs maps**: `{:name "ada" :age 30}` and bare `{}` lower
  exclusively to closed structural records; every key in `{...}` must be a
  unique `:keyword` label (non-keyword keys or duplicate keys are compile-time
  errors). Homogeneous maps use `(hmap k1 v1 ...)` and `(hmap)` (odd argument
  counts are compile-time errors).
- **Row-polymorphic field access**: `(:age u)` reads field `:age` with inferred
  type `{:age T | r} -> T`. A bare `:name` in expression position is a
  first-class accessor function (for example `(map :name users)` or
  `(pipe/map p :amount)`). `let`-bound functions and module `def`s generalize
  row variables so helpers work across different record shapes carrying the
  required fields.
- **Destructuring and pattern matching**: Both Clojure `{:keys [name age]}`
  shorthand and explicit `{:name n :age a}` (including nested patterns) work in
  `let`, `fn` / `defn` parameters, `loop` bindings, `match` arms (with
  refutable nested sub-patterns), and `recover` arms. Append `:as whole` in a
  record pattern (`{:keys [name age] :as user}`, `{:name n :as user}`), a tuple
  pattern (`(tuple a b :as pair)`), or a list pattern (`[h & t :as xs]`) to
  bind the whole matched value alongside its destructured parts. `:as` accepts
  any single non-reserved variable name (at most one per pattern, no duplicate
  binders, and at least one destructured field in a record pattern or two
  elements in a tuple pattern).
- **Record type annotations**: Annotate `fn` / `defn` parameters or returns
  with closed record hints (including compound field types, such as
  `^{:age int :name text :tags (list text)}`), or annotate parameters with open
  record hints such as `^(open {:email text})` to require at least those fields
  while keeping the parameter open to extra host fields.
- **Open-record boundary parameters**: Top-level functions that only read a
  subset of fields with concrete inferred types (such as
  `(fn [ev] (str "mailto:" (:email ev)))` or
  `(fn ^text [ev] (:city (:address ev)))`) compile without `^{...}`
  annotations and export `BoundaryType::OpenRecord` (formatted
  `{:email text, ...}`). Open records are allowed at top-level parameter
  positions and nested inside `List`, `Option`, `Tuple`, and outer
  `OpenRecord` parameters. At call time, the host may pass any
  `Value::Record` containing the required fields plus extra boundary-valid
  fields (no closures, pipes, or IO handles). Accessed fields with unresolved
  polymorphic types and open records in return position are rejected at the
  boundary.
- **Same-type updates**: `(assoc u :age 31)` (with one or more `:k v` pairs)
  and `(update u :age f)` require every updated field to exist in the record's
  type and preserve its type, catching field-name typos at compile time. With
  `io`, host commands work inside `(update u :age f)` with full `IoCache`
  snapshot and resume support.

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
               names (map :name (cons u2 (cons {:name "bob" :age 12} [])))]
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

An open-record boundary parameter needs no closed annotation and accepts extra
boundary-valid fields from the host:

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};
use std::collections::BTreeMap;
use std::sync::Arc;

let mailto = declare("mailto", r#"(fn [ev] (str "mailto:" (:email ev)))"#)
    .expect("valid open-record function");
assert_eq!(
    mailto.signature().to_string(),
    "({:email text, ...}) -> text"
);

let event = Value::record(BTreeMap::from([
    (Arc::from("email"), Value::text("ada@example.test")),
    (Arc::from("event_id"), Value::Int(42)),
]));
let out = mailto.call(&[event], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::text("mailto:ada@example.test"));
```

Use `:as` in record and tuple patterns to destructure fields or elements while
keeping a binding to the whole value:

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

let promote = declare(
    "promote",
    r#"(fn [name age]
         (let [bump (fn [{:keys [age] :as user}] (assoc user :age (+ age 1)))
               (tuple first _ :as pair) (tuple age (+ age 10))
               u (bump {:name name :age first})]
           (match (tuple u pair)
             (tuple {:name n :as whole} (tuple _ hi :as p))
               (if (= n "ada")
                 (+ (:age whole) (+ hi (fst p)))
                 0))))"#,
)
.expect("valid :as destructuring function");

let out = promote.call(
    &[Value::text("ada"), Value::Int(30)],
    &Limits::unbounded(DEFAULT_FUEL),
);
assert_eq!(out.result.unwrap(), Value::Int(31 + 40 + 30));
```

## Match guards (`:when`) and `or`-patterns

`match` arms support optional boolean guards (`:when`) and top-level
multi-pattern `or`-arms (`(or pat1 pat2 ...)`), combining structural dispatch
with predicate checks while keeping static exhaustiveness sound:

- **Guards (`pat :when guard-expr body`)**:
  - Place `:when guard-expr` between a pattern and its arm body. All variables
    bound by `pat` are in scope in both `guard-expr` and `body`.
  - `guard-expr` must have type `bool`; non-`bool` guards are rejected at
    compile time.
  - If `pat` matches, `guard-expr` runs. On `true`, `body` runs; on `false`,
    evaluation falls through to the next arm.
  - **Exhaustiveness**: a guarded arm never counts as unconditionally covering
    its pattern, so the `match` still requires unguarded arms that cover the
    scrutinee type (or an unguarded fallback such as `_`).
  - **Effects**: `guard-expr` may perform `io` or `fail` effects, which
    propagate into the enclosing function's effect row.
- **Top-level `or`-patterns (`(or pat1 pat2 ...)`)**:
  - Allowed at the top level of a `match` or `recover` arm with at least two
    sub-patterns. Nested `(or ...)` inside compound patterns (such as tuples,
    options, or another `or`) and fewer than two alternatives are rejected at
    compile time.
  - Every alternative must bind the exact same set of variable names, and each
    shared variable's type must unify across all alternatives.
  - An `or`-pattern may be combined with a `:when` guard
    (`(or pat1 pat2) :when guard body`).
  - **Exhaustiveness**: an unguarded `(or p1 p2 ...)` arm contributes every
    alternative `p_i` to coverage in `match` and to `fail` discharge in
    `recover`.

```klisp
(defdata Status Ok Cached Miss)
(defdata Event (Order int) (Refund int) Ping)
(defdata AuthErr Denied Expired)

(defn check-status [^Status s]
  (match s
    (or Status/Ok Status/Cached) "hit"
    Status/Miss "miss"))

(defn classify-event [^Event ev]
  (match ev
    (or (Event/Order n) (Event/Refund n)) :when (> n 100) (+ n 10)
    (or (Event/Order n) (Event/Refund n)) n
    Event/Ping 0))

(defn recover-auth [^bool b]
  (recover (if b (fail AuthErr/Denied) (fail AuthErr/Expired))
    (or AuthErr/Denied AuthErr/Expired) "handled"))

(deftest match-guards-and-or-patterns-guide
  (is (= "hit" (check-status Status/Ok)))
  (is (= "hit" (check-status Status/Cached)))
  (is (= "miss" (check-status Status/Miss)))
  (is (= 210 (classify-event (Event/Order 200))))
  (is (= 50 (classify-event (Event/Refund 50))))
  (is (= 0 (classify-event Event/Ping)))
  (signature? "(bool) -> text" recover-auth)
  (is (= "handled" (recover-auth true)))
  (is (= "handled" (recover-auth false))))
```

```rust
use klisp::{declare_module, Dialect, Limits, Value, DEFAULT_FUEL};

let module = declare_module(
    &Dialect::new(),
    "match_guards_or",
    r#"(defdata Status Ok Cached Miss)
       (defdata Event (Order int) (Refund int) Ping)

       (def check_status (fn [^Status s]
         (match s
           (or Status/Ok Status/Cached) "hit"
           Status/Miss "miss")))

       (def score_event (fn [^Event e]
         (match e
           (or (Event/Order n) (Event/Refund n)) :when (> n 100) (+ n 10)
           (or (Event/Order n) (Event/Refund n)) n
           Event/Ping 0)))"#,
)
.expect("valid match guard and or-pattern module");

let limits = Limits::unbounded(DEFAULT_FUEL);
assert_eq!(
    module
        .get("check_status")
        .unwrap()
        .call(&[Value::variant("Status", "Cached", None)], &limits)
        .result
        .unwrap(),
    Value::text("hit")
);
assert_eq!(
    module
        .get("score_event")
        .unwrap()
        .call(
            &[Value::variant("Event", "Order", Some(Value::Int(200)))],
            &limits
        )
        .result
        .unwrap(),
    Value::Int(210)
);
assert_eq!(
    module
        .get("score_event")
        .unwrap()
        .call(
            &[Value::variant("Event", "Refund", Some(Value::Int(40)))],
            &limits
        )
        .result
        .unwrap(),
    Value::Int(40)
);
```

## The `unit` type

`unit` is a first-class zero-payload type (`Value::Unit`, `BoundaryType::Unit`)
with bare literal `unit` and type hint `^unit`:

- **Equality**: `(= unit unit)` evaluates to `true` and `(!= unit unit)` to
  `false`.
- **Restrictions**: `unit` is not numeric, not ordered (`<`, `<=`, `>`, `>=`
  are rejected), and cannot be used as a map key or set element.
- **IO workflows**: Side-effect-only host commands return `CommandType::unit()`
  so functions can end with `(log/info ...)` and
  return `unit` with the `io` effect without dummy return values.

## Text literals

Double-quoted `text` literals are UTF-8 strings. The reader decodes five
backslash escapes at read time, so values, `match` patterns, macro patterns,
and `include` paths all see the decoded characters:

| Escape | Decoded character | Code point |
| --- | --- | --- |
| `\t` | horizontal tab | U+0009 |
| `\r` | carriage return | U+000D |
| `\n` | newline (line feed) | U+000A |
| `\\` | backslash | U+005C |
| `\"` | double quote | U+0022 |

Other escapes (including `\u`, `\b`, `\f`, and octal escapes) are reader
errors. Raw newlines inside a multi-line literal are preserved as-is.

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

let same_line = declare("same_line", r#"(fn [host] (= "a\nb" host))"#)
    .expect("valid escaped text literal");
let out = same_line.call(
    &[Value::text("a\nb")],
    &Limits::unbounded(DEFAULT_FUEL),
);
assert_eq!(out.result.unwrap(), Value::Bool(true));

let all_escapes = declare("all_escapes", r#"(fn [] "\t\r\n\\\"")"#)
    .expect("valid escape sequence");
let out = all_escapes.call(&[], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::text("\t\r\n\\\""));

assert!(declare("bad_escape", r#"(fn [] "\u0041")"#).is_err());
```

## Byte buffers (`bytes`)

`bytes` is a first-class immutable binary buffer (`Value::Bytes(Arc<[u8]>)`)
with `=`, lexicographic `<`, `>`, `<=`, `>=`, `map`/`set` key support,
`#<bytes len=N>` display, and `#klisp/bytes "<base64>"` EDN serialization under
`SourceLimits`. All allocating operations charge the VM memory budget.

Core `bytes/*` builtins:

- `(bytes/len b)` -> `int`
- `(bytes/get b i)` -> `(option int)` (`0..=255`, or `nil` if out of range)
- `(bytes/slice b start end)` -> `bytes` (copies into a fresh buffer; raises a
  body error if `start < 0`, `end < start`, or `end > len`)
- `(bytes/concat a b)` -> `bytes`
- `(bytes/from-list xs)` -> `bytes` (raises a body error if any element is
  outside `0..=255`)
- `(bytes/to-list b)` -> `(list int)`
- `(bytes/from-utf8 s)` -> `bytes`
- `(bytes/to-utf8 b)` -> `(option text)` (`nil` on invalid UTF-8)

## Dynamic values (`dyn`), `result`, and `decode`/`encode`

`dyn` is an immutable JSON-like tree (`Null`, `Bool`, `Int`, `Float`, `Text`,
`Array`, `Object`) with `#klisp/dyn "<json>"` EDN serialization and iterative
RFC 8259 JSON parsing/rendering under `SourceLimits`.

Navigation builtins:
- `(dyn/kind d)` -> `"null" | "bool" | "int" | "float" | "text" | "array" | "object"`
- `(dyn/get d key)` -> `(option dyn)` (object key lookup)
- `(dyn/at d idx)` -> `(option dyn)` (0-based array lookup)

Typed decoding and encoding (pure, monomorphic target types):
- `(decode TypeExpr expr)` -> `(result T DecodeError)` where `DecodeError` is
  the built-in alias `{:path (list text) :expected text :found text}`. Closed
  records ignore extra keys by default; missing keys on `(option _)` fields
  decode as `nil`; `int` widens to `float`, and `float` never truncates to
  `int`. Host opaque fields decode via `Dialect::opaque_dyn_codec`.
- `(encode expr)` -> `dyn` (symmetric dual of `decode`).
- `(ok x)` / `(err e)` construct `(result T E)` values and match exhaustively
  via `(match res (ok v) ... (err e) ...)`.

## Maps and sets

Immutable maps (`(hmap k1 v1 ...)` and `(hmap)`, backed by persistent
`imbl::OrdMap`) and sets (`#{k ...}`, backed by persistent `imbl::OrdSet`) are
built into the zero-feature core with deterministic key order and bounded
memory accounting. All builtins and `STANDARD_PRELUDE` macros use uniform
`kebab-case` names (`is-nil`, `to-float`, `get-or`, `update-or`,
`from-entries`, `has-key`, `map-len`, `set/to-list`, `set/from-list`,
`if-let`, `when-let`, `pipe/from-list`, `pipe/delay-by`, etc.):

- **Maps**: `get`, `get-or`, `assoc`, `dissoc`, `update`, `update-or`, `merge`,
  `keys`, `vals`, `entries`, `from-entries`, `has-key`, `map-len`.
  - Direct calls to `assoc` (`1 + 2n` args, `n >= 1`, left-to-right), `dissoc`
    (`1 + n` args, `n >= 1`), and `merge` (`>= 2` maps, right-biased
    left-to-right) are variadic while retaining fixed arity as first-class
    function values.
  - `keys`, `vals`, and `entries` return lists in deterministic key order;
    `from-entries` keeps the last value on duplicate keys; `map-len` is O(1).
  - `update` (no-op if the key is absent) and `update-or` (always runs the
    callback on `(get-or m k default)`) support `io`-effect callbacks
    including `IoCache` snapshot and
    resume.
- **Sets**: `contains`, `set/conj`, `set/disj`, `set/union`,
  `set/intersection`, `set/difference`, `set/to-list`, `set/from-list`,
  `set/len`.
  - `set/to-list` returns elements in deterministic key order; `set/len` is
    O(1).

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

let summary = declare(
    "summary",
    r#"(fn [k]
         (let [m (merge (assoc (hmap "a" 1) "b" 2 "c" 3) (hmap "b" 20))
               m2 (update-or (dissoc m "c") k 0 (fn [v] (+ v 1)))
               s (set/union (set/from-list (keys m2)) #{"z"})]
           (+ (* (map-len m2) 100)
              (+ (* (set/len s) 10)
                 (get-or m2 k 0)))))"#,
)
.expect("valid map/set function");

let out = summary.call(&[Value::text("b")], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(230 + 21));
```

## Tail-recursive iteration (`loop` and `recur`)

`loop` and `recur` are built into the zero-feature core and execute in O(1)
stack space by compiling to VM `StoreLocal` and `Jump` opcodes:

- **Bindings**: `(loop [pat init ...] body1 body2 ...)` evaluates each `init`
  expression sequentially (like `let`) and binds any irrefutable pattern (`_`,
  variable names, tuple destructuring `(tuple a b)` / `(tuple a b :as pair)`,
  or record destructuring `{:keys [...]}` / `{:k pat}` with optional `:as
  whole`).
- **Targets**: `(recur expr ...)` evaluates its arguments against the current
  bindings, then simultaneously rebinds and jumps to the nearest enclosing
  `loop`, or if none, the nearest enclosing `fn` (enabling anonymous
  self-recursion).
- **Compile-time checks**: `recur` is rejected outside tail position (valid in
  the final body expression of `loop` / `fn`, `if` branches, `cond` results,
  `match` arms, and final `let` body expressions; rejected in non-final
  expressions of a multi-expression body). The typechecker verifies exact arity,
  unifies argument types with target bindings, and requires at least one
  statically reachable non-`recur` exit path.
- **Runtime guarantees**: Every iteration charges fuel and polls cancellation
  via `Jump`. Closures created inside a `loop` capture local slots by value, so
  subsequent `recur` rebindings never mutate captured values.
- **Feature integration**: With `io`, host commands work inside `loop` and
  `fn`-targeted `recur` with full `IoCache` snapshot and resume support. With
  `macros`, `defsyntax` templates emitting `loop` rename template-introduced
  bindings hygienically, and `CompiledFn::expanded()` preserves `loop` and
  `recur` directly as core forms.

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

let fib = declare(
    "fib",
    r#"(fn [n]
         (loop [i n (tuple a b) (tuple 0 1)]
           (if (<= i 0)
             a
             (recur (- i 1) (tuple b (+ a b))))))"#,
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

## Multi-expression bodies (implicit `do`)

`fn` (including return-hinted `(fn ^ret [params] ...)`), `defn`, `let`, `loop`,
and `when-let` accept one or more body expressions (`e1 e2 ... eN`) without an
explicit `(do ...)` wrapper:

- **Evaluation order**: expressions run left-to-right, discarding the results
  of `e1 .. e_{N-1}` (which may have any well-typed value, including `unit` or
  non-`unit` command results) and returning the value of `eN`.
- **Empty bodies**: supplying zero body expressions in `fn`, `let`, or `loop`
  is rejected at compile time.
- **Tail position and `recur`**: `recur` is valid only in the final expression
  `eN` and is rejected in non-final expressions `e1 .. e_{N-1}`.
- **Bare dialect and `do`**: multi-expression `fn`, `let`, and `loop` are built
  into the zero-feature core and work under bare `Dialect::new()` without
  `STANDARD_PRELUDE`. Explicit `(do e1 e2 ...)` from `STANDARD_PRELUDE` remains
  available for single-expression positions such as `if` branches or `match` /
  `recover` arms.

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

let sum_to = declare(
    "sum_to",
    r#"(fn [n]
         (let [start 0]
           (+ start 1)
           (loop [i n acc start]
             (+ i acc)
             (if (<= i 0)
               acc
               (recur (- i 1) (+ acc i))))))"#,
)
.expect("valid multi-expression body");

let out = sum_to.call(&[Value::Int(4)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap(), Value::Int(10));
```

## Effects (`fail`, `recover`, `finally`, `?`)

klisp tracks three fixed effects in inferred effect rows:

- **`io` and host-defined IO capabilities**: performed by calling registered
  host commands and answered either by an enclosing `(with [op fn-expr ...]
  body...)` handler or by the host via `StepResult`. Commands tagged by the
  host with capability names (via `Dialect::effect` or
  `CommandSig::with_io_capability`, such as `db/read` or `db/write`) infer
  those capabilities directly as first-class effects (`! {db/read}`,
  `! {db/read, db/write}`), while untagged commands and pipe terminals infer
  unrestricted `io` (`! {io}`). In `defsig`, `! #{db/read}` restricts the body
  to `db/read` (rejecting `db/write`, untagged `io`, and unknown effect names),
  while `! #{io}` accepts any host IO.
- **`fail E`**: raised by `(fail expr)` for any boundary-typed value `E`
  (`defdata` tagged unions are recommended for structured domain errors, and
  `text` is also valid). Unhandled failures reach the host as
  `CallError::Failed(Value)`.
- **`option` via `(? expr)`**: evaluates to `x` when `expr` is `(some x)` and
  returns `nil` from the **nearest enclosing `fn`** when `expr` is `nil`.
  Because `option` is always handled at the enclosing `fn` boundary, it never
  appears in a function's effect row (the function simply returns `T?`).

### Inferred effect rows

Effect rows are inferred without annotations for `def`, anonymous `fn`, and
`declare`, and are row-polymorphic through higher-order functions and pipe stage
callbacks:

- Pure functions display with no effect clause: `(int) -> int`.
- Concrete effects display as `! {io, fail ErrA, fail ErrB}`, with distinct
  `fail` types ordered canonically by type name.
- Open rows in polymorphic higher-order functions display as `! {io | e}`.

### Core forms and `STANDARD_PRELUDE` macros

- **`(with [op fn-expr ...] body...)`**: installs scoped, one-shot,
  tail-resumptive handlers for host IO operations with an implicit `do` in
  `body...`. Each handled operation is discharged from `body`'s synchronous
  effect row (removing capability `E` once no unhandled op of `E` remains;
  failing closed across opaque `defsig`/`extern` boundaries), handler-closure
  effects propagate outward, unhandled operations continue stepping to the
  host, and returned closures/`lazy` thunks retain their own effect rows. On
  `fail` or runtime error, active `with` frames unwind cleanly alongside
  `recover` and `finally`.
- **`(recover expr pat1 body1 pat2 body2 ...)`**: matches the failure value
  against `(pattern body)` clauses like `match` (including top-level
  `(or pat1 pat2 ...)` patterns). Success passes through
  unchanged, unmatched failures propagate, and any `fail E` whose type is
  exhaustively handled leaves the effect row (partial variant matching on a
  `defdata` leaves `fail E` in the row). `recover` never resumes the failing
  expression.
- **`(finally expr cleanup)`**: evaluates `expr`, runs `cleanup` on normal
  return, `fail`, and `(? nil)` (never on runtime errors such as division by
  zero or fuel exhaustion), discards `cleanup`'s result, and returns `expr`'s
  value or re-raises `expr`'s failure unchanged. Its effect row is the union of
  `expr`'s and `cleanup`'s rows.
- **`(? expr)` inside lambdas**: `?` always returns `nil` from the **nearest
  enclosing `fn`**. When written inside a nested lambda (such as a callback to
  `map` or a helper closure), `(? nil)` returns `nil` from that inner lambda
  only, not from the outer function.
- **Prelude ergonomics (`macros` + `STANDARD_PRELUDE`)**:
  - `(do e1 e2 ...)`: sequences expressions left-to-right and returns the last
    value (expands to nested `let`), useful in single-expression positions such
    as `if` branches or `match` / `recover` arms (`fn`, `defn`, `let`, `loop`,
    and `when-let` accept multi-expression bodies directly).
  - `(when cond body...)`: evaluates `body...` in order when `cond` is `true`,
    discards the body result, and returns `unit` (effect-polymorphic).
  - `(for [x xs] body...)`: iterates `xs` in order via `fold`, binding each
    element to `x`, evaluates `body...`, discards each result, and returns
    `unit` (effect-polymorphic).
  - `(or-fail opt err)`: unwraps `(some v)` to `v` or raises `(fail err)` on
    `nil` (composes cleanly in `->` pipelines).
  - `(try-opt expr)`: evaluates a single-`fail` expression to `(some val)` on
    success or `nil` on failure, bridging `fail` into `(? ...)`.

```rust
use klisp::{declare_module, CallError, Dialect, Limits, Value, DEFAULT_FUEL};

let dialect = Dialect::new().with_standard_prelude();
let module = declare_module(
    &dialect,
    "effects_demo",
    r#"(defdata ParseErr Empty (Bad text))

       (defn parse_pos [s]
         (cond
           (= s "") (fail ParseErr/Empty)
           (= s "x") (fail (ParseErr/Bad s))
           :else 42))

       (defn parse_partial [s]
         (recover (parse_pos s)
           ParseErr/Empty 0))

       (defn parse_all [s]
         (recover (parse_pos s)
           ParseErr/Empty 0
           (ParseErr/Bad _) -1))

       (defn add_opts [a b]
         (let [x (? a)
               y (? b)]
           (some (+ x y))))

       (defn inner_lambda_q [outer inner]
         (let [x (? outer)
               f (fn [o] (some (+ (? o) 1)))]
           (match (f inner)
             nil (some x)
             (some y) (some (+ x y)))))

       (defn lookup_or_fail [m k]
         (-> (get m k) (or-fail ParseErr/Empty)))

       (defn parse_as_opt [s]
         (let [n (? (try-opt (parse_pos s)))]
           (some (+ n 1))))"#,
)
.expect("valid effects module");

assert_eq!(
    module.get("parse_pos").unwrap().signature().to_string(),
    "(text) -> int ! {fail ParseErr}"
);
assert_eq!(
    module.get("parse_partial").unwrap().signature().to_string(),
    "(text) -> int ! {fail ParseErr}"
);
assert_eq!(
    module.get("parse_all").unwrap().signature().to_string(),
    "(text) -> int"
);
assert_eq!(
    module.get("add_opts").unwrap().signature().to_string(),
    "((option int), (option int)) -> int?"
);

let limits = Limits::unbounded(DEFAULT_FUEL);
assert_eq!(
    module
        .get("parse_partial")
        .unwrap()
        .call(&[Value::text("x")], &limits)
        .result,
    Err(CallError::Failed(Value::variant(
        "ParseErr",
        "Bad",
        Some(Value::text("x"))
    )))
);
assert_eq!(
    module
        .get("parse_all")
        .unwrap()
        .call(&[Value::text("x")], &limits)
        .result
        .unwrap(),
    Value::Int(-1)
);
assert_eq!(
    module
        .get("inner_lambda_q")
        .unwrap()
        .call(&[Value::some(Value::Int(10)), Value::nil()], &limits)
        .result
        .unwrap(),
    Value::some(Value::Int(10))
);
assert_eq!(
    module
        .get("parse_as_opt")
        .unwrap()
        .call(&[Value::text("")], &limits)
        .result
        .unwrap(),
    Value::nil()
);
```

## Compile-time syntax literals (`syntax/text`, `syntax/line`)

Two core special forms inspect a single form at compile time without evaluating
or type-checking it:

- `(syntax/text X)` lowers to a `text` literal holding `X`'s canonical source
  text.
- `(syntax/line X)` lowers to an `int` literal holding `X`'s 1-based start line.
- The `syntax/` prefix is reserved: `def`, `defsyntax`, `let`, `fn`, `loop`,
  and pattern bindings cannot name a symbol starting with `syntax/`.

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

let inspect = declare(
    "inspect",
    "(fn [] (tuple (syntax/text (+ 1 2))\n               (syntax/line (+ 1 2))))",
)
.expect("valid syntax/text and syntax/line");

let out = inspect.call(&[], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(
    out.result.unwrap(),
    Value::tuple(vec![Value::text("(+ 1 2)"), Value::Int(2)])
);
```

## Lists, tuples, and patterns

- **Homogeneous lists**: `[1 2 3]` and `[]` construct `(list T)` values
  (alongside `(cons h t)`).
- **List patterns in `match`**: `[]`, fixed-length `[p1 ... pn]`, and rest
  patterns `[p1 ... pn & rest]` (with optional trailing `:as whole`) match
  lists with length-indexed exhaustiveness checking.
- **Fixed-arity heterogeneous tuples**: `(tuple a b ...)` constructs tuples of
  arity >= 2, annotated with `^(tuple T1 T2 ...)` and destructured with
  `(tuple p1 p2 ...)` (with optional trailing `:as whole`) in `let`, `fn`,
  `loop`, `match`, and `recover`.

```klisp
(defn score-list [^(list int) xs]
  (match xs
    [] 0
    [x] x
    [a b & rest :as whole]
      (if (= 0 (fold (fn [_ n] (+ n 1)) 0 rest))
        (+ a b)
        (fold + 0 whole))))

(defn swap-pair [^(tuple int text) (tuple n s)]
  (tuple s n))

(deftest lists-tuples-and-patterns-guide
  (is (= 0 (score-list [])))
  (is (= 7 (score-list [7])))
  (is (= 5 (score-list [2 3])))
  (is (= 10 (score-list [1 2 3 4])))
  (is (= (tuple "hi" 42) (swap-pair (tuple 42 "hi")))))
```

## Lazy expressions (`'expr`)

Prefixing an expression with `'` constructs a transparent, pure, memoized lazy
expression (`Value::Lazy`) with the exact same static type `T` as `expr` (no
wrapper type and no explicit force syntax):

- **Purity**: the body of `'expr` must be pure; `io` and `fail` effects inside
  `'expr` are rejected at compile time.
- **Call-by-need memoization**: `'expr` is not evaluated when bound in `let`,
  passed as a function argument, or placed inside `[...]`, `(tuple ...)`,
  `{...}`, `(hmap k v)` (value position), `(some ...)`, or `Enum/Variant`. It
  forces at most once at any strict elimination point (`if`, `cond`, `match`,
  arithmetic, comparisons, builtins, `:k` field access, `=` / `!=` including
  nested containers, map/set key insertion and lookup, call target, host
  command arguments, and deep-forcing at host and `pipe` boundaries) and caches
  the resulting value.
- **Cycle and budget safety**: iterative VM continuation forcing avoids Rust
  stack growth on deeply chained thunks; abnormal exits (`Fuel`, `Memory`,
  `Cancelled`, or `Body` errors including re-entrant cycles) roll the thunk
  back to unevaluated so no cell is left poisoned. Across `!` / `io/await`
  suspension points, `IoCache` serializes live thunks with a sharing table so
  aliased bindings keep memoization identity on resume.

```klisp
(defn pick-first [a _b] a)

(deftest lazy-expressions-guide
  (let [unused '(/ 1 0)
        computed '(+ 20 22)]
    (is (= 42 (pick-first computed unused)))
    (is (= 84 (+ computed computed)))
    (is (= true (= ['(+ 1 2)] [3])))
    (is (= (some "two") (get (hmap '(+ 1 1) "two") 2)))))
```

```rust
use klisp::{declare, Limits, Value, DEFAULT_FUEL};

let lazy_fn = declare(
    "lazy_fn",
    r#"(fn [x]
         (let [unused '(/ 1 0)
               val '(+ x 1)]
           (tuple val {:doubled '(* val 2)})))"#,
)
.expect("valid lazy function");

let out = lazy_fn.call(&[Value::Int(20)], &Limits::unbounded(DEFAULT_FUEL));
assert_eq!(out.result.unwrap().to_edn_text(), "(tuple 21 {:doubled 42})");
```

## Intentional departures from Clojure

- Static Hindley-Milner type inference with homogeneous collections and no
  dynamic `Any` type.
- Strict `bool` conditions in `if` and `cond`; `nil` belongs only to optional
  types.
- `[1 2 3]` and `[]` denote homogeneous lists; fixed-arity heterogeneous tuples
  are written `(tuple a b ...)`; `{...}` (including `{}`) is exclusively a
  structural record, while maps use `(hmap k v ...)` and `(hmap)`.
- `'expr` constructs a transparent pure memoized lazy expression rather than an
  unevaluated quoted datum; there is no `defmacro`, mutable atoms, or ambient
  IO.
- Uniform `kebab-case` naming across all builtins and `STANDARD_PRELUDE` macros.
