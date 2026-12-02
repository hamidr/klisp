---
id: ADR-012
title: Shared pipe stage arguments for the stage codecs
status: implementing
date: 2026-12-01
status_date: 2026-12-02
summary: PipeStage owns its argument list and its decoding, so journal and artifact codecs match three argument kinds
depends_on: [ADR-006, ADR-009, ADR-011]
supersedes: []
superseded_by: []
---

# ADR-012: Shared pipe stage arguments for the stage codecs

## Context

Each of the 16 `PipeStage` variants is spelled out in four places:

- `PipeStage::tag` (src/value.rs) names the stage.
- `encode_journal_stage_args` (src/io.rs) writes its arguments as journal
  `Value`s.
- `write_pipe_stage_args` (src/artifact.rs) writes them as artifact text,
  which `IoCache` snapshots also use.
- `decode_pipe_stage` (src/artifact.rs) parses a tag and argument nodes back
  into a stage.

The compiler guards the first three, which are exhaustive matches. The
decoder is a string match with a `_ =>` fallback, so a stage missing there
fails only at run time, with "invalid pipe_val". Journal pipes are never
decoded into a `PipeVal`: `Journal::from_text` reads them as plain tuples
(src/journal.rs:252), and replay compares the encoded arguments. The two
writers differ on one stage: the journal writes `("enumerate" nil)` and
artifacts write `["enumerate"]`. The `nil` is padding, not a quirk: a journal
tuple needs at least two elements (src/edn_codec.rs:67), and `empty` is
padded the same way.

ADR-011 already breaks journals that hold a pipe, and that break is not
released yet: v0.1.0 predates every ADR-011 commit. Nothing outside the code
drives this change. It was raised twice in ADR-011 reviews, and the
maintainer chose to build it.

## Decision

1. **Encoding reads one argument list.** `PipeStage::args(&self)` returns
   the stage's `StageArg<'_>` values, each `Func(&Func)`, `Value(&Value)` or
   `Int(i64)`, in encoding order. No stage takes more than two, so the
   list is a fixed-size inline value and building it allocates nothing,
   where the journal writer allocates a `Vec` per stage today. Both writers
   write `tag()` and then loop over `args()`, matching three argument
   kinds instead of 16 stages. `tag()` is unchanged.
2. **Decoding pulls typed arguments.** `PipeStage::decode<R:
   StageArgReader>(tag, &mut R) -> Result<Option<PipeStage>, R::Error>`
   holds the only tag-to-stage match. It returns `Ok(None)` for an unknown
   tag without pulling. The reader exposes `next_func`, `next_value`,
   `next_int` and `finish`, with an associated `Error` type. Each `next_*`
   fails on a missing or mistyped argument, and `decode` calls `finish`
   after building the stage, which fails when arguments are left. The check
   lives in `decode`, so no reader can skip it. The artifact decoder
   implements the reader over its argument nodes, with `ArtifactError`.
   Dispatch is static, so the reader costs no virtual calls.
3. **Journal padding by arity.** The journal writer appends one `nil` when
   a stage's `args()` is empty, so journal bytes stay identical and the
   writer names no stage.
4. **Crate-private.** `StageArg` and `StageArgReader` are `pub(crate)`. The
   klisp-lazyflow bridge reaches the journal writer only through
   `PipeTerminal::to_journal_command` (klisp-lazyflow/src/lib.rs:386) and
   never matches stage arguments itself.
5. **A guard test first.** One test builds every `PipeStage` variant,
   encodes it with the artifact writer, decodes it back to an equal stage,
   and checks that the journal form carries the same tag and argument count.
   It is written before the refactor.

This replaces `encode_journal_stage_args`, `write_pipe_stage_args` and the
body of `decode_pipe_stage`, with no fallback kept.

### Rejected alternatives

- **An `arg_kinds(tag)` table plus `from_args(tag, Vec<OwnedArg>)`**: two
  tag matches and an owned argument enum instead of one match.
- **Merging `tag()` into `args()`**: saves one match, but every caller then
  destructures a pair.
- **Dropping the enumerate `nil`**: `Journal::from_text` rejects a
  one-element tuple, so a journal holding `enumerate` could not be loaded.
- **Journal stages as lists**: changes every stage's journal form, which
  hosts see through the public `to_journal_command`.
- **Relaxing the two-element tuple rule**: changes the klisp data rule that
  lowering, journals and artifacts share, for one stage.
- **Fixing the reader's error to `ArtifactError`**: makes value.rs depend
  on the artifact module for a type only one implementer uses.
- **The caller checks for leftover arguments**: every reader would have to
  remember the check, so `decode` calls `finish` instead.
- **An `args()` that returns a `Vec` or a boxed iterator**: allocates per
  stage on a path that encodes 10,000-stage pipes.
- **Covering `PipeHead` too**: `Merge` and `Zip` carry nested pipes, so a
  generic reader would recurse and spread ADR-011's decode depth check
  (`decode_top_pipe_val`) across the reader. Heads keep their own writers
  and decoder, which own that recursion.
- **Public `StageArg`**: no host needs it, and making it public would freeze
  the shape.
- **The round-trip test only**: guards the decoder but keeps the four-way
  duplication.
- **Do nothing**: a stage missing from the decoder stays invisible until
  run time.

## Consequences

- Adding a stage means editing value.rs (the variant, `tag`, `args` and
  `decode`), its builtin in src/builtins.rs, and the bridge. The codecs
  change only for a new argument kind.
- Journal, artifact and snapshot bytes are unchanged.
- The decoder's error messages now come from the reader, so a malformed
  stage may report its first bad argument instead of "invalid pipe_val".

## Measurement plan

- **G1 Round trip.** `cargo test --features pipe
  given_every_pipe_stage_when_encoded_then_it_decodes_to_the_same_stage`
  passes. It covers all 16 variants and checks that the journal form's tag
  and argument count match.
- **G2 No stage matches in the codecs.** `rg -n 'PipeStage::[A-Z]' src/io.rs
  src/artifact.rs` returns no line. Tests live in separate `*_tests.rs`
  modules, and the remaining `PipeStage::decode` call does not match.
- **G3 Bytes unchanged.** The G1 test also compares each variant's
  artifact text and journal text with literals captured from the current
  writers before the refactor. Every literal still matches after it.
- **G4 Suite.** `cargo test --all-features`,
  `cargo test --manifest-path klisp-lazyflow/Cargo.toml` and strict clippy
  over all features and targets (warnings denied) pass.

## Tasks

- [x] T1 Write the guard test `given_every_pipe_stage_when_encoded_then_it_decodes_to_the_same_stage`: all 16 `PipeStage` variants round-trip through the artifact writer and decoder, the journal form carries the same tag and argument count, and each variant's artifact and journal text equals a literal captured from the current writers (`src/*_tests.rs`)
- [x] T2 Add `StageArg` and `PipeStage::args()` (fixed-size, allocation-free); the journal and artifact writers write `tag()` then loop over `args()`, the journal padding one `nil` when `args()` is empty; delete `encode_journal_stage_args` and `write_pipe_stage_args` (`src/value.rs`, `src/io.rs`, `src/artifact.rs`) (after: T1)
- [ ] T3 Add `StageArgReader` and `PipeStage::decode` holding the only tag-to-stage match, calling `finish` after building the stage; the artifact decoder implements the reader over its argument nodes and `decode_pipe_stage` delegates to it (`src/value.rs`, `src/artifact.rs`) (after: T1)
- [ ] G1 Run `cargo test --features pipe given_every_pipe_stage_when_encoded_then_it_decodes_to_the_same_stage` and verify it passes for all 16 variants (after: T2, T3)
- [ ] G2 Run `rg -n 'PipeStage::[A-Z]' src/io.rs src/artifact.rs` and verify it returns no line (after: T2, T3)
- [ ] G3 Verify the G1 test's artifact and journal literals, captured before T2, still match after T2 and T3 (after: G1)
- [ ] G4 Run `cargo test --all-features`, `cargo test --manifest-path klisp-lazyflow/Cargo.toml` and strict clippy over all features and targets with warnings denied, and verify they pass (after: T1, T2, T3, G1, G2, G3)
