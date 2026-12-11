---
id: ADR-045
title: Compile-time literal-specialized host command signatures
status: proposed
date: 2026-12-11
status_date: 2026-12-11
summary: Allow Dialect host commands to resolve per-call-site CommandSig from compile-time literal arguments
depends_on: [ADR-006, ADR-019, ADR-022, ADR-039]
supersedes: []
superseded_by: []
---

# ADR-045: Compile-time literal-specialized host command signatures

## Context

In `klisp` today, every host IO command registered via `Dialect::command` has a
single static `CommandSig` stored in `Dialect::commands` (`src/lib.rs`). During
typechecking, `src/typer.rs:3919` looks up `self.commands.iter().find(|c|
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

Evidence: `src/typer.rs:3919` resolves only one `CommandSig` per command name,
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
and round-trips through `to_artifact_text` / `from_artifact_text_with` and
`recompile_artifact_with` with capability validation intact. This satisfies the
Demand by giving schema-typed host commands exact static typing without
host-side AST rewriting.

## Decision

1. **Per-call-site resolver API on `Dialect`.** Add `LiteralArg` (`Int`,
   `Float`, `Bool`, `Text`, `Keyword`, `Dynamic`), `SpecializedCall<'a>`
   (`command_name`, `literal_args`, `pos`), `CommandSpecializer`, and
   `Dialect::specialized_command(name, resolver)`.
2. **Typer integration.** After macro expansion and lowering, when `typer.rs`
   checks a call to a registered specialized command, it extracts `LiteralArg`
   for each argument expression, invokes the resolver, maps `Err(msg)` to a
   `Diagnostic` at `call.pos`, validates the returned `CommandSig` with the
   same rules as `Dialect::command`, and unifies the call arguments and return
   type (adding the `io` effect).
3. **Unchanged runtime dispatch.** Runtime `Command` emission still emits
   `name` and evaluated `Vec<Value>` arguments, so host executors do not need
   synthetic mangled command names.
4. **Artifact persistence and fallback recompilation.** Record specialized
   command usage in artifacts (bumping `ARTIFACT_VERSION` from `3` if the
   on-disk format changes) and expose it on `ArtifactFallbackInfo` so
   `recompile_artifact_with` validates capabilities and re-invokes the
   dialect's specializer during fallback recompilation.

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

## Consequences

- Multiple calls to the same command name with different literal arguments
  (e.g., `(tx/get "person" ...)` and `(tx/get "order" ...)`) unify against
  independent concrete record signatures without colliding.
- A `Dialect` with specialized commands requires the host to register the
  specializer again when calling `recompile_artifact_with`, matching how
  `Dialect::command` capabilities are supplied today.
- If `ARTIFACT_VERSION` is bumped to `4`, older artifacts fall back through
  `recompile_artifact_with` automatically.

## Measurement plan

- G1 Multi-site specialization: unit tests verify two calls to the same
  specialized command with different literal arguments unify against distinct
  closed record signatures, and a non-literal argument delivers
  `LiteralArg::Dynamic` so resolver errors report at the exact call-site `Pos`.
- G2 Validation and runtime dispatch: tests verify invalid returned
  `CommandSig` (e.g., `Any` in return position) is rejected, and runtime
  execution emits the original command name with evaluated arguments.
- G3 Artifact and recompile round-trip: tests verify `to_artifact_text` /
  `from_artifact_text_with` and `recompile_artifact_with` preserve specialized
  command capability checks and reject missing or mismatched specializers.
- G4 Full gates: `cargo test --all-features`, `cargo test --no-default-features`,
  clippy, fmt, and `scripts/callgraph-gate.sh` pass with zero new cycles.

## Open questions

- Should specialized commands be limited to IO commands (`Dialect::specialized_command`)
  first, or also cover `pipe_source` and `pure_fn` in the same change?
- Should artifacts serialize each resolved `(command_name, literal_args_key,
  CommandSig)` entry (bumping `ARTIFACT_VERSION` to `4`) or only the
  specialized command names and rely on re-running the specializer on
  `recompile_artifact_with`?
