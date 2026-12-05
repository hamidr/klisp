# klisp

An embeddable, sandboxed Clojure-like Lisp whose scripts describe effects as
values that a Rust host executes, journals and resumes.

## Language

**Effect**:
A named set of operations a script may perform without knowing how they are
answered; the effects are io, fail and option, and scripts cannot declare more.
_Avoid_: side effect, capability, action

**Handler**:
The part of a script that recovers from a failure raised by the code it encloses;
the host is the handler for io.
_Avoid_: interceptor, catcher

**Command**:
An io operation answered by the host rather than by a handler.
_Avoid_: call, request, action

**Subject**:
The pipe or IO action a combinator transforms; the value a chain carries from
one step to the next. Plain lists have no subject.
_Avoid_: target, receiver, input
