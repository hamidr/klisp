# Host-Controlled IO

Requires the `io` Cargo feature.

In klisp, scripts never perform ambient IO. Functions annotated with `^(io T)`
(explicit inner type, checked at compile time) or `^(io _)` (inferred inner
type) return inert `(io T)` values describing host commands. The Rust host
drives execution step by step, executes commands, batches independent effects,
and can persist both the replay `Journal` and VM continuation `IoCache`
snapshots across restarts.

## Declaring commands and IO functions

Register host commands on a `Dialect` using `CommandSig` and `CommandType`, then
compile with `declare_with`:

```rust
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
```

## Direct-style IO vs combinators

- **Direct style (`!` / `io/await`)**: Inside a `^(io T)` or `^(io _)`
  function, `!` (an alias for `io/await`) suspends the VM at an `(io T)` value,
  captures the call frames and operand stack in `IoCache`, and resumes when the
  host records the command outcome in the `Journal`. Writing `^(io T)` (for
  example `^(io unit)` or `^(io (option text))`) unifies the body's inner type
  with `T` at compile time, while `^(io _)` infers it. `(io ...)` annotations
  are permitted only in top-level return position (or via a `deftype` alias
  used in top-level return position).
- **Combinators**:
  - `io/done`: lift a pure value into `(io T)`.
  - `io/then`: sequence two IO actions (`(io/then m (fn [x] ...))`).
  - `io/map`: transform the result of an `(io T)`.
  - `io/all`: evaluate a list of `(io T)` actions and collect results; exposes
    independent commands for parallel execution under `step_batch`.
  - `io/both`: evaluate two `(io A)` actions of the same inner type into
    `(io (list A))`, also batchable via `step_batch`.
  - `io/fail` and `io/catch`: raise and recover from domain errors inside an IO
    workflow, with failure outcomes recorded in the `Journal`. Because
    `io/catch` is a regular call-by-value function, its first argument evaluates
    before the catch frame exists: to catch a failure awaited with `!` inside a
    direct-style `^(io T)` helper `(d1)`, defer the call with
    `(io/catch (io/then (io/done unit) (fn [_] (d1))) handler)`. (ADR-022
    replaces `io/catch` with a `recover` form.)
- **Prelude sugar**: With `macros` enabled and `STANDARD_PRELUDE` loaded,
  `action` is shorthand for `(fn ^(io _) ...)` and `io/do` provides monadic
  do-notation over `io/then`.

## Stepping modes

`CompiledFn` offers three drivers, all bounded by `ChainLimits`:

- `step(&args, &journal, &limits)`: stateless replay from the journal.
- `step_cached(&args, &journal, &mut cache, &limits)`: resumes directly from
  VM continuation snapshots in `IoCache`, avoiding full replay.
- `step_batch(&args, &journal, &limits)`: returns `BatchStepResult::Commands`
  with all ready independent commands (from `io/all` / `io/both`) so the host
  can execute them concurrently.

Both `Journal::to_text` and `IoCache::to_text` emit plain, inspectable text.
Hosts storing large snapshots can compress them (for example with gzip or zstd)
at the storage layer.

## Structural records across the IO boundary

Host commands (and `pipe_source` signatures) can accept and return non-empty
closed typed records using `CommandType::record` and `Value::record`. In
parameter positions, commands can also accept open records:

- **`CommandType::any_record()`**: accepts any non-empty record whose fields
  all have concrete boundary-serializable types (useful for generic structured
  write commands such as `(db/insert "audit" {:entity 1 :msg "ok"})`).
- **`CommandType::open_record(req)` / `CommandType::OpenRecord(req)`**:
  partially typed open record requiring specific fields (`req`) plus any
  boundary-valid extra fields.
- **`CommandType::Any`**: parameter-position only; accepts any serializable
  runtime value, including `char` (and containers of `char`) and unresolved
  polymorphic empty values (`nil`, `'()`, `{}`, `#{}`), while still rejecting
  functions, `io` handles, and `pipe` handles. Useful for inspection, logging,
  or test-runner commands.

Open-record command rules:

- **Parameter position only**: `CommandType::OpenRecord` anywhere in a command
  or pipe-source return type (including nested in `List`, `Option`, `Tuple`,
  `Map`, or `Record`) is rejected at compile/declare time with a `Diagnostic`.
  Placing `BoundaryType::OpenRecord` inside `CommandType::Scalar` or
  `CommandType::Option` is also rejected.
- **Strict static field checking**: every field passed to an open-record
  command parameter must have a concrete boundary-valid type (scalars, `unit`,
  nominal `defdata` enums, options, lists, maps, sets, tuples, or nested
  records). Closures, pipes, IO handles, empty records, and unresolved
  polymorphic values (such as bare `nil` or `'()` without a concrete type) are
  rejected.
- **Durability**: open-record command arguments round-trip unchanged through
  `Journal` and `IoCache` serialization.

```rust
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
```

## Fire-and-forget commands (`unit`)

Side-effect-only host commands can return `CommandType::unit()` (a helper for
`CommandType::Scalar(BoundaryType::Unit)`), so direct-style `^(io unit)` and
`^(io _)` functions and `io/do` workflows can end with `(! (log/info ...))` and
return `(io unit)` without returning dummy `int` or `text` values:

```rust
use klisp::{
    declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, IoCache, Journal,
    StepResult, Value, DEFAULT_FUEL,
};
use std::collections::BTreeMap;
use std::sync::Arc;

let dialect = Dialect::new().command(CommandSig::new(
    "audit/write",
    vec![
        CommandType::Scalar(BoundaryType::Text),
        CommandType::any_record(),
    ],
    CommandType::unit(),
));

let on_signup = declare_with(
    &dialect,
    "on_signup",
    r#"(fn ^(io unit) [^(open {:email text}) ev]
         (! (audit/write "signup" {:email (:email ev) :ok true})))"#,
)
.expect("valid open-record unit IO function");

assert_eq!(
    on_signup.signature().to_string(),
    "({:email text, ...}) -> (io unit)"
);

let args = [Value::record(BTreeMap::from([
    (Arc::from("email"), Value::text("ada@example.test")),
    (Arc::from("source"), Value::text("web")),
]))];
let mut journal = Journal::new();
let mut cache = IoCache::new();
let limits = ChainLimits::unbounded(DEFAULT_FUEL);

let step0 = on_signup.step_cached(&args, &journal, &mut cache, &limits);
let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
    panic!("expected audit/write command");
};
assert_eq!(command.name, "audit/write");

journal.push(command.name, command.args, Value::Unit);
let step1 = on_signup.step_cached(&args, &journal, &mut cache, &limits);
assert_eq!(step1.result.unwrap(), StepResult::Done(Value::Unit));
```

## Tagged unions across the IO boundary

Host commands (and `pipe_source` signatures) accept and return nominal `defdata`
enums via `CommandType::enum_type(name, variants)` (a helper for
`CommandType::Scalar(BoundaryType::Enum { .. })`) and `Value::variant`:

- Enum values work directly as command parameters and return values, inside
  containers (`List`, `Option`, `Map`, `Tuple`, `Record`), and as boundary-valid
  extra fields in `CommandType::OpenRecord` / `CommandType::any_record()`.
- `Value::Variant` values in command arguments, host results, and suspended VM
  stacks round-trip unchanged through `Journal`, `IoCache`, and compiled
  artifacts.

```rust
use klisp::{
    declare_module, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, IoCache, Journal,
    StepResult, Value, DEFAULT_FUEL,
};
use std::collections::BTreeMap;

let event_variants = BTreeMap::from([
    ("Pending".to_string(), None),
    ("Deleted".to_string(), Some(BoundaryType::Int)),
]);
let outcome_variants = BTreeMap::from([
    ("Ok".to_string(), None),
    ("Err".to_string(), Some(BoundaryType::Text)),
]);

let dialect = Dialect::new()
    .command(CommandSig::new(
        "events/dispatch",
        vec![CommandType::enum_type("Event", event_variants)],
        CommandType::enum_type("Outcome", outcome_variants),
    ))
    .command(CommandSig::new(
        "audit/record",
        vec![CommandType::any_record()],
        CommandType::unit(),
    ));

let module = declare_module(
    &dialect,
    "event_io",
    r#"(defdata Event Pending (Deleted int))
       (defdata Outcome Ok (Err text))
       (def handle (fn ^(io text) [^Event ev]
         (let [_ (! (audit/record {:kind "event" :payload ev}))
               res (! (events/dispatch ev))]
           (match res
             Outcome/Ok "ok"
             (Outcome/Err reason) (str "err:" reason)))))"#,
)
.expect("valid enum IO module");

let handle = module.get("handle").expect("exported handle");
assert_eq!(handle.signature().to_string(), "(Event) -> (io text)");

let args = [Value::variant("Event", "Deleted", Some(Value::Int(9)))];
let mut journal = Journal::new();
let mut cache = IoCache::new();
let limits = ChainLimits::unbounded(DEFAULT_FUEL);

let step0 = handle.step_cached(&args, &journal, &mut cache, &limits);
let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
    panic!("expected audit/record command");
};
journal.push(command.name, command.args, Value::Unit);

let step1 = handle.step_cached(&args, &journal, &mut cache, &limits);
let StepResult::Command { index: 1, command } = step1.result.unwrap() else {
    panic!("expected events/dispatch command");
};
journal.push(
    command.name,
    command.args,
    Value::variant("Outcome", "Ok", None),
);

let restored_journal = Journal::from_text(&journal.to_text()).unwrap();
let mut restored_cache = IoCache::from_text(&cache.to_text()).unwrap();
let step2 = handle.step_cached(&args, &restored_journal, &mut restored_cache, &limits);
assert_eq!(step2.result.unwrap(), StepResult::Done(Value::text("ok")));
```
