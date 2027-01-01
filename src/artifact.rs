use crate::ast::Pos;
use crate::builtins::Builtin;
use crate::bytecode::{Chunk, ChunkSet, Op, PatRule, PatRuleNode};
use crate::edn_codec::{
    decode_with, find_field, unescape_str, write_char, write_float, write_str, write_with, Build,
    DecodeWalk, Level, Read, ValueReader, ValueWriter,
};
use crate::edn_codec::{
    key_matches, open_value_text, read_edn_level, write_key, write_record_key, EdnDialect,
};
use crate::eval::Program;
use crate::eval::{CallFrame, FinallyPending, HandlerFrame};
use crate::host_pure::HostPureFn;
use crate::io::{CachedSnapshot, CommandSig, CommandType, IoCache, Journal};
use crate::signature::{BoundaryType, Effects, KeyType, Signature};
use crate::stored_text::{read_stored_form, StoredForm, StoredTextError};
use crate::syntax::SourceLimits;
use crate::value::Value;
use crate::value::{Callable, Func, LazyState, LazyVal};
use crate::value::{Children, Key};
use crate::value::{
    Pipe, PipeHead, PipeNode, PipeStage, PipeTerminal, PipeVal, StageArg, StageArgReader,
};
use crate::{CompiledFn, Diagnostic, Dialect, OpaqueTypeSpec};
use clojure_reader::parse::{Node, NodeKind};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex};

const ARTIFACT_VERSION: i64 = 7;
const CACHE_VERSION: i64 = 3;

/// Error returned when decoding a serialized bytecode artifact or [`IoCache`] snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArtifactError {
    TooLarge,
    Parse(String),
    UnsupportedVersion(i64),
    InvalidFormat(String),
}

impl fmt::Display for ArtifactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArtifactError::TooLarge => write!(f, "artifact exceeds maximum byte length"),
            ArtifactError::Parse(msg) => write!(f, "artifact parse error: {msg}"),
            ArtifactError::UnsupportedVersion(v) => {
                write!(f, "unsupported artifact format version {v}")
            }
            ArtifactError::InvalidFormat(msg) => write!(f, "invalid artifact format: {msg}"),
        }
    }
}

impl std::error::Error for ArtifactError {}

/// Metadata extracted from a serialized [`CompiledFn`] artifact without
/// decoding bytecode chunks or enforcing the current artifact version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactFallbackInfo {
    /// Macro-free expanded klisp source recorded in the artifact.
    pub expanded: String,
    /// Boundary signature recorded in the artifact.
    pub signature: Signature,
    /// Host IO commands declared by the artifact.
    pub commands: Vec<CommandSig>,
    /// Host pipe sources declared by the artifact.
    pub pipe_sources: Vec<CommandSig>,
    /// Pure host functions declared by the artifact.
    pub host_pure_fns: Vec<CommandSig>,
    /// Literal-specialized host IO command names declared by the artifact.
    pub specialized_commands: Vec<String>,
    /// Host opaque types declared by the artifact.
    pub opaque_types: Vec<OpaqueTypeSpec>,
    /// External function signatures referenced by the artifact.
    pub externs: Vec<(String, Signature)>,
}

/// Error returned by [`recompile_artifact`] and [`recompile_artifact_with`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ArtifactRecompileError {
    /// Failed to parse or decode fallback metadata from the artifact text.
    Artifact(ArtifactError),
    /// A command, pipe source, or pure host function required by the artifact
    /// is missing from the target [`Dialect`].
    MissingCapability { kind: &'static str, name: String },
    /// A command, pipe source, or pure host function in the target [`Dialect`]
    /// has a different [`CommandSig`] than recorded in the artifact.
    CapabilityMismatch {
        kind: &'static str,
        name: String,
        expected: Box<CommandSig>,
        found: Box<CommandSig>,
    },
    /// An opaque type in the target [`Dialect`] has different `key`/`ord` flags
    /// than recorded in the artifact.
    OpaqueTypeMismatch {
        name: String,
        expected: OpaqueTypeSpec,
        found: OpaqueTypeSpec,
    },
    /// Recompiling `:expanded` against the target [`Dialect`] failed.
    Compile(Diagnostic),
    /// Recompiling `:expanded` produced a different [`Signature`] than stored
    /// in the artifact.
    SignatureMismatch {
        stored: Box<Signature>,
        recompiled: Box<Signature>,
    },
}

impl fmt::Display for ArtifactRecompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArtifactRecompileError::Artifact(err) => write!(f, "{err}"),
            ArtifactRecompileError::MissingCapability { kind, name } => {
                write!(f, "missing {kind} `{name}` in dialect")
            }
            ArtifactRecompileError::CapabilityMismatch {
                kind,
                name,
                expected,
                found,
            } => write!(
                f,
                "{kind} `{name}` signature mismatch: artifact recorded {expected:?}, dialect has {found:?}"
            ),
            ArtifactRecompileError::OpaqueTypeMismatch {
                name,
                expected,
                found,
            } => write!(
                f,
                "opaque type `{name}` mismatch: artifact recorded key={} ord={}, dialect has key={} ord={}",
                expected.is_key(),
                expected.is_ord(),
                found.is_key(),
                found.is_ord(),
            ),
            ArtifactRecompileError::Compile(diag) => {
                write!(f, "artifact recompilation failed: {}", diag.message)
            }
            ArtifactRecompileError::SignatureMismatch { stored, recompiled } => write!(
                f,
                "recompiled signature `{recompiled}` does not match stored signature `{stored}`"
            ),
        }
    }
}

impl std::error::Error for ArtifactRecompileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ArtifactRecompileError::Artifact(err) => Some(err),
            _ => None,
        }
    }
}

pub(crate) fn fn_to_text(f: &CompiledFn) -> String {
    let mut out = String::new();
    out.push_str("{:version ");
    out.push_str(&ARTIFACT_VERSION.to_string());
    out.push_str(" :name ");
    write_str(&mut out, f.name());
    out.push_str(" :expanded ");
    write_str(&mut out, f.artifact_expanded());
    out.push_str(" :signature ");
    write_signature(&mut out, &f.signature);
    if !f.program.externs.is_empty() {
        out.push_str(" :externs [");
        for (i, (ext_name, ext_sig)) in f.program.externs.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str("{:name ");
            write_str(&mut out, ext_name);
            out.push_str(" :sig ");
            write_signature(&mut out, ext_sig);
            out.push('}');
        }
        out.push(']');
    }
    {
        out.push_str(" :commands [");
        for (i, cmd) in f.program.commands.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            write_cmd_sig(&mut out, cmd);
        }
        out.push(']');
    }
    if !f.program.pipe_sources.is_empty() {
        out.push_str(" :pipe_sources [");
        for (i, src) in f.program.pipe_sources.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            write_cmd_sig(&mut out, src);
        }
        out.push(']');
    }
    if !f.program.host_pure_fns.is_empty() {
        out.push_str(" :host_pure_fns [");
        for (i, pf) in f.program.host_pure_fns.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            write_cmd_sig(&mut out, pf);
        }
        out.push(']');
    }
    if !f.program.specialized_commands.is_empty() {
        out.push_str(" :specialized_commands [");
        for (i, name) in f.program.specialized_commands.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            write_str(&mut out, name);
        }
        out.push(']');
    }
    if !f.program.opaque_types.is_empty() {
        out.push_str(" :opaque_types [");
        for (i, spec) in f.program.opaque_types.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            write_opaque_type_spec(&mut out, spec);
        }
        out.push(']');
    }
    if !f.program.dyn_schemas.is_empty() {
        out.push_str(" :dyn_schemas [");
        for (i, schema) in f.program.dyn_schemas.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            write_dyn_schema(&mut out, schema);
        }
        out.push(']');
    }
    if !f.program.opaque_codecs.is_empty() {
        out.push_str(" :opaque_codecs [");
        for (i, name) in f.program.opaque_codecs.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            write_str(&mut out, name);
        }
        out.push(']');
    }
    if !f.meta.is_empty() {
        out.push_str(" :meta {");
        for (i, (k, v)) in f.meta.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            write_str(&mut out, k);
            out.push(' ');
            write_const_value(&mut out, v);
        }
        out.push('}');
    }
    out.push_str(" :entry_chunk ");
    out.push_str(&f.program.entry_chunk.to_string());
    out.push_str(" :chunks [");
    for (i, chunk) in f.program.chunks.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_chunk(&mut out, chunk);
    }
    out.push_str("]}");
    out
}

fn write_signature(out: &mut String, sig: &Signature) {
    out.push_str("{:params [");
    for (i, p) in sig.params.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_boundary_type(out, p);
    }
    out.push_str("] :ret ");
    write_boundary_type(out, &sig.ret);
    out.push_str(" :ret_optional ");
    out.push_str(if sig.ret_optional { "true" } else { "false" });
    out.push_str(" :effects {:io ");
    out.push_str(if sig.effects.io { "true" } else { "false" });
    if !sig.effects.io_caps.is_empty() || (sig.effects.io && !sig.effects.io_untagged) {
        out.push_str(" :io-untagged ");
        out.push_str(if sig.effects.io_untagged {
            "true"
        } else {
            "false"
        });
        write_io_caps(out, &sig.effects.io_caps);
    }
    out.push_str(" :fails [");
    for (i, ty) in sig.effects.fails.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_boundary_type(out, ty);
    }
    out.push_str("]}}");
}

fn write_opaque_type_spec(out: &mut String, spec: &OpaqueTypeSpec) {
    out.push_str("{:name ");
    write_str(out, spec.name());
    out.push_str(" :key ");
    out.push_str(if spec.is_key() { "true" } else { "false" });
    out.push_str(" :ord ");
    out.push_str(if spec.is_ord() { "true" } else { "false" });
    out.push('}');
}

fn write_dyn_schema(out: &mut String, root: &crate::decode::DynSchema) {
    use crate::decode::DynSchema;
    enum Task<'a> {
        Enter(&'a DynSchema),
        Raw(&'static str),
        Str(&'a str),
    }

    let mut stack = vec![Task::Enter(root)];
    while let Some(task) = stack.pop() {
        match task {
            Task::Raw(s) => out.push_str(s),
            Task::Str(s) => write_str(out, s),
            Task::Enter(schema) => match schema {
                DynSchema::Int => out.push_str("\"int\""),
                DynSchema::Float => out.push_str("\"float\""),
                DynSchema::Bool => out.push_str("\"bool\""),
                DynSchema::Text => out.push_str("\"text\""),
                DynSchema::Unit => out.push_str("\"unit\""),
                DynSchema::Dyn => out.push_str("\"dyn\""),
                DynSchema::Opaque(name) => {
                    out.push_str("[\"opaque\" ");
                    write_str(out, name);
                    out.push(']');
                }
                DynSchema::Option(inner) => {
                    out.push_str("[\"option\" ");
                    stack.push(Task::Raw("]"));
                    stack.push(Task::Enter(inner));
                }
                DynSchema::List(inner) => {
                    out.push_str("[\"list\" ");
                    stack.push(Task::Raw("]"));
                    stack.push(Task::Enter(inner));
                }
                DynSchema::Map(inner) => {
                    out.push_str("[\"map\" ");
                    stack.push(Task::Raw("]"));
                    stack.push(Task::Enter(inner));
                }
                DynSchema::Tuple(elems) => {
                    out.push_str("[\"tuple\" [");
                    stack.push(Task::Raw("]]"));
                    for (i, elem) in elems.iter().enumerate().rev() {
                        stack.push(Task::Enter(elem));
                        if i > 0 {
                            stack.push(Task::Raw(" "));
                        }
                    }
                }
                DynSchema::Record(fields) => {
                    out.push_str("[\"record\" [");
                    stack.push(Task::Raw("]]"));
                    for (i, (k, v)) in fields.iter().enumerate().rev() {
                        stack.push(Task::Raw("]"));
                        stack.push(Task::Enter(v));
                        stack.push(Task::Raw(" "));
                        stack.push(Task::Str(k));
                        stack.push(Task::Raw("["));
                        if i > 0 {
                            stack.push(Task::Raw(" "));
                        }
                    }
                }
                DynSchema::Enum { name, variants } => {
                    out.push_str("[\"enum\" ");
                    write_str(out, name);
                    out.push_str(" [");
                    stack.push(Task::Raw("]]"));
                    for (i, (tag, payload)) in variants.iter().enumerate().rev() {
                        stack.push(Task::Raw("]"));
                        match payload {
                            Some(p) => stack.push(Task::Enter(p)),
                            None => stack.push(Task::Raw("nil")),
                        }
                        stack.push(Task::Raw(" "));
                        stack.push(Task::Str(tag));
                        stack.push(Task::Raw("["));
                        if i > 0 {
                            stack.push(Task::Raw(" "));
                        }
                    }
                }
            },
        }
    }
}

fn write_key_type(out: &mut String, key: &KeyType) {
    enum Task<'a> {
        Key(&'a KeyType),
        Lit(&'static str),
        Variant(&'a str, Option<&'a KeyType>, bool),
    }
    let mut stack = vec![Task::Key(key)];
    while let Some(task) = stack.pop() {
        match task {
            Task::Lit(s) => out.push_str(s),
            Task::Variant(tag, payload, needs_space) => {
                if needs_space {
                    out.push(' ');
                }
                out.push('[');
                write_str(out, tag);
                out.push(' ');
                match payload {
                    Some(k) => {
                        stack.push(Task::Lit("]"));
                        stack.push(Task::Key(k));
                    }
                    None => out.push_str("nil]"),
                }
            }
            Task::Key(k) => match k {
                KeyType::Int | KeyType::Bool | KeyType::Text | KeyType::Bytes => {
                    write_str(out, k.name());
                }
                KeyType::Opaque(name) => {
                    out.push_str("[\"opaque\" ");
                    write_str(out, name);
                    out.push(']');
                }
                KeyType::ScriptOpaque { name, inner } => {
                    out.push_str("[\"script_opaque\" ");
                    write_str(out, name);
                    out.push(' ');
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Key(inner));
                }
                KeyType::Enum { name, variants } => {
                    out.push_str("[\"enum\" ");
                    write_str(out, name);
                    out.push_str(" [");
                    stack.push(Task::Lit("]]"));
                    for (i, (tag, payload)) in variants.iter().enumerate().rev() {
                        stack.push(Task::Variant(tag, payload.as_ref(), i > 0));
                    }
                }
            },
        }
    }
}

fn write_boundary_type(out: &mut String, ty: &BoundaryType) {
    enum Task<'a> {
        Type(&'a BoundaryType),
        Lit(&'static str),
        Field(&'a str, &'a BoundaryType, bool),
        Variant(&'a str, Option<&'a BoundaryType>, bool),
    }
    let mut stack = vec![Task::Type(ty)];
    while let Some(task) = stack.pop() {
        match task {
            Task::Lit(s) => out.push_str(s),
            Task::Field(k, v, needs_space) => {
                if needs_space {
                    out.push(' ');
                }
                out.push('[');
                write_str(out, k);
                out.push(' ');
                stack.push(Task::Lit("]"));
                stack.push(Task::Type(v));
            }
            Task::Variant(tag, payload, needs_space) => {
                if needs_space {
                    out.push(' ');
                }
                out.push('[');
                write_str(out, tag);
                out.push(' ');
                match payload {
                    Some(v) => {
                        stack.push(Task::Lit("]"));
                        stack.push(Task::Type(v));
                    }
                    None => out.push_str("nil]"),
                }
            }
            Task::Type(ty) => match ty {
                BoundaryType::Int => write_str(out, "int"),
                BoundaryType::Float => write_str(out, "float"),
                BoundaryType::Bool => write_str(out, "bool"),
                BoundaryType::Text => write_str(out, "text"),
                BoundaryType::Bytes => write_str(out, "bytes"),
                BoundaryType::Dyn => write_str(out, "dyn"),
                BoundaryType::Unit => write_str(out, "unit"),
                BoundaryType::Opaque(name) => {
                    out.push_str("[\"opaque\" ");
                    write_str(out, name);
                    out.push(']');
                }
                BoundaryType::ScriptOpaque { name, inner } => {
                    out.push_str("[\"script_opaque\" ");
                    write_str(out, name);
                    out.push(' ');
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Type(inner));
                }
                BoundaryType::Option(inner) => {
                    out.push_str("[\"option\" ");
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Type(inner));
                }
                BoundaryType::Result(ok, err) => {
                    out.push_str("[\"result\" ");
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Type(err));
                    stack.push(Task::Lit(" "));
                    stack.push(Task::Type(ok));
                }
                BoundaryType::List(elem) => {
                    out.push_str("[\"list\" ");
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Type(elem));
                }
                BoundaryType::Tuple(items) => {
                    out.push_str("[\"tuple\" [");
                    stack.push(Task::Lit("]]"));
                    for (i, item) in items.iter().enumerate().rev() {
                        stack.push(Task::Type(item));
                        if i > 0 {
                            stack.push(Task::Lit(" "));
                        }
                    }
                }
                BoundaryType::Map(k, v) => {
                    out.push_str("[\"map\" ");
                    write_key_type(out, k);
                    out.push(' ');
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Type(v));
                }
                BoundaryType::Set(k) => {
                    out.push_str("[\"set\" ");
                    write_key_type(out, k);
                    out.push(']');
                }
                BoundaryType::Record(fields) | BoundaryType::OpenRecord(fields) => {
                    let tag = if matches!(ty, BoundaryType::Record(_)) {
                        "record"
                    } else {
                        "open_record"
                    };
                    out.push('[');
                    write_str(out, tag);
                    out.push_str(" [");
                    stack.push(Task::Lit("]]"));
                    for (i, (k, v)) in fields.iter().enumerate().rev() {
                        stack.push(Task::Field(k, v, i > 0));
                    }
                }
                BoundaryType::Enum { name, variants } => {
                    out.push_str("[\"enum\" ");
                    write_str(out, name);
                    out.push_str(" [");
                    stack.push(Task::Lit("]]"));
                    for (i, (tag, payload)) in variants.iter().enumerate().rev() {
                        stack.push(Task::Variant(tag, payload.as_ref(), i > 0));
                    }
                }
                BoundaryType::Pipe(elem) => {
                    out.push_str("[\"pipe\" ");
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Type(elem));
                }
            },
        }
    }
}

fn write_io_caps(out: &mut String, caps: &BTreeSet<String>) {
    out.push_str(" :io-caps [");
    for (i, cap) in caps.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_str(out, cap);
    }
    out.push(']');
}

fn write_cmd_sig(out: &mut String, sig: &CommandSig) {
    out.push_str("{:name ");
    write_str(out, &sig.name);
    out.push_str(" :params [");
    for (i, p) in sig.params.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_cmd_type(out, p);
    }
    out.push_str("] :ret ");
    write_cmd_type(out, &sig.ret);
    if !sig.io_caps.is_empty() {
        write_io_caps(out, &sig.io_caps);
    }
    out.push('}');
}

fn write_cmd_type(out: &mut String, ty: &CommandType) {
    enum Task<'a> {
        Type(&'a CommandType),
        Lit(&'static str),
        Field(&'a str, &'a CommandType, bool),
    }
    let mut stack = vec![Task::Type(ty)];
    while let Some(task) = stack.pop() {
        match task {
            Task::Lit(s) => out.push_str(s),
            Task::Field(k, v, needs_space) => {
                if needs_space {
                    out.push(' ');
                }
                out.push('[');
                write_str(out, k);
                out.push(' ');
                stack.push(Task::Lit("]"));
                stack.push(Task::Type(v));
            }
            Task::Type(ty) => match ty {
                CommandType::Scalar(b) => {
                    out.push_str("[\"scalar\" ");
                    write_boundary_type(out, b);
                    out.push(']');
                }
                CommandType::Option(b) => {
                    out.push_str("[\"option\" ");
                    write_boundary_type(out, b);
                    out.push(']');
                }
                CommandType::Result(ok, err) => {
                    out.push_str("[\"result\" ");
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Type(err));
                    stack.push(Task::Lit(" "));
                    stack.push(Task::Type(ok));
                }
                CommandType::List(elem) => {
                    out.push_str("[\"list\" ");
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Type(elem));
                }
                CommandType::Map(k, v) => {
                    out.push_str("[\"map\" ");
                    write_key_type(out, k);
                    out.push(' ');
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Type(v));
                }
                CommandType::Tuple(items) => {
                    out.push_str("[\"tuple\" [");
                    stack.push(Task::Lit("]]"));
                    for (i, item) in items.iter().enumerate().rev() {
                        stack.push(Task::Type(item));
                        if i > 0 {
                            stack.push(Task::Lit(" "));
                        }
                    }
                }
                CommandType::Record(fields) | CommandType::OpenRecord(fields) => {
                    let tag = if matches!(ty, CommandType::Record(_)) {
                        "record"
                    } else {
                        "open_record"
                    };
                    out.push('[');
                    write_str(out, tag);
                    out.push_str(" [");
                    stack.push(Task::Lit("]]"));
                    for (i, (k, v)) in fields.iter().enumerate().rev() {
                        stack.push(Task::Field(k, v, i > 0));
                    }
                }
                CommandType::Opaque(name) => {
                    out.push_str("[\"opaque\" ");
                    write_str(out, name);
                    out.push(']');
                }
                CommandType::Any => out.push_str("[\"any\"]"),
            },
        }
    }
}

pub(crate) fn chunks_text(chunks: &[Chunk]) -> String {
    let mut out = String::new();
    out.push('[');
    for (i, chunk) in chunks.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_chunk(&mut out, chunk);
    }
    out.push(']');
    out
}

pub(crate) fn chunks_digest(chunks: &[Chunk]) -> i64 {
    let text = chunks_text(chunks);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    (hash & 0x7fff_ffff_ffff_ffff) as i64
}

fn write_chunk(out: &mut String, chunk: &Chunk) {
    out.push_str("{:params ");
    out.push_str(&chunk.params_count.to_string());
    out.push_str(" :locals ");
    out.push_str(&chunk.locals_count.to_string());
    if chunk.has_effects {
        out.push_str(" :has_effects true");
    }
    out.push_str(" :code [");
    for (i, (op, pos)) in chunk.code.iter().zip(&chunk.positions).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push('[');
        out.push_str(&pos.line.to_string());
        out.push(' ');
        out.push_str(&pos.col.to_string());
        out.push(' ');
        write_op(out, op, &chunk.pools);
        out.push(']');
    }
    out.push_str("]}");
}

fn write_op(out: &mut String, op: &Op, pools: &crate::bytecode::ChunkPools) {
    match op {
        Op::LoadInt(n) => {
            out.push_str("[\"int\" ");
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::LoadFloat(x) => {
            out.push_str("[\"float\" ");
            write_float(out, *x);
            out.push(']');
        }
        Op::LoadBool(b) => {
            out.push_str("[\"bool\" ");
            out.push_str(if *b { "true" } else { "false" });
            out.push(']');
        }
        Op::LoadChar(c) => {
            out.push_str("[\"char\" ");
            write_char(out, *c);
            out.push(']');
        }
        Op::LoadText(idx) => {
            out.push_str("[\"text\" ");
            write_str(out, &pools.strings[*idx as usize]);
            out.push(']');
        }
        Op::LoadUnit => out.push_str("[\"unit\"]"),
        Op::LoadNil => out.push_str("[\"nil\"]"),
        Op::LoadConst(idx) => {
            out.push_str("[\"const\" ");
            write_const_value(out, &pools.consts[*idx as usize]);
            out.push(']');
        }
        Op::LoadLocal(s) => {
            out.push_str("[\"load_local\" ");
            out.push_str(&s.to_string());
            out.push(']');
        }
        Op::MoveLocal(s) => {
            out.push_str("[\"move_local\" ");
            out.push_str(&s.to_string());
            out.push(']');
        }
        Op::StoreLocal(s) => {
            out.push_str("[\"store_local\" ");
            out.push_str(&s.to_string());
            out.push(']');
        }
        Op::LoadGlobal(g) => {
            out.push_str("[\"load_global\" ");
            out.push_str(&g.to_string());
            out.push(']');
        }
        Op::LoadExtern(idx) => {
            out.push_str("[\"load_extern\" ");
            out.push_str(&idx.to_string());
            out.push(']');
        }
        Op::LoadBuiltin(b) => {
            out.push_str("[\"load_builtin\" ");
            write_str(out, b.name());
            out.push(']');
        }
        Op::LoadCommand(idx) => {
            out.push_str("[\"load_command\" ");
            write_str(out, &pools.strings[*idx as usize]);
            out.push(']');
        }
        Op::LoadPipeSource(idx) => {
            out.push_str("[\"load_pipe_source\" ");
            write_str(out, &pools.strings[*idx as usize]);
            out.push(']');
        }
        Op::MakeClosure(idx) | Op::MakeLazy(idx) => {
            let desc = &pools.closures[*idx as usize];
            let is_lazy = matches!(op, Op::MakeLazy(_));
            let has_moves = desc.move_captures.iter().any(|&m| m);
            let tag = match (is_lazy, has_moves) {
                (false, false) => "[\"closure\" ",
                (false, true) => "[\"closure_move\" ",
                (true, false) => "[\"lazy\" ",
                (true, true) => "[\"lazy_move\" ",
            };
            out.push_str(tag);
            out.push_str(&desc.chunk_id.to_string());
            out.push_str(" [");
            for (i, s) in desc.capture_slots.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                out.push_str(&s.to_string());
            }
            if has_moves {
                out.push_str("] [");
                for (i, &m) in desc.move_captures.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    out.push_str(if m { "true" } else { "false" });
                }
            }
            out.push_str("]]");
        }
        Op::MakeList(n) => {
            out.push_str("[\"list\" ");
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::MakeTuple(n) => {
            out.push_str("[\"tuple\" ");
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::MakeSet(n) => {
            out.push_str("[\"set\" ");
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::MakeMap(n) => {
            out.push_str("[\"map\" ");
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::MakeRecord(idx) => {
            out.push_str("[\"record\" [");
            for (i, k) in pools.field_lists[*idx as usize].iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_str(out, k);
            }
            out.push_str("]]");
        }
        Op::MakeVariant(idx) => {
            let desc = &pools.variants[*idx as usize];
            out.push_str("[\"variant\" ");
            write_str(out, &desc.enum_name);
            out.push(' ');
            write_str(out, &desc.tag);
            out.push(' ');
            out.push_str(if desc.has_payload { "true" } else { "false" });
            if desc.ordinal != 0 {
                out.push(' ');
                out.push_str(&desc.ordinal.to_string());
            }
            out.push(']');
        }
        Op::GetField(idx) => {
            out.push_str("[\"get_field\" ");
            write_str(out, &pools.strings[*idx as usize]);
            out.push(']');
        }
        Op::SetFields(idx) => {
            out.push_str("[\"set_fields\" [");
            for (i, k) in pools.field_lists[*idx as usize].iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_str(out, k);
            }
            out.push_str("]]");
        }
        Op::UpdateField(idx) => {
            out.push_str("[\"update_field\" ");
            write_str(out, &pools.strings[*idx as usize]);
            out.push(']');
        }
        Op::JumpIfFalse(t) => {
            out.push_str("[\"jfalse\" ");
            out.push_str(&t.to_string());
            out.push(']');
        }
        Op::Jump(t) => {
            out.push_str("[\"jump\" ");
            out.push_str(&t.to_string());
            out.push(']');
        }
        Op::TryMatch { rule, fail_target } => {
            out.push_str("[\"match\" ");
            out.push_str(&fail_target.to_string());
            out.push(' ');
            write_pat_rule(out, &pools.pat_rules[*rule as usize]);
            out.push(']');
        }
        Op::NoMatch => out.push_str("[\"no_match\"]"),
        Op::Fail => out.push_str("[\"fail\"]"),
        Op::PushRecover(target) => {
            out.push_str("[\"push_recover\" ");
            out.push_str(&target.to_string());
            out.push(']');
        }
        Op::PopRecover => out.push_str("[\"pop_recover\"]"),
        Op::PushFinally(target) => {
            out.push_str("[\"push_finally\" ");
            out.push_str(&target.to_string());
            out.push(']');
        }
        Op::PopFinallyNormal => out.push_str("[\"pop_finally_normal\"]"),
        Op::EndFinally => out.push_str("[\"end_finally\"]"),
        Op::PushWith(idx) => {
            out.push_str("[\"push_with\" [");
            for (i, op_name) in pools.field_lists[*idx as usize].iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_str(out, op_name);
            }
            out.push_str("]]");
        }
        Op::PopWith => out.push_str("[\"pop_with\"]"),
        Op::TryOption => out.push_str("[\"try_option\"]"),
        Op::Decode(idx) => {
            out.push_str("[\"decode\" ");
            out.push_str(&idx.to_string());
            out.push(']');
        }
        Op::Encode(idx) => {
            out.push_str("[\"encode\" ");
            out.push_str(&idx.to_string());
            out.push(']');
        }
        Op::Call(n) => {
            out.push_str("[\"call\" ");
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::TailCall(n) => {
            out.push_str("[\"tail_call\" ");
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::CallBuiltin(b, n) => {
            out.push_str("[\"call_builtin\" ");
            write_str(out, b.name());
            out.push(' ');
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::TailCallBuiltin(b, n) => {
            out.push_str("[\"tail_call_builtin\" ");
            write_str(out, b.name());
            out.push(' ');
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::CallHostPure(idx, n) => {
            out.push_str("[\"call_host_pure\" ");
            out.push_str(&idx.to_string());
            out.push(' ');
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::TailCallHostPure(idx, n) => {
            out.push_str("[\"tail_call_host_pure\" ");
            out.push_str(&idx.to_string());
            out.push(' ');
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::CallGlobal(g, n) => {
            out.push_str("[\"call_global\" ");
            out.push_str(&g.to_string());
            out.push(' ');
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::TailCallGlobal(g, n) => {
            out.push_str("[\"tail_call_global\" ");
            out.push_str(&g.to_string());
            out.push(' ');
            out.push_str(&n.to_string());
            out.push(']');
        }
        Op::Return => out.push_str("[\"ret\"]"),
    }
}

fn write_pat_rule(out: &mut String, rule: &PatRule) {
    enum Task<'a> {
        Node(u32),
        Lit(&'static str),
        RecordField(&'a str, u32, bool),
    }
    let mut stack = vec![Task::Node(rule.root)];
    while let Some(task) = stack.pop() {
        match task {
            Task::Lit(s) => out.push_str(s),
            Task::RecordField(k, sub, needs_space) => {
                if needs_space {
                    out.push(' ');
                }
                out.push('[');
                write_str(out, k);
                out.push(' ');
                stack.push(Task::Lit("]"));
                stack.push(Task::Node(sub));
            }
            Task::Node(idx) => match &rule.nodes[idx as usize] {
                PatRuleNode::Wild => out.push_str("[\"wild\"]"),
                PatRuleNode::Var(s) => {
                    out.push_str("[\"var\" ");
                    out.push_str(&s.to_string());
                    out.push(']');
                }
                PatRuleNode::Int(n) => {
                    out.push_str("[\"int\" ");
                    out.push_str(&n.to_string());
                    out.push(']');
                }
                PatRuleNode::Bool(b) => {
                    out.push_str("[\"bool\" ");
                    out.push_str(if *b { "true" } else { "false" });
                    out.push(']');
                }
                PatRuleNode::Text(s) => {
                    out.push_str("[\"text\" ");
                    write_str(out, s);
                    out.push(']');
                }
                PatRuleNode::Char(c) => {
                    out.push_str("[\"char\" ");
                    write_char(out, *c);
                    out.push(']');
                }
                PatRuleNode::EmptyList => out.push_str("[\"empty\"]"),
                PatRuleNode::Cons(h, t) => {
                    out.push_str("[\"cons\" ");
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Node(*t));
                    stack.push(Task::Lit(" "));
                    stack.push(Task::Node(*h));
                }
                PatRuleNode::Unit => out.push_str("[\"unit\"]"),
                PatRuleNode::Nil => out.push_str("[\"nil\"]"),
                PatRuleNode::Some(inner) => {
                    out.push_str("[\"some\" ");
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Node(*inner));
                }
                PatRuleNode::Ok(inner) => {
                    out.push_str("[\"ok\" ");
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Node(*inner));
                }
                PatRuleNode::Err(inner) => {
                    out.push_str("[\"err\" ");
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Node(*inner));
                }
                PatRuleNode::Tuple(rules) => {
                    out.push_str("[\"tuple\" [");
                    stack.push(Task::Lit("]]"));
                    for (i, &r) in rules.iter().enumerate().rev() {
                        stack.push(Task::Node(r));
                        if i > 0 {
                            stack.push(Task::Lit(" "));
                        }
                    }
                }
                PatRuleNode::Record(fields) => {
                    out.push_str("[\"record\" [");
                    stack.push(Task::Lit("]]"));
                    for (i, (k, r)) in fields.iter().enumerate().rev() {
                        stack.push(Task::RecordField(k, *r, i > 0));
                    }
                }
                PatRuleNode::Variant {
                    enum_name,
                    tag,
                    payload,
                } => {
                    out.push_str("[\"variant\" ");
                    write_str(out, enum_name);
                    out.push(' ');
                    write_str(out, tag);
                    if let Some(inner) = payload {
                        out.push(' ');
                        stack.push(Task::Lit("]"));
                        stack.push(Task::Node(*inner));
                    } else {
                        out.push(']');
                    }
                }
                PatRuleNode::TypeCheck(bt, inner) => {
                    out.push_str("[\"type_check\" ");
                    write_boundary_type(out, bt);
                    out.push(' ');
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Node(*inner));
                }
                PatRuleNode::As(s, inner) => {
                    out.push_str("[\"as\" ");
                    out.push_str(&s.to_string());
                    out.push(' ');
                    stack.push(Task::Lit("]"));
                    stack.push(Task::Node(*inner));
                }
            },
        }
    }
}

struct ThunkTable {
    ids: HashMap<*const Mutex<LazyState>, usize>,
    entries: Vec<LazyVal>,
}

impl ThunkTable {
    fn new() -> Self {
        Self {
            ids: HashMap::new(),
            entries: Vec::new(),
        }
    }

    fn intern(&mut self, lazy: &LazyVal) -> usize {
        let ptr = Arc::as_ptr(&lazy.0);
        if let Some(&id) = self.ids.get(&ptr) {
            return id;
        }
        let id = self.entries.len();
        self.ids.insert(ptr, id);
        self.entries.push(lazy.clone());
        id
    }
}

pub(crate) fn cache_to_text(cache: &IoCache) -> String {
    let mut out = String::new();
    out.push_str("{:version ");
    out.push_str(&CACHE_VERSION.to_string());
    out.push_str(" :snapshot ");
    match &cache.snapshot {
        None => out.push_str("nil"),
        Some(snap) => {
            let thunks = RefCell::new(ThunkTable::new());
            out.push_str("{:chunks_digest ");
            out.push_str(&snap.chunks_digest.to_string());
            out.push_str(" :args [");
            for (i, a) in snap.args.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_with_thunks(&mut out, a, &thunks);
            }
            out.push_str("] :journal ");
            out.push_str(&snap.journal.to_text());
            match &snap.pending_pipe {
                Some(term) => {
                    out.push_str(" :pending_pipe ");
                    write_pipe_terminal(&mut out, term, &thunks);
                }
                None => write_pending_command(&mut out, snap, &thunks),
            }
            out.push_str(" :frames [");
            for (i, f) in snap.frames.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_call_frame(&mut out, f, &thunks);
            }
            out.push_str("] :stack [");
            for (i, v) in snap.stack.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_with_thunks(&mut out, v, &thunks);
            }
            out.push(']');
            write_thunk_table(&mut out, &thunks);
            out.push('}');
        }
    }
    out.push('}');
    out
}

fn write_thunk_table(out: &mut String, thunks: &RefCell<ThunkTable>) {
    if thunks.borrow().entries.is_empty() {
        return;
    }
    out.push_str(" :thunks [");
    let mut idx = 0;
    loop {
        let lazy = {
            let table = thunks.borrow();
            if idx >= table.entries.len() {
                break;
            }
            table.entries[idx].clone()
        };
        if idx > 0 {
            out.push(' ');
        }
        let snapshot_entry = {
            let guard = lazy.0.lock().expect("lazy mutex poisoned");
            match &*guard {
                LazyState::Unevaluated(func) | LazyState::Evaluating(func) => Err(func.clone()),
                LazyState::Evaluated(val) => Ok(val.clone()),
            }
        };
        match snapshot_entry {
            Err(func) => {
                out.push_str("[\"unevaluated\" ");
                write_func_with_thunks(out, &func, thunks);
                out.push(']');
            }
            Ok(val) => {
                out.push_str("[\"evaluated\" ");
                write_rt_value_with_thunks(out, &val, thunks);
                out.push(']');
            }
        }
        idx += 1;
    }
    out.push(']');
}

fn write_pending_command(out: &mut String, snap: &CachedSnapshot, thunks: &RefCell<ThunkTable>) {
    out.push_str(" :pending_name ");
    write_str(out, &snap.pending_name);
    out.push_str(" :pending_args [");
    for (i, a) in snap.pending_args.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_rt_value_with_thunks(out, a, thunks);
    }
    out.push(']');
}

fn write_handler_frame(out: &mut String, h: &HandlerFrame, thunks: &RefCell<ThunkTable>) {
    match h {
        HandlerFrame::Recover {
            handler_pc,
            stack_len,
        } => {
            out.push_str("[\"recover\" ");
            out.push_str(&handler_pc.to_string());
            out.push(' ');
            out.push_str(&stack_len.to_string());
            out.push(']');
        }
        HandlerFrame::Finally {
            cleanup_pc,
            stack_len,
        } => {
            out.push_str("[\"finally\" ");
            out.push_str(&cleanup_pc.to_string());
            out.push(' ');
            out.push_str(&stack_len.to_string());
            out.push(']');
        }
        HandlerFrame::FinallyRunning { pending, stack_len } => {
            out.push_str("[\"finally_running\" ");
            match pending {
                FinallyPending::Return(v) => {
                    out.push_str("[\"return\" ");
                    write_rt_value_with_thunks(out, v, thunks);
                    out.push(']');
                }
                FinallyPending::Fail(v) => {
                    out.push_str("[\"fail\" ");
                    write_rt_value_with_thunks(out, v, thunks);
                    out.push(']');
                }
                FinallyPending::TryNil => out.push_str("[\"try_nil\"]"),
            }
            out.push(' ');
            out.push_str(&stack_len.to_string());
            out.push(']');
        }
        HandlerFrame::With { handlers } => {
            out.push_str("[\"with\" [");
            for (i, (op_name, handler)) in handlers.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                out.push('[');
                write_str(out, op_name);
                out.push(' ');
                write_rt_value_with_thunks(out, handler, thunks);
                out.push(']');
            }
            out.push_str("]]");
        }
    }
}

fn write_call_frame(out: &mut String, frame: &CallFrame, thunks: &RefCell<ThunkTable>) {
    match frame {
        CallFrame::Bytecode {
            chunk_id,
            pc,
            locals,
            stack_base,
            handlers,
        } => {
            out.push_str("[\"bytecode\" ");
            out.push_str(&chunk_id.to_string());
            out.push(' ');
            out.push_str(&pc.to_string());
            out.push_str(" [");
            for (i, v) in locals.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_with_thunks(out, v, thunks);
            }
            out.push_str("] ");
            out.push_str(&stack_base.to_string());
            out.push_str(" [");
            for (i, h) in handlers.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_handler_frame(out, h, thunks);
            }
            out.push_str("]]");
        }
        CallFrame::MapLoop(frame) => {
            let crate::eval::MapLoopFrame {
                func,
                items,
                index,
                out: mapped_out,
                pos,
            } = frame.as_ref();
            out.push_str("[\"map_loop\" ");
            write_rt_value_with_thunks(out, func, thunks);
            out.push_str(" [");
            for (i, v) in items.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_with_thunks(out, v, thunks);
            }
            out.push_str("] ");
            out.push_str(&index.to_string());
            out.push_str(" [");
            for (i, v) in mapped_out.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_with_thunks(out, v, thunks);
            }
            out.push_str("] [");
            out.push_str(&pos.line.to_string());
            out.push(' ');
            out.push_str(&pos.col.to_string());
            out.push_str("]]");
        }
        CallFrame::FilterLoop(frame) => {
            let crate::eval::FilterLoopFrame {
                func,
                items,
                index,
                out: filtered_out,
                pending,
                pos,
            } = frame.as_ref();
            out.push_str("[\"filter_loop\" ");
            write_rt_value_with_thunks(out, func, thunks);
            out.push_str(" [");
            for (i, v) in items.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_with_thunks(out, v, thunks);
            }
            out.push_str("] ");
            out.push_str(&index.to_string());
            out.push_str(" [");
            for (i, v) in filtered_out.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_with_thunks(out, v, thunks);
            }
            out.push_str("] ");
            match pending {
                None => out.push_str("[\"none\"]"),
                Some(v) => {
                    out.push_str("[\"some\" ");
                    write_rt_value_with_thunks(out, v, thunks);
                    out.push(']');
                }
            }
            out.push_str(" [");
            out.push_str(&pos.line.to_string());
            out.push(' ');
            out.push_str(&pos.col.to_string());
            out.push_str("]]");
        }
        CallFrame::FoldLoop(frame) => {
            let crate::eval::FoldLoopFrame {
                func,
                items,
                index,
                pos,
            } = frame.as_ref();
            out.push_str("[\"fold_loop\" ");
            write_rt_value_with_thunks(out, func, thunks);
            out.push_str(" [");
            for (i, v) in items.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_with_thunks(out, v, thunks);
            }
            out.push_str("] ");
            out.push_str(&index.to_string());
            out.push_str(" [");
            out.push_str(&pos.line.to_string());
            out.push(' ');
            out.push_str(&pos.col.to_string());
            out.push_str("]]");
        }
        CallFrame::UpdateMap(frame) => {
            let crate::eval::UpdateMapFrame {
                map,
                key,
                pending,
                pos,
            } = frame.as_ref();
            out.push_str("[\"update_map\" ");
            write_rt_value_with_thunks(out, &Value::Map(map.clone()), thunks);
            out.push(' ');
            write_key(out, key);
            out.push(' ');
            match pending {
                None => out.push_str("[\"none\"]"),
                Some((func, arg)) => {
                    out.push_str("[\"some\" ");
                    write_rt_value_with_thunks(out, func, thunks);
                    out.push(' ');
                    write_rt_value_with_thunks(out, arg, thunks);
                    out.push(']');
                }
            }
            out.push_str(" [");
            out.push_str(&pos.line.to_string());
            out.push(' ');
            out.push_str(&pos.col.to_string());
            out.push_str("]]");
        }
        CallFrame::UpdateRecord(frame) => {
            let crate::eval::UpdateRecordFrame {
                record,
                field,
                pending,
                pos,
            } = frame.as_ref();
            out.push_str("[\"update_record\" ");
            write_rt_value_with_thunks(out, &Value::Record(Arc::clone(record)), thunks);
            out.push(' ');
            write_str(out, field);
            out.push(' ');
            match pending {
                None => out.push_str("[\"none\"]"),
                Some((func, arg)) => {
                    out.push_str("[\"some\" ");
                    write_rt_value_with_thunks(out, func, thunks);
                    out.push(' ');
                    write_rt_value_with_thunks(out, arg, thunks);
                    out.push(']');
                }
            }
            out.push_str(" [");
            out.push_str(&pos.line.to_string());
            out.push(' ');
            out.push_str(&pos.col.to_string());
            out.push_str("]]");
        }
        CallFrame::ForceThunk { .. }
        | CallFrame::EqLoop { .. }
        | CallFrame::DeepForce { .. }
        | CallFrame::PendingInlineCall { .. } => {
            unreachable!("pure lazy continuation frame cannot suspend on IO")
        }
        CallFrame::WithScope {
            resume_frame,
            resume_handler_len,
        } => {
            out.push_str("[\"with_scope\" ");
            out.push_str(&resume_frame.to_string());
            out.push(' ');
            out.push_str(&resume_handler_len.to_string());
            out.push(']');
        }
    }
}

fn write_closure_head(out: &mut String, chunk_id: u32) {
    out.push_str("[\"closure\" ");
    out.push_str(&chunk_id.to_string());
    out.push_str(" [");
}

fn write_func_cached(
    out: &mut String,
    func: &Func,
    pipes: &HashMap<*const PipeVal, String>,
    thunks: Option<&RefCell<ThunkTable>>,
) {
    match &func.0 {
        Callable::Closure { chunk_id, captures } => {
            write_closure_head(out, *chunk_id);
            for (i, v) in captures.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_cached(out, v, pipes, thunks);
            }
            out.push_str("]]");
        }
        _ => write_named_func(out, func),
    }
}

fn write_func_with_thunks(out: &mut String, func: &Func, thunks: &RefCell<ThunkTable>) {
    match &func.0 {
        Callable::Closure { chunk_id, captures } => {
            write_closure_head(out, *chunk_id);
            for (i, v) in captures.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_with_thunks(out, v, thunks);
            }
            out.push_str("]]");
        }
        _ => write_named_func(out, func),
    }
}

/// Writes a function that holds no values: a builtin, a command or a pipe
/// source.
fn write_named_func(out: &mut String, func: &Func) {
    match &func.0 {
        Callable::Closure { .. } => unreachable!("closures hold captured values"),
        Callable::Builtin(b) => {
            out.push_str("[\"builtin\" ");
            write_str(out, b.name());
            out.push(']');
        }
        Callable::Command(name) => {
            out.push_str("[\"command\" ");
            write_str(out, name);
            out.push(']');
        }
        Callable::PipeSource(name) => {
            out.push_str("[\"pipe_source\" ");
            write_str(out, name);
            out.push(']');
        }
    }
}

struct PipeFormCache {
    heads: HashMap<*const PipeHead, String>,
    stages: HashMap<*const PipeStage, String>,
}

fn scan_value_pipes<'a>(roots: impl IntoIterator<Item = &'a Value>, out: &mut Vec<&'a PipeVal>) {
    let mut stack: Vec<&'a Value> = roots.into_iter().collect();
    while let Some(v) = stack.pop() {
        match v {
            Value::Pipe(p) => out.push(&p.0),
            Value::Func(Func(Callable::Closure { captures, .. })) => {
                stack.extend(captures.iter());
            }
            _ => {
                if let Some(children) = v.children() {
                    for child in children {
                        stack.push(child.value());
                    }
                }
            }
        }
    }
}

fn direct_child_pipes(pipe: &PipeVal) -> Vec<&PipeVal> {
    let mut child_pipes = Vec::new();
    let (heads, stages) = pipe.unique_parts();
    for head in heads {
        match head {
            PipeHead::FromList(l) => scan_value_pipes(l.as_slice().iter(), &mut child_pipes),
            PipeHead::Empty | PipeHead::Merge(_) | PipeHead::Zip(..) => {}
            PipeHead::Once(v) => scan_value_pipes([v], &mut child_pipes),
            PipeHead::Iterate { init, step } | PipeHead::Unfold { seed: init, step } => {
                scan_value_pipes([init], &mut child_pipes);
                if let Callable::Closure { captures, .. } = &step.0 {
                    scan_value_pipes(captures.iter(), &mut child_pipes);
                }
            }
            PipeHead::Source { args, .. } => scan_value_pipes(args.iter(), &mut child_pipes),
        }
    }
    for stage in stages {
        for arg in stage.args().as_slice() {
            match *arg {
                StageArg::Value(v) => scan_value_pipes([v], &mut child_pipes),
                StageArg::Func(f) => {
                    if let Callable::Closure { captures, .. } = &f.0 {
                        scan_value_pipes(captures.iter(), &mut child_pipes);
                    }
                }
                StageArg::Int(_) => {}
            }
        }
    }
    child_pipes
}

fn serialize_nested_pipes(
    root: &PipeVal,
    thunks: Option<&RefCell<ThunkTable>>,
) -> HashMap<*const PipeVal, String> {
    let mut cache: HashMap<*const PipeVal, String> = HashMap::new();
    let mut stack: Vec<(&PipeVal, bool)> = direct_child_pipes(root)
        .into_iter()
        .map(|p| (p, false))
        .collect();
    while let Some((p, expanded)) = stack.pop() {
        let ptr = std::ptr::from_ref(p);
        if cache.contains_key(&ptr) {
            continue;
        }
        if expanded {
            let mut text = String::new();
            write_pipe_val_with_cache(&mut text, p, &cache, thunks);
            cache.insert(ptr, text);
        } else {
            stack.push((p, true));
            for child in direct_child_pipes(p) {
                if !cache.contains_key(&std::ptr::from_ref(child)) {
                    stack.push((child, false));
                }
            }
        }
    }
    cache
}

fn write_pipe_val(out: &mut String, pipe: &PipeVal, thunks: Option<&RefCell<ThunkTable>>) {
    let cache = serialize_nested_pipes(pipe, thunks);
    write_pipe_val_with_cache(out, pipe, &cache, thunks);
}

fn write_pipe_val_with_cache(
    out: &mut String,
    pipe: &PipeVal,
    pipes: &HashMap<*const PipeVal, String>,
    thunks: Option<&RefCell<ThunkTable>>,
) {
    let mut forms = PipeFormCache {
        heads: HashMap::new(),
        stages: HashMap::new(),
    };
    let nodes = pipe.node_table(
        |head, inputs| {
            let mut form = String::new();
            write_pipe_head(&mut form, head, inputs, pipes, thunks);
            if inputs.is_empty() {
                forms.heads.insert(std::ptr::from_ref(head), form.clone());
            }
            form
        },
        |stage| {
            let mut form = String::new();
            write_pipe_stage(&mut form, stage, pipes, thunks);
            forms.stages.insert(std::ptr::from_ref(stage), form.clone());
            form
        },
    );
    out.push_str("[\"pipes\" [");
    for (i, node) in nodes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_pipe_node(out, node, &forms, pipes, thunks);
    }
    out.push_str("] ");
    out.push_str(&(nodes.len() - 1).to_string());
    out.push(']');
}

pub(crate) fn pipe_node_table(pipe: &PipeVal) -> Vec<PipeNode<'_>> {
    let cache = serialize_nested_pipes(pipe, None);
    pipe.node_table(
        |head, inputs| {
            let mut form = String::new();
            write_pipe_head(&mut form, head, inputs, &cache, None);
            form
        },
        |stage| {
            let mut form = String::new();
            write_pipe_stage(&mut form, stage, &cache, None);
            form
        },
    )
}

fn write_cached_head(
    out: &mut String,
    head: &PipeHead,
    inputs: &[usize],
    forms: &PipeFormCache,
    pipes: &HashMap<*const PipeVal, String>,
    thunks: Option<&RefCell<ThunkTable>>,
) {
    if let Some(form) = forms.heads.get(&std::ptr::from_ref(head)) {
        out.push_str(form);
    } else {
        write_pipe_head(out, head, inputs, pipes, thunks);
    }
}

fn write_pipe_node(
    out: &mut String,
    node: &PipeNode<'_>,
    forms: &PipeFormCache,
    pipes: &HashMap<*const PipeVal, String>,
    thunks: Option<&RefCell<ThunkTable>>,
) {
    let stages = match node {
        PipeNode::Chain {
            head,
            inputs,
            stages,
        } if stages.is_empty() => {
            write_cached_head(out, head, inputs, forms, pipes, thunks);
            return;
        }
        PipeNode::Chain {
            head,
            inputs,
            stages,
        } => {
            out.push_str("[\"chain\" ");
            write_cached_head(out, head, inputs, forms, pipes, thunks);
            stages
        }
        PipeNode::Extend { base, stages } => {
            out.push_str("[\"extend\" ");
            out.push_str(&base.to_string());
            stages
        }
    };
    out.push_str(" [");
    for (i, stage) in stages.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if let Some(form) = forms.stages.get(&std::ptr::from_ref(*stage)) {
            out.push_str(form);
        } else {
            write_pipe_stage(out, stage, pipes, thunks);
        }
    }
    out.push_str("]]");
}

fn write_pipe_stage(
    out: &mut String,
    stage: &PipeStage,
    pipes: &HashMap<*const PipeVal, String>,
    thunks: Option<&RefCell<ThunkTable>>,
) {
    out.push_str("[\"");
    out.push_str(stage.tag());
    out.push('"');
    for arg in stage.args().as_slice() {
        out.push(' ');
        match *arg {
            StageArg::Func(f) => write_func_cached(out, f, pipes, thunks),
            StageArg::Value(v) => write_rt_value_cached(out, v, pipes, thunks),
            StageArg::Int(n) => out.push_str(&n.to_string()),
        }
    }
    out.push(']');
}

fn write_node_indices(out: &mut String, indices: &[usize]) {
    for (i, index) in indices.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(&index.to_string());
    }
}

fn write_pipe_head(
    out: &mut String,
    head: &PipeHead,
    inputs: &[usize],
    pipes: &HashMap<*const PipeVal, String>,
    thunks: Option<&RefCell<ThunkTable>>,
) {
    match head {
        PipeHead::FromList(l) => {
            out.push_str("[\"from_list\" [");
            for (i, v) in l.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_cached(out, v, pipes, thunks);
            }
            out.push_str("]]");
        }
        PipeHead::Empty => out.push_str("[\"empty\"]"),
        PipeHead::Once(v) => {
            out.push_str("[\"once\" ");
            write_rt_value_cached(out, v, pipes, thunks);
            out.push(']');
        }
        PipeHead::Iterate { init, step } => {
            out.push_str("[\"iterate\" ");
            write_rt_value_cached(out, init, pipes, thunks);
            out.push(' ');
            write_func_cached(out, step, pipes, thunks);
            out.push(']');
        }
        PipeHead::Unfold { seed, step } => {
            out.push_str("[\"unfold\" ");
            write_rt_value_cached(out, seed, pipes, thunks);
            out.push(' ');
            write_func_cached(out, step, pipes, thunks);
            out.push(']');
        }
        PipeHead::Source { name, args } => {
            out.push_str("[\"source\" ");
            write_str(out, name);
            out.push_str(" [");
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value_cached(out, a, pipes, thunks);
            }
            out.push_str("]]");
        }
        PipeHead::Merge(_) => {
            out.push_str("[\"merge\" [");
            write_node_indices(out, inputs);
            out.push_str("]]");
        }
        PipeHead::Zip(..) => {
            out.push_str("[\"zip\" ");
            write_node_indices(out, inputs);
            out.push(']');
        }
    }
}

fn write_pipe_terminal(out: &mut String, term: &PipeTerminal, thunks: &RefCell<ThunkTable>) {
    match term {
        PipeTerminal::Fold { pipe, init, step } => {
            out.push_str("[\"fold\" ");
            write_pipe_val(out, pipe, Some(thunks));
            out.push(' ');
            write_rt_value_with_thunks(out, init, thunks);
            out.push(' ');
            write_func_with_thunks(out, step, thunks);
            out.push(']');
        }
        PipeTerminal::Collect(pipe) => {
            out.push_str("[\"collect\" ");
            write_pipe_val(out, pipe, Some(thunks));
            out.push(']');
        }
        PipeTerminal::First(pipe) => {
            out.push_str("[\"first\" ");
            write_pipe_val(out, pipe, Some(thunks));
            out.push(']');
        }
        PipeTerminal::Count(pipe) => {
            out.push_str("[\"count\" ");
            write_pipe_val(out, pipe, Some(thunks));
            out.push(']');
        }
        PipeTerminal::ForEach { pipe, action } => {
            out.push_str("[\"for_each\" ");
            write_pipe_val(out, pipe, Some(thunks));
            out.push(' ');
            write_func_with_thunks(out, action, thunks);
            out.push(']');
        }
    }
}

fn write_rt_value_with_thunks(out: &mut String, v: &Value, thunks: &RefCell<ThunkTable>) {
    write_with(out, v, &mut RuntimeText { thunks });
}

fn write_rt_value_cached(
    out: &mut String,
    v: &Value,
    pipes: &HashMap<*const PipeVal, String>,
    thunks: Option<&RefCell<ThunkTable>>,
) {
    write_with(out, v, &mut CachedRuntimeText { pipes, thunks });
}

/// The text form of runtime values in an IO cache: value text, with
/// functions as `(func ...)`, pipes as `(pipe ...)`, and lazy thunks as
/// `(lazy <id>)`.
struct RuntimeText<'t> {
    thunks: &'t RefCell<ThunkTable>,
}

struct CachedRuntimeText<'p, 't> {
    pipes: &'p HashMap<*const PipeVal, String>,
    thunks: Option<&'t RefCell<ThunkTable>>,
}

fn open_runtime_non_pipe<'a>(
    out: &mut String,
    v: &'a Value,
    thunks: Option<&RefCell<ThunkTable>>,
) -> Option<Level<'a>> {
    match v {
        Value::Func(Func(Callable::Closure { chunk_id, captures })) => {
            out.push_str("(func ");
            write_closure_head(out, *chunk_id);
            Some(Level {
                children: Children::Items(captures.iter()),
                close: "]])",
                spaced: false,
            })
        }
        Value::Func(func) => {
            out.push_str("(func ");
            write_named_func(out, func);
            out.push(')');
            None
        }
        Value::Lazy(lazy) => {
            if let Some(thunks) = thunks {
                let id = thunks.borrow_mut().intern(lazy);
                out.push_str("(lazy ");
                out.push_str(&id.to_string());
                out.push(')');
                None
            } else {
                open_value_text(out, v)
            }
        }
        _ => open_value_text(out, v),
    }
}

impl<'a> ValueWriter<'a> for RuntimeText<'_> {
    fn open(&mut self, out: &mut String, v: &'a Value) -> Option<Level<'a>> {
        if let Value::Pipe(pipe) = v {
            out.push_str("(pipe ");
            write_pipe_val(out, &pipe.0, Some(self.thunks));
            out.push(')');
            return None;
        }
        open_runtime_non_pipe(out, v, Some(self.thunks))
    }

    fn entry_key(&mut self, out: &mut String, key: &Key) {
        write_key(out, key);
    }

    fn field_name(&mut self, out: &mut String, name: &str) {
        write_record_key(out, name);
    }
}

impl<'a> ValueWriter<'a> for CachedRuntimeText<'_, '_> {
    fn open(&mut self, out: &mut String, v: &'a Value) -> Option<Level<'a>> {
        if let Value::Pipe(pipe) = v {
            out.push_str("(pipe ");
            let cached = self
                .pipes
                .get(&std::ptr::from_ref(&*pipe.0))
                .expect("pre-serialized nested pipe");
            out.push_str(cached);
            out.push(')');
            return None;
        }
        open_runtime_non_pipe(out, v, self.thunks)
    }

    fn entry_key(&mut self, out: &mut String, key: &Key) {
        write_key(out, key);
    }

    fn field_name(&mut self, out: &mut String, name: &str) {
        write_record_key(out, name);
    }
}

fn parse_single_root(text: &str, limits: SourceLimits) -> Result<StoredForm<'_>, ArtifactError> {
    if text.len() > limits.max_bytes {
        return Err(ArtifactError::TooLarge);
    }
    read_stored_form(text).map_err(|e| match e {
        StoredTextError::Parse(code) => ArtifactError::Parse(code),
        StoredTextError::Trailing => {
            ArtifactError::InvalidFormat("unexpected trailing data".to_string())
        }
    })
}

fn root_map<'f, 'e>(form: &'f StoredForm<'e>) -> Result<&'f [(Node<'e>, Node<'e>)], ArtifactError> {
    match form.root() {
        Some(Node {
            kind: NodeKind::Map(pairs, _),
            ..
        }) => Ok(pairs),
        _ => Err(ArtifactError::InvalidFormat(
            "root must be a map".to_string(),
        )),
    }
}

fn decode_esc(s: &str) -> Result<String, ArtifactError> {
    unescape_str(s).map_err(|e| ArtifactError::InvalidFormat(e.to_string()))
}

fn decode_str_field(pairs: &[(Node, Node)], name: &str) -> Result<String, ArtifactError> {
    let Some(Node {
        kind: NodeKind::Str(s),
        ..
    }) = find_field(pairs, name)
    else {
        return Err(ArtifactError::InvalidFormat(format!(
            "missing string :{name}"
        )));
    };
    decode_esc(s)
}

fn decode_int_field(pairs: &[(Node, Node)], name: &str) -> Result<i64, ArtifactError> {
    let Some(Node {
        kind: NodeKind::Int(n),
        ..
    }) = find_field(pairs, name)
    else {
        return Err(ArtifactError::InvalidFormat(format!("missing int :{name}")));
    };
    Ok(*n)
}

fn decode_bool_field(pairs: &[(Node, Node)], name: &str) -> Result<bool, ArtifactError> {
    let Some(Node {
        kind: NodeKind::Bool(b),
        ..
    }) = find_field(pairs, name)
    else {
        return Err(ArtifactError::InvalidFormat(format!(
            "missing bool :{name}"
        )));
    };
    Ok(*b)
}

fn decode_key_type(root: &Node) -> Result<KeyType, ArtifactError> {
    enum Task<'a> {
        Enter(&'a Node<'a>),
        FinishScriptOpaque(String),
        FinishEnum {
            name: String,
            variants: Vec<(String, bool)>,
        },
    }

    let mut stack = vec![Task::Enter(root)];
    let mut results: Vec<KeyType> = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            Task::Enter(node) => match &node.kind {
                NodeKind::Str(raw) => match decode_esc(raw)?.as_str() {
                    "int" => results.push(KeyType::Int),
                    "bool" => results.push(KeyType::Bool),
                    "text" => results.push(KeyType::Text),
                    "bytes" => results.push(KeyType::Bytes),
                    other => {
                        return Err(ArtifactError::InvalidFormat(format!(
                            "invalid key type `{other}`"
                        )));
                    }
                },
                NodeKind::Vector(items, _) => match items.as_slice() {
                    [Node {
                        kind: NodeKind::Str("opaque"),
                        ..
                    }, Node {
                        kind: NodeKind::Str(raw_name),
                        ..
                    }] => {
                        let name = decode_esc(raw_name)?;
                        if name.is_empty() {
                            return Err(ArtifactError::InvalidFormat(
                                "opaque key type name must be non-empty".into(),
                            ));
                        }
                        results.push(KeyType::Opaque(name));
                    }
                    [Node {
                        kind: NodeKind::Str("script_opaque"),
                        ..
                    }, Node {
                        kind: NodeKind::Str(raw_name),
                        ..
                    }, inner] => {
                        let name = decode_esc(raw_name)?;
                        if name.is_empty() {
                            return Err(ArtifactError::InvalidFormat(
                                "script_opaque key type name must be non-empty".into(),
                            ));
                        }
                        stack.push(Task::FinishScriptOpaque(name));
                        stack.push(Task::Enter(inner));
                    }
                    [Node {
                        kind: NodeKind::Str("enum"),
                        ..
                    }, Node {
                        kind: NodeKind::Str(raw_name),
                        ..
                    }, Node {
                        kind: NodeKind::Vector(vnodes, _),
                        ..
                    }] => {
                        let name = decode_esc(raw_name)?;
                        if name.is_empty() {
                            return Err(ArtifactError::InvalidFormat(
                                "enum key type name must be non-empty".into(),
                            ));
                        }
                        if vnodes.is_empty() {
                            return Err(ArtifactError::InvalidFormat(
                                "enum key type requires at least 1 variant".into(),
                            ));
                        }
                        let mut variants = Vec::with_capacity(vnodes.len());
                        let mut payload_nodes = Vec::new();
                        for vnode in vnodes {
                            let NodeKind::Vector(pair, _) = &vnode.kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected enum key variant [tag payload] pair".into(),
                                ));
                            };
                            if pair.len() != 2 {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected enum key variant [tag payload] pair".into(),
                                ));
                            }
                            let NodeKind::Str(raw_tag) = &pair[0].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected enum key variant tag".into(),
                                ));
                            };
                            let tag = decode_esc(raw_tag)?;
                            if tag.is_empty() {
                                return Err(ArtifactError::InvalidFormat(
                                    "enum key variant tag must be non-empty".into(),
                                ));
                            }
                            let has_payload = !matches!(pair[1].kind, NodeKind::Nil);
                            if has_payload {
                                payload_nodes.push(&pair[1]);
                            }
                            variants.push((tag, has_payload));
                        }
                        stack.push(Task::FinishEnum { name, variants });
                        for sub in payload_nodes.into_iter().rev() {
                            stack.push(Task::Enter(sub));
                        }
                    }
                    _ => return Err(ArtifactError::InvalidFormat("expected key type".into())),
                },
                _ => return Err(ArtifactError::InvalidFormat("expected key type".into())),
            },
            Task::FinishScriptOpaque(name) => {
                let inner = results.pop().expect("script_opaque key inner");
                results.push(KeyType::script_opaque(name, inner));
            }
            Task::FinishEnum { name, variants } => {
                let payload_count = variants.iter().filter(|(_, has)| *has).count();
                let start = results.len() - payload_count;
                let mut payloads = results.drain(start..);
                let mut map = BTreeMap::new();
                for (tag, has_payload) in variants {
                    let payload = if has_payload {
                        Some(payloads.next().expect("enum key payload"))
                    } else {
                        None
                    };
                    if map.insert(tag, payload).is_some() {
                        return Err(ArtifactError::InvalidFormat(
                            "duplicate enum key variant tag".into(),
                        ));
                    }
                }
                drop(payloads);
                results.push(KeyType::enum_type(name, map));
            }
        }
    }

    Ok(results.pop().expect("root key type"))
}

fn decode_boundary(name: &str) -> Result<BoundaryType, ArtifactError> {
    match name {
        "int" => Ok(BoundaryType::Int),
        "float" => Ok(BoundaryType::Float),
        "bool" => Ok(BoundaryType::Bool),
        "text" => Ok(BoundaryType::Text),
        "bytes" => Ok(BoundaryType::Bytes),
        "dyn" => Ok(BoundaryType::Dyn),
        "unit" => Ok(BoundaryType::Unit),
        other => Err(ArtifactError::InvalidFormat(format!(
            "unknown boundary type `{other}`"
        ))),
    }
}

fn decode_boundary_node(root: &Node) -> Result<BoundaryType, ArtifactError> {
    const HAS_OPEN_RECORD: u8 = 1;
    const HAS_PIPE: u8 = 2;

    enum Task<'a> {
        Enter(&'a Node<'a>),
        FinishScriptOpaque(String),
        FinishOption,
        FinishResult,
        FinishList,
        FinishTuple(usize),
        FinishMap(KeyType),
        FinishRecord {
            keys: Vec<String>,
            open: bool,
        },
        FinishEnum {
            name: String,
            variants: Vec<(String, bool)>,
        },
        FinishPipe,
    }

    let mut stack = vec![Task::Enter(root)];
    let mut results: Vec<(BoundaryType, u8)> = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            Task::Enter(node) => match &node.kind {
                NodeKind::Str(s) => {
                    results.push((decode_boundary(&decode_esc(s)?)?, 0));
                }
                NodeKind::Vector(items, _) => {
                    let Some(Node {
                        kind: NodeKind::Str(tag),
                        ..
                    }) = items.first()
                    else {
                        return Err(ArtifactError::InvalidFormat(
                            "boundary type missing tag".to_string(),
                        ));
                    };
                    match *tag {
                        "opaque" if items.len() == 2 => {
                            let NodeKind::Str(raw_name) = &items[1].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected opaque type name string".into(),
                                ));
                            };
                            let name = decode_esc(raw_name)?;
                            if name.is_empty() {
                                return Err(ArtifactError::InvalidFormat(
                                    "opaque boundary type name must be non-empty".into(),
                                ));
                            }
                            results.push((BoundaryType::Opaque(name), 0));
                        }
                        "script_opaque" if items.len() == 3 => {
                            let NodeKind::Str(raw_name) = &items[1].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected script_opaque type name string".into(),
                                ));
                            };
                            let name = decode_esc(raw_name)?;
                            if name.is_empty() {
                                return Err(ArtifactError::InvalidFormat(
                                    "script_opaque boundary type name must be non-empty".into(),
                                ));
                            }
                            stack.push(Task::FinishScriptOpaque(name));
                            stack.push(Task::Enter(&items[2]));
                        }
                        "option" if items.len() == 2 => {
                            stack.push(Task::FinishOption);
                            stack.push(Task::Enter(&items[1]));
                        }
                        "result" if items.len() == 3 => {
                            stack.push(Task::FinishResult);
                            stack.push(Task::Enter(&items[2]));
                            stack.push(Task::Enter(&items[1]));
                        }
                        "list" if items.len() == 2 => {
                            stack.push(Task::FinishList);
                            stack.push(Task::Enter(&items[1]));
                        }
                        "tuple" if items.len() == 2 => {
                            let NodeKind::Vector(tnodes, _) = &items[1].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected tuple element vector".into(),
                                ));
                            };
                            if tnodes.len() < 2 {
                                return Err(ArtifactError::InvalidFormat(
                                    "tuple boundary type requires at least 2 elements".into(),
                                ));
                            }
                            stack.push(Task::FinishTuple(tnodes.len()));
                            for tn in tnodes.iter().rev() {
                                stack.push(Task::Enter(tn));
                            }
                        }
                        "map" if items.len() == 3 => {
                            let k = decode_key_type(&items[1])?;
                            stack.push(Task::FinishMap(k));
                            stack.push(Task::Enter(&items[2]));
                        }
                        "set" if items.len() == 2 => {
                            results.push((BoundaryType::set(decode_key_type(&items[1])?), 0));
                        }
                        "record" | "open_record" if items.len() == 2 => {
                            let open = *tag == "open_record";
                            let NodeKind::Vector(fnodes, _) = &items[1].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected record field vector".into(),
                                ));
                            };
                            let mut keys = Vec::with_capacity(fnodes.len());
                            let mut subnodes = Vec::with_capacity(fnodes.len());
                            for fnode in fnodes {
                                let NodeKind::Vector(pair, _) = &fnode.kind else {
                                    return Err(ArtifactError::InvalidFormat(
                                        "expected record field [name type] pair".into(),
                                    ));
                                };
                                if pair.len() != 2 {
                                    return Err(ArtifactError::InvalidFormat(
                                        "expected record field [name type] pair".into(),
                                    ));
                                }
                                let NodeKind::Str(raw_k) = &pair[0].kind else {
                                    return Err(ArtifactError::InvalidFormat(
                                        "expected record field name".into(),
                                    ));
                                };
                                let k = decode_esc(raw_k)?;
                                if k.is_empty() {
                                    return Err(ArtifactError::InvalidFormat(
                                        "record field name cannot be empty".into(),
                                    ));
                                }
                                keys.push(k);
                                subnodes.push(&pair[1]);
                            }
                            stack.push(Task::FinishRecord { keys, open });
                            for sub in subnodes.into_iter().rev() {
                                stack.push(Task::Enter(sub));
                            }
                        }
                        "enum" if items.len() == 3 => {
                            let NodeKind::Str(raw_name) = &items[1].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected enum name string".into(),
                                ));
                            };
                            let name = decode_esc(raw_name)?;
                            if name.is_empty() {
                                return Err(ArtifactError::InvalidFormat(
                                    "enum boundary type name must be non-empty".into(),
                                ));
                            }
                            let NodeKind::Vector(vnodes, _) = &items[2].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected enum variant vector".into(),
                                ));
                            };
                            if vnodes.is_empty() {
                                return Err(ArtifactError::InvalidFormat(
                                    "enum boundary type requires at least 1 variant".into(),
                                ));
                            }
                            let mut variants = Vec::with_capacity(vnodes.len());
                            let mut payload_nodes = Vec::new();
                            for vnode in vnodes {
                                let NodeKind::Vector(pair, _) = &vnode.kind else {
                                    return Err(ArtifactError::InvalidFormat(
                                        "expected enum variant [tag payload] pair".into(),
                                    ));
                                };
                                if pair.len() != 2 {
                                    return Err(ArtifactError::InvalidFormat(
                                        "expected enum variant [tag payload] pair".into(),
                                    ));
                                }
                                let NodeKind::Str(raw_tag) = &pair[0].kind else {
                                    return Err(ArtifactError::InvalidFormat(
                                        "expected enum variant tag".into(),
                                    ));
                                };
                                let tag = decode_esc(raw_tag)?;
                                if tag.is_empty() {
                                    return Err(ArtifactError::InvalidFormat(
                                        "enum variant tag must be non-empty".into(),
                                    ));
                                }
                                let has_payload = !matches!(pair[1].kind, NodeKind::Nil);
                                if has_payload {
                                    payload_nodes.push(&pair[1]);
                                }
                                variants.push((tag, has_payload));
                            }
                            stack.push(Task::FinishEnum { name, variants });
                            for sub in payload_nodes.into_iter().rev() {
                                stack.push(Task::Enter(sub));
                            }
                        }
                        "pipe" if items.len() == 2 => {
                            stack.push(Task::FinishPipe);
                            stack.push(Task::Enter(&items[1]));
                        }
                        _ => {
                            return Err(ArtifactError::InvalidFormat(
                                "invalid boundary type".to_string(),
                            ));
                        }
                    }
                }
                _ => {
                    return Err(ArtifactError::InvalidFormat(
                        "boundary type must be string or vector".to_string(),
                    ));
                }
            },
            Task::FinishScriptOpaque(name) => {
                let (inner, flags) = results.pop().expect("script_opaque inner");
                if (flags & HAS_OPEN_RECORD) != 0 {
                    return Err(ArtifactError::InvalidFormat(
                        "script_opaque inner type cannot contain open record".into(),
                    ));
                }
                if (flags & HAS_PIPE) != 0 {
                    return Err(ArtifactError::InvalidFormat(
                        "script_opaque inner type cannot contain pipe".into(),
                    ));
                }
                results.push((BoundaryType::script_opaque(name, inner), flags));
            }
            Task::FinishOption => {
                let (inner, flags) = results.pop().expect("option inner");
                results.push((BoundaryType::option(inner), flags));
            }
            Task::FinishResult => {
                let (err, err_flags) = results.pop().expect("result err");
                let (ok, ok_flags) = results.pop().expect("result ok");
                results.push((BoundaryType::result(ok, err), ok_flags | err_flags));
            }
            Task::FinishList => {
                let (elem, flags) = results.pop().expect("list elem");
                results.push((BoundaryType::list(elem), flags));
            }
            Task::FinishTuple(len) => {
                let start = results.len() - len;
                let mut tys = Vec::with_capacity(len);
                let mut flags = 0u8;
                for (ty, f) in results.drain(start..) {
                    tys.push(ty);
                    flags |= f;
                }
                results.push((BoundaryType::tuple(tys), flags));
            }
            Task::FinishMap(k) => {
                let (v, flags) = results.pop().expect("map value");
                results.push((BoundaryType::map(k, v), flags));
            }
            Task::FinishRecord { keys, open } => {
                let start = results.len() - keys.len();
                let mut fields = BTreeMap::new();
                let mut flags = if open { HAS_OPEN_RECORD } else { 0 };
                for (k, (v, f)) in keys.into_iter().zip(results.drain(start..)) {
                    flags |= f;
                    if fields.insert(k, v).is_some() {
                        return Err(ArtifactError::InvalidFormat(
                            "duplicate field in record boundary type".into(),
                        ));
                    }
                }
                let ty = if open {
                    BoundaryType::open_record(fields)
                } else {
                    BoundaryType::record(fields)
                };
                results.push((ty, flags));
            }
            Task::FinishEnum { name, variants } => {
                let payload_count = variants.iter().filter(|(_, has)| *has).count();
                let start = results.len() - payload_count;
                let mut payloads = results.drain(start..);
                let mut map = BTreeMap::new();
                let mut flags = 0u8;
                for (tag, has_payload) in variants {
                    let payload = if has_payload {
                        let (ty, f) = payloads.next().expect("enum payload");
                        if (f & HAS_OPEN_RECORD) != 0 {
                            return Err(ArtifactError::InvalidFormat(
                                "enum variant payload cannot contain open record".into(),
                            ));
                        }
                        if (f & HAS_PIPE) != 0 {
                            return Err(ArtifactError::InvalidFormat(
                                "enum variant payload cannot contain pipe".into(),
                            ));
                        }
                        flags |= f;
                        Some(ty)
                    } else {
                        None
                    };
                    if map.insert(tag, payload).is_some() {
                        return Err(ArtifactError::InvalidFormat(
                            "duplicate enum variant tag".into(),
                        ));
                    }
                }
                drop(payloads);
                results.push((
                    BoundaryType::Enum {
                        name,
                        variants: map,
                    },
                    flags,
                ));
            }
            Task::FinishPipe => {
                let (elem, flags) = results.pop().expect("pipe elem");
                results.push((BoundaryType::pipe(elem), flags | HAS_PIPE));
            }
        }
    }

    Ok(results.pop().expect("root boundary type").0)
}

/// Extracts the macro-free `:expanded` klisp source from a serialized
/// [`CompiledFn`] artifact regardless of its `:version` number.
///
/// Hosts can call this when [`CompiledFn::from_artifact_text`] returns
/// [`ArtifactError::UnsupportedVersion`] after a `klisp` upgrade and
/// re-declare the function from the returned source string.
///
/// Caveat: `:expanded` is plain klisp text without symbol origin tags.
/// Re-declaring `:expanded` of a function that shadows a builtin around a
/// prelude macro call does not preserve origin tags, so the shadowed local can
/// capture names introduced by that prelude macro.
pub fn artifact_expanded_text(text: &str) -> Result<String, ArtifactError> {
    artifact_expanded_text_with(text, SourceLimits::default())
}

/// Extracts the macro-free `:expanded` klisp source from a serialized
/// [`CompiledFn`] artifact under custom [`SourceLimits`], regardless of its
/// `:version` number.
///
/// See [`artifact_expanded_text`] for the plain-text origin-tag caveat when
/// re-declaring `:expanded`.
pub fn artifact_expanded_text_with(
    text: &str,
    limits: SourceLimits,
) -> Result<String, ArtifactError> {
    let root = parse_single_root(text, limits)?;
    let pairs = root_map(&root)?;
    let _ver = decode_int_field(pairs, "version")?;
    decode_str_field(pairs, "expanded")
}

/// Extracts the macro-free `:expanded` source, `:signature`, and recorded host
/// capability tables (`:commands`, `:pipe_sources`, `:host_pure_fns`) from a
/// serialized [`CompiledFn`] artifact regardless of its `:version` number.
///
/// Hosts can call this when [`CompiledFn::from_artifact_text`] or
/// [`CompiledFn::from_artifact_text_with_dialect`] returns
/// [`ArtifactError::UnsupportedVersion`] and either pass the artifact to
/// [`recompile_artifact_with`] or inspect its required capabilities directly.
///
/// See [`artifact_expanded_text`] for the plain-text origin-tag caveat when
/// re-declaring `:expanded`.
pub fn artifact_fallback_info(text: &str) -> Result<ArtifactFallbackInfo, ArtifactError> {
    artifact_fallback_info_with(text, SourceLimits::default())
}

/// Extracts [`ArtifactFallbackInfo`] from a serialized [`CompiledFn`] artifact
/// under custom [`SourceLimits`], regardless of its `:version` number.
///
/// See [`artifact_expanded_text`] for the plain-text origin-tag caveat when
/// re-declaring `:expanded`.
pub fn artifact_fallback_info_with(
    text: &str,
    limits: SourceLimits,
) -> Result<ArtifactFallbackInfo, ArtifactError> {
    let (info, _) = artifact_fallback_info_and_name_with(text, limits)?;
    Ok(info)
}

fn artifact_fallback_info_and_name_with(
    text: &str,
    limits: SourceLimits,
) -> Result<(ArtifactFallbackInfo, Option<String>), ArtifactError> {
    let root = parse_single_root(text, limits)?;
    let pairs = root_map(&root)?;
    let _ver = decode_int_field(pairs, "version")?;
    let artifact_name = match find_field(pairs, "name") {
        Some(Node {
            kind: NodeKind::Str(raw),
            ..
        }) => Some(decode_esc(raw)?),
        _ => None,
    };
    let expanded = decode_str_field(pairs, "expanded")?;
    let signature = decode_signature(pairs)?;
    let externs = decode_externs(pairs)?;
    let commands = decode_cmd_sig_list(pairs, "commands", "command")?;
    let pipe_sources = decode_cmd_sig_list(pairs, "pipe_sources", "pipe source")?;
    let host_pure_fns = decode_cmd_sig_list(pairs, "host_pure_fns", "pure host function")?;
    let specialized_commands = decode_str_list(pairs, "specialized_commands")?;
    let opaque_types = decode_opaque_type_specs(pairs)?;
    validate_artifact_opaque_refs(
        &opaque_types,
        &signature,
        &externs,
        &commands,
        &pipe_sources,
        &host_pure_fns,
    )?;
    Ok((
        ArtifactFallbackInfo {
            expanded,
            signature,
            commands,
            pipe_sources,
            host_pure_fns,
            specialized_commands,
            opaque_types,
            externs,
        },
        artifact_name,
    ))
}

/// Recompiles a serialized [`CompiledFn`] artifact against `dialect` using
/// default [`SourceLimits`].
///
/// Extracts [`ArtifactFallbackInfo`] regardless of `:version`, verifies up
/// front that `dialect` provides every recorded command, pipe source, and pure
/// host function with an identical [`CommandSig`], compiles `:expanded`
/// against a prelude-free clone of `dialect` with user macros forbidden, and
/// fails closed with [`ArtifactRecompileError::SignatureMismatch`] if the
/// recompiled [`Signature`] differs from the stored `:signature`.
pub fn recompile_artifact(
    dialect: &Dialect,
    name: &str,
    text: &str,
) -> Result<CompiledFn, ArtifactRecompileError> {
    recompile_artifact_with(dialect, name, text, SourceLimits::default())
}

/// Recompiles a serialized [`CompiledFn`] artifact against `dialect` under
/// custom [`SourceLimits`].
///
/// See [`recompile_artifact`] for the capability validation, prelude
/// stripping, and fail-closed signature check guarantees.
pub fn recompile_artifact_with(
    dialect: &Dialect,
    name: &str,
    text: &str,
    limits: SourceLimits,
) -> Result<CompiledFn, ArtifactRecompileError> {
    let (info, artifact_name) = artifact_fallback_info_and_name_with(text, limits)
        .map_err(ArtifactRecompileError::Artifact)?;
    validate_recompile_opaque_types(&info.opaque_types, dialect.opaque_types())?;
    validate_capabilities("command", &info.commands, dialect.commands())?;
    validate_capabilities("pipe source", &info.pipe_sources, dialect.pipe_sources())?;
    validate_capabilities(
        "pure host function",
        &info.host_pure_fns,
        dialect.pure_fns(),
    )?;
    for expected in &info.specialized_commands {
        if !dialect
            .specialized_commands
            .iter()
            .any(|c| c.name == *expected)
        {
            return Err(ArtifactRecompileError::MissingCapability {
                kind: "specialized command",
                name: expected.clone(),
            });
        }
    }
    let mut recompile_dialect = dialect
        .without_preludes()
        .forbid_user_macros(true)
        .with_source_limits(limits);
    if recompile_dialect.contract().is_none() && recompile_dialect.meta_contract.is_none() {
        let mut floor = crate::SignatureContract::new();
        let mut has_open_record = false;
        for (idx, param) in info.signature.params.iter().enumerate() {
            if let BoundaryType::OpenRecord(fields) = param {
                floor = floor.with_param(
                    idx,
                    crate::ParamConstraint::Exact(BoundaryType::OpenRecord(fields.clone())),
                );
                has_open_record = true;
            }
        }
        if has_open_record {
            recompile_dialect = recompile_dialect.with_contract(floor);
        }
    }
    let compiled = crate::declare_expanded_with(
        &recompile_dialect,
        name,
        artifact_name.as_deref(),
        &info.expanded,
        &info.externs,
    )
    .map_err(ArtifactRecompileError::Compile)?;
    if compiled.signature() != &info.signature {
        return Err(ArtifactRecompileError::SignatureMismatch {
            stored: Box::new(info.signature),
            recompiled: Box::new(compiled.signature().clone()),
        });
    }
    Ok(compiled)
}

fn validate_capabilities(
    kind: &'static str,
    required: &[CommandSig],
    provided: &[CommandSig],
) -> Result<(), ArtifactRecompileError> {
    for expected in required {
        let Some(found) = provided.iter().find(|sig| sig.name == expected.name) else {
            return Err(ArtifactRecompileError::MissingCapability {
                kind,
                name: expected.name.clone(),
            });
        };
        if found != expected {
            return Err(ArtifactRecompileError::CapabilityMismatch {
                kind,
                name: expected.name.clone(),
                expected: Box::new(expected.clone()),
                found: Box::new(found.clone()),
            });
        }
    }
    Ok(())
}

pub(crate) fn fn_from_text(text: &str, limits: SourceLimits) -> Result<CompiledFn, ArtifactError> {
    fn_from_text_with_dialect(None, text, limits)
}

pub(crate) fn fn_from_text_with_dialect(
    dialect: Option<&Dialect>,
    text: &str,
    limits: SourceLimits,
) -> Result<CompiledFn, ArtifactError> {
    let root = parse_single_root(text, limits)?;
    let pairs = root_map(&root)?;
    let ver = decode_int_field(pairs, "version")?;
    if ver != ARTIFACT_VERSION {
        return Err(ArtifactError::UnsupportedVersion(ver));
    }
    let name = decode_str_field(pairs, "name")?;
    let expanded = decode_str_field(pairs, "expanded")?;
    let signature = decode_signature(pairs)?;
    let externs = decode_externs(pairs)?;
    let commands = decode_cmd_sig_list(pairs, "commands", "command")?;
    validate_commands_against_dialect(&commands, dialect)?;
    let pipe_sources = decode_cmd_sig_list(pairs, "pipe_sources", "pipe source")?;
    let host_pure_fns = decode_cmd_sig_list(pairs, "host_pure_fns", "pure host function")?;
    let host_pure_handlers = bind_host_pure_handlers(&host_pure_fns, dialect)?;
    let specialized_commands = decode_str_list(pairs, "specialized_commands")?;
    validate_specialized_commands(&specialized_commands, dialect)?;
    let opaque_types = decode_opaque_type_specs(pairs)?;
    validate_artifact_opaque_refs(
        &opaque_types,
        &signature,
        &externs,
        &commands,
        &pipe_sources,
        &host_pure_fns,
    )?;
    validate_opaque_types_against_dialect(&opaque_types, dialect)?;
    let dyn_schemas = decode_dyn_schemas(pairs)?;
    let mut opaque_codecs = decode_str_list(pairs, "opaque_codecs")?;
    let opaque_codec_handlers = bind_opaque_dyn_codecs(&mut opaque_codecs, &dyn_schemas, dialect)?;
    let meta = decode_meta_field(pairs)?;

    let entry_chunk = u32::try_from(decode_int_field(pairs, "entry_chunk")?)
        .map_err(|_| ArtifactError::InvalidFormat("invalid :entry_chunk".to_string()))?;
    let Some(Node {
        kind: NodeKind::Vector(chunk_nodes, _),
        ..
    }) = find_field(pairs, "chunks")
    else {
        return Err(ArtifactError::InvalidFormat(
            "missing vector :chunks".to_string(),
        ));
    };
    let mut chunks = Vec::with_capacity(chunk_nodes.len());
    for cn in chunk_nodes {
        chunks.push(decode_chunk(cn)?);
    }
    verify_chunks(
        &chunks,
        entry_chunk,
        &host_pure_fns,
        dyn_schemas.len(),
        externs.len(),
    )?;

    let program = Program::from_bytecode(
        Arc::from(name.as_str()),
        Arc::new(ChunkSet::new(chunks)),
        entry_chunk,
        commands,
        pipe_sources,
    )
    .with_host_pure(host_pure_fns, host_pure_handlers)
    .with_specialized_commands(specialized_commands)
    .with_opaque_types(opaque_types)
    .with_dyn_codecs(dyn_schemas, opaque_codecs, opaque_codec_handlers)
    .with_externs(externs);
    Ok(CompiledFn {
        program,
        signature,
        expanded,
        artifact_expanded: None,
        meta,
        linked_from_externs: false,
    })
}

fn decode_meta_field(pairs: &[(Node, Node)]) -> Result<BTreeMap<String, Value>, ArtifactError> {
    let Some(node) = find_field(pairs, "meta") else {
        return Ok(BTreeMap::new());
    };
    let NodeKind::Map(entries, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(
            ":meta must be a map".to_string(),
        ));
    };
    let mut meta = BTreeMap::new();
    for (k_node, v_node) in entries {
        let key = match &k_node.kind {
            NodeKind::Str(s) => decode_esc(s)?,
            NodeKind::Key(k) => k.strip_prefix(':').unwrap_or(k).to_string(),
            _ => {
                return Err(ArtifactError::InvalidFormat(
                    ":meta keys must be strings or keywords".to_string(),
                ));
            }
        };
        if key.is_empty() {
            return Err(ArtifactError::InvalidFormat(
                ":meta key cannot be empty".to_string(),
            ));
        }
        if meta.contains_key(&key) {
            return Err(ArtifactError::InvalidFormat(format!(
                "duplicate :meta key `{key}`"
            )));
        }
        let val = decode_const_value(v_node)?;
        meta.insert(key, val);
    }
    Ok(meta)
}

fn decode_signature(pairs: &[(Node, Node)]) -> Result<Signature, ArtifactError> {
    let Some(Node {
        kind: NodeKind::Map(sig_pairs, _),
        ..
    }) = find_field(pairs, "signature")
    else {
        return Err(ArtifactError::InvalidFormat(
            "missing map :signature".to_string(),
        ));
    };
    decode_signature_map(sig_pairs)
}

fn decode_signature_map(sig_pairs: &[(Node, Node)]) -> Result<Signature, ArtifactError> {
    let Some(Node {
        kind: NodeKind::Vector(param_nodes, _),
        ..
    }) = find_field(sig_pairs, "params")
    else {
        return Err(ArtifactError::InvalidFormat(
            "missing vector :params in signature".to_string(),
        ));
    };
    let mut params = Vec::with_capacity(param_nodes.len());
    for pn in param_nodes {
        params.push(decode_boundary_node(pn)?);
    }
    let Some(ret_node) = find_field(sig_pairs, "ret") else {
        return Err(ArtifactError::InvalidFormat(
            "missing :ret in signature".to_string(),
        ));
    };
    let ret = decode_boundary_node(ret_node)?;
    if ret.contains_open_record() {
        return Err(ArtifactError::InvalidFormat(
            "open record is not allowed in return position".to_string(),
        ));
    }
    let ret_optional = decode_bool_field(sig_pairs, "ret_optional")?;
    let effects = match find_field(sig_pairs, "effects") {
        Some(Node {
            kind: NodeKind::Map(eff_pairs, _),
            ..
        }) => {
            let io = decode_bool_field(eff_pairs, "io")?;
            let io_untagged_field = find_field(eff_pairs, "io-untagged");
            let io_caps_field = find_field(eff_pairs, "io-caps");
            let io_caps = match io_caps_field {
                Some(node) => decode_io_caps_node(node, ":effects")?,
                None => BTreeSet::new(),
            };
            let io_untagged = match io_untagged_field {
                Some(Node {
                    kind: NodeKind::Bool(b),
                    ..
                }) => *b,
                Some(_) => {
                    return Err(ArtifactError::InvalidFormat(
                        "expected bool :io-untagged in :effects".to_string(),
                    ));
                }
                None => {
                    if io_caps_field.is_none() {
                        io
                    } else {
                        false
                    }
                }
            };
            if io != (io_untagged || !io_caps.is_empty()) {
                return Err(ArtifactError::InvalidFormat(
                    "inconsistent :io, :io-untagged, and :io-caps in :effects".to_string(),
                ));
            }
            let Some(Node {
                kind: NodeKind::Vector(fail_nodes, _),
                ..
            }) = find_field(eff_pairs, "fails")
            else {
                return Err(ArtifactError::InvalidFormat(
                    "missing vector :fails in :effects".to_string(),
                ));
            };
            let mut fail_by_name = BTreeMap::new();
            for fn_node in fail_nodes {
                let bt = decode_boundary_node(fn_node)?;
                if bt.contains_open_record() || bt.contains_pipe() {
                    return Err(ArtifactError::InvalidFormat(
                        "invalid failure boundary type in :effects".to_string(),
                    ));
                }
                fail_by_name.entry(bt.to_string()).or_insert(bt);
            }
            Effects {
                io,
                io_untagged,
                io_caps,
                fails: fail_by_name.into_values().collect(),
            }
        }
        Some(_) => {
            return Err(ArtifactError::InvalidFormat(
                ":effects in signature must be a map".to_string(),
            ));
        }
        None => Effects::default(),
    };
    Ok(Signature {
        params,
        ret,
        ret_optional,
        effects,
    })
}

fn decode_externs(pairs: &[(Node, Node)]) -> Result<Vec<(String, Signature)>, ArtifactError> {
    let Some(field) = find_field(pairs, "externs") else {
        return Ok(Vec::new());
    };
    let NodeKind::Vector(nodes, _) = &field.kind else {
        return Err(ArtifactError::InvalidFormat(
            ":externs must be a vector".to_string(),
        ));
    };
    let mut externs = Vec::with_capacity(nodes.len());
    let mut seen = BTreeSet::new();
    for node in nodes {
        let NodeKind::Map(entry_pairs, _) = &node.kind else {
            return Err(ArtifactError::InvalidFormat(
                "extern entry must be a map".to_string(),
            ));
        };
        let name = decode_str_field(entry_pairs, "name")?;
        if name.is_empty() {
            return Err(ArtifactError::InvalidFormat(
                "extern name cannot be empty".to_string(),
            ));
        }
        if !seen.insert(name.clone()) {
            return Err(ArtifactError::InvalidFormat(format!(
                "duplicate extern `{name}` in :externs"
            )));
        }
        let Some(Node {
            kind: NodeKind::Map(sig_pairs, _),
            ..
        }) = find_field(entry_pairs, "sig")
        else {
            return Err(ArtifactError::InvalidFormat(format!(
                "extern `{name}` missing map :sig"
            )));
        };
        let sig = decode_signature_map(sig_pairs)?;
        externs.push((name, sig));
    }
    Ok(externs)
}

fn decode_cmd_sig_list(
    pairs: &[(Node, Node)],
    field_name: &str,
    kind: &str,
) -> Result<Vec<CommandSig>, ArtifactError> {
    let Some(field) = find_field(pairs, field_name) else {
        return Ok(Vec::new());
    };
    let NodeKind::Vector(nodes, _) = &field.kind else {
        return Err(ArtifactError::InvalidFormat(format!(
            ":{field_name} must be a vector"
        )));
    };
    let mut sigs = Vec::with_capacity(nodes.len());
    for node in nodes {
        sigs.push(decode_cmd_sig(node, kind)?);
    }
    Ok(sigs)
}

fn bind_host_pure_handlers(
    host_pure_fns: &[CommandSig],
    dialect: Option<&Dialect>,
) -> Result<Vec<Arc<dyn HostPureFn>>, ArtifactError> {
    if host_pure_fns.is_empty() {
        return Ok(Vec::new());
    }
    let Some(dialect) = dialect else {
        let names: Vec<&str> = host_pure_fns.iter().map(|s| s.name.as_str()).collect();
        return Err(ArtifactError::InvalidFormat(format!(
            "artifact requires pure host function(s) [{}]; load with CompiledFn::from_artifact_text_with_dialect",
            names.join(", ")
        )));
    };
    let mut handlers = Vec::with_capacity(host_pure_fns.len());
    for sig in host_pure_fns {
        let Some(pos) = dialect.pure_fns.iter().position(|d| d.name == sig.name) else {
            return Err(ArtifactError::InvalidFormat(format!(
                "missing pure host function `{}` in dialect",
                sig.name
            )));
        };
        if dialect.pure_fns[pos] != *sig {
            return Err(ArtifactError::InvalidFormat(format!(
                "pure host function `{}` signature mismatch between artifact and dialect",
                sig.name
            )));
        }
        handlers.push(Arc::clone(&dialect.pure_fn_handlers[pos]));
    }
    Ok(handlers)
}

fn decode_str_list(pairs: &[(Node, Node)], field: &str) -> Result<Vec<String>, ArtifactError> {
    let Some(node) = find_field(pairs, field) else {
        return Ok(Vec::new());
    };
    let NodeKind::Vector(items, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(format!(
            "expected vector :{field}"
        )));
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let NodeKind::Str(s) = &item.kind else {
            return Err(ArtifactError::InvalidFormat(format!(
                "expected string entry in :{field}"
            )));
        };
        out.push(decode_esc(s)?);
    }
    Ok(out)
}

fn validate_specialized_commands(
    specialized: &[String],
    dialect: Option<&Dialect>,
) -> Result<(), ArtifactError> {
    if specialized.is_empty() {
        return Ok(());
    }
    let Some(dialect) = dialect else {
        return Err(ArtifactError::InvalidFormat(format!(
            "artifact requires specialized command(s) [{}]; load with CompiledFn::from_artifact_text_with_dialect",
            specialized.join(", ")
        )));
    };
    for name in specialized {
        if !dialect.specialized_commands.iter().any(|c| c.name == *name) {
            return Err(ArtifactError::InvalidFormat(format!(
                "missing specialized command `{name}` in dialect"
            )));
        }
    }
    Ok(())
}

fn decode_opaque_type_specs(pairs: &[(Node, Node)]) -> Result<Vec<OpaqueTypeSpec>, ArtifactError> {
    let Some(node) = find_field(pairs, "opaque_types") else {
        return Ok(Vec::new());
    };
    let NodeKind::Vector(items, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(
            ":opaque_types must be a vector".to_string(),
        ));
    };
    let mut specs = Vec::with_capacity(items.len());
    let mut seen = std::collections::BTreeSet::new();
    for item in items {
        let NodeKind::Map(entry_pairs, _) = &item.kind else {
            return Err(ArtifactError::InvalidFormat(
                "opaque type entry must be a map".to_string(),
            ));
        };
        let name = decode_str_field(entry_pairs, "name")?;
        if crate::lower::BUILTIN_TYPE_NAMES.contains(&name.as_str())
            || !crate::is_valid_opaque_type_name(&name)
        {
            return Err(ArtifactError::InvalidFormat(format!(
                "invalid opaque type name `{name}` in :opaque_types"
            )));
        }
        if !seen.insert(name.clone()) {
            return Err(ArtifactError::InvalidFormat(format!(
                "duplicate opaque type `{name}` in :opaque_types"
            )));
        }
        let key = decode_bool_field(entry_pairs, "key")?;
        let ord = decode_bool_field(entry_pairs, "ord")?;
        specs.push(OpaqueTypeSpec::new(name).with_key(key).with_ord(ord));
    }
    Ok(specs)
}

fn validate_artifact_opaque_refs(
    opaque_types: &[OpaqueTypeSpec],
    signature: &Signature,
    externs: &[(String, Signature)],
    commands: &[CommandSig],
    pipe_sources: &[CommandSig],
    host_pure_fns: &[CommandSig],
) -> Result<(), ArtifactError> {
    let lookup = |name: &str| {
        opaque_types
            .iter()
            .find(|spec| spec.name() == name)
            .map(OpaqueTypeSpec::is_key)
    };
    validate_signature_opaque_refs(signature, "signature", &lookup)?;
    for (ext_name, ext_sig) in externs {
        validate_signature_opaque_refs(ext_sig, &format!("extern `{ext_name}`"), &lookup)?;
    }
    for sig in commands {
        sig.validate_opaque_types("command", lookup)
            .map_err(ArtifactError::InvalidFormat)?;
    }
    for sig in pipe_sources {
        sig.validate_opaque_types("pipe source", lookup)
            .map_err(ArtifactError::InvalidFormat)?;
    }
    for sig in host_pure_fns {
        sig.validate_opaque_types("pure host function", lookup)
            .map_err(ArtifactError::InvalidFormat)?;
    }
    Ok(())
}

fn validate_signature_opaque_refs<F>(
    signature: &Signature,
    context: &str,
    lookup: &F,
) -> Result<(), ArtifactError>
where
    F: Fn(&str) -> Option<bool>,
{
    for param in &signature.params {
        param
            .validate_opaque_types(lookup)
            .map_err(|msg| ArtifactError::InvalidFormat(format!("{context} param {msg}")))?;
    }
    signature
        .ret
        .validate_opaque_types(lookup)
        .map_err(|msg| ArtifactError::InvalidFormat(format!("{context} return {msg}")))?;
    for fail in &signature.effects.fails {
        fail.validate_opaque_types(lookup)
            .map_err(|msg| ArtifactError::InvalidFormat(format!("{context} failure {msg}")))?;
    }
    Ok(())
}

fn validate_opaque_types_against_dialect(
    opaque_types: &[OpaqueTypeSpec],
    dialect: Option<&Dialect>,
) -> Result<(), ArtifactError> {
    if opaque_types.is_empty() {
        return Ok(());
    }
    let Some(dialect) = dialect else {
        let names: Vec<&str> = opaque_types.iter().map(OpaqueTypeSpec::name).collect();
        return Err(ArtifactError::InvalidFormat(format!(
            "artifact requires opaque type(s) [{}]; load with CompiledFn::from_artifact_text_with_dialect",
            names.join(", ")
        )));
    };
    for expected in opaque_types {
        let Some(found) = dialect
            .opaque_types()
            .iter()
            .find(|spec| spec.name() == expected.name())
        else {
            return Err(ArtifactError::InvalidFormat(format!(
                "missing opaque type `{}` in dialect",
                expected.name()
            )));
        };
        if found != expected {
            return Err(ArtifactError::InvalidFormat(format!(
                "opaque type `{}` flag mismatch between artifact (key={}, ord={}) and dialect (key={}, ord={})",
                expected.name(),
                expected.is_key(),
                expected.is_ord(),
                found.is_key(),
                found.is_ord(),
            )));
        }
    }
    Ok(())
}

fn decode_dyn_schemas(
    pairs: &[(Node, Node)],
) -> Result<Vec<crate::decode::DynSchema>, ArtifactError> {
    let Some(node) = find_field(pairs, "dyn_schemas") else {
        return Ok(Vec::new());
    };
    let NodeKind::Vector(items, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(
            ":dyn_schemas must be a vector".to_string(),
        ));
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(decode_dyn_schema(item)?);
    }
    Ok(out)
}

fn decode_dyn_schema(root: &Node) -> Result<crate::decode::DynSchema, ArtifactError> {
    use crate::decode::DynSchema;
    enum Task<'a> {
        Enter(&'a Node<'a>),
        BuildOption,
        BuildList,
        BuildMap,
        BuildTuple(usize),
        BuildRecord(Vec<Arc<str>>),
        BuildEnum {
            name: Arc<str>,
            tags: Vec<(Arc<str>, bool)>,
        },
    }

    let mut stack = vec![Task::Enter(root)];
    let mut built: Vec<DynSchema> = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            Task::Enter(node) => match &node.kind {
                NodeKind::Str(s) => match decode_esc(s)?.as_str() {
                    "int" => built.push(DynSchema::Int),
                    "float" => built.push(DynSchema::Float),
                    "bool" => built.push(DynSchema::Bool),
                    "text" => built.push(DynSchema::Text),
                    "unit" => built.push(DynSchema::Unit),
                    "dyn" => built.push(DynSchema::Dyn),
                    other => {
                        return Err(ArtifactError::InvalidFormat(format!(
                            "unknown dyn schema `{other}`"
                        )));
                    }
                },
                NodeKind::Vector(items, _) => {
                    let Some(Node {
                        kind: NodeKind::Str(tag_raw),
                        ..
                    }) = items.first()
                    else {
                        return Err(ArtifactError::InvalidFormat(
                            "dyn schema vector must start with tag string".to_string(),
                        ));
                    };
                    match decode_esc(tag_raw)?.as_str() {
                        "option" if items.len() == 2 => {
                            stack.push(Task::BuildOption);
                            stack.push(Task::Enter(&items[1]));
                        }
                        "list" if items.len() == 2 => {
                            stack.push(Task::BuildList);
                            stack.push(Task::Enter(&items[1]));
                        }
                        "map" if items.len() == 2 => {
                            stack.push(Task::BuildMap);
                            stack.push(Task::Enter(&items[1]));
                        }
                        "opaque" if items.len() == 2 => {
                            let NodeKind::Str(raw_name) = &items[1].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "opaque dyn schema name must be a string".to_string(),
                                ));
                            };
                            let name = decode_esc(raw_name)?;
                            if name.is_empty() {
                                return Err(ArtifactError::InvalidFormat(
                                    "opaque dyn schema name cannot be empty".to_string(),
                                ));
                            }
                            built.push(DynSchema::Opaque(Arc::from(name)));
                        }
                        "tuple" if items.len() == 2 => {
                            let NodeKind::Vector(elems, _) = &items[1].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "tuple dyn schema expects element vector".to_string(),
                                ));
                            };
                            stack.push(Task::BuildTuple(elems.len()));
                            for elem in elems.iter().rev() {
                                stack.push(Task::Enter(elem));
                            }
                        }
                        "record" if items.len() == 2 => {
                            let NodeKind::Vector(entries, _) = &items[1].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "record dyn schema expects field vector".to_string(),
                                ));
                            };
                            let mut names = Vec::with_capacity(entries.len());
                            let mut val_nodes = Vec::with_capacity(entries.len());
                            for entry in entries {
                                let NodeKind::Vector(pair, _) = &entry.kind else {
                                    return Err(ArtifactError::InvalidFormat(
                                        "record dyn schema field must be [name schema]".to_string(),
                                    ));
                                };
                                if pair.len() != 2 {
                                    return Err(ArtifactError::InvalidFormat(
                                        "record dyn schema field must have 2 items".to_string(),
                                    ));
                                }
                                let NodeKind::Str(raw_k) = &pair[0].kind else {
                                    return Err(ArtifactError::InvalidFormat(
                                        "record dyn schema field name must be a string".to_string(),
                                    ));
                                };
                                names.push(Arc::from(decode_esc(raw_k)?));
                                val_nodes.push(&pair[1]);
                            }
                            stack.push(Task::BuildRecord(names));
                            for vn in val_nodes.into_iter().rev() {
                                stack.push(Task::Enter(vn));
                            }
                        }
                        "enum" if items.len() == 3 => {
                            let NodeKind::Str(raw_name) = &items[1].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "enum dyn schema name must be a string".to_string(),
                                ));
                            };
                            let enum_name = Arc::from(decode_esc(raw_name)?);
                            let NodeKind::Vector(entries, _) = &items[2].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "enum dyn schema expects variant vector".to_string(),
                                ));
                            };
                            let mut tags = Vec::with_capacity(entries.len());
                            let mut payload_nodes = Vec::new();
                            for entry in entries {
                                let NodeKind::Vector(pair, _) = &entry.kind else {
                                    return Err(ArtifactError::InvalidFormat(
                                        "enum dyn schema variant must be [tag payload]".to_string(),
                                    ));
                                };
                                if pair.len() != 2 {
                                    return Err(ArtifactError::InvalidFormat(
                                        "enum dyn schema variant must have 2 items".to_string(),
                                    ));
                                }
                                let NodeKind::Str(raw_t) = &pair[0].kind else {
                                    return Err(ArtifactError::InvalidFormat(
                                        "enum dyn schema variant tag must be a string".to_string(),
                                    ));
                                };
                                let tag = Arc::from(decode_esc(raw_t)?);
                                if matches!(pair[1].kind, NodeKind::Nil) {
                                    tags.push((tag, false));
                                } else {
                                    tags.push((tag, true));
                                    payload_nodes.push(&pair[1]);
                                }
                            }
                            stack.push(Task::BuildEnum {
                                name: enum_name,
                                tags,
                            });
                            for pn in payload_nodes.into_iter().rev() {
                                stack.push(Task::Enter(pn));
                            }
                        }
                        other => {
                            return Err(ArtifactError::InvalidFormat(format!(
                                "invalid dyn schema `{other}`"
                            )));
                        }
                    }
                }
                _ => {
                    return Err(ArtifactError::InvalidFormat(
                        "expected string or vector for dyn schema".to_string(),
                    ));
                }
            },
            Task::BuildOption => {
                let inner = built.pop().expect("option schema");
                built.push(DynSchema::Option(Box::new(inner)));
            }
            Task::BuildList => {
                let inner = built.pop().expect("list schema");
                built.push(DynSchema::List(Box::new(inner)));
            }
            Task::BuildMap => {
                let inner = built.pop().expect("map schema");
                built.push(DynSchema::Map(Box::new(inner)));
            }
            Task::BuildTuple(len) => {
                let elems = built.split_off(built.len().saturating_sub(len));
                built.push(DynSchema::Tuple(elems));
            }
            Task::BuildRecord(names) => {
                let vals = built.split_off(built.len().saturating_sub(names.len()));
                built.push(DynSchema::Record(names.into_iter().zip(vals).collect()));
            }
            Task::BuildEnum { name, tags } => {
                let payload_count = tags.iter().filter(|(_, has)| *has).count();
                let mut payloads = built
                    .split_off(built.len().saturating_sub(payload_count))
                    .into_iter();
                let mut variants = Vec::with_capacity(tags.len());
                for (tag, has_payload) in tags {
                    let p = if has_payload { payloads.next() } else { None };
                    variants.push((tag, p));
                }
                built.push(DynSchema::Enum { name, variants });
            }
        }
    }
    Ok(built.pop().expect("decoded dyn schema"))
}

fn bind_opaque_dyn_codecs(
    opaque_codecs: &mut [String],
    dyn_schemas: &[crate::decode::DynSchema],
    dialect: Option<&Dialect>,
) -> Result<Vec<Arc<dyn crate::decode::HostDynCodec>>, ArtifactError> {
    let mut seen = BTreeSet::new();
    for name in opaque_codecs.iter() {
        if name.is_empty() {
            return Err(ArtifactError::InvalidFormat(
                "empty opaque codec name in :opaque_codecs".to_string(),
            ));
        }
        if !seen.insert(name.clone()) {
            return Err(ArtifactError::InvalidFormat(format!(
                "duplicate opaque codec `{name}` in :opaque_codecs"
            )));
        }
    }
    let mut required = BTreeSet::new();
    for schema in dyn_schemas {
        schema.collect_opaque_codecs(&mut required);
    }
    for req in &required {
        if !seen.contains(req) {
            return Err(ArtifactError::InvalidFormat(format!(
                "dyn schema references opaque codec `{req}` missing from :opaque_codecs"
            )));
        }
    }
    opaque_codecs.sort();
    if opaque_codecs.is_empty() {
        return Ok(Vec::new());
    }
    let Some(dialect) = dialect else {
        return Err(ArtifactError::InvalidFormat(format!(
            "artifact requires opaque dyn codec(s) [{}]; load with CompiledFn::from_artifact_text_with_dialect",
            opaque_codecs.join(", ")
        )));
    };
    let mut handlers = Vec::with_capacity(opaque_codecs.len());
    for name in opaque_codecs.iter() {
        let Some(handler) = dialect.opaque_dyn_codec_handler(name) else {
            return Err(ArtifactError::InvalidFormat(format!(
                "missing opaque dyn codec `{name}` in dialect"
            )));
        };
        handlers.push(handler);
    }
    Ok(handlers)
}

fn validate_recompile_opaque_types(
    required: &[OpaqueTypeSpec],
    provided: &[OpaqueTypeSpec],
) -> Result<(), ArtifactRecompileError> {
    for expected in required {
        let Some(found) = provided.iter().find(|spec| spec.name() == expected.name()) else {
            return Err(ArtifactRecompileError::MissingCapability {
                kind: "opaque type",
                name: expected.name().to_string(),
            });
        };
        if found != expected {
            return Err(ArtifactRecompileError::OpaqueTypeMismatch {
                name: expected.name().to_string(),
                expected: expected.clone(),
                found: found.clone(),
            });
        }
    }
    Ok(())
}

fn validate_commands_against_dialect(
    commands: &[CommandSig],
    dialect: Option<&Dialect>,
) -> Result<(), ArtifactError> {
    let Some(dialect) = dialect else {
        return Ok(());
    };
    for expected in commands {
        let Some(found) = dialect
            .commands()
            .iter()
            .find(|sig| sig.name == expected.name)
        else {
            return Err(ArtifactError::InvalidFormat(format!(
                "missing command `{}` in dialect",
                expected.name
            )));
        };
        if found != expected {
            return Err(ArtifactError::InvalidFormat(format!(
                "command `{}` signature mismatch between artifact and dialect",
                expected.name
            )));
        }
    }
    Ok(())
}

fn decode_io_caps_node(node: &Node, context: &str) -> Result<BTreeSet<String>, ArtifactError> {
    let NodeKind::Vector(items, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(format!(
            "expected vector :io-caps in {context}"
        )));
    };
    let mut caps = BTreeSet::new();
    for item in items {
        let NodeKind::Str(raw) = &item.kind else {
            return Err(ArtifactError::InvalidFormat(format!(
                "expected string entry in :io-caps in {context}"
            )));
        };
        let cap = decode_esc(raw)?;
        if !crate::io::is_valid_io_capability_name(&cap) {
            return Err(ArtifactError::InvalidFormat(format!(
                "invalid IO capability `{cap}` in {context}"
            )));
        }
        if !caps.insert(cap.clone()) {
            return Err(ArtifactError::InvalidFormat(format!(
                "duplicate IO capability `{cap}` in {context}"
            )));
        }
    }
    Ok(caps)
}

fn decode_cmd_sig(node: &Node, kind: &str) -> Result<CommandSig, ArtifactError> {
    let NodeKind::Map(pairs, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(
            "command sig must be map".to_string(),
        ));
    };
    let name = decode_str_field(pairs, "name")?;
    let Some(Node {
        kind: NodeKind::Vector(pnodes, _),
        ..
    }) = find_field(pairs, "params")
    else {
        return Err(ArtifactError::InvalidFormat(
            "command sig missing :params".to_string(),
        ));
    };
    let mut params = Vec::with_capacity(pnodes.len());
    for pn in pnodes {
        params.push(decode_cmd_type(pn)?);
    }
    let Some(ret_node) = find_field(pairs, "ret") else {
        return Err(ArtifactError::InvalidFormat(
            "command sig missing :ret".to_string(),
        ));
    };
    let ret = decode_cmd_type(ret_node)?;
    let io_caps = match find_field(pairs, "io-caps") {
        Some(caps_node) => decode_io_caps_node(caps_node, kind)?,
        None => BTreeSet::new(),
    };
    if kind != "command" && !io_caps.is_empty() {
        return Err(ArtifactError::InvalidFormat(format!(
            "{kind} `{name}` cannot declare IO capabilities"
        )));
    }
    let sig = CommandSig::new(name, params, ret).with_io_capabilities(io_caps);
    sig.validate(kind).map_err(ArtifactError::InvalidFormat)?;
    Ok(sig)
}

fn decode_cmd_type(root: &Node) -> Result<CommandType, ArtifactError> {
    enum Task<'a> {
        Enter(&'a Node<'a>),
        FinishResult,
        FinishList,
        FinishMap(KeyType),
        FinishTuple(usize),
        FinishRecord { keys: Vec<String>, open: bool },
    }

    let mut stack = vec![Task::Enter(root)];
    let mut results: Vec<CommandType> = Vec::new();

    while let Some(task) = stack.pop() {
        match task {
            Task::Enter(node) => {
                let NodeKind::Vector(items, _) = &node.kind else {
                    return Err(ArtifactError::InvalidFormat(
                        "command type must be vector".to_string(),
                    ));
                };
                let Some(Node {
                    kind: NodeKind::Str(tag),
                    ..
                }) = items.first()
                else {
                    return Err(ArtifactError::InvalidFormat(
                        "command type missing tag".to_string(),
                    ));
                };
                match *tag {
                    "scalar" if items.len() == 2 => {
                        results.push(CommandType::Scalar(decode_boundary_node(&items[1])?));
                    }
                    "option" if items.len() == 2 => {
                        results.push(CommandType::Option(decode_boundary_node(&items[1])?));
                    }
                    "result" if items.len() == 3 => {
                        stack.push(Task::FinishResult);
                        stack.push(Task::Enter(&items[2]));
                        stack.push(Task::Enter(&items[1]));
                    }
                    "list" if items.len() == 2 => {
                        stack.push(Task::FinishList);
                        stack.push(Task::Enter(&items[1]));
                    }
                    "map" if items.len() == 3 => {
                        let kty = decode_key_type(&items[1])?;
                        stack.push(Task::FinishMap(kty));
                        stack.push(Task::Enter(&items[2]));
                    }
                    "tuple" if items.len() == 2 => {
                        let NodeKind::Vector(tnodes, _) = &items[1].kind else {
                            return Err(ArtifactError::InvalidFormat(
                                "expected tuple element vector".into(),
                            ));
                        };
                        if tnodes.len() < 2 {
                            return Err(ArtifactError::InvalidFormat(
                                "tuple command type requires at least 2 elements".into(),
                            ));
                        }
                        stack.push(Task::FinishTuple(tnodes.len()));
                        for tn in tnodes.iter().rev() {
                            stack.push(Task::Enter(tn));
                        }
                    }
                    "record" | "open_record" if items.len() == 2 => {
                        let open = *tag == "open_record";
                        let NodeKind::Vector(fnodes, _) = &items[1].kind else {
                            return Err(ArtifactError::InvalidFormat(
                                "expected record field vector".into(),
                            ));
                        };
                        let mut keys = Vec::with_capacity(fnodes.len());
                        let mut subnodes = Vec::with_capacity(fnodes.len());
                        for fnode in fnodes {
                            let NodeKind::Vector(pair, _) = &fnode.kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected record field [name type] pair".into(),
                                ));
                            };
                            if pair.len() != 2 {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected record field [name type] pair".into(),
                                ));
                            }
                            let NodeKind::Str(raw_k) = &pair[0].kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "expected record field name".into(),
                                ));
                            };
                            let k = decode_esc(raw_k)?;
                            if k.is_empty() {
                                return Err(ArtifactError::InvalidFormat(
                                    "record field name cannot be empty".into(),
                                ));
                            }
                            keys.push(k);
                            subnodes.push(&pair[1]);
                        }
                        stack.push(Task::FinishRecord { keys, open });
                        for sub in subnodes.into_iter().rev() {
                            stack.push(Task::Enter(sub));
                        }
                    }
                    "opaque" if items.len() == 2 => {
                        let NodeKind::Str(raw_name) = &items[1].kind else {
                            return Err(ArtifactError::InvalidFormat(
                                "expected opaque type name string".into(),
                            ));
                        };
                        let name = decode_esc(raw_name)?;
                        if name.is_empty() {
                            return Err(ArtifactError::InvalidFormat(
                                "opaque command type name must be non-empty".into(),
                            ));
                        }
                        results.push(CommandType::Opaque(name));
                    }
                    "any" if items.len() == 1 => results.push(CommandType::Any),
                    _ => {
                        return Err(ArtifactError::InvalidFormat(
                            "invalid command type".to_string(),
                        ));
                    }
                }
            }
            Task::FinishResult => {
                let err = results.pop().expect("result err");
                let ok = results.pop().expect("result ok");
                results.push(CommandType::result(ok, err));
            }
            Task::FinishList => {
                let elem = results.pop().expect("list elem");
                results.push(CommandType::list(elem));
            }
            Task::FinishMap(kty) => {
                let v = results.pop().expect("map val");
                results.push(CommandType::map(kty, v));
            }
            Task::FinishTuple(len) => {
                let start = results.len() - len;
                let tys: Vec<CommandType> = results.drain(start..).collect();
                results.push(CommandType::tuple(tys));
            }
            Task::FinishRecord { keys, open } => {
                let start = results.len() - keys.len();
                let mut fields = BTreeMap::new();
                for (k, v) in keys.into_iter().zip(results.drain(start..)) {
                    if fields.insert(k, v).is_some() {
                        return Err(ArtifactError::InvalidFormat(
                            "duplicate field in record command type".into(),
                        ));
                    }
                }
                let ty = if open {
                    CommandType::OpenRecord(fields)
                } else {
                    CommandType::Record(fields)
                };
                results.push(ty);
            }
        }
    }

    Ok(results.pop().expect("root command type"))
}

fn decode_chunk(node: &Node) -> Result<Chunk, ArtifactError> {
    let NodeKind::Map(pairs, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(
            "chunk must be map".to_string(),
        ));
    };
    let params_count = u16::try_from(decode_int_field(pairs, "params")?)
        .map_err(|_| ArtifactError::InvalidFormat("invalid chunk :params".to_string()))?;
    let locals_count = u16::try_from(decode_int_field(pairs, "locals")?)
        .map_err(|_| ArtifactError::InvalidFormat("invalid chunk :locals".to_string()))?;
    let Some(Node {
        kind: NodeKind::Vector(ins_nodes, _),
        ..
    }) = find_field(pairs, "code")
    else {
        return Err(ArtifactError::InvalidFormat(
            "chunk missing :code".to_string(),
        ));
    };
    let mut code = Vec::with_capacity(ins_nodes.len());
    let mut positions = Vec::with_capacity(ins_nodes.len());
    let mut pools = crate::bytecode::ChunkPools::default();
    for ins in ins_nodes {
        let NodeKind::Vector(parts, _) = &ins.kind else {
            return Err(ArtifactError::InvalidFormat(
                "instruction entry must be [line col op]".to_string(),
            ));
        };
        let [Node {
            kind: NodeKind::Int(line),
            ..
        }, Node {
            kind: NodeKind::Int(col),
            ..
        }, op_node] = parts.as_slice()
        else {
            return Err(ArtifactError::InvalidFormat(
                "instruction entry must be [line col op]".to_string(),
            ));
        };
        positions.push(Pos {
            line: u32::try_from(*line).unwrap_or(0),
            col: u32::try_from(*col).unwrap_or(0),
        });
        code.push(decode_op(op_node, &mut pools)?);
    }
    let has_effects = find_field(pairs, "has_effects")
        .and_then(|n| match n.kind {
            NodeKind::Bool(b) => Some(b),
            _ => None,
        })
        .unwrap_or(false);
    Ok(Chunk {
        params_count,
        locals_count,
        code,
        positions,
        pools,
        source: None,
        has_effects,
    })
}

fn decode_u16(node: &Node) -> Result<u16, ArtifactError> {
    let NodeKind::Int(n) = node.kind else {
        return Err(ArtifactError::InvalidFormat("expected u16 int".to_string()));
    };
    u16::try_from(n).map_err(|_| ArtifactError::InvalidFormat("u16 out of range".to_string()))
}

fn decode_u32(node: &Node) -> Result<u32, ArtifactError> {
    let NodeKind::Int(n) = node.kind else {
        return Err(ArtifactError::InvalidFormat("expected u32 int".to_string()));
    };
    u32::try_from(n).map_err(|_| ArtifactError::InvalidFormat("u32 out of range".to_string()))
}

fn write_const_value(out: &mut String, v: &Value) {
    write_with(out, v, &mut ConstText);
}

/// The text form of a `LoadConst` constant: each value a vector tagged
/// with its kind, `["list" [...]]`, `["int" 1]`.
struct ConstText;

impl<'a> ValueWriter<'a> for ConstText {
    fn open(&mut self, out: &mut String, v: &'a Value) -> Option<Level<'a>> {
        let (close, spaced) = match v {
            Value::List(_) => {
                out.push_str("[\"list\" [");
                ("]]", false)
            }
            Value::Tuple(_) => {
                out.push_str("[\"tuple\" [");
                ("]]", false)
            }
            Value::Map(_) => {
                out.push_str("[\"map\" [");
                ("]]", false)
            }
            Value::Record(_) => {
                out.push_str("[\"record\" [");
                ("]]", false)
            }
            Value::Set(s) => {
                out.push_str("[\"set\" [");
                for (i, key) in s.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    write_const_key(out, key);
                }
                out.push_str("]]");
                return None;
            }
            Value::Variant(variant) => {
                out.push_str("[\"variant\" ");
                write_str(out, &variant.enum_name);
                out.push(' ');
                write_str(out, &variant.tag);
                if variant.ordinal != 0 {
                    out.push_str(" :ord ");
                    out.push_str(&variant.ordinal.to_string());
                }
                if variant.payload.is_none() {
                    out.push(']');
                    return None;
                }
                ("]", true)
            }
            Value::Result(Ok(_)) => {
                out.push_str("[\"ok\" ");
                ("]", false)
            }
            Value::Result(Err(_)) => {
                out.push_str("[\"err\" ");
                ("]", false)
            }
            scalar => {
                write_const_scalar(out, scalar);
                return None;
            }
        };
        v.children().map(|children| Level {
            children,
            close,
            spaced,
        })
    }

    fn entry_key(&mut self, out: &mut String, key: &crate::value::Key) {
        write_const_key(out, key);
    }

    fn field_name(&mut self, out: &mut String, name: &str) {
        write_str(out, name);
    }
}

fn write_const_key(out: &mut String, key: &crate::value::Key) {
    let mut cur = key;
    let mut closes = 0usize;
    loop {
        match cur {
            crate::value::Key::Int(n) => {
                out.push_str("[\"int\" ");
                out.push_str(&n.to_string());
                out.push(']');
                break;
            }
            crate::value::Key::Bool(b) => {
                out.push_str("[\"bool\" ");
                out.push_str(if *b { "true" } else { "false" });
                out.push(']');
                break;
            }
            crate::value::Key::Char(c) => {
                out.push_str("[\"char\" ");
                write_char(out, *c);
                out.push(']');
                break;
            }
            crate::value::Key::Text(s) => {
                out.push_str("[\"text\" ");
                write_str(out, s);
                out.push(']');
                break;
            }
            crate::value::Key::Variant(variant) => {
                out.push_str("[\"variant\" ");
                write_str(out, &variant.enum_name);
                out.push(' ');
                write_str(out, &variant.tag);
                if variant.ordinal != 0 {
                    out.push_str(" :ord ");
                    out.push_str(&variant.ordinal.to_string());
                }
                match &variant.payload {
                    None => {
                        out.push(']');
                        break;
                    }
                    Some(next) => {
                        out.push(' ');
                        closes += 1;
                        cur = next;
                    }
                }
            }
            crate::value::Key::Bytes(_) | crate::value::Key::Opaque(_) => {
                unreachable!("non-ground bytes/opaque key in LoadConst")
            }
        }
    }
    for _ in 0..closes {
        out.push(']');
    }
}

fn write_const_scalar(out: &mut String, v: &Value) {
    match v {
        Value::Int(n) => {
            out.push_str("[\"int\" ");
            out.push_str(&n.to_string());
            out.push(']');
        }
        Value::Float(x) => {
            out.push_str("[\"float\" ");
            write_float(out, *x);
            out.push(']');
        }
        Value::Bool(b) => {
            out.push_str("[\"bool\" ");
            out.push_str(if *b { "true" } else { "false" });
            out.push(']');
        }
        Value::Char(c) => {
            out.push_str("[\"char\" ");
            write_char(out, *c);
            out.push(']');
        }
        Value::Text(s) => {
            out.push_str("[\"text\" ");
            write_str(out, s);
            out.push(']');
        }
        Value::Unit => out.push_str("[\"unit\"]"),
        Value::Option(None) => out.push_str("[\"nil\"]"),
        Value::Dyn(d) => {
            out.push_str("[\"dyn\" ");
            write_str(out, &d.to_json());
            out.push(']');
        }
        _ => unreachable!("non-ground value in LoadConst"),
    }
}

fn decode_const_value(node: &Node) -> Result<Value, ArtifactError> {
    decode_with(node, &ConstText)
}

impl<'a, 'e> ValueReader<'a, 'e> for ConstText {
    type Error = ArtifactError;

    fn invalid(&self, message: String) -> ArtifactError {
        ArtifactError::InvalidFormat(message)
    }

    fn level(
        &self,
        node: &'a Node<'e>,
        walk: &mut DecodeWalk<'a, 'e>,
    ) -> Result<Option<Value>, ArtifactError> {
        let NodeKind::Vector(items, _) = &node.kind else {
            return Err(ArtifactError::InvalidFormat(
                "const value must be vector".to_string(),
            ));
        };
        let Some(Node {
            kind: NodeKind::Str(tag),
            ..
        }) = items.first()
        else {
            return Err(ArtifactError::InvalidFormat(
                "const value missing tag".to_string(),
            ));
        };
        let value = match (*tag, items.as_slice()) {
            (
                "int",
                [_, Node {
                    kind: NodeKind::Int(n),
                    ..
                }],
            ) => Value::Int(*n),
            (
                "float",
                [_, Node {
                    kind: NodeKind::Double(x),
                    ..
                }],
            ) => Value::Float(x.0),
            (
                "bool",
                [_, Node {
                    kind: NodeKind::Bool(b),
                    ..
                }],
            ) => Value::Bool(*b),
            (
                "char",
                [_, Node {
                    kind: NodeKind::Char(c),
                    ..
                }],
            ) => Value::Char(*c),
            (
                "text",
                [_, Node {
                    kind: NodeKind::Str(s),
                    ..
                }],
            ) => Value::Text(Arc::from(decode_esc(s)?)),
            ("unit", [_]) => Value::Unit,
            ("nil", [_]) => Value::nil(),
            (
                "dyn",
                [_, Node {
                    kind: NodeKind::Str(s),
                    ..
                }],
            ) => {
                let json = decode_esc(s)?;
                let dyn_val = crate::dyn_val::DynVal::from_json(&json)
                    .map_err(|e| ArtifactError::InvalidFormat(e.to_string()))?;
                Value::dyn_val(dyn_val)
            }
            ("ok", [_, inner]) => {
                walk.exit(Build::Ok);
                walk.enter(Read::Node(inner));
                return Ok(None);
            }
            ("err", [_, inner]) => {
                walk.exit(Build::Err);
                walk.enter(Read::Node(inner));
                return Ok(None);
            }
            (
                "list" | "tuple" | "set" | "map" | "record",
                [_, Node {
                    kind: NodeKind::Vector(elems, _),
                    ..
                }],
            ) => {
                schedule_const_container(tag, elems, walk)?;
                return Ok(None);
            }
            (
                "variant",
                [_, Node {
                    kind: NodeKind::Str(raw_enum),
                    ..
                }, Node {
                    kind: NodeKind::Str(raw_tag),
                    ..
                }, rest @ ..],
            ) => {
                let enum_name = decode_esc(raw_enum)?;
                let tag = decode_esc(raw_tag)?;
                if enum_name.is_empty() || tag.is_empty() {
                    return Err(ArtifactError::InvalidFormat(
                        "const variant enum name and tag must be non-empty".to_string(),
                    ));
                }
                let (ordinal, payload) = match rest {
                    [] => (0u32, None),
                    [p] => (0u32, Some(p)),
                    [ord_key, Node {
                        kind: NodeKind::Int(raw_ord),
                        ..
                    }] if key_matches(ord_key, "ord") => {
                        let ordinal = u32::try_from(*raw_ord).map_err(|_| {
                            ArtifactError::InvalidFormat(
                                "const variant ordinal out of range".into(),
                            )
                        })?;
                        (ordinal, None)
                    }
                    [ord_key, Node {
                        kind: NodeKind::Int(raw_ord),
                        ..
                    }, p]
                        if key_matches(ord_key, "ord") =>
                    {
                        let ordinal = u32::try_from(*raw_ord).map_err(|_| {
                            ArtifactError::InvalidFormat(
                                "const variant ordinal out of range".into(),
                            )
                        })?;
                        (ordinal, Some(p))
                    }
                    _ => {
                        return Err(ArtifactError::InvalidFormat(
                            "invalid const variant form".to_string(),
                        ))
                    }
                };
                let Some(payload) = payload else {
                    return Ok(Some(Value::variant_with_ordinal(
                        enum_name, tag, ordinal, None,
                    )));
                };
                walk.exit(Build::Variant {
                    enum_name,
                    tag,
                    ordinal,
                    payload: true,
                });
                walk.enter(Read::Node(payload));
                return Ok(None);
            }
            _ => {
                return Err(ArtifactError::InvalidFormat(format!(
                    "unknown const value tag `{tag}`"
                )))
            }
        };
        Ok(Some(value))
    }
}

/// Schedules the elements of a constant list, tuple, set, map or record
/// and its build; a malformed record key schedules the values a
/// left-to-right reading decodes before it, then the error.
fn schedule_const_container<'a, 'e>(
    tag: &str,
    elems: &'a [Node<'e>],
    walk: &mut DecodeWalk<'a, 'e>,
) -> Result<(), ArtifactError> {
    let even = |what: &str| {
        if elems.len().is_multiple_of(2) {
            Ok(elems.as_chunks::<2>().0)
        } else {
            Err(ArtifactError::InvalidFormat(format!(
                "const {what} entries must be even"
            )))
        }
    };
    match tag {
        "list" | "tuple" => {
            walk.exit(match tag {
                "list" => Build::List(elems.len()),
                _ => Build::Tuple(elems.len()),
            });
            walk.enter_all(elems.iter().map(Read::Node));
        }
        "set" => {
            walk.exit(Build::Set(elems.len()));
            walk.enter_all(elems.iter().flat_map(|elem| {
                [
                    Read::Node(elem),
                    Read::Key("const set member is not a scalar"),
                ]
            }));
        }
        "map" => {
            let pairs = even("map")?;
            walk.exit(Build::Map(pairs.len()));
            walk.enter_all(pairs.iter().flat_map(|[key, value]| {
                [
                    Read::Node(key),
                    Read::Key("const map key is not a scalar"),
                    Read::Node(value),
                ]
            }));
        }
        _ => schedule_const_record(even("record")?, walk),
    }
    Ok(())
}

fn schedule_const_record<'a, 'e>(pairs: &'a [[Node<'e>; 2]], walk: &mut DecodeWalk<'a, 'e>) {
    let values = |pairs: &'a [[Node<'e>; 2]]| pairs.iter().map(|[_, value]| Read::Node(value));
    let mut names = Vec::with_capacity(pairs.len());
    for (index, [key, _]) in pairs.iter().enumerate() {
        let name = match &key.kind {
            NodeKind::Str(raw) => unescape_str(raw).map_err(str::to_string),
            _ => Err("const record key must be string".to_string()),
        };
        match name {
            Ok(name) => names.push(Arc::from(name)),
            Err(error) => {
                walk.enter_all(values(&pairs[..index]).chain([Read::Fail(error)]));
                return;
            }
        }
    }
    walk.exit(Build::Record(names));
    walk.enter_all(values(pairs));
}

fn decode_op(node: &Node, pools: &mut crate::bytecode::ChunkPools) -> Result<Op, ArtifactError> {
    let NodeKind::Vector(items, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(
            "op must be vector".to_string(),
        ));
    };
    let Some(Node {
        kind: NodeKind::Str(tag),
        ..
    }) = items.first()
    else {
        return Err(ArtifactError::InvalidFormat("op missing tag".to_string()));
    };
    match (*tag, items.as_slice()) {
        (
            "int",
            [_, Node {
                kind: NodeKind::Int(n),
                ..
            }],
        ) => Ok(Op::LoadInt(*n)),
        (
            "float",
            [_, Node {
                kind: NodeKind::Double(x),
                ..
            }],
        ) => Ok(Op::LoadFloat(x.0)),
        (
            "bool",
            [_, Node {
                kind: NodeKind::Bool(b),
                ..
            }],
        ) => Ok(Op::LoadBool(*b)),
        (
            "char",
            [_, Node {
                kind: NodeKind::Char(c),
                ..
            }],
        ) => Ok(Op::LoadChar(*c)),
        (
            "text",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(Op::LoadText(pools.add_string(Arc::from(decode_esc(s)?)))),
        ("unit", [_]) => Ok(Op::LoadUnit),
        ("nil", [_]) => Ok(Op::LoadNil),
        ("const", [_, v]) => Ok(Op::LoadConst(pools.add_const(decode_const_value(v)?))),
        ("load_local", [_, s]) => Ok(Op::LoadLocal(decode_u16(s)?)),
        ("move_local", [_, s]) => Ok(Op::MoveLocal(decode_u16(s)?)),
        ("store_local", [_, s]) => Ok(Op::StoreLocal(decode_u16(s)?)),
        ("load_global", [_, g]) => Ok(Op::LoadGlobal(decode_u32(g)?)),
        ("load_extern", [_, idx]) => Ok(Op::LoadExtern(decode_u32(idx)?)),
        (
            "load_builtin",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => {
            let bname = decode_esc(s)?;
            let Some(b) = Builtin::from_name(&bname) else {
                return Err(ArtifactError::InvalidFormat(format!(
                    "unknown builtin `{bname}`"
                )));
            };
            Ok(Op::LoadBuiltin(b))
        }
        (
            "load_command",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(Op::LoadCommand(pools.add_string(Arc::from(decode_esc(s)?)))),
        (
            "load_pipe_source",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(Op::LoadPipeSource(
            pools.add_string(Arc::from(decode_esc(s)?)),
        )),
        (
            "closure" | "lazy",
            [_, cid, Node {
                kind: NodeKind::Vector(slots, _),
                ..
            }],
        ) => {
            let chunk_id = decode_u32(cid)?;
            let mut capture_slots = Vec::with_capacity(slots.len());
            for s in slots {
                capture_slots.push(decode_u16(s)?);
            }
            let move_captures = vec![false; capture_slots.len()];
            let idx = pools.add_closure(crate::bytecode::ClosureDesc {
                chunk_id,
                capture_slots,
                move_captures,
            });
            if *tag == "lazy" {
                Ok(Op::MakeLazy(idx))
            } else {
                Ok(Op::MakeClosure(idx))
            }
        }
        (
            "closure_move" | "lazy_move",
            [_, cid, Node {
                kind: NodeKind::Vector(slots, _),
                ..
            }, Node {
                kind: NodeKind::Vector(moves, _),
                ..
            }],
        ) => {
            if slots.len() != moves.len() {
                return Err(ArtifactError::InvalidFormat(
                    "closure_move slot and move vector lengths differ".to_string(),
                ));
            }
            let chunk_id = decode_u32(cid)?;
            let mut capture_slots = Vec::with_capacity(slots.len());
            for s in slots {
                capture_slots.push(decode_u16(s)?);
            }
            let mut move_captures = Vec::with_capacity(moves.len());
            for m in moves {
                match m.kind {
                    NodeKind::Bool(b) => move_captures.push(b),
                    _ => {
                        return Err(ArtifactError::InvalidFormat(
                            "closure_move flag must be bool".to_string(),
                        ));
                    }
                }
            }
            let idx = pools.add_closure(crate::bytecode::ClosureDesc {
                chunk_id,
                capture_slots,
                move_captures,
            });
            if *tag == "lazy_move" {
                Ok(Op::MakeLazy(idx))
            } else {
                Ok(Op::MakeClosure(idx))
            }
        }
        ("list", [_, n]) => Ok(Op::MakeList(decode_u16(n)?)),
        ("tuple", [_, n]) => Ok(Op::MakeTuple(decode_u16(n)?)),
        ("set", [_, n]) => Ok(Op::MakeSet(decode_u16(n)?)),
        ("map", [_, n]) => Ok(Op::MakeMap(decode_u16(n)?)),
        (
            "record",
            [_, Node {
                kind: NodeKind::Vector(knodes, _),
                ..
            }],
        ) => {
            let mut keys = Vec::with_capacity(knodes.len());
            for kn in knodes {
                let NodeKind::Str(s) = &kn.kind else {
                    return Err(ArtifactError::InvalidFormat(
                        "record key must be string".to_string(),
                    ));
                };
                keys.push(Arc::from(decode_esc(s)?));
            }
            Ok(Op::MakeRecord(pools.add_field_list(keys)))
        }
        (
            "variant",
            [_, Node {
                kind: NodeKind::Str(raw_enum),
                ..
            }, Node {
                kind: NodeKind::Str(raw_tag),
                ..
            }, Node {
                kind: NodeKind::Bool(has_payload),
                ..
            }],
        ) => {
            let enum_name = decode_esc(raw_enum)?;
            let tag = decode_esc(raw_tag)?;
            if enum_name.is_empty() || tag.is_empty() {
                return Err(ArtifactError::InvalidFormat(
                    "variant op requires non-empty enum name and tag".to_string(),
                ));
            }
            let idx = pools.add_variant(crate::bytecode::VariantDesc {
                enum_name: Arc::from(enum_name),
                tag: Arc::from(tag),
                ordinal: 0,
                has_payload: *has_payload,
            });
            Ok(Op::MakeVariant(idx))
        }
        (
            "variant",
            [_, Node {
                kind: NodeKind::Str(raw_enum),
                ..
            }, Node {
                kind: NodeKind::Str(raw_tag),
                ..
            }, Node {
                kind: NodeKind::Bool(has_payload),
                ..
            }, Node {
                kind: NodeKind::Int(raw_ord),
                ..
            }],
        ) => {
            let enum_name = decode_esc(raw_enum)?;
            let tag = decode_esc(raw_tag)?;
            if enum_name.is_empty() || tag.is_empty() {
                return Err(ArtifactError::InvalidFormat(
                    "variant op requires non-empty enum name and tag".to_string(),
                ));
            }
            let ordinal = u32::try_from(*raw_ord).map_err(|_| {
                ArtifactError::InvalidFormat("variant ordinal out of range".to_string())
            })?;
            let idx = pools.add_variant(crate::bytecode::VariantDesc {
                enum_name: Arc::from(enum_name),
                tag: Arc::from(tag),
                ordinal,
                has_payload: *has_payload,
            });
            Ok(Op::MakeVariant(idx))
        }
        (
            "get_field",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(Op::GetField(pools.add_string(Arc::from(decode_esc(s)?)))),
        (
            "set_fields",
            [_, Node {
                kind: NodeKind::Vector(knodes, _),
                ..
            }],
        ) => {
            if knodes.is_empty() {
                return Err(ArtifactError::InvalidFormat(
                    "set_fields op requires at least one key".to_string(),
                ));
            }
            let mut keys = Vec::with_capacity(knodes.len());
            for kn in knodes {
                let NodeKind::Str(s) = &kn.kind else {
                    return Err(ArtifactError::InvalidFormat(
                        "set_fields key must be string".to_string(),
                    ));
                };
                keys.push(Arc::from(decode_esc(s)?));
            }
            Ok(Op::SetFields(pools.add_field_list(keys)))
        }
        (
            "update_field",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(Op::UpdateField(pools.add_string(Arc::from(decode_esc(s)?)))),
        ("jfalse", [_, t]) => Ok(Op::JumpIfFalse(decode_u32(t)?)),
        ("jump", [_, t]) => Ok(Op::Jump(decode_u32(t)?)),
        ("match", [_, t, r]) => Ok(Op::TryMatch {
            fail_target: decode_u32(t)?,
            rule: pools.add_pat_rule(decode_pat_rule(r)?),
        }),
        ("no_match", [_]) => Ok(Op::NoMatch),
        ("fail", [_]) => Ok(Op::Fail),
        ("push_recover", [_, t]) => Ok(Op::PushRecover(decode_u32(t)?)),
        ("pop_recover", [_]) => Ok(Op::PopRecover),
        ("push_finally", [_, t]) => Ok(Op::PushFinally(decode_u32(t)?)),
        ("pop_finally_normal", [_]) => Ok(Op::PopFinallyNormal),
        ("end_finally", [_]) => Ok(Op::EndFinally),
        (
            "push_with",
            [_, Node {
                kind: NodeKind::Vector(op_nodes, _),
                ..
            }],
        ) => {
            let mut ops = Vec::with_capacity(op_nodes.len());
            for on in op_nodes {
                let NodeKind::Str(s) = &on.kind else {
                    return Err(ArtifactError::InvalidFormat(
                        "push_with op name must be string".to_string(),
                    ));
                };
                let name = decode_esc(s)?;
                if name.is_empty() {
                    return Err(ArtifactError::InvalidFormat(
                        "push_with op name must be non-empty".to_string(),
                    ));
                }
                ops.push(Arc::from(name));
            }
            Ok(Op::PushWith(pools.add_field_list(ops)))
        }
        ("pop_with", [_]) => Ok(Op::PopWith),
        ("try_option", [_]) => Ok(Op::TryOption),
        ("decode", [_, idx]) => Ok(Op::Decode(decode_u32(idx)?)),
        ("encode", [_, idx]) => Ok(Op::Encode(decode_u32(idx)?)),
        ("call", [_, n]) => Ok(Op::Call(decode_u16(n)?)),
        ("tail_call", [_, n]) => Ok(Op::TailCall(decode_u16(n)?)),
        (
            "call_builtin",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }, n],
        ) => {
            let bname = decode_esc(s)?;
            let Some(b) = Builtin::from_name(&bname) else {
                return Err(ArtifactError::InvalidFormat(format!(
                    "unknown builtin `{bname}`"
                )));
            };
            Ok(Op::CallBuiltin(b, decode_u16(n)?))
        }
        (
            "tail_call_builtin",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }, n],
        ) => {
            let bname = decode_esc(s)?;
            let Some(b) = Builtin::from_name(&bname) else {
                return Err(ArtifactError::InvalidFormat(format!(
                    "unknown builtin `{bname}`"
                )));
            };
            Ok(Op::TailCallBuiltin(b, decode_u16(n)?))
        }
        ("call_host_pure", [_, idx, n]) => Ok(Op::CallHostPure(decode_u16(idx)?, decode_u16(n)?)),
        ("tail_call_host_pure", [_, idx, n]) => {
            Ok(Op::TailCallHostPure(decode_u16(idx)?, decode_u16(n)?))
        }
        ("call_global", [_, g, n]) => Ok(Op::CallGlobal(decode_u32(g)?, decode_u16(n)?)),
        ("tail_call_global", [_, g, n]) => Ok(Op::TailCallGlobal(decode_u32(g)?, decode_u16(n)?)),
        ("ret", [_]) => Ok(Op::Return),
        _ => Err(ArtifactError::InvalidFormat(format!("invalid op `{tag}`"))),
    }
}

fn decode_pat_rule(root: &Node) -> Result<PatRule, ArtifactError> {
    enum Task<'a> {
        Enter(&'a Node<'a>),
        FinishCons,
        FinishSome,
        FinishOk,
        FinishErr,
        FinishTuple(usize),
        FinishRecord(Vec<Arc<str>>),
        FinishVariant { enum_name: Arc<str>, tag: Arc<str> },
        FinishTypeCheck(BoundaryType),
        FinishAs(u16),
    }
    let mut nodes = Vec::new();
    let mut results: Vec<u32> = Vec::new();
    let mut stack = vec![Task::Enter(root)];

    while let Some(task) = stack.pop() {
        match task {
            Task::Enter(node) => {
                let NodeKind::Vector(items, _) = &node.kind else {
                    return Err(ArtifactError::InvalidFormat(
                        "pat rule must be vector".to_string(),
                    ));
                };
                let Some(Node {
                    kind: NodeKind::Str(tag),
                    ..
                }) = items.first()
                else {
                    return Err(ArtifactError::InvalidFormat(
                        "pat rule missing tag".to_string(),
                    ));
                };
                match (*tag, items.as_slice()) {
                    ("wild", [_]) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Wild);
                        results.push(id);
                    }
                    ("var", [_, s]) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Var(decode_u16(s)?));
                        results.push(id);
                    }
                    (
                        "int",
                        [_, Node {
                            kind: NodeKind::Int(n),
                            ..
                        }],
                    ) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Int(*n));
                        results.push(id);
                    }
                    (
                        "bool",
                        [_, Node {
                            kind: NodeKind::Bool(b),
                            ..
                        }],
                    ) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Bool(*b));
                        results.push(id);
                    }
                    (
                        "text",
                        [_, Node {
                            kind: NodeKind::Str(s),
                            ..
                        }],
                    ) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Text(Arc::from(decode_esc(s)?)));
                        results.push(id);
                    }
                    (
                        "char",
                        [_, Node {
                            kind: NodeKind::Char(c),
                            ..
                        }],
                    ) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Char(*c));
                        results.push(id);
                    }
                    ("empty", [_]) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::EmptyList);
                        results.push(id);
                    }
                    ("cons", [_, h, t]) => {
                        stack.push(Task::FinishCons);
                        stack.push(Task::Enter(t));
                        stack.push(Task::Enter(h));
                    }
                    ("unit", [_]) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Unit);
                        results.push(id);
                    }
                    ("nil", [_]) => {
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Nil);
                        results.push(id);
                    }
                    ("some", [_, inner]) => {
                        stack.push(Task::FinishSome);
                        stack.push(Task::Enter(inner));
                    }
                    ("ok", [_, inner]) => {
                        stack.push(Task::FinishOk);
                        stack.push(Task::Enter(inner));
                    }
                    ("err", [_, inner]) => {
                        stack.push(Task::FinishErr);
                        stack.push(Task::Enter(inner));
                    }
                    (
                        "tuple",
                        [_, Node {
                            kind: NodeKind::Vector(rnodes, _),
                            ..
                        }],
                    ) => {
                        stack.push(Task::FinishTuple(rnodes.len()));
                        for rn in rnodes.iter().rev() {
                            stack.push(Task::Enter(rn));
                        }
                    }
                    (
                        "record",
                        [_, Node {
                            kind: NodeKind::Vector(fnodes, _),
                            ..
                        }],
                    ) => {
                        let mut keys = Vec::with_capacity(fnodes.len());
                        let mut subnodes = Vec::with_capacity(fnodes.len());
                        for fnode in fnodes {
                            let NodeKind::Vector(pair, _) = &fnode.kind else {
                                return Err(ArtifactError::InvalidFormat(
                                    "record pat entry must be [key rule]".to_string(),
                                ));
                            };
                            let [Node {
                                kind: NodeKind::Str(k),
                                ..
                            }, rnode] = pair.as_slice()
                            else {
                                return Err(ArtifactError::InvalidFormat(
                                    "record pat entry must be [key rule]".to_string(),
                                ));
                            };
                            keys.push(Arc::from(decode_esc(k)?));
                            subnodes.push(rnode);
                        }
                        stack.push(Task::FinishRecord(keys));
                        for rnode in subnodes.into_iter().rev() {
                            stack.push(Task::Enter(rnode));
                        }
                    }
                    (
                        "variant",
                        [_, Node {
                            kind: NodeKind::Str(raw_enum),
                            ..
                        }, Node {
                            kind: NodeKind::Str(raw_tag),
                            ..
                        }],
                    ) => {
                        let enum_name = decode_esc(raw_enum)?;
                        let tag = decode_esc(raw_tag)?;
                        if enum_name.is_empty() || tag.is_empty() {
                            return Err(ArtifactError::InvalidFormat(
                                "variant pat rule requires non-empty enum name and tag".to_string(),
                            ));
                        }
                        let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                        nodes.push(PatRuleNode::Variant {
                            enum_name: Arc::from(enum_name),
                            tag: Arc::from(tag),
                            payload: None,
                        });
                        results.push(id);
                    }
                    (
                        "variant",
                        [_, Node {
                            kind: NodeKind::Str(raw_enum),
                            ..
                        }, Node {
                            kind: NodeKind::Str(raw_tag),
                            ..
                        }, payload_node],
                    ) => {
                        let enum_name = decode_esc(raw_enum)?;
                        let tag = decode_esc(raw_tag)?;
                        if enum_name.is_empty() || tag.is_empty() {
                            return Err(ArtifactError::InvalidFormat(
                                "variant pat rule requires non-empty enum name and tag".to_string(),
                            ));
                        }
                        stack.push(Task::FinishVariant {
                            enum_name: Arc::from(enum_name),
                            tag: Arc::from(tag),
                        });
                        stack.push(Task::Enter(payload_node));
                    }
                    ("type_check", [_, bt_node, inner_node]) => {
                        let bt = decode_boundary_node(bt_node)?;
                        stack.push(Task::FinishTypeCheck(bt));
                        stack.push(Task::Enter(inner_node));
                    }
                    ("as", [_, slot_node, inner_node]) => {
                        let slot = decode_u16(slot_node)?;
                        stack.push(Task::FinishAs(slot));
                        stack.push(Task::Enter(inner_node));
                    }
                    _ => {
                        return Err(ArtifactError::InvalidFormat(format!(
                            "invalid pat rule `{tag}`"
                        )));
                    }
                }
            }
            Task::FinishCons => {
                let t = results.pop().expect("cons tail");
                let h = results.pop().expect("cons head");
                let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                nodes.push(PatRuleNode::Cons(h, t));
                results.push(id);
            }
            Task::FinishSome => {
                let inner = results.pop().expect("some inner");
                let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                nodes.push(PatRuleNode::Some(inner));
                results.push(id);
            }
            Task::FinishOk => {
                let inner = results.pop().expect("ok inner");
                let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                nodes.push(PatRuleNode::Ok(inner));
                results.push(id);
            }
            Task::FinishErr => {
                let inner = results.pop().expect("err inner");
                let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                nodes.push(PatRuleNode::Err(inner));
                results.push(id);
            }
            Task::FinishTuple(len) => {
                let elems = results.split_off(results.len() - len);
                let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                nodes.push(PatRuleNode::Tuple(elems));
                results.push(id);
            }
            Task::FinishRecord(keys) => {
                let vals = results.split_off(results.len() - keys.len());
                let fields: Vec<(Arc<str>, u32)> = keys.into_iter().zip(vals).collect();
                let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                nodes.push(PatRuleNode::Record(fields));
                results.push(id);
            }
            Task::FinishVariant { enum_name, tag } => {
                let inner = results.pop().expect("variant payload");
                let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                nodes.push(PatRuleNode::Variant {
                    enum_name,
                    tag,
                    payload: Some(inner),
                });
                results.push(id);
            }
            Task::FinishTypeCheck(bt) => {
                let inner = results.pop().expect("type_check inner");
                let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                nodes.push(PatRuleNode::TypeCheck(bt, inner));
                results.push(id);
            }
            Task::FinishAs(slot) => {
                let inner = results.pop().expect("as inner");
                let id = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
                nodes.push(PatRuleNode::As(slot, inner));
                results.push(id);
            }
        }
    }
    let root_idx = results.pop().expect("decoded pat rule root");
    Ok(PatRule {
        nodes,
        root: root_idx,
    })
}

fn verify_chunks(
    chunks: &[Chunk],
    entry_chunk: u32,
    host_pure_fns: &[CommandSig],
    dyn_schemas_len: usize,
    externs_len: usize,
) -> Result<(), ArtifactError> {
    let num_chunks = u32::try_from(chunks.len()).unwrap_or(0);
    if entry_chunk >= num_chunks {
        return Err(ArtifactError::InvalidFormat(
            "entry_chunk out of bounds".to_string(),
        ));
    }
    for chunk in chunks {
        let code_len = u32::try_from(chunk.code.len()).unwrap_or(0);
        if code_len == 0 {
            return Err(ArtifactError::InvalidFormat("empty chunk code".to_string()));
        }
        for op in &chunk.code {
            match op {
                Op::LoadLocal(s) | Op::MoveLocal(s) | Op::StoreLocal(s)
                    if *s >= chunk.locals_count =>
                {
                    return Err(ArtifactError::InvalidFormat(
                        "local slot out of bounds".to_string(),
                    ));
                }
                Op::LoadGlobal(gid) | Op::CallGlobal(gid, _) | Op::TailCallGlobal(gid, _)
                    if *gid >= num_chunks =>
                {
                    return Err(ArtifactError::InvalidFormat(
                        "global chunk id out of bounds".to_string(),
                    ));
                }
                Op::LoadExtern(idx) if (*idx as usize) >= externs_len => {
                    return Err(ArtifactError::InvalidFormat(format!(
                        "extern index {} out of bounds (table len {})",
                        idx, externs_len
                    )));
                }
                Op::Decode(idx) | Op::Encode(idx) if (*idx as usize) >= dyn_schemas_len => {
                    return Err(ArtifactError::InvalidFormat(
                        "dyn schema index out of bounds".to_string(),
                    ));
                }
                Op::LoadText(idx)
                | Op::LoadCommand(idx)
                | Op::LoadPipeSource(idx)
                | Op::GetField(idx)
                | Op::UpdateField(idx)
                    if (*idx as usize) >= chunk.pools.strings.len() =>
                {
                    return Err(ArtifactError::InvalidFormat(
                        "string pool index out of bounds".to_string(),
                    ));
                }
                Op::LoadConst(idx) if (*idx as usize) >= chunk.pools.consts.len() => {
                    return Err(ArtifactError::InvalidFormat(
                        "const pool index out of bounds".to_string(),
                    ));
                }
                Op::MakeRecord(idx) | Op::PushWith(idx)
                    if (*idx as usize) >= chunk.pools.field_lists.len() =>
                {
                    return Err(ArtifactError::InvalidFormat(
                        "field list index out of bounds".to_string(),
                    ));
                }
                Op::MakeClosure(idx) | Op::MakeLazy(idx) => {
                    let Some(desc) = chunk.pools.closures.get(*idx as usize) else {
                        return Err(ArtifactError::InvalidFormat(
                            "closure descriptor index out of bounds".to_string(),
                        ));
                    };
                    if desc.chunk_id >= num_chunks {
                        return Err(ArtifactError::InvalidFormat(
                            "closure chunk id out of bounds".to_string(),
                        ));
                    }
                    if matches!(op, Op::MakeLazy(_)) {
                        let target = &chunks[desc.chunk_id as usize];
                        if target.params_count != 0 || target.has_effects {
                            return Err(ArtifactError::InvalidFormat(
                                "lazy thunk chunk must be zero-arg and pure".to_string(),
                            ));
                        }
                    }
                    if desc.capture_slots.len() != desc.move_captures.len() {
                        return Err(ArtifactError::InvalidFormat(
                            "closure capture move vector length mismatch".to_string(),
                        ));
                    }
                    if desc.capture_slots.iter().any(|s| *s >= chunk.locals_count) {
                        return Err(ArtifactError::InvalidFormat(
                            "closure capture slot out of bounds".to_string(),
                        ));
                    }
                }
                Op::Jump(t) | Op::JumpIfFalse(t) | Op::PushRecover(t) | Op::PushFinally(t)
                    if *t >= code_len =>
                {
                    return Err(ArtifactError::InvalidFormat(
                        "jump target out of bounds".to_string(),
                    ));
                }
                Op::TryMatch {
                    fail_target, rule, ..
                } => {
                    if *fail_target >= code_len {
                        return Err(ArtifactError::InvalidFormat(
                            "match target out of bounds".to_string(),
                        ));
                    }
                    let Some(pat_rule) = chunk.pools.pat_rules.get(*rule as usize) else {
                        return Err(ArtifactError::InvalidFormat(
                            "pattern rule index out of bounds".to_string(),
                        ));
                    };
                    verify_pat_rule(pat_rule, chunk.locals_count)?;
                }
                Op::MakeVariant(idx) => {
                    let Some(desc) = chunk.pools.variants.get(*idx as usize) else {
                        return Err(ArtifactError::InvalidFormat(
                            "variant descriptor index out of bounds".to_string(),
                        ));
                    };
                    if desc.enum_name.is_empty() || desc.tag.is_empty() {
                        return Err(ArtifactError::InvalidFormat(
                            "variant op requires non-empty enum name and tag".to_string(),
                        ));
                    }
                }
                Op::SetFields(idx) => {
                    let Some(keys) = chunk.pools.field_lists.get(*idx as usize) else {
                        return Err(ArtifactError::InvalidFormat(
                            "field list index out of bounds".to_string(),
                        ));
                    };
                    if keys.is_empty() {
                        return Err(ArtifactError::InvalidFormat(
                            "set_fields op requires at least one key".to_string(),
                        ));
                    }
                }
                Op::CallHostPure(idx, argc) | Op::TailCallHostPure(idx, argc) => {
                    let Some(sig) = host_pure_fns.get(usize::from(*idx)) else {
                        return Err(ArtifactError::InvalidFormat(format!(
                            "host pure function index {} out of bounds (table len {})",
                            idx,
                            host_pure_fns.len()
                        )));
                    };
                    if usize::from(*argc) != sig.params.len() {
                        return Err(ArtifactError::InvalidFormat(format!(
                            "host pure function `{}` arity mismatch: op has {} args, signature expects {}",
                            sig.name,
                            argc,
                            sig.params.len()
                        )));
                    }
                }
                _ => {}
            }
        }
        verify_chunk_stack(chunk)?;
    }
    Ok(())
}

fn verify_chunk_stack(chunk: &Chunk) -> Result<(), ArtifactError> {
    let mut height: usize = 0;
    for op in &chunk.code {
        match op {
            Op::LoadInt(_)
            | Op::LoadFloat(_)
            | Op::LoadBool(_)
            | Op::LoadChar(_)
            | Op::LoadText(_)
            | Op::LoadUnit
            | Op::LoadNil
            | Op::LoadConst(_)
            | Op::LoadLocal(_)
            | Op::MoveLocal(_)
            | Op::LoadGlobal(_)
            | Op::LoadExtern(_)
            | Op::LoadBuiltin(_)
            | Op::MakeClosure(_)
            | Op::MakeLazy(_) => {
                height += 1;
            }
            Op::LoadCommand(_) => {
                height += 1;
            }
            Op::LoadPipeSource(_) => {
                height += 1;
            }
            Op::StoreLocal(_) | Op::JumpIfFalse(_) | Op::TryMatch { .. } => {
                if height < 1 {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
                height -= 1;
            }
            Op::MakeList(n)
            | Op::MakeTuple(n)
            | Op::MakeSet(n)
            | Op::CallBuiltin(_, n)
            | Op::TailCallBuiltin(_, n)
            | Op::CallHostPure(_, n)
            | Op::TailCallHostPure(_, n)
            | Op::CallGlobal(_, n)
            | Op::TailCallGlobal(_, n) => {
                let count = usize::from(*n);
                if height < count {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
                height = height - count + 1;
            }
            Op::MakeMap(n) => {
                let count = usize::from(*n) * 2;
                if height < count {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
                height = height - count + 1;
            }
            Op::MakeRecord(idx) => {
                let count = chunk.pools.field_lists[*idx as usize].len();
                if height < count {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
                height = height - count + 1;
            }
            Op::MakeVariant(idx) => {
                if chunk.pools.variants[*idx as usize].has_payload {
                    if height < 1 {
                        return Err(ArtifactError::InvalidFormat(
                            "bytecode stack underflow".to_string(),
                        ));
                    }
                } else {
                    height += 1;
                }
            }
            Op::GetField(_) => {
                if height < 1 {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
            }
            Op::SetFields(idx) => {
                let need = chunk.pools.field_lists[*idx as usize].len() + 1;
                if height < need {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
                height = height - need + 1;
            }
            Op::UpdateField(_) => {
                if height < 2 {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
                height -= 1;
            }
            Op::Call(argc) | Op::TailCall(argc) => {
                let need = usize::from(*argc) + 1;
                if height < need {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
                height = height - need + 1;
            }
            Op::Return => {
                if height < 1 {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
            }
            Op::PopFinallyNormal => {
                if height < 1 {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
                height -= 1;
            }
            Op::Fail | Op::EndFinally | Op::TryOption | Op::Decode(_) | Op::Encode(_) => {
                if height < 1 {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
            }
            Op::PushWith(idx) => {
                let count = chunk.pools.field_lists[*idx as usize].len();
                if height < count {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
                height -= count;
            }
            Op::Jump(_)
            | Op::NoMatch
            | Op::PushRecover(_)
            | Op::PopRecover
            | Op::PushFinally(_)
            | Op::PopWith => {}
        }
    }
    Ok(())
}

fn verify_pat_rule(rule: &PatRule, locals_count: u16) -> Result<(), ArtifactError> {
    let n = rule.nodes.len();
    if (rule.root as usize) >= n {
        return Err(ArtifactError::InvalidFormat(
            "pattern rule root out of bounds".to_string(),
        ));
    }
    let check_child = |idx: u32| -> Result<(), ArtifactError> {
        if (idx as usize) >= n {
            Err(ArtifactError::InvalidFormat(
                "pattern rule child out of bounds".to_string(),
            ))
        } else {
            Ok(())
        }
    };
    for node in &rule.nodes {
        match node {
            PatRuleNode::Var(s) if *s >= locals_count => {
                return Err(ArtifactError::InvalidFormat(
                    "pattern var slot out of bounds".to_string(),
                ));
            }
            PatRuleNode::As(s, inner) => {
                if *s >= locals_count {
                    return Err(ArtifactError::InvalidFormat(
                        "pattern as slot out of bounds".to_string(),
                    ));
                }
                check_child(*inner)?;
            }
            PatRuleNode::Cons(h, t) => {
                check_child(*h)?;
                check_child(*t)?;
            }
            PatRuleNode::Some(inner)
            | PatRuleNode::Ok(inner)
            | PatRuleNode::Err(inner)
            | PatRuleNode::TypeCheck(_, inner) => {
                check_child(*inner)?;
            }
            PatRuleNode::Tuple(rules) => {
                for &r in rules {
                    check_child(r)?;
                }
            }
            PatRuleNode::Record(fields) => {
                for &(_, r) in fields {
                    check_child(r)?;
                }
            }
            PatRuleNode::Variant {
                enum_name,
                tag,
                payload,
            } => {
                if enum_name.is_empty() || tag.is_empty() {
                    return Err(ArtifactError::InvalidFormat(
                        "variant pat rule requires non-empty enum name and tag".to_string(),
                    ));
                }
                if let Some(inner) = payload {
                    check_child(*inner)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct SnapshotDecoder<'t> {
    source_limits: SourceLimits,
    max_pipe_operators: usize,
    thunks: &'t [LazyVal],
}

#[derive(Clone, Copy)]
struct CachedSnapshotDecoder<'p, 't> {
    source_limits: SourceLimits,
    max_pipe_operators: usize,
    decoded_pipes: &'p HashMap<usize, Arc<PipeVal>>,
    thunks: &'t [LazyVal],
}

pub(crate) fn cache_from_text(text: &str, limits: SourceLimits) -> Result<IoCache, ArtifactError> {
    let root = parse_single_root(text, limits)?;
    let pairs = root_map(&root)?;
    let ver = decode_int_field(pairs, "version")?;
    if ver != CACHE_VERSION {
        return Err(ArtifactError::UnsupportedVersion(ver));
    }
    let Some(snap_node) = find_field(pairs, "snapshot") else {
        return Err(ArtifactError::InvalidFormat(
            "missing :snapshot field".to_string(),
        ));
    };
    if matches!(snap_node.kind, NodeKind::Nil) {
        return Ok(IoCache { snapshot: None });
    }
    let NodeKind::Map(spairs, _) = &snap_node.kind else {
        return Err(ArtifactError::InvalidFormat(
            ":snapshot must be map or nil".to_string(),
        ));
    };
    let thunk_nodes: &[Node<'_>] = match find_field(spairs, "thunks") {
        None => &[],
        Some(Node {
            kind: NodeKind::Nil,
            ..
        }) => &[],
        Some(Node {
            kind: NodeKind::Vector(items, _),
            ..
        }) => items.as_slice(),
        Some(_) => {
            return Err(ArtifactError::InvalidFormat(
                ":thunks must be vector or nil".to_string(),
            ));
        }
    };
    let thunks: Vec<LazyVal> = (0..thunk_nodes.len())
        .map(|_| LazyVal(Arc::new(Mutex::new(LazyState::Evaluated(Value::Unit)))))
        .collect();
    let decoder = SnapshotDecoder {
        source_limits: limits,
        max_pipe_operators: limits.max_pipe_operators,
        thunks: &thunks,
    };
    for (i, tnode) in thunk_nodes.iter().enumerate() {
        let state = decoder.decode_thunk_entry(tnode)?;
        *thunks[i].0.lock().expect("fresh lazy mutex") = state;
    }
    let chunks_digest = decode_int_field(spairs, "chunks_digest")?;
    let Some(Node {
        kind: NodeKind::Vector(arg_nodes, _),
        ..
    }) = find_field(spairs, "args")
    else {
        return Err(ArtifactError::InvalidFormat(
            "snapshot missing :args".to_string(),
        ));
    };
    let mut args = Vec::with_capacity(arg_nodes.len());
    for a in arg_nodes {
        args.push(decoder.decode_rt_value(a)?);
    }
    let Some(jnode) = find_field(spairs, "journal") else {
        return Err(ArtifactError::InvalidFormat(
            "snapshot missing :journal".to_string(),
        ));
    };
    let j_slice = &text[jnode.span.0.ptr..jnode.span.1.ptr];
    let journal = Journal::from_text_with(j_slice, limits)
        .map_err(|e| ArtifactError::InvalidFormat(format!("invalid snapshot journal: {e}")))?;
    let pending_pipe = match find_field(spairs, "pending_pipe") {
        Some(pnode) if !matches!(pnode.kind, NodeKind::Nil) => {
            Some(decoder.decode_pipe_terminal(pnode)?)
        }
        _ => None,
    };
    let (pending_name, pending_args) = match &pending_pipe {
        Some(term) => {
            let cmd = term.to_journal_command();
            (Arc::from(cmd.name), cmd.args)
        }
        None => decoder.decode_pending_command(spairs)?,
    };
    let Some(Node {
        kind: NodeKind::Vector(f_nodes, _),
        ..
    }) = find_field(spairs, "frames")
    else {
        return Err(ArtifactError::InvalidFormat(
            "snapshot missing :frames".to_string(),
        ));
    };
    let mut frames = Vec::with_capacity(f_nodes.len());
    for fn_node in f_nodes {
        frames.push(decoder.decode_call_frame(fn_node)?);
    }
    validate_snapshot_frames(&frames)?;
    let Some(Node {
        kind: NodeKind::Vector(s_nodes, _),
        ..
    }) = find_field(spairs, "stack")
    else {
        return Err(ArtifactError::InvalidFormat(
            "snapshot missing :stack".to_string(),
        ));
    };
    let mut stack = Vec::with_capacity(s_nodes.len());
    for sn in s_nodes {
        stack.push(decoder.decode_rt_value(sn)?);
    }
    Ok(IoCache {
        snapshot: Some(CachedSnapshot {
            chunks_digest,
            args,
            journal,
            journal_lineage: None,
            frames,
            stack,
            pending_name,
            pending_args,
            pending_pipe,
        }),
    })
}

impl SnapshotDecoder<'_> {
    fn decode_thunk_entry(self, node: &Node) -> Result<LazyState, ArtifactError> {
        let NodeKind::Vector(items, _) = &node.kind else {
            return Err(ArtifactError::InvalidFormat(
                "thunk entry must be vector".to_string(),
            ));
        };
        let Some(Node {
            kind: NodeKind::Str(tag),
            ..
        }) = items.first()
        else {
            return Err(ArtifactError::InvalidFormat(
                "thunk entry missing tag".to_string(),
            ));
        };
        match (*tag, items.as_slice()) {
            ("unevaluated", [_, func_node]) => {
                Ok(LazyState::Unevaluated(self.decode_func(func_node)?))
            }
            ("evaluated", [_, val_node]) => {
                Ok(LazyState::Evaluated(self.decode_rt_value(val_node)?))
            }
            _ => Err(ArtifactError::InvalidFormat(
                "invalid thunk entry".to_string(),
            )),
        }
    }

    fn decode_pending_command(
        self,
        spairs: &[(Node<'_>, Node<'_>)],
    ) -> Result<(Arc<str>, Vec<Value>), ArtifactError> {
        let pending_name = Arc::from(decode_str_field(spairs, "pending_name")?);
        let Some(Node {
            kind: NodeKind::Vector(parg_nodes, _),
            ..
        }) = find_field(spairs, "pending_args")
        else {
            return Err(ArtifactError::InvalidFormat(
                "snapshot missing :pending_args".to_string(),
            ));
        };
        let mut pending_args = Vec::with_capacity(parg_nodes.len());
        for a in parg_nodes {
            pending_args.push(self.decode_rt_value(a)?);
        }
        Ok((pending_name, pending_args))
    }

    fn decode_handler_frame(self, node: &Node) -> Result<HandlerFrame, ArtifactError> {
        let NodeKind::Vector(items, _) = &node.kind else {
            return Err(ArtifactError::InvalidFormat(
                "handler frame must be vector".to_string(),
            ));
        };
        let Some(Node {
            kind: NodeKind::Str(tag),
            ..
        }) = items.first()
        else {
            return Err(ArtifactError::InvalidFormat(
                "handler frame missing tag".to_string(),
            ));
        };
        match (*tag, items.as_slice()) {
            ("recover", [_, pc_node, sl_node]) => Ok(HandlerFrame::Recover {
                handler_pc: decode_usize(pc_node)?,
                stack_len: decode_usize(sl_node)?,
            }),
            ("finally", [_, pc_node, sl_node]) => Ok(HandlerFrame::Finally {
                cleanup_pc: decode_usize(pc_node)?,
                stack_len: decode_usize(sl_node)?,
            }),
            (
                "finally_running",
                [_, Node {
                    kind: NodeKind::Vector(pnodes, _),
                    ..
                }, sl_node],
            ) => {
                let Some(Node {
                    kind: NodeKind::Str(ptag),
                    ..
                }) = pnodes.first()
                else {
                    return Err(ArtifactError::InvalidFormat(
                        "finally_running pending missing tag".to_string(),
                    ));
                };
                let pending = match (*ptag, pnodes.as_slice()) {
                    ("return", [_, v]) => FinallyPending::Return(self.decode_rt_value(v)?),
                    ("fail", [_, v]) => FinallyPending::Fail(self.decode_rt_value(v)?),
                    ("try_nil", [_]) => FinallyPending::TryNil,
                    _ => {
                        return Err(ArtifactError::InvalidFormat(
                            "unknown finally_running pending tag".to_string(),
                        ));
                    }
                };
                Ok(HandlerFrame::FinallyRunning {
                    pending,
                    stack_len: decode_usize(sl_node)?,
                })
            }
            (
                "with",
                [_, Node {
                    kind: NodeKind::Vector(enodes, _),
                    ..
                }],
            ) => {
                let mut handlers = Vec::with_capacity(enodes.len());
                for enode in enodes {
                    let NodeKind::Vector(pair, _) = &enode.kind else {
                        return Err(ArtifactError::InvalidFormat(
                            "with handler entry must be [op handler]".to_string(),
                        ));
                    };
                    let [Node {
                        kind: NodeKind::Str(op_raw),
                        ..
                    }, val_node] = pair.as_slice()
                    else {
                        return Err(ArtifactError::InvalidFormat(
                            "with handler entry must be [op handler]".to_string(),
                        ));
                    };
                    let op_name = decode_esc(op_raw)?;
                    if op_name.is_empty() {
                        return Err(ArtifactError::InvalidFormat(
                            "with handler op name must be non-empty".to_string(),
                        ));
                    }
                    let handler = self.decode_rt_value(val_node)?;
                    handlers.push((Arc::from(op_name), handler));
                }
                Ok(HandlerFrame::With { handlers })
            }
            _ => Err(ArtifactError::InvalidFormat(
                "unknown handler frame tag".to_string(),
            )),
        }
    }

    fn decode_call_frame(self, node: &Node) -> Result<CallFrame, ArtifactError> {
        let NodeKind::Vector(items, _) = &node.kind else {
            return Err(ArtifactError::InvalidFormat(
                "call frame must be vector".to_string(),
            ));
        };
        let Some(Node {
            kind: NodeKind::Str(tag),
            ..
        }) = items.first()
        else {
            return Err(ArtifactError::InvalidFormat(
                "call frame missing tag".to_string(),
            ));
        };
        match (*tag, items.as_slice()) {
            (
                "bytecode",
                [_, cid_node, pc_node, Node {
                    kind: NodeKind::Vector(lnodes, _),
                    ..
                }, stack_base_node, Node {
                    kind: NodeKind::Vector(hnodes, _),
                    ..
                }],
            ) => {
                let chunk_id = decode_u32(cid_node)?;
                let pc = decode_usize(pc_node)?;
                let mut locals = Vec::with_capacity(lnodes.len());
                for ln in lnodes {
                    locals.push(self.decode_rt_value(ln)?);
                }
                let stack_base = decode_usize(stack_base_node)?;
                let mut handlers = Vec::with_capacity(hnodes.len());
                for hn in hnodes {
                    handlers.push(self.decode_handler_frame(hn)?);
                }
                Ok(CallFrame::Bytecode {
                    chunk_id,
                    pc,
                    locals,
                    stack_base,
                    handlers: crate::eval::HandlerStack::from_vec(handlers),
                })
            }
            (
                "map_loop",
                [_, func_node, Node {
                    kind: NodeKind::Vector(inodes, _),
                    ..
                }, idx_node, Node {
                    kind: NodeKind::Vector(onodes, _),
                    ..
                }, pos_node],
            ) => {
                let func = self.decode_rt_value(func_node)?;
                let mut items = Vec::with_capacity(inodes.len());
                for n in inodes {
                    items.push(self.decode_rt_value(n)?);
                }
                let index = decode_usize(idx_node)?;
                let mut out = Vec::with_capacity(onodes.len());
                for n in onodes {
                    out.push(self.decode_rt_value(n)?);
                }
                let pos = decode_pos(pos_node)?;
                Ok(CallFrame::MapLoop(Box::new(crate::eval::MapLoopFrame {
                    func,
                    items: crate::value::ListVal::new(items),
                    index,
                    out,
                    pos,
                })))
            }
            (
                "filter_loop",
                [_, func_node, Node {
                    kind: NodeKind::Vector(inodes, _),
                    ..
                }, idx_node, Node {
                    kind: NodeKind::Vector(onodes, _),
                    ..
                }, pending_node, pos_node],
            ) => {
                let func = self.decode_rt_value(func_node)?;
                let mut items = Vec::with_capacity(inodes.len());
                for n in inodes {
                    items.push(self.decode_rt_value(n)?);
                }
                let index = decode_usize(idx_node)?;
                let mut out = Vec::with_capacity(onodes.len());
                for n in onodes {
                    out.push(self.decode_rt_value(n)?);
                }
                let NodeKind::Vector(pitems, _) = &pending_node.kind else {
                    return Err(ArtifactError::InvalidFormat(
                        "filter_loop pending must be vector".to_string(),
                    ));
                };
                let pending = match pitems.as_slice() {
                    [Node {
                        kind: NodeKind::Str("none"),
                        ..
                    }] => None,
                    [Node {
                        kind: NodeKind::Str("some"),
                        ..
                    }, val_node] => Some(self.decode_rt_value(val_node)?),
                    _ => {
                        return Err(ArtifactError::InvalidFormat(
                            "invalid filter_loop pending".to_string(),
                        ));
                    }
                };
                let pos = decode_pos(pos_node)?;
                Ok(CallFrame::FilterLoop(Box::new(
                    crate::eval::FilterLoopFrame {
                        func,
                        items: crate::value::ListVal::new(items),
                        index,
                        out,
                        pending,
                        pos,
                    },
                )))
            }
            (
                "fold_loop",
                [_, func_node, Node {
                    kind: NodeKind::Vector(inodes, _),
                    ..
                }, idx_node, pos_node],
            ) => {
                let func = self.decode_rt_value(func_node)?;
                let mut items = Vec::with_capacity(inodes.len());
                for n in inodes {
                    items.push(self.decode_rt_value(n)?);
                }
                let index = decode_usize(idx_node)?;
                let pos = decode_pos(pos_node)?;
                Ok(CallFrame::FoldLoop(Box::new(crate::eval::FoldLoopFrame {
                    func,
                    items: crate::value::ListVal::new(items),
                    index,
                    pos,
                })))
            }
            ("update_map", [_, map_node, key_node, pending_node, pos_node]) => {
                let Some(map) = self.decode_rt_value(map_node)?.into_map() else {
                    return Err(ArtifactError::InvalidFormat(
                        "update_map map must be a map".to_string(),
                    ));
                };
                let key = self.decode_rt_value(key_node)?.key().ok_or_else(|| {
                    ArtifactError::InvalidFormat("invalid update_map key".to_string())
                })?;
                let NodeKind::Vector(pitems, _) = &pending_node.kind else {
                    return Err(ArtifactError::InvalidFormat(
                        "update_map pending must be vector".to_string(),
                    ));
                };
                let pending = match pitems.as_slice() {
                    [Node {
                        kind: NodeKind::Str("none"),
                        ..
                    }] => None,
                    [Node {
                        kind: NodeKind::Str("some"),
                        ..
                    }, func_node, arg_node] => Some((
                        self.decode_rt_value(func_node)?,
                        self.decode_rt_value(arg_node)?,
                    )),
                    _ => {
                        return Err(ArtifactError::InvalidFormat(
                            "invalid update_map pending".to_string(),
                        ));
                    }
                };
                let pos = decode_pos(pos_node)?;
                Ok(CallFrame::UpdateMap(Box::new(
                    crate::eval::UpdateMapFrame {
                        map,
                        key,
                        pending,
                        pos,
                    },
                )))
            }
            (
                "update_record",
                [_, rec_node, Node {
                    kind: NodeKind::Str(field_str),
                    ..
                }, pending_node, pos_node],
            ) => {
                let Some(record) = self.decode_rt_value(rec_node)?.into_record() else {
                    return Err(ArtifactError::InvalidFormat(
                        "update_record record must be a record".to_string(),
                    ));
                };
                let field = Arc::from(decode_esc(field_str)?);
                let NodeKind::Vector(pitems, _) = &pending_node.kind else {
                    return Err(ArtifactError::InvalidFormat(
                        "update_record pending must be vector".to_string(),
                    ));
                };
                let pending = match pitems.as_slice() {
                    [Node {
                        kind: NodeKind::Str("none"),
                        ..
                    }] => None,
                    [Node {
                        kind: NodeKind::Str("some"),
                        ..
                    }, func_node, arg_node] => Some((
                        self.decode_rt_value(func_node)?,
                        self.decode_rt_value(arg_node)?,
                    )),
                    _ => {
                        return Err(ArtifactError::InvalidFormat(
                            "invalid update_record pending".to_string(),
                        ));
                    }
                };
                let pos = decode_pos(pos_node)?;
                Ok(CallFrame::UpdateRecord(Box::new(
                    crate::eval::UpdateRecordFrame {
                        record,
                        field,
                        pending,
                        pos,
                    },
                )))
            }
            ("with_scope", [_, rf_node, rhl_node]) => Ok(CallFrame::WithScope {
                resume_frame: decode_usize(rf_node)?,
                resume_handler_len: decode_usize(rhl_node)?,
            }),
            _ => Err(ArtifactError::InvalidFormat(
                "invalid call frame".to_string(),
            )),
        }
    }

    fn decode_func(self, node: &Node) -> Result<Func, ArtifactError> {
        match decode_func_form(node)? {
            FuncForm::Closure(chunk_id, capture_nodes) => {
                let mut captures = Vec::with_capacity(capture_nodes.len());
                for capture in capture_nodes {
                    captures.push(self.decode_rt_value(capture)?);
                }
                Ok(Func(Callable::Closure {
                    chunk_id,
                    captures: crate::value::Captures::new(captures),
                }))
            }
            FuncForm::Whole(func) => Ok(func),
        }
    }
}

fn decode_func_form<'a, 'e>(node: &'a Node<'e>) -> Result<FuncForm<'a, 'e>, ArtifactError> {
    let NodeKind::Vector(items, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(
            "func must be vector".to_string(),
        ));
    };
    let Some(Node {
        kind: NodeKind::Str(tag),
        ..
    }) = items.first()
    else {
        return Err(ArtifactError::InvalidFormat("func missing tag".to_string()));
    };
    match (*tag, items.as_slice()) {
        (
            "closure",
            [_, cid, Node {
                kind: NodeKind::Vector(cnodes, _),
                ..
            }],
        ) => Ok(FuncForm::Closure(decode_u32(cid)?, cnodes)),
        (
            "builtin",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => {
            let bname = decode_esc(s)?;
            let Some(b) = Builtin::from_name(&bname) else {
                return Err(ArtifactError::InvalidFormat(format!(
                    "unknown builtin `{bname}`"
                )));
            };
            Ok(FuncForm::Whole(Func(Callable::Builtin(b))))
        }
        (
            "command",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(FuncForm::Whole(Func(Callable::Command(Arc::from(
            decode_esc(s)?,
        ))))),
        (
            "pipe_source",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(FuncForm::Whole(Func(Callable::PipeSource(Arc::from(
            decode_esc(s)?,
        ))))),
        _ => Err(ArtifactError::InvalidFormat("invalid func".to_string())),
    }
}

fn validate_snapshot_frames(frames: &[CallFrame]) -> Result<(), ArtifactError> {
    for (frame_idx, frame) in frames.iter().enumerate() {
        if let CallFrame::WithScope {
            resume_frame,
            resume_handler_len,
        } = frame
        {
            if *resume_frame >= frame_idx {
                return Err(ArtifactError::InvalidFormat(
                    "with_scope resume_frame out of bounds".to_string(),
                ));
            }
            let Some(CallFrame::Bytecode { handlers, .. }) = frames.get(*resume_frame) else {
                return Err(ArtifactError::InvalidFormat(
                    "with_scope resume_frame must reference a bytecode frame".to_string(),
                ));
            };
            if *resume_handler_len >= handlers.len() {
                return Err(ArtifactError::InvalidFormat(
                    "with_scope resume_handler_len out of bounds".to_string(),
                ));
            }
        }
    }
    Ok(())
}

fn decode_usize(node: &Node) -> Result<usize, ArtifactError> {
    let NodeKind::Int(n) = node.kind else {
        return Err(ArtifactError::InvalidFormat(
            "expected usize int".to_string(),
        ));
    };
    usize::try_from(n).map_err(|_| ArtifactError::InvalidFormat("usize out of range".to_string()))
}

fn decode_pos(node: &Node) -> Result<Pos, ArtifactError> {
    let NodeKind::Vector(parts, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(
            "pos must be [line col]".to_string(),
        ));
    };
    let [line_node, col_node] = parts.as_slice() else {
        return Err(ArtifactError::InvalidFormat(
            "pos must be [line col]".to_string(),
        ));
    };
    Ok(Pos {
        line: decode_u32(line_node)?,
        col: decode_u32(col_node)?,
    })
}

fn decode_i64(node: &Node) -> Result<i64, ArtifactError> {
    let NodeKind::Int(n) = node.kind else {
        return Err(ArtifactError::InvalidFormat("expected int".to_string()));
    };
    Ok(n)
}

type ResolveInput<'r> = dyn FnMut(&Node<'_>) -> Result<Arc<PipeVal>, ArtifactError> + 'r;

fn pipe_refused(msg: String) -> ArtifactError {
    ArtifactError::InvalidFormat(format!("stored pipe refused: {msg}"))
}

struct ArtifactStageArgReader<'a, 'src, 'p, 't> {
    decoder: CachedSnapshotDecoder<'p, 't>,
    args: std::slice::Iter<'a, Node<'src>>,
}

impl<'a, 'src> ArtifactStageArgReader<'a, 'src, '_, '_> {
    fn next_node(&mut self) -> Result<&'a Node<'src>, ArtifactError> {
        self.args
            .next()
            .ok_or_else(|| ArtifactError::InvalidFormat("missing pipe stage argument".to_string()))
    }
}

impl StageArgReader for ArtifactStageArgReader<'_, '_, '_, '_> {
    type Error = ArtifactError;

    fn next_func(&mut self) -> Result<Func, ArtifactError> {
        self.decoder.decode_func(self.next_node()?)
    }

    fn next_value(&mut self) -> Result<Value, ArtifactError> {
        self.decoder.decode_rt_value(self.next_node()?)
    }

    fn next_int(&mut self) -> Result<i64, ArtifactError> {
        decode_i64(self.next_node()?)
    }

    fn finish(&mut self) -> Result<(), ArtifactError> {
        if self.args.next().is_some() {
            return Err(ArtifactError::InvalidFormat(
                "unexpected trailing pipe stage argument".to_string(),
            ));
        }
        Ok(())
    }
}

fn scan_value_node_for_pipes<'a, 'e>(root: &'a Node<'e>, out: &mut Vec<&'a Node<'e>>) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match &node.kind {
            NodeKind::List(items, _) => {
                if let [Node {
                    kind: NodeKind::Symbol("pipe"),
                    ..
                }, inner] = items.as_slice()
                {
                    out.push(inner);
                } else {
                    for item in items.iter().rev() {
                        stack.push(item);
                    }
                }
            }
            NodeKind::Vector(items, _) | NodeKind::Set(items, _) => {
                for item in items.iter().rev() {
                    stack.push(item);
                }
            }
            NodeKind::Map(pairs, _) => {
                for (k, v) in pairs.iter().rev() {
                    stack.push(v);
                    stack.push(k);
                }
            }
            NodeKind::Tagged(_, _, inner) => stack.push(inner),
            _ => {}
        }
    }
}

fn scan_pipe_node_for_child_pipes<'a, 'e>(pipe_node: &'a Node<'e>, out: &mut Vec<&'a Node<'e>>) {
    match tagged_pipe_form(pipe_node) {
        Ok((
            "pipes",
            [_, Node {
                kind: NodeKind::Vector(node_forms, _),
                ..
            }, _],
        )) => {
            for form in node_forms {
                scan_value_node_for_pipes(form, out);
            }
        }
        Ok(_) => {
            let mut cur = pipe_node;
            while let Ok((tag, items)) = tagged_pipe_form(cur) {
                match (tag, items) {
                    (
                        "chain",
                        [_, head_node, Node {
                            kind: NodeKind::Vector(stage_nodes, _),
                            ..
                        }],
                    ) => {
                        match tagged_pipe_form(head_node) {
                            Ok((
                                "merge",
                                [_, Node {
                                    kind: NodeKind::Vector(pnodes, _),
                                    ..
                                }],
                            )) => out.extend(pnodes.iter()),
                            Ok(("zip", [_, a, b])) => {
                                out.push(a);
                                out.push(b);
                            }
                            _ => scan_value_node_for_pipes(head_node, out),
                        }
                        for stage in stage_nodes {
                            scan_value_node_for_pipes(stage, out);
                        }
                        break;
                    }
                    (
                        "merge",
                        [_, Node {
                            kind: NodeKind::Vector(pnodes, _),
                            ..
                        }],
                    ) => {
                        out.extend(pnodes.iter());
                        break;
                    }
                    ("zip", [_, a, b]) => {
                        out.push(a);
                        out.push(b);
                        break;
                    }
                    ("from_list" | "empty" | "once" | "iterate" | "unfold" | "source", _) => {
                        scan_value_node_for_pipes(cur, out);
                        break;
                    }
                    (_, [_, up, args @ ..]) => {
                        for arg in args {
                            scan_value_node_for_pipes(arg, out);
                        }
                        cur = up;
                    }
                    _ => break,
                }
            }
        }
        Err(_) => {}
    }
}

impl SnapshotDecoder<'_> {
    fn decode_top_pipe_val(self, root: &Node) -> Result<PipeVal, ArtifactError> {
        let mut decoded: HashMap<usize, Arc<PipeVal>> = HashMap::new();
        let mut children = Vec::new();
        scan_pipe_node_for_child_pipes(root, &mut children);
        let mut stack: Vec<(&Node, bool)> =
            children.into_iter().rev().map(|n| (n, false)).collect();
        while let Some((node, expanded)) = stack.pop() {
            let key = std::ptr::from_ref(node) as usize;
            if decoded.contains_key(&key) {
                continue;
            }
            if expanded {
                let sub_decoder = CachedSnapshotDecoder {
                    source_limits: self.source_limits,
                    max_pipe_operators: self.max_pipe_operators,
                    decoded_pipes: &decoded,
                    thunks: self.thunks,
                };
                let pipe = sub_decoder.decode_pipe_val(node)?;
                pipe.check_operator_limit(self.max_pipe_operators)
                    .map_err(pipe_refused)?;
                decoded.insert(key, Arc::new(pipe));
            } else {
                stack.push((node, true));
                let mut grand = Vec::new();
                scan_pipe_node_for_child_pipes(node, &mut grand);
                for g in grand.into_iter().rev() {
                    if !decoded.contains_key(&(std::ptr::from_ref(g) as usize)) {
                        stack.push((g, false));
                    }
                }
            }
        }
        let root_decoder = CachedSnapshotDecoder {
            source_limits: self.source_limits,
            max_pipe_operators: self.max_pipe_operators,
            decoded_pipes: &decoded,
            thunks: self.thunks,
        };
        let pipe = root_decoder.decode_pipe_val(root)?;
        pipe.check_operator_limit(self.max_pipe_operators)
            .map_err(pipe_refused)?;
        Ok(pipe)
    }
}

impl CachedSnapshotDecoder<'_, '_> {
    fn decode_pipe_val(self, node: &Node) -> Result<PipeVal, ArtifactError> {
        match tagged_pipe_form(node)? {
            ("pipes", items) => self.decode_pipe_table(items),
            _ => self.decode_pipe_tree(node),
        }
    }

    fn decode_pipe_table(self, items: &[Node]) -> Result<PipeVal, ArtifactError> {
        let [_, Node {
            kind: NodeKind::Vector(node_forms, _),
            ..
        }, Node {
            kind: NodeKind::Int(root),
            ..
        }] = items
        else {
            return Err(ArtifactError::InvalidFormat(
                "invalid pipe node table".to_string(),
            ));
        };
        let mut built: Vec<Arc<PipeVal>> = Vec::with_capacity(node_forms.len());
        for form in node_forms {
            let pipe =
                self.decode_pipe_node(form, &mut |input| earlier_pipe_node(&built, input))?;
            pipe.check_operator_limit(self.max_pipe_operators)
                .map_err(pipe_refused)?;
            built.push(Arc::new(pipe));
        }
        let root = usize::try_from(*root)
            .ok()
            .filter(|&i| i < built.len())
            .ok_or_else(|| {
                ArtifactError::InvalidFormat(format!("pipe table root {root} is not a node"))
            })?;
        Ok(Arc::unwrap_or_clone(built.swap_remove(root)))
    }

    fn decode_pipe_node(
        self,
        node: &Node,
        resolve: &mut ResolveInput<'_>,
    ) -> Result<PipeVal, ArtifactError> {
        let (tag, items) = tagged_pipe_form(node)?;
        match tag {
            "chain" => return self.decode_pipe_chain(items, resolve),
            "extend" => return self.decode_pipe_extend(items, resolve),
            _ => {}
        }
        let Some(head) = self.decode_pipe_head(tag, items, resolve)? else {
            return Err(ArtifactError::InvalidFormat(
                "a pipe node must be a chain, an extend or a head".to_string(),
            ));
        };
        Ok(PipeVal::new(head))
    }

    fn decode_pipe_extend(
        self,
        items: &[Node],
        resolve: &mut ResolveInput<'_>,
    ) -> Result<PipeVal, ArtifactError> {
        let [_, base, Node {
            kind: NodeKind::Vector(stage_nodes, _),
            ..
        }] = items
        else {
            return Err(ArtifactError::InvalidFormat(
                "invalid pipe extend".to_string(),
            ));
        };
        if stage_nodes.is_empty() {
            return Err(ArtifactError::InvalidFormat(
                "a pipe extend with no stages aliases its base node and is not canonical"
                    .to_string(),
            ));
        }
        self.append_pipe_stages((*resolve(base)?).clone(), stage_nodes)
    }

    fn append_pipe_stages(
        self,
        pipe: PipeVal,
        stage_nodes: &[Node],
    ) -> Result<PipeVal, ArtifactError> {
        stage_nodes.iter().try_fold(pipe, |pipe, stage_node| {
            let (tag, stage_items) = tagged_pipe_form(stage_node)?;
            Ok(pipe.append(self.decode_pipe_stage(tag, &stage_items[1..])?))
        })
    }

    fn decode_pipe_tree(self, node: &Node) -> Result<PipeVal, ArtifactError> {
        let mut nested_stages = Vec::new();
        let mut current = node;
        let mut decode_tree_input = |input: &Node| {
            self.decoded_pipes
                .get(&(std::ptr::from_ref(input) as usize))
                .cloned()
                .ok_or_else(|| ArtifactError::InvalidFormat("invalid pipe_val".to_string()))
        };
        let base = loop {
            let (tag, items) = tagged_pipe_form(current)?;
            if tag == "chain" {
                break self.decode_pipe_chain(items, &mut decode_tree_input)?;
            }
            if let Some(head) = self.decode_pipe_head(tag, items, &mut decode_tree_input)? {
                break PipeVal::new(head);
            }
            let [_, up, args @ ..] = items else {
                return Err(ArtifactError::InvalidFormat("invalid pipe_val".to_string()));
            };
            nested_stages.push((tag, args));
            current = up;
        };
        nested_stages
            .into_iter()
            .rev()
            .try_fold(base, |pipe, (tag, args)| {
                Ok(pipe.append(self.decode_pipe_stage(tag, args)?))
            })
    }

    fn decode_pipe_chain(
        self,
        items: &[Node],
        resolve: &mut ResolveInput<'_>,
    ) -> Result<PipeVal, ArtifactError> {
        let [_, head_node, Node {
            kind: NodeKind::Vector(stage_nodes, _),
            ..
        }] = items
        else {
            return Err(ArtifactError::InvalidFormat(
                "invalid pipe chain".to_string(),
            ));
        };
        let (tag, head_items) = tagged_pipe_form(head_node)?;
        let Some(head) = self.decode_pipe_head(tag, head_items, resolve)? else {
            return Err(ArtifactError::InvalidFormat(
                "pipe chain head must be a source, merge or zip".to_string(),
            ));
        };
        self.append_pipe_stages(PipeVal::new(head), stage_nodes)
    }

    fn decode_pipe_head(
        self,
        tag: &str,
        items: &[Node],
        resolve: &mut ResolveInput<'_>,
    ) -> Result<Option<PipeHead>, ArtifactError> {
        let head = match (tag, items) {
            (
                "from_list",
                [_, Node {
                    kind: NodeKind::Vector(inodes, _),
                    ..
                }],
            ) => {
                let mut vals = Vec::with_capacity(inodes.len());
                for n in inodes {
                    vals.push(self.decode_rt_value(n)?);
                }
                PipeHead::FromList(crate::value::ListVal::new(vals))
            }
            ("empty", [_]) => PipeHead::Empty,
            ("once", [_, v]) => PipeHead::Once(self.decode_rt_value(v)?),
            ("iterate", [_, init, step]) => PipeHead::Iterate {
                init: self.decode_rt_value(init)?,
                step: self.decode_func(step)?,
            },
            ("unfold", [_, seed, step]) => PipeHead::Unfold {
                seed: self.decode_rt_value(seed)?,
                step: self.decode_func(step)?,
            },
            (
                "source",
                [_, Node {
                    kind: NodeKind::Str(s),
                    ..
                }, Node {
                    kind: NodeKind::Vector(anodes, _),
                    ..
                }],
            ) => {
                let mut args = Vec::with_capacity(anodes.len());
                for a in anodes {
                    args.push(self.decode_rt_value(a)?);
                }
                PipeHead::Source {
                    name: Arc::from(decode_esc(s)?),
                    args,
                }
            }
            (
                "merge",
                [_, Node {
                    kind: NodeKind::Vector(pnodes, _),
                    ..
                }],
            ) => {
                let mut pipes = Vec::with_capacity(pnodes.len());
                for pn in pnodes {
                    pipes.push(resolve(pn)?);
                }
                PipeHead::Merge(pipes)
            }
            ("zip", [_, a, b]) => PipeHead::Zip(resolve(a)?, resolve(b)?),
            _ => return Ok(None),
        };
        Ok(Some(head))
    }

    fn decode_pipe_stage(self, tag: &str, args: &[Node]) -> Result<PipeStage, ArtifactError> {
        let mut reader = ArtifactStageArgReader {
            decoder: self,
            args: args.iter(),
        };
        PipeStage::decode(tag, &mut reader)?
            .ok_or_else(|| ArtifactError::InvalidFormat("invalid pipe_val".to_string()))
    }

    fn decode_rt_value(self, node: &Node) -> Result<Value, ArtifactError> {
        decode_with(node, &self)
    }

    fn decode_func(self, node: &Node) -> Result<Func, ArtifactError> {
        match decode_func_form(node)? {
            FuncForm::Closure(chunk_id, capture_nodes) => {
                let mut captures = Vec::with_capacity(capture_nodes.len());
                for capture in capture_nodes {
                    captures.push(self.decode_rt_value(capture)?);
                }
                Ok(Func(Callable::Closure {
                    chunk_id,
                    captures: crate::value::Captures::new(captures),
                }))
            }
            FuncForm::Whole(func) => Ok(func),
        }
    }
}

impl SnapshotDecoder<'_> {
    fn decode_pipe_terminal(self, node: &Node) -> Result<PipeTerminal, ArtifactError> {
        let NodeKind::Vector(items, _) = &node.kind else {
            return Err(ArtifactError::InvalidFormat(
                "pipe_terminal must be vector".to_string(),
            ));
        };
        let Some(Node {
            kind: NodeKind::Str(tag),
            ..
        }) = items.first()
        else {
            return Err(ArtifactError::InvalidFormat(
                "pipe_terminal missing tag".to_string(),
            ));
        };
        match (*tag, items.as_slice()) {
            ("fold", [_, pipe, init, step]) => Ok(PipeTerminal::Fold {
                pipe: Arc::new(self.decode_top_pipe_val(pipe)?),
                init: self.decode_rt_value(init)?,
                step: self.decode_func(step)?,
            }),
            ("collect", [_, pipe]) => Ok(PipeTerminal::Collect(Arc::new(
                self.decode_top_pipe_val(pipe)?,
            ))),
            ("first", [_, pipe]) => Ok(PipeTerminal::First(Arc::new(
                self.decode_top_pipe_val(pipe)?,
            ))),
            ("count", [_, pipe]) => Ok(PipeTerminal::Count(Arc::new(
                self.decode_top_pipe_val(pipe)?,
            ))),
            ("for_each", [_, pipe, action]) => Ok(PipeTerminal::ForEach {
                pipe: Arc::new(self.decode_top_pipe_val(pipe)?),
                action: self.decode_func(action)?,
            }),
            _ => Err(ArtifactError::InvalidFormat(
                "invalid pipe_terminal".to_string(),
            )),
        }
    }
}

fn earlier_pipe_node(built: &[Arc<PipeVal>], input: &Node) -> Result<Arc<PipeVal>, ArtifactError> {
    let NodeKind::Int(index) = input.kind else {
        return Err(ArtifactError::InvalidFormat(
            "a pipe node input must be a node index".to_string(),
        ));
    };
    usize::try_from(index)
        .ok()
        .and_then(|i| built.get(i))
        .cloned()
        .ok_or_else(|| {
            ArtifactError::InvalidFormat(format!("pipe node input {index} is not an earlier node"))
        })
}

fn tagged_pipe_form<'n, 'e>(
    node: &'n Node<'e>,
) -> Result<(&'e str, &'n [Node<'e>]), ArtifactError> {
    let NodeKind::Vector(items, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(
            "pipe_val must be vector".to_string(),
        ));
    };
    let Some(Node {
        kind: NodeKind::Str(tag),
        ..
    }) = items.first()
    else {
        return Err(ArtifactError::InvalidFormat(
            "pipe_val missing tag".to_string(),
        ));
    };
    Ok((tag, items))
}

impl SnapshotDecoder<'_> {
    fn decode_rt_value(self, node: &Node) -> Result<Value, ArtifactError> {
        decode_with(node, &self)
    }
}

/// A stored function: a closure whose captures are still to read, or a
/// function read whole.
enum FuncForm<'a, 'e> {
    Closure(u32, &'a [Node<'e>]),
    Whole(Func),
}

impl<'a, 'e> ValueReader<'a, 'e> for SnapshotDecoder<'_> {
    type Error = ArtifactError;

    fn invalid(&self, message: String) -> ArtifactError {
        ArtifactError::InvalidFormat(message)
    }

    fn level(
        &self,
        node: &'a Node<'e>,
        walk: &mut DecodeWalk<'a, 'e>,
    ) -> Result<Option<Value>, ArtifactError> {
        read_edn_level(self, node, walk)
    }
}

impl<'a, 'e> EdnDialect<'a, 'e> for SnapshotDecoder<'_> {
    const UNSUPPORTED_LIST: &'static str = "unsupported list form in value";
    const UNSUPPORTED_VALUE: &'static str = "unsupported value in artifact";

    fn head_form(
        &self,
        head: &str,
        args: &'a [Node<'e>],
        walk: &mut DecodeWalk<'a, 'e>,
    ) -> Option<Result<Option<Value>, ArtifactError>> {
        let [inner] = args else {
            return None;
        };
        match head {
            "func" => Some(decode_func_form(inner).map(|form| match form {
                FuncForm::Closure(chunk_id, captures) => {
                    walk.exit(Build::Closure {
                        chunk_id,
                        captures: captures.len(),
                    });
                    walk.enter_all(captures.iter().map(Read::Node));
                    None
                }
                FuncForm::Whole(func) => Some(Value::Func(func)),
            })),
            "pipe" => Some(
                self.decode_top_pipe_val(inner)
                    .map(|pipe| Some(Value::Pipe(Pipe(Arc::new(pipe))))),
            ),
            "lazy" => Some(decode_usize(inner).and_then(|id| {
                self.thunks
                    .get(id)
                    .cloned()
                    .map(|lazy| Some(Value::Lazy(lazy)))
                    .ok_or_else(|| {
                        ArtifactError::InvalidFormat(format!("lazy thunk id {id} out of range"))
                    })
            })),
            _ => None,
        }
    }

    fn source_limits(&self) -> SourceLimits {
        self.source_limits
    }
}

impl<'a, 'e> ValueReader<'a, 'e> for CachedSnapshotDecoder<'_, '_> {
    type Error = ArtifactError;

    fn invalid(&self, message: String) -> ArtifactError {
        ArtifactError::InvalidFormat(message)
    }

    fn level(
        &self,
        node: &'a Node<'e>,
        walk: &mut DecodeWalk<'a, 'e>,
    ) -> Result<Option<Value>, ArtifactError> {
        read_edn_level(self, node, walk)
    }
}

impl<'a, 'e> EdnDialect<'a, 'e> for CachedSnapshotDecoder<'_, '_> {
    const UNSUPPORTED_LIST: &'static str = "unsupported list form in value";
    const UNSUPPORTED_VALUE: &'static str = "unsupported value in artifact";

    fn head_form(
        &self,
        head: &str,
        args: &'a [Node<'e>],
        walk: &mut DecodeWalk<'a, 'e>,
    ) -> Option<Result<Option<Value>, ArtifactError>> {
        let [inner] = args else {
            return None;
        };
        match head {
            "func" => Some(decode_func_form(inner).map(|form| match form {
                FuncForm::Closure(chunk_id, captures) => {
                    walk.exit(Build::Closure {
                        chunk_id,
                        captures: captures.len(),
                    });
                    walk.enter_all(captures.iter().map(Read::Node));
                    None
                }
                FuncForm::Whole(func) => Some(Value::Func(func)),
            })),
            "pipe" => Some(
                self.decoded_pipes
                    .get(&(std::ptr::from_ref(inner) as usize))
                    .cloned()
                    .ok_or_else(|| ArtifactError::InvalidFormat("invalid pipe_val".to_string()))
                    .map(|pipe| Some(Value::Pipe(Pipe(pipe)))),
            ),
            "lazy" => Some(decode_usize(inner).and_then(|id| {
                self.thunks
                    .get(id)
                    .cloned()
                    .map(|lazy| Some(Value::Lazy(lazy)))
                    .ok_or_else(|| {
                        ArtifactError::InvalidFormat(format!("lazy thunk id {id} out of range"))
                    })
            })),
            _ => None,
        }
    }

    fn source_limits(&self) -> SourceLimits {
        self.source_limits
    }
}

#[cfg(test)]
mod record_artifact_tests {
    use super::*;
    use crate::bytecode::{ChunkPools, VariantDesc};

    fn chunk_with_pools(
        params_count: u16,
        locals_count: u16,
        build: impl FnOnce(&mut ChunkPools) -> Vec<Op>,
    ) -> Chunk {
        let mut pools = ChunkPools::default();
        let code = build(&mut pools);
        Chunk {
            params_count,
            locals_count,
            positions: vec![Pos::default(); code.len()],
            code,
            pools,
            source: None,
            has_effects: false,
        }
    }

    #[test]
    fn given_chunk_with_record_ops_and_pat_rule_when_round_tripped_through_artifact_text_then_chunks_match(
    ) {
        let chunk = chunk_with_pools(0, 1, |p| {
            let ada = p.add_string(Arc::from("ada"));
            let fields = p.add_field_list(vec![Arc::from("name"), Arc::from("age")]);
            let set_age = p.add_field_list(vec![Arc::from("age")]);
            let upd_age = p.add_string(Arc::from("age"));
            let rule = p.add_pat_rule(PatRule {
                nodes: vec![
                    PatRuleNode::Var(0),
                    PatRuleNode::Text(Arc::from("ada")),
                    PatRuleNode::Record(vec![(Arc::from("age"), 0), (Arc::from("name"), 1)]),
                ],
                root: 2,
            });
            vec![
                Op::LoadText(ada),
                Op::LoadInt(30),
                Op::MakeRecord(fields),
                Op::LoadInt(31),
                Op::SetFields(set_age),
                Op::LoadGlobal(1),
                Op::UpdateField(upd_age),
                Op::TryMatch {
                    rule,
                    fail_target: 10,
                },
                Op::LoadLocal(0),
                Op::Return,
                Op::NoMatch,
            ]
        });
        let helper = chunk_with_pools(1, 1, |p| {
            let age = p.add_string(Arc::from("age"));
            vec![Op::LoadLocal(0), Op::GetField(age), Op::Return]
        });
        let program = Program::from_bytecode(
            Arc::from("rec_test"),
            Arc::new(ChunkSet::new(vec![chunk.clone(), helper.clone()])),
            0,
            Vec::new(),
            Vec::new(),
        );
        let compiled = CompiledFn {
            program,
            signature: Signature {
                params: vec![],
                ret: BoundaryType::Int,
                ret_optional: false,
                effects: Effects::default(),
            },
            expanded: "(fn [] 0)".to_string(),
            artifact_expanded: None,
            meta: BTreeMap::new(),
            linked_from_externs: false,
        };

        let text = fn_to_text(&compiled);
        let decoded = fn_from_text(&text, SourceLimits::default()).expect("decode artifact");
        assert_eq!(&decoded.program.chunks[..], &[chunk, helper]);
    }

    #[test]
    fn given_chunk_with_underflowing_record_ops_when_verified_then_rejected() {
        let bad_make = chunk_with_pools(0, 0, |p| {
            let fields = p.add_field_list(vec![Arc::from("a"), Arc::from("b")]);
            vec![Op::LoadInt(1), Op::MakeRecord(fields), Op::Return]
        });
        assert!(verify_chunk_stack(&bad_make).is_err());

        let bad_get = chunk_with_pools(0, 0, |p| {
            let a = p.add_string(Arc::from("a"));
            vec![Op::GetField(a), Op::Return]
        });
        assert!(verify_chunk_stack(&bad_get).is_err());

        let bad_set = chunk_with_pools(0, 0, |p| {
            let fields = p.add_field_list(vec![Arc::from("a")]);
            vec![Op::LoadInt(1), Op::SetFields(fields), Op::Return]
        });
        assert!(verify_chunk_stack(&bad_set).is_err());

        let bad_update = chunk_with_pools(0, 0, |p| {
            let a = p.add_string(Arc::from("a"));
            vec![Op::LoadInt(1), Op::UpdateField(a), Op::Return]
        });
        assert!(verify_chunk_stack(&bad_update).is_err());
    }

    #[test]
    fn given_chunk_with_out_of_bounds_record_pat_slot_when_verified_then_rejected() {
        let bad_pat = chunk_with_pools(0, 1, |p| {
            let fields = p.add_field_list(vec![Arc::from("a")]);
            let rule = p.add_pat_rule(PatRule {
                nodes: vec![
                    PatRuleNode::Var(1),
                    PatRuleNode::Record(vec![(Arc::from("a"), 0)]),
                ],
                root: 1,
            });
            vec![
                Op::LoadInt(1),
                Op::MakeRecord(fields),
                Op::TryMatch {
                    rule,
                    fail_target: 3,
                },
                Op::NoMatch,
            ]
        });
        assert!(verify_chunks(&[bad_pat], 0, &[], 0, 0).is_err());
    }

    #[test]
    fn given_chunk_with_variant_ops_and_pat_rules_when_round_tripped_through_artifact_text_then_chunks_match(
    ) {
        let chunk = chunk_with_pools(0, 2, |p| {
            let v_pending = p.add_variant(VariantDesc {
                enum_name: Arc::from("Event"),
                tag: Arc::from("Pending"),
                ordinal: 0,
                has_payload: false,
            });
            let r_pending = p.add_pat_rule(PatRule::leaf(PatRuleNode::Variant {
                enum_name: Arc::from("Event"),
                tag: Arc::from("Pending"),
                payload: None,
            }));
            let email = p.add_string(Arc::from("ada@example.test"));
            let email_field = p.add_field_list(vec![Arc::from("email")]);
            let v_signup = p.add_variant(VariantDesc {
                enum_name: Arc::from("Event"),
                tag: Arc::from("Signup"),
                ordinal: 1,
                has_payload: true,
            });
            let r_signup = p.add_pat_rule(PatRule {
                nodes: vec![
                    PatRuleNode::Var(1),
                    PatRuleNode::Record(vec![(Arc::from("email"), 0)]),
                    PatRuleNode::Variant {
                        enum_name: Arc::from("Event"),
                        tag: Arc::from("Signup"),
                        payload: Some(1),
                    },
                ],
                root: 2,
            });
            vec![
                Op::MakeVariant(v_pending),
                Op::TryMatch {
                    rule: r_pending,
                    fail_target: 8,
                },
                Op::LoadText(email),
                Op::MakeRecord(email_field),
                Op::MakeVariant(v_signup),
                Op::TryMatch {
                    rule: r_signup,
                    fail_target: 8,
                },
                Op::LoadLocal(1),
                Op::Return,
                Op::NoMatch,
            ]
        });
        let program = Program::from_bytecode(
            Arc::from("variant_test"),
            Arc::new(ChunkSet::new(vec![chunk.clone()])),
            0,
            Vec::new(),
            Vec::new(),
        );
        let compiled = CompiledFn {
            program,
            signature: Signature {
                params: vec![],
                ret: BoundaryType::Text,
                ret_optional: false,
                effects: Effects::default(),
            },
            expanded: "(fn [] \"ok\")".to_string(),
            artifact_expanded: None,
            meta: BTreeMap::new(),
            linked_from_externs: false,
        };

        let text = fn_to_text(&compiled);
        let decoded = fn_from_text(&text, SourceLimits::default()).expect("decode artifact");
        assert_eq!(&decoded.program.chunks[..], &[chunk]);
    }

    #[test]
    fn given_chunk_with_variant_stack_and_slot_errors_when_verified_then_rejected() {
        let valid_unit = chunk_with_pools(0, 0, |p| {
            let v = p.add_variant(VariantDesc {
                enum_name: Arc::from("Event"),
                tag: Arc::from("Pending"),
                ordinal: 0,
                has_payload: false,
            });
            vec![Op::MakeVariant(v), Op::Return]
        });
        assert!(verify_chunk_stack(&valid_unit).is_ok());

        let underflow_payload = chunk_with_pools(0, 0, |p| {
            let v = p.add_variant(VariantDesc {
                enum_name: Arc::from("Event"),
                tag: Arc::from("Signup"),
                ordinal: 1,
                has_payload: true,
            });
            vec![Op::MakeVariant(v), Op::Return]
        });
        assert!(verify_chunk_stack(&underflow_payload).is_err());

        let empty_names_op = chunk_with_pools(0, 0, |p| {
            let v = p.add_variant(VariantDesc {
                enum_name: Arc::from(""),
                tag: Arc::from("Pending"),
                ordinal: 0,
                has_payload: false,
            });
            vec![Op::MakeVariant(v), Op::Return]
        });
        assert!(verify_chunks(&[empty_names_op], 0, &[], 0, 0).is_err());

        let bad_pat_slot = chunk_with_pools(0, 1, |p| {
            let v = p.add_variant(VariantDesc {
                enum_name: Arc::from("Event"),
                tag: Arc::from("Id"),
                ordinal: 1,
                has_payload: true,
            });
            let rule = p.add_pat_rule(PatRule {
                nodes: vec![
                    PatRuleNode::Var(1),
                    PatRuleNode::Variant {
                        enum_name: Arc::from("Event"),
                        tag: Arc::from("Id"),
                        payload: Some(0),
                    },
                ],
                root: 1,
            });
            vec![
                Op::LoadInt(1),
                Op::MakeVariant(v),
                Op::TryMatch {
                    rule,
                    fail_target: 3,
                },
                Op::NoMatch,
            ]
        });
        assert!(verify_chunks(&[bad_pat_slot], 0, &[], 0, 0).is_err());

        let empty_names_pat = chunk_with_pools(0, 1, |p| {
            let v = p.add_variant(VariantDesc {
                enum_name: Arc::from("Event"),
                tag: Arc::from("Pending"),
                ordinal: 0,
                has_payload: false,
            });
            let rule = p.add_pat_rule(PatRule::leaf(PatRuleNode::Variant {
                enum_name: Arc::from("Event"),
                tag: Arc::from(""),
                payload: None,
            }));
            vec![
                Op::MakeVariant(v),
                Op::TryMatch {
                    rule,
                    fail_target: 2,
                },
                Op::NoMatch,
            ]
        });
        assert!(verify_chunks(&[empty_names_pat], 0, &[], 0, 0).is_err());
    }

    #[test]
    fn given_io_cache_with_update_record_frame_and_record_values_when_round_tripped_then_preserved_and_empty_braces_stay_map(
    ) {
        let mut fields = BTreeMap::new();
        fields.insert(Arc::from("age"), Value::Int(30));
        fields.insert(Arc::from("name"), Value::text("ada"));
        let rec = Arc::new(fields);
        let empty_map = Value::Map(imbl::OrdMap::new());

        let cache = IoCache {
            snapshot: Some(CachedSnapshot {
                chunks_digest: 42,
                args: vec![Value::Record(Arc::clone(&rec)), empty_map.clone()],
                journal: Journal::new(),
                journal_lineage: None,
                frames: vec![CallFrame::UpdateRecord(Box::new(
                    crate::eval::UpdateRecordFrame {
                        record: Arc::clone(&rec),
                        field: Arc::from("age"),
                        pending: Some((
                            Value::Func(Func(Callable::Builtin(Builtin::Add))),
                            Value::Int(30),
                        )),
                        pos: Pos { line: 3, col: 5 },
                    },
                ))],
                stack: vec![Value::Record(Arc::clone(&rec)), empty_map.clone()],
                pending_name: Arc::from("bump"),
                pending_args: vec![Value::Record(Arc::clone(&rec))],
                pending_pipe: None,
            }),
        };

        let text = cache_to_text(&cache);
        let decoded = cache_from_text(&text, SourceLimits::default()).expect("decode IoCache");
        let snap = decoded.snapshot.expect("snapshot present");
        assert_eq!(
            snap.args,
            vec![Value::Record(Arc::clone(&rec)), empty_map.clone()]
        );
        assert_eq!(snap.pending_args, vec![Value::Record(Arc::clone(&rec))]);
        assert!(matches!(
            &snap.frames[0],
            CallFrame::UpdateRecord(frame)
            if frame.record == rec
                && frame.field.as_ref() == "age"
                && matches!(&frame.pending, Some((_, Value::Int(30))))
                && frame.pos == Pos { line: 3, col: 5 }
        ));
        assert_eq!(snap.stack, vec![Value::Record(Arc::clone(&rec)), empty_map]);
    }

    #[test]
    fn given_enum_boundary_and_const_variant_when_artifact_round_tripped_then_preserved() {
        let event_ty = BoundaryType::enum_type(
            "Event",
            BTreeMap::from([
                ("Pending".to_string(), None),
                (
                    "Signup".to_string(),
                    Some(BoundaryType::record(BTreeMap::from([(
                        "email".to_string(),
                        BoundaryType::Text,
                    )]))),
                ),
            ]),
        );
        let const_val = Value::variant(
            "Event",
            "Signup",
            Some(Value::record(BTreeMap::from([(
                Arc::from("email"),
                Value::text("ada@example.test"),
            )]))),
        );
        let chunk = chunk_with_pools(1, 1, |p| {
            let c = p.add_const(const_val.clone());
            vec![Op::LoadConst(c), Op::Return]
        });
        let program = Program::from_bytecode(
            Arc::from("emit_event"),
            Arc::new(ChunkSet::new(vec![chunk])),
            0,
            vec![CommandSig::new(
                "audit/emit",
                vec![CommandType::enum_type(
                    "Event",
                    BTreeMap::from([
                        ("Pending".to_string(), None),
                        ("Signup".to_string(), Some(BoundaryType::Text)),
                    ]),
                )],
                CommandType::unit(),
            )],
            vec![],
        );
        let func = CompiledFn {
            program,
            signature: Signature {
                params: vec![event_ty.clone()],
                ret: event_ty.clone(),
                ret_optional: false,
                effects: Effects::default(),
            },
            expanded: "(fn [x] x)".to_string(),
            artifact_expanded: None,
            meta: BTreeMap::new(),
            linked_from_externs: false,
        };

        let text = fn_to_text(&func);
        assert!(text.contains(r#"["enum" "Event""#));
        assert!(text.contains(r#"["variant" "Event" "Signup""#));

        let decoded = fn_from_text(&text, SourceLimits::default()).expect("decode enum artifact");
        assert_eq!(decoded.signature, func.signature);
        assert_eq!(
            decoded.program.chunks[0].code,
            vec![Op::LoadConst(0), Op::Return]
        );
        assert_eq!(decoded.program.chunks[0].pools.consts, vec![const_val]);

        let empty_enum = text.replace(
            r#"["enum" "Event" [["Pending" nil] ["Signup" ["record" [["email" "text"]]]]]]"#,
            r#"["enum" "Event" []]"#,
        );
        assert!(matches!(
            fn_from_text(&empty_enum, SourceLimits::default()),
            Err(ArtifactError::InvalidFormat(_))
        ));

        let open_payload_enum = text.replace(
            r#"["record" [["email" "text"]]]"#,
            r#"["open_record" [["email" "text"]]]"#,
        );
        assert!(matches!(
            fn_from_text(&open_payload_enum, SourceLimits::default()),
            Err(ArtifactError::InvalidFormat(_))
        ));
    }

    #[test]
    fn given_io_cache_with_variant_values_when_round_tripped_then_preserved() {
        let pending = Value::variant("Event", "Pending", None);
        let signup = Value::variant(
            "Event",
            "Signup",
            Some(Value::record(BTreeMap::from([(
                Arc::from("email"),
                Value::text("ada@example.test"),
            )]))),
        );
        let mut journal = Journal::new();
        journal.push("emit", vec![pending.clone()], signup.clone());

        let cache = IoCache {
            snapshot: Some(CachedSnapshot {
                chunks_digest: 99,
                args: vec![pending.clone(), signup.clone()],
                journal,
                journal_lineage: None,
                frames: vec![],
                stack: vec![pending.clone(), signup.clone()],
                pending_name: Arc::from("next"),
                pending_args: vec![signup.clone()],
                pending_pipe: None,
            }),
        };

        let text = cache_to_text(&cache);
        let decoded = cache_from_text(&text, SourceLimits::default()).expect("decode IoCache");
        let snap = decoded.snapshot.expect("snapshot present");
        assert_eq!(snap.args, vec![pending.clone(), signup.clone()]);
        assert_eq!(snap.pending_args, vec![signup.clone()]);
        assert_eq!(snap.journal.entries().len(), 1);
        assert_eq!(snap.journal.entries()[0].args, vec![pending.clone()]);
        assert_eq!(snap.journal.entries()[0].result, signup.clone());
        assert_eq!(snap.stack, vec![pending, signup]);
    }

    fn cache_with_pipe(pipe: PipeVal) -> IoCache {
        IoCache {
            snapshot: Some(CachedSnapshot {
                chunks_digest: 1,
                args: vec![],
                journal: Journal::new(),
                journal_lineage: None,
                frames: vec![],
                stack: vec![Value::pipe(pipe.clone())],
                pending_name: Arc::from("next"),
                pending_args: vec![],
                pending_pipe: Some(PipeTerminal::Count(Arc::new(pipe))),
            }),
        }
    }

    fn nested_once_pipe(depth: usize) -> PipeVal {
        let mut pipe = PipeVal::new(PipeHead::Empty);
        for _ in 0..depth {
            pipe = PipeVal::new(PipeHead::Once(Value::pipe(pipe)));
        }
        pipe
    }

    #[test]
    fn given_deeply_nested_pipe_heads_when_io_cache_round_tripped_then_linear_and_preserved() {
        let shallow = cache_to_text(&cache_with_pipe(nested_once_pipe(10)));
        let deep_pipe = nested_once_pipe(100);
        let deep = cache_to_text(&cache_with_pipe(deep_pipe.clone()));
        assert!(
            deep.len() < shallow.len() * 12,
            "expected linear growth in pipe nesting: 10-deep={} bytes, 100-deep={} bytes",
            shallow.len(),
            deep.len(),
        );
        let limits = SourceLimits {
            max_nesting: 120,
            ..SourceLimits::default()
        };
        let decoded = cache_from_text(&deep, limits).expect("decode 100-deep IoCache");
        assert_eq!(cache_to_text(&decoded), deep);
        let snap = decoded.snapshot.expect("snapshot present");
        let [Value::Pipe(decoded_pipe)] = snap.stack.as_slice() else {
            panic!("expected single pipe on stack");
        };
        let mut cur = decoded_pipe.0.as_ref();
        for level in 0..100 {
            let PipeHead::Once(Value::Pipe(inner)) = cur.head() else {
                panic!("expected Once(Pipe) at level {level}");
            };
            cur = inner.0.as_ref();
        }
        assert!(matches!(cur.head(), PipeHead::Empty));

        let default_pipe = nested_once_pipe(99);
        let default_cache = IoCache {
            snapshot: Some(CachedSnapshot {
                chunks_digest: 1,
                args: vec![],
                journal: Journal::new(),
                journal_lineage: None,
                frames: vec![],
                stack: vec![],
                pending_name: Arc::from("next"),
                pending_args: vec![],
                pending_pipe: Some(PipeTerminal::Count(Arc::new(default_pipe))),
            }),
        };
        let default_text = cache_to_text(&default_cache);
        let default_decoded = cache_from_text(&default_text, SourceLimits::default())
            .expect("decode 99-deep IoCache under default limits");
        assert_eq!(cache_to_text(&default_decoded), default_text);
    }

    #[test]
    fn given_deeply_nested_pipe_stages_when_io_cache_round_tripped_then_linear_and_preserved() {
        let step = Func(Callable::Builtin(Builtin::Add));
        let build = |depth: usize| {
            let mut pipe = PipeVal::new(PipeHead::Empty);
            for _ in 0..depth {
                pipe = PipeVal::new(PipeHead::Empty).append(PipeStage::Scan {
                    init: Value::pipe(pipe),
                    step: step.clone(),
                });
            }
            pipe
        };
        let shallow = cache_to_text(&cache_with_pipe(build(10)));
        let deep_pipe = build(100);
        let deep = cache_to_text(&cache_with_pipe(deep_pipe));
        assert!(
            deep.len() < shallow.len() * 12,
            "expected linear growth in stage pipe nesting: 10-deep={} bytes, 100-deep={} bytes",
            shallow.len(),
            deep.len(),
        );
        let limits = SourceLimits {
            max_nesting: 120,
            ..SourceLimits::default()
        };
        let decoded = cache_from_text(&deep, limits).expect("decode 100-deep stage IoCache");
        assert_eq!(cache_to_text(&decoded), deep);
        let snap = decoded.snapshot.expect("snapshot present");
        let [Value::Pipe(decoded_pipe)] = snap.stack.as_slice() else {
            panic!("expected single pipe on stack");
        };
        let mut cur = decoded_pipe.0.as_ref();
        for level in 0..100 {
            let stages: Vec<_> = cur.stages().collect();
            let [PipeStage::Scan {
                init: Value::Pipe(inner),
                ..
            }] = stages.as_slice()
            else {
                panic!("expected Scan(Pipe) at level {level}");
            };
            cur = inner.0.as_ref();
        }
        assert!(matches!(cur.head(), PipeHead::Empty));
        assert_eq!(cur.stage_count(), 0);
    }

    #[test]
    fn given_pipe_merge_and_zip_with_shared_prefixes_and_nested_head_when_round_tripped_then_preserved(
    ) {
        let inner = nested_once_pipe(4);
        let shared = PipeVal::new(PipeHead::Once(Value::pipe(inner))).append(PipeStage::Take(2));
        let left = shared.append(PipeStage::Drop(1));
        let right = shared.append(PipeStage::Chunks(3));
        let merged = PipeVal::new(PipeHead::Merge(vec![
            Arc::new(left),
            Arc::new(right.clone()),
        ]));
        let zipped = PipeVal::new(PipeHead::Zip(Arc::new(merged), Arc::new(right)))
            .append(PipeStage::Enumerate);

        let text = cache_to_text(&cache_with_pipe(zipped));
        let decoded = cache_from_text(&text, SourceLimits::default()).expect("decode IoCache");
        assert_eq!(cache_to_text(&decoded), text);
        let snap = decoded.snapshot.expect("snapshot present");
        let [Value::Pipe(decoded_pipe)] = snap.stack.as_slice() else {
            panic!("expected single pipe on stack");
        };
        assert!(matches!(decoded_pipe.0.head(), PipeHead::Zip(..)));
        assert_eq!(decoded_pipe.0.stage_count(), 1);
    }

    fn effectful_test_dialect() -> Dialect {
        let cmd_sig = CommandSig::new(
            "db/write",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        );
        let src_sig = CommandSig::new(
            "events/nums",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        );
        let pure_sig = CommandSig::new(
            "math/scale",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        );
        Dialect::new()
            .command(cmd_sig)
            .pipe_source(src_sig)
            .pure_fn(
                pure_sig,
                |args: &[Value], ctx: &mut crate::HostCallContext<'_>| {
                    ctx.charge_fuel(1)?;
                    match args {
                        [Value::Int(n)] => Ok(Value::Int(n * 10)),
                        _ => Err(crate::HostPureError::new("expected int")),
                    }
                },
            )
    }

    fn run_effectful_workflow(func: &CompiledFn, input: i64) -> Value {
        let limits = crate::ChainLimits::unbounded(crate::DEFAULT_FUEL);
        let args = [Value::Int(input)];
        let mut journal = Journal::new();
        loop {
            match func.step(&args, &journal, &limits).result.expect("step ok") {
                crate::StepResult::Done(val) => return val,
                crate::StepResult::Command { command, .. } => {
                    assert_eq!(command.name, "db/write");
                    let Value::Int(v) = command.args[0] else {
                        panic!("expected int arg to db/write");
                    };
                    journal.push(command.name, command.args, Value::Int(v + 1));
                }
                crate::StepResult::Pipe { terminal, .. } => {
                    let PipeTerminal::Collect(pipe) = &terminal else {
                        panic!("expected PipeTerminal::Collect, got {terminal:?}");
                    };
                    let PipeHead::Source { name, args: sargs } = pipe.head() else {
                        panic!("expected PipeHead::Source");
                    };
                    assert_eq!(name.as_ref(), "events/nums");
                    let Value::Int(v) = sargs[0] else {
                        panic!("expected int arg to events/nums");
                    };
                    let jcmd = terminal.to_journal_command();
                    journal.push(
                        jcmd.name,
                        jcmd.args,
                        Value::list(vec![Value::Int(v), Value::Int(v + 2)]),
                    );
                }
            }
        }
    }

    #[test]
    fn given_stale_version_effectful_artifact_when_recompiled_then_matches_original_execution() {
        let dialect = effectful_test_dialect();
        let src =
            "(fn [^int x] (let [s (math/scale x) w (db/write s)] (pipe/collect (events/nums w))))";
        let orig = crate::declare_with(&dialect, "workflow", src).expect("declare workflow");
        let artifact = orig.to_artifact_text();
        let stale = artifact.replacen("{:version 7 ", "{:version 99 ", 1);

        assert_eq!(
            CompiledFn::from_artifact_text_with_dialect(&dialect, &stale).unwrap_err(),
            ArtifactError::UnsupportedVersion(99)
        );

        let info = artifact_fallback_info_with(&stale, SourceLimits::default())
            .expect("extract fallback info");
        assert_eq!(info.expanded, orig.expanded());
        assert_eq!(&info.signature, orig.signature());
        assert_eq!(info.commands, dialect.commands());
        assert_eq!(info.pipe_sources, dialect.pipe_sources());
        assert_eq!(info.host_pure_fns, dialect.pure_fns());
        assert_eq!(
            artifact_fallback_info(&stale).expect("default limits"),
            info
        );

        let recompiled =
            recompile_artifact_with(&dialect, "workflow", &stale, SourceLimits::default())
                .expect("recompile stale effectful artifact");
        assert_eq!(recompiled.signature(), orig.signature());
        assert_eq!(
            run_effectful_workflow(&recompiled, 4),
            run_effectful_workflow(&orig, 4)
        );
        assert_eq!(
            run_effectful_workflow(&recompiled, 4),
            Value::list(vec![Value::Int(41), Value::Int(43)])
        );
    }

    #[test]
    fn given_missing_capability_when_recompiling_artifact_then_fails_with_missing_capability() {
        let dialect = effectful_test_dialect();
        let src =
            "(fn [^int x] (let [s (math/scale x) w (db/write s)] (pipe/collect (events/nums w))))";
        let stale = crate::declare_with(&dialect, "workflow", src)
            .expect("declare")
            .to_artifact_text()
            .replacen("{:version 7 ", "{:version 99 ", 1);

        let no_cmd = Dialect::new()
            .pipe_source(dialect.pipe_sources()[0].clone())
            .pure_fn(
                dialect.pure_fns()[0].clone(),
                |args: &[Value], _ctx: &mut crate::HostCallContext<'_>| Ok(args[0].clone()),
            );
        assert_eq!(
            recompile_artifact(&no_cmd, "workflow", &stale).unwrap_err(),
            ArtifactRecompileError::MissingCapability {
                kind: "command",
                name: "db/write".to_string(),
            }
        );

        let no_pipe = Dialect::new()
            .command(dialect.commands()[0].clone())
            .pure_fn(
                dialect.pure_fns()[0].clone(),
                |args: &[Value], _ctx: &mut crate::HostCallContext<'_>| Ok(args[0].clone()),
            );
        assert_eq!(
            recompile_artifact(&no_pipe, "workflow", &stale).unwrap_err(),
            ArtifactRecompileError::MissingCapability {
                kind: "pipe source",
                name: "events/nums".to_string(),
            }
        );

        let no_pure = Dialect::new()
            .command(dialect.commands()[0].clone())
            .pipe_source(dialect.pipe_sources()[0].clone());
        assert_eq!(
            recompile_artifact(&no_pure, "workflow", &stale).unwrap_err(),
            ArtifactRecompileError::MissingCapability {
                kind: "pure host function",
                name: "math/scale".to_string(),
            }
        );
    }

    #[test]
    fn given_mismatched_capability_signature_when_recompiling_artifact_then_fails_with_mismatch() {
        let dialect = effectful_test_dialect();
        let src =
            "(fn [^int x] (let [s (math/scale x) w (db/write s)] (pipe/collect (events/nums w))))";
        let stale = crate::declare_with(&dialect, "workflow", src)
            .expect("declare")
            .to_artifact_text()
            .replacen("{:version 7 ", "{:version 99 ", 1);

        let wrong_cmd = CommandSig::new(
            "db/write",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        );
        let d_bad_cmd = Dialect::new()
            .command(wrong_cmd.clone())
            .pipe_source(dialect.pipe_sources()[0].clone())
            .pure_fn(
                dialect.pure_fns()[0].clone(),
                |args: &[Value], _ctx: &mut crate::HostCallContext<'_>| Ok(args[0].clone()),
            );
        assert_eq!(
            recompile_artifact(&d_bad_cmd, "workflow", &stale).unwrap_err(),
            ArtifactRecompileError::CapabilityMismatch {
                kind: "command",
                name: "db/write".to_string(),
                expected: Box::new(dialect.commands()[0].clone()),
                found: Box::new(wrong_cmd),
            }
        );

        let wrong_pipe = CommandSig::new(
            "events/nums",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Text),
        );
        let d_bad_pipe = Dialect::new()
            .command(dialect.commands()[0].clone())
            .pipe_source(wrong_pipe.clone())
            .pure_fn(
                dialect.pure_fns()[0].clone(),
                |args: &[Value], _ctx: &mut crate::HostCallContext<'_>| Ok(args[0].clone()),
            );
        assert_eq!(
            recompile_artifact(&d_bad_pipe, "workflow", &stale).unwrap_err(),
            ArtifactRecompileError::CapabilityMismatch {
                kind: "pipe source",
                name: "events/nums".to_string(),
                expected: Box::new(dialect.pipe_sources()[0].clone()),
                found: Box::new(wrong_pipe),
            }
        );

        let wrong_pure = CommandSig::new(
            "math/scale",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Text),
        );
        let d_bad_pure = Dialect::new()
            .command(dialect.commands()[0].clone())
            .pipe_source(dialect.pipe_sources()[0].clone())
            .pure_fn(
                wrong_pure.clone(),
                |_args: &[Value], _ctx: &mut crate::HostCallContext<'_>| Ok(Value::text("x")),
            );
        assert_eq!(
            recompile_artifact(&d_bad_pure, "workflow", &stale).unwrap_err(),
            ArtifactRecompileError::CapabilityMismatch {
                kind: "pure host function",
                name: "math/scale".to_string(),
                expected: Box::new(dialect.pure_fns()[0].clone()),
                found: Box::new(wrong_pure),
            }
        );
    }

    #[test]
    fn given_drifted_stored_signature_when_recompiling_artifact_then_fails_closed() {
        let orig = crate::declare("inc", "(fn [^int x] (+ x 1))").expect("declare");
        let drifted = orig
            .to_artifact_text()
            .replacen("{:version 7 ", "{:version 99 ", 1)
            .replacen(":ret \"int\"", ":ret \"text\"", 1);

        let err = recompile_artifact(&Dialect::new(), "inc", &drifted).unwrap_err();
        match err {
            ArtifactRecompileError::SignatureMismatch { stored, recompiled } => {
                assert_eq!(stored.ret, BoundaryType::Text);
                assert_eq!(recompiled.as_ref(), orig.signature());
            }
            other => panic!("expected SignatureMismatch, got {other:?}"),
        }
    }

    #[test]
    fn given_open_record_artifact_when_recompiling_without_contract_then_base_fields_unify_and_drift_fails_closed(
    ) {
        let mut base_fields = BTreeMap::new();
        base_fields.insert("event".to_string(), BoundaryType::Text);
        base_fields.insert("id".to_string(), BoundaryType::Int);
        let contract = crate::SignatureContract::new().with_param(
            0,
            crate::ParamConstraint::Exact(BoundaryType::OpenRecord(base_fields)),
        );
        let orig_dialect = Dialect::new().with_contract(contract);
        let orig = crate::declare_with(&orig_dialect, "trigger", "(fn [row] (+ (:id row) 1))")
            .expect("declare open-record trigger");
        let stale = orig
            .to_artifact_text()
            .replacen("{:version 7 ", "{:version 99 ", 1);

        let recompiled = recompile_artifact(&Dialect::new(), "trigger", &stale)
            .expect("recompile_artifact must unify stored OpenRecord base fields automatically");
        assert_eq!(recompiled.signature(), orig.signature());

        let mut arg_fields = BTreeMap::new();
        arg_fields.insert(Arc::from("event"), Value::text("insert"));
        arg_fields.insert(Arc::from("id"), Value::Int(41));
        let limits = crate::Limits::unbounded(crate::DEFAULT_FUEL);
        assert_eq!(
            recompiled
                .call(&[Value::record(arg_fields)], &limits)
                .result
                .unwrap(),
            Value::Int(42)
        );

        let drifted = stale.replacen(":ret \"int\"", ":ret \"text\"", 1);
        let err = recompile_artifact(&Dialect::new(), "trigger", &drifted).unwrap_err();
        assert!(
            matches!(err, ArtifactRecompileError::SignatureMismatch { .. }),
            "drifted signature must still fail closed, got {err:?}"
        );
    }

    #[test]
    fn given_edited_prelude_when_recompiling_artifact_then_preludes_are_stripped() {
        let old_dialect = Dialect::new().prelude("(defsyntax bump ([?x] (+ ?x 1)))");
        let orig = crate::declare_with(&old_dialect, "f", "(fn [^int x] (bump x))")
            .expect("declare with old prelude");
        let stale = orig
            .to_artifact_text()
            .replacen("{:version 7 ", "{:version 99 ", 1);

        let new_dialect = Dialect::new().prelude("(defsyntax + ([?a ?b] \"broken\"))");
        let recompiled =
            recompile_artifact(&new_dialect, "f", &stale).expect("preludes stripped on recompile");
        let limits = crate::Limits::unbounded(crate::DEFAULT_FUEL);
        assert_eq!(
            recompiled.call(&[Value::Int(5)], &limits).result.unwrap(),
            Value::Int(6)
        );
    }

    #[test]
    fn given_user_macro_in_expanded_when_recompiling_then_refused() {
        let orig = crate::declare("f", "(fn [^int x] (+ x 1))").expect("declare");
        let tampered = orig
            .to_artifact_text()
            .replacen("{:version 7 ", "{:version 99 ", 1)
            .replacen("(+ x 1)", "(do (defsyntax m ([?a] ?a)) (m (+ x 1)))", 1);
        assert!(matches!(
            recompile_artifact(&Dialect::new(), "f", &tampered).unwrap_err(),
            ArtifactRecompileError::Compile(_)
        ));
    }

    #[test]
    fn given_invalid_or_oversized_artifact_when_reading_fallback_info_then_returns_artifact_error()
    {
        assert_eq!(
            artifact_fallback_info(r#"{:version 1 :expanded "(fn [] 1)"}"#).unwrap_err(),
            ArtifactError::InvalidFormat("missing map :signature".to_string())
        );
        assert_eq!(
            artifact_fallback_info(
                r#"{:version 1 :expanded "(fn [] 1)" :signature {:params [] :ret "int" :ret_optional false} :commands "bad"}"#
            )
            .unwrap_err(),
            ArtifactError::InvalidFormat(":commands must be a vector".to_string())
        );
        let tiny = SourceLimits {
            max_bytes: 8,
            ..SourceLimits::default()
        };
        assert_eq!(
            recompile_artifact_with(
                &Dialect::new(),
                "f",
                r#"{:version 1 :expanded "(fn [] 1)"}"#,
                tiny
            )
            .unwrap_err(),
            ArtifactRecompileError::Artifact(ArtifactError::TooLarge)
        );
    }

    #[test]
    fn given_bytes_values_and_keys_when_edn_journal_cache_and_artifact_round_tripped_then_preserved(
    ) {
        use crate::{
            declare_with, recompile_artifact, BoundaryType, ChainLimits, CommandSig, CommandType,
            CompiledFn, IoCache, Journal, Key, Limits, SourceLimits, StepResult, Value,
            ValueTextError, DEFAULT_FUEL,
        };

        let raw = Value::bytes([0u8, 1, 2, 255]);
        let edn = raw.to_edn_text();
        assert!(edn.starts_with("#klisp/bytes \""), "unexpected edn: {edn}");
        assert_eq!(Value::from_edn_text(&edn), Ok(raw.clone()));

        let k = raw.key().expect("bytes key");
        let container = Value::tuple(vec![
            Value::map([(k.clone(), raw.clone())]),
            Value::set([Key::Bytes(Arc::from([] as [u8; 0])), k]),
        ]);
        assert_eq!(
            Value::from_edn_text(&container.to_edn_text()),
            Ok(container)
        );

        assert!(matches!(
            Value::from_edn_text("#klisp/bytes 123"),
            Err(ValueTextError::Parse(_))
        ));
        assert!(matches!(
            Value::from_edn_text("#klisp/bytes \"!!!\""),
            Err(ValueTextError::InvalidFormat(_))
        ));
        let tiny = SourceLimits {
            max_bytes: 12,
            ..SourceLimits::default()
        };
        assert_eq!(
            Value::from_edn_text_with(&edn, tiny),
            Err(ValueTextError::TooLarge)
        );

        let dialect = Dialect::new().command(CommandSig::new(
            "hash",
            vec![CommandType::Scalar(BoundaryType::Bytes)],
            CommandType::Scalar(BoundaryType::Bytes),
        ));
        let f = declare_with(
            &dialect,
            "run_bytes",
            "(fn [^bytes b ^(map bytes int) m] (let [h (hash b)] (bytes/concat h b)))",
        )
        .expect("declare_with bytes");

        let artifact = f.to_artifact_text();
        let loaded = CompiledFn::from_artifact_text(&artifact).expect("from_artifact_text bytes");
        assert_eq!(loaded.signature(), f.signature());

        let stale = artifact.replacen("{:version 7 ", "{:version 99 ", 1);
        let recompiled =
            recompile_artifact(&dialect, "run_bytes", &stale).expect("recompile bytes");
        assert_eq!(recompiled.signature(), f.signature());

        let args = [Value::bytes([1u8, 2]), Value::map([])];
        let mut journal = Journal::new();
        let mut cache = IoCache::new();
        let limits = ChainLimits::new(Limits::unbounded(DEFAULT_FUEL));
        let step0 = loaded.step_cached(&args, &journal, &mut cache, &limits);
        let StepResult::Command { index: 0, command } = step0.result.expect("step0") else {
            panic!("expected hash command");
        };
        assert_eq!(command.args, vec![Value::bytes([1u8, 2])]);
        journal.push(command.name, command.args, Value::bytes([9u8, 8]));

        let restored_journal = Journal::from_text(&journal.to_text()).expect("journal round-trip");
        let restored_cache = IoCache::from_text(&cache.to_text()).expect("cache round-trip");
        let mut restored_cache = restored_cache;
        let step1 = loaded.step_cached(&args, &restored_journal, &mut restored_cache, &limits);
        assert_eq!(
            step1.result,
            Ok(StepResult::Done(Value::bytes([9u8, 8, 1, 2])))
        );
    }

    #[test]
    fn given_with_handler_fn_when_artifact_v6_round_tripped_then_pure_partial_and_specialized_execute(
    ) {
        use crate::{
            declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, CompiledFn, Dialect,
            Journal, Limits, StepResult, Value, DEFAULT_FUEL,
        };

        let dialect = Dialect::new()
            .effect("fx", |e| {
                e.op(CommandSig::new(
                    "fx/a",
                    vec![CommandType::Scalar(BoundaryType::Int)],
                    CommandType::Scalar(BoundaryType::Int),
                ))
                .op(CommandSig::new(
                    "fx/b",
                    vec![CommandType::Scalar(BoundaryType::Int)],
                    CommandType::Scalar(BoundaryType::Int),
                ))
            })
            .effect("db", |e| {
                e.specialized_op("db/get", |call| match call.literal_args.first() {
                    Some(crate::LiteralArg::Text(t)) if t == "users" => Ok(CommandSig::new(
                        "db/get",
                        vec![
                            CommandType::Scalar(BoundaryType::Text),
                            CommandType::Scalar(BoundaryType::Int),
                        ],
                        CommandType::Scalar(BoundaryType::Int),
                    )),
                    _ => Err("unknown table".to_string()),
                })
            });

        let pure_fn = declare_with(
            &dialect,
            "pure_with",
            "(fn [^int x] (with [fx/a (fn [n] (+ n 10))] (fx/a x)))",
        )
        .expect("declare pure_with");
        assert!(pure_fn.signature().effects.is_pure());
        let pure_art = pure_fn.to_artifact_text();
        assert!(
            pure_art.starts_with("{:version 7 "),
            "expected v6 artifact, got: {pure_art}"
        );
        assert!(pure_art.contains(r#"["push_with" ["fx/a"]]"#), "{pure_art}");
        assert!(pure_art.contains(r#"["pop_with"]"#), "{pure_art}");
        let loaded_pure =
            CompiledFn::from_artifact_text(&pure_art).expect("v6 pure_with round-trip");
        let limits = Limits::unbounded(DEFAULT_FUEL);
        assert_eq!(
            loaded_pure.call(&[Value::Int(5)], &limits).result,
            Ok(Value::Int(15))
        );

        let partial_fn = declare_with(
            &dialect,
            "partial_with",
            "(fn [^int x] (with [fx/a (fn [n] (+ n 10))] (+ (fx/a x) (fx/b x))))",
        )
        .expect("declare partial_with");
        assert!(partial_fn.signature().effects.io);
        let partial_art = partial_fn.to_artifact_text();
        assert!(partial_art.starts_with("{:version 7 "), "{partial_art}");
        let loaded_partial =
            CompiledFn::from_artifact_text(&partial_art).expect("v6 partial_with round-trip");
        let mut journal = Journal::new();
        let chain_limits = ChainLimits::unbounded(DEFAULT_FUEL);
        let s0 = loaded_partial.step(&[Value::Int(5)], &journal, &chain_limits);
        let StepResult::Command { index: 0, command } = s0.result.expect("step0") else {
            panic!("expected fx/b command");
        };
        assert_eq!(command.name, "fx/b");
        assert_eq!(command.args, vec![Value::Int(5)]);
        journal.push(command.name, command.args, Value::Int(100));
        let s1 = loaded_partial.step(&[Value::Int(5)], &journal, &chain_limits);
        assert_eq!(s1.result, Ok(StepResult::Done(Value::Int(115))));

        let spec_fn = declare_with(
            &dialect,
            "spec_with",
            r#"(fn [^int id] (with [db/get (fn [_ k] (* k 2))] (db/get "users" id)))"#,
        )
        .expect("declare spec_with");
        assert!(spec_fn.signature().effects.is_pure());
        let spec_art = spec_fn.to_artifact_text();
        assert!(spec_art.starts_with("{:version 7 "), "{spec_art}");
        let loaded_spec = CompiledFn::from_artifact_text_with_dialect(&dialect, &spec_art)
            .expect("v6 spec_with round-trip");
        assert_eq!(
            loaded_spec.call(&[Value::Int(21)], &limits).result,
            Ok(Value::Int(42))
        );
    }

    #[test]
    fn given_v5_artifact_when_decoded_and_recompiled_then_unsupported_version_5_and_upgrades() {
        use crate::{
            declare_with, recompile_artifact_with, BoundaryType, CommandSig, CommandType,
            CompiledFn, Dialect, Limits, SourceLimits, Value, DEFAULT_FUEL,
        };

        let dialect = Dialect::new().effect("fx", |e| {
            e.op(CommandSig::new(
                "fx/a",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ))
        });
        let f = declare_with(
            &dialect,
            "pure_with",
            "(fn [^int x] (with [fx/a (fn [n] (+ n 7))] (fx/a x)))",
        )
        .expect("declare pure_with");
        let v6 = f.to_artifact_text();
        assert!(v6.starts_with("{:version 7 "), "{v6}");
        let v5 = v6.replacen("{:version 7 ", "{:version 5 ", 1);
        assert_eq!(
            CompiledFn::from_artifact_text(&v5).unwrap_err(),
            ArtifactError::UnsupportedVersion(5)
        );
        let upgraded = recompile_artifact_with(&dialect, "pure_with", &v5, SourceLimits::default())
            .expect("recompile v5 via :expanded");
        assert_eq!(
            upgraded
                .call(&[Value::Int(3)], &Limits::unbounded(DEFAULT_FUEL))
                .result,
            Ok(Value::Int(10))
        );
    }

    #[test]
    fn given_active_with_frame_when_io_cache_v3_round_tripped_then_resumes_body_and_handler_suspension(
    ) {
        use crate::{
            declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, IoCache,
            Journal, StepResult, Value, DEFAULT_FUEL,
        };

        let dialect = Dialect::new().effect("op", |e| {
            e.op(CommandSig::new(
                "op/a",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ))
            .op(CommandSig::new(
                "op/b",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ))
        });
        let limits = ChainLimits::unbounded(DEFAULT_FUEL);

        // Case A: suspended on unhandled host command inside an active `with` body.
        let f_body = declare_with(
            &dialect,
            "suspend_in_with_body",
            "(fn [^int x] (with [op/a (fn [n] (+ n 10))] (+ (op/b x) (op/a x))))",
        )
        .expect("declare f_body");
        let args = [Value::Int(5)];
        let mut journal = Journal::new();
        let mut cache = IoCache::new();
        let s0 = f_body.step_cached(&args, &journal, &mut cache, &limits);
        let StepResult::Command { index: 0, command } = s0.result.expect("body step0") else {
            panic!("expected op/b");
        };
        assert_eq!(command.name, "op/b");

        let snap = cache.to_text();
        assert!(snap.starts_with("{:version 3 "), "{snap}");
        assert!(snap.contains(r#"["with" [["op/a""#), "{snap}");
        assert_eq!(
            IoCache::from_text(&snap.replacen("{:version 3 ", "{:version 2 ", 1)).unwrap_err(),
            ArtifactError::UnsupportedVersion(2)
        );
        let mut restored = IoCache::from_text(&snap).expect("restore v3 cache (body)");
        journal.push(command.name, command.args, Value::Int(5));
        let s1 = f_body.step_cached(&args, &journal, &mut restored, &limits);
        assert_eq!(s1.result, Ok(StepResult::Done(Value::Int(20))));

        // Case B: suspended on unhandled host command inside a `with` handler closure.
        let f_handler = declare_with(
            &dialect,
            "suspend_in_with_handler",
            "(fn [^int x] (with [op/a (fn [n] (+ (op/b n) 100))] (+ (op/a x) (op/a (+ x 1)))))",
        )
        .expect("declare f_handler");
        let mut journal_h = Journal::new();
        let mut cache_h = IoCache::new();
        let h0 = f_handler.step_cached(&args, &journal_h, &mut cache_h, &limits);
        let StepResult::Command {
            index: 0,
            command: cmd0,
        } = h0.result.expect("handler step0")
        else {
            panic!("expected op/b in handler");
        };
        assert_eq!(cmd0.name, "op/b");
        assert_eq!(cmd0.args, vec![Value::Int(5)]);

        let snap_h = cache_h.to_text();
        assert!(snap_h.starts_with("{:version 3 "), "{snap_h}");
        assert!(snap_h.contains(r#"["with" [["op/a""#), "{snap_h}");
        assert!(snap_h.contains(r#"["with_scope" 0 0]"#), "{snap_h}");

        let mut restored_h = IoCache::from_text(&snap_h).expect("restore v3 cache (handler)");
        journal_h.push(cmd0.name, cmd0.args, Value::Int(10));
        let h1 = f_handler.step_cached(&args, &journal_h, &mut restored_h, &limits);
        let StepResult::Command {
            index: 1,
            command: cmd1,
        } = h1.result.expect("handler step1")
        else {
            panic!("expected second op/b in handler");
        };
        assert_eq!(cmd1.name, "op/b");
        assert_eq!(cmd1.args, vec![Value::Int(6)]);
        journal_h.push(cmd1.name, cmd1.args, Value::Int(20));
        let h2 = f_handler.step_cached(&args, &journal_h, &mut restored_h, &limits);
        assert_eq!(h2.result, Ok(StepResult::Done(Value::Int(230))));
    }

    #[test]
    fn given_malformed_io_cache_v3_with_oob_with_scope_when_decoded_then_invalid_format() {
        use crate::{
            declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, IoCache,
            Journal, StepResult, Value, DEFAULT_FUEL,
        };

        let dialect = Dialect::new().effect("op", |e| {
            e.op(CommandSig::new(
                "op/a",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ))
            .op(CommandSig::new(
                "op/b",
                vec![CommandType::Scalar(BoundaryType::Int)],
                CommandType::Scalar(BoundaryType::Int),
            ))
        });
        let f = declare_with(
            &dialect,
            "suspend_in_with_handler",
            "(fn [^int x] (with [op/a (fn [n] (+ (op/b n) 100))] (op/a x)))",
        )
        .expect("declare f");
        let journal = Journal::new();
        let mut cache = IoCache::new();
        let step = f.step_cached(
            &[Value::Int(1)],
            &journal,
            &mut cache,
            &ChainLimits::unbounded(DEFAULT_FUEL),
        );
        assert!(matches!(step.result, Ok(StepResult::Command { .. })));
        let valid = cache.to_text();
        assert!(valid.contains(r#"["with_scope" 0 0]"#), "{valid}");

        for bad in [
            valid.replacen(r#"["with_scope" 0 0]"#, r#"["with_scope" 99 0]"#, 1),
            valid.replacen(r#"["with_scope" 0 0]"#, r#"["with_scope" 1 0]"#, 1),
            valid.replacen(r#"["with_scope" 0 0]"#, r#"["with_scope" 0 5]"#, 1),
        ] {
            let err = IoCache::from_text(&bad).expect_err("malformed with_scope must fail");
            assert!(
                matches!(err, ArtifactError::InvalidFormat(_)),
                "expected InvalidFormat, got {err:?}"
            );
        }
    }
}
