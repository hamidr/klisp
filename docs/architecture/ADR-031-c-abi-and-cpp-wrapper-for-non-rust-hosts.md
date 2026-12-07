---
id: ADR-031
title: C ABI and header-only C++ wrapper for non-Rust hosts
status: proposed
date: 2026-12-07
status_date: 2026-12-07
summary: Add a klisp-capi crate exposing a stable-per-version C ABI plus a header-only C++17 wrapper for non-Rust hosts
depends_on: [ADR-004, ADR-005, ADR-006, ADR-008, ADR-022, ADR-029]
supersedes: []
superseded_by: []
---

# ADR-031: C ABI and header-only C++ wrapper for non-Rust hosts

## Context

klisp is a Rust library only. Its host surface (`docs/guide/rust-api.md`) is the
`Dialect` builder, `declare`, `declare_with`, `declare_module`,
`declare_with_helpers`, `free_symbols`, `CompiledFn::call`, the `io` stepping
API (`step`, `step_cached`, `step_batch`, `Journal`, `IoCache`), artifacts, and
host parser composition. That surface is built from Rust-only shapes: `Value`
is a recursive enum over `Arc` and `imbl` collections (`src/value.rs:1126`),
`Limits` holds `&dyn Fn() -> bool` and `&dyn Budget` (`src/budget.rs:38`), and
the include loader is an `Arc<dyn Fn + Send + Sync>` (`src/lib.rs:125`).
`CompiledFn` and `Value` are asserted `Send + Sync` (`src/call_tests.rs:210`);
`Dialect` is a by-value builder (`src/lib.rs:129`) whose fields are all
`Send + Sync`, but no test asserts it. The core crate has two runtime
dependencies (ADR-004) and no `unsafe` code (`rg -n unsafe src` prints
nothing). The text form of a `Value` exists only as private functions of the
journal codec (`src/journal.rs:74`, `src/journal.rs:266`), not as public API.
`pipe` execution lives in the separate `klisp-lazyflow/` crate on Tokio. ADR-004
expects each host to keep a thin adapter crate over klisp; `klisp-capi` is that
adapter for every non-Rust host.

## Demand

A program not written in Rust cannot embed klisp. Evidence:
`rg -n 'extern "C"|no_mangle|crate-type' src Cargo.toml` prints nothing, and
PRD-001 names "Rust hosts" as its only users. The maintainer's requirement is
that C++ programs use klisp's functionality the way Rust hosts do today, so
klisp is not confined to the Rust ecosystem. Left unmet, every non-Rust host
must write its own `unsafe` glue around `Arc`, `imbl` and trait-object
callbacks, a per-host cost that repeats the same ownership and panic-safety
bugs in each one.

## Objective

Pass condition: a C++17 host and a plain C host, built with CMake against an
installed `klisp-capi`, run the scenarios of `examples/host_app.rs` (a module
declared through a loader and the standard prelude with commands; signatures
listed; pure calls under fuel and a byte budget; a `step_batch` frontier;
`step_cached` suspended to artifact, journal and cache text, then resumed
through both a success and a `push_error` failure) and reach the same results,
with no ASan or UBSan report. A further case declares bad source and reads
the diagnostic's message and position. This satisfies the Demand because it
shows a non-Rust host using the full embedding contract with no Rust code or
`unsafe` glue of its own, in both the C++ wrapper and the raw C ABI that other
languages bind.

## Decision

Add a `klisp-capi/` crate in this repository with its own `[workspace]` (like
`klisp-lazyflow/`), depending on `klisp` by path, building `staticlib` and
`cdylib`, and added to the `exclude` list in `Cargo.toml` so the published
`klisp` crate does not ship it. On it, ship a
header-only `klisp.hpp`.

1. **Surface.** Every entry point of `docs/guide/rust-api.md` except `pipe` and
   `klisp-spec`. Cargo features are forwarded; the default build is `io`,
   `macros`, `modules`, `include`, `fs-loader`. The header guards each feature
   with `KLISP_FEATURE_*` macros and `klisp_features()` reports the build.
2. **ABI version.** Tracks klisp 0.x: any minor may break it. `KLISP_ABI_VERSION`
   and `klisp_abi_version()` let a host refuse a mismatch. All structs are opaque.
3. **Values.** Opaque refcounted `klisp_value*` with kind query, constructors,
   accessors, `klisp_value_clone`/`_free`, plus `klisp_value_from_edn`/`_to_edn`.
   These call a new public core API, `Value::to_edn_text` and
   `Value::from_edn_text` (with a `SourceLimits` variant), promoted from the
   journal's private value codec (`src/journal.rs:74`, `:266`) so journals and
   hosts share one text form. This is the only change to the core crate.
4. **Ownership.** Returned handles are owned by the caller and freed with their
   `_free`; inputs are borrowed. Text crosses as UTF-8 pointer plus length.
   Borrowed accessor views live as long as their parent. Immutable handles
   (values, compiled functions, built dialects) are thread-shareable; mutable
   ones (journal, cache, dialect builder) need host locking. A dialect is two
   handle types: a mutable `klisp_dialect_builder*` and an immutable, refcounted
   `klisp_dialect*` made by `klisp_dialect_build(b)`, which clones the builder
   (`Dialect: Clone`) and leaves it usable for variants; every `declare*` takes
   the built `klisp_dialect*`. Every entry point
   catches panics and returns `KLISP_PANIC`; `klisp-capi` pins
   `panic = "unwind"` in its profiles so the catch is live. A stack overflow
   aborts and cannot be caught, so `klisp.h` and `docs/guide/c-api.md` publish
   `KLISP_MIN_STACK_BYTES`: the smallest host thread stack on which the C++
   suite passes, measured by bisecting stack sizes and rounded up.
5. **Errors.** Fallible calls return `klisp_status` and fill an optional
   `klisp_error**`: kind, message, line and column, source attribution,
   call-error variant (with `KLISP_CALL_ERROR_UNKNOWN` because `CallError` is
   `#[non_exhaustive]`), and the failed value for `fail`.
6. **io.** `step`, `step_cached`, `step_batch`, `Journal` and `IoCache` mirrored
   one-to-one; outcomes are handles (done value, one indexed command, or a batch).
7. **Types.** `klisp_type*` constructor handles (`klisp_type_int`,
   `klisp_type_list`, `klisp_type_record`, `klisp_type_enum`,
   `klisp_type_any_record`, ...) register commands and inspect signatures,
   including the effects row (`io` flag and `fails` types, ADR-022);
   `klisp_signature_to_text` renders them.
8. **Callbacks.** C function pointer plus `void* user_data`; the loader also takes
   a `user_data` destructor and must be thread-safe. Cancel and budget run only
   on the calling thread. Callbacks must not unwind. Callbacks may re-enter
   klisp (any function, including `declare*` and `call`, under their own
   limits) but must not mutate a handle the outer call holds (its journal,
   cache or builder); this is memory-safe because the VM's per-thread scratch
   (`src/eval.rs:34`) falls back to fresh buffers when already borrowed. Each
   nesting level needs another `KLISP_MIN_STACK_BYTES`. A built-in byte cap
   (`klisp_limits_set_memory_cap`) covers the common budget without a
   per-allocation callback.
9. **Naming.** C functions are `klisp_<noun>_<verb>` in snake_case; opaque types
   are `klisp_<noun>` (`klisp_value`, `klisp_compiled_fn`,
   `klisp_dialect_builder`); lifecycle calls end in `_new`, `_clone`, `_free`
   and text conversions in `_to_*`/`_from_*`. Enum constants are
   `KLISP_<ENUM>_<NAME>` and every enum is a `typedef int32_t` so its size is
   fixed across compilers. C++ uses namespace `klisp` with Rust's type names
   (`klisp::Value`, `klisp::CompiledFn`, `klisp::DialectBuilder`).
10. **C++ wrapper.** C++17, RAII handles, `klisp::result<T>` modeled on
   `std::expected`, no exceptions required; it converts callback exceptions to
   error statuses.
11. **Distribution.** `cbindgen` output `klisp.h` is committed and checked for
    drift; install ships static and shared libraries, both headers, a CMake
    config package and a pkg-config file; the flake gains `packages.klisp-capi`.
    The first release supports Linux and macOS with gcc and clang; CI adds a
    macOS job for `klisp-capi` beside the existing `ubuntu-latest` one.
    `klisp-capi` shares `klisp`'s version and is bumped in the same release
    commit, as `klisp-lazyflow` is. It ships as source (a CMake project that
    drives Cargo) and through the flake; it publishes no prebuilt binaries
    and nothing to crates.io.
12. **Tests and docs.** Rust tests of the `extern "C"` functions; a C++ suite
    under ASan and UBSan (CMake, ctest, plain asserts); `examples/host_app.cpp`
    and `host_app.c`; `docs/guide/c-api.md` with snippets compiled in CI.

### Rejected alternatives

- `cxx` bridge: C++ only, so it fails the beyond-Rust goal and ties host builds to `cxx` tooling.
- Text-only C ABI (all values as EDN): parse cost on every call and no handles; kept only as a convenience.
- C++ reimplementation: two implementations drift.
- WASM component: each host must embed a WASM runtime, costlier than linking a C library.
- `capi` feature inside `klisp`: puts `extern "C"` and `unsafe` into the dependency-light core (ADR-004).
- Transparent tagged C struct for values: deep-copies `imbl` maps per crossing and freezes internal layout.
- Type descriptors as text (`"(list int)"`): needs a command-type parser klisp lacks; `Any` and open records have no syntax.
- A separate product record (a new PRD depending on PRD-001): this ADR's Demand carries the product reason instead; no PRD is written.
- Widening PRD-001's users to non-Rust hosts: PRD-001 is accepted with every phase done, and reopening it mixes finished work with new scope.
- Accepting the `host_app` port as the only validating consumer: a design checked only by its authors can miss real host demands.
- A second self-written reference host (a C++ REPL): more scope without an outside consumer.
- Rust names verbatim in C (`klisp_CompiledFn_call`): mixed case is unusual in C, and C++ would see two spellings of one type.
- A short `kl_` prefix: more likely to collide in a host's global namespace.
- Prebuilt binaries on GitHub releases: a release pipeline to maintain; deferred until a host without Rust asks.
- An independent version published to crates.io: the ABI already tracks klisp minors, and crates.io has no audience for a C library.
- Windows and MSVC in the first release: needs `__declspec(dllexport)` handling, a Windows CI runner outside Nix, and has no UBSan; deferred.
- Linux only: drops macOS, the maintainer's own platform.
- Forbidding callback reentry by contract: blocks reasonable loaders, and violations fail silently.
- Forbidding reentry with a per-thread guard: a check on every entry point, and it forbids what Rust hosts already do.
- One dialect handle that freezes on first `declare`: a hidden state change whose misuse surfaces only at runtime.
- One always-mutable dialect handle: hosts would lock around every `declare`, losing shareable dialects.
- Running each call on a `klisp-capi`-owned large-stack thread: a thread spawn per call, and callbacks would leave the calling thread.
- Leaving stack size undocumented: hosts would find the limit by crashing.
- A private copy of the value codec in `klisp-capi`: two codecs drift, so journal text and host text could disagree.
- No EDN convenience: C hosts would build nested records and maps by hand.
- C++23 `std::expected` or exceptions: loses older toolchains and `-fno-exceptions` hosts.
- Stable ABI before 1.0: freezes a surface still changing in minor releases.
- `pipe` in the first release: no Tokio on the host side to run blueprints; a C pipe runner is a later decision.
- Run-to-completion helper with a command callback: buildable on the mirrored step API; deferred until a host asks.
- `klisp-spec` entry point for non-Rust hosts: it is a Cargo-harness crate; deferred.
- vcpkg or Conan ports: deferred until a host asks.

## Consequences

- Two layers (C ABI and C++ wrapper) to keep in step with every public Rust API
  change; each new `Value` variant or `CommandType` needs C constructors and accessors.
- Windows C++ hosts cannot use the first release.
- Every host outside Nix needs a Rust toolchain to build the library, which
  narrows the reach the Demand asks for until binaries ship.
- 0.x minors may break the ABI, so hosts pin `klisp_abi_version()`.
- `unsafe` code now exists in the repository, confined to `klisp-capi/`.
- The `Value` text form becomes public core API, bound to the journal's versioned
  text format: changing one changes the other, and Rust hosts gain it too.
- A C host inherits Rust's stack-overflow abort: deep values or calls on a
  host thread below `KLISP_MIN_STACK_BYTES` end the process rather than
  return a status; the number must be re-measured when recursion changes.
- `flake.nix` gains a package output and `cbindgen` in the dev shell.

## Measurement plan

- G1 Objective: `cmake -S klisp-capi -B tmp/capi -DKLISP_SANITIZE=ON && cmake --build tmp/capi && ctest --test-dir tmp/capi` exits 0 with no sanitizer report; `host_app_cpp` and `host_app_c` each match the committed `klisp-capi/tests/host_app.expected`, whose lines carry the Rust example's results with values rendered as EDN (the Rust example prints values with `{:?}`, which C cannot reproduce); the diagnostic case reports the expected message, line and column.
- G2 ABI tests: `cargo test --manifest-path klisp-capi/Cargo.toml` passes, including a forced panic returning `KLISP_PANIC`, a loader that calls `declare` and a budget callback that reads values, a mismatched ABI version being refused, and a compile-time `Send + Sync` assertion for `Dialect`.
- G3 Header drift: regenerating `klisp.h` with `cbindgen` into `tmp/` and `diff -u` against the committed header prints nothing.
- G4 Core stays lean: `cargo tree -p klisp -e normal --depth 1` lists only `clojure-reader` and `imbl`, `rg -n 'extern "C"|unsafe' src` prints nothing, and a core test round-trips every boundary `Value` kind through `Value::to_edn_text`/`from_edn_text` and checks that journal text is unchanged for the same values.
- G5 C++17 reach: `klisp.hpp` tests compile with `-std=c++17 -fno-exceptions -Wall -Wextra -Werror` under clang and gcc, and G1 passes in CI on both `ubuntu-latest` and `macos-latest`.
- G6 Feature macros: a `--no-default-features` build of `klisp-capi` compiles, and its header macros match `klisp_features()` in a test.
- G7 Packaging: `cmake --install` to `tmp/prefix`, then a consumer project using `find_package(klisp)` and one using `pkg-config --cflags --libs klisp` both build and run; `nix build .#klisp-capi` yields the libraries and headers.
- G8 Stack floor: the ctest suite run with every call on a thread of exactly `KLISP_MIN_STACK_BYTES` passes, including a deeply nested value built, compared, encoded and dropped.
- G9 Docs: every snippet in `docs/guide/c-api.md` compiles in CI.

## Open questions

- Blocks acceptance: name the first real C++ host and the part of the surface it needs; the Objective and the Surface item are re-checked against it before this ADR is accepted.
