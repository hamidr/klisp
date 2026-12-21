use super::TypeError;
use crate::ast::Pos;
use crate::builtins::Builtin;
use crate::types::NameId;
use crate::types::{TypeArena, TypeId, TypeNode};
use std::collections::BTreeSet;

pub(super) fn is_equatable_id(arena: &TypeArena, root: TypeId) -> bool {
    is_equatable_inner(arena, root, false)
}

pub(super) fn is_equatable_open_id(arena: &TypeArena, root: TypeId) -> bool {
    is_equatable_inner(arena, root, true)
}

fn is_equatable_inner(arena: &TypeArena, root: TypeId, allow_open: bool) -> bool {
    let mut stack = vec![root];
    let mut visited: BTreeSet<TypeId> = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        match arena.node(id) {
            TypeNode::Var(_)
            | TypeNode::Int
            | TypeNode::Float
            | TypeNode::Bool
            | TypeNode::Text
            | TypeNode::Bytes
            | TypeNode::Dyn
            | TypeNode::Char
            | TypeNode::Unit
            | TypeNode::Opaque(_) => {}
            TypeNode::List(e) | TypeNode::Set(e) | TypeNode::Option(e) => stack.push(e),
            TypeNode::Map(k, v) | TypeNode::Result(k, v) => {
                stack.push(v);
                stack.push(k);
            }
            TypeNode::Tuple { start, len } => {
                for &e in arena.type_slice(start, len) {
                    stack.push(e);
                }
            }
            TypeNode::Record { start, len, tail } => {
                if !allow_open && tail != u32::MAX {
                    return false;
                }
                for &(_, v) in arena.field_slice(start, len) {
                    stack.push(v);
                }
            }
            TypeNode::Enum { start, len, .. } => {
                for &(_, p) in arena.variant_slice(start, len) {
                    if p != u32::MAX {
                        stack.push(TypeId(p));
                    }
                }
            }
            TypeNode::Skolem(..) => return false,
            TypeNode::Fn { .. } => return false,
            TypeNode::Pipe(..) => return false,
        }
    }
    true
}

pub(super) fn validate_command_sigs(
    commands: &[crate::io::CommandSig],
    pipe_sources: &[crate::io::CommandSig],
    pure_fns: &[crate::io::CommandSig],
    aliases: &crate::lower::TypeAliases,
    pos: Pos,
) -> Result<(), TypeError> {
    let lookup = |name: &str| aliases.opaque_key_flag(name);
    for sig in commands {
        if let Err(msg) = sig
            .validate("command")
            .and_then(|()| sig.validate_opaque_types("command", lookup))
        {
            return Err(TypeError {
                msg,
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
    }
    for sig in pipe_sources {
        if let Err(msg) = sig
            .validate("pipe source")
            .and_then(|()| sig.validate_opaque_types("pipe source", lookup))
        {
            return Err(TypeError {
                msg,
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
        if !sig.io_caps.is_empty() {
            return Err(TypeError {
                msg: format!(
                    "pipe source `{}` cannot declare IO capabilities (pipe sources are pure at call time)",
                    sig.name
                ),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
    }
    let mut seen_pure: BTreeSet<&str> = BTreeSet::new();
    for sig in pure_fns {
        if let Err(msg) = sig
            .validate("pure host function")
            .and_then(|()| sig.validate_opaque_types("pure host function", lookup))
        {
            return Err(TypeError {
                msg,
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
        if !sig.io_caps.is_empty() {
            return Err(TypeError {
                msg: format!(
                    "pure host function `{}` cannot declare IO capabilities",
                    sig.name
                ),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
        if !seen_pure.insert(sig.name.as_str()) {
            return Err(TypeError {
                msg: format!("duplicate pure host function `{}`", sig.name),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
        if Builtin::from_name(&sig.name).is_some() {
            return Err(TypeError {
                msg: format!("pure host function `{}` conflicts with builtin", sig.name),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
        if commands.iter().any(|c| c.name == sig.name) {
            return Err(TypeError {
                msg: format!(
                    "pure host function `{}` conflicts with registered command",
                    sig.name
                ),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
        if pipe_sources.iter().any(|c| c.name == sig.name) {
            return Err(TypeError {
                msg: format!(
                    "pure host function `{}` conflicts with registered pipe source",
                    sig.name
                ),
                pos,
                def_idx: None,
                kind: crate::diag::DiagnosticKind::Type,
            });
        }
    }
    Ok(())
}

enum PathStep {
    Field(NameId),
    Variant(NameId, NameId),
}

fn wrap_path(arena: &TypeArena, path: &[PathStep], mut msg: String) -> String {
    for step in path.iter().rev() {
        match *step {
            PathStep::Field(name) => {
                msg = format!("field `:{}`: {msg}", arena.name(name));
            }
            PathStep::Variant(ename, tag) => {
                msg = format!("variant `{}/{}`: {msg}", arena.name(ename), arena.name(tag));
            }
        }
    }
    msg
}

fn check_boundary_key_type_id(
    arena: &TypeArena,
    aliases: &crate::lower::TypeAliases,
    k: TypeId,
    what: &str,
    allowed_open: Option<&BTreeSet<u32>>,
) -> Result<(), String> {
    match arena.node(k) {
        TypeNode::Int | TypeNode::Bool | TypeNode::Text | TypeNode::Bytes => Ok(()),
        TypeNode::Opaque(n) if aliases.opaque_is_key(arena.name(n)) => Ok(()),
        TypeNode::Opaque(n) => Err(format!(
            "{what} `{}` in open-record command argument is not opted in as a key",
            arena.name(n)
        )),
        TypeNode::Enum { name, .. } if aliases.enum_is_key(arena.name(name)) => Ok(()),
        TypeNode::Enum { name, .. } => Err(format!(
            "{what} `{}` in open-record command argument is not opted in as a key",
            arena.name(name)
        )),
        TypeNode::Var(id) if allowed_open.is_some_and(|s| s.contains(&id)) => Ok(()),
        TypeNode::Var(_) => Err(format!(
            "{what} in open-record command argument has an unresolved type variable; add a type annotation"
        )),
        _ => Err(format!(
            "{what} `{}` in open-record command argument is not boundary-serializable",
            arena.render_type_for_diagnostic(k)
        )),
    }
}

fn check_boundary_value_type_id(
    arena: &TypeArena,
    aliases: &crate::lower::TypeAliases,
    root: TypeId,
    allowed_open: Option<&BTreeSet<u32>>,
) -> Result<(), String> {
    enum Frame {
        Enter(TypeId),
        PushPath(PathStep),
        PopPath,
    }

    let mut stack = vec![Frame::Enter(root)];
    let mut path: Vec<PathStep> = Vec::new();
    let mut visited: BTreeSet<TypeId> = BTreeSet::new();

    while let Some(frame) = stack.pop() {
        match frame {
            Frame::PushPath(step) => path.push(step),
            Frame::PopPath => {
                path.pop();
            }
            Frame::Enter(id) => {
                if !visited.insert(id) {
                    continue;
                }
                let err = match arena.node(id) {
                    TypeNode::Int
                    | TypeNode::Float
                    | TypeNode::Bool
                    | TypeNode::Text
                    | TypeNode::Bytes
                    | TypeNode::Dyn
                    | TypeNode::Unit => None,
                    TypeNode::Opaque(n) => {
                        let name = arena.name(n);
                        if aliases.is_script_opaque(name)
                            && !aliases.alias_is_concrete_boundary(name)
                        {
                            Some(format!(
                                "opaque type `{name}` in open-record command argument is not boundary-serializable"
                            ))
                        } else {
                            None
                        }
                    }
                    TypeNode::Var(v) if allowed_open.is_some_and(|s| s.contains(&v)) => None,
                    TypeNode::Var(_) => Some(
                        "open-record command argument contains an unresolved type variable; add a type annotation"
                            .to_string(),
                    ),
                    TypeNode::Option(inner) | TypeNode::List(inner) => {
                        stack.push(Frame::Enter(inner));
                        None
                    }
                    TypeNode::Result(ok, err) => {
                        stack.push(Frame::Enter(err));
                        stack.push(Frame::Enter(ok));
                        None
                    }
                    TypeNode::Tuple { start, len } => {
                        if len < 2 {
                            Some(format!(
                                "tuple `{}` in open-record command argument must have at least 2 elements",
                                arena.render_type_for_diagnostic(id)
                            ))
                        } else {
                            for &item in arena.type_slice(start, len).iter().rev() {
                                stack.push(Frame::Enter(item));
                            }
                            None
                        }
                    }
                    TypeNode::Map(k, v) => {
                        if let Err(e) =
                            check_boundary_key_type_id(arena, aliases, k, "map key", allowed_open)
                        {
                            Some(e)
                        } else {
                            stack.push(Frame::Enter(v));
                            None
                        }
                    }
                    TypeNode::Set(k) => {
                        check_boundary_key_type_id(arena, aliases, k, "set element", allowed_open)
                            .err()
                    }
                    TypeNode::Record { start, len, .. } => {
                        for &(fname, v) in arena.field_slice(start, len).iter().rev() {
                            stack.push(Frame::PopPath);
                            stack.push(Frame::Enter(v));
                            stack.push(Frame::PushPath(PathStep::Field(fname)));
                        }
                        None
                    }
                    TypeNode::Enum { name, start, len } => {
                        if len == 0 {
                            Some(format!(
                                "enum `{}` in open-record command argument must have at least one variant",
                                arena.name(name)
                            ))
                        } else {
                            for &(tag, payload) in arena.variant_slice(start, len).iter().rev() {
                                if payload != u32::MAX {
                                    stack.push(Frame::PopPath);
                                    stack.push(Frame::Enter(TypeId(payload)));
                                    stack.push(Frame::PushPath(PathStep::Variant(name, tag)));
                                }
                            }
                            None
                        }
                    }
                    TypeNode::Skolem(_, name) => Some(format!(
                        "type variable `{}` in open-record command argument is not boundary-serializable",
                        arena.name(name)
                    )),
                    TypeNode::Char => Some(
                        "`char` values are not boundary-serializable in open-record command arguments"
                            .to_string(),
                    ),
                    TypeNode::Fn { .. } => Some(
                        "function values are not boundary-serializable in open-record command arguments"
                            .to_string(),
                    ),
                    TypeNode::Pipe(..) => Some(
                        "`pipe` handles are not boundary-serializable in open-record command arguments"
                            .to_string(),
                    ),
                };
                if let Some(msg) = err {
                    return Err(wrap_path(arena, &path, msg));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn check_boundary_record_type_id(
    arena: &TypeArena,
    aliases: &crate::lower::TypeAliases,
    t: TypeId,
    allowed_open: Option<&BTreeSet<u32>>,
) -> Result<(), String> {
    match arena.node(t) {
        TypeNode::Var(id) if allowed_open.is_some_and(|s| s.contains(&id)) => Ok(()),
        TypeNode::Record { .. } => check_boundary_value_type_id(arena, aliases, t, allowed_open),
        _ => Err(format!(
            "open-record command parameter expects a record, found {}",
            arena.render_type_for_diagnostic(t)
        )),
    }
}

pub(super) fn check_any_command_value_type_id(
    arena: &TypeArena,
    aliases: &crate::lower::TypeAliases,
    root: TypeId,
) -> Result<(), String> {
    enum Frame {
        Enter(TypeId),
        PushPath(PathStep),
        PopPath,
    }

    let mut stack = vec![Frame::Enter(root)];
    let mut path: Vec<PathStep> = Vec::new();
    let mut visited: BTreeSet<TypeId> = BTreeSet::new();

    while let Some(frame) = stack.pop() {
        match frame {
            Frame::PushPath(step) => path.push(step),
            Frame::PopPath => {
                path.pop();
            }
            Frame::Enter(id) => {
                if !visited.insert(id) {
                    continue;
                }
                let err = match arena.node(id) {
                    TypeNode::Int
                    | TypeNode::Float
                    | TypeNode::Bool
                    | TypeNode::Text
                    | TypeNode::Bytes
                    | TypeNode::Dyn
                    | TypeNode::Char
                    | TypeNode::Unit
                    | TypeNode::Var(_) => None,
                    TypeNode::Opaque(n) => {
                        let name = arena.name(n);
                        if aliases.is_script_opaque(name)
                            && !aliases.alias_is_concrete_boundary(name)
                        {
                            Some(format!(
                                "opaque type `{name}` in `any` command argument is not serializable"
                            ))
                        } else {
                            None
                        }
                    }
                    TypeNode::Option(inner) | TypeNode::List(inner) => {
                        stack.push(Frame::Enter(inner));
                        None
                    }
                    TypeNode::Result(ok, err) => {
                        stack.push(Frame::Enter(err));
                        stack.push(Frame::Enter(ok));
                        None
                    }
                    TypeNode::Tuple { start, len } => {
                        if len < 2 {
                            Some(format!(
                                "tuple `{}` in `any` command argument must have at least 2 elements",
                                arena.render_type_for_diagnostic(id)
                            ))
                        } else {
                            for &item in arena.type_slice(start, len).iter().rev() {
                                stack.push(Frame::Enter(item));
                            }
                            None
                        }
                    }
                    TypeNode::Map(k, v) => match arena.node(k) {
                        TypeNode::Int
                        | TypeNode::Bool
                        | TypeNode::Text
                        | TypeNode::Bytes
                        | TypeNode::Char
                        | TypeNode::Var(_) => {
                            stack.push(Frame::Enter(v));
                            None
                        }
                        TypeNode::Opaque(n) if aliases.opaque_is_key(arena.name(n)) => {
                            stack.push(Frame::Enter(v));
                            None
                        }
                        TypeNode::Enum { name, .. } if aliases.enum_is_key(arena.name(name)) => {
                            stack.push(Frame::Enter(v));
                            None
                        }
                        _ => Some(format!(
                            "map key `{}` in `any` command argument is not serializable",
                            arena.render_type_for_diagnostic(k)
                        )),
                    },
                    TypeNode::Set(k) => match arena.node(k) {
                        TypeNode::Int
                        | TypeNode::Bool
                        | TypeNode::Text
                        | TypeNode::Bytes
                        | TypeNode::Char
                        | TypeNode::Var(_) => None,
                        TypeNode::Opaque(n) if aliases.opaque_is_key(arena.name(n)) => None,
                        TypeNode::Enum { name, .. } if aliases.enum_is_key(arena.name(name)) => {
                            None
                        }
                        _ => Some(format!(
                            "set element `{}` in `any` command argument is not serializable",
                            arena.render_type_for_diagnostic(k)
                        )),
                    },
                    TypeNode::Record { start, len, .. } => {
                        for &(fname, v) in arena.field_slice(start, len).iter().rev() {
                            stack.push(Frame::PopPath);
                            stack.push(Frame::Enter(v));
                            stack.push(Frame::PushPath(PathStep::Field(fname)));
                        }
                        None
                    }
                    TypeNode::Enum { name, start, len } => {
                        if len == 0 {
                            Some(format!(
                                "enum `{}` in `any` command argument must have at least one variant",
                                arena.name(name)
                            ))
                        } else {
                            for &(tag, payload) in arena.variant_slice(start, len).iter().rev() {
                                if payload != u32::MAX {
                                    stack.push(Frame::PopPath);
                                    stack.push(Frame::Enter(TypeId(payload)));
                                    stack.push(Frame::PushPath(PathStep::Variant(name, tag)));
                                }
                            }
                            None
                        }
                    }
                    TypeNode::Skolem(_, name) => Some(format!(
                        "type variable `{}` is not allowed in `any` command arguments",
                        arena.name(name)
                    )),
                    TypeNode::Fn { .. } => {
                        Some("function values are not allowed in `any` command arguments".into())
                    }
                    TypeNode::Pipe(..) => {
                        Some("`pipe` handles are not allowed in `any` command arguments".into())
                    }
                };
                if let Some(msg) = err {
                    return Err(wrap_path(arena, &path, msg));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn clojure_hint(name: &str) -> Option<String> {
    match name {
        "defn" | "defn-" => {
            return Some("declare a function with `(fn [params] body)`".to_string());
        }
        "def" => {
            #[cfg(feature = "modules")]
            return Some(
                "declare a module function at the top level with `(def name (fn [params] body))`"
                    .to_string(),
            );
            #[cfg(not(feature = "modules"))]
            return Some("declare a function with `(fn [params] body)`".to_string());
        }
        "reduce" => return Some("did you mean `fold`?".to_string()),
        "first" => return Some("did you mean `car`?".to_string()),
        "rest" => return Some("did you mean `cdr`?".to_string()),
        "nil?" => return Some("did you mean `is-nil`?".to_string()),
        _ => {}
    }
    let kebab = name.trim_end_matches('?').replace('_', "-");
    if kebab != name && Builtin::from_name(&kebab).is_some() {
        return Some(format!("did you mean `{kebab}`?"));
    }
    None
}
