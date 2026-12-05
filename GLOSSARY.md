# klisp

An embeddable, sandboxed Clojure-like Lisp whose scripts describe effects as
values that a Rust host executes, journals and resumes.

## Language

**Effect**:
A named set of operations a script may perform without knowing how they are
answered; io, fail, option and emit are predeclared, and scripts may declare more.
_Avoid_: side effect, capability, action

**Handler**:
The part of a script that answers an effect's operations for the code it encloses,
resuming that code at most once.
_Avoid_: interceptor, catcher

**Command**:
An io operation answered by the host rather than by a handler.
_Avoid_: call, request, action

**Subject**:
The pipe or IO action a combinator transforms; the value a chain carries from
one step to the next. Plain lists have no subject.
_Avoid_: target, receiver, input
