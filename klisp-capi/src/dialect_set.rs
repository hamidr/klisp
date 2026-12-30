use std::ffi::c_char;

use klisp::ExpansionLimits;
use klisp::{CommandSig, CommandType, OpaqueTypeSpec};
use klisp::{SourceLimits, TypeLimits};

use crate::args::text_arg;
use crate::args::{names_arg, non_empty};
use crate::dialect::{change_builder, klisp_dialect_builder};
use crate::error::klisp_error;
use crate::status::klisp_status;
use crate::type_node::TypeNode;
use crate::types::{klisp_type, type_arg, types_arg};

/// The macro expansion depth a new builder allows, klisp's default
/// `ExpansionLimits::max_depth`.
pub const KLISP_DEFAULT_MAX_EXPANSION_DEPTH: usize = 128;

/// The number of syntax nodes macro expansion may produce under a new
/// builder, klisp's default `ExpansionLimits::max_nodes`. The default
/// expanded nesting limit is `KLISP_DEFAULT_MAX_NESTING`.
pub const KLISP_DEFAULT_MAX_EXPANSION_NODES: usize = 10_000;

/// The maximum number of type-arena nodes and copied-out signature tree nodes
/// a new builder allows per declaration, klisp's default
/// `TypeLimits::max_nodes`.
pub const KLISP_DEFAULT_MAX_TYPE_NODES: usize = 100_000;

/// Sets the largest source, in bytes, and the deepest nesting a declaration
/// may have, for declarations, their includes (combined) and each prelude
/// (`Dialect::with_source_limits`). Each open delimiter and each quote, tag
/// or `#_` discard awaiting its form counts one nesting level. A new
/// builder has `KLISP_DEFAULT_MAX_SOURCE_BYTES` and
/// `KLISP_DEFAULT_MAX_NESTING`. Zero is accepted and refuses every
/// non-empty declaration.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_set_source_limits(
    builder: *mut klisp_dialect_builder,
    max_bytes: usize,
    max_nesting: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            builder.update(|dialect| {
                let limits = SourceLimits {
                    max_bytes,
                    max_nesting,
                    ..dialect.source_limits()
                };
                dialect.with_source_limits(limits)
            });
            Ok(())
        })
    }
}

/// Sets the maximum number of nodes in a declaration's type arena and the
/// maximum expanded tree nodes copied out for a public signature, module
/// export or artifact signature (`Dialect::with_type_limits`). A new builder
/// has `KLISP_DEFAULT_MAX_TYPE_NODES`. Zero is accepted and refuses every
/// declaration.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_set_type_limits(
    builder: *mut klisp_dialect_builder,
    max_nodes: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            let limits = TypeLimits { max_nodes };
            builder.update(|dialect| dialect.with_type_limits(limits));
            Ok(())
        })
    }
}

/// Adds a macro prelude, `len` bytes of UTF-8 klisp source holding
/// `defsyntax` forms, after the preludes added before
/// (`Dialect::prelude`). The text is copied. A malformed prelude is not
/// reported here: every later declaration under a dialect built with it
/// fails with its diagnostic. Invalid UTF-8 or a null `source` with a
/// non-zero `len` returns `KLISP_STATUS_INVALID_ARGUMENT` and adds nothing.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `source` is null or valid for reading `len` bytes. `out_error` is null
/// or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_prelude(
    builder: *mut klisp_dialect_builder,
    source: *const c_char,
    len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            let source = text_arg(source, len, "source")?.to_string();
            builder.update(|dialect| dialect.prelude(source));
            Ok(())
        })
    }
}

/// Adds klisp's core prelude (`->`, `->>`, `as->`, `some->`, `some->>`,
/// `if-let`, `when-let`, `do`, `when`, `for`, `or-fail`, `try-opt`), as
/// `Dialect::with_core_prelude` does.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_core_prelude(
    builder: *mut klisp_dialect_builder,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { add_preludes(builder, out_error, klisp::Dialect::with_core_prelude) }
}

/// Adds klisp's module prelude (`defn`), as `Dialect::with_module_prelude`
/// does.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `out_error` is null or valid for one write.
#[cfg(feature = "modules")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_module_prelude(
    builder: *mut klisp_dialect_builder,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { add_preludes(builder, out_error, klisp::Dialect::with_module_prelude) }
}

/// Adds klisp's standard prelude slices for this build's features: `pred`,
/// the core prelude and, with `modules`, the module prelude, as
/// `Dialect::with_standard_prelude` does.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_standard_prelude(
    builder: *mut klisp_dialect_builder,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe { add_preludes(builder, out_error, klisp::Dialect::with_standard_prelude) }
}

/// # Safety
///
/// As for `klisp_dialect_builder_add_core_prelude`.
unsafe fn add_preludes(
    builder: *mut klisp_dialect_builder,
    out_error: *mut *mut klisp_error,
    add: fn(klisp::Dialect) -> klisp::Dialect,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            builder.update(add);
            Ok(())
        })
    }
}

/// Sets the macro expansion bounds (`Dialect::with_expansion_limits`): the
/// deepest nesting of macro calls expanding inside one another, the number
/// of syntax nodes expansion may produce, and the delimiter nesting of the
/// expanded form. A new builder has `KLISP_DEFAULT_MAX_EXPANSION_DEPTH`,
/// `KLISP_DEFAULT_MAX_EXPANSION_NODES` and `KLISP_DEFAULT_MAX_NESTING`.
/// Zero is accepted and refuses every macro use.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_set_expansion_limits(
    builder: *mut klisp_dialect_builder,
    max_depth: usize,
    max_nodes: usize,
    max_nesting: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            let limits = ExpansionLimits {
                max_depth,
                max_nodes,
                max_nesting,
            };
            builder.update(|dialect| dialect.with_expansion_limits(limits));
            Ok(())
        })
    }
}

/// When `forbid` is true, declarations and modules may not define macros
/// with `defsyntax`; the dialect's preludes still expand
/// (`Dialect::forbid_user_macros`). A new builder allows them.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_set_forbid_user_macros(
    builder: *mut klisp_dialect_builder,
    forbid: bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            builder.update(|dialect| dialect.forbid_user_macros(forbid));
            Ok(())
        })
    }
}

/// Reserves `len` names for the host, adding to those reserved before
/// (`Dialect::reserve_names`): name `i` is the `name_lens[i]` UTF-8 bytes
/// at `names[i]`, copied. User source under a dialect built from this
/// builder may use a reserved name but not define or bind it. The arrays
/// may be null when `len` is 0. An empty or invalid UTF-8 name or a null
/// pointer returns `KLISP_STATUS_INVALID_ARGUMENT` and reserves none of
/// the names.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `names` and `name_lens` are null or valid for reading `len` items; each
/// `names[i]` is null or valid for reading `name_lens[i]` bytes.
/// `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_reserve_names(
    builder: *mut klisp_dialect_builder,
    names: *const *const c_char,
    name_lens: *const usize,
    len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            let names = names_arg(names, name_lens, len, "name")?
                .map(|name| {
                    let (what, name) = name?;
                    Ok(non_empty(name, &what)?.to_string())
                })
                .collect::<Result<Vec<_>, klisp_error>>()?;
            builder.update(|dialect| dialect.reserve_names(names));
            Ok(())
        })
    }
}

/// Sets the include loader to klisp's confined file-system loader rooted at
/// the directory named by the `root_len` UTF-8 bytes at `root`
/// (`Dialect::with_fs_loader`), replacing any loader set before. An
/// include then reads the file of that name under `root`; a name with
/// `..`, an absolute name or a symbolic link escaping `root` is refused.
/// The directory is resolved at each include, not here. An empty or
/// invalid UTF-8 root returns `KLISP_STATUS_INVALID_ARGUMENT` and keeps the
/// previous loader.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `root` is null or valid for reading `root_len` bytes. `out_error` is
/// null or valid for one write.
#[cfg(feature = "fs-loader")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_set_fs_loader(
    builder: *mut klisp_dialect_builder,
    root: *const c_char,
    root_len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            let root = non_empty(text_arg(root, root_len, "root")?, "root")?.to_string();
            builder.update(|dialect| dialect.with_fs_loader(root));
            Ok(())
        })
    }
}

/// Registers a host-owned nominal bytes-backed opaque type
/// (`Dialect::opaque_type`): its name is the `name_len` bytes of UTF-8 at
/// `name` (unqualified like `Timestamp` or namespaced like `pg/timestamptz`),
/// `key` opts it into `map` keys and `set` elements, and `ord` opts it into
/// `<`, `>`, `<=`, `>=` lexicographic byte ordering.
///
/// An empty name, invalid UTF-8, invalid klisp type symbol, collision with a
/// built-in type name, duplicate registration, or null `builder` returns
/// `KLISP_STATUS_INVALID_ARGUMENT` and leaves the builder unchanged.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `name` is null or valid for reading `name_len` bytes. `out_error` is null
/// or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_opaque_type(
    builder: *mut klisp_dialect_builder,
    name: *const c_char,
    name_len: usize,
    key: bool,
    ord: bool,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            let name = non_empty(text_arg(name, name_len, "name")?, "name")?.to_string();
            let spec = OpaqueTypeSpec::new(name).with_key(key).with_ord(ord);
            builder.try_update(|dialect| {
                let candidate = dialect.opaque_type(spec);
                candidate
                    .validate_opaque_types()
                    .map_err(|diag| klisp_error::invalid_argument(diag.message))?;
                Ok(candidate)
            })
        })
    }
}

/// Registers a host io command (`Dialect::command`, `io` feature): its
/// name is the `name_len` bytes of UTF-8 at `name`, its parameter types
/// the `len` types in `params`, and its return type `ret`, all copied.
/// `params` may be null when `len` is 0. A function declared under a
/// dialect built from this builder may call the command; its signature
/// then carries `! {io}` and it runs through the step API instead of
/// `klisp_compiled_fn_call`. A command of the same name added again is
/// kept beside the first, as in Rust.
///
/// Each type must describe a command type: an open record inside an
/// option is refused here. Open records (`klisp_type_new_open_record`,
/// `klisp_type_new_any_record`) and `klisp_type_new_any` are allowed only
/// in parameter position, but as in Rust that rule is checked when a
/// declaration uses the dialect, not here: a return type holding one makes
/// every later `declare*` under a dialect built with the command fail with
/// `KLISP_STATUS_DIAGNOSTIC`.
///
/// An empty name, a null `builder`, `ret` or parameter handle, a null
/// pointer with a non-zero length, invalid UTF-8 or a refused type returns
/// `KLISP_STATUS_INVALID_ARGUMENT` and registers nothing.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `name` is null or valid for reading `name_len` bytes. `params` is null
/// or valid for reading `len` pointers, each null or a live type handle.
/// `ret` is null or a live type handle. `out_error` is null or valid for
/// one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_command(
    builder: *mut klisp_dialect_builder,
    name: *const c_char,
    name_len: usize,
    params: *const *const klisp_type,
    len: usize,
    ret: *const klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            let name = non_empty(text_arg(name, name_len, "name")?, "name")?.to_string();
            let params = types_arg(params, len, "params")?
                .iter()
                .enumerate()
                .map(|(index, param)| command_type(param, &format!("params[{index}]")))
                .collect::<Result<Vec<_>, klisp_error>>()?;
            let ret = command_type(&type_arg(ret, "ret")?, "ret")?;
            builder.update(|dialect| dialect.command(CommandSig::new(name, params, ret)));
            Ok(())
        })
    }
}

/// Registers a host io command (`Dialect::command`, `io` feature) tagged with
/// `caps_len` host-defined IO capability labels: capability `i` is the
/// `cap_lens[i]` UTF-8 bytes at `caps[i]`, copied. `params` may be null when
/// `len` is 0; `caps` and `cap_lens` may be null when `caps_len` is 0 (which
/// registers an untagged, fail-closed command, matching
/// `klisp_dialect_builder_add_command`).
///
/// Capability names must be valid klisp symbols (such as `db/read` or `net`)
/// and must not collide with reserved effect tokens (`io`, `fail`, `|`). An
/// empty, invalid UTF-8, or invalid capability name, or any invalid command
/// argument, returns `KLISP_STATUS_INVALID_ARGUMENT` and registers nothing.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `name` is null or valid for reading `name_len` bytes. `params` is null
/// or valid for reading `len` pointers, each null or a live type handle.
/// `ret` is null or a live type handle. `caps` and `cap_lens` are null or
/// valid for reading `caps_len` items; each `caps[i]` is null or valid for
/// reading `cap_lens[i]` bytes. `out_error` is null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_command_with_capabilities(
    builder: *mut klisp_dialect_builder,
    name: *const c_char,
    name_len: usize,
    params: *const *const klisp_type,
    len: usize,
    ret: *const klisp_type,
    caps: *const *const c_char,
    cap_lens: *const usize,
    caps_len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            let name = non_empty(text_arg(name, name_len, "name")?, "name")?.to_string();
            let params = types_arg(params, len, "params")?
                .iter()
                .enumerate()
                .map(|(index, param)| command_type(param, &format!("params[{index}]")))
                .collect::<Result<Vec<_>, klisp_error>>()?;
            let ret = command_type(&type_arg(ret, "ret")?, "ret")?;
            let caps = names_arg(caps, cap_lens, caps_len, "cap")?
                .map(|cap| {
                    let (what, cap) = cap?;
                    validate_io_capability(non_empty(cap, &what)?, &what)
                })
                .collect::<Result<Vec<_>, klisp_error>>()?;
            let sig = CommandSig::new(name, params, ret).with_io_capabilities(caps);
            builder.update(|dialect| dialect.command(sig));
            Ok(())
        })
    }
}

/// Registers a named host effect capability (`Dialect::effect` /
/// `Dialect::io_capability`): its name is the `name_len` UTF-8 bytes at `name`,
/// copied. Capability names must be valid klisp symbols (such as `db/read` or
/// `net`) and must not collide with reserved effect tokens (`io`, `fail`, `|`).
///
/// Operations belonging to this effect can be registered with
/// `klisp_dialect_builder_add_effect_op`. An empty, invalid UTF-8, or invalid
/// capability name, or a null `builder`, returns `KLISP_STATUS_INVALID_ARGUMENT`
/// and leaves the builder unchanged.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `name` is null or valid for reading `name_len` bytes. `out_error` is null
/// or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_effect(
    builder: *mut klisp_dialect_builder,
    name: *const c_char,
    name_len: usize,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            let name = validate_io_capability(
                non_empty(text_arg(name, name_len, "name")?, "name")?,
                "name",
            )?;
            builder.update(|dialect| dialect.effect(name, |e| e));
            Ok(())
        })
    }
}

/// Registers a host IO operation belonging to the named effect `effect_name`
/// (`Dialect::effect` + `EffectBuilder::op`): `effect_name` is registered in
/// the dialect's IO capabilities and attached to the operation's `io_caps`.
/// The operation's name is the `op_name_len` UTF-8 bytes at `op_name`, its
/// parameter types are the `len` types in `params` (`params` may be null when
/// `len` is 0), and its return type is `ret`, all copied.
///
/// `effect_name` must be a valid IO capability symbol (not `io`, `fail`, or
/// `|`). Parameter and return type rules match
/// `klisp_dialect_builder_add_command`. Any invalid argument returns
/// `KLISP_STATUS_INVALID_ARGUMENT` and leaves the builder unchanged.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `effect_name` is null or valid for reading `effect_name_len` bytes.
/// `op_name` is null or valid for reading `op_name_len` bytes. `params` is
/// null or valid for reading `len` pointers, each null or a live type handle.
/// `ret` is null or a live type handle. `out_error` is null or valid for one
/// write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_effect_op(
    builder: *mut klisp_dialect_builder,
    effect_name: *const c_char,
    effect_name_len: usize,
    op_name: *const c_char,
    op_name_len: usize,
    params: *const *const klisp_type,
    len: usize,
    ret: *const klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            let effect_name = validate_io_capability(
                non_empty(
                    text_arg(effect_name, effect_name_len, "effect_name")?,
                    "effect_name",
                )?,
                "effect_name",
            )?;
            let op_name =
                non_empty(text_arg(op_name, op_name_len, "op_name")?, "op_name")?.to_string();
            let params = types_arg(params, len, "params")?
                .iter()
                .enumerate()
                .map(|(index, param)| command_type(param, &format!("params[{index}]")))
                .collect::<Result<Vec<_>, klisp_error>>()?;
            let ret = command_type(&type_arg(ret, "ret")?, "ret")?;
            builder.update(|dialect| {
                dialect.effect(effect_name, |e| e.op(CommandSig::new(op_name, params, ret)))
            });
            Ok(())
        })
    }
}

fn validate_io_capability(cap: &str, what: &str) -> Result<String, klisp_error> {
    klisp::Dialect::new()
        .io_capability(cap)
        .validate_io_capabilities()
        .map_err(|diag| klisp_error::invalid_argument(format!("{what}: {}", diag.message)))?;
    Ok(cap.to_string())
}

/// Registers a host pipe stream source (`Dialect::pipe_source`, `pipe`
/// feature): its name is the `name_len` bytes of UTF-8 at `name`, its
/// parameter types the `len` types in `params`, and its stream element type
/// `element`, all copied. `params` may be null when `len` is 0. A function
/// declared under a dialect built from this builder may call the source as a
/// pure constructor returning `(pipe element)`.
///
/// # Safety
///
/// `builder` is null or a live builder handle no other call uses meanwhile.
/// `name` is null or valid for reading `name_len` bytes. `params` is null
/// or valid for reading `len` pointers, each null or a live type handle.
/// `element` is null or a live type handle. `out_error` is null or valid for
/// one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klisp_dialect_builder_add_pipe_source(
    builder: *mut klisp_dialect_builder,
    name: *const c_char,
    name_len: usize,
    params: *const *const klisp_type,
    len: usize,
    element: *const klisp_type,
    out_error: *mut *mut klisp_error,
) -> klisp_status {
    unsafe {
        change_builder(builder, out_error, |builder| {
            let name = non_empty(text_arg(name, name_len, "name")?, "name")?.to_string();
            let params = types_arg(params, len, "params")?
                .iter()
                .enumerate()
                .map(|(index, param)| command_type(param, &format!("params[{index}]")))
                .collect::<Result<Vec<_>, klisp_error>>()?;
            let element = command_type(&type_arg(element, "element")?, "element")?;
            builder.update(|dialect| dialect.pipe_source(CommandSig::new(name, params, element)));
            Ok(())
        })
    }
}

pub(crate) fn command_type(node: &TypeNode, what: &str) -> Result<CommandType, klisp_error> {
    node.to_command()
        .map_err(|reason| klisp_error::invalid_argument(format!("{what}: {reason}")))
}

#[cfg(test)]
#[path = "command_tests.rs"]
mod command_tests;
