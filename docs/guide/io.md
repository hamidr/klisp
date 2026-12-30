# Host-Controlled IO

Included in core `klisp`.

In klisp, scripts never perform ambient IO. Calling a registered host command
introduces the `io` effect into the function's effect row and suspends the VM
so the Rust host can drive execution step by step, execute commands, and persist
both the replay `Journal` and VM continuation `IoCache` snapshots across
restarts.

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
    r#"(fn [url]
         (= (post url "hi") 200))"#,
)
.expect("valid IO function");

assert_eq!(notify.signature().to_string(), "(text) -> bool ! {io}");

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

## Direct-style IO, effect rows, and failure recovery

- **Direct style and inferred effect rows**: Calling any registered host command
  introduces the `io` effect, suspends the VM, captures the call frames and
  operand stack in `IoCache`, and resumes when the host records the command
  outcome in the `Journal`. Effect rows are inferred automatically without
  annotations: pure functions display without a row, `io` and `fail` display as
  `! {io, fail Err}` (with distinct failure types sorted canonically by type
  name), and row-polymorphic higher-order functions display open rows such as
  `! {io | e}`. Return type annotations (`^unit`, `^(option text)`) check the
  returned value directly; use `defsig` in modules to declare explicit effect
  contracts.
- **Failures and cleanup**: `(fail expr)` raises any boundary-typed failure
  value (`defdata` tagged unions or `text`); `(recover expr pat body ...)`
  handles matching failures (including failed host commands recorded in the
  `Journal` via `Journal::push_failed`) and removes
  exhaustively handled failure types from the effect row; `(finally expr
  cleanup)` runs `cleanup` on normal return, `fail`, and `(? nil)` (never on
  runtime errors), discards `cleanup`'s result, and preserves `expr`'s value or
  failure.
- **Escaped failures**: An unhandled failure reaches the host as
  `CallError::Failed(Value)`.
- **Prelude sugar**: With `macros` enabled and `STANDARD_PRELUDE` loaded, `do`
  sequences expressions, `or-fail` bridges `option` into `fail`, and `try-opt`
  bridges a single-`fail` expression into `option` (usable with `(? ...)`).

```rust
use klisp::{
    declare_module, BoundaryType, CallError, ChainLimits, CommandSig, CommandType, Dialect,
    IoCache, Journal, StepResult, Value, DEFAULT_FUEL,
};

let dialect = Dialect::new()
    .with_standard_prelude()
    .command(CommandSig::new(
        "lookup",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::Option(BoundaryType::Text),
    ))
    .command(CommandSig::new(
        "audit/log",
        vec![CommandType::Scalar(BoundaryType::Text)],
        CommandType::unit(),
    ));

let module = declare_module(
    &dialect,
    "fetch",
    r#"(defdata FetchErr Missing)
       (defn load_strict [key]
         (finally
           (-> (lookup key) (or-fail FetchErr/Missing))
           (audit/log key)))
       (defn load_or_default [key fallback]
         (recover (load_strict key)
           FetchErr/Missing fallback))"#,
)
.expect("valid effectful IO module");

let strict = module.get("load_strict").unwrap();
assert_eq!(
    strict.signature().to_string(),
    "(text) -> text ! {io, fail FetchErr}"
);
assert!(strict.signature().effects.io);
assert_eq!(strict.signature().effects.fails.len(), 1);

let safe = module.get("load_or_default").unwrap();
assert_eq!(safe.signature().to_string(), "(text, text) -> text ! {io}");

// Drive load_strict when lookup returns nil: cleanup runs, then FetchErr/Missing escapes.
let args = [Value::text("k1")];
let mut journal = Journal::new();
let mut cache = IoCache::new();
let limits = ChainLimits::unbounded(DEFAULT_FUEL);

let step0 = strict.step_cached(&args, &journal, &mut cache, &limits);
let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
    panic!("expected lookup");
};
journal.push(command.name, command.args, Value::nil());

let step1 = strict.step_cached(&args, &journal, &mut cache, &limits);
let StepResult::Command { index: 1, command } = step1.result.unwrap() else {
    panic!("expected audit/log cleanup");
};
assert_eq!(command.name, "audit/log");
journal.push(command.name, command.args, Value::Unit);

let step2 = strict.step_cached(&args, &journal, &mut cache, &limits);
assert_eq!(
    step2.result,
    Err(CallError::Failed(Value::variant("FetchErr", "Missing", None)))
);
```

## Host-defined IO capability tags

Hosts can tag commands with domain capability names (such as `"db/read"`,
`"db/write"`, or `"net"`) via `CommandSig::with_io_capability` /
`with_io_capabilities` (and declare standalone capability names via
`Dialect::io_capability`):

- Untagged commands and pipe terminals (`pipe/collect`, `pipe/fold`, etc.)
  default fail-closed to untagged `io` (`Effects.io_untagged == true`).
- Tagged commands populate `Effects.io_caps` (`BTreeSet<String>`); calling both
  a tagged command and an untagged command keeps `io_untagged == true`.
- `Effects.io` remains `true` whenever `io_untagged || !io_caps.is_empty()`.
- `defsig` enforces capability subsets (`! #{db/read}` accepts pure code and
  `db/read` commands, rejecting `db/write`, untagged `io`, and unknown effect
  names; `! #{io}` accepts any IO).
- `SignatureContract` enforces fail-closed allowlists via
  `IoPolicy::AllowedCapabilities(BTreeSet<String>)`, allowing pure functions
  and IO functions where `!io_untagged && io_caps.is_subset(allowed)`.
- `Dialect::specialized_command` (ADR-045) can assign distinct capability tags
  per call site (for example, `"db/read"` for `SELECT` and `"db/write"` for
  `DELETE`).

## Named host effects (`Dialect::effect`) and scoped `with` handlers

Hosts can group a capability tag and its operations into one named interface
via `Dialect::effect("db/read", |e| e.op(...).specialized_op(...))`:

- `Dialect::effect` automatically registers the effect name in
  `Dialect::io_capabilities` and attaches it to every operation registered with
  `EffectBuilder::op` or `EffectBuilder::specialized_op` (preserving any extra
  capabilities already on the operation).
- Operations keep their direct registered names (such as `db/fetch` or `fetch`)
  matching `CommandSig::name`, `StepResult`, and `Journal` 1-to-1.

Inside klisp code, `(with [op fn-expr ...] body...)` installs scoped, one-shot,
tail-resumptive handlers for host operations (with an implicit `do` in
`body...`):

- **Per-op discharge and pure mocking**: each bound `op` is discharged from
  `body`'s synchronous effect row, and a capability `E` leaves the row once no
  unhandled op of `E` remains. A fully handled `with` expression types as pure
  and runs directly through `CompiledFn::call` without host stepping. Across
  opaque boundaries (`defsig` `! #{E}` or `Linker` extern `Signature`s), `E`
  fails closed and requires covering all ops of `E` to discharge.
- **Partial host fallback and `IoCache` durability**: operations not bound by
  an enclosing `with` frame continue stepping to the Rust host via `StepResult`
  unchanged, and active `with` handler frames are preserved inside `IoCache`
  snapshots across host yields.
- **Specialized ops (ADR-045)**: a `with` handler closure for a
  `specialized_op` / `specialized_command` unifies against every resolved call
  site of that op inside `body` at compile time, rejecting heterogeneous
  schemas or opaque extern callees statically.
- **Unwinding and escape safety**: `fail` remains handled by `recover` /
  `or-fail` / `try-opt`; when `body` or a handler closure raises `fail` or a
  runtime error, the VM pops active `with` frames cleanly as it unwinds through
  `recover` and `finally`. Any effects performed by handler closures propagate
  outward, and returned closures or `lazy` thunks retain their own effect rows
  so effects cannot escape the `with` scope.

```rust
use klisp::{
    declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, IoCache, Journal,
    Limits, StepResult, Value, DEFAULT_FUEL,
};

let dialect = Dialect::new()
    .effect("db/read", |e| {
        e.op(CommandSig::new(
            "db/fetch",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Text),
        ))
    })
    .effect("audit", |e| {
        e.op(CommandSig::new(
            "audit/log",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::unit(),
        ))
    });

// Fully handled `with` types as pure and runs via `call`.
let mocked = declare_with(
    &dialect,
    "mocked",
    r#"(fn [^int id]
         (with [db/fetch (fn [^int _] "alice")]
           (db/fetch id)))"#,
)
.expect("valid pure with handler");
assert!(mocked.signature().effects.is_pure());
assert_eq!(
    mocked
        .call(&[Value::Int(1)], &Limits::unbounded(DEFAULT_FUEL))
        .result
        .unwrap(),
    Value::text("alice")
);

// Partially handled `with` discharges `db/read` while `audit` still steps to the host.
let partial = declare_with(
    &dialect,
    "partial",
    r#"(fn [^int id]
         (with [db/fetch (fn [^int _] "alice")]
           (let [name (db/fetch id)]
             (audit/log name)
             (db/fetch id))))"#,
)
.expect("valid partial with handler");
assert_eq!(partial.signature().to_string(), "(int) -> text ! {audit}");

let args = [Value::Int(1)];
let mut journal = Journal::new();
let mut cache = IoCache::new();
let limits = ChainLimits::unbounded(DEFAULT_FUEL);

let step0 = partial.step_cached(&args, &journal, &mut cache, &limits);
let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
    panic!("expected audit/log");
};
assert_eq!(command.name, "audit/log");
journal.push(command.name, command.args, Value::Unit);

let mut restored_cache = IoCache::from_text(&cache.to_text()).expect("valid cache");
let step1 = partial.step_cached(&args, &journal, &mut restored_cache, &limits);
assert_eq!(step1.result.unwrap(), StepResult::Done(Value::text("alice")));
```

## Stepping modes

`CompiledFn` offers two drivers, both bounded by `ChainLimits`:

- `step(&args, &journal, &limits)`: stateless replay from the journal.
- `step_cached(&args, &journal, &mut cache, &limits)`: resumes directly from
  VM continuation snapshots in `IoCache`, avoiding full replay.

Both `Journal::to_text` and `IoCache::to_text` emit plain, inspectable text.
Hosts storing large snapshots can compress them (for example with gzip or zstd)
at the storage layer.

## Structural records across the IO boundary

Host commands (and `pipe_source` signatures) can accept and return closed
typed records (including empty records `{}`) using `CommandType::record` and
`Value::record`. In parameter positions, commands can also accept open records:

- **`CommandType::any_record()`**: accepts any record (including `{}`) whose
  fields all have concrete boundary-serializable types (useful for generic
  structured write commands such as `(db/insert "audit" {:entity 1 :msg "ok"})`).
- **`CommandType::open_record(req)` / `CommandType::OpenRecord(req)`**:
  partially typed open record requiring specific fields (`req`) plus any
  boundary-valid extra fields.
- **`CommandType::Any`**: parameter-position only; accepts any serializable
  runtime value, including `char` (and containers of `char`), empty records
  `{}`, and unresolved polymorphic empty values (`nil`, `[]`, `(hmap)`, `#{}`),
  while still rejecting functions, `io` handles, and `pipe` handles. Useful for
  inspection, logging, or test-runner commands.

Open-record command rules:

- **Parameter position only**: `CommandType::OpenRecord` anywhere in a command
  or pipe-source return type (including nested in `List`, `Option`, `Tuple`,
  `Map`, or `Record`) is rejected at compile/declare time with a `Diagnostic`.
  Placing `BoundaryType::OpenRecord` inside `CommandType::Scalar` or
  `CommandType::Option` is also rejected.
- **Strict static field checking**: every field passed to an open-record
  command parameter must have a concrete boundary-valid type (scalars, `unit`,
  nominal `defdata` enums, options, lists, maps, sets, tuples, or nested
  records). Closures, pipes, IO handles, and unresolved polymorphic values
  (such as bare `nil` or `[]` without a concrete type) are rejected.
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
    r#"(fn [id]
         (let [{:keys [name age]} (fetch_user id)]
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
`CommandType::Scalar(BoundaryType::Unit)`), so functions and `do` workflows can
end with `(log/info ...)` and return `unit` with the `io` effect without
returning dummy `int` or `text` values:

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
    r#"(fn ^unit [^(open {:email text}) ev]
         (audit/write "signup" {:email (:email ev) :ok true}))"#,
)
.expect("valid open-record unit IO function");

assert_eq!(
    on_signup.signature().to_string(),
    "({:email text, ...}) -> unit ! {io}"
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
       (def handle (fn ^text [^Event ev]
         (let [_ (audit/record {:kind "event" :payload ev})
               res (events/dispatch ev)]
           (match res
             Outcome/Ok "ok"
             (Outcome/Err reason) (str "err:" reason)))))"#,
)
.expect("valid enum IO module");

let handle = module.get("handle").expect("exported handle");
assert_eq!(handle.signature().to_string(), "(Event) -> text ! {io}");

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
