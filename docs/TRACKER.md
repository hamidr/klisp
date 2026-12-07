# ADR & PRD Tracker

GENERATED FILE -- do not edit. Rebuild with `docmeta-tracker <docs-root>`.
Every fact here comes from the frontmatter of the document it names; change the
document, then regenerate.

**Next PRD number:** 004

**Next ADR number:** 029

## PRDs

| # | Title | Status | Phases | Depends On | Summary | Flags |
| --- | --- | --- | --- | --- | --- | --- |
| [PRD-001](product/PRD-001-klisp.md) | klisp, an embeddable Clojure-like Lisp for Rust hosts | accepted | 4/4 | -- | An embeddable Clojure-like Lisp for Rust: static types, pure by default, IO only through the host |  |
| [PRD-002](product/PRD-002-effects.md) | Effects for IO, failure and optional values | proposed | 0/3 | PRD-001 | One effect model for IO, typed failure and optional short-circuit, replacing IO values and their combinators |  |
| [PRD-003](product/PRD-003-host-embedding-ergonomics.md) | Host embedding ergonomics for syntax inspection, helpers, and pipe budgets | accepted | 2/5 | PRD-001 | Close five host gaps: free-symbol discovery, syntax spans, prelude/name parity, helper builds, and live pipe budgets |  |

## ADRs

| # | Title | Status | Phases | Depends On | Summary | Flags |
| --- | --- | --- | --- | --- | --- | --- |
| [ADR-001](architecture/ADR-001-io-as-values-with-journal-steps.md) | IO as values, performed by the host through journaled steps | implemented | 4/4 | ADR-004 | IO is an inert (io T) value the host performs; functions resume through a replayed journal under chain limits |  |
| [ADR-002](architecture/ADR-002-pattern-macros-and-function-kinds.md) | Pattern macros, with function kinds defined as macros | implemented | 9/9 | ADR-001, ADR-004 | Hygienic pattern macros (defsyntax, ?x) revived from BLisp; function kinds become prelude macros over fn |  |
| [ADR-003](architecture/ADR-003-modules-def-and-include.md) | Module sources with def, cross-calls and include | implemented | 5/5 | ADR-002, ADR-004 | A source is a module of named defs that may call each other; include shares macros and defs through a loader |  |
| [ADR-004](architecture/ADR-004-standalone-crate-and-feature-selection.md) | Standalone crate, Cargo-feature selection and host adapter boundary | implemented | 2/2 | -- | klisp is its own MIT crate; hosts pick features through Cargo features and wrap klisp in their own adapter crate |  |
| [ADR-005](architecture/ADR-005-io-combinators-errors-and-batching.md) | IO combinators, recoverable errors and applicative command batching | implemented | 4/4 | ADR-001, ADR-002 | Add io/map, io/all, io/both, io/fail, io/catch, journal failure outcomes and parallel step_batch |  |
| [ADR-006](architecture/ADR-006-bytecode-vm-and-serialization.md) | Stack bytecode VM with serializable compiled artifacts and IO continuation snapshots | implemented | 4/4 | ADR-001, ADR-003, ADR-004, ADR-005 | Replace tree-walk evaluator with a stack bytecode VM supporting artifact and IO snapshot serialization |  |
| [ADR-007](architecture/ADR-007-heterogeneous-tuples.md) | Heterogeneous fixed-arity tuples with vector literals and pattern destructuring | implemented | 6/6 | ADR-001, ADR-002, ADR-004, ADR-006 | Add fixed-arity heterogeneous tuples (tuple T1 .. Tn) with [e1 .. en] vector literals, destructuring, and fst/snd |  |
| [ADR-008](architecture/ADR-008-direct-style-io-await.md) | Direct-style IO (! and io/await) via VM delimited continuation stack snapshots | implemented | 6/6 | ADR-001, ADR-002, ADR-004, ADR-005, ADR-006 | Add ! and io/await direct-style IO operators backed by VM call-frame and operand stack snapshots in IoCache |  |
| [ADR-009](architecture/ADR-009-native-pipe-type-with-lazyflow.md) | Native lazy stream blueprints (pipe T) and external klisp-lazyflow driver | implemented | 7/7 | ADR-001, ADR-004, ADR-005, ADR-006, ADR-007, ADR-008 | Add a pure (pipe T) stream blueprint type and PipeVal AST in klisp, executed externally by a klisp-lazyflow bridge crate |  |
| [ADR-010](architecture/ADR-010-host-parser-composition-and-artifact-fallback.md) | Host parser composition, pre-expansion form inspection, and version-agnostic artifact fallback | implemented | 2/2 | ADR-002, ADR-004, ADR-006 | Add scan_balanced_form, inspect_form, Dialect::forbid_user_macros, Diagnostic offset framing, and artifact_expanded_text |  |
| [ADR-011](architecture/ADR-011-flat-pipe-chains-and-stage-fusion.md) | Flat pipe chains and stage fusion | implemented | 24/24 | ADR-009 | A linear pipe is one node with a stage list, walked by loops, encoded flat, fused per stateless run in lazyflow |  |
| [ADR-012](architecture/ADR-012-shared-pipe-stage-arguments.md) | Shared pipe stage arguments for the stage codecs | implemented | 7/7 | ADR-006, ADR-009, ADR-011 | PipeStage owns its argument list and its decoding, so journal and artifact codecs match three argument kinds |  |
| [ADR-013](architecture/ADR-013-run-time-pipe-nesting-limits.md) | Run-time pipe nesting limits | superseded | 9/9 | ADR-011 | The bridge charges pipes compiled by flat_map at run time against MAX_PIPE_DEPTH, failing the stream past it |  |
| [ADR-014](architecture/ADR-014-remove-pipe-depth-cap-with-trampoline-lazyflow.md) | Remove MAX_PIPE_DEPTH via trampoline lazyflow and iterative bridge | implemented | 7/7 | ADR-011, ADR-013 | Pin lazyflow 0.14.4, make bridge lowering and nested terminals stack-safe, remove MAX_PIPE_DEPTH, supersede ADR-013 |  |
| [ADR-015](architecture/ADR-015-clojure-prelude-macros-and-map-set-builtins.md) | Clojure prelude macros and immutable map and set builtins | implemented | 10/10 | ADR-002, ADR-003, ADR-004, ADR-006, ADR-007, ADR-008 | Add 8 macros to STANDARD_PRELUDE and 20 pure map/set builtins (with variadic assoc/dissoc/merge) |  |
| [ADR-016](architecture/ADR-016-loop-and-recur-tail-iteration.md) | Tail-recursive loop and recur over existing VM jump opcodes | implemented | 8/8 | ADR-002, ADR-006, ADR-007, ADR-008 | Add loop and recur with irrefutable patterns, fn/loop targets, and exit-path checking using StoreLocal and Jump |  |
| [ADR-017](architecture/ADR-017-core-partial-application.md) | Core partial application via compile-time closure desugaring | implemented | 8/8 | ADR-002, ADR-006, ADR-008, ADR-015 | Add Clojure-style partial with deferred arity inference and compile-time desugaring to Callable::Closure |  |
| [ADR-018](architecture/ADR-018-structural-typed-records-with-row-polymorphism.md) | Structural typed records with row polymorphism | implemented | 10/10 | ADR-002, ADR-006, ADR-007, ADR-008, ADR-009, ADR-015, ADR-016 | Add row-polymorphic structural records {:k v}, :k accessors, {:keys [...]} destructuring, and CommandType::Record |  |
| [ADR-019](architecture/ADR-019-open-record-signatures-any-record-commands-and-unit.md) | Open-record boundary signatures, open-record host commands, and unit type | implemented | 7/7 | ADR-001, ADR-006, ADR-008, ADR-018 | Add BoundaryType::OpenRecord, CommandType::OpenRecord (with any_record()), and unit across Type, Value, and BoundaryType |  |
| [ADR-020](architecture/ADR-020-compound-type-annotations-and-deftype-aliases.md) | Compound type annotations and structural deftype aliases | implemented | 5/5 | ADR-001, ADR-003, ADR-007, ADR-008, ADR-009, ADR-018, ADR-019 | Add full compound ^ type annotations (including io, open records) and top-level structural deftype aliases |  |
| [ADR-021](architecture/ADR-021-nominal-defenum-tagged-unions-and-host-boundary.md) | Nominal defdata tagged unions with exhaustive match and host boundary | implemented | 8/8 | ADR-003, ADR-006, ADR-018, ADR-019, ADR-020 | Add nominal defdata tagged unions (Enum/Variant), exhaustive match, Value::Variant, BoundaryType::Enum, and codecs |  |
| [ADR-022](architecture/ADR-022-effects-for-io-failure-and-option.md) | Effects for IO, failure and optional values with inferred effect rows | implemented | 15/15 | ADR-001, ADR-002, ADR-005, ADR-008, ADR-009, ADR-015, ADR-017, ADR-018, ADR-020, ADR-021, ADR-023, ADR-025, ADR-026, ADR-027 | Replace (io T) values and io combinators with fixed io, fail and option effects tracked in inferred effect rows |  |
| [ADR-023](architecture/ADR-023-klisp-spec-suite.md) | Specs written in klisp, in clojure.test style, run by a klisp-spec crate | implemented | 36/36 | ADR-003, ADR-004, ADR-009, ADR-024 | Language behavior is specified in *.spec.klisp files checked by a Rust runner that hosts can reuse; CI runs every gate |  |
| [ADR-024](architecture/ADR-024-syntax-text-and-syntax-line.md) | syntax/text and syntax/line turn a form into its source text and line | implemented | 10/10 | ADR-002 | Two compile-time special forms give a form's canonical source text and start line without evaluating it |  |
| [ADR-025](architecture/ADR-025-decode-string-escapes-and-bump-artifact-version.md) | Decode string literal escapes at read time and bump the artifact version | implemented | 8/8 | ADR-001, ADR-006, ADR-010, ADR-023, ADR-024 | Text literals decode the reader's five escapes when read, and stored artifacts move to version 2 |  |
| [ADR-026](architecture/ADR-026-definition-site-macro-hygiene.md) | Definition-site macro hygiene via origin-tagged template symbols | implemented | 8/8 | ADR-002, ADR-003, ADR-023 | Free symbols in macro templates resolve at their definition origin, preventing caller shadowing from hijacking macros |  |
| [ADR-027](architecture/ADR-027-defsig-top-level-function-signatures.md) | Top-level defsig function signatures with rigid type variables | implemented | 8/8 | ADR-003, ADR-018, ADR-019, ADR-020, ADR-021, ADR-023 | Add Haskell-style top-level (defsig name [P...] -> R) signatures with function types and rigid type variables |  |
| [ADR-028](architecture/ADR-028-dialect-aware-free-symbol-discovery.md) | Dialect-aware free-symbol discovery via permissive lowering | proposed | -- | ADR-002, ADR-010, ADR-020, ADR-021, ADR-022, ADR-026 | Add klisp::free_symbols reusing Lower in permissive mode to report unbound value symbols without scope-walker drift |  |
