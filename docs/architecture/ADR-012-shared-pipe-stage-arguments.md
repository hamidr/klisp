---
id: ADR-012
title: Shared pipe stage arguments for the stage codecs
status: proposed
date: 2026-12-01
status_date: 2026-12-01
summary: PipeStage owns its argument list and its decoding, so journal and artifact codecs match three argument kinds
depends_on: [ADR-009, ADR-011]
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
decoded: replay compares the encoded arguments. The two writers already
disagree on one stage: the journal writes `["enumerate" nil]` and artifacts
write `["enumerate"]`.

ADR-011 already breaks journals that hold a pipe, and that break is not
released yet: v0.1.0 predates every ADR-011 commit. Nothing outside the code
drives this change. It was raised twice in ADR-011 reviews, and the
maintainer chose to build it.

## Decision

1. **Encoding reads one argument list.** `PipeStage::args(&self)` returns
   an iterator of `StageArg<'_>`, either `Func(&Func)`, `Value(&Value)` or
   `Int(i64)`, in encoding order. Both writers write `tag()` and then loop
   over `args()`, matching three argument kinds instead of 16 stages.
   `tag()` is unchanged.
2. **Decoding pulls typed arguments.** `PipeStage::decode(tag, &mut impl
   StageArgReader) -> Result<Option<PipeStage>, E>` holds the only
   tag-to-stage match. It returns `None` for an unknown tag. The reader
   exposes `next_func`, `next_value` and `next_int`, and fails on a missing,
   mistyped or extra argument. The artifact decoder implements the reader
   over its argument nodes.
3. **One enumerate form.** The journal writes `["enumerate"]` without the
   `nil`, the same as artifacts. This rides ADR-011's unreleased journal
   break.
4. **Crate-private.** `StageArg` and `StageArgReader` are `pub(crate)`. The
   klisp-lazyflow bridge lowers stages but never encodes them.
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
- **A journal-only special case for the enumerate `nil`**: keeps a quirk that
  costs nothing to remove before release.
- **Public `StageArg`**: no host needs it, and making it public would freeze
  the shape.
- **The round-trip test only**: guards the decoder but keeps the four-way
  duplication.
- **Do nothing**: a stage missing from the decoder stays invisible until
  run time.

## Consequences

- Adding a stage means editing value.rs (the variant, `tag`, `args` and
  `decode`) and the bridge. The codecs change only for a new argument kind.
- A journal that holds an `enumerate` stage and was recorded before this
  change no longer replays. ADR-011's journal break already covers every
  journal that holds a pipe, so no released journal is affected.
- Artifact and snapshot bytes are unchanged.
- The decoder's error messages now come from the reader, so a malformed
  stage may report its first bad argument instead of "invalid pipe_val".

## Measurement plan

- **G1 Round trip.** `cargo test --features pipe
  given_every_pipe_stage_when_encoded_then_it_decodes_to_the_same_stage`
  passes. It covers all 16 variants and checks that the journal form's tag
  and argument count match.
- **G2 No stage matches in the codecs.** `rg -n 'PipeStage::' src/io.rs
  src/artifact.rs` returns no line outside test modules.
- **G3 Artifact bytes unchanged.** The G1 test also compares each variant's
  artifact text with a literal captured from the current writer before the
  refactor. Every literal still matches after it.
- **G4 Suite.** `cargo test --all-features`,
  `cargo test --manifest-path klisp-lazyflow/Cargo.toml` and strict clippy
  over all features and targets (warnings denied) pass.

## Open questions

- `PipeHead` has the same four-way spread over its eight variants, across
  both writers and the decoder. Should it follow this pattern here, or wait
  for its own case?
- `StageArgReader`'s error type: should the reader be generic over `E`, or
  fixed to `ArtifactError`, given that the artifact decoder is its only
  implementer?
