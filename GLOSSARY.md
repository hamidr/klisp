# klisp

An embeddable, sandboxed Clojure-like Lisp whose scripts describe effects as
values that a Rust host executes, journals and resumes.

## Language

**Host**:
The program that embeds klisp: it chooses the dialect, declares functions, calls them
and answers their commands. A host may be written in Rust or in another language.
_Avoid_: embedder, client, application

**Effect**:
A named set of operations a script may perform without knowing how they are
answered; the built-in effects are io (which hosts may group into named
capabilities via `Dialect::effect`), fail, and option, and scripts cannot
declare new effects.
_Avoid_: side effect, capability, action

**Handler**:
The part of a script that intercepts an effect raised by the code it encloses:
`recover` for `fail`, and `with` for named host IO operations; unhandled IO
operations fall through to the host.
_Avoid_: interceptor, catcher

**Command**:
An io operation emitted by a script and answered either by an enclosing `with`
handler or by the host.
_Avoid_: call, request, action

**Spec**:
An executable statement of klisp behavior, written in klisp: the definitions and host
answers given, the call made, and the outcome that must follow.
_Avoid_: test case, scenario, example

**Scripted journal**:
The commands a spec expects a script to issue, in order, each with the answer the host
gives; a different command or order fails the spec.
_Avoid_: mock, fake, recording

**Stub**:
A function a spec supplies to answer a command any number of times, in any order.
_Avoid_: mock, fake

**Subject**:
The pipe or IO action a combinator transforms; the value a chain carries from
one step to the next. Plain lists have no subject.
_Avoid_: target, receiver, input

**Lazy expression**:
A pure expression written as `'expr` whose value is computed at most once, the first
time something needs it, and is indistinguishable from computing it eagerly.
_Avoid_: thunk, promise, delay

**Force**:
To compute a lazy expression's value because something needs it; a host never
receives an unforced lazy expression.
_Avoid_: evaluate, realize, unwrap

**Eager script**:
A script that contains no lazy expression anywhere; it must run as fast as if lazy
expressions did not exist in the language.
_Avoid_: strict script, non-lazy script

**Opaque type**:
A nominal type whose representation is hidden outside its owner: either a host
(which alone constructs and inspects its bytes) or the defining script file
(which alone constructs and matches it).
_Avoid_: extern type, custom handle, boxed type
