---
id: ADR-023
title: Specs written in klisp, in clojure.test style, run by a klisp-spec crate
status: implementing
date: 2026-12-05
status_date: 2026-12-05
summary: Language behavior is specified in *.spec.klisp files checked by a Rust runner that hosts can reuse; CI runs every gate
depends_on: [ADR-003, ADR-004, ADR-009, ADR-024]
supersedes: []
superseded_by: []
---

# ADR-023: Specs written in klisp, in clojure.test style, run by a klisp-spec crate

## Context

klisp and klisp-lazyflow have 518 `#[test]` functions, 405 of them named
`given_..._when_..._then_...`; `cargo test --all-features` runs 482 tests
and 9 doctests in about 9 seconds warm, and klisp-lazyflow runs its 32
separately.
Each embeds klisp as a Rust string; `src/io_tests.rs` alone is 5,775
lines, and helpers such as `ok`, `body_error`, `declared` and `refused`
are redefined per file (`src/testkit.rs` only builds AST nodes). Nobody
can read a behavior without reading Rust, host authors have no way to test
their own scripts, and ADR-022 would rewrite most IO tests twice: once to
new syntax inside Rust strings.

There is no CI (no `.github`); every gate in `docs/CONTRIBUTING.md` runs
by hand. Of the Markdown docs, only `README.md` is doctested
(`src/lib.rs:1`); the 15 Rust
blocks in `docs/guide/` never run, which is how the guide came to document
an `io/both` pair type the code never had. Properties use proptest in 3
files, and `declare_and_step` is fuzzed through `scripts/fuzz.sh`.

## Decision

1. **Spec files.** Behavior is specified in `specs/**/*.spec.klisp`, in
   `clojure.test` style: `deftest` holds `testing` blocks, which hold
   assertions. A `deftest` passes only if it records an assertion
   (decision 3) or reaches the end of a `with-commands` script (decision
   4); one that checks nothing fails. A spec file is a module (ADR-003):
   top-level `def`, `defn`, `defdata` and `include` are its fixtures;
   there is no `use-fixtures`.
   `klisp-spec` enables klisp's `include` and `fs-loader` features, and
   `run` installs a loader confined to the spec directory through
   `read_confined_file`, so spec files share fixture files and read
   nothing outside that directory.
2. **Runner as oracle, assertions as commands.** A spec prelude defines
   `deftest`, `testing` and each assertion as macros that expand into
   commands the runner answers as the host, so assertions work anywhere a
   command can be called, including inside `let`, loops and callbacks.
   klisp evaluates the actual side; in `(is (= <literal> expr))` the
   macro passes `(syntax/text ?expected)` (ADR-024), the runner re-parses
   that text with `parse_form`, rejects anything but a literal, builds the
   value in Rust and compares with Rust `Value` equality, so a broken `=`
   or evaluator cannot approve itself. Every assertion command also
   carries `(syntax/line ...)` of its form, which gives failure reports
   their `file:line`. `(is expr)` stays for predicates. The runner's own
   commands never count toward a scripted journal.
3. **Vocabulary.** `=`, a predicate, `(signature? "(int) -> text" name)`,
   `(refused? "<diagnostic text>" "<source>")`, `(runtime-error? "<message
   text>" expr)` and `(fails? <literal> expr)`, a text failure until
   ADR-022 and a typed one after. Error kinds are matched as text, never
   keyword markers. A new form needs an ADR. Because a runtime error ends
   the call, `runtime-error?` may appear only directly in a `deftest`,
   `testing` or `with-fuel` block: the runner lifts each into its own
   function in the spec module, calls it separately and checks the error,
   so the lifted expression sees module definitions but no `let` locals.
   Anywhere else it is an authoring error naming the form. Exhausting the
   enclosing `with-fuel` budget matches as text only when the expected
   text contains `out of fuel`; otherwise the assertion fails.
4. **Commands.** `(with-commands [(post "u" "hi") 200 ...] body)` is a
   scripted journal: those commands, in that order, or the spec fails at
   the first differing index. `(with-stubs {post (fn [u b] 200)} body)`
   answers any number of calls in any order, for pipes and pipe sources.
5. **Limits and features.** Each `deftest` runs under default fuel and
   memory limits; `(with-fuel n body)` lowers fuel for specs about limits.
   Running out of a limit fails the `deftest`, except a `with-fuel` budget
   exhausted inside a `runtime-error?` directly in it (decision 3).
   Every spec needs `io`, `macros` and `modules`; `(requires pipe)` at
   the top of a file makes a runner built without `pipe` report the file
   as skipped. The zero-feature build runs klisp's remaining Rust tests,
   including the few that prove ADR-022's `fail`, `recover` and `?` work
   without features; no other Rust smoke tests duplicate the specs.
6. **The `klisp-spec` crate.** The runner lives in a new crate in this
   repo, its own workspace like `klisp-lazyflow` (ADR-009), so the core's
   runtime dependencies stay `clojure-reader` and `imbl` (ADR-004 promised
   `clojure-reader` alone; `imbl` arrived with persistent maps and sets). It
   forwards klisp's features. Hosts add it as a dev-dependency and call
   `run(&dialect, dir)` or its harness. Its forms follow the `klisp`
   version, with no separate format version.
7. **Harness and reports.** `klisp-spec/tests/specs.rs` (`harness =
   false`) calls `klisp_spec::harness()` on the repo's `specs/`; klisp has
   no dev-dependency on `klisp-spec`, because Cargo would unify its
   features into every klisp test build. Each `deftest` is one
   `cargo test` entry named `file::deftest`. A failure prints `file:line`, the `testing` path,
   expected versus actual and, for a scripted journal, the differing index
   with both commands.
8. **Docs run.** Each guide page is included into rustdoc as `README.md`
   is, so its Rust blocks are doctests. A `klisp` block in the docs runs
   through the runner: one holding a `deftest` runs, any other must
   declare as a module, and `klisp no-run` skips it.
9. **Migration.** Language-behavior tests (typing, builtins, calls,
   macros, modules, IO) move to specs before ADR-022 phase 1, each Rust
   test deleted in the change that migrates it; ADR-022 lists this ADR in
   its `depends_on` so planning holds phase 1 back. Internals stay in Rust:
   codecs, the VM snapshot format, lazyflow lowering, limit accounting.
10. **Coverage map.** The runner scans spec files for every builtin name
    and special form; CI fails on any absent unless `specs/uncovered.txt`
    lists it with a reason.
11. **CI.** GitHub Actions under Nix on every push and pull request: fmt,
    clippy, klisp's tests on all features and on the zero-feature build,
    specs on all features and on the minimal spec build (`io`, `macros`,
    `modules`), the lazyflow crate, rustdoc and the coverage map. Nightly:
    the `cargo hack` feature powerset and a time-boxed fuzz run.
    Benchmarks never run in CI.

### Rejected alternatives

- EDN spec rows checked by Rust: an independent oracle, but not
  `clojure.test`, klisp lives in strings, and hosts would write EDN.
- A Rust BDD builder with snapshots: nothing for readers without Rust or
  for hosts, and ADR-022 still rewrites Rust.
- Gherkin with cucumber: a second layer of Rust step definitions.
- klisp's own `=` as the oracle: a bug in it approves itself.
- A `spec` feature inside `klisp`: breaks the core dependency promise. A
  CLI binary: klisp ships none, and hosts test through cargo.
- A runner that reads the syntax and declares each assertion's actual
  side as its own function: no core change and nothing to leak, but
  assertions could not sit inside `let`, loops or callbacks.
- A hidden assertion builtin in the core behind a dialect flag: a
  test-only construct in the production crate that must never leak.
- `runtime-error?` as a deftest's only form, checked against the
  deftest's own outcome: one deftest per error case. Lifting it from any
  position and refusing free locals: a refusal far from its cause.
- Self-contained spec files without `include`: shared fixtures would be
  copied and drift. Using only a loader the host supplies: klisp's own
  specs could not share fixtures, and repo and hosts would differ.
- Rust smoke tests mirroring the specs on the zero-feature build: a
  second test format to keep in step; only ADR-022's core-build promise
  keeps a few. A runner channel without `io`: a core extension point used
  only by testing.
- The harness in klisp's own `tests/`: as a dev-dependency, `klisp-spec`
  would turn every klisp test build into `io`, `macros` and `modules`,
  leaving nothing to run on the zero-feature build.
- Making ADR-022's zero-feature gate compile-only: a bug in failure
  unwinding on the pure path would ship unseen, while pure-only hosts are
  a PRD-002 audience.
- Only a scripted journal: cannot answer pipes over many elements. Only
  stubs: cannot check which commands ran in what order.
- `use-fixtures`: module definitions and `with-*` forms already cover it.
- A separate spec format version: a second compatibility promise before
  1.0.
- Leaving guide snippets untested: they already drifted once.
- Recording the order in prose only: planning could schedule ADR-022
  phase 1 first. Making the suite a phase of PRD-002: ties a general
  testing investment to the effects work.
- New specs only, or migrating during ADR-022: phase 1 would rewrite Rust
  tests it could have edited as specs.
- Benchmarks in CI: shared runners are too noisy for a 3% gate.
- Line coverage now: `cargo-llvm-cov` needs a `flake.nix` change.
- Property specs (`test.check`-style `defspec`): generators in klisp are a
  project of their own; proptest and fuzzing stay in Rust.

## Consequences

- The spec forms become public API for hosts, under the crate's semver.
- Every spec needs klisp's `io`, `macros` and `modules` features, and the
  spec prelude changes when ADR-022 replaces IO values with effects.
- No spec runs on the zero-feature build; there, only klisp's Rust tests
  run, and behavior specified only in specs is unchecked without
  features.
- Migrating about 300 to 400 tests delays ADR-022 phase 1 by that much
  work, in exchange for one migration instead of two.
- Spec failures report klisp positions; a runner bug can still hide
  failures, so the runner's own tests stay in Rust.
- The coverage map counts names, not paths: a builtin with one trivial
  spec counts as covered.

## Measurement plan

Commands, each run as `nix develop -c <command>`:

```sh
cargo test --all-features
cargo test
cargo test --manifest-path klisp-spec/Cargo.toml
cargo test --manifest-path klisp-spec/Cargo.toml --all-features
cargo tree --edges dev
```

- Zero-feature build: `cargo test` (klisp, no features) passes, including
  the `fail`, `recover` and `?` tests ADR-022 requires, and
  `cargo tree --edges dev` lists no `klisp-spec`.

- Harness: the spec runs list one entry per `deftest`; a seeded failing
  spec prints its `file:line`, `testing` path and expected versus actual.
- Oracle: a klisp-spec unit test feeds the comparator a wrong actual
  value and the assertion fails, and shows that `(is (= <literal> expr))`
  never calls klisp's `=`.
- Commands: klisp-spec tests show `with-commands` failing on a reordered
  command with its index, and `with-stubs` answering a pipe source.
- Features: the minimal spec run reports `(requires pipe)` files as
  skipped, not failed.
- Docs: `cargo test --doc --all-features` runs every guide Rust block, and
  the spec run covers every `klisp` block not marked `no-run`.
- Migration: `rg -c '#\[test\]' src/typing_tests.rs src/builtin_tests.rs
  src/call_tests.rs src/macro_tests.rs src/module_tests.rs` drops to the
  internals left in Rust, each named in the migration commit.
- Coverage map: the coverage check exits 0, and removing one builtin's
  only spec makes it exit non-zero naming that builtin.
- CI: a pull request shows every job above green; the nightly workflow
  runs the powerset and fuzz jobs.

## Tasks

- [x] T1 Create the `klisp-spec` crate (own workspace like `klisp-lazyflow`, path dependency on `klisp` with `io`, `macros` and `modules`, a forwarded `pipe` feature) with `run(&Dialect, dir)` that finds `**/*.spec.klisp` and declares each as a module; `klisp` gains no dev-dependency on it
- [x] T2 Add the spec prelude and runner answers for `deftest`, `testing`, `(is expr)` and `(is (= <literal> expr))`: macros expand to assertion commands the runner answers, a non-literal expected side is rejected, values compare with Rust `Value` equality, and runner commands never count toward a scripted journal (after: T1)
- [x] T3 Enable `include` and `fs-loader` in `klisp-spec` with a loader confined to the spec directory, and add `klisp_spec::harness()` and `klisp-spec/tests/specs.rs` (`harness = false`) over the repo's `specs/`: one `cargo test` entry per `deftest` named `file::deftest`, failures print `file:line`, the `testing` path and expected versus actual; add the first spec file (after: T2)
- [x] T4 Add `signature?` and `refused?` assertions (after: T2)
- [x] T5 Add `runtime-error?`, lifted at `deftest` or `testing` level and run as its own call, with an authoring error naming the form anywhere else (after: T2)
- [x] T6 Add `fails?` over text failures as `io/catch` produces them today (after: T2)
- [x] T7 Add `with-commands` scripted journals: strict order, failure at the first differing index showing both commands (after: T2)
- [x] T8 Add `with-stubs` for pipes and pipe sources (after: T7)
- [x] T9 Run each `deftest` under default fuel and memory limits and add `with-fuel` (after: T2)
- [x] T10 Add `(requires pipe)` so a runner built without the feature reports the file as skipped (after: T3)
- [x] T11 Add the coverage map: scan spec files for every builtin and special form, read the names from `klisp` (a minimal public accessor if none exists; stop and ask if that is judged too wide), fail unless listed with a reason in `specs/uncovered.txt`, and seed that file with every name not yet specified (after: T3)
- [x] T12 Include each `docs/guide/` page into rustdoc as `README.md` is and fix any Rust block that no longer compiles or passes
- [x] T13 Run `klisp` fenced blocks in the docs through the runner: a `deftest` block runs, any other block must declare as a module, `klisp no-run` skips (after: T3, T12)
- [x] T14 Migrate `src/builtin_tests.rs` behavior to specs, deleting each migrated Rust test in the same commit and naming what stays in Rust (after: T4, T5, T6, T9)
- [x] T15 Migrate `src/typing_tests.rs` behavior to specs, same rules (after: T4)
- [x] T16 Migrate `src/call_tests.rs` behavior to specs, same rules (after: T5, T6)
- [x] T17 Migrate `src/macro_tests.rs` behavior to specs, same rules (after: T4)
- [x] T18 Migrate `src/module_tests.rs` behavior to specs, same rules (after: T4)
- [x] T19 Migrate the non-pipe behavior of `src/io_tests.rs` to specs, leaving codecs and snapshot formats in Rust, same rules (after: T7, T8)
- [x] T20 Migrate the pipe behavior of `src/io_tests.rs` to `(requires pipe)` specs, same rules (after: T10, T19)
- [x] T21 Add the GitHub Actions workflow for push and pull request under Nix: fmt, clippy, `klisp` tests on all features and on the zero-feature build, specs on all features and on `io`, `macros`, `modules`, the lazyflow crate, rustdoc and the coverage map (after: T11, T13)
- [x] T22 Add the nightly workflow: the `cargo hack` feature powerset and a time-boxed fuzz run in the nightly shell (after: T21)
- [ ] T23 Update user-facing docs: `docs/CONTRIBUTING.md` testing and CI sections, a `klisp-spec` section for hosts in `docs/guide/rust-api.md`, and the dependency claim that now omits `imbl` (after: T20, T22)
- [ ] G1 `cargo test` in the klisp crate passes with no features, and `cargo tree --edges dev` lists no `klisp-spec` (after: T20)
- [ ] G2 `cargo test --all-features` passes (after: T20)
- [ ] G3 `cargo test --manifest-path klisp-spec/Cargo.toml` passes (after: T20)
- [ ] G4 `cargo test --manifest-path klisp-spec/Cargo.toml --all-features` passes (after: T20)
- [ ] G5 The klisp-spec test listing shows one `file::deftest` entry per `deftest`, and a seeded failing spec prints its `file:line`, `testing` path and expected versus actual (after: T3)
- [ ] G6 The oracle unit test fails a wrong actual value and shows `(is (= <literal> expr))` never calls klisp's `=` (after: T2)
- [ ] G7 The klisp-spec tests show `with-commands` failing on a reordered command with its index, and `with-stubs` answering a pipe source (after: T8)
- [ ] G8 A klisp-spec run without `pipe` reports `(requires pipe)` files as skipped, not failed (after: T10)
- [ ] G9 `cargo test --doc --all-features` runs every guide Rust block, and the spec run covers every `klisp` block not marked `no-run` (after: T13)
- [ ] G10 `rg -c '#\[test\]' src/typing_tests.rs src/builtin_tests.rs src/call_tests.rs src/macro_tests.rs src/module_tests.rs` drops to the internals left in Rust, each named in its migration commit (after: T14, T15, T16, T17, T18)
- [ ] G11 The coverage check exits 0, and removing one builtin's only spec makes it exit non-zero naming that builtin (after: T20, T11)
- [ ] G12 A pull request shows every CI job green (after: T21)
- [ ] G13 The nightly workflow runs the powerset and fuzz jobs (after: T22)
