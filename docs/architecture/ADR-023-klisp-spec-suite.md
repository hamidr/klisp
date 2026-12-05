---
id: ADR-023
title: Specs written in klisp, in clojure.test style, run by a klisp-spec crate
status: proposed
date: 2026-12-05
status_date: 2026-12-05
summary: Language behavior is specified in *.spec.klisp files checked by a Rust runner that hosts can reuse; CI runs every gate
depends_on: [ADR-003, ADR-004, ADR-009]
supersedes: []
superseded_by: []
---

# ADR-023: Specs written in klisp, in clojure.test style, run by a klisp-spec crate

## Context

klisp has about 518 `#[test]` functions (490 tests and 9 doctests pass in
about 9 seconds warm), 405 of them named `given_..._when_..._then_...`.
Each embeds klisp as a Rust string; `src/io_tests.rs` alone is 5,775
lines, and helpers such as `ok`, `body_error`, `declared` and `refused`
are redefined per file (`src/testkit.rs` only builds AST nodes). Nobody
can read a behavior without reading Rust, host authors have no way to test
their own scripts, and ADR-022 would rewrite most IO tests twice: once to
new syntax inside Rust strings.

There is no CI (no `.github`); every gate in `docs/CONTRIBUTING.md` runs
by hand. Only `README.md` is doctested (`src/lib.rs:1`); the 15 Rust
blocks in `docs/guide/` never run, which is how the guide came to document
an `io/both` pair type the code never had. Properties use proptest in 3
files, and `declare_and_step` is fuzzed through `scripts/fuzz.sh`.

## Decision

1. **Spec files.** Behavior is specified in `specs/**/*.spec.klisp`, in
   `clojure.test` style: `deftest` holds `testing` blocks, which hold
   assertions. A spec file is a module (ADR-003): top-level `def`, `defn`,
   `defdata` and `include` are its fixtures; there is no `use-fixtures`.
2. **Runner as oracle.** A Rust runner owns every assertion. klisp
   evaluates the actual side; in `(is (= <literal> expr))` the expected
   side must be a reader literal, compared with Rust `Value` equality, so
   a broken `=` or evaluator cannot approve itself. `(is expr)` stays for
   predicates.
3. **Vocabulary.** `=`, a predicate, `(signature? "(int) -> text" name)`,
   `(refused? "<diagnostic text>" "<source>")`, `(runtime-error? "<message
   text>" expr)` and `(fails? <literal> expr)`, a text failure until
   ADR-022 and a typed one after. Error kinds are matched as text, never
   keyword markers. A new form needs an ADR.
4. **Commands.** `(with-commands [(post "u" "hi") 200 ...] body)` is a
   scripted journal: those commands, in that order, or the spec fails at
   the first differing index. `(with-stubs {post (fn [u b] 200)} body)`
   answers any number of calls in any order, for pipes and pipe sources.
5. **Limits and features.** Each `deftest` runs under default fuel and
   memory limits; `(with-fuel n body)` lowers fuel for specs about limits.
   `(requires io pipe)` at the top of a file makes a runner built without
   those features report the file as skipped.
6. **The `klisp-spec` crate.** The runner lives in a new crate in this
   repo, its own workspace like `klisp-lazyflow` (ADR-009), so the core's
   promise of no dependency beyond `clojure-reader` (ADR-004) holds. It
   forwards klisp's features. Hosts add it as a dev-dependency and call
   `run(&dialect, dir)` or its harness. Its forms follow the `klisp`
   version, with no separate format version.
7. **Harness and reports.** `tests/specs.rs` (`harness = false`) calls
   `klisp_spec::harness()`; each `deftest` is one `cargo test` entry named
   `file::deftest`. A failure prints `file:line`, the `testing` path,
   expected versus actual and, for a scripted journal, the differing index
   with both commands.
8. **Docs run.** Each guide page is included into rustdoc as `README.md`
   is, so its Rust blocks are doctests. A `klisp` block in the docs runs
   through the runner: one holding a `deftest` runs, any other must
   declare as a module, and `klisp no-run` skips it.
9. **Migration.** Language-behavior tests (typing, builtins, calls,
   macros, modules, IO) move to specs before ADR-022 phase 1, each Rust
   test deleted in the change that migrates it. Internals stay in Rust:
   codecs, the VM snapshot format, lazyflow lowering, limit accounting.
10. **Coverage map.** The runner scans spec files for every builtin name
    and special form; CI fails on any absent unless `specs/uncovered.txt`
    lists it with a reason.
11. **CI.** GitHub Actions under Nix on every push and pull request: fmt,
    clippy, tests on all features and on the default build, specs on both
    builds, the lazyflow and klisp-spec crates, rustdoc and the coverage
    map. Nightly: the `cargo hack` feature powerset and a time-boxed fuzz
    run. Benchmarks never run in CI.

### Rejected alternatives

- EDN spec rows checked by Rust: an independent oracle, but not
  `clojure.test`, klisp lives in strings, and hosts would write EDN.
- A Rust BDD builder with snapshots: nothing for readers without Rust or
  for hosts, and ADR-022 still rewrites Rust.
- Gherkin with cucumber: a second layer of Rust step definitions.
- klisp's own `=` as the oracle: a bug in it approves itself.
- A `spec` feature inside `klisp`: breaks the core dependency promise. A
  CLI binary: klisp ships none, and hosts test through cargo.
- Only a scripted journal: cannot answer pipes over many elements. Only
  stubs: cannot check which commands ran in what order.
- `use-fixtures`: module definitions and `with-*` forms already cover it.
- A separate spec format version: a second compatibility promise before
  1.0.
- Leaving guide snippets untested: they already drifted once.
- New specs only, or migrating during ADR-022: phase 1 would rewrite Rust
  tests it could have edited as specs.
- Benchmarks in CI: shared runners are too noisy for a 3% gate.
- Line coverage now: `cargo-llvm-cov` needs a `flake.nix` change.
- Property specs (`test.check`-style `defspec`): generators in klisp are a
  project of their own; proptest and fuzzing stay in Rust.

## Consequences

- The spec forms become public API for hosts, under the crate's semver.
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
cargo test --all-features --test specs
cargo test --test specs
```

- Harness: the spec runs list one entry per `deftest`; a seeded failing
  spec prints its `file:line`, `testing` path and expected versus actual.
- Oracle: a klisp-spec test with `=` rigged to return true still fails
  `(is (= 2 (+ 1 1)))` when the runner compares a wrong value.
- Commands: klisp-spec tests show `with-commands` failing on a reordered
  command with its index, and `with-stubs` answering a pipe source.
- Features: the default-build spec run reports `(requires io)` files as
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

## Open questions

- Assertion mechanics: the runner extracts assertions from the parsed
  file (`parse_form`, `src/syntax.rs:579`), needing no core change but
  forbidding assertions inside `let` or `fn`; or assertions are commands
  the runner answers, which work anywhere but need a command channel in
  the default build, where ADR-022 keeps `io` behind a feature.
- Sequencing record: ADR-022 is accepted without a dependency on this
  ADR; whether to add ADR-023 to its `depends_on` so the tracker shows
  that phase 1 waits for the migration.
