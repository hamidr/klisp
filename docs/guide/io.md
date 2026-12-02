# Host-Controlled IO

Requires the `io` Cargo feature.

In klisp, scripts never perform ambient IO. Functions annotated with `^(io _)`
return inert `(io T)` values describing host commands. The Rust host drives
execution step by step, executes commands, batches independent effects, and can
persist both the replay `Journal` and VM continuation `IoCache` snapshots across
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

- **Direct style (`!` / `io/await`)**: Inside a `^(io _)` function, `!` (an
  alias for `io/await`) suspends the VM at an `(io T)` value, captures the call
  frames and operand stack in `IoCache`, and resumes when the host records the
  command outcome in the `Journal`.
- **Combinators**:
  - `io/done`: lift a pure value into `(io T)`.
  - `io/then`: sequence two IO actions (`(io/then m (fn [x] ...))`).
  - `io/map`: transform the result of an `(io T)`.
  - `io/all`: evaluate a list of `(io T)` actions and collect results; exposes
    independent commands for parallel execution under `step_batch`.
  - `io/both`: evaluate two `(io A)` and `(io B)` actions into `(io [A B])`,
    also batchable via `step_batch`.
  - `io/fail` and `io/catch`: raise and recover from domain errors inside an IO
    workflow, with failure outcomes recorded in the `Journal`.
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

Host commands can accept and return non-empty closed typed records using
`CommandType::record` and `Value::record`:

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
