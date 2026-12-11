---
id: ADR-045
title: Compile-time literal-specialized host command signatures
status: implementing
date: 2026-12-11
status_date: 2026-12-11
summary: Allow Dialect host commands to resolve per-call-site CommandSig from compile-time literal arguments
depends_on: [ADR-006, ADR-019, ADR-022, ADR-039, ADR-047]
supersedes: []
superseded_by: []
---

# ADR-045: Compile-time literal-specialized host command signatures

## Context

In `klisp` today, every host IO command registered via `Dialect::command` has a
single static `CommandSig` stored in `Dialect::commands` (`src/lib.rs`). During
typechecking, `src/typer.rs:4084` looks up `self.commands.iter().find(|c|
c.name == name_str)` and unifies every call site of `name_str` against that one
signature. Artifacts (`src/artifact.rs`) record `:commands` as a flat list of
one `CommandSig` per command name.

## Demand

Hosts embedding schema-typed transactional DSLs (such as Knot) expose
host commands whose payload and return types depend on a compile-time literal
argument, such as a predicate, table, or query name:

```clojure
(tx/get "person" {:id 42})
(tx/insert "person" {:id 42 :name "Ada"})
(tx/query "out(x) :- person(x, $y)." {:y 1})
```

Evidence: `src/typer.rs:4084` resolves only one `CommandSig` per command name,
forcing such hosts either to widen all command types to
`CommandType::any_record()` (losing compile-time field checking and return-type
inference) or to maintain a fragile host-side AST rewrite pass between
`defsyntax` expansion and typechecking. Left unmet, schema-typed host commands
cannot be statically checked without duplicating `klisp` parsing and expansion.

## Objective

Pass condition: `Dialect::specialized_command` lets a host register a
compile-time resolver `Fn(&SpecializedCall<'_>) -> Result<CommandSig, String>`
that runs per call site during typechecking, receives `LiteralArg` values (or
`LiteralArg::Dynamic` for non-literals), validates and unifies the returned
`CommandSig` at that call site, leaves runtime `Command` dispatch unchanged,
and round-trips through `to_artifact_text` / `from_artifact_text_with_dialect`
and `recompile_artifact_with` with capability validation intact. This satisfies
the Demand by giving schema-typed host commands exact static typing without
host-side AST rewriting.

## Decision

1. **Per-call-site IO command resolver API on `Dialect`.** Scope ADR-045 to IO
   commands via `Dialect::specialized_command(name, resolver)` (and
   `Dialect::specialized_command_names()`). Define:
   - `#[non_exhaustive] pub enum LiteralArg { Int(i64), Float(f64), Bool(bool),
     Text(String), Dynamic }` (in `klisp`, bare `:keyword` in expression
     position lowers to a record-accessor lambda rather than a scalar value, so
     it arrives as `LiteralArg::Dynamic`).
   - `pub struct SpecializedCall<'a> { pub command_name: &'a str, pub
     literal_args: &'a [LiteralArg], pub pos: Pos }`.
   - `pub type CommandSpecializer = dyn Fn(&SpecializedCall<'_>) ->
     Result<CommandSig, String> + Send + Sync`.
   - Exclude registered specialized command names from `free_symbols` and report
     them as reserved in `Dialect::is_reserved_name`.
2. **Direct-call typer integration.** After macro expansion and lowering, when
   `typer.rs` (`enter_call`) checks a direct call `(name arg1 ...)` where `name`
   is an unshadowed specialized command:
   - Extract `LiteralArg` for each argument expression (`Int`, `Float`, `Bool`,
     `Text`, else `Dynamic`).
   - Invoke the resolver; map `Err(msg)` to a `Diagnostic` at `call.pos` with
     `DiagnosticKind::Host`.
   - Validate the returned `CommandSig` with `validate_command_sigs` (same rules
     as `Dialect::command`: open records/`Any` allowed in params, forbidden in
     return).
   - Unify the call arguments and return type against the resolved `CommandSig`
     and attach the `io` effect.
   - Referencing a specialized command outside a direct call (first-class value
     or `partial`) is rejected at compile time with `DiagnosticKind::Type`,
     matching `partial`.
3. **Unchanged runtime dispatch.** `bytecode.rs` adds specialized command names
   to `cmd_names` so calls emit the existing `Op::LoadCommand(name)` opcode.
   Runtime `Command` emission still emits `name` and evaluated `Vec<Value>`
   arguments.
4. **Backwards-compatible artifact persistence and fallback recompilation.**
   - Store used specialized command names in an optional `:specialized_commands`
     list in `ARTIFACT_VERSION = 3` artifacts (omitted when empty, preserving
     full compatibility with existing v3 artifacts, matching `:host_pure_fns`
     and `:meta`).
   - Expose `pub specialized_commands: Vec<String>` on `ArtifactFallbackInfo`.
   - Require `from_artifact_text_with_dialect` (and
     `from_artifact_text_with_dialect_and_limits`) when `:specialized_commands`
     is non-empty, verifying that `dialect` registers every named specialized
     command (failing with `ArtifactError::InvalidFormat` on `from_artifact_text`
     or missing specializer).
   - In `recompile_artifact_with`, validate that `dialect` registers every name
     in `info.specialized_commands` (returning
     `ArtifactRecompileError::MissingCapability { kind: "specialized command",
     name }` if missing) and re-run the specializer while compiling `:expanded`
     under the existing fail-closed signature check.

### Rejected alternatives

- Host-side pre-typing AST rewrite pass (mangling `(tx/get "person" ...)` to
  `(tx/get__person ...)`): requires duplicating macro expansion or hooking
  between `defsyntax` and typing, leaks mangled names into diagnostics and
  runtime dispatch.
- Full dependent or type-level string-indexed command signatures in `klisp`'s
  type system: high complexity in `typer.rs` and `signature.rs` for a problem
  whose schema lives in the host, not in `klisp` source.
- Degrading commands to `CommandType::any_record()` with runtime validation:
  loses compile-time field checking and return-type inference for callers.
- Including `pipe_source` and `pure_fn` specialization in the same ADR: they
  have distinct runtime dispatch tables and no current host demand; they can be
  added independently later.
- Serializing per-call-site `(command_name, literal_args_key, CommandSig)` and
  bumping `ARTIFACT_VERSION` to `4`: breaks existing v3 artifacts unnecessarily
  and duplicates capability validation that re-running the specializer on
  `recompile_artifact_with` already guarantees.

## Consequences

- Multiple calls to the same command name with different literal arguments
  (e.g., `(tx/get "person" ...)` and `(tx/get "order" ...)`) unify against
  independent concrete record signatures without colliding.
- A `Dialect` with specialized commands requires the host to register the
  specializer again when calling `from_artifact_text_with_dialect` or
  `recompile_artifact_with`, matching `Dialect::pure_fn`.
- Existing `ARTIFACT_VERSION = 3` artifacts remain 100% compatible.

## Measurement plan

- G1 Multi-site specialization: unit tests verify two calls to the same
  specialized command with different literal arguments unify against distinct
  closed record signatures, a non-literal argument delivers
  `LiteralArg::Dynamic` so resolver errors report `DiagnosticKind::Host` at the
  exact call-site `Pos`, and first-class value references are rejected.
- G2 Validation and runtime dispatch: tests verify invalid returned
  `CommandSig` (e.g., `Any` in return position) is rejected, runtime execution
  emits the original command name with evaluated arguments, and
  `is_reserved_name` / `free_symbols` recognize specialized commands.
- G3 Artifact and recompile round-trip: tests verify `to_artifact_text` /
  `from_artifact_text_with_dialect` and `recompile_artifact_with` preserve
  specialized command capability checks, omit `:specialized_commands` when
  empty, and reject missing specializers.
- G4 Full gates: `cargo test --all-features`, `cargo test --no-default-features`,
  clippy, fmt, `klisp-lazyflow` tests, and `klisp-capi` tests pass with zero
  new callgraph cycles.

## Tasks

- [x] T1 Add `LiteralArg`, `SpecializedCall`, `CommandSpecializer`, and `Dialect::specialized_command` (plus `is_reserved_name` and `free_symbols` integration)
- [ ] T2 Integrate specialized command call-site resolution, validation, and bytecode emission in `typer.rs`, `bytecode.rs`, `lib.rs`, and `module.rs` with unit tests (after: T1)
- [ ] T3 Add optional `:specialized_commands` artifact serialization, `ArtifactFallbackInfo` field, and capability validation in `from_artifact_text_with_dialect` and `recompile_artifact_with` with unit tests (after: T2)
- [ ] T4 Update `docs/guide/rust-api.md` for `Dialect::specialized_command` and artifact capability validation (after: T3)
- [ ] G1 Verify multi-site specialization, `LiteralArg::Dynamic`, `DiagnosticKind::Host`, and direct-call-only tests pass (after: T2)
- [ ] G2 Verify `CommandSig` validation, runtime `Command` dispatch, `is_reserved_name`, and `free_symbols` tests pass (after: T2)
- [ ] G3 Verify artifact round-trip and `recompile_artifact_with` capability tests pass (after: T3)
- [ ] G4 Verify full test suites (`--all-features`, `--no-default-features`, `klisp-lazyflow`, `klisp-capi`), clippy, and fmt pass (after: T4)
