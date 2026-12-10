---
id: ADR-039
title: Effectful artifact metadata extraction and recompilation helper
status: implementing
date: 2026-12-10
status_date: 2026-12-10
summary: Expose artifact command and pipe-source metadata plus recompile_artifact for upgrading effectful artifacts
depends_on: [ADR-006, ADR-010, ADR-025, ADR-037]
supersedes: []
superseded_by: []
---

# ADR-039: Effectful artifact metadata extraction and recompilation helper

## Context

`CompiledFn::to_artifact_text` serializes the function's macro-free expanded
source, its signature, and the `:commands [...]`, `:pipe_sources [...]`, and
`:host_pure_fns [...]` tables (`src/artifact.rs:94-123`). When a newer `klisp`
version bumps the bytecode format, `CompiledFn::from_artifact_text_with`
returns `ArtifactError::UnsupportedVersion`, and hosts fall back to
`artifact_expanded_text_with` (ADR-010, `src/artifact.rs:1851`) to recompile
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
`signature`, `commands`, `pipe_sources`, and `host_pure_fns` signatures) and a
`recompile_artifact_with(&dialect, name, text, limits)` helper that recompiles
an older-version artifact using `dialect` (validating that the dialect supplies
every command, pipe source, and pure host function required by the artifact and
checking the recompiled signature). This satisfies the Demand by making
version-upgrade fallback work identically for pure, effectful, and
pure-host-function artifacts.

## Decision

1. **Version-agnostic fallback metadata (`ArtifactFallbackInfo`).** Add
   `artifact_fallback_info(text)` and `artifact_fallback_info_with(text,
   limits) -> Result<ArtifactFallbackInfo, ArtifactError>` reading the
   artifact's `:expanded` text along with its `:signature`, `:commands`,
   `:pipe_sources`, and `:host_pure_fns` tables without decoding bytecode
   chunks (so it works across bytecode format version bumps, just like
   `artifact_expanded_text_with`).
2. **Recompilation helper.** Add `recompile_artifact_with(dialect, name, text,
   limits) -> Result<CompiledFn, ArtifactRecompileError>` (plus convenience
   `recompile_artifact(dialect, name, text)`) that:
   - extracts `ArtifactFallbackInfo` under `limits`,
   - checks up front that `dialect` provides every recorded command, pipe
     source, and pure host function with a matching `CommandSig` (returning a
     structured `ArtifactRecompileError` if any is missing or changed),
   - compiles `:expanded` against a clone of `dialect` with preludes stripped,
     `forbid_user_macros(true)`, and `limits` applied (so a prelude edit since
     declaration cannot alter `:expanded`),
   - verifies the recompiled `Signature` matches the stored `:signature`,
     returning `ArtifactRecompileError::SignatureMismatch { stored,
     recompiled }` on mismatch (fail-closed; hosts that intentionally accept
     signature changes can compose `artifact_fallback_info_with` and
     `declare_with` directly).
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
- Returning `Ok(RecompiledArtifact { compiled, signature_changed })` instead of
  failing closed on signature mismatch: lets callers accidentally execute a
  function whose signature drifted across an upgrade, whereas permissive hosts
  can already compose `artifact_fallback_info_with` + `declare_with`.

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

## Tasks

- [ ] T1 Add `ArtifactFallbackInfo`, `artifact_fallback_info` / `artifact_fallback_info_with`, `ArtifactRecompileError`, and `recompile_artifact` / `recompile_artifact_with` in `src/artifact.rs` (re-exported in `src/lib.rs`), validating dialect `commands`/`pipe_sources`/`host_pure_fns` up front, stripping preludes before recompiling `:expanded`, failing closed on `SignatureMismatch`, and keeping `artifact_expanded_text*` as wrappers, with unit tests
- [ ] T2 Document `ArtifactFallbackInfo`, `artifact_fallback_info*`, `ArtifactRecompileError`, and `recompile_artifact*` in `docs/guide/rust-api.md` with runnable doc-tests (after: T1)
- [ ] G1 Run artifact fallback tests verifying stale-version artifacts using `Dialect::command`, `Dialect::pipe_source`, and `Dialect::pure_fn` fail `from_artifact_text_with` with `UnsupportedVersion`, succeed under `recompile_artifact_with`, and fail cleanly on missing/mismatched capabilities or signature drift (after: T2)
- [ ] G2 Run existing `artifact_expanded_text` tests verifying backwards compatibility (after: T2)
- [ ] G3 Run full tests (`--all-features` and `--no-default-features`), doc-tests, clippy (`-D warnings` both matrices), rustfmt on touched files, and `scripts/callgraph-gate.sh` confirming zero new cycles or indirect calls from ADR-039 (after: T2)
