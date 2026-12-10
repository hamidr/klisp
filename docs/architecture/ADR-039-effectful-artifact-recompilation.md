---
id: ADR-039
title: Effectful artifact metadata extraction and recompilation helper
status: proposed
date: 2026-12-10
status_date: 2026-12-10
summary: Expose artifact command and pipe-source metadata plus recompile_artifact for upgrading effectful artifacts
depends_on: [ADR-006, ADR-010, ADR-025]
supersedes: []
superseded_by: []
---

# ADR-039: Effectful artifact metadata extraction and recompilation helper

## Context

`CompiledFn::to_artifact_text` serializes the function's macro-free expanded
source, its signature, and the `:commands [...]` and `:pipe_sources [...]`
tables (`src/artifact.rs:94-112`). When a newer `klisp` version bumps the
bytecode format, `CompiledFn::from_artifact_text_with` returns
`ArtifactError::UnsupportedVersion`, and hosts fall back to
`artifact_expanded_text_with` (ADR-010, `src/artifact.rs:1826`) to recompile
the stored expanded source.

## Demand

`artifact_expanded_text_with` returns only the expanded source `String` and
discards the `:commands` and `:pipe_sources` signatures already stored in the
artifact header. Evidence: in `knot-lisp/src/function.rs:345-364`, `recompile`
calls `klisp::declare_with(&Dialect::new()..., name, &expanded)`. While that
succeeds for pure functions, any stored `trigger` artifact calling `db/insert`,
`log/info`, or custom host commands fails to recompile on a bytecode version
upgrade with `unknown symbol` unless the host separately tracks and rebuilds
the exact command dialect for every stored artifact. Left unmet, bytecode
version upgrades silently break stored effectful workflows.

## Objective

Pass condition: `klisp` exposes a version-agnostic artifact metadata reader
(`artifact_fallback_info_with` returning expanded source plus the recorded
`commands` and `pipe_sources` signatures, and `host_pure_fns` if ADR-037
lands) and a `recompile_artifact_with(&dialect, name, text, limits)` helper
that recompiles an older-version artifact using `dialect` (validating that
the dialect supplies every command/pipe-source required by the artifact and
that the recompiled signature matches). This satisfies the Demand by making
version-upgrade fallback work identically for pure and effectful artifacts.

## Decision

1. **Version-agnostic fallback metadata (`ArtifactFallbackInfo`).** Add
   `artifact_fallback_info(text)` and `artifact_fallback_info_with(text,
   limits) -> Result<ArtifactFallbackInfo, ArtifactError>` reading the
   artifact's `:expanded` text along with its `:signature`, `:commands`, and
   `:pipe_sources` tables without decoding bytecode chunks (so it works across
   bytecode format version bumps, just like `artifact_expanded_text_with`).
2. **Recompilation helper.** Add `recompile_artifact_with(dialect, name, text,
   limits) -> Result<CompiledFn, ArtifactRecompileError>` that:
   - extracts `ArtifactFallbackInfo` under `limits`,
   - compiles `:expanded` against `dialect` with `forbid_user_macros(true)` and
     no prelude (since `:expanded` is already macro-free),
   - verifies the recompiled `Signature` matches the stored `:signature`
     (returning a structured mismatch error if a host command's type changed).
3. **Keep `artifact_expanded_text` / `artifact_expanded_text_with`.** Retain
   both existing functions as thin wrappers over `artifact_fallback_info_with`
   for backwards compatibility.
4. **Iterative parsing.** Keep all fallback metadata parsing on the existing
   iterative EDN reader in `src/artifact.rs` within the 64 KiB stack budget.

### Rejected alternatives

- Auto-injecting the artifact's stored `:commands` into an empty `Dialect`
  without host confirmation: allows a tampered or stale artifact to recompile
  with commands the current host no longer supports or whose types changed.
- Requiring hosts to persist command signatures in a separate catalog column:
  duplicates data already present in the artifact text (`src/artifact.rs:94`).

## Consequences

- Hosts upgrading `klisp` across bytecode versions can recompile pure,
  `trigger`/IO, and `pipe_source` artifacts through one code path while
  enforcing that the current host `Dialect` still authorizes every command.
- If a future artifact version changes the header encoding of `:commands` or
  `:pipe_sources`, `artifact_fallback_info_with` must keep reading prior
  header versions (same stability commitment as `artifact_expanded_text`).
- `klisp-capi` can expose `klisp_artifact_recompile` as an additive C symbol
  without breaking existing ABI consumers.

## Measurement plan

- G1 Effectful fallback: unit tests construct a v-stale (bumped/old version
  number) artifact for a function calling `Dialect::command` and
  `Dialect::pipe_source`, verify `from_artifact_text_with` returns
  `UnsupportedVersion`, and verify `recompile_artifact_with` succeeds when
  given the matching `Dialect` and fails when a command is missing or its
  signature changed.
- G2 Backwards compatibility: existing `artifact_expanded_text` tests pass
  unchanged.
- G3 Full gates: `scripts/gates.sh` passes, including
  `scripts/callgraph-gate.sh`.

## Open questions

- Should `recompile_artifact_with` reject an artifact whose recompiled
  signature differs from the stored `:signature` by default, or return both
  `(CompiledFn, SignatureChanged)` and let the host decide (matching `knot`'s
  `Loaded.recompiled` pattern in `knot-lisp/src/function.rs:21-25`)?
- If `ADR-037` (`Dialect::pure_fn`) is accepted, should `ArtifactFallbackInfo`
  also include `host_pure_fns` from the start?
